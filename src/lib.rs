pub mod clip;
pub mod h264;
pub mod jitter;
pub mod server;
pub mod settings;

use std::io::Write;
use tokio::sync::mpsc::{Sender, error::TrySendError};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub const PORT: u16 = 9920;
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const SAMPLE_RATE: u32 = 48_000;
pub const CODEC_H264: u32 = u32::from_be_bytes(*b"h264");
pub const CODEC_PCM: u32 = u32::from_be_bytes(*b"s16l");

// The server registers its endpoints in this order; its ids are even.
pub const CLOCK_ID: u16 = 0;
pub const VIDEO_ID: u16 = 2;
pub const AUDIO_ID: u16 = 4;
/// Any message on it asks for a key picture.
pub const KEY_ID: u16 = 6;

/// On the console stdout is the loader socket: println! would panic once it is closed.
pub fn log(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|_| out.flush());
}

pub struct Picture {
    pub read_us: i64,
    pub key: bool,
    pub timing: Ps5Timing,
    pub data: Vec<u8>,
}

/// Durations measured on the console, in microseconds, sent in front of each picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ps5Timing {
    /// Encoder timestamp to read. What the encoder stamps exactly is unknown.
    pub pts_to_read: i32,
    /// Since the previous look at the encoder: the picture may have been ready for that long.
    pub poll_gap: i32,
    pub read_call: i32,
    /// From read to the start of the network send, copy included.
    pub queue: i32,
    /// Duration of the previous picture's network send.
    pub previous_send: i32,
    /// From the console's last vertical blank to read, or -1 if unknown.
    pub since_vblank: i32,
    /// Given by the console: from the start of the capture to the end of the encoding.
    pub capture: i32,
}

impl Ps5Timing {
    pub const SIZE: usize = 28;

    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let fields = [self.pts_to_read, self.poll_gap, self.read_call, self.queue, self.previous_send, self.since_vblank, self.capture];
        let mut out = [0; Self::SIZE];
        for (o, f) in out.chunks_exact_mut(4).zip(fields) {
            o.copy_from_slice(&f.to_le_bytes());
        }
        out
    }

    /// Splits a received payload into its timing and the picture.
    pub fn split(payload: &[u8]) -> Option<(Self, &[u8])> {
        let (head, picture) = payload.split_at_checked(Self::SIZE)?;
        let f = |i: usize| i32::from_le_bytes(head[i * 4..i * 4 + 4].try_into().unwrap());
        let timing = Self { pts_to_read: f(0), poll_gap: f(1), read_call: f(2), queue: f(3), previous_send: f(4), since_vblank: f(5), capture: f(6) };
        Some((timing, picture))
    }
}

/// Interleaved 16-bit stereo.
pub struct Sound {
    pub read_us: i64,
    pub samples: Vec<i16>,
}

pub struct Request {
    pub secret: String,
    pub kbps: u32,
    /// Asks the console for a 120 Hz video output, which halves the capture time.
    pub hz120: bool,
}

impl Request {
    pub fn to_token(&self) -> String {
        format!("{},{},{}", self.secret, self.kbps, if self.hz120 { 120 } else { 60 })
    }

    pub fn parse(token: &str) -> Option<Self> {
        let mut fields = token.split(',');
        let (secret, kbps, hz) = (fields.next()?, fields.next()?, fields.next()?);
        let hz120 = match hz {
            "60" => false,
            "120" => true,
            _ => return None,
        };
        let kbps = kbps.parse().ok().filter(|k| settings::KBPS.contains(k))?;
        Some(Self { secret: secret.to_owned(), kbps, hz120 })
    }
}

#[derive(Debug, PartialEq)]
pub enum Push {
    Done,
    /// Pictures were lost: ask the encoder for a key picture.
    NeedKey,
    Closed,
}

/// Never queues behind a slow network: drops pictures up to the next key one instead.
#[derive(Default)]
pub struct VideoGate {
    waiting_key: bool,
}

impl VideoGate {
    pub fn push(&mut self, queue: &Sender<Picture>, picture: Picture) -> Push {
        if self.waiting_key && !picture.key {
            return Push::Done;
        }
        match queue.try_send(picture) {
            Ok(()) => {
                self.waiting_key = false;
                Push::Done
            }
            Err(TrySendError::Full(_)) => {
                self.waiting_key = true;
                Push::NeedKey
            }
            Err(TrySendError::Closed(_)) => Push::Closed,
        }
    }
}

/// Largest 16:9 rectangle centred in the window: left, top, right, bottom.
pub fn fit(width: i32, height: i32) -> (i32, i32, i32, i32) {
    let w = width.min(height * WIDTH as i32 / HEIGHT as i32);
    let h = height.min(width * HEIGHT as i32 / WIDTH as i32);
    let (x, y) = ((width - w) / 2, (height - h) / 2);
    (x, y, x + w, y + h)
}

pub fn percentile(sorted: &[i64], p: usize) -> i64 {
    sorted[(sorted.len() * p).div_ceil(100).clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(key: bool) -> Picture {
        Picture { read_us: 0, key, timing: Ps5Timing::default(), data: vec![] }
    }

    #[test]
    fn request_roundtrip_and_limits() {
        let r = Request::parse(&Request { secret: "ab12".into(), kbps: 20_000, hz120: true }.to_token()).unwrap();
        assert_eq!((r.secret.as_str(), r.kbps, r.hz120), ("ab12", 20_000, true));
        for bad in ["", "ab12", "ab12,", "ab12,20000", "ab12,10,60", "ab12,100001,60", "ab12,-1,60", "ab12,20000,90"] {
            assert!(Request::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn timing_travels_with_the_picture() {
        let t = Ps5Timing { pts_to_read: -16_800, poll_gap: 1, read_call: 2, queue: 3, previous_send: i32::MAX, since_vblank: -1, capture: 17_400 };
        let payload = [&t.to_bytes()[..], b"nal"].concat();
        assert_eq!(Ps5Timing::split(&payload), Some((t, &b"nal"[..])));
        assert_eq!(Ps5Timing::split(&payload[..27]), None);
    }

    #[test]
    fn full_queue_resumes_on_a_key_picture() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let mut gate = VideoGate::default();
        assert_eq!(gate.push(&tx, picture(true)), Push::Done);
        assert_eq!(gate.push(&tx, picture(false)), Push::NeedKey);
        rx.try_recv().unwrap();
        assert_eq!(gate.push(&tx, picture(false)), Push::Done);
        assert!(rx.try_recv().is_err(), "a picture depending on a lost one must not be sent");
        assert_eq!(gate.push(&tx, picture(true)), Push::Done);
        rx.try_recv().unwrap();
        assert_eq!(gate.push(&tx, picture(false)), Push::Done);
        rx.try_recv().unwrap();
        drop(rx);
        assert_eq!(gate.push(&tx, picture(false)), Push::Closed);
    }

    #[test]
    fn picture_keeps_its_shape() {
        assert_eq!(fit(1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fit(1000, 1080), (0, 259, 1000, 821));
        assert_eq!(fit(3440, 1440), (440, 0, 3000, 1440));
    }
}
