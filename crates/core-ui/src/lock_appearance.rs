#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use core_arena::InlineStr;

use crate::{ArenaConfig, ColorRgba, Theme};

pub const GREETER_APPEARANCE_DIR: &str = "/usr/local/share/arenade/greeter";
const MAX_LOGO_ASSET_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BG_ASSET_BYTES: u64 = 64 * 1024 * 1024;
static SYNC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub enum LockColor {
    Card,
    User,
    Password,
    Cancel,
    Submit,
    CardText,
    ButtonText,
    Error,
    Selection,
    Bar,
    BarText,
    BarButton,
    Menu,
    Background,
}

impl LockColor {
    pub const ALL: [Self; 14] = [
        Self::Card,
        Self::User,
        Self::Password,
        Self::Cancel,
        Self::Submit,
        Self::CardText,
        Self::ButtonText,
        Self::Error,
        Self::Selection,
        Self::Bar,
        Self::BarText,
        Self::BarButton,
        Self::Menu,
        Self::Background,
    ];

    fn details(self) -> (&'static str, &'static str, Option<ColorRgba>) {
        match self {
            Self::Card => ("lock_panel", "Panel de desbloqueo", None),
            Self::User => (
                "lock_user",
                "Campo de usuario",
                Some(ColorRgba::rgba(42, 48, 59, 255)),
            ),
            Self::Password => (
                "lock_password",
                "Campo de contraseña",
                Some(ColorRgba::rgba(42, 48, 59, 255)),
            ),
            Self::Cancel => (
                "lock_cancel",
                "Botón Cancelar",
                Some(ColorRgba::rgba(45, 51, 63, 255)),
            ),
            Self::Submit => (
                "lock_submit",
                "Botón Desbloquear",
                Some(ColorRgba::rgba(37, 99, 235, 255)),
            ),
            Self::CardText => (
                "lock_text",
                "Texto de los campos",
                Some(ColorRgba::rgba(240, 244, 250, 255)),
            ),
            Self::ButtonText => (
                "lock_button_text",
                "Texto de los botones",
                Some(ColorRgba::rgba(255, 255, 255, 255)),
            ),
            Self::Error => (
                "lock_error",
                "Mensaje de error",
                Some(ColorRgba::rgba(255, 110, 110, 255)),
            ),
            Self::Selection => (
                "lock_selection",
                "Selección de contraseña",
                Some(ColorRgba::rgba(36, 83, 155, 255)),
            ),
            Self::Bar => (
                "lock_bar",
                "Barra superior",
                Some(ColorRgba::rgba(20, 23, 28, 235)),
            ),
            Self::BarText => (
                "lock_bar_text",
                "Texto e iconos superiores",
                Some(ColorRgba::rgba(210, 216, 226, 255)),
            ),
            Self::BarButton => (
                "lock_bar_button",
                "Botones superiores",
                Some(ColorRgba::rgba(45, 55, 72, 255)),
            ),
            Self::Menu => (
                "lock_menu",
                "Menús superiores",
                Some(ColorRgba::rgba(27, 31, 39, 245)),
            ),
            Self::Background => (
                "lock_background",
                "Color del fondo",
                Some(ColorRgba::rgba(5, 7, 14, 255)),
            ),
        }
    }

