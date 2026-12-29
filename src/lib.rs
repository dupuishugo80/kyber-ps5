pub mod jitter;
pub mod server;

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

/// On the console stdout is the loader socket: println! would panic once it is closed.
pub fn log(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|_| out.flush());
}

pub struct Picture {
    pub read_us: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// Interleaved 16-bit stereo.
pub struct Sound {
    pub read_us: i64,
    pub samples: Vec<i16>,
}

pub struct Request {
    pub secret: String,
    pub kbps: u32,
}

impl Request {
    pub fn to_token(&self) -> String {
        format!("{},{}", self.secret, self.kbps)
    }

    pub fn parse(token: &str) -> Option<Self> {
        let (secret, kbps) = token.split_once(',')?;
        let kbps = kbps.parse().ok().filter(|k| (1_000..=50_000).contains(k))?;
        Some(Self { secret: secret.to_owned(), kbps })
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
        Picture { read_us: 0, key, data: vec![] }
    }

    #[test]
    fn request_roundtrip_and_limits() {
        let r = Request::parse(&Request { secret: "ab12".into(), kbps: 20_000 }.to_token()).unwrap();
        assert_eq!((r.secret.as_str(), r.kbps), ("ab12", 20_000));
        for bad in ["", "ab12", "ab12,", "ab12,10", "ab12,99999", "ab12,-1"] {
            assert!(Request::parse(bad).is_none(), "{bad}");
        }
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
