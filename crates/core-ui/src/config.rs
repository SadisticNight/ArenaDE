//! Declarative `~/.config/arenade/config.toml` parser with zero external TOML dependencies.

use core::fmt::Write as _;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use core_arena::InlineStr;

use crate::theme::{ColorRgba, Theme};

/// Current configuration schema version written into `config.toml`.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarGrouping {
    #[default]
    Always,
    WhenFull,
    Never,
}

impl TaskbarGrouping {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::WhenFull => "when-full",
            Self::Never => "never",
        }
    }
}

pub const MENU_SHORTCUT_SAVED: &str = "ArenaDEMenuShortcutSaved=true";
pub const DEFAULT_MENU_SHORTCUT: &str =
    "[Meta.0]\nComment=Menú principal\nEnabled=true\nExec=rx-menu\n";

pub const HARDWARE_SHORTCUTS_SAVED: &str = "ArenaDEHardwareShortcutsSaved=true";
pub const HARDWARE_SHORTCUTS: &[(&str, &str, &str)] = &[
    ("XF86AudioRaiseVolume", "rx-audio --vol-up", "Subir volumen"),
    (
        "XF86AudioLowerVolume",
        "rx-audio --vol-down",
        "Bajar volumen",
    ),
    ("XF86AudioMute", "rx-audio --toggle-mute", "Silenciar audio"),
    (
        "XF86MonBrightnessUp",
        "rx-power --brightness-up",
        "Subir brillo",
    ),
    (
        "XF86MonBrightnessDown",
        "rx-power --brightness-down",
        "Bajar brillo",
    ),
    ("Alt+F2", "rx-runner", "Ejecutar comando"),
    ("Control+Alt+T", "rx-terminal", "Terminal"),
    ("Meta+L", "rx-lock", "Bloquear pantalla"),
];

/// Migrate missing defaults once; a saved list also records deliberate removals.
pub fn shortcuts_with_hardware_defaults(mut content: String) -> String {
    if content
        .lines()
        .any(|line| line.trim() == HARDWARE_SHORTCUTS_SAVED)
    {
        return content;
    }
    let keys: Vec<_> = content
        .lines()
        .filter_map(|line| {
            let section = line.trim().strip_prefix('[')?.strip_suffix(']')?;
            let combo = section
                .rsplit_once('.')
                .filter(|(_, suffix)| suffix.chars().all(|c| c.is_ascii_digit()))
                .map_or(section, |(combo, _)| combo)
                .replace("%2B", "+")
                .replace("%2b", "+");
            Some(crate::commands::normalize_shortcut_combo(&combo))
        })
        .collect();
    for (index, (combo, command, label)) in HARDWARE_SHORTCUTS.iter().enumerate() {
        if !keys.contains(&crate::commands::normalize_shortcut_combo(combo)) {
            let _ = write!(
                content,
                "\n[{}.{}]\nComment={label}\nEnabled=true\nExec={command}\n",
                combo.replace('+', "%2B"),
                1000 + index
            );
        }
    }
    content
}

/// Reads ArenaDE shortcuts, importing the previous file only when the new one is absent.
pub fn load_shortcut_config(config_dir: &Path) -> std::io::Result<String> {
    use crate::security::{read_text, THEME_LIMIT};
    use std::io::{ErrorKind, Write};

    let dir = config_dir.join("arenade");
    let path = dir.join("globalkeyshortcuts.conf");
    match read_text(&path, THEME_LIMIT) {
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        result => return result,
    }

    let legacy = read_text(config_dir.join("lxqt/globalkeyshortcuts.conf"), THEME_LIMIT)?;
    std::fs::create_dir_all(&dir)?;
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(legacy.as_bytes())?;
    match pending.persist_noclobber(&path) {
        Ok(_) => Ok(legacy),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists => read_text(path, THEME_LIMIT),
        Err(err) => Err(err.error),
    }
}

pub fn is_menu_shortcut_command(command: &str) -> bool {
    command.rsplit('/').next() == Some("rx-menu")
        || command.starts_with("/panel/mainmenu")
        || command.starts_with("/panel/fancymenu")
}

pub fn shortcuts_with_menu_default(content: String) -> String {
    if content
        .lines()
        .any(|line| line.trim() == MENU_SHORTCUT_SAVED)
    {
        return content;
    }

    let mut migrated = String::new();
    let mut has_menu = false;
    for (index, section) in content.split("\n[").enumerate() {
        let menu_command = section.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            (matches!(key.trim(), "Exec" | "path") && is_menu_shortcut_command(value))
                .then_some(value)
        });
        if let Some(command) = menu_command {
            let header = section.trim_start_matches('[').to_ascii_lowercase();
            let legacy_default = command.starts_with("/panel/")
                && header.starts_with("alt%2bf1.")
                && !section.lines().any(|line| line.trim() == "Enabled=false");
            if legacy_default {
                continue;
            }
            has_menu = true;
        }
        if index != 0 {
            migrated.push_str("\n[");
        }
        migrated.push_str(section);
    }
    if !has_menu {
        migrated.insert_str(0, &format!("{DEFAULT_MENU_SHORTCUT}\n"));
    }
    migrated
}

/// Maximum number of configured autostart commands stored inline.
pub const MAX_AUTOSTART: usize = 8;

/// Browser content appearance; compositor decorations remain desktop-owned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowserAppearance {
    #[default]
    Automatic,
    Arena,
    Own,
}

impl BrowserAppearance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Arena => "arenade",
            Self::Own => "own",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "automatic" => Some(Self::Automatic),
            "arenade" => Some(Self::Arena),
            "own" => Some(Self::Own),
            _ => None,
        }
    }
}

/// Global configuration loaded at startup by `core-ui`, `rx-panel`, `rx-bg`, `rx-power`, and `rx-settings`.
#[derive(Clone, Debug, PartialEq)]
pub struct ArenaConfig {
    pub theme: Theme,
    pub window_material: crate::Material,
    pub browser_appearance: BrowserAppearance,
    pub menu_transparency: u8,
    pub menu_blur: bool,
    pub menu_follow_gtk: bool,
    pub auto_accent_from_wallpaper: bool,
    pub accent_window_border: bool,
    pub menu_color: Option<ColorRgba>,
    pub theme_preset: InlineStr<32>,
    pub icon_theme: InlineStr<64>,
    pub font_family: InlineStr<64>,
    pub font_antialias: bool,
    pub font_hinting: InlineStr<16>,
    pub font_dpi: u32,
    pub panel_height: u32,
    pub panel_position: InlineStr<16>,
    pub panel_icon_size: u32,
    pub panel_icon_theme: InlineStr<64>,
    pub panel_output: InlineStr<64>,
    pub panel_plugins: InlineStr<192>,
    pub quicklaunch: InlineStr<4096>,
    pub panel_menu_icon: crate::IconRef,
    pub panel_menu_show_text: bool,
    pub panel_hidable: bool,
    pub panel_locked: bool,
    pub panel_small_buttons: bool,
    pub panel_peek: bool,
    pub panel_badges: bool,
    pub panel_hidden_tray_icons: InlineStr<1024>,
    pub panel_taskbar_grouping: TaskbarGrouping,
    pub panel_taskbar_current_desktop: bool,
    pub panel_clock_show_date: bool,
    pub wallpaper_top: ColorRgba,
    pub wallpaper_bottom: ColorRgba,
    pub lock_appearance: crate::lock_appearance::LockAppearance,
    pub wallpaper_png: InlineStr<128>,
    pub wallpaper_mode: InlineStr<16>,
    pub terminal_cmd: InlineStr<64>,
    pub suspend_timeout_mins: u32,
    pub power_low_level: u32,
    pub power_critical_level: u32,
    pub power_critical_action: InlineStr<16>,
    pub power_notify_low: bool,
    pub power_lid_ac_action: InlineStr<16>,
    pub power_lid_bat_action: InlineStr<16>,
    pub power_lid_ignore_external: bool,
    pub power_idle_ac_dim_mins: u32,
    pub power_idle_ac_off_mins: u32,
    pub power_idle_ac_lock_mins: u32,
    pub power_idle_ac_suspend_mins: u32,
    pub power_idle_bat_dim_mins: u32,
    pub power_idle_bat_off_mins: u32,
    pub power_idle_bat_lock_mins: u32,
    pub power_button_action: InlineStr<16>,
    pub power_suspend_key_action: InlineStr<16>,
    pub cursor_theme: InlineStr<64>,
    pub cursor_size: u32,
    pub gtk_theme: InlineStr<64>,
    pub qt_platform_theme: InlineStr<64>,
    pub browser_cmd: InlineStr<64>,
    pub file_manager_cmd: InlineStr<64>,
    pub image_viewer_cmd: InlineStr<64>,
    pub window_manager: InlineStr<32>,
    pub screen_locker: InlineStr<64>,
    pub session_modules: InlineStr<192>,
    pub session_env: InlineStr<256>,
    pub startup_sound_enabled: bool,
    pub gtk_csd: bool,
    pub gtk_overlay_scrolling: bool,
    pub mouse_left_handed: bool,
    pub mouse_accel: f32,
    pub mouse_accel_profile: InlineStr<16>,
    pub mouse_double_click_ms: u32,
    pub mouse_scroll_lines: u32,
    pub touchpad_device: InlineStr<64>,
    pub touchpad_tapping: bool,
    pub touchpad_natural_scroll: bool,
    pub touchpad_disable_while_typing: bool,
    pub touchpad_scroll_method: InlineStr<16>,
    pub touchpad_horiz_scroll: bool,
    pub touchpad_middle_emulation: bool,
    pub kb_layout: InlineStr<32>,
    pub kb_variant: InlineStr<32>,
    pub kb_toggle_option: InlineStr<32>,
    pub kb_numlock: bool,
    pub kb_repeat_delay: u32,
    pub kb_repeat_rate: u32,
    pub notify_position: InlineStr<16>,
    pub notify_timeout_ms: u32,
    pub notify_dnd: bool,
    pub notify_width: u32,
    pub notify_spacing: u32,
    pub notify_screen: InlineStr<32>,
    pub notify_icon_size: u32,
    pub notify_show_actions: bool,
    pub notify_allow_markup: bool,
    pub notify_critical_persist: bool,
    pub notify_blacklist: InlineStr<192>,
    pub notify_unattended_max: u32,
    pub locale_lang: InlineStr<32>,
    pub locale_time: InlineStr<32>,
    pub locale_numeric: InlineStr<32>,
    pub locale_monetary: InlineStr<32>,
    pub locale_measurement: InlineStr<32>,
    pub locale_collate: InlineStr<32>,
    pub autostart: [InlineStr<128>; MAX_AUTOSTART],
    pub autostart_len: usize,
}

