#![forbid(unsafe_code)]

use super::chrome::MenuAction;
use super::settings::{CursorShape, Profile, WtSettings};
use core_arena::InlineStr;
use core_ui::{ColorRgba, Language, UiRect};

const KALI: [[u8; 3]; 16] = [
    [31, 34, 41],
    [212, 25, 25],
    [94, 189, 171],
    [254, 164, 76],
    [54, 123, 240],
    [151, 85, 179],
    [73, 174, 230],
    [230, 230, 230],
    [25, 131, 136],
    [236, 1, 1],
    [71, 212, 185],
    [255, 138, 24],
    [39, 127, 255],
    [150, 42, 195],
    [5, 161, 247],
    [255, 255, 255],
];

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(super) enum TabBarEdge {
    #[default]
    Bottom,
    Top,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(super) enum TabBarStyle {
    #[default]
    Fade,
    QTerminal,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Appearance {
    pub theme: u8,
    pub language: Language,
    pub font_family: InlineStr<256>,
    pub font_files: InlineStr<1024>,
    pub shortcuts: super::shortcuts::Shortcuts,
    pub font_size: u8,
    pub font_size_step: u8,
    pub fira_code: bool,
    pub background_opacity: f32,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    pub cursor_blink_ms: u16,
    pub scrollback_lines: usize,
    pub show_menubar: bool,
    pub show_statusbar: bool,
    pub sync_to_monitor: bool,
    pub tab_bar_edge: TabBarEdge,
    pub tab_bar_style: TabBarStyle,
    pub active_tab_bg: Option<ColorRgba>,
    pub active_tab_fg: Option<ColorRgba>,
    pub inactive_tab_bg: Option<ColorRgba>,
    pub inactive_tab_fg: Option<ColorRgba>,
    pub background: ColorRgba,
    pub foreground: ColorRgba,
    pub bar: ColorRgba,
    pub muted: ColorRgba,
    pub border: ColorRgba,
    pub link: ColorRgba,
    pub cursor: ColorRgba,
    pub selection: ColorRgba,
    pub search_match: ColorRgba,
    pub search_active: ColorRgba,
    pub ansi: [[u8; 3]; 16],
}

impl Default for Appearance {
    fn default() -> Self {
        Self::preset(0)
    }
}

impl Appearance {
    pub fn preset(theme: u8) -> Self {
        let mut result = Self {
            theme,
            language: Language::Es,
            font_family: InlineStr::from_str_truncate("Hack Nerd Font"),
            font_files: InlineStr::default(),
            shortcuts: Default::default(),
            font_size: 11,
            font_size_step: 2,
            fira_code: false,
            background_opacity: 0.80,
            cursor_shape: CursorShape::FilledBox,
            cursor_blink: true,
            cursor_blink_ms: 530,
            scrollback_lines: 10_000,
            show_menubar: true,
            show_statusbar: false,
            sync_to_monitor: true,
            tab_bar_edge: TabBarEdge::Bottom,
            tab_bar_style: TabBarStyle::Fade,
            active_tab_bg: None,
            active_tab_fg: None,
            inactive_tab_bg: None,
            inactive_tab_fg: None,
            background: rgb(0, 0, 0),
            foreground: rgb(255, 255, 255),
            bar: rgb(42, 46, 54),
            muted: rgb(170, 180, 193),
            border: rgb(68, 74, 86),
            link: rgb(73, 174, 230),
            cursor: rgb(235, 238, 245),
            selection: rgb(33, 88, 156),
            search_match: rgb(108, 88, 28),
            search_active: rgb(214, 154, 34),
            ansi: KALI,
        };
        match theme {
            1 => {
                result.background = rgb(15, 20, 28);
                result.foreground = rgb(229, 231, 235);
                result.bar = rgb(22, 29, 39);
                result.link = rgb(96, 165, 250);
                result.cursor = rgb(59, 130, 246);
                result.selection = rgb(29, 78, 216);
                result.search_match = rgb(96, 78, 24);
                result.search_active = rgb(234, 179, 8);
            }
            2 => {
                result.background = rgb(250, 250, 252);
                result.foreground = rgb(32, 39, 52);
                result.bar = rgb(231, 235, 241);
                result.muted = rgb(80, 92, 110);
                result.border = rgb(190, 200, 214);
                result.link = rgb(29, 78, 216);
                result.cursor = rgb(29, 78, 216);
                result.selection = rgb(186, 211, 250);
                result.search_match = rgb(253, 230, 138);
                result.search_active = rgb(245, 158, 11);
                result.ansi[..8].copy_from_slice(&[
                    [32, 39, 52],
                    [170, 20, 20],
                    [0, 110, 75],
                    [145, 85, 0],
                    [20, 70, 190],
                    [120, 45, 145],
                    [0, 105, 145],
                    [115, 125, 140],
                ]);
            }
            _ => result.theme = 0,
        }
        result
    }

    pub fn from_wt(
        settings: &WtSettings,
        profile: &Profile,
        font_size_override: Option<u8>,
    ) -> Self {
        let scheme = settings.scheme_for(profile.color_scheme.as_str());
        let mut result = Self::preset(0);
        result.language = settings.language;
        result.font_family = InlineStr::from_str_truncate(profile.font_face.as_str());
        result.font_size = font_size_override.unwrap_or(profile.font_size).clamp(8, 32);
        result.font_size_step = settings.font_size_step;
        result.fira_code = settings.fira_code_ligatures;
        result.background_opacity = (f32::from(profile.opacity) / 100.0).clamp(0.20, 1.0);
        result.cursor_shape = profile.cursor_shape;
        result.cursor_blink = profile.cursor_blink;
        result.scrollback_lines = profile.history_size;
        result.show_menubar = false;
        result.show_statusbar = false;
        result.background = scheme.background;
        result.foreground = scheme.foreground;
        result.cursor = scheme.cursor_color;
        result.selection = scheme.selection_background;
        result.ansi = scheme.ansi;
        result.link = ColorRgba::rgb(0x49, 0xAE, 0xE6);
        result
    }

    pub fn bg_alpha(&self) -> u8 {
        (self.background_opacity.clamp(0.0, 1.0) * 255.0).round() as u8
    }

    pub fn background_translucent(&self) -> ColorRgba {
        ColorRgba::rgba(
            self.background.r,
            self.background.g,
            self.background.b,
            self.bg_alpha(),
        )
    }

    /// Converts `font_size` in typographic points (Kitty convention, 96 DPI) to logical pixels.
    pub fn font_px(&self) -> f32 {
        f32::from(self.font_size) * (96.0 / 72.0)
    }

    pub fn cell_width(&self) -> f32 {
        (self.font_px() * 0.63).round().max(1.0)
    }
    pub fn cell_height(&self) -> f32 {
        (self.font_px() * 1.25).round().max(8.0)
    }

    pub fn dimensions_in(&self, rect: UiRect, pad_x: f32, pad_y: f32) -> (u16, u16) {
        let cols = ((rect.w - pad_x * 2.0) / self.cell_width()).clamp(2.0, 240.0) as u16;
        let rows = ((rect.h - pad_y * 2.0) / self.cell_height()).clamp(1.0, 100.0) as u16;
        (rows, cols)
    }

    #[cfg(test)]
    pub fn dimensions(&self, width: u32, height: u32) -> (u16, u16) {
        let cols =
            ((width as f32 - super::LEFT * 2.0) / self.cell_width()).clamp(2.0, 240.0) as u16;
        let rows = ((height as f32 - super::TOP - super::FOOTER - 8.0) / self.cell_height())
            .clamp(1.0, 100.0) as u16;
        (rows, cols)
    }

    pub fn pty_size(&self, rows: u16, cols: u16) -> portable_pty::PtySize {
        portable_pty::PtySize {
            rows,
            cols,
            pixel_width: cols * self.cell_width() as u16,
            pixel_height: rows * self.cell_height() as u16,
        }
    }

    pub fn dim(fg: ColorRgba, bg: ColorRgba) -> ColorRgba {
        let linear = |channel: u8| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let mix = |foreground, background| {
            let value = linear(foreground) * 0.4 + linear(background) * 0.6;
            let srgb = if value <= 0.003_130_8 {
                value * 12.92
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            (srgb * 255.0).round() as u8
        };
        rgb(mix(fg.r, bg.r), mix(fg.g, bg.g), mix(fg.b, bg.b))
    }

    pub fn color(&self, value: vt100::Color, default: ColorRgba, bold: bool) -> ColorRgba {
        match value {
            vt100::Color::Default => default,
            vt100::Color::Rgb(r, g, b) => rgb(r, g, b),
            vt100::Color::Idx(mut i) => {
                if bold && i < 8 {
                    i += 8;
                }
                let [r, g, b] = if i < 16 {
                    self.ansi[i as usize]
                } else if i < 232 {
                    let n = i - 16;
                    let channel = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                    [channel(n / 36), channel((n / 6) % 6), channel(n % 6)]
                } else {
                    [8 + (i - 232) * 10; 3]
                };
                rgb(r, g, b)
            }
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut result = Self::default();
        // Apply the preset first so key order cannot discard explicit overrides.
        for (key, value) in entries(raw)? {
            if key == "theme" {
                result = Self::preset(match value {
                    "kali-dark" | "tarena-dark" => 0,
                    "arena-dark" => 1,
                    "light" => 2,
                    _ => return Err("theme: usa kali-dark, arena-dark o light".into()),
                });
            }
        }
        for (key, value) in entries(raw)? {
            match key {
                "theme" | "linux_display_server" => {}
                "language" | "lang" | "idioma" => {
                    result.language = Language::parse(value).ok_or_else(|| {
                        "language: usa es (Español), en (English), ia (Interlingua) o eo (Esperanto)"
                            .to_string()
                    })?;
                }
                "map" => parse_kitty_map(&mut result, value)?,
                "font_family" => {
                    if value.len() > 256 || value.split(',').any(|family| family.trim().is_empty())
                    {
                        return Err(
                            "font_family: indica una o más familias (hasta 256 bytes)".into()
                        );
                    }
                    result.font_family = InlineStr::from_str_truncate(value);
                    result.fira_code = value.eq_ignore_ascii_case("Fira Code");
                }
                "font_files" => {
                    if value.len() > 1024
                        || (!value.is_empty()
                            && value
                                .split(',')
                                .any(|path| !std::path::Path::new(path.trim()).is_absolute()))
                    {
                        return Err("font_files: usa rutas absolutas (hasta 1024 bytes)".into());
                    }
                    result.font_files = InlineStr::from_str_truncate(value);
                }
                key if key.starts_with("bind.") => result.shortcuts.configure(&key[5..], value)?,
                "font_size" => {
                    let parsed = value
                        .parse::<f32>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .map(|n| n.round())
                        .filter(|n| (8.0..=32.0).contains(n))
                        .map(|n| n as u8)
                        .ok_or_else(|| "font_size: usa un número entre 8 y 32".to_string())?;
                    result.font_size = parsed;
                }
                "font_size_step" => {
                    result.font_size_step = value
                        .parse()
                        .ok()
                        .filter(|n| (1..=8).contains(n))
                        .ok_or_else(|| "font_size_step: usa un número entre 1 y 8".to_string())?;
                }
                "background_opacity" => {
                    let parsed = value
                        .parse::<f32>()
                        .ok()
                        .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                        .ok_or_else(|| {
                            "background_opacity: usa un número entre 0.0 y 1.0".to_string()
                        })?;
                    result.background_opacity = parsed;
                }
                "font" => {
                    result.fira_code = match value {
                        "hack" => {
                            result.font_family = InlineStr::from_str_truncate("Hack Nerd Font");
                            false
                        }
                        "fira-code" => {
                            result.font_family = InlineStr::from_str_truncate("Fira Code");
                            true
                        }
                        _ => return Err("font: usa hack o fira-code".into()),
                    };
                }
                "cursor_shape" => {
                    result.cursor_shape = match value {
                        "block" | "filledbox" => CursorShape::FilledBox,
                        "beam" | "bar" => CursorShape::Bar,
                        "underline" | "underscore" => CursorShape::Underscore,
                        _ => return Err("cursor_shape: usa block, beam o underline".into()),
                    };
                }
                "cursor_blink" => {
                    result.cursor_blink = parse_bool(value, "cursor_blink")?;
                }
                "cursor_blink_ms" => {
                    result.cursor_blink_ms =
                        value.parse().ok().filter(|n| *n <= 5000).ok_or_else(|| {
                            "cursor_blink_ms: usa un número entre 0 y 5000".to_string()
                        })?;
                }
                "scrollback_lines" => {
                    result.scrollback_lines = value
                        .parse()
                        .ok()
                        .filter(|n| *n <= 100_000)
                        .ok_or_else(|| {
                            "scrollback_lines: usa un número entre 0 y 100000".to_string()
                        })?;
                }
                "show_menubar" => {
                    result.show_menubar = parse_bool(value, "show_menubar")?;
                }
                "show_statusbar" => {
                    result.show_statusbar = parse_bool(value, "show_statusbar")?;
                }
                "sync_to_monitor" => {
                    result.sync_to_monitor = parse_bool(value, "sync_to_monitor")?;
                }
                "tab_bar_edge" => {
                    result.tab_bar_edge = match value {
                        "bottom" => TabBarEdge::Bottom,
                        "top" => TabBarEdge::Top,
                        _ => return Err("tab_bar_edge: usa bottom o top".into()),
                    };
                }
                "tab_bar_style" => {
                    result.tab_bar_style = match value {
                        "fade" => TabBarStyle::Fade,
                        "qterminal" => TabBarStyle::QTerminal,
                        _ => return Err("tab_bar_style: usa fade o qterminal".into()),
                    };
                }
                "active_tab_background" => result.active_tab_bg = Some(parse_color(value)?),
                "active_tab_foreground" => result.active_tab_fg = Some(parse_color(value)?),
                "inactive_tab_background" => result.inactive_tab_bg = Some(parse_color(value)?),
                "inactive_tab_foreground" => result.inactive_tab_fg = Some(parse_color(value)?),
                "background" => result.background = parse_color(value)?,
                "foreground" => result.foreground = parse_color(value)?,
                "bar" => result.bar = parse_color(value)?,
                "muted" => result.muted = parse_color(value)?,
                "border" => result.border = parse_color(value)?,
                "link" => result.link = parse_color(value)?,
                "cursor" => result.cursor = parse_color(value)?,
                "selection" => result.selection = parse_color(value)?,
                _ => {
                    let index = key
                        .strip_prefix("color")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| *n < 16)
                        .ok_or_else(|| format!("Ajuste desconocido: {key}"))?;
                    let color = parse_color(value)?;
                    result.ansi[index] = [color.r, color.g, color.b];
                }
            }
        }
        Ok(result)
    }
}

fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba::rgb(r, g, b)
}

fn parse_bool(value: &str, name: &str) -> Result<bool, String> {
    match value {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(format!("{name}: usa true/yes o false/no")),
    }
}

fn parse_kitty_map(result: &mut Appearance, value: &str) -> Result<(), String> {
    let mut parts = value.split_whitespace();
    let combo = parts
        .next()
        .ok_or_else(|| "map: falta combinación de teclas".to_string())?;
    let action_name = parts
        .next()
        .ok_or_else(|| "map: falta acción".to_string())?;
    let action = match action_name {
        "change_font_size" => {
            let first = parts
                .next()
                .ok_or_else(|| "map change_font_size: falta tamaño".to_string())?;
            let delta_str = match first {
                "all" | "current" => parts
                    .next()
                    .ok_or_else(|| "map change_font_size: falta delta".to_string())?,
                other => other,
            };
            if parts.next().is_some() {
                return Err("map change_font_size: demasiados argumentos".into());
            }
            let delta = delta_str
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| "map change_font_size: usa +N, -N o 0".to_string())?;
            if delta == 0.0 {
                MenuAction::ResetZoom
            } else {
                let step = delta.abs().round();
                if !(1.0..=8.0).contains(&step) {
                    return Err("map change_font_size: paso debe estar entre 1 y 8".into());
                }
                result.font_size_step = step as u8;
                if delta > 0.0 {
                    MenuAction::ZoomIn
                } else {
                    MenuAction::ZoomOut
                }
            }
        }
        "copy_to_clipboard" => MenuAction::Copy,
        "paste_from_clipboard" => MenuAction::Paste,
        "new_tab" => MenuAction::NewTab,
        "close_tab" => MenuAction::CloseTab,
        "new_os_window" => MenuAction::NewWindow,
        "next_tab" => MenuAction::NextTab,
        "previous_tab" => MenuAction::PrevTab,
        "load_config_file" => MenuAction::ReloadConfig,
        "clear_terminal" => MenuAction::ClearTerminal,
        "switch_language" => MenuAction::SwitchLanguage,
        _ => return Err(format!("map: acción desconocida: {action_name}")),
    };
    result.shortcuts.bind_chord(combo, action)
}

fn split_key_value(line: &str) -> Result<(&str, &str), String> {
    if let Some((before, after)) = line.split_once('=') {
        let key = before.trim();
        if !key.is_empty() && !key.chars().any(char::is_whitespace) {
            return Ok((key, after));
        }
    }
    let idx = line
        .find(char::is_whitespace)
        .ok_or_else(|| "Ajuste sin valor".to_string())?;
    Ok((&line[..idx], &line[idx..]))
}

fn entries(raw: &str) -> Result<Vec<(&str, &str)>, String> {
    raw.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            Some((|| {
                let (key, value) = split_key_value(line)?;
                let key = key.trim();
                let value = value.trim();
                let value = if let Some(quoted) = value.strip_prefix('"') {
                    let end = quoted
                        .find('"')
                        .ok_or_else(|| "Falta cerrar comillas".to_string())?;
                    let rest = quoted[end + 1..].trim();
                    if !rest.is_empty() && !rest.starts_with('#') {
                        return Err("Texto después del valor".into());
                    }
                    &quoted[..end]
                } else if matches!(key, "font_family" | "font_files" | "map")
                    || key.starts_with("bind.")
                {
                    let cleaned = value.split('#').next().unwrap_or(value).trim();
                    if cleaned.is_empty() {
                        return Err("Valor vacío".into());
                    }
                    cleaned
                } else {
                    let mut words = value.split_whitespace();
                    let first = words.next().ok_or_else(|| "Valor vacío".to_string())?;
                    if words.next().is_some_and(|word| !word.starts_with('#')) {
                        return Err("Valor inválido".into());
                    }
                    first
                };
                Ok((key, value))
            })())
        })
        .collect()
}

