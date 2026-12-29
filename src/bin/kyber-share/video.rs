use crate::Shared;
use crate::net::VideoMsg;
use kyber_share::{HEIGHT, WIDTH, fit, percentile};
use kyproto::clock::now_micros;
use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::core::{Interface, Result};

pub fn run(hwnd: isize, input: Receiver<VideoMsg>, shared: &Shared) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let mut screen = Screen::new(HWND(hwnd as *mut _))?;
        let mut decoder = Decoder::new(&screen.device)?;
        let mut stats = Stats::new();
        while let Ok(first) = input.recv() {
            let mut newest = None;
            // Every picture must be decoded, but only the newest one is worth showing.
            for msg in std::iter::once(first).chain(std::iter::from_fn(|| input.try_recv().ok())) {
                match msg {
                    VideoMsg::Reset => {
                        decoder = Decoder::new(&screen.device)?;
                        newest = None;
                        stats = Stats::new();
                    }
                    VideoMsg::Picture { data, read_us, received_us } => {
                        stats.received += 1;
                        match decoder.decode(&data) {
                            Ok(Some(picture)) => newest = Some((picture, read_us, received_us)),
                            Ok(None) => stats.withheld += 1,
                            Err(e) => {
                                shared.log(&format!("decoder: {e}"));
                                stats.errors += 1;
                            }
                        }
                    }
                }
            }
            if let Some((picture, read_us, received_us)) = newest {
                let size = shared.size.load(Ordering::Relaxed);
                screen.show(&picture, (size & 0xffff) as u32, (size >> 16) as u32, shared.vsync.load(Ordering::Relaxed))?;
                stats.shown(read_us, received_us, shared);
            }
        }
    }
    Ok(())
}

struct Stats {
    since: Instant,
    seconds: u32,
    received: u32,
    withheld: u32,
    errors: u32,
    network: Vec<i64>,
    local: Vec<i64>,
}

impl Stats {
    fn new() -> Self {
        Self { since: Instant::now(), seconds: 0, received: 0, withheld: 0, errors: 0, network: vec![], local: vec![] }
    }

    fn shown(&mut self, read_us: i64, received_us: i64, shared: &Shared) {
        self.network.push(received_us - read_us);
        self.local.push(now_micros().unwrap_or(received_us) - received_us);
        let elapsed = self.since.elapsed();
        if elapsed < Duration::from_secs(1) {
            return;
        }
        self.network.sort_unstable();
        self.local.sort_unstable();
        let ms = |v: &[i64], p| percentile(v, p) as f64 / 1000.0;
        let fps = self.network.len() as f64 / elapsed.as_secs_f64();
        let vsync = if shared.vsync.load(Ordering::Relaxed) { " - vsync" } else { "" };
        shared.status(&format!(
            "{fps:.0} i/s - reseau {:.1} ms - traitement PC {:.1} ms{vsync}",
            ms(&self.network, 50), ms(&self.local, 50),
        ));
        if self.seconds % 10 == 1 || self.errors + self.withheld > 0 {
            shared.log(&format!(
                "video: {fps:.1} fps, received {}, withheld {}, errors {}, network ms p50 {:.2} p99 {:.2}, pc cpu ms p50 {:.2} p99 {:.2}",
                self.received, self.withheld, self.errors,
                ms(&self.network, 50), ms(&self.network, 99), ms(&self.local, 50), ms(&self.local, 99),
            ));
        }
        *self = Self { seconds: self.seconds + 1, ..Self::new() };
    }
}

struct Picture {
    texture: ID3D11Texture2D,
    slice: u32,
    // Keeps the surface out of the decoder pool while it is read.
    _sample: IMFSample,
}

struct Decoder {
    mft: IMFTransform,
    _manager: IMFDXGIDeviceManager,
}

