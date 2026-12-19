#![forbid(unsafe_code)]

//! Windows Terminal-compatible settings model (`settings.json`), official color schemes,
//! and auto-detected Linux shell profiles (Zsh primary, Bash, PowerShell, Fish, Sh).

use std::path::{Path, PathBuf};

use core_arena::InlineStr;
use core_ui::{ColorRgba, Language};

use super::json::{parse_jsonc, to_json_pretty, JsonValue};

pub(crate) const ZSH_GUID: &str = "{a3f8e101-7b4d-4c89-9a10-000000000001}";
pub(crate) const BASH_GUID: &str = "{a3f8e101-7b4d-4c89-9a10-000000000002}";
pub(crate) const PWSH_GUID: &str = "{a3f8e101-7b4d-4c89-9a10-000000000003}";
pub(crate) const FISH_GUID: &str = "{a3f8e101-7b4d-4c89-9a10-000000000004}";
pub(crate) const SH_GUID: &str = "{a3f8e101-7b4d-4c89-9a10-000000000005}";

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum AppTheme {
    #[default]
    Dark,
    Light,
    System,
}

impl AppTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" | "claro" => Self::Light,
            "system" | "sistema" => Self::System,
            _ => Self::Dark,
        }
    }

    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Dark => true,
            Self::Light => false,
            Self::System => system_dark,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum CursorShape {
    #[default]
    Bar,
    Vintage,
    Underscore,
    FilledBox,
    EmptyBox,
    DoubleUnderscore,
}

