//! Times every step of a picture. Runs on its own thread so that measuring never delays the video.
use crate::Shared;
use kyber_share::{Ps5Timing, percentile};
use kyproto::clock::now_micros;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Result;

/// About 55 minutes of pictures.
const MAX_ROWS: u32 = 200_000;
// Statistics can come back stale or in the future just after the window changes screen or mode.
const PLAUSIBLE_US: std::ops::Range<i64> = 0..200_000;

pub fn now() -> i64 {
    now_micros().unwrap_or(0)
}

/// All times are in microseconds, on the PC clock.
#[derive(Clone, Default)]
pub struct Timeline {
    pub number: i64,
    pub bytes: usize,
    pub key: bool,
    /// How hard the console compressed it, from 0 to 51 (worst).
    pub qp: Option<i32>,
    pub ps5: Ps5Timing,
    pub read: i64,
    pub received: i64,
    pub decode_start: i64,
    pub decode_input: i64,
    pub decode_end: i64,
    /// Pictures still held inside the decoder when this one was given to it.
    pub held: i64,
    pub show_start: i64,
    pub drawn: i64,
    pub presented: i64,
    pub gpu_done: i64,
    pub next_refresh: i64,
    pub on_screen: i64,
    pub mode: &'static str,
}

pub enum Event {
    Reset,
    /// Decoded, but a newer picture was shown instead.
    Skipped(Timeline),
    Presented { picture: Timeline, count: u32, fence: u64 },
    Shown { count: u32, at: i64, mode: &'static str },
}

#[derive(Default)]
struct Refresh {
    last: AtomicI64,
    period: AtomicI64,
}

/// Converts a performance counter date to the clock used everywhere else.
pub fn qpc_to_us(date: i64) -> Option<i64> {
    let (mut counter, mut frequency) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut counter).ok()?;
        QueryPerformanceFrequency(&mut frequency).ok()?;
    }
    Some(now() - (counter - date) * 1_000_000 / frequency)
}

pub fn start(fence: ID3D11Fence, hwnd: isize, shared: Arc<Shared>) -> Sender<Event> {
    let (sender, receiver) = channel();
    let refresh = Arc::new(Refresh::default());
    let r = refresh.clone();
    std::thread::spawn(move || {
        loop {
            let _ = unsafe { watch_refresh(hwnd, &r) };
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    std::thread::spawn(move || {
        if let Err(e) = unsafe { collect(receiver, &fence, &refresh, &shared) } {
            shared.log(&format!("profile: {e}"));
        }
    });
    sender
}

unsafe fn watch_refresh(hwnd: isize, refresh: &Refresh) -> Result<()> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        loop {
            let monitor = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
            let mut output = None;
            for a in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
                for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                    if o.GetDesc()?.Monitor == monitor {
                        output = Some(o);
                    }
                }
            }
            let Some(output) = output else { return Ok(()) };
            let mut first = 0;
            for i in 0..=120 {
                output.WaitForVBlank()?;
                let at = now();
                refresh.last.store(at, Ordering::Relaxed);
                if i == 0 {
                    first = at;
                } else if i >= 30 {
                    refresh.period.store((at - first) / i, Ordering::Relaxed);
                }
            }
        }
    }
}

impl Refresh {
    fn after(&self, at: i64) -> i64 {
        let (last, period) = (self.last.load(Ordering::Relaxed), self.period.load(Ordering::Relaxed));
        if period <= 0 || (at - last).abs() > 1_000_000 {
            return 0;
        }
        at + (last - at).rem_euclid(period)
    }
}