impl Decoder {
    unsafe fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            mft.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.unwrap();
            manager.ResetDevice(device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            let format = MFCreateMediaType()?;
            format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            format.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            format.SetUINT64(&MF_MT_FRAME_SIZE, (WIDTH as u64) << 32 | HEIGHT as u64)?;
            format.SetUINT64(&MF_MT_FRAME_RATE, 60_000 << 32 | 1001)?;
            format.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &format, 0)?;
            let decoder = Self { mft, _manager: manager };
            decoder.choose_output()?;
            decoder.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            decoder.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(decoder)
        }
    }

    unsafe fn choose_output(&self) -> Result<()> {
        unsafe {
            for i in 0.. {
                let format = self.mft.GetOutputAvailableType(0, i)?;
                if format.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    return self.mft.SetOutputType(0, &format, 0);
                }
            }
            unreachable!()
        }
    }

    unsafe fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            self.mft.ProcessInput(0, &sample, 0)?;

            let mut newest = None;
            loop {
                let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
                let mut status = 0;
                let result = self.mft.ProcessOutput(0, &mut out, &mut status);
                let [MFT_OUTPUT_DATA_BUFFER { pSample, pEvents, .. }] = out;
                drop(ManuallyDrop::into_inner(pEvents));
                let sample = ManuallyDrop::into_inner(pSample);
                match result {
                    Ok(()) => {
                        let Some(sample) = sample else { continue };
                        let dxgi: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                        let mut texture: Option<ID3D11Texture2D> = None;
                        dxgi.GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as *mut _)?;
                        let slice = dxgi.GetSubresourceIndex()?;
                        newest = texture.map(|texture| Picture { texture, slice, _sample: sample });
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(newest),
                    Err(e) => return Err(e),
                }
            }
        }
    }
}

struct Screen {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    swapchain: IDXGISwapChain1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    size: (u32, u32),
}

impl Screen {
    unsafe fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION,
                Some(&mut device), None, Some(&mut context),
            )?;
            let device: ID3D11Device = device.unwrap();
            // The decoder uses the device from its own threads.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let dxgi: IDXGIDevice1 = device.cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let factory: IDXGIFactory5 = dxgi.GetAdapter()?.GetParent()?;
            let swapchain = factory.CreateSwapChainForHwnd(&device, hwnd, &DXGI_SWAP_CHAIN_DESC1 {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
                ..Default::default()
            }, None, None)?;
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;

            let video_device: ID3D11VideoDevice = device.cast()?;
            let context: ID3D11VideoContext1 = context.unwrap().cast()?;
            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: WIDTH,
                InputHeight: HEIGHT,
                OutputFrameRate: rate,
                OutputWidth: WIDTH,
                OutputHeight: HEIGHT,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            })?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            context.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            Ok(Self { device, video_device, context, swapchain, enumerator, processor, size: (0, 0) })
        }
    }

    unsafe fn show(&mut self, picture: &Picture, width: u32, height: u32, vsync: bool) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        unsafe {
            if self.size != (width, height) {
                self.swapchain.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING)?;
                self.size = (width, height);
            }
            let target: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let mut output = None;
            self.video_device.CreateVideoProcessorOutputView(&target, &self.enumerator, &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            }, Some(&mut output))?;
            let mut input = None;
            self.video_device.CreateVideoProcessorInputView(&picture.texture, &self.enumerator, &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: picture.slice },
                },
            }, Some(&mut input))?;

            // Decoded surfaces are 1088 lines high.
            let source = RECT { left: 0, top: 0, right: WIDTH as i32, bottom: HEIGHT as i32 };
            let (left, top, right, bottom) = fit(width as i32, height as i32);
            let window = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            self.context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&source));
            self.context.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&RECT { left, top, right, bottom }));
            self.context.VideoProcessorSetOutputTargetRect(&self.processor, true, Some(&window));
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let blit = self.context.VideoProcessorBlt(&self.processor, output.as_ref().unwrap(), 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            blit?;
            let (interval, flags) = if vsync { (1, DXGI_PRESENT(0)) } else { (0, DXGI_PRESENT_ALLOW_TEARING) };
            self.swapchain.Present(interval, flags).ok()
        }
    }
}