impl CursorShape {
    pub const ALL: [Self; 6] = [
        Self::Bar,
        Self::Vintage,
        Self::Underscore,
        Self::FilledBox,
        Self::EmptyBox,
        Self::DoubleUnderscore,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Vintage => "vintage",
            Self::Underscore => "underscore",
            Self::FilledBox => "filledBox",
            Self::EmptyBox => "emptyBox",
            Self::DoubleUnderscore => "doubleUnderscore",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bar" | "beam" => Self::Bar,
            "vintage" => Self::Vintage,
            "underscore" | "underline" => Self::Underscore,
            "filledbox" | "block" => Self::FilledBox,
            "emptybox" => Self::EmptyBox,
            "doubleunderscore" => Self::DoubleUnderscore,
            _ => Self::Bar,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum TabWidthMode {
    #[default]
    Equal,
    TitleLength,
    Compact,
}

impl TabWidthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::TitleLength => "titleLength",
            Self::Compact => "compact",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "titlelength" => Self::TitleLength,
            "compact" => Self::Compact,
            _ => Self::Equal,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum ProfileIcon {
    #[default]
    Zsh,
    Bash,
    PowerShell,
    Fish,
    Linux,
    Root,
}

impl ProfileIcon {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::PowerShell => "powershell",
            Self::Fish => "fish",
            Self::Linux => "linux",
            Self::Root => "root",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "zsh" => Self::Zsh,
            "bash" => Self::Bash,
            "powershell" | "pwsh" => Self::PowerShell,
            "fish" => Self::Fish,
            "root" | "shield" => Self::Root,
            _ => Self::Linux,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ColorScheme {
    pub name: InlineStr<64>,
    pub background: ColorRgba,
    pub foreground: ColorRgba,
    pub cursor_color: ColorRgba,
    pub selection_background: ColorRgba,
    pub ansi: [[u8; 3]; 16],
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Profile {
    pub guid: InlineStr<48>,
    pub name: InlineStr<64>,
    pub commandline: InlineStr<256>,
    pub starting_directory: InlineStr<256>,
    pub icon: ProfileIcon,
    pub color_scheme: InlineStr<64>,
    pub font_face: InlineStr<128>,
    pub font_size: u8,
    pub opacity: u8,
    pub use_acrylic: bool,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    pub padding: u8,
    pub history_size: usize,
    pub tab_color: Option<ColorRgba>,
    pub unfocused_opacity: f32,
    pub hidden: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            guid: InlineStr::from_str_truncate(ZSH_GUID),
            name: InlineStr::from_str_truncate("Zsh"),
            commandline: InlineStr::from_str_truncate("/usr/bin/zsh"),
            starting_directory: InlineStr::from_str_truncate("~"),
            icon: ProfileIcon::Zsh,
            color_scheme: InlineStr::from_str_truncate("Kitty Default"),
            font_face: InlineStr::from_str_truncate("Hack Nerd Font"),
            font_size: 11,
            opacity: 80,
            use_acrylic: true,
            cursor_shape: CursorShape::Bar,
            cursor_blink: true,
            padding: 8,
            history_size: 10_000,
            tab_color: None,
            unfocused_opacity: 0.78,
            hidden: false,
        }
    }
}

impl Profile {
    pub fn resolved_starting_dir(&self) -> Option<PathBuf> {
        let raw = self.starting_directory.as_str().trim();
        if raw.is_empty() {
            return None;
        }
        if raw == "~" {
            return std::env::var_os("HOME").map(PathBuf::from);
        }
        if let Some(rest) = raw.strip_prefix("~/") {
            if let Some(home) = std::env::var_os("HOME") {
                return Some(PathBuf::from(home).join(rest));
            }
        }
        Some(PathBuf::from(raw))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WtSettings {
    pub default_profile: InlineStr<48>,
    pub theme: AppTheme,
    pub always_show_tabs: bool,
    pub show_tabs_in_titlebar: bool,
    pub tab_width_mode: TabWidthMode,
    pub copy_on_select: bool,
    pub trim_paste: bool,
    pub ctrl_copy_paste: bool,
    pub confirm_close_all_tabs: bool,
    pub shell_integration: bool,
    pub fira_code_ligatures: bool,
    pub font_size_step: u8,
    pub language: Language,
    pub word_delimiters: InlineStr<96>,
    pub defaults: Profile,
    pub profiles: Vec<Profile>,
    pub schemes: Vec<ColorScheme>,
}

impl Default for WtSettings {
    fn default() -> Self {
        let profiles = detect_default_profiles();
        let default_guid = profiles
            .first()
            .map(|p| p.guid)
            .unwrap_or_else(|| InlineStr::from_str_truncate(ZSH_GUID));
        Self {
            default_profile: default_guid,
            theme: AppTheme::Dark,
            always_show_tabs: true,
            show_tabs_in_titlebar: true,
            tab_width_mode: TabWidthMode::Equal,
            copy_on_select: false,
            trim_paste: true,
            ctrl_copy_paste: true,
            confirm_close_all_tabs: true,
            shell_integration: true,
            fira_code_ligatures: false,
            font_size_step: 2,
            language: Language::Es,
            word_delimiters: InlineStr::from_str_truncate(" /\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?│"),
            defaults: Profile::default(),
            profiles,
            schemes: builtin_schemes(),
        }
    }
}

impl WtSettings {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        base.join("arenade").join("terminal").join("settings.json")
    }

    pub fn load_or_create() -> (Self, Option<String>) {
        let path = Self::config_path();
        if path.is_file() {
            match std::fs::read_to_string(&path) {
                Ok(raw) => match Self::from_json_str(&raw) {
                    Ok(s) => return (s, None),
                    Err(err) => return (Self::default(), Some(err)),
                },
                Err(err) => return (Self::default(), Some(err.to_string())),
            }
        }
        let mut settings = Self::default();
        settings.migrate_legacy_terminal_conf();
        let _ = settings.save();
        (settings, None)
    }

    fn migrate_legacy_terminal_conf(&mut self) {
        let legacy = Self::config_path()
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("terminal.conf"));
        let Some(legacy_path) = legacy else {
            return;
        };
        let Ok(raw) = std::fs::read_to_string(&legacy_path) else {
            return;
        };
        if let Ok(legacy) = super::appearance::Appearance::parse(&raw) {
            self.defaults.font_face = InlineStr::from_str_truncate(legacy.font_family.as_str());
            self.defaults.font_size = legacy.font_size;
            self.defaults.opacity = (legacy.background_opacity * 100.0).round() as u8;
            self.language = legacy.language;
            self.font_size_step = legacy.font_size_step;
            for profile in &mut self.profiles {
                profile.font_face = self.defaults.font_face;
                profile.font_size = self.defaults.font_size;
                profile.opacity = self.defaults.opacity;
            }
            return;
        }
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            match key {
                "font_family" if !val.is_empty() => {
                    self.defaults.font_face = InlineStr::from_str_truncate(val);
                    for p in &mut self.profiles {
                        p.font_face = self.defaults.font_face;
                    }
                }
                "font_size" => {
                    if let Ok(sz) = val.parse::<f32>() {
                        let clamped = (sz.round() as u8).clamp(8, 32);
                        self.defaults.font_size = clamped;
                        for p in &mut self.profiles {
                            p.font_size = clamped;
                        }
                    }
                }
                "background_opacity" => {
                    if let Ok(op) = val.parse::<f32>() {
                        let pct = (op.clamp(0.2, 1.0) * 100.0).round() as u8;
                        self.defaults.opacity = pct;
                        for p in &mut self.profiles {
                            p.opacity = pct;
                        }
                    }
                }
                "language" => {
                    self.language = match val {
                        "en" => Language::En,
                        "ia" => Language::Ia,
                        "eo" => Language::Eo,
                        _ => Language::Es,
                    };
                }
                _ => {}
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let content = self.to_json_string();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn active_default_profile(&self) -> Profile {
        self.profile_by_guid(self.default_profile.as_str())
            .cloned()
            .or_else(|| self.profiles.first().cloned())
            .unwrap_or_else(|| self.defaults.clone())
    }

    pub fn profile_by_guid(&self, guid: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.guid.as_str() == guid)
    }

    pub fn profile_by_guid_mut(&mut self, guid: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.guid.as_str() == guid)
    }

    pub fn visible_profiles(&self) -> impl Iterator<Item = (usize, &Profile)> {
        self.profiles.iter().enumerate().filter(|(_, p)| !p.hidden)
    }

    pub fn scheme_for(&self, name: &str) -> &ColorScheme {
        self.schemes
            .iter()
            .find(|s| s.name.as_str().eq_ignore_ascii_case(name))
            .unwrap_or(&self.schemes[0])
    }

    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let root = parse_jsonc(raw)?;
        let mut s = Self::default();
        if let Some(v) = root.get("defaultProfile").and_then(JsonValue::as_str) {
            s.default_profile = InlineStr::from_str_truncate(v);
        }
        if let Some(v) = root.get("theme").and_then(JsonValue::as_str) {
            s.theme = AppTheme::from_str_lossy(v);
        }
        if let Some(v) = root.get("alwaysShowTabs").and_then(JsonValue::as_bool) {
            s.always_show_tabs = v;
        }
        if let Some(v) = root.get("showTabsInTitlebar").and_then(JsonValue::as_bool) {
            s.show_tabs_in_titlebar = v;
        }
        if let Some(v) = root.get("tabWidthMode").and_then(JsonValue::as_str) {
            s.tab_width_mode = TabWidthMode::from_str_lossy(v);
        }
        if let Some(v) = root.get("copyOnSelect").and_then(JsonValue::as_bool) {
            s.copy_on_select = v;
        }
        if let Some(v) = root.get("trimPaste").and_then(JsonValue::as_bool) {
            s.trim_paste = v;
        }
        if let Some(v) = root.get("ctrlCopyPaste").and_then(JsonValue::as_bool) {
            s.ctrl_copy_paste = v;
        }
        if let Some(v) = root.get("confirmCloseAllTabs").and_then(JsonValue::as_bool) {
            s.confirm_close_all_tabs = v;
        }
        if let Some(v) = root.get("shellIntegration").and_then(JsonValue::as_bool) {
            s.shell_integration = v;
        }
        if let Some(v) = root.get("firaCodeLigatures").and_then(JsonValue::as_bool) {
            s.fira_code_ligatures = v;
        }
        if let Some(v) = root.get("fontSizeStep").and_then(JsonValue::as_u64) {
            s.font_size_step = v.clamp(1, 8) as u8;
        }
        if let Some(v) = root.get("language").and_then(JsonValue::as_str) {
            s.language = match v {
                "en" => Language::En,
                "ia" => Language::Ia,
                "eo" => Language::Eo,
                _ => Language::Es,
            };
        }
        if let Some(v) = root.get("wordDelimiters").and_then(JsonValue::as_str) {
            s.word_delimiters = InlineStr::from_str_truncate(v);
        }
        if let Some(profiles_obj) = root.get("profiles") {
            if let Some(defs) = profiles_obj.get("defaults") {
                apply_profile_json(&mut s.defaults, defs);
            }
            if let Some(list) = profiles_obj.get("list").and_then(JsonValue::as_array) {
                let mut parsed_list = Vec::new();
                for item in list {
                    let mut p = s.defaults.clone();
                    apply_profile_json(&mut p, item);
                    if !p.name.is_empty() && !p.commandline.is_empty() {
                        parsed_list.push(p);
                    }
                }
                if !parsed_list.is_empty() {
                    s.profiles = parsed_list;
                }
            }
        }
        if let Some(schemes_arr) = root.get("schemes").and_then(JsonValue::as_array) {
            for item in schemes_arr {
                if let Some(scheme) = parse_scheme_json(item) {
                    if let Some(existing) = s
                        .schemes
                        .iter_mut()
                        .find(|x| x.name.as_str().eq_ignore_ascii_case(scheme.name.as_str()))
                    {
                        *existing = scheme;
                    } else {
                        s.schemes.push(scheme);
                    }
                }
            }
        }
        if s.profile_by_guid(s.default_profile.as_str()).is_none() {
            if let Some(first) = s.profiles.first() {
                s.default_profile = first.guid;
            }
        }
        Ok(s)
    }

    pub fn to_json_string(&self) -> String {
        let lang = match self.language {
            Language::Es => "es",
            Language::En => "en",
            Language::Ia => "ia",
            Language::Eo => "eo",
        };
        let profile_list: Vec<JsonValue> = self.profiles.iter().map(profile_to_json).collect();
        let root = JsonValue::Object(vec![
            (
                "defaultProfile".into(),
                JsonValue::String(self.default_profile.as_str().to_string()),
            ),
            (
                "theme".into(),
                JsonValue::String(self.theme.as_str().to_string()),
            ),
            (
                "alwaysShowTabs".into(),
                JsonValue::Bool(self.always_show_tabs),
            ),
            (
                "showTabsInTitlebar".into(),
                JsonValue::Bool(self.show_tabs_in_titlebar),
            ),
            (
                "tabWidthMode".into(),
                JsonValue::String(self.tab_width_mode.as_str().to_string()),
            ),
            ("copyOnSelect".into(), JsonValue::Bool(self.copy_on_select)),
            ("trimPaste".into(), JsonValue::Bool(self.trim_paste)),
            (
                "ctrlCopyPaste".into(),
                JsonValue::Bool(self.ctrl_copy_paste),
            ),
            (
                "confirmCloseAllTabs".into(),
                JsonValue::Bool(self.confirm_close_all_tabs),
            ),
            (
                "shellIntegration".into(),
                JsonValue::Bool(self.shell_integration),
            ),
            (
                "firaCodeLigatures".into(),
                JsonValue::Bool(self.fira_code_ligatures),
            ),
            (
                "fontSizeStep".into(),
                JsonValue::Number(f64::from(self.font_size_step)),
            ),
            ("language".into(), JsonValue::String(lang.to_string())),
            (
                "wordDelimiters".into(),
                JsonValue::String(self.word_delimiters.as_str().to_string()),
            ),
            (
                "profiles".into(),
                JsonValue::Object(vec![
                    ("defaults".into(), profile_to_json(&self.defaults)),
                    ("list".into(), JsonValue::Array(profile_list)),
                ]),
            ),
            ("schemes".into(), JsonValue::Array(Vec::new())),
        ]);
        to_json_pretty(&root)
    }
}

fn profile_to_json(p: &Profile) -> JsonValue {
    let mut entries = vec![
        (
            "guid".into(),
            JsonValue::String(p.guid.as_str().to_string()),
        ),
        (
            "name".into(),
            JsonValue::String(p.name.as_str().to_string()),
        ),
        (
            "commandline".into(),
            JsonValue::String(p.commandline.as_str().to_string()),
        ),
        (
            "startingDirectory".into(),
            JsonValue::String(p.starting_directory.as_str().to_string()),
        ),
        (
            "icon".into(),
            JsonValue::String(p.icon.as_str().to_string()),
        ),
        (
            "colorScheme".into(),
            JsonValue::String(p.color_scheme.as_str().to_string()),
        ),
        (
            "font".into(),
            JsonValue::Object(vec![
                (
                    "face".into(),
                    JsonValue::String(p.font_face.as_str().to_string()),
                ),
                ("size".into(), JsonValue::Number(f64::from(p.font_size))),
            ]),
        ),
        ("opacity".into(), JsonValue::Number(f64::from(p.opacity))),
        ("useAcrylic".into(), JsonValue::Bool(p.use_acrylic)),
        (
            "cursorShape".into(),
            JsonValue::String(p.cursor_shape.as_str().to_string()),
        ),
        ("cursorBlink".into(), JsonValue::Bool(p.cursor_blink)),
        ("padding".into(), JsonValue::Number(f64::from(p.padding))),
        (
            "historySize".into(),
            JsonValue::Number(p.history_size as f64),
        ),
        ("hidden".into(), JsonValue::Bool(p.hidden)),
    ];
    if let Some(tc) = p.tab_color {
        entries.push((
            "tabColor".into(),
            JsonValue::String(format!("#{:02X}{:02X}{:02X}", tc.r, tc.g, tc.b)),
        ));
    }
    JsonValue::Object(entries)
}

fn apply_profile_json(p: &mut Profile, v: &JsonValue) {
    if let Some(s) = v.get("guid").and_then(JsonValue::as_str) {
        p.guid = InlineStr::from_str_truncate(s);
    }
    if let Some(s) = v.get("name").and_then(JsonValue::as_str) {
        p.name = InlineStr::from_str_truncate(s);
    }
    if let Some(s) = v.get("commandline").and_then(JsonValue::as_str) {
        p.commandline = InlineStr::from_str_truncate(s);
    }
    if let Some(s) = v.get("startingDirectory").and_then(JsonValue::as_str) {
        p.starting_directory = InlineStr::from_str_truncate(s);
    }
    if let Some(s) = v.get("icon").and_then(JsonValue::as_str) {
        p.icon = ProfileIcon::from_str_lossy(s);
    }
    if let Some(s) = v.get("colorScheme").and_then(JsonValue::as_str) {
        p.color_scheme = InlineStr::from_str_truncate(s);
    }
    if let Some(font) = v.get("font") {
        if let Some(s) = font.get("face").and_then(JsonValue::as_str) {
            p.font_face = InlineStr::from_str_truncate(s);
        }
        if let Some(n) = font.get("size").and_then(JsonValue::as_u64) {
            p.font_size = (n as u8).clamp(8, 32);
        }
    }
    if let Some(n) = v.get("opacity").and_then(JsonValue::as_u64) {
        p.opacity = (n as u8).clamp(20, 100);
    }
    if let Some(b) = v.get("useAcrylic").and_then(JsonValue::as_bool) {
        p.use_acrylic = b;
    }
    if let Some(s) = v.get("cursorShape").and_then(JsonValue::as_str) {
        p.cursor_shape = CursorShape::from_str_lossy(s);
    }
    if let Some(b) = v.get("cursorBlink").and_then(JsonValue::as_bool) {
        p.cursor_blink = b;
    }
    if let Some(n) = v.get("padding").and_then(JsonValue::as_u64) {
        p.padding = (n as u8).clamp(0, 32);
    }
    if let Some(n) = v.get("historySize").and_then(JsonValue::as_u64) {
        p.history_size = (n as usize).clamp(500, 100_000);
    }
    if let Some(b) = v.get("hidden").and_then(JsonValue::as_bool) {
        p.hidden = b;
    }
    if let Some(s) = v.get("tabColor").and_then(JsonValue::as_str) {
        p.tab_color = parse_hex_color(s);
    }
}

fn parse_scheme_json(v: &JsonValue) -> Option<ColorScheme> {
    let name = v.get("name")?.as_str()?;
    let bg = parse_hex_color(v.get("background")?.as_str()?)?;
    let fg = parse_hex_color(v.get("foreground")?.as_str()?)?;
    let cursor_color = v
        .get("cursorColor")
        .and_then(JsonValue::as_str)
        .and_then(parse_hex_color)
        .unwrap_or(ColorRgba::rgb(255, 255, 255));
    let selection_background = v
        .get("selectionBackground")
        .and_then(JsonValue::as_str)
        .and_then(parse_hex_color)
        .unwrap_or(ColorRgba::rgb(38, 79, 120));
    let keys = [
        "black",
        "red",
        "green",
        "yellow",
        "blue",
        "purple",
        "cyan",
        "white",
        "brightBlack",
        "brightRed",
        "brightGreen",
        "brightYellow",
        "brightBlue",
        "brightPurple",
        "brightCyan",
        "brightWhite",
    ];
    let mut ansi = [[0u8; 3]; 16];
    for (idx, key) in keys.iter().enumerate() {
        let c = parse_hex_color(v.get(key)?.as_str()?)?;
        ansi[idx] = [c.r, c.g, c.b];
    }
    Some(ColorScheme {
        name: InlineStr::from_str_truncate(name),
        background: bg,
        foreground: fg,
        cursor_color,
        selection_background,
        ansi,
    })
}

pub(crate) fn parse_hex_color(s: &str) -> Option<ColorRgba> {
    let hex = s.trim().strip_prefix('#')?;
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(ColorRgba::rgb(r, g, b))
    } else if hex.len() == 8 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
        Some(ColorRgba::rgba(r, g, b, a))
    } else {
        None
    }
}

