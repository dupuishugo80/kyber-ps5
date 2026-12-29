#![windows_subsystem = "windows"]

mod console;
mod dialog;
mod net;
mod panel;
mod profile;
mod recorder;
mod sound;
mod video;

use kyber_share::settings::Settings;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const SETTINGS: usize = 1;
const FULLSCREEN: usize = 2;
const HZ120: usize = 3;
const QUIT: usize = 4;
const RECORD: usize = 5;
const REPLAY: usize = 6;
const SCREENSHOT: usize = 7;
const FOLDER: usize = 8;
const RETRY: usize = 9;
const COVER_TIMER: usize = 2;
/// Shorter stops are not worth a flash on the screen.
const STILL: Duration = Duration::from_millis(400);
pub const LOST: Duration = Duration::from_secs(2);
const NOTICE_TIME: Duration = Duration::from_secs(6);

/// Why there is no picture.
#[derive(Clone, PartialEq)]
pub struct Trouble {
    pub title: &'static str,
    pub text: String,
    /// Nothing more is tried until the user asks.
    pub stopped: bool,
}

#[derive(Clone, PartialEq)]
pub enum Cover {
    Trouble(Trouble),
    /// Over the last picture.
    Banner(&'static str),
}

pub struct Shared {
    log: Mutex<File>,
    status: Mutex<String>,
    pub size: AtomicU64,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    /// Not a saved setting: asked at the wrong time, it can crash a game.
    pub hz120: AtomicBool,
    hz120_refused: AtomicBool,
    /// Changes when the current session no longer matches the settings.
    pub epoch: AtomicU64,
    pub quit: AtomicBool,
    pub recorder: OnceLock<mpsc::Sender<recorder::Msg>>,
    /// Start of the current recording, or 0.
    pub recording_since: AtomicI64,
    pub key_wanted: AtomicBool,
    pub screenshot: AtomicBool,
    notice: Mutex<Option<(String, Instant)>>,
    trouble: Mutex<Option<Trouble>>,
    /// When the console last sent something, or 0.
    pub last_data: AtomicI64,
    /// The capture ended or was launched again: the console is there.
    pub resuming: AtomicBool,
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

    /// Shown for a few seconds in the title.
    pub fn notice(&self, text: &str) {
        *self.notice.lock().unwrap() = Some((text.to_owned(), Instant::now()));
    }

    pub fn set_trouble(&self, trouble: Option<Trouble>) {
        *self.trouble.lock().unwrap() = trouble;
    }

    pub fn silence(&self) -> Duration {
        match self.last_data.load(Ordering::Relaxed) {
            0 => Duration::ZERO,
            at => Duration::from_micros((profile::now() - at).max(0) as u64),
        }
    }

    pub fn cover(&self) -> Option<Cover> {
        if let Some(trouble) = self.trouble.lock().unwrap().clone() {
            return Some(Cover::Trouble(trouble));
        }
        match self.silence() {
            s if s < STILL => None,
            s if s < LOST || self.resuming.load(Ordering::Relaxed) => Some(Cover::Banner("Reprise...")),
            _ => Some(Cover::Banner("Connexion perdue")),
        }
    }

    fn title(&self) -> String {
        if let Some((text, _)) = self.notice.lock().unwrap().as_ref().filter(|n| n.1.elapsed() < NOTICE_TIME) {
            return format!("Kyber Share - {text}");
        }
        let recording = match self.recording_since.load(Ordering::Relaxed) {
            0 => String::new(),
            since => {
                let seconds = (profile::now() - since) / 1_000_000;
                format!("ENREGISTREMENT {:02}:{:02} - ", seconds / 60, seconds % 60)
            }
        };
        format!("Kyber Share - {recording}{}", self.status.lock().unwrap())
    }

    /// The session goes on at the usual rate.
    pub fn refuse_120hz(&self) {
        self.hz120.store(false, Ordering::Relaxed);
        self.hz120_refused.store(true, Ordering::Relaxed);
    }

