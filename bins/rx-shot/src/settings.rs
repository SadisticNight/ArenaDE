//! Persistent settings for `rx-shot` stored at `~/.config/arenade/shot.conf`.

use std::path::{Path, PathBuf};

use core_ui::ColorRgba;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaptureKind {
    Photo,
    Video,
}

impl CaptureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Video => "video",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim() {
            "video" => Self::Video,
            _ => Self::Photo,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Rectangle,
    Window,
    Fullscreen,
    Freeform,
}

impl CaptureMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rectangle => "rectangle",
            Self::Window => "window",
            Self::Fullscreen => "fullscreen",
            Self::Freeform => "freeform",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim() {
            "window" => Self::Window,
            "fullscreen" => Self::Fullscreen,
            "freeform" => Self::Freeform,
            _ => Self::Rectangle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectángulo",
            Self::Window => "Ventana",
            Self::Fullscreen => "Pantalla completa",
            Self::Freeform => "Forma libre",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DelaySecs {
    Zero,
    Three,
    Five,
    Ten,
}

impl DelaySecs {
    pub fn seconds(self) -> u64 {
        match self {
            Self::Zero => 0,
            Self::Three => 3,
            Self::Five => 5,
            Self::Ten => 10,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Zero => "Sin retraso",
            Self::Three => "Retraso de 3 segundos",
            Self::Five => "Retraso de 5 segundos",
            Self::Ten => "Retraso de 10 segundos",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotSettings {
    pub auto_copy_edits: bool,
    pub auto_save_screenshots: bool,
    pub screenshots_dir: PathBuf,
    pub prompt_save_edited: bool,
    pub add_border: bool,
    pub border_width: u32,
    pub border_color: ColorRgba,
    pub auto_save_recordings: bool,
    pub recordings_dir: PathBuf,
    pub record_mic: bool,
    pub record_system_audio: bool,
    pub theme_pref: ThemePreference,
    pub banner_dismissed: bool,
    pub last_kind: CaptureKind,
    pub last_mode: CaptureMode,
    pub last_delay: u64,
    pub multi_window: bool,
    pub hdr_color_corrector: bool,
}

pub fn default_screenshots_dir() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
    let pics = PathBuf::from(&home).join("Pictures");
    let sub = pics.join("Capturas de pantalla");
    if sub.is_dir() || std::fs::create_dir_all(&sub).is_ok() {
        sub
    } else {
        let _ = std::fs::create_dir_all(&pics);
        pics
    }
}

pub fn default_recordings_dir() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
    let vids = PathBuf::from(&home).join("Videos");
    let sub = vids.join("Grabaciones de pantalla");
    if sub.is_dir() || std::fs::create_dir_all(&sub).is_ok() {
        sub
    } else {
        let _ = std::fs::create_dir_all(&vids);
        vids
    }
}

impl Default for ShotSettings {
    fn default() -> Self {
        Self {
            auto_copy_edits: true,
            auto_save_screenshots: true,
            screenshots_dir: default_screenshots_dir(),
            prompt_save_edited: false,
            add_border: false,
            border_width: 2,
            border_color: ColorRgba::rgb(0x64, 0x74, 0x8B),
            auto_save_recordings: true,
            recordings_dir: default_recordings_dir(),
            record_mic: false,
            record_system_audio: true,
            theme_pref: ThemePreference::System,
            banner_dismissed: false,
            last_kind: CaptureKind::Photo,
            last_mode: CaptureMode::Rectangle,
            last_delay: 0,
            multi_window: false,
            hdr_color_corrector: false,
        }
    }
}

fn config_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/arenade/shot.conf"))
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim() {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => default,
    }
}

fn parse_hex_color(val: &str) -> Option<ColorRgba> {
    let hex = val.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(ColorRgba::rgb(r, g, b))
}

impl ShotSettings {
    pub fn load() -> Self {
        if let Some(path) = config_path() {
            Self::load_from(&path)
        } else {
            Self::default()
        }
    }

    pub fn load_from(path: &Path) -> Self {
        let mut s = Self::default();
        if let Ok(content) = std::fs::read_to_string(path) {
            s.parse_str(&content);
        }
        s
    }

    pub fn parse_str(&mut self, content: &str) {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                continue;
            };
            let k = key.trim();
            let v = val.trim();
            match k {
                "auto_copy_edits" => self.auto_copy_edits = parse_bool(v, self.auto_copy_edits),
                "auto_save_screenshots" => {
                    self.auto_save_screenshots = parse_bool(v, self.auto_save_screenshots);
                }
                "screenshots_dir" if !v.is_empty() => {
                    self.screenshots_dir = PathBuf::from(v);
                }
                "prompt_save_edited" => {
                    self.prompt_save_edited = parse_bool(v, self.prompt_save_edited);
                }
                "add_border" => self.add_border = parse_bool(v, self.add_border),
                "border_width" => {
                    if let Ok(w) = v.parse::<u32>() {
                        self.border_width = w.clamp(1, 20);
                    }
                }
                "border_color" => {
                    if let Some(c) = parse_hex_color(v) {
                        self.border_color = c;
                    }
                }
                "auto_save_recordings" => {
                    self.auto_save_recordings = parse_bool(v, self.auto_save_recordings);
                }
                "recordings_dir" if !v.is_empty() => {
                    self.recordings_dir = PathBuf::from(v);
                }
                "record_mic" => self.record_mic = parse_bool(v, self.record_mic),
                "record_system_audio" => {
                    self.record_system_audio = parse_bool(v, self.record_system_audio);
                }
                "theme_pref" => self.theme_pref = ThemePreference::from_str_lossy(v),
                "banner_dismissed" => self.banner_dismissed = parse_bool(v, self.banner_dismissed),
                "last_kind" => self.last_kind = CaptureKind::from_str_lossy(v),
                "last_mode" => self.last_mode = CaptureMode::from_str_lossy(v),
                "last_delay" => {
                    if let Ok(d) = v.parse::<u64>() {
                        self.last_delay = match d {
                            3 | 5 | 10 => d,
                            _ => 0,
                        };
                    }
                }
                "multi_window" => self.multi_window = parse_bool(v, self.multi_window),
                "hdr_color_corrector" => {
                    self.hdr_color_corrector = parse_bool(v, self.hdr_color_corrector)
                }
                _ => {}
            }
        }
    }

    pub fn serialize(&self) -> String {
        format!(
            "# ArenaDE Herramienta Recortes (rx-shot)\n\
             auto_copy_edits={}\n\
             auto_save_screenshots={}\n\
             screenshots_dir={}\n\
             prompt_save_edited={}\n\
             add_border={}\n\
             border_width={}\n\
             border_color=#{:02X}{:02X}{:02X}\n\
             auto_save_recordings={}\n\
             recordings_dir={}\n\
             record_mic={}\n\
             record_system_audio={}\n\
             theme_pref={}\n\
             banner_dismissed={}\n\
             last_kind={}\n\
             last_mode={}\n\
             last_delay={}\n\
             multi_window={}\n\
             hdr_color_corrector={}\n",
            self.auto_copy_edits,
            self.auto_save_screenshots,
            self.screenshots_dir.display(),
            self.prompt_save_edited,
            self.add_border,
            self.border_width,
            self.border_color.r,
            self.border_color.g,
            self.border_color.b,
            self.auto_save_recordings,
            self.recordings_dir.display(),
            self.record_mic,
            self.record_system_audio,
            self.theme_pref.as_str(),
            self.banner_dismissed,
            self.last_kind.as_str(),
            self.last_mode.as_str(),
            self.last_delay,
            self.multi_window,
            self.hdr_color_corrector,
        )
    }

    pub fn save(&self) {
        if let Some(path) = config_path() {
            let _ = self.save_to(&path);
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir config: {e}"))?;
        }
        std::fs::write(path, self.serialize()).map_err(|e| format!("write config: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_colors_do_not_panic_or_replace_valid_settings() {
        let mut settings = ShotSettings::default();
        let color = settings.border_color;
        for value in ["#aéabc", "#12345z", "#123", "#💥ab"] {
            settings.parse_str(&format!("border_color={value}"));
            assert_eq!(settings.border_color, color);
        }
    }

    #[test]
    fn settings_roundtrip_preserves_values() {
        let s = ShotSettings {
            auto_copy_edits: false,
            auto_save_screenshots: false,
            screenshots_dir: PathBuf::from("/tmp/custom-shots"),
            add_border: true,
            border_width: 5,
            border_color: ColorRgba::rgb(0x12, 0x34, 0x56),
            theme_pref: ThemePreference::Dark,
            last_kind: CaptureKind::Video,
            last_mode: CaptureMode::Freeform,
            last_delay: 10,
            banner_dismissed: true,
            multi_window: true,
            hdr_color_corrector: true,
            ..ShotSettings::default()
        };

        let tmp = std::env::temp_dir().join(format!("rx_shot_cfg_{}.conf", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        s.save_to(&tmp).unwrap();
        let loaded = ShotSettings::load_from(&tmp);
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(loaded, s);
    }
}