fn find_shell_bin(candidates: &[&str]) -> Option<String> {
    for path in candidates {
        if Path::new(path).is_file() {
            return Some((*path).to_string());
        }
    }
    None
}

pub(crate) fn detect_default_profiles() -> Vec<Profile> {
    let mut list = Vec::new();
    let base = Profile::default();

    if let Some(zsh) = find_shell_bin(&["/usr/bin/zsh", "/bin/zsh", "/usr/local/bin/zsh"]) {
        let mut p = base.clone();
        p.guid = InlineStr::from_str_truncate(ZSH_GUID);
        p.name = InlineStr::from_str_truncate("Zsh");
        p.commandline = InlineStr::from_str_truncate(&zsh);
        p.icon = ProfileIcon::Zsh;
        list.push(p);
    }

    if let Some(bash) = find_shell_bin(&["/usr/bin/bash", "/bin/bash"]) {
        let mut p = base.clone();
        p.guid = InlineStr::from_str_truncate(BASH_GUID);
        p.name = InlineStr::from_str_truncate("Bash");
        p.commandline = InlineStr::from_str_truncate(&bash);
        p.icon = ProfileIcon::Bash;
        list.push(p);
    }

    if let Some(pwsh) = find_shell_bin(&["/usr/bin/pwsh", "/usr/local/bin/pwsh"]) {
        let mut p = base.clone();
        p.guid = InlineStr::from_str_truncate(PWSH_GUID);
        p.name = InlineStr::from_str_truncate("PowerShell");
        p.commandline = InlineStr::from_str_truncate(&pwsh);
        p.icon = ProfileIcon::PowerShell;
        p.color_scheme = InlineStr::from_str_truncate("Campbell Powershell");
        list.push(p);
    }

    if let Some(fish) = find_shell_bin(&["/usr/bin/fish", "/usr/local/bin/fish"]) {
        let mut p = base.clone();
        p.guid = InlineStr::from_str_truncate(FISH_GUID);
        p.name = InlineStr::from_str_truncate("Fish");
        p.commandline = InlineStr::from_str_truncate(&fish);
        p.icon = ProfileIcon::Fish;
        list.push(p);
    }

    let sh_path = find_shell_bin(&["/bin/sh", "/usr/bin/sh"]).unwrap_or_else(|| "/bin/sh".into());
    let mut sh = base;
    sh.guid = InlineStr::from_str_truncate(SH_GUID);
    sh.name = InlineStr::from_str_truncate("POSIX Shell");
    sh.commandline = InlineStr::from_str_truncate(&sh_path);
    sh.icon = ProfileIcon::Linux;
    list.push(sh);

    list
}