    pub fn hz120_state(&self) -> &'static str {
        if self.hz120.load(Ordering::Relaxed) {
            " - 120 Hz"
        } else if self.hz120_refused.load(Ordering::Relaxed) {
            " - 120 Hz refuse (jeu ouvert ou ecran)"
        } else {
            ""
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// Applies at once, then saves. An error only means that the file was not written.
    pub fn apply(&self, new: Settings, hz120: bool) -> std::io::Result<()> {
        let text = new.to_text();
        let old = std::mem::replace(&mut *self.settings.lock().unwrap(), new.clone());
        let toggled = self.hz120.swap(hz120, Ordering::Relaxed) != hz120;
        if toggled {
            self.hz120_refused.store(false, Ordering::Relaxed);
        }
        if toggled || new.needs_new_session(&old) {
            self.epoch.fetch_add(1, Ordering::Relaxed);
        }
        std::fs::write(&self.settings_path, text)
    }
}

static SHARED: std::sync::OnceLock<Arc<Shared>> = std::sync::OnceLock::new();

fn fail(text: &str) -> ! {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Kyber Share"), MB_ICONERROR) };
    std::process::exit(1)
}

fn main() {
    // For the PC tests: a stand-in for the payload.
    let elf = match std::env::args().skip_while(|a| a != "--elf").nth(1) {
        Some(path) => std::fs::read(path).unwrap_or_else(|e| fail(&e.to_string())),
        None => include_bytes!("../../../dist/kyber-share-ps5.elf").to_vec(),
    };
    let settings_path = std::env::current_exe().unwrap().with_extension("ini");
    let settings = std::fs::read(&settings_path).map(|b| Settings::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
    let log_path = std::env::current_exe().unwrap().with_extension("log");
    let log = File::create(&log_path).unwrap_or_else(|e| fail(&format!("{} : {e}", log_path.display())));
    let shared = Arc::new(Shared {
        log: Mutex::new(log),
        status: Mutex::new("Demarrage".into()),
        size: AtomicU64::new(0),
        settings: Mutex::new(settings.clone()),
        settings_path,
        hz120: AtomicBool::new(false),
        hz120_refused: AtomicBool::new(false),
        epoch: AtomicU64::new(0),
        quit: AtomicBool::new(false),
        recorder: OnceLock::new(),
        recording_since: AtomicI64::new(0),
        key_wanted: AtomicBool::new(false),
        screenshot: AtomicBool::new(false),
        notice: Mutex::new(None),
        trouble: Mutex::new(None),
        last_data: AtomicI64::new(0),
        resuming: AtomicBool::new(false),
    });
    let _ = SHARED.set(shared.clone());

    let window = unsafe { create_window(&settings) }.unwrap_or_else(|e| fail(&e.to_string()));
    let (video_tx, video_rx) = mpsc::channel();
    let hwnd = window.0 as isize;
    let s = shared.clone();
    std::thread::spawn(move || {
        if let Err(e) = video::run(hwnd, video_rx, s.clone()) {
            s.log(&format!("video: {e}"));
            fail(&format!("Affichage impossible : {e}"));
        }
    });
    let (recorder_tx, recorder_rx) = mpsc::channel();
    let _ = shared.recorder.set(recorder_tx);
    let recorder = recorder::start(recorder_rx, shared.clone());
    let sound = sound::start(shared.clone());
    let s = shared.clone();
    let net = std::thread::spawn(move || net::run(elf, video_tx, sound, s));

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
    // An unfinished video cannot be read.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !recorder.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    shared.log("exit");
    // The other threads hold no state worth unwinding.
    std::process::exit(0);
}

unsafe fn create_window(settings: &Settings) -> windows::core::Result<HWND> {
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
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, true)?;
        let bar = CreateMenu()?;
        AppendMenuW(bar, MF_STRING, SETTINGS, w!("Paramètres"))?;
        AppendMenuW(bar, MF_STRING, FULLSCREEN, w!("Plein écran"))?;
        append_captures(bar, false, settings.replay_s)?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), class.lpszClassName, w!("Kyber Share"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, rect.right - rect.left, rect.bottom - rect.top,
            None, Some(bar), Some(instance), None,
        )?;
        SetTimer(Some(hwnd), 1, 250, None);
        SetTimer(Some(hwnd), COVER_TIMER, 100, None);
        if let Some([left, top, right, bottom]) = settings.window {
            // Windows brings it back if its screen is gone.
            SetWindowPlacement(hwnd, &WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                showCmd: SW_SHOWNORMAL.0 as u32,
                rcNormalPosition: RECT { left, top, right, bottom },
                ..Default::default()
            })?;
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        if settings.fullscreen {
            toggle_fullscreen(hwnd);
        }
        Ok(hwnd)
    }
}