    pub fn label(self) -> &'static str {
        self.details().1
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LockBackground {
    Static,
    #[default]
    Stars,
    Matrix,
    Gif,
}

impl LockBackground {
    pub const ALL: [Self; 4] = [Self::Static, Self::Stars, Self::Matrix, Self::Gif];

    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Estático",
            Self::Stars => "Estrellas",
            Self::Matrix => "Matrix",
            Self::Gif => "GIF",
        }
    }

    pub fn needs_image(self) -> bool {
        matches!(self, Self::Static | Self::Gif)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Stars => "stars",
            Self::Matrix => "matrix",
            Self::Gif => "gif",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockAppearance {
    pub logo: InlineStr<512>,
    pub image: InlineStr<512>,
    pub background: LockBackground,
    colors: [Option<ColorRgba>; LockColor::ALL.len()],
}

impl LockAppearance {
    pub fn color(&self, entry: LockColor, theme: &Theme) -> ColorRgba {
        self.colors[entry as usize]
            .or(entry.details().2)
            .unwrap_or(ColorRgba {
                a: 204,
                ..theme.bg_panel
            })
    }

    pub fn set_color(&mut self, entry: LockColor, color: Option<ColorRgba>) {
        self.colors[entry as usize] = color;
    }

    pub(crate) fn parse_setting(&mut self, key: &str, value: &str) {
        match key {
            "lock_logo" => self.logo = parse_path(value),
            "lock_image" => self.image = parse_path(value),
            "lock_background_mode" => {
                self.background = LockBackground::ALL
                    .into_iter()
                    .find(|mode| mode.key() == value)
                    .unwrap_or_default();
            }
            _ => {
                if let Some(entry) = LockColor::ALL
                    .into_iter()
                    .find(|entry| entry.details().0 == key)
                {
                    let value = value.trim_start_matches('#');
                    if value.len() == 8 {
                        if let Ok(number) = u32::from_str_radix(value, 16) {
                            let [r, g, b, a] = number.to_be_bytes();
                            self.set_color(entry, Some(ColorRgba::rgba(r, g, b, a)));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn write_settings(&self, out: &mut String) {
        use std::fmt::Write as _;

        let _ = writeln!(out, "[lock_appearance]");
        let _ = writeln!(out, "lock_background_mode = \"{}\"", self.background.key());
        write_path(out, "lock_logo", self.logo.as_str());
        write_path(out, "lock_image", self.image.as_str());
        for entry in LockColor::ALL {
            if let Some(ColorRgba { r, g, b, a }) = self.colors[entry as usize] {
                let _ = writeln!(
                    out,
                    "{} = \"#{r:02x}{g:02x}{b:02x}{a:02x}\"",
                    entry.details().0
                );
            }
        }
        out.push('\n');
    }
}

fn parse_path(value: &str) -> InlineStr<512> {
    let mut out = InlineStr::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        let ch = if ch == '\\' {
            match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some(next @ ('"' | '\\')) => next,
                Some(next) => {
                    out.push_char('\\');
                    next
                }
                None => '\\',
            }
        } else {
            ch
        };
        if !out.push_char(ch) {
            break;
        }
    }
    out
}

fn write_path(out: &mut String, key: &str, path: &str) {
    out.push_str(key);
    out.push_str(" = \"");
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push_str("\"\n");
}

/// Resolves the shared greeter appearance directory, or `None` when disabled or isolated.
#[must_use]
pub fn greeter_appearance_dir() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("ARENADE_GREETER_DIR") {
        return (!val.is_empty()).then(|| PathBuf::from(val));
    }
    if std::env::var_os("ARENADE_CONFIG_DIR").is_some() {
        return None;
    }
    Some(PathBuf::from(GREETER_APPEARANCE_DIR))
}

fn write_atomic_0644(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "invalid target path without parent".to_string())?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("greeter.tmp");
    let seq = SYNC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), seq));

    let write_res = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|err| format!("open temp {}: {err}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|err| format!("write temp {}: {err}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|err| format!("sync temp {}: {err}", tmp_path.display()))?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o644))
            .map_err(|err| format!("chmod 0644 {}: {err}", tmp_path.display()))?;
        fs::rename(&tmp_path, path)
            .map_err(|err| format!("rename to {}: {err}", path.display()))?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn sync_asset_file(
    raw_src: &str,
    dest: &Path,
    max_bytes: u64,
    field: &mut InlineStr<512>,
) -> Result<(), String> {
    let trimmed = raw_src.trim();
    if trimmed.is_empty() {
        if dest.exists() {
            let _ = fs::remove_file(dest);
        }
        field.clear();
        return Ok(());
    }

    let src = Path::new(trimmed);
    let Ok(meta) = fs::metadata(src) else {
        return Ok(());
    };
    if !meta.is_file() || meta.len() > max_bytes {
        return Ok(());
    }
    let bytes = fs::read(src).map_err(|err| format!("read asset {}: {err}", src.display()))?;
    write_atomic_0644(dest, &bytes)?;
    *field = InlineStr::from_str_truncate(&dest.to_string_lossy());
    Ok(())
}

/// Syncs `cfg.lock_appearance` (and theme colors) into `dir` with `0644` permissions
/// so `greetd` (`_greetd`) and the user session render the exact same lock screen.
pub fn sync_greeter_appearance_to_dir(cfg: &ArenaConfig, dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }

    let mut shared_lock = cfg.lock_appearance.clone();
    let logo_dest = dir.join("logo.asset");
    let bg_dest = dir.join("background.asset");

    sync_asset_file(
        cfg.lock_appearance.logo.as_str(),
        &logo_dest,
        MAX_LOGO_ASSET_BYTES,
        &mut shared_lock.logo,
    )?;
    sync_asset_file(
        cfg.lock_appearance.image.as_str(),
        &bg_dest,
        MAX_BG_ASSET_BYTES,
        &mut shared_lock.image,
    )?;

    let shared_cfg = ArenaConfig {
        theme: cfg.theme,
        theme_preset: cfg.theme_preset,
        lock_appearance: shared_lock,
        ..ArenaConfig::default()
    };
    let toml = shared_cfg.to_toml_string();
    write_atomic_0644(&dir.join("config.toml"), toml.as_bytes())
}

/// Syncs `cfg.lock_appearance` to the configured shared greeter directory, if present.
pub fn sync_greeter_appearance(cfg: &ArenaConfig) -> Result<(), String> {
    let Some(dir) = greeter_appearance_dir() else {
        return Ok(());
    };
    sync_greeter_appearance_to_dir(cfg, &dir)
}

