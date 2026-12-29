use crate::Shared;
use kyber_share::settings::*;
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Result, w};

const IP: i32 = 101;
const LOADER_PORT: i32 = 102;
const BITRATE: i32 = 103;
const BITRATE_TEXT: i32 = 106;
// Missing from the windows crate.
const TBM_GETPOS: u32 = WM_USER;
const VOLUME_PERCENT: i32 = 104;
const SOUND_MARGIN: i32 = 105;
const VSYNC: i32 = 111;
const FULLSCREEN: i32 = 112;
const MEASURES: i32 = 113;
const HZ120: i32 = 114;
const REPLAY_SECONDS: i32 = 107;
const FOLDER: i32 = 108;
const DEFAULTS: i32 = 120;

const FIELDS: [(i32, &str); 5] = [
    (IP, "Adresse IP de la console"),
    (LOADER_PORT, "Port du chargeur ELF"),
    (VOLUME_PERCENT, "Volume du son (0 à 100)"),
    (SOUND_MARGIN, "Réserve de son (5 à 80 ms)"),
    (REPLAY_SECONDS, "Dernières secondes gardées (0 à 120)"),
];
const CHOICES: [(i32, &str); 4] = [
    (VSYNC, "Synchronisation verticale (sans déchirure, plus de délai)"),
    (FULLSCREEN, "Démarrer en plein écran"),
    (MEASURES, "Enregistrer les mesures détaillées (fichier CSV)"),
    (HZ120, "Sortie PS5 à 120 Hz : menus seulement, non enregistré"),
];

/// A dialog template in memory: the layout documented for DLGTEMPLATE and DLGITEMTEMPLATE.
struct Template(Vec<u16>);

impl Template {
    fn long(&mut self, v: u32) {
        self.0.extend([v as u16, (v >> 16) as u16]);
    }

    fn text(&mut self, s: &str) {
        self.0.extend(s.encode_utf16().chain([0]));
    }

    fn new(title: &str, items: u16, width: u16, height: u16) -> Self {
        let mut t = Self(vec![]);
        t.long(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | (DS_MODALFRAME | DS_SETFONT | DS_CENTER) as u32);
        t.long(0);
        t.0.extend([items, 0, 0, width, height, 0, 0]);
        t.text(title);
        t.0.push(9);
        t.text("Segoe UI");
        t
    }

    fn item(&mut self, class: u16, style: u32, id: i32, place: [u16; 4], text: &str) {
        self.start(style, id, place);
        self.0.extend([0xffff, class]);
        self.text(text);
        self.0.push(0);
    }

    fn slider(&mut self, id: i32, place: [u16; 4]) {
        self.start(WS_TABSTOP.0 | TBS_AUTOTICKS, id, place);
        self.text("msctls_trackbar32");
        self.text("");
        self.0.push(0);
    }

    fn start(&mut self, style: u32, id: i32, [x, y, w, h]: [u16; 4]) {
        if self.0.len() % 2 == 1 {
            self.0.push(0);
        }
        self.long(WS_CHILD.0 | WS_VISIBLE.0 | style);
        self.long(0);
        self.0.extend([x, y, w, h, id as u16]);
    }
}

const BUTTON: u16 = 0x80;
const EDIT: u16 = 0x81;
const STATIC: u16 = 0x82;

pub fn open(owner: HWND, shared: &Shared) {
    let mut t = Template::new("Paramètres de Kyber Share", (FIELDS.len() * 2 + CHOICES.len() + 8) as u16, 240, 224);
    let mut y = 10;
    for (id, label) in FIELDS {
        t.item(STATIC, 0, -1, [10, y + 2, 135, 10], label);
        t.item(EDIT, WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32, id, [150, y, 80, 13], "");
        y += 18;
    }
    t.item(STATIC, 0, -1, [10, y + 2, 60, 10], "Dossier des vidéos");
    t.item(EDIT, WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32, FOLDER, [75, y, 155, 13], "");
    y += 18;
    t.item(STATIC, 0, -1, [10, y + 3, 50, 10], "Débit vidéo");
    t.slider(BITRATE, [60, y, 130, 17]);
    t.item(STATIC, 0, BITRATE_TEXT, [194, y + 3, 40, 10], "");
    y += 24;
    for (id, label) in CHOICES {
        t.item(BUTTON, WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32, id, [10, y, 220, 11], label);
        y += 14;
    }
    y += 6;
    t.item(BUTTON, WS_TABSTOP.0, DEFAULTS, [10, y, 60, 15], "Par défaut");
    t.item(BUTTON, WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, IDOK.0, [105, y, 60, 15], "Enregistrer");
    t.item(BUTTON, WS_TABSTOP.0, IDCANCEL.0, [170, y, 60, 15], "Annuler");
    // The template must be aligned on 32 bits.
    let aligned: Vec<u32> = t.0.chunks(2).map(|c| c[0] as u32 | (*c.get(1).unwrap_or(&0) as u32) << 16).collect();
    let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES };
    let shown = unsafe {
        let _ = InitCommonControlsEx(&controls);
        DialogBoxIndirectParamW(None, aligned.as_ptr().cast(), Some(owner), Some(procedure), LPARAM(shared as *const Shared as isize))
    };
    if shown == -1 {
        shared.log(&format!("settings: {}", windows::core::Error::from_thread()));
    }
}

unsafe fn show_bitrate(dialog: HWND) {
    unsafe {
        let mbps = SendDlgItemMessageW(dialog, BITRATE, TBM_GETPOS, WPARAM(0), LPARAM(0)).0;
        let _ = SetDlgItemTextW(dialog, BITRATE_TEXT, &HSTRING::from(format!("{mbps} Mbps")));
    }
}

