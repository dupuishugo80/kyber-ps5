//! Writes videos and screenshots. The pictures come already compressed from the console: they are stored as they are.
use crate::Shared;
use kyber_share::clip::{Kind, Packet, PictureTrack, Place, Replay, SoundTrack};
use kyber_share::h264::headers;
use kyber_share::{HEIGHT, SAMPLE_RATE, WIDTH};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{GENERIC_WRITE, HANDLE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, Result};

pub enum Msg {
    Packet(Packet),
    /// Starts or stops a recording.
    Toggle,
    /// Writes the last seconds.
    Replay,
}

/// After such a silence the console was asleep or off, and what follows is another video.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
const KEY_LIMIT: Duration = Duration::from_secs(10);

pub fn folder(shared: &Shared) -> std::io::Result<PathBuf> {
    let chosen = shared.settings().folder;
    let folder = if chosen.is_empty() {
        let videos = unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None::<HANDLE>)?;
            let text = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            text.map_err(std::io::Error::other)?
        };
        Path::new(&videos).join("Kyber Share")
    } else {
        chosen.into()
    };
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn new_file(shared: &Shared, extension: &str) -> std::io::Result<PathBuf> {
    let t = unsafe { GetLocalTime() };
    let name = format!(
        "Kyber {}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond,
    );
    let folder = folder(shared)?;
    let names = std::iter::once(name.clone()).chain((2..100).map(|n| format!("{name} ({n})")));
    names.map(|n| folder.join(format!("{n}.{extension}"))).find(|p| !p.exists())
        .ok_or_else(|| std::io::Error::other("trop de fichiers du meme nom"))
}

fn report(shared: &Shared, what: &str, result: std::result::Result<PathBuf, String>) {
    match result {
        Ok(path) => {
            shared.log(&format!("recorder: {what} written"));
            shared.notice(&format!("Enregistre : {}", path.file_name().unwrap_or_default().to_string_lossy()));
        }
        Err(e) => {
            shared.log(&format!("recorder: {what} failed: {e}"));
            shared.notice(&format!("Echec : {e}"));
        }
    }
}

pub fn start(input: Receiver<Msg>, shared: Arc<Shared>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        }
        Recorder { shared, replay: Replay::default(), headers: vec![], state: State::Idle, writers: vec![], last_packet: Instant::now() }.run(input);
    })
}

enum State {
    Idle,
    /// A file can only start with a key picture, which has been asked for.
    Waiting(Instant),
    Recording(Movie),
}

struct Recorder {
    shared: Arc<Shared>,
    replay: Replay,
    headers: Vec<u8>,
    state: State,
    writers: Vec<JoinHandle<()>>,
    last_packet: Instant,
}

impl Recorder {
    fn run(&mut self, input: Receiver<Msg>) {
        while !self.shared.quit.load(Ordering::Relaxed) {
            match input.recv_timeout(Duration::from_millis(100)) {
                Ok(Msg::Packet(packet)) => self.packet(packet),
                Ok(Msg::Toggle) if matches!(self.state, State::Idle) => self.wait_key(),
                Ok(Msg::Toggle) => self.stop(),
                Ok(Msg::Replay) => self.save_replay(),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if matches!(self.state, State::Recording(_)) && self.last_packet.elapsed() > SILENCE_LIMIT {
                self.stop();
            }
            if matches!(self.state, State::Waiting(since) if since.elapsed() > KEY_LIMIT) {
                self.state = State::Idle;
                self.shared.recording_since.store(0, Ordering::Relaxed);
                report(&self.shared, "video", Err("aucune image complete recue".into()));
            }
        }
        self.stop();
        for writer in self.writers.drain(..) {
            let _ = writer.join();
        }
    }

    fn wait_key(&mut self) {
        self.state = State::Waiting(Instant::now());
        self.shared.recording_since.store(crate::profile::now(), Ordering::Relaxed);
        self.shared.key_wanted.store(true, Ordering::Relaxed);
    }

    fn stop(&mut self) {
        self.shared.recording_since.store(0, Ordering::Relaxed);
        if let State::Recording(movie) = std::mem::replace(&mut self.state, State::Idle) {
            report(&self.shared, "video", unsafe { movie.finish() }.map_err(|e| e.message()));
        }
    }

    fn create(&self) -> std::result::Result<Movie, String> {
        let path = new_file(&self.shared, "mp4").map_err(|e| e.to_string())?;
        unsafe { Movie::create(path, &self.headers) }.map_err(|e| e.message())
    }

    fn packet(&mut self, packet: Packet) {
        if std::mem::replace(&mut self.last_packet, Instant::now()).elapsed() > SILENCE_LIMIT {
            if matches!(self.state, State::Recording(_)) {
                self.stop();
            }
            self.replay.clear();
        }
        if packet.kind == Kind::Key {
            let headers = headers(&packet.data);
            if !headers.is_empty() && headers != self.headers {
                // One file cannot hold two kinds of stream.
                self.replay.clear();
                self.headers = headers;
                if matches!(self.state, State::Recording(_)) {
                    self.stop();
                    self.wait_key();
                }
            }
            if matches!(self.state, State::Waiting(_)) {
                match self.create() {
                    Ok(movie) => {
                        self.shared.log("recorder: recording");
                        self.state = State::Recording(movie);
                    }
                    Err(e) => {
                        self.stop();
                        report(&self.shared, "video", Err(e));
                    }
                }
            }
        }
        if let State::Recording(movie) = &mut self.state
            && let Err(e) = unsafe { movie.add(&packet) }
        {
            self.stop();
            report(&self.shared, "video", Err(e.message()));
        }
        match self.shared.settings().replay_s {
            0 => self.replay.clear(),
            seconds => self.replay.push(packet, seconds as i64 * 1_000_000),
        }
    }

    fn save_replay(&mut self) {
        let packets = self.replay.packets();
        if packets.is_empty() {
            return report(&self.shared, "replay", Err("rien a garder pour l'instant".into()));
        }
        let movie = match self.create() {
            Ok(movie) => movie,
            Err(e) => return report(&self.shared, "replay", Err(e)),
        };
        let shared = self.shared.clone();
        self.writers.retain(|w| !w.is_finished());
        self.writers.push(std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut movie = movie;
            let result = packets.iter().try_for_each(|p| movie.add(p)).and_then(|()| movie.finish());
            report(&shared, "replay", result.map_err(|e| e.message()));
        }));
    }
}

