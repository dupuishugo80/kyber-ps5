use std::collections::VecDeque;

/// Samples queued before playback starts: one capture block (21 ms) plus 10 ms.
const TARGET: usize = 2 * (1024 + 480);
/// Above this the delay is audible, so the oldest samples go.
const LIMIT: usize = 2 * (3 * 1024);

/// Interleaved stereo queue between the network and the sound card.
#[derive(Default)]
pub struct JitterBuffer {
    samples: VecDeque<i16>,
    playing: bool,
    pub gaps: u32,
    pub trims: u32,
}

impl JitterBuffer {
    pub fn push(&mut self, samples: &[i16]) {
        self.samples.extend(samples);
        if self.samples.len() > LIMIT {
            self.samples.drain(..self.samples.len() - TARGET);
            self.trims += 1;
        }
    }

    pub fn pop(&mut self, out: &mut [i16]) {
        out.fill(0);
        if !self.playing {
            if self.samples.len() < TARGET {
                return;
            }
            self.playing = true;
        }
        let n = out.len().min(self.samples.len());
        for (o, s) in out.iter_mut().zip(self.samples.drain(..n)) {
            *o = s;
        }
        if n < out.len() {
            self.playing = false;
            self.gaps += 1;
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.playing = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_plays_in_order_and_recovers() {
        let mut b = JitterBuffer::default();
        let mut out = [9i16; 960];
        b.push(&[1; 2048]);
        b.pop(&mut out);
        assert!(out.iter().all(|&s| s == 0), "must prebuffer");
        b.push(&[2; 2048]);
        b.pop(&mut out);
        assert!(out.iter().all(|&s| s == 1));
        for _ in 0..4 {
            b.pop(&mut out);
        }
        assert_eq!(b.gaps, 1);
        b.push(&[3; 2048]);
        b.pop(&mut out);
        assert!(out.iter().all(|&s| s == 0), "must prebuffer again after a gap");
    }

    #[test]
    fn delay_is_bounded_and_stereo_stays_aligned() {
        let mut b = JitterBuffer::default();
        for _ in 0..20 {
            b.push(&[-1, 1].repeat(1024));
            assert!(b.samples.len() <= LIMIT);
        }
        assert!(b.trims > 0);
        let mut out = [0i16; 2];
        b.pop(&mut out);
        assert_eq!(out, [-1, 1]);
    }

    #[test]
    fn steady_stream_has_no_gap() {
        let mut b = JitterBuffer::default();
        let mut out = [0i16; 960];
        // 480 frames every 10 ms, 1024 frames every 21.33 ms.
        let mut due = 0.0;
        for tick in 0..6_000 {
            while due <= tick as f64 * 10.0 {
                b.push(&[1; 2048]);
                due += 1024.0 / 48.0;
            }
            b.pop(&mut out);
        }
        assert_eq!((b.gaps, b.trims), (0, 0));
    }
}
