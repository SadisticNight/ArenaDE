#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use core_arena::InlineStr;

use crate::{ColorRgba, Theme};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalThemeEntry {
    pub label: InlineStr<48>,
    pub spec: InlineStr<64>,
}

pub fn arena_themes_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("arenade").join("themes"))
}

pub fn parse_color_any(raw: &str) -> Option<ColorRgba> {
    let s = raw.trim().trim_end_matches(';').trim();
    if s.eq_ignore_ascii_case("white") {
        return Some(ColorRgba::rgb(255, 255, 255));
    }
    if s.eq_ignore_ascii_case("black") {
        return Some(ColorRgba::rgb(0, 0, 0));
    }
    let hex = s.strip_prefix('#')?;
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(ColorRgba::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(ColorRgba::rgba(r, g, b, a.max(200)))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(ColorRgba::rgb(r, g, b))
        }
        _ => None,
    }
}

/// Minimum WCAG 2.1 AA contrast ratio for normal UI text.
pub const WCAG_AA_NORMAL: f64 = 4.5;

/// Minimum WCAG 2.1 AAA contrast ratio for high-contrast UI mode.
pub const WCAG_AAA_HIGH: f64 = 7.0;

fn srgb_channel_to_linear(c: u8) -> f64 {
    let s = f64::from(c) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes relative luminance `[0.0, 1.0]` per WCAG 2.1 sRGB definition.
#[must_use]
pub fn relative_luminance(c: ColorRgba) -> f64 {
    0.2126 * srgb_channel_to_linear(c.r)
        + 0.7152 * srgb_channel_to_linear(c.g)
        + 0.0722 * srgb_channel_to_linear(c.b)
}

/// Computes WCAG 2.1 contrast ratio `[1.0, 21.0]` between two opaque colors.
#[must_use]
pub fn contrast_ratio(a: ColorRgba, b: ColorRgba) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn lerp_color(a: ColorRgba, b: ColorRgba, t: f64) -> ColorRgba {
    let mix = |x: u8, y: u8| -> u8 {
        (f64::from(x) + (f64::from(y) - f64::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), a.a)
}

/// Adjusts `fg` toward white or black only as much as needed to reach `min_ratio` against `bg`.
#[must_use]
pub fn ensure_contrast(fg: ColorRgba, bg: ColorRgba, min_ratio: f64) -> ColorRgba {
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let white = ColorRgba::rgba(255, 255, 255, fg.a);
    let black = ColorRgba::rgba(0, 0, 0, fg.a);
    let target = if contrast_ratio(white, bg) >= contrast_ratio(black, bg) {
        white
    } else {
        black
    };
    if contrast_ratio(target, bg) < min_ratio {
        return target;
    }
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for _ in 0..10 {
        let mid = 0.5 * (lo + hi);
        let cand = lerp_color(fg, target, mid);
        if contrast_ratio(cand, bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lerp_color(fg, target, hi)
}

/// Contrast audit warning for a foreground/background theme token pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastWarning {
    pub pair: &'static str,
    pub ratio: f64,
    pub minimum: f64,
}

/// Audits key UI text/background pairs in `theme` against `min_ratio`.
#[must_use]
pub fn audit_theme_contrast(theme: &Theme, min_ratio: f64) -> Vec<ContrastWarning> {
    let pairs = [
        (
            "text_primary/bg_window",
            theme.text_primary,
            theme.bg_window,
        ),
        ("text_primary/bg_panel", theme.text_primary, theme.bg_panel),
        (
            "text_primary/bg_widget",
            theme.text_primary,
            theme.bg_widget,
        ),
        ("text_primary/bg_hover", theme.text_primary, theme.bg_hover),
        (
            "text_secondary/bg_window",
            theme.text_secondary,
            theme.bg_window,
        ),
        (
            "text_secondary/bg_panel",
            theme.text_secondary,
            theme.bg_panel,
        ),
        ("text_on_accent/accent", theme.text_on_accent, theme.accent),
        (
            "text_tooltip/bg_tooltip",
            theme.text_tooltip,
            theme.bg_tooltip,
        ),
    ];
    let mut warnings = Vec::new();
    for (pair, fg, bg) in pairs {
        let ratio = contrast_ratio(fg, bg);
        if ratio < min_ratio {
            warnings.push(ContrastWarning {
                pair,
                ratio,
                minimum: min_ratio,
            });
        }
    }
    warnings
}

/// Enforces WCAG AAA (`7.0:1`) text contrast and crisp borders (`>= 3.0:1`) on `theme`.
pub fn enforce_high_contrast(theme: &mut Theme) {
    for bg in [
        theme.bg_window,
        theme.bg_panel,
        theme.bg_widget,
        theme.bg_hover,
    ] {
        theme.text_primary = ensure_contrast(theme.text_primary, bg, WCAG_AAA_HIGH);
    }
    for bg in [theme.bg_window, theme.bg_panel] {
        theme.text_secondary = ensure_contrast(theme.text_secondary, bg, WCAG_AAA_HIGH);
    }
    theme.text_on_accent = ensure_contrast(theme.text_on_accent, theme.accent, WCAG_AAA_HIGH);
    theme.text_tooltip = ensure_contrast(theme.text_tooltip, theme.bg_tooltip, WCAG_AAA_HIGH);
    theme.border = ensure_contrast(theme.border, theme.bg_window, 3.0);
}

fn is_color_dark(c: ColorRgba) -> bool {
    let luma = (u32::from(c.r) * 299 + u32::from(c.g) * 587 + u32::from(c.b) * 114) / 1000;
    luma < 128
}

fn shift_color(c: ColorRgba, delta: i16) -> ColorRgba {
    let clamp = |v: u8| -> u8 { (i16::from(v) + delta).clamp(0, 255) as u8 };
    ColorRgba::rgba(clamp(c.r), clamp(c.g), clamp(c.b), c.a)
}

fn build_theme_from_palette(
    bg_window: ColorRgba,
    bg_widget: ColorRgba,
    fg_primary: ColorRgba,
    fg_secondary: Option<ColorRgba>,
    accent: ColorRgba,
    fg_on_accent: ColorRgba,
    border: Option<ColorRgba>,
) -> Theme {
    let dark = is_color_dark(bg_window);
    let mut base = if dark {
        Theme::lxqt_dark()
    } else {
        Theme::lxqt_light()
    };
    let delta = if dark { 12 } else { -12 };
    let bg_panel = shift_color(bg_window, if dark { -8 } else { -6 });
    let bg_hover = shift_color(bg_widget, delta);
    let bg_active = shift_color(bg_widget, delta * 2);
    let brd = border.unwrap_or_else(|| shift_color(bg_window, if dark { 24 } else { -28 }));
    let sec = match fg_secondary {
        Some(c) => c,
        None => {
            let candidate = if dark {
                ColorRgba::rgb(0x9A, 0x9E, 0xA6)
            } else {
                ColorRgba::rgb(0x5A, 0x5E, 0x66)
            };
            ensure_contrast(candidate, bg_window, WCAG_AA_NORMAL)
        }
    };
    let on_accent = ensure_contrast(fg_on_accent, accent, WCAG_AA_NORMAL);

    base.bg_window = bg_window;
    base.bg_panel = bg_panel;
    base.bg_widget = bg_widget;
    base.bg_hover = bg_hover;
    base.bg_active = bg_active;
    base.bg_tooltip = shift_color(bg_window, if dark { -10 } else { -8 });
    base.border = brd;
    base.border_focus = accent;
    base.separator = brd;
    base.accent = accent;
    base.text_on_accent = on_accent;
    base.text_primary = fg_primary;
    base.text_secondary = sec;
    base.text_tooltip = fg_primary;
    base.border_radius = 6.0;
    base.panel_gradient = Some((bg_window, bg_panel));
    base.widget_gradient = Some((shift_color(bg_widget, 6), bg_widget));
    base.is_dark = dark;
    base
}

/// Parses an ArenaDE theme TOML (`~/.config/arenade/themes/<name>.toml`).
#[must_use]
pub fn parse_arena_theme_toml(content: &str) -> Theme {
    let mut theme = Theme::lxqt_dark();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"');
        match key {
            "is_dark" => {
                let dark = val == "true";
                if !dark && theme.is_dark {
                    theme = Theme::lxqt_light();
                }
                theme.is_dark = dark;
            }
            "bg_window" => {
                if let Some(c) = parse_color_any(val) {
                    theme.bg_window = c;
                }
            }
            "bg_panel" => {
                if let Some(c) = parse_color_any(val) {
                    theme.bg_panel = c;
                    theme.panel_gradient = Some((theme.bg_window, c));
                }
            }
            "bg_widget" => {
                if let Some(c) = parse_color_any(val) {
                    theme.bg_widget = c;
                    theme.widget_gradient = Some((shift_color(c, 6), c));
                }
            }
            "bg_hover" => {
                if let Some(c) = parse_color_any(val) {
                    theme.bg_hover = c;
                }
            }
            "bg_active" => {
                if let Some(c) = parse_color_any(val) {
                    theme.bg_active = c;
                }
            }
            "border" => {
                if let Some(c) = parse_color_any(val) {
                    theme.border = c;
                    theme.separator = c;
                }
            }
            "accent" => {
                if let Some(c) = parse_color_any(val) {
                    theme.accent = c;
                    theme.border_focus = c;
                }
            }
            "text_primary" => {
                if let Some(c) = parse_color_any(val) {
                    theme.text_primary = c;
                    theme.text_tooltip = c;
                }
            }
            "text_secondary" => {
                if let Some(c) = parse_color_any(val) {
                    theme.text_secondary = c;
                }
            }
            "border_radius" => {
                if let Ok(r) = val.parse::<f32>() {
                    theme.border_radius = r.clamp(0.0, 14.0);
                }
            }
            _ => {}
        }
    }
    theme
}

/// Parses `@define-color` entries from a GTK3 `gtk.css` theme file.
#[must_use]
pub fn parse_gtk_css_theme(content: &str) -> Option<Theme> {
    let mut bg = None;
    let mut base = None;
    let mut fg = None;
    let mut ins_fg = None;
    let mut sel_bg = None;
    let mut sel_fg = None;
    let mut borders = None;

    for raw in content.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("@define-color ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next() else {
            continue;
        };
        let Some(color) = parse_color_any(val) else {
            continue;
        };
        match name {
            "theme_bg_color" | "bg_color" => bg = Some(color),
            "theme_base_color" | "base_color" => base = Some(color),
            "theme_fg_color" | "fg_color" => fg = Some(color),
            "insensitive_fg_color" | "theme_unfocused_fg_color" => ins_fg = Some(color),
            "theme_selected_bg_color" | "selected_bg_color" => sel_bg = Some(color),
            "theme_selected_fg_color" | "selected_fg_color" => sel_fg = Some(color),
            "borders" | "border_color" => borders = Some(color),
            _ => {}
        }
    }

    let bg_window = bg.or(base)?;
    let bg_widget = base.unwrap_or(bg_window);
    let fg_primary = fg.unwrap_or_else(|| {
        if is_color_dark(bg_window) {
            ColorRgba::rgb(0xEE, 0xEE, 0xEC)
        } else {
            ColorRgba::rgb(0x2E, 0x34, 0x36)
        }
    });
    let accent = sel_bg.unwrap_or(ColorRgba::rgb(0x27, 0x77, 0xFF));
    let fg_on_accent = sel_fg.unwrap_or(ColorRgba::rgb(255, 255, 255));

    Some(build_theme_from_palette(
        bg_window,
        bg_widget,
        fg_primary,
        ins_fg,
        accent,
        fg_on_accent,
        borders,
    ))
}

/// Parses `[General]` color keys from a Kvantum `.kvconfig` file.
#[must_use]
pub fn parse_kvantum_kvconfig(content: &str) -> Option<Theme> {
    let mut win = None;
    let mut base = None;
    let mut btn = None;
    let mut text = None;
    let mut dis_text = None;
    let mut highlight = None;
    let mut mid = None;

    for raw in content.lines() {
        let line = raw.trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let Some(color) = parse_color_any(v) else {
            continue;
        };
        match k.trim() {
            "window.color" => win = Some(color),
            "base.color" => base = Some(color),
            "button.color" => btn = Some(color),
            "text.color" | "window.text.color" => text = Some(color),
            "disabled.text.color" => dis_text = Some(color),
            "highlight.color" => highlight = Some(color),
            "mid.light.color" | "mid.color" => mid = Some(color),
            _ => {}
        }
    }

    let bg_window = win.or(base)?;
    let bg_widget = btn.or(base).unwrap_or(bg_window);
    let fg_primary = text.unwrap_or(ColorRgba::rgb(0xEE, 0xEE, 0xEC));
    let accent = highlight.unwrap_or(ColorRgba::rgb(0x52, 0x94, 0xE2));

    Some(build_theme_from_palette(
        bg_window,
        bg_widget,
        fg_primary,
        dis_text,
        accent,
        ColorRgba::rgb(255, 255, 255),
        mid,
    ))
}

fn find_gtk_css_for_name(name: &str) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".themes"));
        roots.push(home.join(".local/share/themes"));
    }
    roots.push(PathBuf::from("/usr/share/themes"));
    for r in roots {
        let p = r.join(name).join("gtk-3.0").join("gtk.css");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_kvantum_for_name(name: &str) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".config/Kvantum"));
    }
    roots.push(PathBuf::from("/usr/share/Kvantum"));
    for r in roots {
        let p = r.join(name).join(format!("{name}.kvconfig"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Reads the user's active GTK3 or Kvantum theme from standard XDG config files.
#[must_use]
pub fn load_active_system_theme() -> Option<Theme> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let gtk_ini = home.join(".config/gtk-3.0/settings.ini");
    if let Ok(ini) = crate::security::read_text(&gtk_ini, crate::security::THEME_LIMIT) {
        for line in ini.lines() {
            if let Some(name) = line.trim().strip_prefix("gtk-theme-name=") {
                let name = name.trim();
                if let Some(css_path) = find_gtk_css_for_name(name) {
                    if let Ok(css) =
                        crate::security::read_text(css_path, crate::security::THEME_LIMIT)
                    {
                        if let Some(t) = parse_gtk_css_theme(&css) {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }

    let kv_ini = home.join(".config/Kvantum/kvantum.kvconfig");
    if let Ok(ini) = crate::security::read_text(&kv_ini, crate::security::THEME_LIMIT) {
        for line in ini.lines() {
            if let Some(name) = line.trim().strip_prefix("theme=") {
                let name = name.trim();
                if let Some(kv_path) = find_kvantum_for_name(name) {
                    if let Ok(kv) =
                        crate::security::read_text(kv_path, crate::security::THEME_LIMIT)
                    {
                        if let Some(t) = parse_kvantum_kvconfig(&kv) {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }

    None
}

/// Reads the user's active icon theme from GTK3 (`settings.ini`).
#[must_use]
pub fn load_active_system_icon_theme() -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let gtk_ini = home.join(".config/gtk-3.0/settings.ini");
    if let Ok(ini) = crate::security::read_text(&gtk_ini, crate::security::THEME_LIMIT) {
        for line in ini.lines() {
            if let Some(name) = line.trim().strip_prefix("gtk-icon-theme-name=") {
                let n = name.trim();
                if !n.is_empty() {
                    return Some(n.to_string());
                }
            }
        }
    }

    None
}

/// Loads a theme by spec (`system`, `arena:<name>`, `gtk:<name>`, `kvantum:<name>`).
#[must_use]
pub fn load_theme_by_spec(spec: &str) -> Option<Theme> {
    let s = spec.trim();
    if s.eq_ignore_ascii_case("system") || s.eq_ignore_ascii_case("auto") {
        return load_active_system_theme();
    }
    if let Some(name) = s.strip_prefix("arena:") {
        if let Some(dir) = arena_themes_dir() {
            let p = dir.join(format!("{name}.toml"));
            if let Ok(raw) = crate::security::read_text(p, crate::security::THEME_LIMIT) {
                return Some(parse_arena_theme_toml(&raw));
            }
        }
        let sys = Path::new("/usr/share/arenade/themes").join(format!("{name}.toml"));
        if let Ok(raw) = crate::security::read_text(sys, crate::security::THEME_LIMIT) {
            return Some(parse_arena_theme_toml(&raw));
        }
        return None;
    }
    if let Some(name) = s.strip_prefix("gtk:") {
        let p = find_gtk_css_for_name(name)?;
        let raw = crate::security::read_text(p, crate::security::THEME_LIMIT).ok()?;
        return parse_gtk_css_theme(&raw);
    }
    if let Some(name) = s.strip_prefix("kvantum:") {
        let p = find_kvantum_for_name(name)?;
        let raw = crate::security::read_text(p, crate::security::THEME_LIMIT).ok()?;
        return parse_kvantum_kvconfig(&raw);
    }
    None
}

/// Discovers user-installed Arena TOML, GTK3, and Kvantum themes on the system.
#[must_use]
pub fn discover_external_themes() -> Vec<ExternalThemeEntry> {
    let mut out = Vec::new();
    if let Some(dir) = arena_themes_dir() {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten().take(16) {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        out.push(ExternalThemeEntry {
                            label: InlineStr::from_str_truncate(&format!("Arena: {stem}")),
                            spec: InlineStr::from_str_truncate(&format!("arena:{stem}")),
                        });
                    }
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir("/usr/share/themes") {
        for entry in rd.flatten().take(24) {
            let p = entry.path();
            if p.join("gtk-3.0/gtk.css").is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    out.push(ExternalThemeEntry {
                        label: InlineStr::from_str_truncate(&format!("GTK: {name}")),
                        spec: InlineStr::from_str_truncate(&format!("gtk:{name}")),
                    });
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir("/usr/share/Kvantum") {
        for entry in rd.flatten().take(16) {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if p.join(format!("{name}.kvconfig")).is_file() {
                    out.push(ExternalThemeEntry {
                        label: InlineStr::from_str_truncate(&format!("Kvantum: {name}")),
                        spec: InlineStr::from_str_truncate(&format!("kvantum:{name}")),
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arena_toml_gtk_css_and_kvantum_themes() {
        let toml = "bg_window = \"#23252e\"\nbg_panel = \"#1b1d24\"\naccent = \"#2777ff\"\nborder_radius = 7.0\nis_dark = true\n";
        let t1 = parse_arena_theme_toml(toml);
        assert_eq!(t1.bg_window, ColorRgba::rgb(0x23, 0x25, 0x2e));
        assert_eq!(t1.accent, ColorRgba::rgb(0x27, 0x77, 0xff));
        assert_eq!(t1.border_radius, 7.0);

        let gtk = "@define-color theme_bg_color #23252e;\n@define-color theme_base_color #272a34;\n@define-color theme_fg_color #eeeeec;\n@define-color theme_selected_bg_color #2777ff;\n";
        let t2 = parse_gtk_css_theme(gtk).unwrap();
        assert_eq!(t2.bg_window, ColorRgba::rgb(0x23, 0x25, 0x2e));
        assert_eq!(t2.text_primary, ColorRgba::rgb(0xee, 0xee, 0xec));
        assert!(t2.is_dark);

        let kv = "window.color=#383c4a\nbase.color=#404552\nhighlight.color=#5294e2\ntext.color=#ffffffc8\n";
        let t3 = parse_kvantum_kvconfig(kv).unwrap();
        assert_eq!(t3.bg_window, ColorRgba::rgb(0x38, 0x3c, 0x4a));
        assert_eq!(t3.accent, ColorRgba::rgb(0x52, 0x94, 0xe2));
    }

    #[test]
    fn wcag_contrast_ratio_matches_known_black_white_and_midgray_values() {
        let black = ColorRgba::rgb(0, 0, 0);
        let white = ColorRgba::rgb(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.001);
        assert!((relative_luminance(black) - 0.0).abs() < 0.0001);
        assert!((relative_luminance(white) - 1.0).abs() < 0.0001);
    }

    #[test]
    fn ensure_contrast_preserves_compliant_colors_and_fixes_low_contrast() {
        let bg = ColorRgba::rgb(20, 24, 32);
        let good_fg = ColorRgba::rgb(240, 244, 248);
        assert_eq!(ensure_contrast(good_fg, bg, WCAG_AA_NORMAL), good_fg);

        let bad_fg = ColorRgba::rgb(45, 50, 60);
        let fixed = ensure_contrast(bad_fg, bg, WCAG_AA_NORMAL);
        assert!(contrast_ratio(fixed, bg) >= WCAG_AA_NORMAL);
        assert!(contrast_ratio(fixed, bg) < 6.0);
    }

    #[test]
    fn enforce_high_contrast_clears_all_aaa_warnings() {
        let mut theme = Theme::lxqt_dark();
        theme.text_secondary = ColorRgba::rgb(70, 74, 82);
        theme.text_on_accent = ColorRgba::rgb(40, 90, 160);
        assert!(!audit_theme_contrast(&theme, WCAG_AAA_HIGH).is_empty());

        enforce_high_contrast(&mut theme);
        assert!(audit_theme_contrast(&theme, WCAG_AAA_HIGH).is_empty());
        assert!(contrast_ratio(theme.border, theme.bg_window) >= 3.0);
    }
}