type Step = (&'static str, fn(&Timeline) -> Option<i64>);

fn between(from: i64, to: i64) -> Option<i64> {
    (from != 0 && to != 0).then_some(to - from)
}

const STEPS: &[Step] = &[
    ("ps5 encoder pts to read", |t| Some(t.ps5.pts_to_read as i64)),
    ("ps5 capture and encode", |t| Some(t.ps5.capture as i64)),
    ("ps5 vblank to read", |t| (t.ps5.since_vblank >= 0).then_some(t.ps5.since_vblank as i64)),
    ("ps5 poll gap", |t| Some(t.ps5.poll_gap as i64)),
    ("ps5 read call", |t| Some(t.ps5.read_call as i64)),
    ("ps5 read to send", |t| Some(t.ps5.queue as i64)),
    ("ps5 previous send call", |t| Some(t.ps5.previous_send as i64)),
    ("network", |t| between(t.read + t.ps5.queue as i64, t.received)),
    ("pc wait for decoder", |t| between(t.received, t.decode_start)),
    ("pc decode input", |t| between(t.decode_start, t.decode_input)),
    ("pc decode output", |t| between(t.decode_input, t.decode_end)),
    ("pc decoded to draw", |t| between(t.decode_end, t.show_start)),
    ("pc draw", |t| between(t.show_start, t.drawn)),
    ("pc present call", |t| between(t.drawn, t.presented)),
    ("pc draw to gpu done", |t| between(t.drawn, t.gpu_done)),
    ("pc gpu done to next refresh", |t| between(t.gpu_done, t.next_refresh)),
    ("pc next refresh to screen", |t| between(t.next_refresh, t.on_screen)),
    ("TOTAL pc received to gpu done", |t| between(t.received, t.gpu_done)),
    ("TOTAL pc received to next refresh", |t| between(t.received, t.next_refresh)),
    ("TOTAL pc received to screen", |t| between(t.received, t.on_screen)),
    ("TOTAL ps5 read to screen", |t| between(t.read, t.on_screen)),
    ("interval between pictures", |_| None),
];

unsafe fn collect(events: Receiver<Event>, fence: &ID3D11Fence, refresh: &Refresh, shared: &Shared) -> Result<()> {
    let wake = unsafe { CreateEventW(None, false, false, None)? };
    let path = std::env::current_exe().unwrap().with_file_name("kyber-share-profile.csv");
    let mut csv = None;
    let mut rows = 0;
    let mut waiting: VecDeque<(u32, Timeline)> = VecDeque::new();
    let mut done: Vec<Timeline> = vec![];
    let mut since = Instant::now();
    loop {
        match events.recv_timeout(Duration::from_secs(1)) {
            Ok(Event::Reset) => done.extend(waiting.drain(..).map(|w| w.1)),
            Ok(Event::Skipped(picture)) => done.push(Timeline { mode: "skipped", ..picture }),
            Ok(Event::Presented { mut picture, count, fence: value }) => {
                unsafe {
                    fence.SetEventOnCompletion(value, wake)?;
                    if WaitForSingleObject(wake, 100) == WAIT_OBJECT_0 {
                        picture.gpu_done = now();
                        picture.next_refresh = refresh.after(picture.gpu_done);
                    }
                }
                picture.mode = "unknown";
                waiting.push_back((count, picture));
                if waiting.len() > 16 {
                    done.extend(waiting.pop_front().map(|w| w.1));
                }
            }
            Ok(Event::Shown { count, at, mode }) => {
                while waiting.front().is_some_and(|w| w.0 < count) {
                    done.extend(waiting.pop_front().map(|w| w.1));
                }
                if waiting.front().is_some_and(|w| w.0 == count) {
                    let (_, mut picture) = waiting.pop_front().unwrap();
                    picture.mode = mode;
                    if PLAUSIBLE_US.contains(&(at - picture.presented)) {
                        picture.on_screen = at;
                    }
                    done.push(picture);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if since.elapsed() < Duration::from_secs(10) {
            continue;
        }
        since = Instant::now();
        // Skipped pictures are reported earlier than those waiting for the screen.
        done.sort_by_key(|t| t.received);
        report(&done, refresh, shared);
        if !shared.settings().measures {
            (csv, rows) = (None, 0);
            done.clear();
        } else if csv.is_none() && rows == 0 {
            csv = File::create(&path).map(BufWriter::new).ok();
            if let Some(csv) = &mut csv {
                let names: Vec<_> = STEPS.iter().map(|s| s.0.replace(' ', "_") + "_us").collect();
                let _ = writeln!(csv, "received_us;picture;bytes;key;qp;held;mode;{}", names.join(";"));
            }
        }
        let mut previous = 0;
        for t in done.drain(..) {
            if rows == MAX_ROWS {
                csv = None;
            }
            let Some(csv) = &mut csv else { continue };
            rows += 1;
            let mut line = format!(
                "{};{};{};{};{};{};{}", t.received, t.number, t.bytes, t.key as u8,
                t.qp.map_or(String::new(), |q| q.to_string()), t.held, t.mode,
            );
            for step in STEPS {
                line.push(';');
                let value = if step.0.starts_with("interval") { between(previous, t.received) } else { step.1(&t) };
                if let Some(v) = value {
                    line += &v.to_string();
                }
            }
            previous = t.received;
            let _ = writeln!(csv, "{line}");
        }
        if let Some(csv) = &mut csv {
            let _ = csv.flush();
        }
    }
}

fn report(done: &[Timeline], refresh: &Refresh, shared: &Shared) {
    if done.is_empty() {
        return;
    }
    let count = |mode| done.iter().filter(|t| t.mode == mode).count();
    let period = refresh.period.load(Ordering::Relaxed).max(1);
    shared.log(&format!(
        "profile: {} pictures, screen {:.1} Hz, composed {}, direct {}, unknown {}, skipped {}, held by decoder max {}",
        done.len(), 1e6 / period as f64, count("composed"), count("direct"), count("unknown"), count("skipped"),
        done.iter().map(|t| t.held).max().unwrap_or(0),
    ));
    let mut qp: Vec<i64> = done.iter().filter_map(|t| t.qp).map(i64::from).collect();
    if !qp.is_empty() {
        qp.sort_unstable();
        let mut sizes: Vec<i64> = done.iter().map(|t| t.bytes as i64).collect();
        sizes.sort_unstable();
        shared.log(&format!(
            "profile:   quality: compression p50 {} p95 {} max {} (0 to 51, lower is better), kB per picture p50 {} p95 {} max {}",
            percentile(&qp, 50), percentile(&qp, 95), percentile(&qp, 100),
            percentile(&sizes, 50) / 1000, percentile(&sizes, 95) / 1000, percentile(&sizes, 100) / 1000,
        ));
    }
    for (name, step) in STEPS {
        let mut values: Vec<i64> = if name.starts_with("interval") {
            done.windows(2).filter_map(|w| between(w[0].received, w[1].received)).collect()
        } else {
            done.iter().filter_map(step).collect()
        };
        if values.is_empty() {
            shared.log(&format!("profile:   {name:<34} no data"));
            continue;
        }
        values.sort_unstable();
        let ms = |p| percentile(&values, p) as f64 / 1000.0;
        shared.log(&format!(
            "profile:   {name:<34} p50 {:7.2}  p95 {:7.2}  p99 {:7.2}  max {:7.2} ms  ({})",
            ms(50), ms(95), ms(99), ms(100), values.len(),
        ));
    }
}