impl Default for ArenaConfig {
    fn default() -> Self {
        Self {
            window_material: crate::Material::default(),
            browser_appearance: BrowserAppearance::default(),
            menu_transparency: 20,
            menu_blur: true,
            menu_follow_gtk: true,
            auto_accent_from_wallpaper: false,
            accent_window_border: false,
            menu_color: None,
            theme: Theme::arena_dark(),
            theme_preset: InlineStr::from_str_truncate("arena-dark"),
            icon_theme: InlineStr::from_str_truncate("ArenaDE-Cobre"),
            font_family: InlineStr::from_str_truncate("Hack Nerd Font"),
            font_antialias: true,
            font_hinting: InlineStr::from_str_truncate("slight"),
            font_dpi: 96,
            panel_height: 48,
            panel_position: InlineStr::from_str_truncate("bottom"),
            panel_icon_size: 32,
            panel_icon_theme: InlineStr::from_str_truncate("ArenaDE-Cobre-Panel"),
            panel_output: InlineStr::new(),
            panel_plugins: InlineStr::from_str_truncate(
                "mainmenu,desktopswitch,quicklaunch,taskbar,cpuload,tray,kbindicator,clock,showdesktop",
            ),
            quicklaunch: InlineStr::from_str_truncate(
                "Archivos|rx-fm|system-file-manager;TArena|rx-terminal|rx-terminal;Firefox|firefox|firefox",
            ),
            panel_menu_icon: InlineStr::from_str_truncate("distro"),
            panel_menu_show_text: false,
            panel_hidable: false,
            panel_locked: false,
            panel_small_buttons: false,
            panel_peek: false,
            panel_badges: true,
            panel_hidden_tray_icons: InlineStr::new(),
            panel_taskbar_grouping: TaskbarGrouping::Always,
            panel_taskbar_current_desktop: false,
            panel_clock_show_date: true,
            wallpaper_top: ColorRgba::rgb(0x0B, 0x13, 0x2B),
            wallpaper_bottom: ColorRgba::rgb(0x1C, 0x25, 0x41),
            lock_appearance: Default::default(),
            wallpaper_png: InlineStr::new(),
            wallpaper_mode: InlineStr::from_str_truncate("zoom"),
            terminal_cmd: InlineStr::from_str_truncate("rx-terminal"),
            suspend_timeout_mins: 15,
            power_low_level: 20,
            power_critical_level: 5,
            power_critical_action: InlineStr::from_str_truncate("suspend"),
            power_notify_low: true,
            power_lid_ac_action: InlineStr::from_str_truncate("nothing"),
            power_lid_bat_action: InlineStr::from_str_truncate("suspend"),
            power_lid_ignore_external: true,
            power_idle_ac_dim_mins: 0,
            power_idle_ac_off_mins: 10,
            power_idle_ac_lock_mins: 0,
            power_idle_ac_suspend_mins: 0,
            power_idle_bat_dim_mins: 3,
            power_idle_bat_off_mins: 5,
            power_idle_bat_lock_mins: 10,
            power_button_action: InlineStr::from_str_truncate("ask"),
            power_suspend_key_action: InlineStr::from_str_truncate("suspend"),
            cursor_theme: InlineStr::from_str_truncate("capitaine-cursors"),
            cursor_size: 24,
            gtk_theme: InlineStr::from_str_truncate("Arena-Dark"),
            qt_platform_theme: InlineStr::from_str_truncate("qt6ct:qt5ct"),
            browser_cmd: InlineStr::from_str_truncate("firefox"),
            file_manager_cmd: InlineStr::from_str_truncate("rx-fm"),
            image_viewer_cmd: InlineStr::from_str_truncate("rx-image"),
            window_manager: InlineStr::from_str_truncate("kwin_wayland"),
            screen_locker: InlineStr::from_str_truncate("rx-lock"),
            session_modules: InlineStr::from_str_truncate(
                "rx-bg,rx-panel,rx-notify,rx-globalkeys,rx-power,rx-mount,rx-clip,rx-polkit,rx-net",
            ),
            session_env: InlineStr::from_str_truncate(
                "QT_QPA_PLATFORMTHEME=qt6ct:qt5ct;MOZ_ENABLE_WAYLAND=1",
            ),
            startup_sound_enabled: true,
            gtk_csd: true,
            gtk_overlay_scrolling: false,
            mouse_left_handed: false,
            mouse_accel: 0.0,
            mouse_accel_profile: InlineStr::from_str_truncate("adaptive"),
            mouse_double_click_ms: 400,
            mouse_scroll_lines: 3,
            touchpad_device: InlineStr::new(),
            touchpad_tapping: true,
            touchpad_natural_scroll: false,
            touchpad_disable_while_typing: true,
            touchpad_scroll_method: InlineStr::from_str_truncate("twofinger"),
            touchpad_horiz_scroll: true,
            touchpad_middle_emulation: false,
            kb_layout: InlineStr::from_str_truncate("us"),
            kb_variant: InlineStr::new(),
            kb_toggle_option: InlineStr::new(),
            kb_numlock: false,
            kb_repeat_delay: 600,
            kb_repeat_rate: 25,
            notify_position: InlineStr::from_str_truncate("top-right"),
            notify_timeout_ms: 5000,
            notify_dnd: false,
            notify_width: 340,
            notify_spacing: 8,
            notify_screen: InlineStr::new(),
            notify_icon_size: 32,
            notify_show_actions: true,
            notify_allow_markup: true,
            notify_critical_persist: true,
            notify_blacklist: InlineStr::new(),
            notify_unattended_max: 16,
            locale_lang: InlineStr::new(),
            locale_time: InlineStr::new(),
            locale_numeric: InlineStr::new(),
            locale_monetary: InlineStr::new(),
            locale_measurement: InlineStr::new(),
            locale_collate: InlineStr::new(),
            autostart: [InlineStr::new(); MAX_AUTOSTART],
            autostart_len: 0,
        }
    }
}

fn parse_hex_color(raw: &str) -> Option<ColorRgba> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some(ColorRgba::rgb(r, g, b))
}

fn parse_bool(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("true") || raw == "1" {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") || raw == "0" {
        Some(false)
    } else {
        None
    }
}

fn strip_quotes(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn split_toml_code_and_comment(raw: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some('"') if ch == '\\' => escaped = true,
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '#' => {
                let code_end = raw[..idx].trim_end().len();
                return (&raw[..code_end], &raw[code_end..]);
            }
            None => {}
        }
    }
    (raw.trim_end(), "")
}

fn strip_toml_comment(raw: &str) -> &str {
    split_toml_code_and_comment(raw).0.trim()
}

fn parse_schema_version(content: &str) -> Option<u32> {
    for raw_line in content.lines() {
        let line = strip_toml_comment(raw_line);
        if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
            continue;
        }
        if let Some((raw_key, raw_val)) = line.split_once('=') {
            if raw_key.trim() == "schema_version" {
                return strip_quotes(raw_val).parse::<u32>().ok();
            }
        }
    }
    None
}

fn resolve_config_path(
    arena_dir: Option<&OsStr>,
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = arena_dir {
        if dir.is_empty() {
            return None;
        }
        return Some(PathBuf::from(dir).join("config.toml"));
    }
    if let Some(xdg) = xdg_config_home.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("arenade/config.toml"));
    }
    let home = home.filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".config/arenade/config.toml"))
}

fn config_path_error() -> String {
    if matches!(std::env::var_os("ARENADE_CONFIG_DIR"), Some(v) if v.is_empty()) {
        "ARENADE_CONFIG_DIR is empty (isolated memory-only mode)".to_string()
    } else {
        "HOME environment variable is not set".to_string()
    }
}

impl ArenaConfig {
    /// Background opacity shown to the user: 100 is solid, 0 is transparent.
    pub fn menu_opacity(&self) -> u8 {
        100 - self.menu_transparency.min(100)
    }

    /// Stores opacity while preserving the existing transparency configuration key.
    pub fn set_menu_opacity(&mut self, opacity: u8) {
        self.menu_transparency = 100 - opacity.min(100);
    }

    /// Resolves the `config.toml` path honoring `ARENADE_CONFIG_DIR` (empty = isolated),
    /// `XDG_CONFIG_HOME`, and `$HOME/.config/arenade/config.toml`.
    #[must_use]
    pub fn config_path() -> Option<PathBuf> {
        resolve_config_path(
            std::env::var_os("ARENADE_CONFIG_DIR").as_deref(),
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
    }

    /// Returns the modification timestamp of `~/.config/arenade/config.toml`, if readable.
    #[must_use]
    pub fn config_mtime() -> Option<SystemTime> {
        let path = Self::config_path()?;
        std::fs::metadata(path).ok()?.modified().ok()
    }

    /// Loads `~/.config/arenade/config.toml` or returns defaults if missing/unreadable.
    #[must_use]
    pub fn load_or_default() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        match crate::security::read_text(path, crate::security::THEME_LIMIT) {
            Ok(text) => Self::parse_toml(&text),
            Err(_) => Self::default(),
        }
    }

    /// Computes consistent line height for a given font size.
    #[must_use]
    pub fn compute_line_height(font_size: f32) -> f32 {
        let clamped = font_size.clamp(9.0, 28.0);
        (clamped * 1.4).round().max(clamped + 4.0)
    }

