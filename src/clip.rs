use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A picture that can be decoded without the previous ones.
    Key,
    Delta,
    Sound,
}

#[derive(Clone)]
pub struct Packet {
    pub kind: Kind,
    /// When its content was produced, on the PC clock.
    pub at_us: i64,
    pub data: Arc<Vec<u8>>,
}

/// The last seconds received. Always starts with a key picture, or is empty.
#[derive(Default)]
pub struct Replay {
    packets: VecDeque<Packet>,
    bytes: usize,
}

impl Replay {
    /// Protects the memory of the PC if key pictures stop coming.
    const MAX_BYTES: usize = 1 << 30;

    pub fn push(&mut self, packet: Packet, keep_us: i64) {
        if self.packets.is_empty() && packet.kind != Kind::Key {
            return;
        }
        let newest = packet.at_us;
        self.bytes += packet.data.len();
        self.packets.push_back(packet);
        while let Some(next) = self.packets.iter().skip(1).position(|p| p.kind == Kind::Key) {
            if self.packets[next + 1].at_us > newest - keep_us && self.bytes <= Self::MAX_BYTES {
                break;
            }
            self.bytes -= self.packets.drain(..=next).map(|p| p.data.len()).sum::<usize>();
        }
        if self.bytes > Self::MAX_BYTES {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn packets(&self) -> Vec<Packet> {
        self.packets.iter().cloned().collect()
    }
}

/// Puts pictures back on the console's regular beat: their dates wander by a millisecond or two.
#[derive(Default)]
pub struct PictureTrack {
    last_us: Option<i64>,
}

impl PictureTrack {
    const PERIOD_US: i64 = 16_683;

    pub fn place(&mut self, at_us: i64) -> i64 {
        let at = match self.last_us {
            None => at_us,
            Some(last) => {
                let expected = last + Self::PERIOD_US;
                let error = at_us - expected;
                // A small part of the error, so that a clock running at another speed is followed.
                if error.abs() < 12_000 { expected + error / 20 } else { at_us.max(last + 1_000) }
            }
        };
        self.last_us = Some(at);
        at
    }
}

/// Places sound blocks on the time line of a file, where only continuous sound can be written.
#[derive(Default)]
pub struct SoundTrack {
    pub written: i64,
}

#[derive(Debug, PartialEq)]
pub enum Place {
    /// Frames of silence to write first.
    After(i64),
    /// Frames to leave out at the start of the block.
    Skip(i64),
}

impl SoundTrack {
    /// Blocks arrive a little early or late: below 40 ms they are simply joined.
    const SLACK: i64 = 1920;

    pub fn place(&mut self, at_us: i64, frames: i64) -> Place {
        let ahead = at_us * 48 / 1000 - self.written;
        // Exact at the start, which sets how picture and sound line up.
        let slack = if self.written == 0 { 0 } else { Self::SLACK };
        if ahead > slack {
            self.written += ahead + frames;
            Place::After(ahead)
        } else if ahead < -slack {
            let skip = frames.min(-ahead);
            self.written += frames - skip;
            Place::Skip(skip)
        } else {
            self.written += frames;
            Place::After(0)
        }
    }

    /// Silence to write so that a missing sound never holds back the pictures.
    pub fn fill(&mut self, picture_us: i64) -> i64 {
        let missing = (picture_us - 500_000) * 48 / 1000 - self.written;
        if missing <= 0 {
            return 0;
        }
        self.written += missing;
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: Kind, at_us: i64, size: usize) -> Packet {
        Packet { kind, at_us, data: Arc::new(vec![0; size]) }
    }

    #[test]
    fn replay_keeps_the_time_asked_and_starts_with_a_key_picture() {
        let mut r = Replay::default();
        r.push(packet(Kind::Delta, 0, 1), 30_000_000);
        r.push(packet(Kind::Sound, 0, 1), 30_000_000);
        assert!(r.packets().is_empty(), "nothing can be decoded before a key picture");
        for i in 0..6_000i64 {
            let at = i * 16_667;
            r.push(packet(if i % 300 == 0 { Kind::Key } else { Kind::Delta }, at, 100), 30_000_000);
            r.push(packet(Kind::Sound, at, 10), 30_000_000);
            let p = r.packets();
            assert_eq!(p[0].kind, Kind::Key);
            let kept = at - p[0].at_us;
            assert!(kept <= 35_100_000 && (kept >= 29_900_000 || at < 35_000_000), "{kept}");
            assert_eq!(r.bytes, p.iter().map(|p| p.data.len()).sum::<usize>());
        }
    }

    #[test]
    fn replay_is_bounded_without_key_pictures() {
        let mut r = Replay::default();
        r.push(packet(Kind::Key, 0, 1), 1_000_000);
        let big = Arc::new(vec![0; Replay::MAX_BYTES / 4]);
        for i in 0..6 {
            r.push(Packet { kind: Kind::Delta, at_us: i, data: big.clone() }, 1_000_000);
            assert!(r.bytes <= Replay::MAX_BYTES);
        }
    }

    #[test]
    fn pictures_get_a_regular_beat_and_real_pauses() {
        let mut t = PictureTrack::default();
        let mut last = t.place(0);
        for i in 1..600i64 {
            let at = t.place(i * 16_683 + i * 7919 % 4000 - 2000);
            assert!((at - last - 16_683).abs() <= 200, "{}", at - last);
            last = at;
        }
        assert_eq!(t.place(15_000_000), 15_000_000, "a pause keeps its length");
        assert!(t.place(15_000_000) > 15_000_000, "never goes back");
        for period in [16_600, 16_667, 16_700, 16_760] {
            let mut t = PictureTrack::default();
            for i in 0..36_000i64 {
                assert!((t.place(i * period) - i * period).abs() < 3_000);
            }
        }
    }

    #[test]
    fn sound_stays_with_the_picture() {
        let mut t = SoundTrack::default();
        assert_eq!(t.place(-10_000, 1024), Place::Skip(480));
        assert_eq!(t.place(12_000, 1024), Place::After(0), "small differences are joined");
        assert_eq!(t.written, 544 + 1024);
        assert_eq!(t.place(1_000_000, 1024), Place::After(48_000 - 1568));
        assert_eq!(t.place(0, 1024), Place::Skip(1024));
        assert_eq!(t.fill(1_400_000), 0);
        assert_eq!(t.fill(3_000_000), 120_000 - 49_024);
        assert_eq!(t.written, 120_000);
        let mut late = SoundTrack::default();
        assert_eq!(late.place(5_000, 1024), Place::After(240));
    }
}
