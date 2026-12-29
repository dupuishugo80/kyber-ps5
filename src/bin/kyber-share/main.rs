#![windows_subsystem = "windows"]

mod console;
mod net;
mod sound;
mod video;

use std::fs::File;
use std::io::Write;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

pub struct Options {
    pub ip: IpAddr,
    pub loader_port: u16,
    pub kbps: u32,
    pub elf: Vec<u8>,
}

pub struct Shared {
    log: Mutex<File>,
    status: Mutex<String>,
    pub size: AtomicU64,
    pub vsync: AtomicBool,
    pub quit: AtomicBool,
}

impl Shared {
    pub fn log(&self, line: &str) {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
        let _ = writeln!(self.log.lock().unwrap(), "{t:9.3} {line}");
    }

    pub fn status(&self, text: &str) {
        *self.status.lock().unwrap() = text.to_owned();
    }
}

static SHARED: std::sync::OnceLock<Arc<Shared>> = std::sync::OnceLock::new();

fn options() -> Result<Options, String> {
    let mut options = Options {
        ip: "192.168.137.10".parse().unwrap(),
        loader_port: 9021,
        kbps: 20_000,
        elf: include_bytes!("../../../dist/kyber-share-ps5.elf").to_vec(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("Valeur manquante : {arg}"));
        let bad = || format!("Option invalide : {arg}");
        match arg.as_str() {
            "--kbps" => options.kbps = value()?.parse().ok().filter(|k| (1_000..=50_000).contains(k)).ok_or_else(bad)?,
            "--loader-port" => options.loader_port = value()?.parse().map_err(|_| bad())?,
            "--elf" => options.elf = std::fs::read(value()?).map_err(|e| e.to_string())?,
            ip => options.ip = ip.parse().map_err(|_| bad())?,
        }
    }
    Ok(options)
}

fn fail(text: &str) -> ! {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Kyber Share"), MB_ICONERROR) };
    std::process::exit(1)
}

fn main() {
    let options = options().unwrap_or_else(|e| {
        fail(&format!("{e}\n\nkyber-share.exe [adresse IP] [--kbps 1000-50000]"))
    });
    let log_path = std::env::current_exe().unwrap().with_extension("log");
    let log = File::create(&log_path).unwrap_or_else(|e| fail(&format!("{} : {e}", log_path.display())));
    let shared = Arc::new(Shared {
        log: Mutex::new(log),
        status: Mutex::new("Demarrage".into()),
        size: AtomicU64::new(0),
        vsync: AtomicBool::new(false),
        quit: AtomicBool::new(false),
    });
    let _ = SHARED.set(shared.clone());

    let window = unsafe { create_window() }.unwrap_or_else(|e| fail(&e.to_string()));
    let (video_tx, video_rx) = mpsc::channel();
    let hwnd = window.0 as isize;
    let s = shared.clone();
    std::thread::spawn(move || {
        if let Err(e) = video::run(hwnd, video_rx, &s) {
            s.log(&format!("video: {e}"));
            fail(&format!("Affichage impossible : {e}"));
        }
    });
    let sound = sound::start(shared.clone());
    let s = shared.clone();
    let net = std::thread::spawn(move || net::run(options, video_tx, sound, s));

    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    shared.quit.store(true, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !net.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    shared.log("exit");
    // The other threads hold no state worth unwinding.
    std::process::exit(0);
}

unsafe fn create_window() -> windows::core::Result<HWND> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: LoadIconW(None, IDI_APPLICATION)?,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("KyberShare"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let mut rect = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false)?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), class.lpszClassName, w!("Kyber Share"), WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, rect.right - rect.left, rect.bottom - rect.top,
            None, None, Some(instance), None,
        )?;
        SetTimer(Some(hwnd), 1, 250, None);
        Ok(hwnd)
    }
}

unsafe fn toggle_fullscreen(hwnd: HWND) {
    static PLACEMENT: Mutex<Option<WINDOWPLACEMENT>> = Mutex::new(None);
    unsafe {
        let mut saved = PLACEMENT.lock().unwrap();
        let flags = SWP_NOOWNERZORDER | SWP_FRAMECHANGED;
        if let Some(placement) = saved.take() {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize);
            let _ = SetWindowPlacement(hwnd, &placement);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        } else {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetWindowPlacement(hwnd, &mut placement);
            let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor);
            *saved = Some(placement);
            drop(saved);
            let r = monitor.rcMonitor;
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
        }
    }
}

unsafe fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_POPUP.0 != 0 }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let shared = SHARED.get().unwrap();
    unsafe {
        match msg {
            WM_DESTROY => PostQuitMessage(0),
            WM_SIZE => shared.size.store(lparam.0 as u64 & 0xffff_ffff, Ordering::Relaxed),
            WM_TIMER => {
                let title = format!("Kyber Share - {}", shared.status.lock().unwrap());
                let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
            }
            WM_LBUTTONDBLCLK => toggle_fullscreen(hwnd),
            WM_KEYDOWN if wparam.0 == VK_F11.0 as usize => toggle_fullscreen(hwnd),
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize && is_fullscreen(hwnd) => toggle_fullscreen(hwnd),
            WM_KEYDOWN if wparam.0 == VK_V.0 as usize => {
                shared.vsync.fetch_xor(true, Ordering::Relaxed);
            }
            WM_SETCURSOR if lparam.0 as u32 & 0xffff == HTCLIENT && is_fullscreen(hwnd) => {
                SetCursor(None);
                return LRESULT(1);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
    LRESULT(0)
}