    /// Formats `c` as `#rrggbb` in lowercase without heap allocations.
    #[must_use]
    pub fn format_hex_color(c: ColorRgba) -> InlineStr<16> {
        let mut out = InlineStr::new();
        let _ = write!(&mut out, "#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        out
    }

    /// Parses `#rrggbb` or `rrggbb` into an opaque [`ColorRgba`].
    #[must_use]
    pub fn parse_hex_color_str(raw: &str) -> Option<ColorRgba> {
        parse_hex_color(raw)
    }

    /// Returns the active slice of configured autostart commands.
    #[must_use]
    pub fn autostart_slice(&self) -> &[InlineStr<128>] {
        &self.autostart[..self.autostart_len.min(MAX_AUTOSTART)]
    }

    /// Appends an autostart command if non-empty, unique, and capacity allows.
    pub fn add_autostart(&mut self, cmd: &str) -> bool {
        let trimmed = cmd.trim();
        if trimmed.is_empty() || self.autostart_len >= MAX_AUTOSTART {
            return false;
        }
        let candidate = InlineStr::from_str_truncate(trimmed);
        if self.autostart_slice().contains(&candidate) {
            return false;
        }
        self.autostart[self.autostart_len] = candidate;
        self.autostart_len += 1;
        true
    }

    /// Removes the autostart entry at `index`, preserving relative order.
    pub fn remove_autostart(&mut self, index: usize) -> bool {
        if index >= self.autostart_len {
            return false;
        }
        for i in index..self.autostart_len - 1 {
            self.autostart[i] = self.autostart[i + 1];
        }
        self.autostart_len -= 1;
        self.autostart[self.autostart_len].clear();
        true
    }

    /// Removes all autostart entries.
    pub fn clear_autostart(&mut self) {
        for slot in &mut self.autostart {
            slot.clear();
        }
        self.autostart_len = 0;
    }

    /// Resolves the icon theme used exclusively by the bottom panel (`rx-panel`).
    ///
    /// If `panel_icon_theme` is explicitly configured, it takes precedence; otherwise,
    /// the composite package `"Psyhododo Fekete"` maps the panel to `"PsychoDodo-Sapphire"`
    /// while all other apps use `"Fekete"`.
    #[must_use]
    pub fn effective_panel_icon_theme(&self) -> &str {
        let explicit = self.panel_icon_theme.as_str().trim();
        let raw = if explicit.is_empty() {
            self.icon_theme.as_str().trim()
        } else {
            explicit
        };
        if raw.eq_ignore_ascii_case("Psyhododo Fekete") {
            "PsychoDodo-Sapphire"
        } else {
            raw
        }
    }

    /// Serializes this configuration into declarative TOML compatible with [`ArenaConfig::parse_toml`].
    #[must_use]
    pub fn to_toml_string(&self) -> String {
        let mut out = String::with_capacity(512);
        let _ = writeln!(
            out,
            "# ArenaDE declarative configuration (~/.config/arenade/config.toml)\n"
        );
        let _ = writeln!(out, "schema_version = {CONFIG_SCHEMA_VERSION}\n");
        let _ = writeln!(out, "[theme]");
        if !self.theme_preset.is_empty() {
            let _ = writeln!(out, "preset = \"{}\"", self.theme_preset.as_str());
        }
        if !self.icon_theme.is_empty() {
            let _ = writeln!(out, "icon_theme = \"{}\"", self.icon_theme.as_str());
        }
        let _ = writeln!(
            out,
            "bg_window = \"{}\"",
            Self::format_hex_color(self.theme.bg_window)
        );
        let _ = writeln!(
            out,
            "bg_panel = \"{}\"",
            Self::format_hex_color(self.theme.bg_panel)
        );
        let _ = writeln!(
            out,
            "bg_widget = \"{}\"",
            Self::format_hex_color(self.theme.bg_widget)
        );
        let _ = writeln!(
            out,
            "bg_hover = \"{}\"",
            Self::format_hex_color(self.theme.bg_hover)
        );
        let _ = writeln!(
            out,
            "bg_active = \"{}\"",
            Self::format_hex_color(self.theme.bg_active)
        );
        let _ = writeln!(
            out,
            "bg_tooltip = \"{}\"",
            Self::format_hex_color(self.theme.bg_tooltip)
        );
        let _ = writeln!(
            out,
            "border = \"{}\"",
            Self::format_hex_color(self.theme.border)
        );
        let _ = writeln!(
            out,
            "border_focus = \"{}\"",
            Self::format_hex_color(self.theme.border_focus)
        );
        let _ = writeln!(
            out,
            "separator = \"{}\"",
            Self::format_hex_color(self.theme.separator)
        );
        let _ = writeln!(
            out,
            "accent = \"{}\"",
            Self::format_hex_color(self.theme.accent)
        );
        let _ = writeln!(
            out,
            "text_on_accent = \"{}\"",
            Self::format_hex_color(self.theme.text_on_accent)
        );
        let _ = writeln!(
            out,
            "danger = \"{}\"",
            Self::format_hex_color(self.theme.danger)
        );
        let _ = writeln!(
            out,
            "text_primary = \"{}\"",
            Self::format_hex_color(self.theme.text_primary)
        );
        let _ = writeln!(
            out,
            "text_secondary = \"{}\"",
            Self::format_hex_color(self.theme.text_secondary)
        );
        let _ = writeln!(
            out,
            "text_tooltip = \"{}\"",
            Self::format_hex_color(self.theme.text_tooltip)
        );
        let _ = writeln!(
            out,
            "scrollbar_track = \"{}\"",
            Self::format_hex_color(self.theme.scrollbar_track)
        );
        let _ = writeln!(
            out,
            "scrollbar_thumb = \"{}\"",
            Self::format_hex_color(self.theme.scrollbar_thumb)
        );
        let _ = writeln!(
            out,
            "scrollbar_thumb_hover = \"{}\"",
            Self::format_hex_color(self.theme.scrollbar_thumb_hover)
        );
        let _ = writeln!(out, "is_dark = {}", self.theme.is_dark);
        let _ = writeln!(out, "border_radius = {:.1}", self.theme.border_radius);
        let _ = writeln!(out, "font_size = {:.1}", self.theme.font_size);
        let _ = writeln!(out, "font_family = \"{}\"", self.font_family.as_str());
        let _ = writeln!(out, "font_antialias = {}", self.font_antialias);
        let _ = writeln!(out, "font_hinting = \"{}\"", self.font_hinting.as_str());
        let _ = writeln!(out, "font_dpi = {}\n", self.font_dpi);

        let _ = writeln!(
            out,
            "window_material = \"{}\"",
            self.window_material.kind.as_str()
        );
        let _ = writeln!(
            out,
            "browser_appearance = \"{}\"",
            self.browser_appearance.as_str()
        );
        let _ = writeln!(out, "material_opacity = {}", self.window_material.opacity);
        let _ = writeln!(
            out,
            "material_blur_radius = {}",
            self.window_material.blur_radius
        );

        let _ = writeln!(out, "[menu]");
        let _ = writeln!(out, "menu_transparency = {}", self.menu_transparency);
        let _ = writeln!(out, "menu_blur = {}", self.menu_blur);
        let _ = writeln!(out, "menu_follow_gtk = {}", self.menu_follow_gtk);
        let _ = writeln!(
            out,
            "auto_accent_from_wallpaper = {}",
            self.auto_accent_from_wallpaper
        );
        let _ = writeln!(out, "accent_window_border = {}", self.accent_window_border);
        let _ = writeln!(
            out,
            "menu_color = {:?}\n",
            self.menu_color
                .map(Self::format_hex_color)
                .unwrap_or_default()
                .as_str()
        );
        let _ = writeln!(out, "[panel]");
        let _ = writeln!(out, "panel_height = {}", self.panel_height);
        let _ = writeln!(out, "panel_position = \"{}\"", self.panel_position.as_str());
        let _ = writeln!(out, "panel_icon_size = {}", self.panel_icon_size);
        let _ = writeln!(
            out,
            "panel_icon_theme = \"{}\"",
            self.panel_icon_theme.as_str()
        );
        let _ = writeln!(out, "panel_output = \"{}\"", self.panel_output.as_str());
        let _ = writeln!(out, "panel_plugins = \"{}\"", self.panel_plugins.as_str());
        let _ = writeln!(out, "quicklaunch = \"{}\"", self.quicklaunch.as_str());
        let _ = writeln!(
            out,
            "panel_menu_icon = \"{}\"",
            self.panel_menu_icon.as_str()
        );
        let _ = writeln!(out, "panel_menu_show_text = {}", self.panel_menu_show_text);
        let _ = writeln!(out, "panel_hidable = {}", self.panel_hidable);
        let _ = writeln!(out, "panel_locked = {}", self.panel_locked);
        let _ = writeln!(out, "panel_small_buttons = {}", self.panel_small_buttons);
        let _ = writeln!(out, "panel_peek = {}", self.panel_peek);
        let _ = writeln!(out, "panel_badges = {}", self.panel_badges);
        let _ = writeln!(
            out,
            "panel_hidden_tray_icons = \"{}\"",
            self.panel_hidden_tray_icons.as_str()
        );
        let _ = writeln!(
            out,
            "panel_taskbar_grouping = \"{}\"",
            self.panel_taskbar_grouping.as_str()
        );
        let _ = writeln!(
            out,
            "panel_taskbar_current_desktop = {}",
            self.panel_taskbar_current_desktop
        );
        let _ = writeln!(
            out,
            "panel_clock_show_date = {}",
            self.panel_clock_show_date
        );
        let _ = writeln!(out, "terminal = \"{}\"\n", self.terminal_cmd.as_str());

        self.lock_appearance.write_settings(&mut out);
        let _ = writeln!(out, "[wallpaper]");
        let _ = writeln!(
            out,
            "wallpaper_top = \"{}\"",
            Self::format_hex_color(self.wallpaper_top)
        );
        let _ = writeln!(
            out,
            "wallpaper_bottom = \"{}\"",
            Self::format_hex_color(self.wallpaper_bottom)
        );
        let _ = writeln!(out, "wallpaper_png = \"{}\"", self.wallpaper_png.as_str());
        let _ = writeln!(
            out,
            "wallpaper_mode = \"{}\"\n",
            self.wallpaper_mode.as_str()
        );

        let _ = writeln!(out, "[power]");
        let _ = writeln!(out, "suspend_timeout_mins = {}", self.suspend_timeout_mins);
        let _ = writeln!(out, "power_low_level = {}", self.power_low_level);
        let _ = writeln!(out, "power_critical_level = {}", self.power_critical_level);
        let _ = writeln!(
            out,
            "power_critical_action = \"{}\"",
            self.power_critical_action.as_str()
        );
        let _ = writeln!(out, "power_notify_low = {}", self.power_notify_low);
        let _ = writeln!(
            out,
            "power_lid_ac_action = \"{}\"",
            self.power_lid_ac_action.as_str()
        );
        let _ = writeln!(
            out,
            "power_lid_bat_action = \"{}\"",
            self.power_lid_bat_action.as_str()
        );
        let _ = writeln!(
            out,
            "power_lid_ignore_external = {}",
            self.power_lid_ignore_external
        );
        let _ = writeln!(
            out,
            "power_idle_ac_dim_mins = {}",
            self.power_idle_ac_dim_mins
        );
        let _ = writeln!(
            out,
            "power_idle_ac_off_mins = {}",
            self.power_idle_ac_off_mins
        );
        let _ = writeln!(
            out,
            "power_idle_ac_lock_mins = {}",
            self.power_idle_ac_lock_mins
        );
        let _ = writeln!(
            out,
            "power_idle_ac_suspend_mins = {}",
            self.power_idle_ac_suspend_mins
        );
        let _ = writeln!(
            out,
            "power_idle_bat_dim_mins = {}",
            self.power_idle_bat_dim_mins
        );
        let _ = writeln!(
            out,
            "power_idle_bat_off_mins = {}",
            self.power_idle_bat_off_mins
        );
        let _ = writeln!(
            out,
            "power_idle_bat_lock_mins = {}",
            self.power_idle_bat_lock_mins
        );
        let _ = writeln!(
            out,
            "power_button_action = \"{}\"",
            self.power_button_action.as_str()
        );
        let _ = writeln!(
            out,
            "power_suspend_key_action = \"{}\"\n",
            self.power_suspend_key_action.as_str()
        );

        let _ = writeln!(out, "[session]");
        let _ = writeln!(
            out,
            "startup_sound_enabled = {}",
            self.startup_sound_enabled
        );
        let _ = writeln!(out, "cursor_theme = \"{}\"", self.cursor_theme.as_str());
        let _ = writeln!(out, "cursor_size = {}", self.cursor_size);
        let _ = writeln!(out, "gtk_theme = \"{}\"", self.gtk_theme.as_str());
        let _ = writeln!(
            out,
            "qt_platform_theme = \"{}\"",
            self.qt_platform_theme.as_str()
        );
        let _ = writeln!(out, "browser = \"{}\"", self.browser_cmd.as_str());
        let _ = writeln!(out, "file_manager = \"{}\"", self.file_manager_cmd.as_str());
        let _ = writeln!(out, "image_viewer = \"{}\"", self.image_viewer_cmd.as_str());
        let _ = writeln!(out, "window_manager = \"{}\"", self.window_manager.as_str());
        let _ = writeln!(out, "screen_locker = \"{}\"", self.screen_locker.as_str());
        let _ = writeln!(
            out,
            "session_modules = \"{}\"",
            self.session_modules.as_str()
        );
        let _ = writeln!(out, "session_env = \"{}\"", self.session_env.as_str());
        let _ = writeln!(out, "gtk_csd = {}", self.gtk_csd);
        let _ = writeln!(
            out,
            "gtk_overlay_scrolling = {}\n",
            self.gtk_overlay_scrolling
        );

        let _ = writeln!(out, "[input]");
        let _ = writeln!(out, "mouse_left_handed = {}", self.mouse_left_handed);
        let _ = writeln!(out, "mouse_accel = {:.2}", self.mouse_accel);
        let _ = writeln!(
            out,
            "mouse_accel_profile = \"{}\"",
            self.mouse_accel_profile.as_str()
        );
        let _ = writeln!(
            out,
            "mouse_double_click_ms = {}",
            self.mouse_double_click_ms
        );
        let _ = writeln!(out, "mouse_scroll_lines = {}", self.mouse_scroll_lines);
        let _ = writeln!(
            out,
            "touchpad_device = \"{}\"",
            self.touchpad_device.as_str()
        );
        let _ = writeln!(out, "touchpad_tapping = {}", self.touchpad_tapping);
        let _ = writeln!(
            out,
            "touchpad_natural_scroll = {}",
            self.touchpad_natural_scroll
        );
        let _ = writeln!(
            out,
            "touchpad_disable_while_typing = {}",
            self.touchpad_disable_while_typing
        );
        let _ = writeln!(
            out,
            "touchpad_scroll_method = \"{}\"",
            self.touchpad_scroll_method.as_str()
        );
        let _ = writeln!(
            out,
            "touchpad_horiz_scroll = {}",
            self.touchpad_horiz_scroll
        );
        let _ = writeln!(
            out,
            "touchpad_middle_emulation = {}",
            self.touchpad_middle_emulation
        );
        let _ = writeln!(out, "kb_layout = \"{}\"", self.kb_layout.as_str());
        let _ = writeln!(out, "kb_variant = \"{}\"", self.kb_variant.as_str());
        let _ = writeln!(
            out,
            "kb_toggle_option = \"{}\"",
            self.kb_toggle_option.as_str()
        );
        let _ = writeln!(out, "kb_numlock = {}", self.kb_numlock);
        let _ = writeln!(out, "kb_repeat_delay = {}", self.kb_repeat_delay);
        let _ = writeln!(out, "kb_repeat_rate = {}\n", self.kb_repeat_rate);

        let _ = writeln!(out, "[notify]");
        let _ = writeln!(
            out,
            "notify_position = \"{}\"",
            self.notify_position.as_str()
        );
        let _ = writeln!(out, "notify_timeout_ms = {}", self.notify_timeout_ms);
        let _ = writeln!(out, "notify_dnd = {}", self.notify_dnd);
        let _ = writeln!(out, "notify_width = {}", self.notify_width);
        let _ = writeln!(out, "notify_spacing = {}", self.notify_spacing);
        let _ = writeln!(out, "notify_screen = \"{}\"", self.notify_screen.as_str());
        let _ = writeln!(out, "notify_icon_size = {}", self.notify_icon_size);
        let _ = writeln!(out, "notify_show_actions = {}", self.notify_show_actions);
        let _ = writeln!(out, "notify_allow_markup = {}", self.notify_allow_markup);
        let _ = writeln!(
            out,
            "notify_critical_persist = {}",
            self.notify_critical_persist
        );
        let _ = writeln!(
            out,
            "notify_blacklist = \"{}\"",
            self.notify_blacklist.as_str()
        );
        let _ = writeln!(
            out,
            "notify_unattended_max = {}\n",
            self.notify_unattended_max
        );

        let _ = writeln!(out, "[locale]");
        let _ = writeln!(out, "locale_lang = \"{}\"", self.locale_lang.as_str());
        let _ = writeln!(out, "locale_time = \"{}\"", self.locale_time.as_str());
        let _ = writeln!(out, "locale_numeric = \"{}\"", self.locale_numeric.as_str());
        let _ = writeln!(
            out,
            "locale_monetary = \"{}\"",
            self.locale_monetary.as_str()
        );
        let _ = writeln!(
            out,
            "locale_measurement = \"{}\"",
            self.locale_measurement.as_str()
        );
        let _ = writeln!(
            out,
            "locale_collate = \"{}\"\n",
            self.locale_collate.as_str()
        );

        let _ = writeln!(out, "[autostart]");
        let mut joined = String::new();
        for (idx, item) in self.autostart_slice().iter().enumerate() {
            if idx > 0 {
                joined.push(';');
            }
            joined.push_str(item.as_str());
        }
        let _ = writeln!(out, "autostart = \"{joined}\"");
        out
    }
}

struct GenEntry<'a> {
    section: &'a str,
    key: &'a str,
    line: &'a str,
    emitted: bool,
}

