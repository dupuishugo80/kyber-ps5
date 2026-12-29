use crate::Shared;
use crate::profile::now;
use kyber_share::{SAMPLE_RATE, percentile};
use kyber_share::jitter::JitterBuffer;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::core::Result;

/// Kept in the sound card beyond the 10 ms it takes at a time, in case this thread wakes up late.
const DEVICE_SPARE: u32 = SAMPLE_RATE * 3 / 1000;

struct Queue {
    buffer: JitterBuffer,
    /// When the console gave the newest block, on the PC clock.
    newest_us: i64,
}

#[derive(Clone)]
pub struct Sink(Arc<Mutex<Queue>>);

impl Sink {
    pub fn push(&self, bytes: &[u8], read_us: i64) {
        let side = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
        let samples: Vec<_> = bytes.chunks_exact(4).map(|b| [side(b), side(&b[2..])]).collect();
        let mut queue = self.0.lock().unwrap();
        queue.buffer.push(&samples);
        queue.newest_us = read_us;
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().buffer.clear();
    }
}

pub fn start(shared: Arc<Shared>) -> Sink {
    let sink = Sink(Arc::new(Mutex::new(Queue { buffer: JitterBuffer::new(shared.settings().sound_margin_ms), newest_us: 0 })));
    let out = sink.clone();
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut last = String::new();
        // play() only returns when the device goes away; retrying follows the default device.
        loop {
            if let Err(e) = unsafe { play(&out, &shared) } {
                let error = e.to_string();
                if error != last {
                    shared.log(&format!("sound: {error}"));
                    last = error;
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    sink
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

unsafe fn play(sink: &Sink, shared: &Shared) -> Result<()> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None)?;
        let event = Event(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(event.0)?;
        let size = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        let mut task = 0;
        let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);
        client.Start()?;
        shared.log(&format!("sound: started, device buffer {size} frames"));
        let mut period = 0;
        client.GetDevicePeriod(Some(&mut period), None)?;
        // Filling the whole buffer would only add delay.
        let wanted = size.min((period * SAMPLE_RATE as i64 / 10_000_000) as u32 + DEVICE_SPARE);
        let (mut since, mut delays, mut late) = (Instant::now(), vec![], 0);
        loop {
            if WaitForSingleObject(event.0, 2000) != WAIT_OBJECT_0 {
                return Err(windows::core::Error::from_hresult(AUDCLNT_E_DEVICE_INVALIDATED));
            }
            let queued = client.GetCurrentPadding()?;
            let frames = wanted.saturating_sub(queued);
            if frames == 0 {
                continue;
            }
            let data = render.GetBuffer(frames)?;
            let samples = std::slice::from_raw_parts_mut(data as *mut [f32; 2], frames as usize);
            let settings = shared.settings();
            let (gaps, trims) = {
                let mut queue = sink.0.lock().unwrap();
                queue.buffer.set_margin(settings.sound_margin_ms);
                queue.buffer.pop(samples);
                let ahead_ms = queue.buffer.level_ms();
                if ahead_ms > 0.0 {
                    let ahead_us = ahead_ms * 1000.0 + wanted as f64 * 1e6 / SAMPLE_RATE as f64;
                    delays.push(now() + ahead_us as i64 - queue.newest_us);
                    late += (queued == 0) as u32;
                }
                (queue.buffer.gaps, queue.buffer.trims)
            };
            for s in samples.iter_mut().flatten() {
                *s *= settings.volume as f32 / 100.0;
            }
            render.ReleaseBuffer(frames, 0)?;
            if since.elapsed() > Duration::from_secs(10) {
                since = Instant::now();
                if !delays.is_empty() {
                    delays.sort_unstable();
                    let ms = |p| percentile(&delays, p) as f64 / 1000.0;
                    shared.log(&format!(
                        "sound: from the console to the sound card ms p50 {:.1} p95 {:.1} max {:.1}, late wake-ups {late}, so far {gaps} gaps, {trims} trims",
                        ms(50), ms(95), ms(100),
                    ));
                }
                delays.clear();
                late = 0;
            }
        }
    }
}
