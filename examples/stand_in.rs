//! Replaces the console in PC tests: replays an Annex-B file (KYBER_SHARE_H264, pictures
//! starting with an AUD) and a 440 Hz tone. KYBER_SHARE_FAIL_AFTER simulates a capture loss.
use kyber_share::server::Outputs;
use kyber_share::{Picture, Ps5Timing, Push, Request, Sound, VideoGate, log};
use kyproto::clock::now_micros;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() {
    if let Err(e) = kyber_share::server::run(replay).await {
        log(&format!("stopped: {e}"));
    }
}

fn replay(request: &Request, stop: &AtomicBool, out: Outputs) -> Result<(), String> {
    let data = std::fs::read(std::env::var("KYBER_SHARE_H264").map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let fail_after = std::env::var("KYBER_SHARE_FAIL_AFTER").ok().and_then(|s| s.parse().ok()).unwrap_or(u64::MAX);
    let starts: Vec<usize> = (0..data.len() - 4).filter(|&i| data[i..i + 5] == [0, 0, 0, 1, 9]).collect();
    if request.hz120 && std::env::var_os("KYBER_SHARE_REFUSE_120").is_some() {
        log("120HZ REFUSED");
    }
    let begin = Instant::now();
    let (mut gate, mut picture, mut block) = (VideoGate::default(), 0u64, 0u64);
    let is_key = |i: usize| data[starts[i]..starts.get(i + 1).copied().unwrap_or(data.len())].windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
    let mut shift = 0;
    while !stop.load(Ordering::Relaxed) {
        let elapsed = begin.elapsed();
        if elapsed.as_secs() >= fail_after {
            return Err("simulated capture loss".into());
        }
        let read_us = now_micros().unwrap();
        if elapsed >= Duration::from_micros(picture * 16_683) {
            if out.key_wanted.swap(false, Ordering::Relaxed) {
                while !is_key((picture as usize + shift) % starts.len()) {
                    shift += 1;
                }
            }
            let i = (picture as usize + shift) % starts.len();
            let end = starts.get(i + 1).copied().unwrap_or(data.len());
            let data = data[starts[i]..end].to_vec();
            let key = data.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
            match gate.push(&out.video, Picture { read_us, key, timing: Ps5Timing::default(), data }) {
                Push::Closed => break,
                Push::NeedKey => log("queue full"),
                Push::Done => {}
            }
            picture += 1;
        }
        if elapsed >= Duration::from_micros(block * 64_000 / 3) {
            let tone = |n: u64| ((n as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 1500.0) as i16;
            let samples = (block * 1024..(block + 1) * 1024).flat_map(|n| [tone(n); 2]).collect();
            let _ = out.audio.try_send(Sound { read_us, samples });
            block += 1;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    Ok(())
}