fn is_known_omitted_key(key: &str) -> bool {
    key.starts_with("lock_")
        || matches!(
            key,
            "preset"
                | "theme"
                | "icon_theme"
                | "autostart_apps"
                | "autostart_item"
                | "suspend_timeout"
        )
}

fn flush_section_remaining<'a>(section: &str, entries: &mut [GenEntry<'a>], out: &mut Vec<String>) {
    for entry in entries.iter_mut() {
        if !entry.emitted && entry.section == section {
            out.push(entry.line.to_string());
            entry.emitted = true;
        }
    }
}

fn merge_toml_preserving_comments(existing: &str, generated: &str) -> String {
    let mut entries: Vec<GenEntry<'_>> = Vec::new();
    let mut section_order: Vec<&str> = Vec::new();
    let mut gen_section = "";

    for raw_line in generated.lines() {
        let code = strip_toml_comment(raw_line);
        if code.is_empty() {
            continue;
        }
        if code.starts_with('[') && code.ends_with(']') {
            gen_section = code[1..code.len() - 1].trim();
            if !section_order.contains(&gen_section) {
                section_order.push(gen_section);
            }
            continue;
        }
        if let Some((raw_key, _)) = code.split_once('=') {
            let key = raw_key.trim();
            if !section_order.contains(&gen_section) {
                section_order.push(gen_section);
            }
            entries.push(GenEntry {
                section: gen_section,
                key,
                line: raw_line.trim_end(),
                emitted: false,
            });
        }
    }

    let mut out: Vec<String> = Vec::new();
    let mut pending_lines: Vec<String> = Vec::new();
    let mut current_section = "";
    let mut saw_top_content = false;

    for raw_line in existing.lines() {
        let (code_raw, comment_suffix) = split_toml_code_and_comment(raw_line);
        let code = code_raw.trim();

        if code.is_empty() {
            pending_lines.push(raw_line.trim_end().to_string());
            continue;
        }

        if code.starts_with('[') && code.ends_with(']') {
            let next_section = code[1..code.len() - 1].trim();
            if current_section.is_empty() && !saw_top_content {
                out.append(&mut pending_lines);
                let had_top = entries.iter().any(|e| !e.emitted && e.section.is_empty());
                flush_section_remaining("", &mut entries, &mut out);
                if had_top && out.last().is_some_and(|l| !l.is_empty()) {
                    out.push(String::new());
                }
            } else {
                flush_section_remaining(current_section, &mut entries, &mut out);
                out.append(&mut pending_lines);
            }
            current_section = next_section;
            out.push(raw_line.trim_end().to_string());
            if current_section == "theme" {
                let existing_has_preset = existing.lines().any(|l| {
                    strip_toml_comment(l)
                        .split_once('=')
                        .is_some_and(|(k, _)| matches!(k.trim(), "preset" | "theme"))
                });
                if !existing_has_preset {
                    if let Some(preset_entry) = entries
                        .iter_mut()
                        .find(|e| !e.emitted && e.section == "theme" && e.key == "preset")
                    {
                        out.push(preset_entry.line.to_string());
                        preset_entry.emitted = true;
                    }
                }
            }
            continue;
        }

        if let Some((raw_key, _)) = code.split_once('=') {
            let key = raw_key.trim();
            if current_section.is_empty() {
                saw_top_content = true;
            }
            let exact_idx = entries
                .iter()
                .position(|e| e.section == current_section && e.key == key);
            let any_idx = exact_idx.or_else(|| entries.iter().position(|e| e.key == key));

            if let Some(idx) = any_idx {
                if !entries[idx].emitted {
                    out.append(&mut pending_lines);
                    let mut line = entries[idx].line.to_string();
                    if !comment_suffix.is_empty() {
                        line.push_str(comment_suffix);
                    }
                    out.push(line);
                    entries[idx].emitted = true;
                }
                continue;
            }

            if is_known_omitted_key(key) {
                continue;
            }

            out.append(&mut pending_lines);
            out.push(raw_line.trim_end().to_string());
        } else {
            out.append(&mut pending_lines);
            out.push(raw_line.trim_end().to_string());
        }
    }

    if current_section.is_empty() && !saw_top_content {
        out.append(&mut pending_lines);
        flush_section_remaining("", &mut entries, &mut out);
    } else {
        flush_section_remaining(current_section, &mut entries, &mut out);
        out.append(&mut pending_lines);
    }

    for sec in section_order {
        let has_remaining = entries.iter().any(|e| !e.emitted && e.section == sec);
        if !has_remaining {
            continue;
        }
        if sec.is_empty() {
            let insert_at = out
                .iter()
                .position(|l| {
                    let t = l.trim();
                    !t.is_empty() && !t.starts_with('#')
                })
                .unwrap_or(out.len());
            let mut top_lines: Vec<String> = Vec::new();
            flush_section_remaining("", &mut entries, &mut top_lines);
            top_lines.push(String::new());
            out.splice(insert_at..insert_at, top_lines);
        } else {
            if !out.is_empty() && out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{sec}]"));
            flush_section_remaining(sec, &mut entries, &mut out);
        }
    }

    let mut result = out.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