struct Windowed {
    placement: WINDOWPLACEMENT,
    bar: isize,
}

static WINDOWED: Mutex<Option<Windowed>> = Mutex::new(None);

unsafe fn placement(hwnd: HWND) -> WINDOWPLACEMENT {
    let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let _ = unsafe { GetWindowPlacement(hwnd, &mut placement) };
    placement
}

unsafe fn toggle_fullscreen(hwnd: HWND) {
    unsafe {
        let flags = SWP_NOOWNERZORDER | SWP_FRAMECHANGED;
        // Released at once: the calls below come back to window_proc.
        let saved = WINDOWED.lock().unwrap().take();
        if let Some(Windowed { placement, bar }) = saved {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE).0 as isize);
            let _ = SetMenu(hwnd, Some(HMENU(bar as *mut _)));
            let _ = SetWindowPlacement(hwnd, &placement);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        } else {
            let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor);
            *WINDOWED.lock().unwrap() = Some(Windowed { placement: placement(hwnd), bar: GetMenu(hwnd).0 as isize });
            let r = monitor.rcMonitor;
            let _ = SetMenu(hwnd, None);
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE).0 as isize);
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
        }
    }
}

unsafe fn save_position(hwnd: HWND, shared: &Shared) {
    let windowed = WINDOWED.lock().unwrap().as_ref().map(|w| w.placement);
    let r = windowed.unwrap_or_else(|| unsafe { placement(hwnd) }).rcNormalPosition;
    let settings = Settings { window: Some([r.left, r.top, r.right, r.bottom]), ..shared.settings() };
    if let Err(e) = shared.apply(settings, shared.hz120.load(Ordering::Relaxed)) {
        shared.log(&format!("settings: not saved: {e}"));
    }
}

unsafe fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_POPUP.0 != 0 }
}

fn capture_labels(recording: bool, replay_s: u32) -> [(usize, String); 4] {
    [
        (RECORD, if recording { "Arrêter l'enregistrement" } else { "Enregistrer la vidéo" }.to_owned()),
        (REPLAY, format!("Garder les {replay_s} dernières secondes")),
        (SCREENSHOT, "Capture d'écran".to_owned()),
        (FOLDER, "Ouvrir le dossier".to_owned()),
    ]
}

fn capture_flags(id: usize, replay_s: u32) -> MENU_ITEM_FLAGS {
    if id == REPLAY && replay_s == 0 { MF_STRING | MF_GRAYED } else { MF_STRING }
}

unsafe fn append_captures(menu: HMENU, recording: bool, replay_s: u32) -> windows::core::Result<()> {
    for (id, label) in capture_labels(recording, replay_s) {
        unsafe { AppendMenuW(menu, capture_flags(id, replay_s), id, &HSTRING::from(label))? };
    }
    Ok(())
}

unsafe fn refresh_bar(hwnd: HWND, shared: &Shared) {
    static SHOWN: Mutex<Option<(isize, bool, u32)>> = Mutex::new(None);
    let bar = unsafe { GetMenu(hwnd) };
    let (recording, replay_s) = (shared.recording_since.load(Ordering::Relaxed) != 0, shared.settings().replay_s);
    let state = Some((bar.0 as isize, recording, replay_s));
    if bar.is_invalid() || std::mem::replace(&mut *SHOWN.lock().unwrap(), state) == state {
        return;
    }
    for (id, label) in capture_labels(recording, replay_s) {
        let _ = unsafe { ModifyMenuW(bar, id as u32, MF_BYCOMMAND | capture_flags(id, replay_s), id, &HSTRING::from(label)) };
    }
    let _ = unsafe { DrawMenuBar(hwnd) };
}