unsafe fn fill(dialog: HWND, s: &Settings, hz120: bool) -> Result<()> {
    let texts = [
        (IP, s.ip.to_string()), (LOADER_PORT, s.loader_port.to_string()),
        (VOLUME_PERCENT, s.volume.to_string()), (SOUND_MARGIN, s.sound_margin_ms.to_string()),
        (REPLAY_SECONDS, s.replay_s.to_string()), (FOLDER, s.folder.clone()),
    ];
    let checks = [(VSYNC, s.vsync), (FULLSCREEN, s.fullscreen), (MEASURES, s.measures), (HZ120, hz120)];
    unsafe {
        for (id, text) in texts {
            SetDlgItemTextW(dialog, id, &HSTRING::from(text))?;
        }
        let slider = |msg, w, l| SendDlgItemMessageW(dialog, BITRATE, msg, WPARAM(w), LPARAM(l));
        slider(TBM_SETRANGEMIN, 0, *KBPS.start() as isize / 1000);
        slider(TBM_SETRANGEMAX, 0, *KBPS.end() as isize / 1000);
        slider(TBM_SETTICFREQ, 10, 0);
        slider(TBM_SETPAGESIZE, 0, 5);
        slider(TBM_SETPOS, 1, s.kbps as isize / 1000);
        show_bitrate(dialog);
        let hint: Vec<u16> = "Vidéos\\Kyber Share\0".encode_utf16().collect();
        SendDlgItemMessageW(dialog, FOLDER, EM_SETCUEBANNER, WPARAM(1), LPARAM(hint.as_ptr() as isize));
        for (id, on) in checks {
            CheckDlgButton(dialog, id, if on { BST_CHECKED } else { BST_UNCHECKED })?;
        }
    }
    Ok(())
}

/// The settings as typed, or the field to correct.
unsafe fn read(dialog: HWND, current: &Settings) -> std::result::Result<Settings, i32> {
    let text = |id| {
        let mut buffer = [0; 300];
        let n = unsafe { GetDlgItemTextW(dialog, id, &mut buffer) } as usize;
        String::from_utf16_lossy(&buffer[..n]).trim().to_owned()
    };
    let checked = |id| unsafe { IsDlgButtonChecked(dialog, id) } == BST_CHECKED.0;
    Ok(Settings {
        ip: text(IP).parse().map_err(|_| IP)?,
        loader_port: within(&text(LOADER_PORT), PORTS).ok_or(LOADER_PORT)?,
        kbps: unsafe { SendDlgItemMessageW(dialog, BITRATE, TBM_GETPOS, WPARAM(0), LPARAM(0)) }.0 as u32 * 1000,
        volume: within(&text(VOLUME_PERCENT), VOLUME).ok_or(VOLUME_PERCENT)?,
        sound_margin_ms: within(&text(SOUND_MARGIN), SOUND_MARGIN_MS).ok_or(SOUND_MARGIN)?,
        replay_s: within(&text(REPLAY_SECONDS), REPLAY_S).ok_or(REPLAY_SECONDS)?,
        folder: text(FOLDER),
        vsync: checked(VSYNC),
        fullscreen: checked(FULLSCREEN),
        measures: checked(MEASURES),
        window: current.window,
    })
}

/// Asks before switching on: a game that was starting has crashed with it.
pub fn confirm_120hz(owner: HWND) -> bool {
    let text = w!("Passer la PS5 en 120 Hz ?\n\nSeulement si aucun jeu n'est ouvert : un jeu peut planter.\nL'image se coupe quelques secondes.");
    unsafe { MessageBoxW(Some(owner), text, w!("Kyber Share"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

unsafe fn save(dialog: HWND, shared: &Shared) -> bool {
    unsafe {
        let settings = match read(dialog, &shared.settings()) {
            Ok(settings) => settings,
            Err(id) => {
                let label = FIELDS.iter().find(|f| f.0 == id).map_or("", |f| f.1);
                MessageBoxW(Some(dialog), &HSTRING::from(format!("Valeur incorrecte :\n{label}")), w!("Kyber Share"), MB_ICONERROR);
                if let Ok(field) = GetDlgItem(Some(dialog), id) {
                    SendMessageW(dialog, WM_NEXTDLGCTL, Some(WPARAM(field.0 as usize)), Some(LPARAM(1)));
                }
                return false;
            }
        };
        let hz120 = IsDlgButtonChecked(dialog, HZ120) == BST_CHECKED.0;
        if hz120 && !shared.hz120.load(Ordering::Relaxed) && !confirm_120hz(dialog) {
            return false;
        }
        if let Err(e) = shared.apply(settings, hz120) {
            let text = format!("Réglages appliqués, mais pas enregistrés :\n{e}");
            MessageBoxW(Some(dialog), &HSTRING::from(text), w!("Kyber Share"), MB_ICONWARNING);
        }
        true
    }
}

unsafe extern "system" fn procedure(dialog: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    unsafe {
        match msg {
            WM_INITDIALOG => {
                SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam.0);
                let shared = &*(lparam.0 as *const Shared);
                let _ = fill(dialog, &shared.settings(), shared.hz120.load(Ordering::Relaxed));
                1
            }
            WM_HSCROLL => {
                show_bitrate(dialog);
                1
            }
            WM_COMMAND => {
                let Some(shared) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Shared).as_ref() else { return 0 };
                match (wparam.0 & 0xffff) as i32 {
                    DEFAULTS => {
                        let _ = fill(dialog, &Settings::default(), false);
                    }
                    id if id == IDCANCEL.0 || (id == IDOK.0 && save(dialog, shared)) => {
                        let _ = EndDialog(dialog, 0);
                    }
                    _ => {}
                }
                1
            }
            _ => 0,
        }
    }
}