fn write_atomic_0600(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut pending =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("tempfile failed: {e}"))?;
    pending
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod failed: {e}"))?;
    pending
        .as_file_mut()
        .write_all(bytes)
        .and_then(|()| pending.as_file_mut().flush())
        .map_err(|e| format!("write failed: {e}"))?;
    if let Err(err) = pending.as_file().sync_all() {
        if !matches!(err.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) {
            return Err(format!("fsync failed: {err}"));
        }
    }
    pending
        .persist(path)
        .map_err(|e| format!("persist {} failed: {}", path.display(), e.error))?;
    Ok(())
}

fn acquire_config_lock(path: &Path) -> Result<std::fs::File, String> {
    let mut lock_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("config.toml"));
    lock_name.push(".lock");
    let lock_path = path.with_file_name(lock_name);
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("open lock {} failed: {e}", lock_path.display()))?;
    let _ = lock_file.set_permissions(std::fs::Permissions::from_mode(0o600));
    rustix::fs::flock(&lock_file, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("flock {} failed: {e}", lock_path.display()))?;
    Ok(lock_file)
}

fn read_bounded_bytes(path: &Path, limit: usize) -> Result<Vec<u8>, std::io::Error> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "config exceeds size limit",
        ));
    }
    Ok(buf)
}

fn looks_like_corrupt_text(text: &str) -> bool {
    if text.contains('\0') {
        return true;
    }
    let mut has_non_comment_line = false;
    let mut has_toml_structure = false;
    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line);
        if line.is_empty() {
            continue;
        }
        has_non_comment_line = true;
        if (line.starts_with('[') && line.ends_with(']')) || line.contains('=') {
            has_toml_structure = true;
            break;
        }
    }
    has_non_comment_line && !has_toml_structure
}

fn quarantine_broken_config(path: &Path, raw: &[u8]) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let broken_path = path.with_file_name(format!("{stem}.broken-{ts}.toml"));
    if write_atomic_0600(&broken_path, raw).is_err() {
        let _ = std::fs::rename(path, &broken_path);
    }
}

fn backup_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("config.toml"));
    name.push(".bak");
    path.with_file_name(name)
}

impl ArenaConfig {
    fn save_locked(&self, path: &Path, existing_raw: Option<Vec<u8>>) -> Result<PathBuf, String> {
        let generated = self.to_toml_string();
        let final_content = match existing_raw {
            None => generated,
            Some(bytes) => match std::str::from_utf8(&bytes) {
                Ok(existing) if !looks_like_corrupt_text(existing) => {
                    if let Some(ver) = parse_schema_version(existing) {
                        if ver > CONFIG_SCHEMA_VERSION {
                            return Err(format!(
                                "refusing to overwrite config.toml with newer schema_version {ver} (supported: {CONFIG_SCHEMA_VERSION})"
                            ));
                        }
                    }
                    let bak_path = backup_path_for(path);
                    write_atomic_0600(&bak_path, bytes.as_slice())?;
                    merge_toml_preserving_comments(existing, &generated)
                }
                _ => {
                    quarantine_broken_config(path, &bytes);
                    generated
                }
            },
        };

        write_atomic_0600(path, final_content.as_bytes())?;
        Ok(path.to_path_buf())
    }