unsafe fn context_menu(hwnd: HWND, shared: &Shared) -> windows::core::Result<()> {
    unsafe {
        let check = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
        let menu = CreatePopupMenu()?;
        AppendMenuW(menu, MF_STRING, SETTINGS, w!("Paramètres..."))?;
        AppendMenuW(menu, check(is_fullscreen(hwnd)), FULLSCREEN, w!("Plein écran"))?;
        AppendMenuW(menu, check(shared.hz120.load(Ordering::Relaxed)), HZ120, w!("Sortie PS5 à 120 Hz (menus seulement)"))?;
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        append_captures(menu, shared.recording_since.load(Ordering::Relaxed) != 0, shared.settings().replay_s)?;
        // Full screen has no title: this is where the result can be read.
        let notice = shared.notice.lock().unwrap().as_ref().map(|n| n.0.clone());
        if let Some(notice) = notice {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(notice))?;
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu, MF_STRING, QUIT, w!("Quitter"))?;
        let mut at = POINT::default();
        GetCursorPos(&mut at)?;
        SetCursor(Some(LoadCursorW(None, IDC_ARROW)?));
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        DestroyMenu(menu)
    }
}

unsafe fn command(hwnd: HWND, shared: &Shared, id: usize) {
    unsafe {
        match id {
            SETTINGS => dialog::open(hwnd, shared),
            FULLSCREEN => toggle_fullscreen(hwnd),
            HZ120 => {
                let wanted = !shared.hz120.load(Ordering::Relaxed);
                if !wanted || dialog::confirm_120hz(hwnd) {
                    let _ = shared.apply(shared.settings(), wanted);
                }
            }
            RECORD | REPLAY => {
                let msg = if id == RECORD { recorder::Msg::Toggle } else { recorder::Msg::Replay };
                if let Some(recorder) = shared.recorder.get() {
                    let _ = recorder.send(msg);
                }
            }
            SCREENSHOT => shared.screenshot.store(true, Ordering::Relaxed),
            FOLDER => match recorder::folder(shared) {
                Ok(folder) => {
                    ShellExecuteW(Some(hwnd), w!("open"), &HSTRING::from(folder.as_path()), None, None, SW_SHOWNORMAL);
                }
                Err(e) => shared.notice(&format!("Dossier inaccessible : {e}")),
            },
            RETRY => {
                shared.epoch.fetch_add(1, Ordering::Relaxed);
            }
            QUIT => {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let shared = SHARED.get().unwrap();
    unsafe {
        match msg {
            WM_CLOSE => {
                save_position(hwnd, shared);
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_DESTROY => PostQuitMessage(0),
            WM_SIZE => {
                shared.size.store(lparam.0 as u64 & 0xffff_ffff, Ordering::Relaxed);
                panel::resize(hwnd);
            }
            WM_TIMER if wparam.0 == COVER_TIMER => panel::update(hwnd, shared),
            WM_TIMER => {
                let _ = SetWindowTextW(hwnd, &HSTRING::from(shared.title()));
                refresh_bar(hwnd, shared);
            }
            WM_LBUTTONDBLCLK => toggle_fullscreen(hwnd),
            WM_COMMAND => command(hwnd, shared, wparam.0 & 0xffff),
            WM_RBUTTONUP => {
                let _ = context_menu(hwnd, shared);
            }
            WM_SETCURSOR if wparam.0 == hwnd.0 as usize && lparam.0 as u32 & 0xffff == HTCLIENT && is_fullscreen(hwnd) => {
                SetCursor(None);
                return LRESULT(1);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
    LRESULT(0)
}