fn hex(v: u32) -> ColorRgba {
    ColorRgba::rgb(
        ((v >> 16) & 0xFF) as u8,
        ((v >> 8) & 0xFF) as u8,
        (v & 0xFF) as u8,
    )
}

fn rgb_arr(v: u32) -> [u8; 3] {
    [
        ((v >> 16) & 0xFF) as u8,
        ((v >> 8) & 0xFF) as u8,
        (v & 0xFF) as u8,
    ]
}

#[allow(clippy::too_many_arguments)]
fn make_scheme(name: &str, bg: u32, fg: u32, cursor: u32, sel: u32, c: [u32; 16]) -> ColorScheme {
    ColorScheme {
        name: InlineStr::from_str_truncate(name),
        background: hex(bg),
        foreground: hex(fg),
        cursor_color: hex(cursor),
        selection_background: hex(sel),
        ansi: [
            rgb_arr(c[0]),
            rgb_arr(c[1]),
            rgb_arr(c[2]),
            rgb_arr(c[3]),
            rgb_arr(c[4]),
            rgb_arr(c[5]),
            rgb_arr(c[6]),
            rgb_arr(c[7]),
            rgb_arr(c[8]),
            rgb_arr(c[9]),
            rgb_arr(c[10]),
            rgb_arr(c[11]),
            rgb_arr(c[12]),
            rgb_arr(c[13]),
            rgb_arr(c[14]),
            rgb_arr(c[15]),
        ],
    }
}