    /// Atomically saves this configuration to `path` with exclusive file locking, `0600`
    /// permissions, `.bak` backup, schema-version protection, and comment/unknown-key merging.
    pub fn save_to_path(&self, path: &Path) -> Result<PathBuf, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
        }
        let _lock = acquire_config_lock(path)?;
        let existing_raw = match read_bounded_bytes(path, crate::security::THEME_LIMIT) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) if err.kind() == ErrorKind::InvalidData => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("config");
                let _ = std::fs::rename(
                    path,
                    path.with_file_name(format!("{stem}.broken-{ts}.toml")),
                );
                None
            }
            Err(err) => return Err(format!("read {} failed: {err}", path.display())),
        };
        self.save_locked(path, existing_raw)
    }

    /// Atomically updates `path` under an exclusive lock (re-read -> mutate -> merge -> save)
    /// so concurrent writers do not clobber each other's settings.
    pub fn update_in_place<F>(path: &Path, mutate: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self),
    {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
        }
        let _lock = acquire_config_lock(path)?;
        let existing_raw = match read_bounded_bytes(path, crate::security::THEME_LIMIT) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) if err.kind() == ErrorKind::InvalidData => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("config");
                let _ = std::fs::rename(
                    path,
                    path.with_file_name(format!("{stem}.broken-{ts}.toml")),
                );
                None
            }
            Err(err) => return Err(format!("read {} failed: {err}", path.display())),
        };
        let mut cfg = match existing_raw
            .as_deref()
            .and_then(|b| std::str::from_utf8(b).ok())
        {
            Some(text) if !looks_like_corrupt_text(text) => Self::parse_toml(text),
            _ => Self::default(),
        };
        mutate(&mut cfg);
        cfg.save_locked(path, existing_raw)?;
        Ok(cfg)
    }

    /// Atomically updates the active `config.toml` under an exclusive lock.
    pub fn update<F>(mutate: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self),
    {
        let path = Self::config_path().ok_or_else(config_path_error)?;
        let cfg = Self::update_in_place(&path, mutate)?;
        let _ = crate::lock_appearance::sync_greeter_appearance(&cfg);
        Ok(cfg)
    }

    /// Writes this configuration to the active `config.toml` atomically, creating parent directories.
    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::config_path().ok_or_else(config_path_error)?;
        let saved = self.save_to_path(&path)?;
        let _ = crate::lock_appearance::sync_greeter_appearance(self);
        Ok(saved)
    }

    /// Parses key/value pairs from a TOML-like configuration string into [`ArenaConfig`].
    #[must_use]
    pub fn parse_toml(content: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in content.lines() {
            let line = strip_toml_comment(raw_line);
            if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = strip_quotes(raw_val);

            if key.starts_with("lock_") {
                cfg.lock_appearance.parse_setting(key, val);
            }
            match key {
                "browser_appearance" => {
                    if let Some(mode) = BrowserAppearance::parse(val) {
                        cfg.browser_appearance = mode;
                    }
                }
                "window_material" => {
                    if let Some(kind) = crate::MaterialKind::parse(val) {
                        cfg.window_material.kind = kind;
                    }
                }
                "material_opacity" => {
                    if let Ok(v) = val.parse::<u8>() {
                        cfg.window_material.opacity = v.min(100);
                    }
                }
                "material_blur_radius" => {
                    if let Ok(v) = val.parse::<u8>() {
                        cfg.window_material.blur_radius = v.min(48);
                    }
                }
                "menu_transparency" => {
                    if let Ok(v) = val.parse::<u8>() {
                        cfg.menu_transparency = v.min(100);
                    }
                }
                "menu_blur" => cfg.menu_blur = val == "true",
                "menu_follow_gtk" => cfg.menu_follow_gtk = val == "true",
                "auto_accent_from_wallpaper" => cfg.auto_accent_from_wallpaper = val == "true",
                "accent_window_border" => cfg.accent_window_border = val == "true",
                "menu_color" => cfg.menu_color = Self::parse_hex_color_str(val),
                "schema_version" => {}
                "preset" | "theme" if !val.is_empty() => {
                    cfg.theme_preset = InlineStr::from_str_truncate(val);
                    if let Some(mut preset_theme) = Theme::from_preset_name(val)
                        .or_else(|| crate::theme_loader::load_theme_by_spec(val))
                    {
                        preset_theme.font_size = cfg.theme.font_size;
                        preset_theme.line_height = cfg.theme.line_height;
                        cfg.theme = preset_theme;
                    }
                    if val.eq_ignore_ascii_case("system") || val.eq_ignore_ascii_case("auto") {
                        if let Some(icon_th) = crate::theme_loader::load_active_system_icon_theme()
                        {
                            cfg.icon_theme = InlineStr::from_str_truncate(&icon_th);
                        }
                    }
                }
                "icon_theme" if !val.is_empty() => {
                    cfg.icon_theme = InlineStr::from_str_truncate(val);
                }
                "font_family" if !val.is_empty() => {
                    cfg.font_family = InlineStr::from_str_truncate(val);
                }
                "font_antialias" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.font_antialias = b;
                    }
                }
                "font_hinting" => {
                    let lower = val.trim().to_ascii_lowercase();
                    if matches!(lower.as_str(), "none" | "slight" | "medium" | "full") {
                        cfg.font_hinting = InlineStr::from_str_truncate(&lower);
                    }
                }
                "font_dpi" => {
                    if let Ok(dpi) = val.parse::<u32>() {
                        cfg.font_dpi = dpi.clamp(72, 192);
                    }
                }
                "bg_window" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_window = c;
                    }
                }
                "bg_panel" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_panel = c;
                    }
                }
                "bg_widget" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_widget = c;
                    }
                }
                "bg_hover" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_hover = c;
                    }
                }
                "bg_active" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_active = c;
                    }
                }
                "bg_tooltip" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.bg_tooltip = c;
                    }
                }
                "border" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.border = c;
                    }
                }
                "border_focus" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.border_focus = c;
                    }
                }
                "separator" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.separator = c;
                    }
                }
                "accent" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.accent = c;
                    }
                }
                "text_on_accent" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.text_on_accent = c;
                    }
                }
                "danger" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.danger = c;
                    }
                }
                "text_primary" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.text_primary = c;
                    }
                }
                "text_secondary" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.text_secondary = c;
                    }
                }
                "text_tooltip" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.text_tooltip = c;
                    }
                }
                "scrollbar_track" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.scrollbar_track = c;
                    }
                }
                "scrollbar_thumb" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.scrollbar_thumb = c;
                    }
                }
                "scrollbar_thumb_hover" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.theme.scrollbar_thumb_hover = c;
                    }
                }
                "is_dark" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.theme.is_dark = b;
                    }
                }
                "border_radius" => {
                    if let Ok(r) = val.parse::<f32>() {
                        cfg.theme.border_radius = r.clamp(0.0, 16.0);
                    }
                }
                "font_size" => {
                    if let Ok(sz) = val.parse::<f32>() {
                        let clamped = sz.clamp(9.0, 28.0);
                        cfg.theme.font_size = clamped;
                        cfg.theme.line_height = Self::compute_line_height(clamped);
                    }
                }
                "panel_height" => {
                    if let Ok(h) = val.parse::<u32>() {
                        cfg.panel_height = h.clamp(20, 64);
                    }
                }
                "panel_position" => {
                    let lower = val.trim().to_ascii_lowercase();
                    if matches!(lower.as_str(), "bottom" | "top" | "left" | "right") {
                        cfg.panel_position = InlineStr::from_str_truncate(&lower);
                    }
                }
                "panel_icon_size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        cfg.panel_icon_size = sz.clamp(14, 48);
                    }
                }
                "panel_icon_theme" if !val.is_empty() => {
                    cfg.panel_icon_theme = InlineStr::from_str_truncate(val);
                }
                "panel_output" => {
                    cfg.panel_output = InlineStr::from_str_truncate(val);
                }
                "panel_plugins" if !val.is_empty() => {
                    cfg.panel_plugins = InlineStr::from_str_truncate(val);
                }
                "quicklaunch" => {
                    cfg.quicklaunch = InlineStr::from_str_truncate(val);
                }
                "panel_menu_icon" if !val.is_empty() => {
                    cfg.panel_menu_icon = InlineStr::from_str_truncate(val);
                }
                "panel_menu_show_text" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.panel_menu_show_text = b;
                    }
                }
                "panel_hidable" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.panel_hidable = b;
                    }
                }
                "panel_taskbar_grouping" => {
                    cfg.panel_taskbar_grouping = match val {
                        "when-full" => TaskbarGrouping::WhenFull,
                        "never" => TaskbarGrouping::Never,
                        _ => TaskbarGrouping::Always,
                    };
                }
                "panel_hidden_tray_icons" => {
                    cfg.panel_hidden_tray_icons = InlineStr::from_str_truncate(val);
                }
                "panel_badges" => {
                    if let Some(value) = parse_bool(val) {
                        cfg.panel_badges = value;
                    }
                }
                "panel_peek" => {
                    if let Some(value) = parse_bool(val) {
                        cfg.panel_peek = value;
                    }
                }
                "panel_small_buttons" => {
                    if let Some(value) = parse_bool(val) {
                        cfg.panel_small_buttons = value;
                    }
                }
                "panel_locked" => {
                    if let Some(value) = parse_bool(val) {
                        cfg.panel_locked = value;
                    }
                }
                "panel_taskbar_current_desktop" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.panel_taskbar_current_desktop = b;
                    }
                }
                "panel_clock_show_date" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.panel_clock_show_date = b;
                    }
                }
                "wallpaper_top" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.wallpaper_top = c;
                    }
                }
                "wallpaper_bottom" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.wallpaper_bottom = c;
                    }
                }
                "wallpaper_png" => {
                    cfg.wallpaper_png = InlineStr::from_str_truncate(val);
                }
                "wallpaper_mode" => {
                    let lower = val.trim().to_ascii_lowercase();
                    if matches!(lower.as_str(), "zoom" | "fit" | "stretch" | "center") {
                        cfg.wallpaper_mode = InlineStr::from_str_truncate(&lower);
                    }
                }
                "terminal" if !val.is_empty() => {
                    cfg.terminal_cmd = InlineStr::from_str_truncate(val);
                }
                "suspend_timeout_mins" | "suspend_timeout" => {
                    if let Ok(m) = val.parse::<u32>() {
                        cfg.suspend_timeout_mins = m.min(240);
                    }
                }
                "power_low_level" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_low_level = v.clamp(5, 50);
                    }
                }
                "power_critical_level" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_critical_level = v.clamp(2, 20);
                    }
                }
                "power_critical_action" => {
                    if matches!(val, "nothing" | "suspend" | "hibernate" | "poweroff") {
                        cfg.power_critical_action = InlineStr::from_str_truncate(val);
                    }
                }
                "power_notify_low" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.power_notify_low = b;
                    }
                }
                "power_lid_ac_action" => {
                    if matches!(
                        val,
                        "nothing" | "lock" | "suspend" | "hibernate" | "screenoff"
                    ) {
                        cfg.power_lid_ac_action = InlineStr::from_str_truncate(val);
                    }
                }
                "power_lid_bat_action" => {
                    if matches!(
                        val,
                        "nothing" | "lock" | "suspend" | "hibernate" | "screenoff"
                    ) {
                        cfg.power_lid_bat_action = InlineStr::from_str_truncate(val);
                    }
                }
                "power_lid_ignore_external" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.power_lid_ignore_external = b;
                    }
                }
                "power_idle_ac_dim_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_ac_dim_mins = v.min(240);
                    }
                }
                "power_idle_ac_off_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_ac_off_mins = v.min(240);
                    }
                }
                "power_idle_ac_lock_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_ac_lock_mins = v.min(240);
                    }
                }
                "power_idle_ac_suspend_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_ac_suspend_mins = v.min(240);
                    }
                }
                "power_idle_bat_dim_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_bat_dim_mins = v.min(240);
                    }
                }
                "power_idle_bat_off_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_bat_off_mins = v.min(240);
                    }
                }
                "power_idle_bat_lock_mins" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.power_idle_bat_lock_mins = v.min(240);
                    }
                }
                "power_button_action" => {
                    if matches!(
                        val,
                        "ask" | "nothing" | "lock" | "suspend" | "hibernate" | "poweroff"
                    ) {
                        cfg.power_button_action = InlineStr::from_str_truncate(val);
                    }
                }
                "power_suspend_key_action" => {
                    if matches!(val, "nothing" | "lock" | "suspend" | "hibernate") {
                        cfg.power_suspend_key_action = InlineStr::from_str_truncate(val);
                    }
                }
                "cursor_theme" if !val.is_empty() => {
                    cfg.cursor_theme = InlineStr::from_str_truncate(val);
                }
                "cursor_size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        cfg.cursor_size = sz.clamp(12, 96);
                    }
                }
                "gtk_theme" if !val.is_empty() => {
                    cfg.gtk_theme = InlineStr::from_str_truncate(val);
                }
                "qt_platform_theme" if !val.is_empty() => {
                    cfg.qt_platform_theme = InlineStr::from_str_truncate(val);
                }
                "browser" if !val.is_empty() => {
                    cfg.browser_cmd = InlineStr::from_str_truncate(val);
                }
                "file_manager" if !val.is_empty() => {
                    cfg.file_manager_cmd = InlineStr::from_str_truncate(val);
                }
                "image_viewer" if !val.is_empty() => {
                    cfg.image_viewer_cmd = InlineStr::from_str_truncate(if val == "lximage-qt" {
                        "rx-image"
                    } else {
                        val
                    });
                }
                "window_manager" if !val.is_empty() => {
                    cfg.window_manager = InlineStr::from_str_truncate(val);
                }
                "screen_locker" if !val.is_empty() => {
                    cfg.screen_locker = InlineStr::from_str_truncate(val);
                }
                "session_modules" => {
                    cfg.session_modules = InlineStr::from_str_truncate(val);
                }
                "startup_sound_enabled" => {
                    if let Some(enabled) = parse_bool(val) {
                        cfg.startup_sound_enabled = enabled;
                    }
                }
                "session_env" => {
                    cfg.session_env = InlineStr::from_str_truncate(val);
                }
                "gtk_csd" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.gtk_csd = b;
                    }
                }
                "gtk_overlay_scrolling" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.gtk_overlay_scrolling = b;
                    }
                }
                "mouse_left_handed" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.mouse_left_handed = b;
                    }
                }
                "mouse_accel" => {
                    if let Ok(a) = val.parse::<f32>() {
                        cfg.mouse_accel = a.clamp(-1.0, 1.0);
                    }
                }
                "mouse_accel_profile" => {
                    let lower = val.trim().to_ascii_lowercase();
                    if matches!(lower.as_str(), "adaptive" | "flat") {
                        cfg.mouse_accel_profile = InlineStr::from_str_truncate(&lower);
                    }
                }
                "mouse_double_click_ms" => {
                    if let Ok(ms) = val.parse::<u32>() {
                        cfg.mouse_double_click_ms = ms.clamp(100, 1000);
                    }
                }
                "mouse_scroll_lines" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.mouse_scroll_lines = n.clamp(1, 20);
                    }
                }
                "touchpad_device" => {
                    cfg.touchpad_device = InlineStr::from_str_truncate(val);
                }
                "touchpad_scroll_method" => {
                    let lower = val.trim().to_ascii_lowercase();
                    if matches!(lower.as_str(), "twofinger" | "edge" | "none") {
                        cfg.touchpad_scroll_method = InlineStr::from_str_truncate(&lower);
                    }
                }
                "touchpad_horiz_scroll" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.touchpad_horiz_scroll = b;
                    }
                }
                "touchpad_middle_emulation" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.touchpad_middle_emulation = b;
                    }
                }
                "kb_toggle_option" => {
                    cfg.kb_toggle_option = InlineStr::from_str_truncate(val);
                }
                "kb_numlock" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.kb_numlock = b;
                    }
                }
                "touchpad_tapping" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.touchpad_tapping = b;
                    }
                }
                "touchpad_natural_scroll" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.touchpad_natural_scroll = b;
                    }
                }
                "touchpad_disable_while_typing" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.touchpad_disable_while_typing = b;
                    }
                }
                "kb_layout" => {
                    if !val.is_empty() {
                        cfg.kb_layout = InlineStr::from_str_truncate(val);
                    }
                }
                "kb_variant" => {
                    cfg.kb_variant = InlineStr::from_str_truncate(val);
                }
                "kb_repeat_delay" => {
                    if let Ok(d) = val.parse::<u32>() {
                        cfg.kb_repeat_delay = d.clamp(100, 2000);
                    }
                }
                "kb_repeat_rate" => {
                    if let Ok(r) = val.parse::<u32>() {
                        cfg.kb_repeat_rate = r.clamp(5, 100);
                    }
                }
                "notify_position" => {
                    if matches!(
                        val,
                        "top-right"
                            | "top-left"
                            | "top-center"
                            | "bottom-right"
                            | "bottom-left"
                            | "bottom-center"
                    ) {
                        cfg.notify_position = InlineStr::from_str_truncate(val);
                    }
                }
                "notify_timeout_ms" => {
                    if let Ok(ms) = val.parse::<u32>() {
                        cfg.notify_timeout_ms = ms.clamp(1000, 30_000);
                    }
                }
                "notify_dnd" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.notify_dnd = b;
                    }
                }
                "notify_width" => {
                    if let Ok(w) = val.parse::<u32>() {
                        cfg.notify_width = w.clamp(240, 600);
                    }
                }
                "notify_spacing" => {
                    if let Ok(sp) = val.parse::<u32>() {
                        cfg.notify_spacing = sp.clamp(2, 32);
                    }
                }
                "notify_screen" => {
                    cfg.notify_screen = InlineStr::from_str_truncate(val);
                }
                "notify_icon_size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        cfg.notify_icon_size = sz.clamp(16, 64);
                    }
                }
                "notify_show_actions" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.notify_show_actions = b;
                    }
                }
                "notify_allow_markup" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.notify_allow_markup = b;
                    }
                }
                "notify_critical_persist" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.notify_critical_persist = b;
                    }
                }
                "notify_blacklist" => {
                    cfg.notify_blacklist = InlineStr::from_str_truncate(val);
                }
                "notify_unattended_max" => {
                    if let Ok(m) = val.parse::<u32>() {
                        cfg.notify_unattended_max = m.clamp(0, 64);
                    }
                }
                "locale_lang" => {
                    cfg.locale_lang = InlineStr::from_str_truncate(val);
                }
                "locale_time" => {
                    cfg.locale_time = InlineStr::from_str_truncate(val);
                }
                "locale_numeric" => {
                    cfg.locale_numeric = InlineStr::from_str_truncate(val);
                }
                "locale_monetary" => {
                    cfg.locale_monetary = InlineStr::from_str_truncate(val);
                }
                "locale_measurement" => {
                    cfg.locale_measurement = InlineStr::from_str_truncate(val);
                }
                "locale_collate" => {
                    cfg.locale_collate = InlineStr::from_str_truncate(val);
                }
                "autostart" | "autostart_apps" => {
                    cfg.clear_autostart();
                    let trimmed = val.trim();
                    let inner =
                        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2
                        {
                            &trimmed[1..trimmed.len() - 1]
                        } else {
                            trimmed
                        };
                    for part in inner.split([',', ';']) {
                        let item = strip_quotes(part);
                        let _ = cfg.add_autostart(item);
                    }
                }
                "autostart_item" => {
                    let _ = cfg.add_autostart(val);
                }
                _ => {}
            }
        }
        cfg
    }

    /// Default declarative configuration synced with Kali Dark LXQt tokens.
    #[must_use]
    pub const fn default_toml() -> &'static str {
        "\
# ArenaDE declarative configuration (~/.config/arenade/config.toml)

