use crate::Shared;
use kyber_share::SAMPLE_RATE;
use kyber_share::jitter::JitterBuffer;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::core::Result;

#[derive(Clone)]
pub struct Sink(Arc<Mutex<JitterBuffer>>);

impl Sink {
    pub fn push(&self, bytes: &[u8]) {
        let samples: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        self.0.lock().unwrap().push(&samples);
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

pub fn start(shared: Arc<Shared>) -> Sink {
    let sink = Sink(Arc::default());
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
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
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
        let mut seen = (0, 0);
        loop {
            if WaitForSingleObject(event.0, 2000) != WAIT_OBJECT_0 {
                return Err(windows::core::Error::from_hresult(AUDCLNT_E_DEVICE_INVALIDATED));
            }
            let frames = size - client.GetCurrentPadding()?;
            if frames == 0 {
                continue;
            }
            let data = render.GetBuffer(frames)?;
            let samples = std::slice::from_raw_parts_mut(data as *mut i16, frames as usize * 2);
            let now = {
                let mut buffer = sink.0.lock().unwrap();
                buffer.pop(samples);
                (buffer.gaps, buffer.trims)
            };
            render.ReleaseBuffer(frames, 0)?;
            if now != seen {
                seen = now;
                shared.log(&format!("sound: {} gaps, {} trims so far", now.0, now.1));
            }
        }
    }
}