/// Exact color schemes from Microsoft Windows Terminal `defaults.json` + Kitty Default + Kali Dark.
pub(crate) fn builtin_schemes() -> Vec<ColorScheme> {
    vec![
        make_scheme(
            "Kitty Default",
            0x000000,
            0xF2F2F2,
            0xCCCCCC,
            0x264F78,
            [
                0x000000, 0xCC0403, 0x19CB00, 0xCECB00, 0x0D73CC, 0xCB1ED1, 0x0DCDCD, 0xE5E5E5,
                0x767676, 0xF2201F, 0x23FD00, 0xFFFD00, 0x1A8FFF, 0xFD28FF, 0x14FFFF, 0xFFFFFF,
            ],
        ),
        make_scheme(
            "Campbell",
            0x0C0C0C,
            0xCCCCCC,
            0xFFFFFF,
            0x264F78,
            [
                0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
                0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2,
            ],
        ),
        make_scheme(
            "Campbell Powershell",
            0x012456,
            0xCCCCCC,
            0xFFFFFF,
            0x264F78,
            [
                0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
                0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2,
            ],
        ),
        make_scheme(
            "One Half Dark",
            0x282C34,
            0xDCDFE4,
            0xFFFFFF,
            0x3E4451,
            [
                0x282C34, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4,
                0x5A6374, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4,
            ],
        ),
        make_scheme(
            "One Half Light",
            0xFAFAFA,
            0x383A42,
            0x4F525D,
            0xBFCEFF,
            [
                0x383A42, 0xE45649, 0x50A14F, 0xC18301, 0x0184BC, 0xA626A4, 0x0997B3, 0xFAFAFA,
                0x4F525D, 0xDF6C75, 0x98C379, 0xE4C07A, 0x61AFEF, 0xC577DD, 0x56B5C1, 0xFFFFFF,
            ],
        ),
        make_scheme(
            "Solarized Dark",
            0x002B36,
            0x839496,
            0xFFFFFF,
            0x073642,
            [
                0x002B36, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x073642, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
        make_scheme(
            "Solarized Light",
            0xFDF6E3,
            0x657B83,
            0x002B36,
            0xEEE8D5,
            [
                0x002B36, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x073642, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
        make_scheme(
            "Tango Dark",
            0x000000,
            0xD3D7CF,
            0xFFFFFF,
            0x2E3436,
            [
                0x000000, 0xCC0000, 0x4E9A06, 0xC4A000, 0x3465A4, 0x75507B, 0x06989A, 0xD3D7CF,
                0x555753, 0xEF2929, 0x8AE234, 0xFCE94F, 0x729FCF, 0xAD7FA8, 0x34E2E2, 0xEEEEEC,
            ],
        ),
        make_scheme(
            "Tango Light",
            0xFFFFFF,
            0x555753,
            0x000000,
            0xB4D5FE,
            [
                0x000000, 0xCC0000, 0x4E9A06, 0xC4A000, 0x3465A4, 0x75507B, 0x06989A, 0xD3D7CF,
                0x555753, 0xEF2929, 0x8AE234, 0xFCE94F, 0x729FCF, 0xAD7FA8, 0x34E2E2, 0xEEEEEC,
            ],
        ),
        make_scheme(
            "Vintage",
            0x000000,
            0xC0C0C0,
            0xFFFFFF,
            0x404040,
            [
                0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xC0C0C0,
                0x808080, 0xFF0000, 0x00FF00, 0xFFFF00, 0x0000FF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
            ],
        ),
        make_scheme(
            "Dark+",
            0x1E1E1E,
            0xCCCCCC,
            0x808080,
            0x264F78,
            [
                0x000000, 0xCD3131, 0x0DBC79, 0xE5E510, 0x2472C8, 0xBC3FBC, 0x11A8CD, 0xE5E5E5,
                0x666666, 0xF14C4C, 0x23D18B, 0xF5F543, 0x3B8EEA, 0xD670D6, 0x29B8DB, 0xE5E5E5,
            ],
        ),
        make_scheme(
            "VSCode Dark Modern",
            0x1F1F1F,
            0xCCCCCC,
            0xFFFFFF,
            0x264F78,
            [
                0x000000, 0xCD3131, 0x0DBC79, 0xE5E510, 0x2472C8, 0xBC3FBC, 0x11A8CD, 0xE5E5E5,
                0x666666, 0xF14C4C, 0x23D18B, 0xF5F543, 0x3B8EEA, 0xD670D6, 0x29B8DB, 0xE5E5E5,
            ],
        ),
        make_scheme(
            "Dimidium",
            0x141414,
            0xBAB7B6,
            0x37E57B,
            0x354B63,
            [
                0x000000, 0xCF494C, 0x60B442, 0xDB9C11, 0x0575D8, 0xAF5ED2, 0x1DB6BB, 0xBAB7B6,
                0x817E7E, 0xFF643B, 0x37E57B, 0xFCCD1A, 0x688DFD, 0xED6FE9, 0x32E0FB, 0xDEE3E4,
            ],
        ),
        make_scheme(
            "Kali Dark",
            0x1F2229,
            0xFFFFFF,
            0x49AEE6,
            0x21589C,
            [
                0x1F2229, 0xD41919, 0x5EBDAB, 0xFEA44C, 0x367BF0, 0x9755B3, 0x49AEE6, 0xE6E6E6,
                0x198388, 0xEC0101, 0x47D4B9, 0xFF8A18, 0x277FFF, 0x962AC3, 0x05A1F7, 0xFFFFFF,
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_prefer_zsh_when_installed_and_have_kitty_default_scheme() {
        let s = WtSettings::default();
        assert!(s.schemes.len() >= 14);
        assert_eq!(s.scheme_for("Kitty Default").background, hex(0x000000));
        assert_eq!(s.scheme_for("Campbell").background, hex(0x0C0C0C));
        assert_eq!(
            s.scheme_for("Campbell Powershell").background,
            hex(0x012456)
        );
        if Path::new("/usr/bin/zsh").is_file() || Path::new("/bin/zsh").is_file() {
            assert_eq!(s.active_default_profile().name.as_str(), "Zsh");
        }
    }

    #[test]
    fn json_roundtrip_preserves_profiles_and_globals() {
        let mut s = WtSettings {
            theme: AppTheme::Light,
            copy_on_select: true,
            ctrl_copy_paste: false,
            ..Default::default()
        };
        s.defaults.font_size = 14;
        if let Some(p) = s.profiles.first_mut() {
            p.color_scheme = InlineStr::from_str_truncate("One Half Dark");
            p.tab_color = Some(ColorRgba::rgb(0xDC, 0x14, 0x3C));
        }
        let encoded = s.to_json_string();
        let decoded = WtSettings::from_json_str(&encoded).expect("decode settings");
        assert_eq!(decoded.theme, AppTheme::Light);
        assert!(decoded.copy_on_select);
        assert!(!decoded.ctrl_copy_paste);
        assert_eq!(decoded.defaults.font_size, 14);
        assert_eq!(decoded.profiles[0].color_scheme.as_str(), "One Half Dark");
        assert_eq!(
            decoded.profiles[0].tab_color,
            Some(ColorRgba::rgb(0xDC, 0x14, 0x3C))
        );
    }
}