[theme]
preset = \"arena-dark\"
icon_theme = \"ArenaDE-Cobre\"
bg_window = \"#201e1f\"
bg_panel = \"#242223\"
bg_widget = \"#292627\"
bg_hover = \"#343032\"
bg_active = \"#3a3537\"
bg_tooltip = \"#2c292a\"
border = \"#3a3638\"
border_focus = \"#ed91aa\"
separator = \"#332f31\"
accent = \"#ed91aa\"
text_on_accent = \"#1a1216\"
danger = \"#c42b1c\"
text_primary = \"#f5f2f3\"
text_secondary = \"#b5aeb1\"
text_tooltip = \"#f5f2f3\"
scrollbar_track = \"#201e1f\"
scrollbar_thumb = \"#544e51\"
scrollbar_thumb_hover = \"#7a7276\"
is_dark = true
border_radius = 8.0
font_size = 14.0

[panel]
panel_height = 48
panel_position = \"bottom\"
panel_icon_size = 32
panel_icon_theme = \"ArenaDE-Cobre-Panel\"
panel_output = \"\"
panel_plugins = \"mainmenu,desktopswitch,quicklaunch,taskbar,cpuload,tray,kbindicator,clock,showdesktop\"
quicklaunch = \"Archivos|rx-fm|system-file-manager;TArena|rx-terminal|rx-terminal;Firefox|firefox|firefox\"
panel_menu_icon = \"distro\"
panel_clock_show_date = true
terminal = \"rx-terminal\"

[wallpaper]
wallpaper_top = \"#0b132b\"
wallpaper_bottom = \"#1c2541\"
wallpaper_png = \"\"

[power]
suspend_timeout_mins = 15

[session]
startup_sound_enabled = true
cursor_theme = \"capitaine-cursors\"
cursor_size = 24
gtk_theme = \"Arena-Dark\"
qt_platform_theme = \"qt6ct:qt5ct\"
browser = \"firefox\"
gtk_csd = true
gtk_overlay_scrolling = false

[input]
mouse_left_handed = false
mouse_accel = 0.00
touchpad_tapping = true
touchpad_natural_scroll = false
touchpad_disable_while_typing = true