fn load_shared_greeter_config(dir: Option<&Path>) -> Option<ArenaConfig> {
    let path = dir?.join("config.toml");
    let text = crate::security::read_text(path, crate::security::THEME_LIMIT).ok()?;
    Some(ArenaConfig::parse_toml(&text))
}

/// Loads lock/greeter appearance configuration using `greeter_dir` for the shared store.
#[must_use]
pub fn load_lock_config_with_dir(greeter_mode: bool, greeter_dir: Option<&Path>) -> ArenaConfig {
    if greeter_mode {
        if let Some(shared) = load_shared_greeter_config(greeter_dir) {
            return shared;
        }
        return ArenaConfig::load_or_default();
    }
    if ArenaConfig::config_path().is_some_and(|p| p.is_file()) {
        return ArenaConfig::load_or_default();
    }
    load_shared_greeter_config(greeter_dir).unwrap_or_default()
}

/// Loads lock/greeter appearance configuration so `rx-dm --greeter` and `rx-dm` match.
#[must_use]
pub fn load_lock_config(greeter_mode: bool) -> ArenaConfig {
    let dir = greeter_appearance_dir();
    load_lock_config_with_dir(greeter_mode, dir.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ArenaConfig;

    #[test]
    fn lock_appearance_preserves_colors_alpha_and_paths() {
        let mut cfg = ArenaConfig::default();
        let lock = &mut cfg.lock_appearance;
        lock.background = LockBackground::Gif;
        lock.logo = InlineStr::from_str_truncate("/tmp/a\"#b/c\\d.png");
        lock.image = InlineStr::from_str_truncate("/tmp/animated.gif");
        lock.set_color(LockColor::Password, Some(ColorRgba::rgba(40, 70, 90, 127)));

        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.lock_appearance, cfg.lock_appearance);
        assert_eq!(
            parsed.lock_appearance.color(LockColor::Card, &parsed.theme),
            ColorRgba {
                a: 204,
                ..parsed.theme.bg_panel
            }
        );
    }

    #[test]
    fn lock_appearance_roundtrips_matrix_background() {
        let mut cfg = ArenaConfig::default();
        cfg.lock_appearance.background = LockBackground::Matrix;
        let toml = cfg.to_toml_string();
        assert!(toml.contains("lock_background_mode = \"matrix\""));
        let parsed = ArenaConfig::parse_toml(&toml);
        assert_eq!(parsed.lock_appearance.background, LockBackground::Matrix);
        assert!(!parsed.lock_appearance.background.needs_image());
    }

    #[test]
    fn greeter_sync_writes_0644_assets_loads_and_clears() {
        let seq = SYNC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("arenade-greeter-test-{}-{seq}", std::process::id()));
        let greeter_dir = root.join("greeter");
        let src_dir = root.join("src");
        fs::create_dir_all(&greeter_dir).unwrap();
        fs::create_dir_all(&src_dir).unwrap();

        let logo_src = src_dir.join("logo.png");
        let bg_src = src_dir.join("bg.gif");
        fs::write(&logo_src, b"logo-bytes").unwrap();
        fs::write(&bg_src, b"bg-bytes").unwrap();

        let mut cfg = ArenaConfig::default();
        cfg.lock_appearance.background = LockBackground::Gif;
        cfg.lock_appearance.logo = InlineStr::from_str_truncate(&logo_src.to_string_lossy());
        cfg.lock_appearance.image = InlineStr::from_str_truncate(&bg_src.to_string_lossy());
        cfg.lock_appearance
            .set_color(LockColor::Card, Some(ColorRgba::rgba(12, 34, 56, 180)));

        sync_greeter_appearance_to_dir(&cfg, &greeter_dir).unwrap();

        let synced_cfg_path = greeter_dir.join("config.toml");
        let logo_asset = greeter_dir.join("logo.asset");
        let bg_asset = greeter_dir.join("background.asset");
        assert_eq!(
            fs::metadata(&synced_cfg_path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert_eq!(fs::read(&logo_asset).unwrap(), b"logo-bytes");
        assert_eq!(fs::read(&bg_asset).unwrap(), b"bg-bytes");

        let loaded = load_lock_config_with_dir(true, Some(&greeter_dir));
        assert_eq!(loaded.lock_appearance.background, LockBackground::Gif);
        assert_eq!(
            loaded.lock_appearance.color(LockColor::Card, &loaded.theme),
            ColorRgba::rgba(12, 34, 56, 180)
        );
        assert_eq!(
            loaded.lock_appearance.logo.as_str(),
            logo_asset.to_string_lossy()
        );
        assert_eq!(
            loaded.lock_appearance.image.as_str(),
            bg_asset.to_string_lossy()
        );

        cfg.lock_appearance.logo.clear();
        cfg.lock_appearance.image.clear();
        sync_greeter_appearance_to_dir(&cfg, &greeter_dir).unwrap();
        assert!(!logo_asset.exists());
        assert!(!bg_asset.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
