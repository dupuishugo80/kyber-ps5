use std::collections::VecDeque;

/// Stereo samples in one block from the console: 21.3 ms.
pub const BLOCK: usize = 1024;
const PER_MS: f64 = 48.0;
/// Playback speed may move by this much to hold the margin: 9 cents, not audible.
const MAX_DRIFT: f64 = 0.005;
/// Added to the margin after each gap, up to the limit, then slowly given back.
const GAP_MS: f64 = 5.0;
const GAP_LIMIT_MS: f64 = 40.0;
const GIVEN_BACK_PER_BLOCK_MS: f64 = 1.0 / 2_800.0;

/// Queue between the network and the sound card. It aims at having only `margin` left when a block
/// arrives, and follows the difference between the two clocks by playing slightly faster or slower.
pub struct JitterBuffer {
    margin_ms: f64,
    extra_ms: f64,
    samples: VecDeque<[f32; 2]>,
    /// Position between samples 1 and 2, which are interpolated from samples 0 to 3.
    phase: f64,
    /// Smoothed level just before a block arrives.
    left: f64,
    playing: bool,
    pub gaps: u32,
    pub trims: u32,
}

impl JitterBuffer {
    pub fn new(margin_ms: u32) -> Self {
        Self {
            margin_ms: margin_ms as f64, extra_ms: 0.0, samples: VecDeque::new(), phase: 0.0, left: 0.0,
            playing: false, gaps: 0, trims: 0,
        }
    }

    pub fn set_margin(&mut self, ms: u32) {
        self.margin_ms = ms as f64;
    }

    fn margin(&self) -> f64 {
        (self.margin_ms + self.extra_ms) * PER_MS
    }

    pub fn level_ms(&self) -> f64 {
        self.samples.len() as f64 / PER_MS
    }

    pub fn push(&mut self, block: &[[f32; 2]]) {
        let margin = self.margin();
        if self.playing {
            self.left += (self.samples.len() as f64 - self.left) * 0.05;
            self.extra_ms = (self.extra_ms - GIVEN_BACK_PER_BLOCK_MS).max(0.0);
        } else {
            self.samples.clear();
            self.samples.resize(margin as usize, [0.0; 2]);
            (self.left, self.phase, self.playing) = (margin, 0.0, true);
        }
        self.samples.extend(block);
        // Blocks held up somewhere come at once: at this speed, catching up would last many seconds.
        let wanted = margin as usize + BLOCK;
        if self.samples.len() > wanted + BLOCK * 3 / 4 {
            self.samples.drain(..self.samples.len() - wanted);
            self.left = margin;
            self.trims += 1;
        }
    }

    pub fn pop(&mut self, out: &mut [[f32; 2]]) {
        out.fill([0.0; 2]);
        if !self.playing {
            return;
        }
        let late_ms = (self.left - self.margin()) / PER_MS;
        let speed = 1.0 + (late_ms * 0.0005).clamp(-MAX_DRIFT, MAX_DRIFT);
        for o in out {
            if self.samples.len() < 4 {
                self.playing = false;
                self.gaps += 1;
                self.extra_ms = (self.extra_ms + GAP_MS).min(GAP_LIMIT_MS);
                return;
            }
            let s = |i: usize, side: usize| self.samples[i][side] as f64;
            for side in 0..2 {
                // Catmull-Rom.
                let (a, b, c, d, t) = (s(0, side), s(1, side), s(2, side), s(3, side), self.phase);
                let v = b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
                o[side] = v as f32;
            }
            self.phase += speed;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.samples.pop_front();
            }
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.playing = false;
        self.extra_ms = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Run {
        gaps: u32,
        trims: u32,
        /// Mean level after each block, over the last quarter.
        level_ms: f64,
        biggest_step: f32,
    }

    /// Plays a 440 Hz tone. `drift` is how much faster the console's clock runs, `late` delays a block in ms.
    fn run(margin: u32, seconds: u32, drift: f64, late: impl Fn(u32) -> f64) -> Run {
        let mut b = JitterBuffer::new(margin);
        let (mut n, mut block) = (0u32, 0u32);
        let (mut levels, mut last, mut biggest_step) = (vec![], 0f32, 0f32);
        let mut out = [[0f32; 2]; 480];
        for tick in 0..seconds * 100 {
            while block as f64 * 21.3333 / (1.0 + drift) + late(block) <= tick as f64 * 10.0 {
                let tone: Vec<_> = (0..BLOCK as u32).map(|_| {
                    n += 1;
                    [(n as f64 * 440.0 / 48_000.0 * std::f64::consts::TAU).sin() as f32 * 0.5; 2]
                }).collect();
                b.push(&tone);
                block += 1;
                if tick > seconds * 75 {
                    levels.push(b.level_ms());
                }
            }
            b.pop(&mut out);
            for o in out {
                assert_eq!(o[0], o[1]);
                if tick > 100 {
                    biggest_step = biggest_step.max((o[0] - last).abs());
                }
                last = o[0];
            }
        }
        Run { gaps: b.gaps, trims: b.trims, level_ms: levels.iter().sum::<f64>() / levels.len() as f64, biggest_step }
    }

    // The steepest step of the tone itself is 0.029.
    const SMOOTH: f32 = 0.031;

    #[test]
    fn steady_stream_is_smooth_and_short() {
        for drift in [0.0, 0.0002, -0.0002] {
            let r = run(12, 600, drift, |_| 0.0);
            assert_eq!((r.gaps, r.trims), (0, 0), "drift {drift}");
            assert!(r.biggest_step < SMOOTH, "{}", r.biggest_step);
            assert!((r.level_ms - 33.3).abs() < 1.5, "level {}", r.level_ms);
        }
    }

    #[test]
    fn small_network_delays_are_hidden() {
        let r = run(12, 120, 0.0, |i| (i * 7919 % 13) as f64 / 13.0 * 2.0);
        assert_eq!((r.gaps, r.trims), (0, 0));
        assert!(r.biggest_step < SMOOTH);
    }

    #[test]
    fn a_rough_network_gets_more_margin() {
        let late = |i: u32| if i % 50 == 49 { 25.0 } else { 0.0 };
        let r = run(5, 120, 0.0, late);
        assert!((1..=8).contains(&r.gaps), "{} gaps instead of one per second", r.gaps);
    }

    #[test]
    fn a_stall_leaves_no_lasting_delay() {
        // Blocks 100 to 103 are held up, then all come together.
        let late = |i: u32| if (100..104).contains(&i) { (104 - i) as f64 * 21.3333 } else { 0.0 };
        let r = run(10, 10, 0.0, late);
        assert_eq!(r.gaps, 1);
        assert!(r.level_ms < 10.0 + GAP_MS + 21.3 + 2.0, "level {}", r.level_ms);
    }

    #[test]
    fn a_burst_is_cut_and_a_stop_is_silent() {
        let mut b = JitterBuffer::new(10);
        for _ in 0..20 {
            b.push(&[[1.0; 2]; BLOCK]);
            assert!(b.level_ms() <= 10.0 + 1.75 * 21.4);
        }
        assert!(b.trims > 0);
        let mut out = [[9f32; 2]; 480];
        for _ in 0..20 {
            b.pop(&mut out);
        }
        assert_eq!((b.gaps, out[479]), (1, [0.0; 2]), "one stop is one gap");
        b.push(&[[1.0; 2]; BLOCK]);
        b.clear();
        b.pop(&mut out);
        assert_eq!(out[0], [0.0; 2]);
    }
}