struct Movie {
    writer: IMFSinkWriter,
    video: u32,
    sound: u32,
    path: PathBuf,
    /// Date of the first picture.
    base: Option<i64>,
    /// Waits for the next picture, which gives its duration.
    pending: Option<(Packet, i64)>,
    beat: PictureTrack,
    track: SoundTrack,
}

// Media Foundation objects are used by one thread at a time.
unsafe impl Send for Movie {}

unsafe fn sample(data: &[u8], at: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut target = std::ptr::null_mut();
        buffer.Lock(&mut target, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(at)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

impl Movie {
    unsafe fn create(path: PathBuf, headers: &[u8]) -> Result<Self> {
        unsafe {
            let mut options = None;
            MFCreateAttributes(&mut options, 1)?;
            let options = options.unwrap();
            // Waiting for one stream to catch up would block the other.
            options.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_path()), None, &options)?;

            let picture = MFCreateMediaType()?;
            picture.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            picture.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            picture.SetUINT64(&MF_MT_FRAME_SIZE, (WIDTH as u64) << 32 | HEIGHT as u64)?;
            picture.SetUINT64(&MF_MT_FRAME_RATE, 60_000 << 32 | 1001)?;
            picture.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            picture.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            picture.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, headers)?;
            let video = writer.AddStream(&picture)?;
            writer.SetInputMediaType(video, &picture, None)?;

            let format = |kind| {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, kind)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                Ok::<_, windows::core::Error>(t)
            };
            let aac = format(&MFAudioFormat_AAC)?;
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
            let sound = writer.AddStream(&aac)?;
            let pcm = format(&MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * 4)?;
            writer.SetInputMediaType(sound, &pcm, None)?;
            writer.BeginWriting()?;
            Ok(Self { writer, video, sound, path, base: None, pending: None, beat: PictureTrack::default(), track: SoundTrack::default() })
        }
    }

    unsafe fn write_picture(&self, packet: &Packet, at: i64, duration: i64) -> Result<()> {
        unsafe {
            let sample = sample(&packet.data, at * 10, duration * 10)?;
            if packet.kind == Kind::Key {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.writer.WriteSample(self.video, &sample)
        }
    }

    /// `end` is the length of the sound track in frames once `data` is written.
    unsafe fn write_sound(&self, data: &[u8], end: i64) -> Result<()> {
        let frames = data.len() as i64 / 4;
        let time = |frames: i64| frames * 10_000_000 / SAMPLE_RATE as i64;
        // Long silences are split to keep the buffers small.
        for (i, part) in data.chunks(SAMPLE_RATE as usize * 4).enumerate() {
            let at = end - frames + i as i64 * SAMPLE_RATE as i64;
            unsafe { self.writer.WriteSample(self.sound, &sample(part, time(at), time(part.len() as i64 / 4))?)? };
        }
        Ok(())
    }

    unsafe fn add(&mut self, packet: &Packet) -> Result<()> {
        unsafe {
            let at = packet.at_us - *self.base.get_or_insert(packet.at_us);
            if packet.kind == Kind::Sound {
                let frames = packet.data.len() as i64 / 4;
                match self.track.place(at, frames) {
                    Place::After(silence) => {
                        self.write_sound(&vec![0; silence as usize * 4], self.track.written - frames)?;
                        return self.write_sound(&packet.data, self.track.written);
                    }
                    Place::Skip(skip) => return self.write_sound(&packet.data[skip as usize * 4..], self.track.written),
                }
            }
            let at = self.beat.place(at);
            if let Some((previous, start)) = self.pending.take() {
                self.write_picture(&previous, start, at - start)?;
            }
            self.pending = Some((packet.clone(), at));
            let silence = self.track.fill(at);
            self.write_sound(&vec![0; silence as usize * 4], self.track.written)
        }
    }

    unsafe fn finish(mut self) -> Result<PathBuf> {
        unsafe {
            if let Some((last, start)) = self.pending.take() {
                self.write_picture(&last, start, 16_683)?;
            }
            self.writer.Finalize()?;
        }
        Ok(self.path)
    }
}

/// `pixels` is WIDTH x HEIGHT in BGRA.
pub fn save_screenshot(pixels: Vec<u8>, shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let bgr: Vec<u8> = pixels.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        let result = new_file(&shared, "png").map_err(|e| e.to_string());
        let result = result.and_then(|path| unsafe { write_png(&path, &bgr) }.map(|()| path).map_err(|e| e.message()));
        report(&shared, "screenshot", result);
    });
}

unsafe fn write_png(path: &Path, bgr: &[u8]) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.SetSize(WIDTH, HEIGHT)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        frame.WritePixels(HEIGHT, WIDTH * 3, bgr)?;
        frame.Commit()?;
        encoder.Commit()
    }
}