fn parse_color(value: &str) -> Result<ColorRgba, String> {
    let hex = value
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "Color inválido: usa #RRGGBB".to_string())?;
    let n = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
    Ok(rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dim_blends_with_the_cell_background_in_linear_light() {
        let color = Appearance::dim(rgb(250, 150, 50), rgb(50, 90, 150));
        assert_eq!((color.r, color.g, color.b), (170, 119, 122));
    }

    #[test]
    fn defaults_match_kitty_profile_and_qterminal_chrome() {
        let d = Appearance::default();
        assert_eq!(d.language, Language::Es);
        assert_eq!(d.font_family.as_str(), "Hack Nerd Font");
        assert_eq!(d.font_size, 11);
        assert_eq!(d.font_size_step, 2);
        assert!((d.font_px() - (11.0 * 96.0 / 72.0)).abs() < 0.01);
        assert_eq!(d.background, rgb(0, 0, 0));
        assert!((d.background_opacity - 0.80).abs() < 0.001);
        assert_eq!(d.bg_alpha(), 204);
        assert_eq!(d.cursor_shape, CursorShape::FilledBox);
        assert!(d.show_menubar);
        assert!(!d.show_statusbar);
        assert!(d.sync_to_monitor);
        assert_eq!(d.tab_bar_edge, TabBarEdge::Bottom);
        assert_eq!(d.tab_bar_style, TabBarStyle::Fade);
    }

    #[test]
    fn explicit_colors_survive_presets_and_invalid_config_is_rejected() {
        let a = Appearance::parse(
            "foreground = \"#123456\" # override\nfont_family = Hack Nerd Font\nfont_size=11.0\nfont_size_step=2\nbackground_opacity=0.80\nsync_to_monitor=yes\nlinux_display_server=auto\ntab_bar_edge=top\ntab_bar_style=qterminal\nactive_tab_background=\"#112233\"\nactive_tab_foreground=\"#ffffff\"\ninactive_tab_background=\"#445566\"\ninactive_tab_foreground=\"#cccccc\"\ntheme=light\ncolor1=#aabbcc",
        )
        .unwrap();
        assert_eq!(a.foreground, rgb(18, 52, 86));
        assert_eq!(a.ansi[1], [170, 187, 204]);
        assert_eq!(a.font_family.as_str(), "Hack Nerd Font");
        assert_eq!(a.font_size, 11);
        assert_eq!(a.font_size_step, 2);
        assert_eq!(a.bg_alpha(), 204);
        assert!(a.sync_to_monitor);
        assert_eq!(a.tab_bar_edge, TabBarEdge::Top);
        assert_eq!(a.tab_bar_style, TabBarStyle::QTerminal);
        assert_eq!(a.active_tab_bg.unwrap(), rgb(0x11, 0x22, 0x33));
        assert_eq!(a.active_tab_fg.unwrap(), rgb(0xff, 0xff, 0xff));
        assert_eq!(a.inactive_tab_bg.unwrap(), rgb(0x44, 0x55, 0x66));
        assert_eq!(a.inactive_tab_fg.unwrap(), rgb(0xcc, 0xcc, 0xcc));
        assert_eq!(a.theme, 2);
        for raw in [
            "font_size=0",
            "font_size=nan",
            "font_size_step=0",
            "background_opacity=1.5",
            "theme=nope",
            "tab_bar_edge=left",
            "tab_bar_style=unknown",
            "background=#ff",
            "color16=#ffffff",
            "cursor=\"#ffffff",
            "cursor_shape=triangle",
            "cursor_blink=maybe",
            "cursor_blink_ms=9999",
            "scrollback_lines=999999",
            "show_menubar=maybe",
        ] {
            assert!(Appearance::parse(raw).is_err(), "{raw}");
        }
        let custom = Appearance::parse(
            "cursor_shape = beam\ncursor_blink = false\ncursor_blink_ms = 400\nscrollback_lines = 5000\nshow_menubar = no\nshow_statusbar = false",
        )
        .unwrap();
        assert_eq!(custom.cursor_shape, CursorShape::Bar);
        assert!(!custom.cursor_blink);
        assert_eq!(custom.cursor_blink_ms, 400);
        assert_eq!(custom.scrollback_lines, 5000);
        assert!(!custom.show_menubar);
        assert!(!custom.show_statusbar);
    }

    #[test]
    fn font_geometry_preserves_defaults_and_changes_terminal_size() {
        let mut a = Appearance::default();
        assert_eq!(a.cell_width(), 9.0);
        assert_eq!(a.cell_height(), 18.0);
        a.font_size = 14;
        assert_eq!(a.cell_width(), 12.0);
        assert_eq!(a.cell_height(), 23.0);
        assert_eq!(a.dimensions(916, 548), (20, 75));
        a.font_size = 20;
        assert_eq!(a.cell_width(), 17.0);
        assert_eq!(a.cell_height(), 33.0);
        assert_eq!(a.dimensions(916, 548), (14, 52));
        assert_eq!(a.pty_size(14, 52).pixel_width, 884);
    }

    #[test]
    fn parses_tarena_kitty_style_default_config() {
        use core_ui::wayland::smithay_client_toolkit::seat::keyboard::Keysym;
        use core_ui::InputState;

        let raw = r#"
# --- Configuración de Fuente ---

linux_display_server auto
sync_to_monitor yes

# Nombre exacto de la fuente (como se ve en tu imagen)
font_family Hack Nerd Font

# Tamaño de la fuente
font_size 11.0

# Transparencia del fondo (de 0.0 a 1.0)
background_opacity 0.80

map ctrl+plus   change_font_size all +2.0
map ctrl+minus  change_font_size all -2.0
map ctrl+kp_add      change_font_size all +2.0
map ctrl+kp_subtract change_font_size all -2.0
"#;
        for text in [raw, include_str!("../../../dist/terminal.conf")] {
            let a = Appearance::parse(text).unwrap();
            assert_eq!(a.language, Language::Es);
            assert_eq!(a.font_family.as_str(), "Hack Nerd Font");
            assert_eq!(a.font_size, 11);
            assert_eq!(a.font_size_step, 2);
            assert_eq!(a.background, rgb(0, 0, 0));
            assert_eq!(a.bg_alpha(), 204);
            assert!(a.sync_to_monitor);
            let ctrl = InputState {
                mod_ctrl: true,
                ..InputState::new()
            };
            assert_eq!(
                a.shortcuts.action(Keysym::plus, &ctrl),
                Some(MenuAction::ZoomIn)
            );
            assert_eq!(
                a.shortcuts.action(Keysym::KP_Add, &ctrl),
                Some(MenuAction::ZoomIn)
            );
            assert_eq!(
                a.shortcuts.action(Keysym::minus, &ctrl),
                Some(MenuAction::ZoomOut)
            );
            assert_eq!(
                a.shortcuts.action(Keysym::KP_Subtract, &ctrl),
                Some(MenuAction::ZoomOut)
            );
        }
    }

    #[test]
    fn parses_all_supported_languages_and_rejects_unknown() {
        assert_eq!(
            Appearance::parse("language es").unwrap().language,
            Language::Es
        );
        assert_eq!(
            Appearance::parse("language = en").unwrap().language,
            Language::En
        );
        assert_eq!(
            Appearance::parse("lang Interlingua").unwrap().language,
            Language::Ia
        );
        assert_eq!(
            Appearance::parse("idioma = esperanto").unwrap().language,
            Language::Eo
        );
        assert!(Appearance::parse("language = fr").is_err());
    }
}
