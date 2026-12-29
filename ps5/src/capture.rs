use kyber_share::server::Outputs;
use kyber_share::{HEIGHT, Picture, Ps5Timing, Push, Request, Sound, VideoGate, WIDTH, log};
use kyproto::clock::now_micros;
use std::ffi::{CStr, c_char, c_int};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_PICTURE: usize = 4 * 1024 * 1024;
const PCM_FLOATS: usize = 2 * 1024;
// A game that starts or exits can refuse the encoder for a few seconds.
const OPEN_LIMIT: Duration = Duration::from_secs(20);
const NO_PICTURE_LIMIT: Duration = Duration::from_secs(3);

#[repr(C)]
struct AvcapConfig {
    width: c_int,
    height: c_int,
    fps: c_int,
    bitrate: c_int,
    have_audio: c_int,
    hz120: c_int,
}

#[repr(C)]
#[derive(Default)]
struct AvcapFrame {
    len: usize,
    pts_us: u64,
    dts_us: u64,
    since_vblank_us: i64,
    capture_us: i64,
    delay_us: i64,
    keyframe: c_int,
}

#[repr(C)]
struct AudioCapture {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn kernel_get_fw_version() -> u32;
    fn avcap_set_firmware(version: u32);
    fn avcap_load() -> c_int;
    fn avcap_init() -> c_int;
    fn avcap_open(config: *const AvcapConfig) -> c_int;
    fn avcap_resource_id() -> c_int;
    fn avcap_read_video(buf: *mut u8, size: usize, frame: *mut AvcapFrame) -> c_int;
    fn avcap_request_keyframe() -> c_int;
    fn avcap_terminate();
    fn audio_capture_open(resource_id: c_int) -> *mut AudioCapture;
    fn audio_capture_read(capture: *mut AudioCapture, pcm: *mut f32, pts_us: *mut u64) -> c_int;
    fn audio_capture_close(capture: *mut AudioCapture);
}

#[unsafe(no_mangle)]
extern "C" fn probe_log(line: *const c_char) {
    log(&unsafe { CStr::from_ptr(line) }.to_string_lossy());
}

/// Audio borrows the video resource, so it must close first.
struct Session {
    audio: Option<NonNull<AudioCapture>>,
}

impl Session {
    fn close_audio(&mut self) {
        if let Some(audio) = self.audio.take() {
            unsafe { audio_capture_close(audio.as_ptr()) };
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close_audio();
        unsafe { avcap_terminate() };
        log("capture: encoder released");
    }
}

pub fn run(request: &Request, stop: &AtomicBool, out: Outputs) -> Result<(), String> {
    let mut session = Session { audio: None };
    let config = AvcapConfig {
        width: WIDTH as c_int,
        height: HEIGHT as c_int,
        fps: 60,
        bitrate: request.kbps as c_int,
        have_audio: 0,
        hz120: request.hz120 as c_int,
    };
    unsafe { avcap_set_firmware(kernel_get_fw_version()) };
    for (name, code) in [("load", unsafe { avcap_load() }), ("init", unsafe { avcap_init() })] {
        if code != 0 {
            return Err(format!("{name} failed: {code:#x}"));
        }
    }
    let begin = Instant::now();
    loop {
        let code = unsafe { avcap_open(&config) };
        if code == 0 {
            break;
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if begin.elapsed() > OPEN_LIMIT {
            return Err(format!("open failed: {code:#x}"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    session.audio = NonNull::new(unsafe { audio_capture_open(avcap_resource_id()) });
    if session.audio.is_none() {
        log("capture: no sound, video only");
    }

    let mut buffer = vec![0u8; MAX_PICTURE];
    let mut pcm = [0f32; PCM_FLOATS];
    let mut gate = VideoGate::default();
    let mut last_picture = Instant::now();
    let mut last_poll = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let mut idle = true;
        if out.key_wanted.swap(false, Ordering::Relaxed) {
            unsafe { avcap_request_keyframe() };
        }
        let mut info = AvcapFrame::default();
        let poll = Instant::now();
        let poll_gap = poll.duration_since(std::mem::replace(&mut last_poll, poll)).as_micros() as i32;
        match unsafe { avcap_read_video(buffer.as_mut_ptr(), buffer.len(), &mut info) } {
            0 if last_picture.elapsed() > NO_PICTURE_LIMIT => return Err("no picture for 3 s".into()),
            0 => {}
            1 => {
                idle = false;
                last_picture = Instant::now();
                let picture = Picture {
                    read_us: now_micros().unwrap_or(0),
                    key: info.keyframe != 0,
                    timing: Ps5Timing {
                        pts_to_read: info.delay_us.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                        since_vblank: info.since_vblank_us as i32,
                        capture: info.capture_us as i32,
                        poll_gap,
                        read_call: poll.elapsed().as_micros() as i32,
                        ..Default::default()
                    },
                    data: buffer[..info.len].to_vec(),
                };
                match gate.push(&out.video, picture) {
                    Push::Done => {}
                    Push::NeedKey => {
                        log("capture: network too slow, skipping to a key picture");
                        unsafe { avcap_request_keyframe() };
                    }
                    Push::Closed => break,
                }
            }
            code => return Err(format!("video lost: {code:#x}")),
        }
        if let Some(audio) = session.audio {
            let mut pts = 0;
            match unsafe { audio_capture_read(audio.as_ptr(), pcm.as_mut_ptr(), &mut pts) } {
                0 => {}
                code if code > 0 => {
                    idle = false;
                    let samples = pcm.iter().map(|s| (s * 32767.0) as i16).collect();
                    let _ = out.audio.try_send(Sound { read_us: now_micros().unwrap_or(0), samples });
                }
                code => {
                    log(&format!("capture: sound lost: {code:#x}, video only"));
                    session.close_audio();
                }
            }
        }
        if idle {
            std::thread::sleep(Duration::from_micros(500));
        }
    }
    Ok(())
}
