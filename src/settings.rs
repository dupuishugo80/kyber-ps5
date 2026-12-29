use std::net::IpAddr;
use std::ops::RangeInclusive;
use std::str::FromStr;

pub const KBPS: RangeInclusive<u32> = 1_000..=100_000;
pub const PORTS: RangeInclusive<u16> = 1..=65_535;
pub const VOLUME: RangeInclusive<u32> = 0..=100;
/// Kept in reserve against late blocks. The sound card takes 10 ms at a time.
pub const SOUND_MARGIN_MS: RangeInclusive<u32> = 5..=80;

/// 0 turns the feature off.
pub const REPLAY_S: RangeInclusive<u32> = 0..=120;

/// What the viewer remembers from one run to the next, as `name=value` lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub ip: IpAddr,
    pub loader_port: u16,
    pub kbps: u32,
    pub volume: u32,
    pub sound_margin_ms: u32,
    pub vsync: bool,
    pub fullscreen: bool,
    pub measures: bool,
    pub replay_s: u32,
    /// For videos and screenshots. Empty: the usual Windows folder.
    pub folder: String,
    /// Left, top, right, bottom.
    pub window: Option<[i32; 4]>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ip: [192, 168, 137, 10].into(),
            loader_port: 9021,
            kbps: 50_000,
            volume: 100,
            sound_margin_ms: 10,
            vsync: false,
            fullscreen: false,
            measures: true,
            replay_s: 30,
            folder: String::new(),
            window: None,
        }
    }
}

pub fn within<T: FromStr + PartialOrd>(text: &str, range: RangeInclusive<T>) -> Option<T> {
    text.trim().parse().ok().filter(|v| range.contains(v))
}

impl Settings {
    /// An unknown or invalid line keeps the default: a damaged file must not prevent starting.
    pub fn parse(text: &str) -> Self {
        fn set<T>(field: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *field = value;
            }
        }
        let mut s = Self::default();
        for (name, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let flag = within(value, 0..=1).map(|v: u8| v == 1);
            match name.trim() {
                "ip" => set(&mut s.ip, value.trim().parse().ok()),
                "loader_port" => set(&mut s.loader_port, within(value, PORTS)),
                "kbps" => set(&mut s.kbps, within(value, KBPS)),
                "volume" => set(&mut s.volume, within(value, VOLUME)),
                "sound_margin_ms" => set(&mut s.sound_margin_ms, within(value, SOUND_MARGIN_MS)),
                "vsync" => set(&mut s.vsync, flag),
                "fullscreen" => set(&mut s.fullscreen, flag),
                "replay_s" => set(&mut s.replay_s, within(value, REPLAY_S)),
                "folder" => s.folder = value.trim().to_owned(),
                "measures" => set(&mut s.measures, flag),
                "window" => {
                    let sides: Option<Vec<i32>> = value.split(',').map(|v| v.trim().parse().ok()).collect();
                    let sides = sides.and_then(|v| <[i32; 4]>::try_from(v).ok());
                    s.window = sides.filter(|[l, t, r, b]| l < r && t < b);
                }
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut text = format!(
            "ip={}\nloader_port={}\nkbps={}\nvolume={}\nsound_margin_ms={}\nvsync={}\nfullscreen={}\nmeasures={}\nreplay_s={}\nfolder={}\n",
            self.ip, self.loader_port, self.kbps, self.volume, self.sound_margin_ms,
            self.vsync as u8, self.fullscreen as u8, self.measures as u8, self.replay_s, self.folder,
        );
        if let Some([l, t, r, b]) = self.window {
            text += &format!("window={l},{t},{r},{b}\n");
        }
        text
    }

    /// These are fixed when a session starts.
    pub fn needs_new_session(&self, old: &Self) -> bool {
        (self.ip, self.loader_port, self.kbps) != (old.ip, old.loader_port, old.kbps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart() {
        let s = Settings {
            ip: "10.0.0.7".parse().unwrap(), loader_port: 9020, kbps: 35_000, volume: 0, sound_margin_ms: 60,
            vsync: true, fullscreen: true, measures: false, replay_s: 0, folder: "D:\\Vidéos = été".into(), window: Some([-1920, 0, -640, 720]),
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse(&Settings::default().to_text()), Settings::default());
    }

    #[test]
    fn bad_lines_keep_the_defaults() {
        let text = "ip=console\nloader_port=0\nkbps=999\nvolume=101\nsound_margin_ms=4\nvsync=2\nreplay_s=121\nwindow=5,5,1,1\n\u{0}\u{1}\n=\nother=1";
        assert_eq!(Settings::parse(text), Settings::default());
        assert_eq!(Settings::parse("ip=console\r\nkbps = 5000\r\n").kbps, 5_000);
    }

    #[test]
    fn only_the_console_side_restarts_the_session() {
        let old = Settings::default();
        assert!(!Settings { volume: 3, vsync: true, sound_margin_ms: 50, ..old.clone() }.needs_new_session(&old));
        assert!(Settings { kbps: 5_000, ..old.clone() }.needs_new_session(&old));
    }
}