[autostart]
autostart = \"\"
"
    }

    /// Loads `~/.config/arenade/config.toml`, or seeds defaults from GTK settings
    /// on first run when `config.toml` does not yet exist.
    #[must_use]
    pub fn load_or_migrate_legacy() -> Self {
        if let Some(path) = Self::config_path() {
            if let Ok(text) = crate::security::read_text(&path, crate::security::THEME_LIMIT) {
                return Self::parse_toml(&text);
            }
        }
        let mut cfg = Self::default();
        if let Some(home) = std::env::var_os("HOME") {
            let base = PathBuf::from(home).join(".config");
            if let Ok(gtk_raw) = crate::security::read_text(
                base.join("gtk-3.0/settings.ini"),
                crate::security::THEME_LIMIT,
            ) {
                cfg.apply_legacy_gtk_ini(&gtk_raw);
            }
        }
        cfg
    }

    fn apply_legacy_gtk_ini(&mut self, raw: &str) {
        for line in raw.lines() {
            let trimmed = line.trim();
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "gtk-theme-name" if !val.is_empty() => {
                    self.gtk_theme = InlineStr::from_str_truncate(val);
                }
                "gtk-cursor-theme-name"
                    if self.cursor_theme.as_str() == "capitaine-cursors" && !val.is_empty() =>
                {
                    self.cursor_theme = InlineStr::from_str_truncate(val);
                }
                "gtk-cursor-theme-size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        self.cursor_size = sz.clamp(12, 96);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Locates an executable in `PATH`, `~/.local/bin`, `/usr/local/bin`, or `/usr/bin`.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = std::path::Path::new(trimmed);
    if direct.is_absolute() || trimmed.contains('/') {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    if let Some(home) = std::env::var_os("HOME") {
        let local_bin = PathBuf::from(home).join(".local/bin").join(trimmed);
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    for sys_dir in ["/usr/local/bin", "/usr/bin", "/bin"] {
        let candidate = std::path::Path::new(sys_dir).join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Resolves the active screen-locker command, preferring `rx-dm` (with `kruel-dm` fallback)
/// whenever it is installed unless the user explicitly chose another existing external locker.
pub fn resolve_screen_locker_cmd(configured: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() && trimmed != "rx-lock" {
        if let Some(path) = find_executable(trimmed) {
            return path.to_string_lossy().into_owned();
        }
    }
    if let Some(rx_dm) = find_executable("rx-dm") {
        return rx_dm.to_string_lossy().into_owned();
    }
    if let Some(kruel) = find_executable("kruel-dm") {
        return kruel.to_string_lossy().into_owned();
    }
    if let Some(rx_lock) = find_executable("rx-lock") {
        return rx_lock.to_string_lossy().into_owned();
    }
    "rx-lock".to_string()
}

/// Spawns the configured screen-locker detached (preferring `rx-dm`).
pub fn spawn_screen_locker() -> bool {
    let cfg = ArenaConfig::load_or_default();
    let cmd = resolve_screen_locker_cmd(cfg.screen_locker.as_str());
    let ok = std::process::Command::new(&cmd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok();
    if ok {
        return true;
    }
    if let Some(rx_lock) = find_executable("rx-lock") {
        return std::process::Command::new(rx_lock)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn browser_appearance_defaults_and_roundtrips() {
        assert_eq!(
            ArenaConfig::parse_toml("").browser_appearance,
            BrowserAppearance::Automatic
        );
        for mode in [
            BrowserAppearance::Automatic,
            BrowserAppearance::Arena,
            BrowserAppearance::Own,
        ] {
            let cfg = ArenaConfig {
                browser_appearance: mode,
                ..ArenaConfig::default()
            };
            assert_eq!(
                ArenaConfig::parse_toml(&cfg.to_toml_string()).browser_appearance,
                mode
            );
        }
        assert_eq!(
            ArenaConfig::parse_toml("browser_appearance = \"invalid\"").browser_appearance,
            BrowserAppearance::Automatic
        );
    }

    #[test]
    fn startup_sound_preserves_legacy_default_and_roundtrips_disabled() {
        assert!(super::ArenaConfig::parse_toml("[session]\n").startup_sound_enabled);
        let cfg = super::ArenaConfig {
            startup_sound_enabled: false,
            ..super::ArenaConfig::default()
        };
        let raw = cfg.to_toml_string();
        assert!(raw.contains("startup_sound_enabled = false"));
        assert!(!super::ArenaConfig::parse_toml(&raw).startup_sound_enabled);
        assert!(
            super::ArenaConfig::parse_toml("startup_sound_enabled = invalid").startup_sound_enabled
        );
    }

    use super::*;
    use std::sync::Arc;

    #[test]
    fn imports_shortcuts_once_into_arena_config() {
        let root = tempfile::tempdir().unwrap();
        let legacy_dir = root.path().join("lxqt");
        std::fs::create_dir(&legacy_dir).unwrap();
        let legacy = legacy_dir.join("globalkeyshortcuts.conf");
        std::fs::write(&legacy, DEFAULT_MENU_SHORTCUT).unwrap();

        assert_eq!(
            load_shortcut_config(root.path()).unwrap(),
            DEFAULT_MENU_SHORTCUT
        );
        let active = root.path().join("arenade/globalkeyshortcuts.conf");
        assert_eq!(
            std::fs::read_to_string(&active).unwrap(),
            DEFAULT_MENU_SHORTCUT
        );
        std::fs::write(&active, "[General]\n").unwrap();
        std::fs::remove_file(&legacy).unwrap();
        assert_eq!(load_shortcut_config(root.path()).unwrap(), "[General]\n");
    }

    #[test]
    fn uses_native_image_viewer_and_preserves_alternative() {
        assert_eq!(ArenaConfig::default().image_viewer_cmd.as_str(), "rx-image");
        assert_eq!(
            ArenaConfig::parse_toml("[session]\nimage_viewer = \"lximage-qt\"")
                .image_viewer_cmd
                .as_str(),
            "rx-image",
        );
        assert_eq!(
            ArenaConfig::parse_toml("[session]\nimage_viewer = \"imv\"")
                .image_viewer_cmd
                .as_str(),
            "imv",
        );
    }

    #[test]
    fn parses_custom_colors_panel_height_and_wallpaper() {
        let toml = "\
[theme]
accent = \"#112233\" # comment
font_size = 12.0
[panel]
panel_height = 40
terminal = \"alacritty\"
[wallpaper]
wallpaper_top = \"#010203\"
wallpaper_bottom = \"#040506\"
[power]
suspend_timeout_mins = 30
[autostart]
autostart = [\"nm-applet\", \"kitty\"]
";
        let cfg = ArenaConfig::parse_toml(toml);
        assert_eq!(cfg.theme.accent, ColorRgba::rgb(0x11, 0x22, 0x33));
        assert_eq!(cfg.theme.font_size, 12.0);
        assert_eq!(cfg.panel_height, 40);
        assert_eq!(cfg.terminal_cmd.as_str(), "alacritty");
        assert_eq!(cfg.wallpaper_top, ColorRgba::rgb(0x01, 0x02, 0x03));
        assert_eq!(cfg.wallpaper_bottom, ColorRgba::rgb(0x04, 0x05, 0x06));
        assert_eq!(cfg.suspend_timeout_mins, 30);
        assert_eq!(cfg.autostart_slice().len(), 2);
        assert_eq!(cfg.autostart_slice()[0].as_str(), "nm-applet");
        assert_eq!(cfg.autostart_slice()[1].as_str(), "kitty");
    }

    #[test]
    fn roundtrip_toml_preserves_theme_power_and_autostart() {
        let mut cfg = ArenaConfig::default();
        cfg.theme.accent = ColorRgba::rgb(0x3B, 0x82, 0xF6);
        cfg.theme.font_size = 16.0;
        cfg.theme.line_height = ArenaConfig::compute_line_height(16.0);
        cfg.panel_height = 38;
        cfg.terminal_cmd = InlineStr::from_str_truncate("alacritty");
        cfg.suspend_timeout_mins = 45;
        cfg.cursor_theme = InlineStr::from_str_truncate("Oxygen_Black");
        cfg.cursor_size = 32;
        cfg.gtk_theme = InlineStr::from_str_truncate("Breeze-Dark");
        cfg.qt_platform_theme = InlineStr::from_str_truncate("qt6ct");
        cfg.browser_cmd = InlineStr::from_str_truncate("chromium");
        cfg.gtk_csd = true;
        cfg.gtk_overlay_scrolling = true;
        cfg.mouse_left_handed = true;
        cfg.mouse_accel = 0.25;
        cfg.touchpad_tapping = false;
        cfg.touchpad_natural_scroll = true;
        cfg.touchpad_disable_while_typing = false;
        assert!(cfg.add_autostart("rx-runner"));
        assert!(cfg.add_autostart("kitty --title notes"));
        assert!(!cfg.add_autostart("rx-runner"));

        let serialized = cfg.to_toml_string();
        let reparsed = ArenaConfig::parse_toml(&serialized);
        assert_eq!(reparsed, cfg);

        assert!(cfg.remove_autostart(0));
        assert_eq!(cfg.autostart_slice().len(), 1);
        assert_eq!(cfg.autostart_slice()[0].as_str(), "kitty --title notes");

        let default_reparsed = ArenaConfig::parse_toml(ArenaConfig::default_toml());
        // The checked-in template explicitly selects 14 px; the theme preset has
        // independent typography defaults. Test the template without changing either.
        let mut template_expected = ArenaConfig::default();
        template_expected.theme.font_size = 14.0;
        template_expected.theme.line_height = ArenaConfig::compute_line_height(14.0);
        assert_eq!(default_reparsed, template_expected);
    }

    #[test]
    fn resolve_config_path_honors_override_empty_isolation_and_xdg() {
        assert_eq!(
            resolve_config_path(
                Some(OsStr::new("")),
                Some(OsStr::new("/tmp/xdg")),
                Some(OsStr::new("/home/u")),
            ),
            None
        );
        assert_eq!(
            resolve_config_path(
                Some(OsStr::new("/tmp/custom-arenade")),
                Some(OsStr::new("/tmp/xdg")),
                Some(OsStr::new("/home/u")),
            ),
            Some(PathBuf::from("/tmp/custom-arenade/config.toml"))
        );
        assert_eq!(
            resolve_config_path(
                None,
                Some(OsStr::new("/tmp/xdg")),
                Some(OsStr::new("/home/u")),
            ),
            Some(PathBuf::from("/tmp/xdg/arenade/config.toml"))
        );
        assert_eq!(
            resolve_config_path(None, None, Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/arenade/config.toml"))
        );
    }

    #[test]
    fn save_to_path_is_atomic_creates_backup_0600_and_preserves_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let initial = "\
# Mi cabecera personalizada

[theme]
accent = \"#112233\"  # color favorito
unknown_theme_flag = \"keep-me\"

[panel]
panel_height = 40
";
        std::fs::write(&path, initial).unwrap();

        let mut cfg = ArenaConfig::parse_toml(initial);
        cfg.panel_height = 36;
        cfg.theme.accent = ColorRgba::rgb(0xAA, 0xBB, 0xCC);
        cfg.save_to_path(&path).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let bak_path = dir.path().join("config.toml.bak");
        assert_eq!(std::fs::read_to_string(&bak_path).unwrap(), initial);

        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# Mi cabecera personalizada"));
        assert!(saved.contains("schema_version = 1"));
        assert!(saved.contains("accent = \"#aabbcc\"  # color favorito"));
        assert!(saved.contains("unknown_theme_flag = \"keep-me\""));
        assert!(saved.contains("panel_height = 36"));

        let reparsed = ArenaConfig::parse_toml(&saved);
        assert_eq!(reparsed.panel_height, 36);
        assert_eq!(reparsed.theme.accent, ColorRgba::rgb(0xAA, 0xBB, 0xCC));
    }

    #[test]
    fn concurrent_update_in_place_preserves_all_threads_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = Arc::new(dir.path().join("config.toml"));
        ArenaConfig::default().save_to_path(&path).unwrap();

        let mut handles = Vec::new();
        let p1 = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            ArenaConfig::update_in_place(&p1, |c| c.panel_height = 34).unwrap();
        }));
        let p2 = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            ArenaConfig::update_in_place(&p2, |c| c.suspend_timeout_mins = 77).unwrap();
        }));
        let p3 = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            ArenaConfig::update_in_place(&p3, |c| {
                c.terminal_cmd = InlineStr::from_str_truncate("rx-terminal");
            })
            .unwrap();
        }));
        let p4 = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            ArenaConfig::update_in_place(&p4, |c| c.notify_dnd = true).unwrap();
        }));

        for h in handles {
            h.join().unwrap();
        }

        let final_cfg = ArenaConfig::parse_toml(&std::fs::read_to_string(&*path).unwrap());
        assert_eq!(final_cfg.panel_height, 34);
        assert_eq!(final_cfg.suspend_timeout_mins, 77);
        assert_eq!(final_cfg.terminal_cmd.as_str(), "rx-terminal");
        assert!(final_cfg.notify_dnd);
    }

    #[test]
    fn save_to_path_refuses_newer_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let newer = "schema_version = 999\n[panel]\npanel_height = 50\n";
        std::fs::write(&path, newer).unwrap();

        let err = ArenaConfig::default().save_to_path(&path).unwrap_err();
        assert!(err.contains("schema_version 999"), "unexpected err: {err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    #[test]
    fn save_to_path_quarantines_corrupt_non_utf8_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let junk = [0xFFu8, 0xFE, 0x00, 0x01, 0x80];
        std::fs::write(&path, junk).unwrap();

        let cfg = ArenaConfig {
            panel_height: 42,
            ..ArenaConfig::default()
        };
        cfg.save_to_path(&path).unwrap();

        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(ArenaConfig::parse_toml(&saved).panel_height, 42);

        let broken_found = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("config.broken-") && name.ends_with(".toml")
            });
        assert!(broken_found, "expected quarantined broken config file");
    }
}
