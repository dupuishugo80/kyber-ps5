//! Says why the picture is missing (whole window) or stopped (small banner over the last picture).
use crate::{Cover, RETRY, SETTINGS, Shared, Trouble};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

struct Panel {
    window: isize,
    cover: Cover,
}

static PANEL: Mutex<Option<Panel>> = Mutex::new(None);

pub unsafe fn update(parent: HWND, shared: &Shared) {
    let wanted = shared.cover();
    let old = {
        let mut panel = PANEL.lock().unwrap();
        if panel.as_ref().map(|p| &p.cover) == wanted.as_ref() {
            return;
        }
        panel.take()
    };
    unsafe {
        if let Some(old) = old {
            let _ = DestroyWindow(HWND(old.window as *mut _));
        }
        if let Some(cover) = wanted {
            match create(parent, &cover) {
                Ok(window) => {
                    *PANEL.lock().unwrap() = Some(Panel { window: window.0 as isize, cover });
                    resize(parent);
                    let _ = ShowWindow(window, SW_SHOWNA);
                }
                Err(e) => shared.log(&format!("panel: {e}")),
            }
        }
    }
}

unsafe fn create(parent: HWND, cover: &Cover) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(panel_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("KyberPanel"),
            ..Default::default()
        };
        // Fails harmlessly from the second time on.
        RegisterClassW(&class);
        let child = |class: PCWSTR, text: PCWSTR, style: WINDOW_STYLE, parent: HWND, id: usize| {
            CreateWindowExW(
                WINDOW_EX_STYLE(0), class, text, WS_CHILD | style, 0, 0, 0, 0,
                Some(parent), Some(HMENU(id as *mut _)), Some(instance), None,
            )
        };
        let new = |text| child(class.lpszClassName, text, WS_CLIPCHILDREN | WS_CLIPSIBLINGS, parent, 0);
        let trouble = match cover {
            Cover::Trouble(trouble) => trouble,
            Cover::Banner(text) => return new(PCWSTR(HSTRING::from(*text).as_ptr())),
        };
        let panel = new(w!(""))?;
        child(w!("BUTTON"), w!("Paramètres"), WS_VISIBLE, panel, SETTINGS)?;
        if trouble.stopped {
            child(w!("BUTTON"), w!("Réessayer"), WS_VISIBLE, panel, RETRY)?;
        }
        Ok(panel)
    }
}

unsafe fn font(height: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0,
            w!("Segoe UI"),
        )
    }
}

pub unsafe fn resize(parent: HWND) {
    let found = PANEL.lock().unwrap().as_ref().map(|p| (HWND(p.window as *mut _), matches!(p.cover, Cover::Banner(_))));
    let Some((panel, banner)) = found else { return };
    unsafe {
        let mut area = RECT::default();
        let _ = GetClientRect(parent, &mut area);
        let scale = |v: i32| v * GetDpiForWindow(parent) as i32 / 96;
        let [x, y, w, h] = if banner {
            let (w, h) = (scale(240), scale(44));
            [(area.right - w) / 2, area.bottom - h - scale(40), w, h]
        } else {
            [0, 0, area.right, area.bottom]
        };
        let _ = SetWindowPos(panel, Some(HWND_TOP), x, y, w, h, SWP_NOACTIVATE);
        let _ = InvalidateRect(Some(panel), None, false);
        if banner {
            return;
        }
        let (width, gap) = (scale(130), scale(12));
        let buttons: Vec<HWND> = [SETTINGS, RETRY].iter().filter_map(|&id| GetDlgItem(Some(panel), id as i32).ok()).collect();
        let total = buttons.len() as i32 * (width + gap) - gap;
        static FONT: OnceLock<isize> = OnceLock::new();
        let font = *FONT.get_or_init(|| font(scale(14), 400).0 as isize);
        for (i, &button) in buttons.iter().enumerate() {
            SendMessageW(button, WM_SETFONT, Some(WPARAM(font as usize)), Some(LPARAM(1)));
            let x = (area.right - total) / 2 + i as i32 * (width + gap);
            let _ = SetWindowPos(button, None, x, area.bottom / 2 + scale(60), width, scale(32), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

unsafe fn paint(panel: HWND) {
    let Some(cover) = PANEL.lock().unwrap().as_ref().map(|p| p.cover.clone()) else { return };
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(panel, &mut ps);
        let mut area = RECT::default();
        let _ = GetClientRect(panel, &mut area);
        FillRect(dc, &area, HBRUSH(GetStockObject(BLACK_BRUSH).0));
        SetBkMode(dc, TRANSPARENT);
        let scale = |v: i32| v * GetDpiForWindow(panel) as i32 / 96;
        let middle = area.bottom / 2;
        let lines = match &cover {
            Cover::Trouble(Trouble { title, text, .. }) => {
                vec![(*title, 26, 600, 0xff_ffff, -95, -50), (text.as_str(), 16, 400, 0xc8_c8c8, -40, 55)]
            }
            Cover::Banner(text) => vec![(*text, 17, 600, 0xff_ffff, -12, 22)],
        };
        for (text, size, weight, color, top, bottom) in lines {
            let font = font(scale(size), weight);
            let old = SelectObject(dc, font.into());
            SetTextColor(dc, COLORREF(color));
            let mut place = RECT { left: scale(20), top: middle + scale(top), right: area.right - scale(20), bottom: middle + scale(bottom) };
            let mut text: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(dc, &mut text, &mut place, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
        }
        let _ = EndPaint(panel, &ps);
    }
}

extern "system" fn panel_proc(panel: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => paint(panel),
            WM_ERASEBKGND => return LRESULT(1),
            // The menus and full screen belong to the main window.
            WM_COMMAND | WM_RBUTTONUP | WM_LBUTTONDBLCLK => {
                if let Ok(parent) = GetParent(panel) {
                    let _ = PostMessageW(Some(parent), msg, wparam, lparam);
                }
            }
            _ => return DefWindowProcW(panel, msg, wparam, lparam),
        }
    }
    LRESULT(0)
}
