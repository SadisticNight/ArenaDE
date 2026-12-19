//! Pure-Rust Windows 11 (Fluent 2 / WinUI 3) GTK 3, GTK 4, and libadwaita theme generator.
//!
//! Zero external runtime dependencies: emits static CSS and `index.theme` files directly
//! from Rust design tokens so GTK 3, GTK 4, and libadwaita applications share the exact
//! Windows 11 Fluent 2 look with minimal CPU/RAM overhead.

use std::fmt::Write as _;
use std::path::Path;

use crate::fluent_theme::ensure_css_import;
use crate::theme::ColorRgba;

/// Target GTK major version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GtkVersion {
    Gtk3,
    Gtk4,
}

impl GtkVersion {
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Gtk3 => "gtk-3.0",
            Self::Gtk4 => "gtk-4.0",
        }
    }

    pub const fn number(self) -> u8 {
        match self {
            Self::Gtk3 => 3,
            Self::Gtk4 => 4,
        }
    }
}

/// Supported ArenaDE Windows 11 GTK theme variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GtkThemeVariant {
    ArenaDark,
    ArenaLight,
    ArenaAcrylic,
}

impl GtkThemeVariant {
    pub const ALL: [Self; 3] = [Self::ArenaDark, Self::ArenaLight, Self::ArenaAcrylic];

    pub const fn theme_name(self) -> &'static str {
        match self {
            Self::ArenaDark => "Arena-Dark",
            Self::ArenaLight => "Arena-Light",
            Self::ArenaAcrylic => "Arena-Acrylic",
        }
    }

    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::ArenaLight)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.eq_ignore_ascii_case("Arena-Dark") || trimmed.eq_ignore_ascii_case("dark") {
            Some(Self::ArenaDark)
        } else if trimmed.eq_ignore_ascii_case("Arena-Light")
            || trimmed.eq_ignore_ascii_case("light")
        {
            Some(Self::ArenaLight)
        } else if trimmed.eq_ignore_ascii_case("Arena-Acrylic")
            || trimmed.eq_ignore_ascii_case("acrylic")
        {
            Some(Self::ArenaAcrylic)
        } else {
            None
        }
    }
}

/// Customization options for the generated Windows 11 GTK themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GtkThemeOptions {
    /// Optional custom accent color (`None` uses the Win11 rose/crimson default).
    pub accent_override: Option<ColorRgba>,
    /// Mirrors Win11 "Mostrar color de énfasis en barras de título y bordes de ventana".
    pub accent_window_border: bool,
    /// Optional subtle Mica tint extracted from the active wallpaper.
    pub mica_tint: Option<ColorRgba>,
}

/// Accent + secondary + multi-swatch palette + subtle Mica surface tint extracted from a wallpaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallpaperColors {
    pub accent: ColorRgba,
    pub secondary: ColorRgba,
    pub mica_tint: ColorRgba,
    pub palette: [ColorRgba; 4],
    pub palette_len: u8,
}

impl WallpaperColors {
    /// Derives accent, secondary, and Mica tint from a two-stop fallback wallpaper gradient.
    pub fn from_gradient(top: ColorRgba, bottom: ColorRgba) -> Self {
        let mica_tint = mix_rgb(top, bottom, 0.5);
        let accent = normalize_accent_vibrance(mix_rgb(top, bottom, 0.65));
        let secondary = normalize_accent_vibrance(top);
        let tertiary = normalize_accent_vibrance(bottom);
        Self {
            accent,
            secondary,
            mica_tint,
            palette: [accent, secondary, tertiary, mica_tint],
            palette_len: 3,
        }
    }
}

fn rgb_to_hsl(c: ColorRgba) -> (f32, f32, f32) {
    let r = f32::from(c.r) / 255.0;
    let g = f32::from(c.g) / 255.0;
    let b = f32::from(c.b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() <= 1e-5 {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if (max - g).abs() <= 1e-5 {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    (h.rem_euclid(360.0), s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> ColorRgba {
    let h = h.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-5 {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return ColorRgba::rgb(v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f32| -> u8 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let val = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (val * 255.0).round().clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgb(
        hue_to_rgb(h + 1.0 / 3.0),
        hue_to_rgb(h),
        hue_to_rgb(h - 1.0 / 3.0),
    )
}

/// Adapts an extracted accent color to maintain comfortable contrast in dark or light mode.
pub fn adapt_accent_for_mode(c: ColorRgba, is_dark: bool) -> ColorRgba {
    let (h, s, l) = rgb_to_hsl(c);
    let sat = if s >= 0.12 { s.clamp(0.42, 0.85) } else { s };
    let light = if is_dark {
        l.clamp(0.60, 0.76)
    } else {
        l.clamp(0.34, 0.48)
    };
    hsl_to_rgb(h, sat, light)
}

fn normalize_accent_vibrance(c: ColorRgba) -> ColorRgba {
    let lum = 0.2126 * f32::from(c.r) + 0.7152 * f32::from(c.g) + 0.0722 * f32::from(c.b);
    if lum < 75.0 {
        mix_rgb(c, ColorRgba::rgb(255, 255, 255), 0.28)
    } else if lum > 220.0 {
        mix_rgb(c, ColorRgba::rgb(0, 0, 0), 0.18)
    } else {
        c
    }
}

/// Extracts dominant vibrant accent + average Mica tint from a wallpaper image in pure Rust.
pub fn extract_wallpaper_colors(path: &Path) -> Option<WallpaperColors> {
    let img = image::open(path).ok()?.to_rgb8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }

    let step_x = (w / 64).max(1) as usize;
    let step_y = (h / 36).max(1) as usize;

    let mut sum_r: u64 = 0;
    let mut sum_g: u64 = 0;
    let mut sum_b: u64 = 0;
    let mut count: u64 = 0;

    // 12 hue buckets (30 deg each): (weight_sum, r_sum, g_sum, b_sum)
    let mut buckets = [(0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64); 12];

    for y in (0..h as usize).step_by(step_y) {
        for x in (0..w as usize).step_by(step_x) {
            let px = img.get_pixel(x as u32, y as u32);
            let c = ColorRgba::rgb(px[0], px[1], px[2]);
            sum_r += u64::from(c.r);
            sum_g += u64::from(c.g);
            sum_b += u64::from(c.b);
            count += 1;

            let (hue, sat, light) = rgb_to_hsl(c);
            if sat < 0.18 || !(0.12..=0.90).contains(&light) {
                continue;
            }
            let weight = f64::from(sat * sat * (1.0 - (light - 0.5).abs() * 1.4).max(0.1));
            let idx = ((hue / 30.0) as usize).min(11);
            buckets[idx].0 += weight;
            buckets[idx].1 += f64::from(c.r) * weight;
            buckets[idx].2 += f64::from(c.g) * weight;
            buckets[idx].3 += f64::from(c.b) * weight;
        }
    }

    if count == 0 {
        return None;
    }
    let mica_tint = ColorRgba::rgb(
        (sum_r / count) as u8,
        (sum_g / count) as u8,
        (sum_b / count) as u8,
    );

    let mut ranked: Vec<(usize, f64, ColorRgba)> = buckets
        .iter()
        .enumerate()
        .filter(|(_, b)| b.0 > 0.0)
        .map(|(idx, b)| {
            let raw = ColorRgba::rgb(
                (b.1 / b.0).round().clamp(0.0, 255.0) as u8,
                (b.2 / b.0).round().clamp(0.0, 255.0) as u8,
                (b.3 / b.0).round().clamp(0.0, 255.0) as u8,
            );
            (idx, b.0, normalize_accent_vibrance(raw))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut chosen_idx = [usize::MAX; 4];
    let mut palette = [mica_tint; 4];
    let mut palette_len: usize = 0;

    let circular_dist = |a: usize, b: usize| -> usize {
        let d = a.abs_diff(b);
        d.min(12 - d)
    };

    for min_dist in [2_usize, 1_usize] {
        for &(idx, _, color) in &ranked {
            if palette_len >= 4 {
                break;
            }
            let already = chosen_idx[..palette_len]
                .iter()
                .any(|&c| circular_dist(c, idx) < min_dist);
            if !already {
                chosen_idx[palette_len] = idx;
                palette[palette_len] = color;
                palette_len += 1;
            }
        }
    }

    if palette_len == 0 {
        let fallback = normalize_accent_vibrance(mica_tint);
        palette[0] = fallback;
        palette_len = 1;
    }

    let accent = palette[0];
    let secondary = if palette_len >= 2 {
        palette[1]
    } else {
        let (h, s, l) = rgb_to_hsl(accent);
        hsl_to_rgb(h + 35.0, s, l)
    };

    Some(WallpaperColors {
        accent,
        secondary,
        mica_tint,
        palette,
        palette_len: palette_len as u8,
    })
}

/// Applies deterministic Win11 Mica tinting from `tint` to a native ArenaDE [`Theme`].
pub fn apply_mica_to_theme(theme: &mut crate::theme::Theme, tint: ColorRgba) {
    if theme.is_dark {
        theme.bg_window = mix_rgb(ColorRgba::rgb(0x20, 0x20, 0x20), tint, 0.08);
        theme.bg_panel = mix_rgb(ColorRgba::rgb(0x24, 0x24, 0x24), tint, 0.08);
        theme.bg_widget = mix_rgb(ColorRgba::rgb(0x2b, 0x2b, 0x2b), tint, 0.07);
        theme.bg_hover = mix_rgb(ColorRgba::rgb(0x34, 0x34, 0x34), tint, 0.07);
        theme.bg_active = mix_rgb(ColorRgba::rgb(0x3a, 0x3a, 0x3a), tint, 0.08);
        theme.bg_tooltip = mix_rgb(ColorRgba::rgb(0x2c, 0x2c, 0x2c), tint, 0.07);
        theme.border = mix_rgb(ColorRgba::rgb(0x3b, 0x3b, 0x3b), tint, 0.09);
        theme.separator = mix_rgb(ColorRgba::rgb(0x33, 0x33, 0x33), tint, 0.08);
    } else {
        theme.bg_window = mix_rgb(ColorRgba::rgb(0xf3, 0xf3, 0xf3), tint, 0.05);
        theme.bg_panel = mix_rgb(ColorRgba::rgb(0xf0, 0xf0, 0xf0), tint, 0.05);
        theme.bg_widget = mix_rgb(ColorRgba::rgb(0xfb, 0xfb, 0xfb), tint, 0.03);
        theme.bg_hover = mix_rgb(ColorRgba::rgb(0xea, 0xea, 0xea), tint, 0.04);
        theme.bg_active = mix_rgb(ColorRgba::rgb(0xe0, 0xe0, 0xe0), tint, 0.05);
        theme.bg_tooltip = mix_rgb(ColorRgba::rgb(0xfc, 0xfc, 0xfc), tint, 0.03);
        theme.border = mix_rgb(ColorRgba::rgb(0xd4, 0xd4, 0xd4), tint, 0.05);
        theme.separator = mix_rgb(ColorRgba::rgb(0xe2, 0xe2, 0xe2), tint, 0.04);
    }
}

/// Resolves `cfg.theme` from the active wallpaper when `auto_accent_from_wallpaper` is enabled.
/// Returns `true` if any theme color changed; leaves manual themes untouched when disabled.
pub fn resolve_wallpaper_theme(cfg: &mut crate::config::ArenaConfig) -> bool {
    if !cfg.auto_accent_from_wallpaper {
        return false;
    }
    let wp = (!cfg.wallpaper_png.is_empty())
        .then(|| extract_wallpaper_colors(Path::new(cfg.wallpaper_png.as_str())))
        .flatten()
        .unwrap_or_else(|| WallpaperColors::from_gradient(cfg.wallpaper_top, cfg.wallpaper_bottom));

    let prev = (
        cfg.theme.accent,
        cfg.theme.border_focus,
        cfg.theme.text_on_accent,
        cfg.theme.bg_window,
        cfg.theme.bg_panel,
        cfg.theme.bg_widget,
        cfg.theme.bg_hover,
        cfg.theme.bg_active,
        cfg.theme.bg_tooltip,
        cfg.theme.border,
        cfg.theme.separator,
    );

    if matches!(cfg.window_material.kind.as_str(), "mica" | "acrylic") {
        apply_mica_to_theme(&mut cfg.theme, wp.mica_tint);
    }
    let accent = adapt_accent_for_mode(wp.accent, cfg.theme.is_dark);
    cfg.theme.accent = accent;
    cfg.theme.border_focus = accent;
    cfg.theme.text_on_accent = contrast_fg(accent);

    let next = (
        cfg.theme.accent,
        cfg.theme.border_focus,
        cfg.theme.text_on_accent,
        cfg.theme.bg_window,
        cfg.theme.bg_panel,
        cfg.theme.bg_widget,
        cfg.theme.bg_hover,
        cfg.theme.bg_active,
        cfg.theme.bg_tooltip,
        cfg.theme.border,
        cfg.theme.separator,
    );
    prev != next
}

/// Formats an opaque RGB color as `#rrggbb`.
pub fn hex_rgb(c: ColorRgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Formats an RGBA color with explicit floating-point alpha (`0.0..=1.0`).
pub fn rgba_css(c: ColorRgba, alpha: f32) -> String {
    let a = alpha.clamp(0.0, 1.0);
    format!("rgba({}, {}, {}, {:.2})", c.r, c.g, c.b, a)
}

/// Parses `#RRGGBB` or `RRGGBB` into `ColorRgba`.
pub fn parse_hex_color(s: &str) -> Option<ColorRgba> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(ColorRgba::rgb(r, g, b))
}

/// Chooses legible foreground text (`#1a1216` or `#ffffff`) for a given accent background.
pub fn contrast_fg(bg: ColorRgba) -> ColorRgba {
    let lum = 0.2126 * f32::from(bg.r) + 0.7152 * f32::from(bg.g) + 0.0722 * f32::from(bg.b);
    if lum > 148.0 {
        ColorRgba::rgb(0x1a, 0x12, 0x16)
    } else {
        ColorRgba::rgb(0xff, 0xff, 0xff)
    }
}

/// Linearly interpolates two RGB colors (`t = 0.0` -> `a`, `t = 1.0` -> `b`).
pub fn mix_rgb(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 {
        (f32::from(x) + (f32::from(y) - f32::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgb(lerp(a.r, b.r), lerp(a.g, b.g), lerp(a.b, b.b))
}

/// Resolved WinUI 3 / Fluent 2 palette for a given variant and options.
#[derive(Debug, Clone)]
pub struct FluentPalette {
    pub is_dark: bool,
    pub window_bg: String,
    pub headerbar_bg: String,
    pub sidebar_bg: String,
    pub card_bg: String,
    pub popover_bg: String,
    pub view_bg: String,
    pub fg_primary: String,
    pub fg_secondary: String,
    pub fg_disabled: String,
    pub accent_bg: String,
    pub accent_fg: String,
    pub accent_hover: String,
    pub accent_active: String,
    pub destructive_bg: String,
    pub destructive_fg: String,
    pub card_border: String,
    pub card_divider: String,
    pub control_bg: String,
    pub control_hover_bg: String,
    pub control_active_bg: String,
    pub control_border: String,
    pub control_top_border: String,
    pub entry_bg: String,
    pub entry_focus_bg: String,
    pub entry_bottom_border: String,
    pub popover_border: String,
    pub row_hover_bg: String,
    pub row_selected_bg: String,
    pub switch_off_border: String,
    pub switch_off_thumb: String,
    pub trough_bg: String,
    pub window_border: String,
    pub window_border_backdrop: String,
    pub scrollbar_thumb: String,
    pub scrollbar_thumb_hover: String,
    pub border_token: String,
    pub unfocused_selected_bg: String,
}

impl FluentPalette {
    pub fn from_variant(variant: GtkThemeVariant, opts: &GtkThemeOptions) -> Self {
        let default_accent = match variant {
            GtkThemeVariant::ArenaDark | GtkThemeVariant::ArenaAcrylic => {
                ColorRgba::rgb(0xed, 0x91, 0xaa)
            }
            GtkThemeVariant::ArenaLight => ColorRgba::rgb(0xb8, 0x32, 0x5a),
        };
        let accent = opts.accent_override.unwrap_or(default_accent);
        let accent_fg = contrast_fg(accent);

        match variant {
            GtkThemeVariant::ArenaDark | GtkThemeVariant::ArenaAcrylic => {
                let is_acrylic = matches!(variant, GtkThemeVariant::ArenaAcrylic);
                let accent_hover = mix_rgb(accent, ColorRgba::rgb(255, 255, 255), 0.10);
                let accent_active = mix_rgb(accent, ColorRgba::rgb(0, 0, 0), 0.14);
                let accent_hex = hex_rgb(accent);
                let (base_rgb, card_rgb, pop_rgb, border_rgb) = match opts.mica_tint {
                    Some(tint) => (
                        mix_rgb(ColorRgba::rgb(0x20, 0x20, 0x20), tint, 0.08),
                        mix_rgb(ColorRgba::rgb(0x29, 0x29, 0x29), tint, 0.07),
                        mix_rgb(ColorRgba::rgb(0x2c, 0x2c, 0x2c), tint, 0.06),
                        mix_rgb(ColorRgba::rgb(0x3a, 0x3a, 0x3a), tint, 0.10),
                    ),
                    None => (
                        ColorRgba::rgb(0x20, 0x1e, 0x1f),
                        ColorRgba::rgb(0x29, 0x26, 0x27),
                        ColorRgba::rgb(0x2c, 0x29, 0x2a),
                        ColorRgba::rgb(0x3a, 0x36, 0x38),
                    ),
                };
                let window_border = if opts.accent_window_border {
                    accent_hex.clone()
                } else {
                    hex_rgb(border_rgb)
                };
                let base_str = if is_acrylic {
                    rgba_css(base_rgb, 0.88)
                } else {
                    hex_rgb(base_rgb)
                };
                let card_str = if is_acrylic {
                    rgba_css(card_rgb, 0.78)
                } else {
                    hex_rgb(card_rgb)
                };
                let view_str = if is_acrylic {
                    rgba_css(card_rgb, 0.82)
                } else {
                    hex_rgb(card_rgb)
                };

                Self {
                    is_dark: true,
                    window_bg: base_str.clone(),
                    headerbar_bg: base_str.clone(),
                    sidebar_bg: base_str,
                    card_bg: card_str,
                    popover_bg: hex_rgb(pop_rgb),
                    view_bg: view_str,
                    fg_primary: "#f5f2f3".to_string(),
                    fg_secondary: "#b5aeb1".to_string(),
                    fg_disabled: "rgba(245, 242, 243, 0.36)".to_string(),
                    accent_bg: accent_hex,
                    accent_fg: hex_rgb(accent_fg),
                    accent_hover: hex_rgb(accent_hover),
                    accent_active: hex_rgb(accent_active),
                    destructive_bg: "#c42b1c".to_string(),
                    destructive_fg: "#ffffff".to_string(),
                    card_border: "rgba(255, 255, 255, 0.06)".to_string(),
                    card_divider: "rgba(255, 255, 255, 0.05)".to_string(),
                    control_bg: "rgba(255, 255, 255, 0.06)".to_string(),
                    control_hover_bg: "rgba(255, 255, 255, 0.09)".to_string(),
                    control_active_bg: "rgba(255, 255, 255, 0.04)".to_string(),
                    control_border: "rgba(255, 255, 255, 0.07)".to_string(),
                    control_top_border: "rgba(255, 255, 255, 0.11)".to_string(),
                    entry_bg: "rgba(255, 255, 255, 0.05)".to_string(),
                    entry_focus_bg: "#1c1a1b".to_string(),
                    entry_bottom_border: "rgba(255, 255, 255, 0.54)".to_string(),
                    popover_border: "rgba(255, 255, 255, 0.08)".to_string(),
                    row_hover_bg: "rgba(255, 255, 255, 0.05)".to_string(),
                    row_selected_bg: "rgba(255, 255, 255, 0.07)".to_string(),
                    switch_off_border: "rgba(255, 255, 255, 0.56)".to_string(),
                    switch_off_thumb: "rgba(255, 255, 255, 0.78)".to_string(),
                    trough_bg: "rgba(255, 255, 255, 0.14)".to_string(),
                    window_border,
                    window_border_backdrop: "#2a2728".to_string(),
                    scrollbar_thumb: "rgba(255, 255, 255, 0.28)".to_string(),
                    scrollbar_thumb_hover: "rgba(255, 255, 255, 0.48)".to_string(),
                    border_token: "#3d393b".to_string(),
                    unfocused_selected_bg: "#343032".to_string(),
                }
            }
            GtkThemeVariant::ArenaLight => {
                let accent_hover = mix_rgb(accent, ColorRgba::rgb(0, 0, 0), 0.10);
                let accent_active = mix_rgb(accent, ColorRgba::rgb(0, 0, 0), 0.20);
                let accent_hex = hex_rgb(accent);
                let (base_rgb, card_rgb) = match opts.mica_tint {
                    Some(tint) => (
                        mix_rgb(ColorRgba::rgb(0xf3, 0xf3, 0xf3), tint, 0.05),
                        mix_rgb(ColorRgba::rgb(0xfb, 0xfb, 0xfb), tint, 0.03),
                    ),
                    None => (
                        ColorRgba::rgb(0xf3, 0xf3, 0xf3),
                        ColorRgba::rgb(0xfb, 0xfb, 0xfb),
                    ),
                };
                let window_border = if opts.accent_window_border {
                    accent_hex.clone()
                } else {
                    "#c9c9c9".to_string()
                };

                Self {
                    is_dark: false,
                    window_bg: hex_rgb(base_rgb),
                    headerbar_bg: hex_rgb(base_rgb),
                    sidebar_bg: hex_rgb(base_rgb),
                    card_bg: hex_rgb(card_rgb),
                    popover_bg: "#fcfcfc".to_string(),
                    view_bg: hex_rgb(card_rgb),
                    fg_primary: "#1a1a1a".to_string(),
                    fg_secondary: "#5d5d5d".to_string(),
                    fg_disabled: "rgba(26, 26, 26, 0.36)".to_string(),
                    accent_bg: accent_hex,
                    accent_fg: hex_rgb(accent_fg),
                    accent_hover: hex_rgb(accent_hover),
                    accent_active: hex_rgb(accent_active),
                    destructive_bg: "#c42b1c".to_string(),
                    destructive_fg: "#ffffff".to_string(),
                    card_border: "rgba(0, 0, 0, 0.06)".to_string(),
                    card_divider: "rgba(0, 0, 0, 0.06)".to_string(),
                    control_bg: "rgba(255, 255, 255, 0.75)".to_string(),
                    control_hover_bg: "rgba(249, 249, 249, 0.90)".to_string(),
                    control_active_bg: "rgba(240, 240, 240, 0.70)".to_string(),
                    control_border: "rgba(0, 0, 0, 0.08)".to_string(),
                    control_top_border: "rgba(0, 0, 0, 0.16)".to_string(),
                    entry_bg: "rgba(255, 255, 255, 0.80)".to_string(),
                    entry_focus_bg: "#ffffff".to_string(),
                    entry_bottom_border: "rgba(0, 0, 0, 0.45)".to_string(),
                    popover_border: "rgba(0, 0, 0, 0.08)".to_string(),
                    row_hover_bg: "rgba(0, 0, 0, 0.04)".to_string(),
                    row_selected_bg: "rgba(0, 0, 0, 0.06)".to_string(),
                    switch_off_border: "rgba(0, 0, 0, 0.45)".to_string(),
                    switch_off_thumb: "rgba(0, 0, 0, 0.62)".to_string(),
                    trough_bg: "rgba(0, 0, 0, 0.14)".to_string(),
                    window_border,
                    window_border_backdrop: "#dcdcdc".to_string(),
                    scrollbar_thumb: "rgba(0, 0, 0, 0.28)".to_string(),
                    scrollbar_thumb_hover: "rgba(0, 0, 0, 0.46)".to_string(),
                    border_token: "#d4d4d4".to_string(),
                    unfocused_selected_bg: "#e5e5e5".to_string(),
                }
            }
        }
    }
}

fn push_color_definitions(out: &mut String, p: &FluentPalette) {
    let defs = [
        ("window_bg_color", p.window_bg.as_str()),
        ("window_fg_color", p.fg_primary.as_str()),
        ("view_bg_color", p.view_bg.as_str()),
        ("view_fg_color", p.fg_primary.as_str()),
        ("headerbar_bg_color", p.headerbar_bg.as_str()),
        ("headerbar_fg_color", p.fg_primary.as_str()),
        ("headerbar_border_color", "transparent"),
        ("headerbar_backdrop_color", p.headerbar_bg.as_str()),
        ("headerbar_shade_color", "rgba(0, 0, 0, 0.0)"),
        ("card_bg_color", p.card_bg.as_str()),
        ("card_fg_color", p.fg_primary.as_str()),
        ("card_shade_color", p.card_border.as_str()),
        ("dialog_bg_color", p.popover_bg.as_str()),
        ("dialog_fg_color", p.fg_primary.as_str()),
        ("popover_bg_color", p.popover_bg.as_str()),
        ("popover_fg_color", p.fg_primary.as_str()),
        ("sidebar_bg_color", p.sidebar_bg.as_str()),
        ("sidebar_fg_color", p.fg_primary.as_str()),
        ("sidebar_backdrop_color", p.sidebar_bg.as_str()),
        ("sidebar_shade_color", "rgba(0, 0, 0, 0.0)"),
        ("accent_color", p.accent_bg.as_str()),
        ("accent_bg_color", p.accent_bg.as_str()),
        ("accent_fg_color", p.accent_fg.as_str()),
        ("destructive_bg_color", p.destructive_bg.as_str()),
        ("destructive_fg_color", p.destructive_fg.as_str()),
        ("shade_color", "rgba(0, 0, 0, 0.18)"),
        ("scrollbar_outline_color", "transparent"),
        ("borders", p.border_token.as_str()),
        ("insensitive_fg_color", p.fg_disabled.as_str()),
        ("theme_bg_color", p.window_bg.as_str()),
        ("theme_fg_color", p.fg_primary.as_str()),
        ("theme_base_color", p.view_bg.as_str()),
        ("theme_text_color", p.fg_primary.as_str()),
        ("theme_selected_bg_color", p.accent_bg.as_str()),
        ("theme_selected_fg_color", p.accent_fg.as_str()),
        ("theme_unfocused_bg_color", p.window_bg.as_str()),
        ("theme_unfocused_fg_color", p.fg_secondary.as_str()),
        ("theme_unfocused_base_color", p.view_bg.as_str()),
        ("theme_unfocused_text_color", p.fg_secondary.as_str()),
        (
            "theme_unfocused_selected_bg_color",
            p.unfocused_selected_bg.as_str(),
        ),
        ("theme_unfocused_selected_fg_color", p.fg_primary.as_str()),
    ];

    for (k, v) in defs {
        let _ = writeln!(out, "@define-color {k} {v};");
    }
}

fn push_win11_widget_rules(out: &mut String, p: &FluentPalette, version: GtkVersion) {
    // In Light mode, Fluent 2 emphasizes the bottom edge (1px shadow border); in Dark mode, top edge is lit.
    let (btn_top_border, btn_bottom_border) = if p.is_dark {
        (p.control_top_border.as_str(), p.control_border.as_str())
    } else {
        (p.control_border.as_str(), p.control_top_border.as_str())
    };

    let _ = write!(
        out,
        "\
/* Fluent 2 / WinUI 3 surfaces & controls */
window, .background, window.background, window.background:backdrop, .background:backdrop {{
  background-color: @window_bg_color;
  background-image: none;
  color: @window_fg_color;
}}

window, headerbar, button, entry, spinbutton, switch, check, radio, popover, menu {{
  background-image: none;
  text-shadow: none;
}}

/* Seamless Win11 headerbar (no harsh divider) */
headerbar, .titlebar, headerbar:backdrop, .titlebar:backdrop {{
  background-color: @headerbar_bg_color;
  background-image: none;
  color: @headerbar_fg_color;
  border: none;
  border-bottom: none;
  box-shadow: none;
  padding: 6px 10px;
  min-height: 36px;
}}

headerbar:backdrop, .titlebar:backdrop {{
  color: {fg_sec};
}}

headerbar button.titlebutton, windowcontrols button {{
  border: none;
  background-color: transparent;
  box-shadow: none;
}}

headerbar button.titlebutton:hover, windowcontrols button:hover {{
  background-color: {row_hover};
}}

headerbar button.close:hover, windowcontrols button.close:hover {{
  background-color: #c42b1c;
  color: #ffffff;
}}

window.maximized, window.fullscreen, window.maximized headerbar, window.fullscreen headerbar {{
  border-radius: 0px;
  border: none;
}}

/* Buttons, comboboxes & dropdowns (Fluent 2 4px radius + directional border) */
button, entry, spinbutton, combobox button, dropdown button {{
  color: @window_fg_color;
  background-color: {ctrl_bg};
  border: 1px solid {ctrl_border};
  border-top-color: {btn_top};
  border-bottom-color: {btn_bottom};
  border-radius: 4px;
  padding: 6px 12px;
  min-height: 22px;
  box-shadow: none;
}}

button:hover, combobox button:hover, dropdown button:hover {{
  background-color: {ctrl_hover};
}}

button:active, button:checked {{
  background-color: {ctrl_active};
}}

button:backdrop, entry:backdrop, spinbutton:backdrop {{
  background-color: {ctrl_bg};
  color: @window_fg_color;
}}

button:disabled, entry:disabled {{
  color: {fg_dis};
  background-color: {ctrl_active};
  border-color: {card_border};
}}

button.flat {{
  background-color: transparent;
  border-color: transparent;
}}

button.flat:hover {{
  background-color: {row_hover};
}}

button.suggested-action, button.suggested-action:not(.flat), button.suggested-action:backdrop {{
  background-color: {acc};
  color: {acc_fg};
  border-color: {acc};
}}

button.suggested-action:hover {{
  background-color: {acc_hover};
  border-color: {acc_hover};
  color: {acc_fg};
}}

button.suggested-action:active {{
  background-color: {acc_active};
  border-color: {acc_active};
  color: {acc_fg};
}}

button.destructive-action, button.destructive-action:not(.flat), button.destructive-action:backdrop {{
  background-color: {dest};
  color: {dest_fg};
  border-color: {dest};
}}

button:focus-visible {{
  outline: 2px solid @accent_color;
  outline-offset: 2px;
}}

/* Entries & Win11 pill search inputs */
entry, spinbutton {{
  background-color: {entry_bg};
  border: 1px solid {ctrl_border};
  border-bottom-color: {entry_bottom};
  padding: 6px 10px;
  caret-color: @accent_color;
}}

entry.search, searchbar entry {{
  border-radius: 999px;
  padding: 5px 14px;
}}

entry:focus, entry:focus-within, spinbutton:focus-within {{
  background-color: {entry_focus};
  border-color: {ctrl_border};
  border-bottom-color: @accent_bg_color;
  box-shadow: inset 0 -2px 0 0 @accent_bg_color;
}}

selection {{
  background-color: @accent_bg_color;
  color: @accent_fg_color;
}}

/* Seamless Mica sidebar + signature Win11 left accent pill */
.sidebar, .sidebar:backdrop, .navigation-sidebar, .navigation-sidebar:backdrop {{
  background-color: @sidebar_bg_color;
  background-image: none;
  color: @sidebar_fg_color;
  border: none;
}}

list, listview {{
  background-color: transparent;
  color: @view_fg_color;
}}

row {{
  border-radius: 4px;
  padding: 7px 12px;
  margin: 2px 6px;
}}

row:hover {{
  background-color: {row_hover};
}}

row:selected,
row:selected:backdrop,
list row:selected,
list row:selected:backdrop,
listview row:selected,
.sidebar row:selected,
.sidebar row:selected:backdrop,
.navigation-sidebar row:selected,
.navigation-sidebar row:selected:backdrop,
popover listview > row:selected,
treeview.view:selected {{
  background-color: {row_sel};
  color: @window_fg_color;
  background-image: linear-gradient(to bottom, @accent_bg_color, @accent_bg_color);
  background-size: 3px 16px;
  background-position: 0px center;
  background-repeat: no-repeat;
}}

/* Cards & boxed settings groups (Win11 Settings rows) */
.card, .boxed-list {{
  background-color: @card_bg_color;
  color: @card_fg_color;
  border: 1px solid {card_border};
  border-radius: 8px;
  box-shadow: none;
}}

.boxed-list > row {{
  padding: 12px 16px;
  margin: 0px;
  border-radius: 0px;
  border-bottom: 1px solid {card_div};
  background-image: none;
}}

.boxed-list > row:last-child {{
  border-bottom: none;
}}

.dim-label, .dim-label:backdrop, .subtitle, .subtitle:backdrop {{
  color: {fg_sec};
  opacity: 1;
}}

.title-1 {{ font-size: 28px; font-weight: 600; }}
.title-2 {{ font-size: 20px; font-weight: 600; }}

/* Win11 Toggle Switch (hollow outline off, solid accent on) */
switch {{
  background-color: transparent;
  border: 1px solid {sw_off_border};
  border-radius: 10px;
  min-width: 32px;
  min-height: 12px;
  padding: 3px;
  box-shadow: none;
}}

switch:hover {{
  background-color: {row_hover};
}}

switch:checked, switch:checked:backdrop {{
  background-color: @accent_bg_color;
  border-color: @accent_bg_color;
}}

switch slider {{
  background-color: {sw_off_thumb};
  border: none;
  border-radius: 50%;
  min-width: 12px;
  min-height: 12px;
  box-shadow: none;
}}

switch:checked slider, switch:checked:backdrop slider {{
  background-color: @accent_fg_color;
  background-image: none;
  border: none;
  box-shadow: none;
}}

/* Checkboxes & Radios */
check, radio {{
  background-color: transparent;
  border: 1px solid {sw_off_border};
  min-width: 18px;
  min-height: 18px;
  box-shadow: none;
}}

check {{ border-radius: 4px; }}
radio {{ border-radius: 50%; }}

check:hover, radio:hover {{
  background-color: {row_hover};
}}

check:checked, check:checked:backdrop, check:indeterminate, radio:checked, radio:checked:backdrop {{
  background-color: @accent_bg_color;
  border-color: @accent_bg_color;
  color: @accent_fg_color;
}}

/* Scales / Sliders & Progress Bars */
scale trough, progressbar trough {{
  background-color: {trough_bg};
  border: none;
  border-radius: 4px;
  min-height: 4px;
}}

scale highlight,
scale highlight:backdrop,
scale trough highlight,
scale trough highlight:backdrop,
progressbar progress,
progressbar progress:backdrop,
progressbar trough progress,
progressbar trough progress:backdrop {{
  background-color: @accent_bg_color;
  border: none;
  border-radius: 4px;
  min-height: 4px;
}}

scale.horizontal highlight {{ min-width: 0px; margin: 0px; }}
scale.vertical highlight {{ min-height: 0px; margin: 0px; }}

scale slider {{
  background-color: @accent_bg_color;
  border: 4px solid @card_bg_color;
  border-radius: 50%;
  min-width: 10px;
  min-height: 10px;
  box-shadow: 0 0 0 1px {ctrl_border};
}}

/* Scrollbars */
scrollbar {{
  background-color: transparent;
}}

scrollbar slider {{
  background-color: {sb_thumb};
  border: none;
  border-radius: 6px;
  min-width: 4px;
  min-height: 24px;
  margin: 3px;
}}

scrollbar slider:hover {{
  background-color: {sb_hover};
  min-width: 6px;
}}

/* Popovers, Dropdown menus & Tooltips */
popover > contents, menu {{
  background-color: @popover_bg_color;
  color: @popover_fg_color;
  border: 1px solid {pop_border};
  border-radius: 8px;
  padding: 4px;
  box-shadow: 0 6px 20px rgba(0, 0, 0, 0.32);
}}

menuitem {{
  border-radius: 4px;
  padding: 6px 12px;
}}

menuitem:hover {{
  background-color: {row_hover};
}}

notebook > header {{
  background-color: transparent;
  border: none;
}}

notebook > header tab {{
  padding: 8px 16px;
  border: none;
  color: {fg_sec};
}}

notebook > header tab:checked {{
  color: @window_fg_color;
  box-shadow: inset 0 -2px 0 0 @accent_bg_color;
}}

separator {{
  background-color: {card_div};
  min-width: 1px;
  min-height: 1px;
}}

tooltip {{
  background-color: @popover_bg_color;
  color: @popover_fg_color;
  border: 1px solid {pop_border};
  border-radius: 6px;
}}

.link, button.link {{
  color: @accent_color;
}}
",
        fg_sec = p.fg_secondary,
        row_hover = p.row_hover_bg,
        ctrl_bg = p.control_bg,
        ctrl_border = p.control_border,
        btn_top = btn_top_border,
        btn_bottom = btn_bottom_border,
        ctrl_hover = p.control_hover_bg,
        ctrl_active = p.control_active_bg,
        fg_dis = p.fg_disabled,
        card_border = p.card_border,
        acc = p.accent_bg,
        acc_fg = p.accent_fg,
        acc_hover = p.accent_hover,
        acc_active = p.accent_active,
        dest = p.destructive_bg,
        dest_fg = p.destructive_fg,
        entry_bg = p.entry_bg,
        entry_bottom = p.entry_bottom_border,
        entry_focus = p.entry_focus_bg,
        row_sel = p.row_selected_bg,
        card_div = p.card_divider,
        sw_off_border = p.switch_off_border,
        sw_off_thumb = p.switch_off_thumb,
        trough_bg = p.trough_bg,
        sb_thumb = p.scrollbar_thumb,
        sb_hover = p.scrollbar_thumb_hover,
        pop_border = p.popover_border,
    );

    // Caption glyphs are vectors, independent of the user's icon theme.
    let caption_uri = |icon| {
        let svg = crate::fluent_theme::render_caption_svg(icon, None, &p.fg_primary);
        format!(
            "data:image/svg+xml,{}",
            svg.trim()
                .replace('\"', "'")
                .replace('#', "%23")
                .replace('<', "%3C")
                .replace('>', "%3E")
        )
    };
    for (class, icon) in [
        ("minimize", crate::fluent_theme::CaptionIcon::Iconify),
        ("maximize", crate::fluent_theme::CaptionIcon::Max),
        ("close", crate::fluent_theme::CaptionIcon::Close),
    ] {
        let uri = caption_uri(icon);
        let _ = writeln!(out, "headerbar button.titlebutton.{class}, windowcontrols button.{class} {{ background-image: url(\"{uri}\"); background-size: 46px 36px; background-position: center; background-repeat: no-repeat; }}");
    }
    out.push_str("headerbar button.titlebutton, windowcontrols button { min-width: 46px; min-height: 32px; padding: 0px; border-radius: 0px; }\nheaderbar button.titlebutton image, windowcontrols button image { opacity: 0; }\n");

    // Geometry shared by GTK applications that use settings cards. Keep the
    // user's configured font family (Hack Nerd Font in ArenaDE) inherited.
    out.push_str(include_str!(
        "../../../dist/gtk/arena/reference-geometry.css"
    ));

    match version {
        GtkVersion::Gtk3 => {
            let _ = write!(
                out,
                "\nwindow.csd decoration {{\n  border-radius: 8px;\n  border: 1px solid {wb};\n  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.28);\n}}\nwindow.csd:backdrop decoration {{\n  border-color: {wbb};\n}}\n",
                wb = p.window_border,
                wbb = p.window_border_backdrop,
            );
        }
        GtkVersion::Gtk4 => {
            let _ = write!(
                out,
                "\nwindow.csd {{\n  border-radius: 8px;\n  border: 1px solid {wb};\n}}\nwindow.csd:backdrop {{\n  border-color: {wbb};\n}}\nwindowcontrols button {{\n  min-width: 36px;\n  min-height: 28px;\n  padding: 2px;\n}}\n",
                wb = p.window_border,
                wbb = p.window_border_backdrop,
            );
        }
    }
}

/// Renders a complete standalone GTK 3 or GTK 4 theme stylesheet (`gtk.css`).
pub fn render_gtk_stylesheet(
    variant: GtkThemeVariant,
    version: GtkVersion,
    opts: &GtkThemeOptions,
) -> String {
    let p = FluentPalette::from_variant(variant, opts);
    let resource = match (version, p.is_dark) {
        (GtkVersion::Gtk3, true) => "Adwaita/gtk-contained-dark.css",
        (GtkVersion::Gtk3, false) => "Adwaita/gtk-contained.css",
        (GtkVersion::Gtk4, true) => "Default/Default-dark.css",
        (GtkVersion::Gtk4, false) => "Default/Default-light.css",
    };

    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "/* {} — GTK {}. Generated in pure Rust by core_ui::gtk_theme. */",
        variant.theme_name(),
        version.number()
    );
    let _ = writeln!(
        out,
        "@import url(\"resource:///org/gtk/libgtk/theme/{resource}\");"
    );
    push_color_definitions(&mut out, &p);
    push_win11_widget_rules(&mut out, &p, version);
    out
}

/// Renders a user-layer override stylesheet (`arena-win11.css`) for `~/.config/gtk-{3,4}.0/`
/// so `libadwaita` and GTK3/4 apps receive the exact Windows 11 tokens and widgets.
pub fn render_libadwaita_override_css(
    variant: GtkThemeVariant,
    version: GtkVersion,
    opts: &GtkThemeOptions,
) -> String {
    let p = FluentPalette::from_variant(variant, opts);
    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "/* {} user override — GTK {} + libadwaita. Generated in pure Rust by core_ui::gtk_theme. */",
        variant.theme_name(),
        version.number()
    );
    push_color_definitions(&mut out, &p);
    push_win11_widget_rules(&mut out, &p, version);
    out
}

/// Renders a pure-Rust GTK 2 `gtkrc` theme using `engine "murrine"` and solid `#RRGGBB`
/// colors derived from the active [`GtkThemeVariant`] and [`GtkThemeOptions`].
pub fn render_gtk2_gtkrc(variant: GtkThemeVariant, opts: &GtkThemeOptions) -> String {
    let default_accent = match variant {
        GtkThemeVariant::ArenaDark | GtkThemeVariant::ArenaAcrylic => {
            ColorRgba::rgb(0xed, 0x91, 0xaa)
        }
        GtkThemeVariant::ArenaLight => ColorRgba::rgb(0xb8, 0x32, 0x5a),
    };
    let accent = opts.accent_override.unwrap_or(default_accent);
    let accent_fg = contrast_fg(accent);

    let (
        bg_rgb,
        base_rgb,
        menu_bg_rgb,
        border_rgb,
        fg_rgb,
        fg_sec_rgb,
        fg_ins_rgb,
        btn_bg_rgb,
        btn_hover_rgb,
        btn_active_rgb,
        trough_rgb,
        sb_thumb_rgb,
        sb_hover_rgb,
        entry_focus_rgb,
        unfocused_sel_rgb,
        contrast,
    ) = match variant {
        GtkThemeVariant::ArenaDark | GtkThemeVariant::ArenaAcrylic => {
            let (bg, base, menu, border) = match opts.mica_tint {
                Some(tint) => (
                    mix_rgb(ColorRgba::rgb(0x20, 0x20, 0x20), tint, 0.08),
                    mix_rgb(ColorRgba::rgb(0x29, 0x29, 0x29), tint, 0.07),
                    mix_rgb(ColorRgba::rgb(0x2c, 0x2c, 0x2c), tint, 0.06),
                    mix_rgb(ColorRgba::rgb(0x3a, 0x3a, 0x3a), tint, 0.10),
                ),
                None => (
                    ColorRgba::rgb(0x20, 0x1e, 0x1f),
                    ColorRgba::rgb(0x29, 0x26, 0x27),
                    ColorRgba::rgb(0x2c, 0x29, 0x2a),
                    ColorRgba::rgb(0x3a, 0x36, 0x38),
                ),
            };
            let fg = ColorRgba::rgb(0xf5, 0xf2, 0xf3);
            let fg_sec = ColorRgba::rgb(0xb5, 0xae, 0xb1);
            let fg_ins = mix_rgb(fg, bg, 0.62);
            let white = ColorRgba::rgb(0xff, 0xff, 0xff);
            (
                bg,
                base,
                menu,
                border,
                fg,
                fg_sec,
                fg_ins,
                mix_rgb(bg, white, 0.07),
                mix_rgb(bg, white, 0.12),
                mix_rgb(bg, white, 0.04),
                mix_rgb(bg, white, 0.14),
                mix_rgb(bg, white, 0.28),
                mix_rgb(bg, white, 0.46),
                ColorRgba::rgb(0x1c, 0x1a, 0x1b),
                ColorRgba::rgb(0x34, 0x30, 0x32),
                "0.35",
            )
        }
        GtkThemeVariant::ArenaLight => {
            let (bg, base) = match opts.mica_tint {
                Some(tint) => (
                    mix_rgb(ColorRgba::rgb(0xf3, 0xf3, 0xf3), tint, 0.05),
                    mix_rgb(ColorRgba::rgb(0xfb, 0xfb, 0xfb), tint, 0.03),
                ),
                None => (
                    ColorRgba::rgb(0xf3, 0xf3, 0xf3),
                    ColorRgba::rgb(0xfb, 0xfb, 0xfb),
                ),
            };
            let fg = ColorRgba::rgb(0x1a, 0x1a, 0x1a);
            let fg_sec = ColorRgba::rgb(0x5d, 0x5d, 0x5d);
            let fg_ins = mix_rgb(fg, bg, 0.60);
            let black = ColorRgba::rgb(0x00, 0x00, 0x00);
            (
                bg,
                base,
                ColorRgba::rgb(0xfc, 0xfc, 0xfc),
                ColorRgba::rgb(0xd4, 0xd4, 0xd4),
                fg,
                fg_sec,
                fg_ins,
                ColorRgba::rgb(0xff, 0xff, 0xff),
                ColorRgba::rgb(0xf9, 0xf9, 0xf9),
                ColorRgba::rgb(0xf0, 0xf0, 0xf0),
                mix_rgb(bg, black, 0.14),
                mix_rgb(bg, black, 0.28),
                mix_rgb(bg, black, 0.46),
                ColorRgba::rgb(0xff, 0xff, 0xff),
                ColorRgba::rgb(0xe5, 0xe5, 0xe5),
                "0.25",
            )
        }
    };

    let bg = hex_rgb(bg_rgb);
    let fg = hex_rgb(fg_rgb);
    let base = hex_rgb(base_rgb);
    let menu_bg = hex_rgb(menu_bg_rgb);
    let border = hex_rgb(border_rgb);
    let fg_sec = hex_rgb(fg_sec_rgb);
    let fg_ins = hex_rgb(fg_ins_rgb);
    let acc = hex_rgb(accent);
    let acc_fg = hex_rgb(accent_fg);
    let btn_bg = hex_rgb(btn_bg_rgb);
    let btn_hover = hex_rgb(btn_hover_rgb);
    let btn_active = hex_rgb(btn_active_rgb);
    let trough_bg = hex_rgb(trough_rgb);
    let sb_thumb = hex_rgb(sb_thumb_rgb);
    let sb_hover = hex_rgb(sb_hover_rgb);
    let entry_focus = hex_rgb(entry_focus_rgb);
    let unfocused_sel = hex_rgb(unfocused_sel_rgb);
    let row_even = hex_rgb(mix_rgb(base_rgb, bg_rgb, 0.22));
    let link_fg = acc.clone();

    format!(
        "\
# {name} — GTK 2 Fluent 2 Theme. Generated in pure Rust by core_ui::gtk_theme.
gtk-color-scheme = \"base_color:{base}\\nfg_color:{fg}\\ntooltip_fg_color:{fg}\\nselected_bg_color:{acc}\\nselected_fg_color:{acc_fg}\\ntext_color:{fg}\\nbg_color:{bg}\\ntooltip_bg_color:{menu_bg}\\nlink_color:{link_fg}\"
gtk-auto-mnemonics = 1

style \"arena-default\" {{
  xthickness = 1
  ythickness = 1

  GtkWidget::new-tooltip-style = 1
  GtkWidget::focus-line-width = 1
  GtkWidget::focus-padding = 1

  GtkButton::child-displacement-x = 0
  GtkButton::child-displacement-y = 0
  GtkButton::default-border = {{ 0, 0, 0, 0 }}

  GtkCheckButton::indicator-size = 15
  GtkRadioButton::indicator-size = 15

  GtkPaned::handle-size = 6

  GtkRange::trough-border = 0
  GtkRange::slider-width = 10
  GtkRange::stepper-size = 0

  GtkScale::slider-length = 16
  GtkScale::trough-side-details = 1

  GtkScrollbar::min-slider-length = 30
  GtkScrollbar::has-backward-stepper = 0
  GtkScrollbar::has-forward-stepper = 0
  GtkScrollbar::has-secondary-backward-stepper = 0
  GtkScrollbar::has-secondary-forward-stepper = 0

  GtkMenuBar::internal-padding = 2
  GtkExpander::expander-size = 12
  GtkToolbar::internal-padding = 2
  GtkTreeView::expander-size = 12
  GtkTreeView::vertical-separator = 2

  GtkMenu::horizontal-padding = 2
  GtkMenu::vertical-padding = 4

  WnckTasklist::fade-overlay-rect = 0
  GtkEntry::honors-transparent-bg-hint = 1
  GtkEntry::progress-border = {{ 2, 2, 2, 2 }}

  fg[NORMAL]        = @fg_color
  fg[PRELIGHT]      = @fg_color
  fg[ACTIVE]        = @fg_color
  fg[SELECTED]      = @selected_fg_color
  fg[INSENSITIVE]   = \"{fg_ins}\"

  bg[NORMAL]        = @bg_color
  bg[PRELIGHT]      = \"{btn_hover}\"
  bg[ACTIVE]        = \"{btn_active}\"
  bg[SELECTED]      = @selected_bg_color
  bg[INSENSITIVE]   = @bg_color

  base[NORMAL]      = @base_color
  base[PRELIGHT]    = \"{btn_hover}\"
  base[ACTIVE]      = \"{unfocused_sel}\"
  base[SELECTED]    = @selected_bg_color
  base[INSENSITIVE] = @bg_color

  text[NORMAL]      = @text_color
  text[PRELIGHT]    = @text_color
  text[ACTIVE]      = @fg_color
  text[SELECTED]    = @selected_fg_color
  text[INSENSITIVE] = \"{fg_ins}\"

  engine \"murrine\" {{
    animation           = FALSE
    arrowstyle          = 1
    border_shades       = {{ 1.0, 1.0 }}
    colorize_scrollbar  = TRUE
    comboboxstyle       = 0
    contrast            = {contrast}
    focusstyle          = 3
    focus_color         = @selected_bg_color
    glazestyle          = 0
    gradient_shades     = {{ 1.0, 1.0, 1.0, 1.0 }}
    glowstyle           = 0
    highlight_shade     = 1.0
    lightborder_shade   = 1.0
    lightborderstyle    = 0
    listviewheaderstyle = 0
    listviewstyle       = 0
    menubaritemstyle    = 0
    menubarstyle        = 0
    menuitemstyle       = 0
    menustyle           = 0
    prelight_shade      = 1.0
    progressbarstyle    = 0
    reliefstyle         = 0
    rgba                = FALSE
    roundness           = 4
    scrollbarstyle      = 0
    separatorstyle      = 1
    shadow_shades       = {{ 1.0, 1.0 }}
    sliderstyle         = 0
    stepperstyle        = 1
    textstyle           = 0
    toolbarstyle        = 0
    trough_shades       = {{ 1.0, 1.0 }}
  }}
}}

style \"arena-button\" {{
  xthickness = 4
  ythickness = 3
  bg[NORMAL]      = \"{btn_bg}\"
  bg[PRELIGHT]    = \"{btn_hover}\"
  bg[ACTIVE]      = \"{btn_active}\"
  bg[INSENSITIVE] = \"{btn_active}\"
  fg[NORMAL]      = @fg_color
  fg[PRELIGHT]    = @fg_color
  fg[ACTIVE]      = @fg_color
  fg[INSENSITIVE] = \"{fg_ins}\"
  engine \"murrine\" {{
    roundness = 4
    border_shades = {{ 1.0, 1.0 }}
    gradient_shades = {{ 1.0, 1.0, 1.0, 1.0 }}
    reliefstyle = 0
  }}
}}

style \"arena-entry\" {{
  xthickness = 4
  ythickness = 4
  base[NORMAL]    = \"{btn_bg}\"
  base[ACTIVE]    = \"{entry_focus}\"
  base[SELECTED]  = @selected_bg_color
  text[NORMAL]    = @text_color
  text[SELECTED]  = @selected_fg_color
  bg[NORMAL]      = \"{border}\"
  bg[SELECTED]    = @selected_bg_color
  engine \"murrine\" {{
    roundness = 4
    focusstyle = 3
    focus_color = @selected_bg_color
  }}
}}

style \"arena-menu\" {{
  xthickness = 2
  ythickness = 4
  bg[NORMAL]   = \"{menu_bg}\"
  bg[PRELIGHT] = \"{btn_hover}\"
  bg[SELECTED] = @selected_bg_color
  fg[NORMAL]   = @fg_color
  fg[PRELIGHT] = @fg_color
  fg[SELECTED] = @selected_fg_color
  text[NORMAL] = @text_color
  engine \"murrine\" {{
    roundness = 6
    menustyle = 0
  }}
}}

style \"arena-menuitem\" {{
  xthickness = 4
  ythickness = 4
  bg[PRELIGHT] = \"{btn_hover}\"
  bg[SELECTED] = @selected_bg_color
  fg[PRELIGHT] = @fg_color
  fg[SELECTED] = @selected_fg_color
  text[PRELIGHT] = @fg_color
  text[SELECTED] = @selected_fg_color
  engine \"murrine\" {{
    roundness = 4
    menuitemstyle = 0
  }}
}}

style \"arena-menubar\" {{
  xthickness = 2
  ythickness = 2
  bg[NORMAL] = @bg_color
  fg[NORMAL] = @fg_color
  engine \"murrine\" {{
    menubarstyle = 0
  }}
}}

style \"arena-notebook\" {{
  xthickness = 4
  ythickness = 4
  bg[NORMAL] = @base_color
  bg[ACTIVE] = @bg_color
  fg[NORMAL] = @fg_color
  fg[ACTIVE] = \"{fg_sec}\"
  engine \"murrine\" {{
    roundness = 4
  }}
}}

style \"arena-scrollbar\" {{
  bg[NORMAL]      = \"{sb_thumb}\"
  bg[PRELIGHT]    = \"{sb_hover}\"
  bg[ACTIVE]      = \"{acc}\"
  bg[INSENSITIVE] = \"{trough_bg}\"
  trough-color    = \"{bg}\"
  engine \"murrine\" {{
    roundness = 6
    scrollbarstyle = 0
    colorize_scrollbar = FALSE
  }}
}}

style \"arena-progressbar\" {{
  xthickness = 1
  ythickness = 1
  bg[NORMAL]   = \"{trough_bg}\"
  bg[SELECTED] = @selected_bg_color
  fg[PRELIGHT] = @selected_fg_color
  engine \"murrine\" {{
    roundness = 4
    progressbarstyle = 0
  }}
}}

style \"arena-scale\" {{
  bg[NORMAL]   = \"{trough_bg}\"
  bg[PRELIGHT] = \"{acc}\"
  bg[SELECTED] = @selected_bg_color
  engine \"murrine\" {{
    roundness = 6
    sliderstyle = 0
  }}
}}

style \"arena-treeview\" {{
  GtkTreeView::even-row-color = \"{row_even}\"
  GtkTreeView::odd-row-color  = @base_color
  base[NORMAL]   = @base_color
  base[ACTIVE]   = \"{unfocused_sel}\"
  base[SELECTED] = @selected_bg_color
  text[NORMAL]   = @text_color
  text[ACTIVE]   = @text_color
  text[SELECTED] = @selected_fg_color
}}

style \"arena-treeview-header\" {{
  xthickness = 4
  ythickness = 3
  bg[NORMAL]   = @bg_color
  bg[PRELIGHT] = \"{btn_hover}\"
  bg[ACTIVE]   = \"{btn_active}\"
  fg[NORMAL]   = \"{fg_sec}\"
  fg[PRELIGHT] = @fg_color
  engine \"murrine\" {{
    roundness = 0
  }}
}}

style \"arena-tooltip\" {{
  xthickness = 6
  ythickness = 4
  bg[NORMAL] = @tooltip_bg_color
  fg[NORMAL] = @tooltip_fg_color
  engine \"murrine\" {{
    roundness = 6
  }}
}}

style \"arena-checkradio\" {{
  base[NORMAL]   = \"{btn_bg}\"
  base[SELECTED] = @selected_bg_color
  text[NORMAL]   = @selected_fg_color
  text[ACTIVE]   = @selected_fg_color
  bg[PRELIGHT]   = \"{btn_hover}\"
  bg[SELECTED]   = @selected_bg_color
}}

style \"arena-frame\" {{
  xthickness = 1
  ythickness = 1
  bg[NORMAL] = @bg_color
}}

style \"arena-separator\" {{
  xthickness = 0
  ythickness = 0
  bg[NORMAL] = \"{border}\"
}}

class \"GtkWidget\"                               style \"arena-default\"
class \"GtkButton\"                               style \"arena-button\"
class \"GtkToggleButton\"                         style \"arena-button\"
class \"GtkEntry\"                                style \"arena-entry\"
class \"GtkSpinButton\"                           style \"arena-entry\"
class \"GtkMenu\"                                 style \"arena-menu\"
class \"GtkMenuBar\"                              style \"arena-menubar\"
class \"GtkNotebook\"                             style \"arena-notebook\"
class \"GtkScrollbar\"                            style \"arena-scrollbar\"
class \"GtkProgressBar\"                          style \"arena-progressbar\"
class \"GtkScale\"                                style \"arena-scale\"
class \"GtkTreeView\"                             style \"arena-treeview\"
class \"GtkCheckButton\"                          style \"arena-checkradio\"
class \"GtkRadioButton\"                          style \"arena-checkradio\"
class \"GtkFrame\"                                style \"arena-frame\"
class \"GtkSeparator\"                            style \"arena-separator\"

widget_class \"*<GtkMenuItem>*\"                  style \"arena-menuitem\"
widget_class \"*<GtkComboBox>*\"                  style \"arena-button\"
widget_class \"*<GtkComboBoxEntry>*\"             style \"arena-entry\"
widget_class \"*<GtkTreeView>*<GtkButton>*\"      style \"arena-treeview-header\"
widget_class \"*<GtkCTree>*<GtkButton>*\"         style \"arena-treeview-header\"
widget_class \"*<GtkList>*<GtkButton>*\"          style \"arena-treeview-header\"
widget \"gtk-tooltip*\"                           style \"arena-tooltip\"
",
        name = variant.theme_name(),
    )
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Installs all three `Arena-{Dark,Light,Acrylic}` GTK 3/4 themes under
/// `home_dir/.local/share/themes/` and writes the active user-layer override
/// (`arena-win11.css` + `@import`) under `config_dir/gtk-{3,4}.0/`.
pub fn install_gtk_themes_in(
    home_dir: &Path,
    config_dir: &Path,
    active: GtkThemeVariant,
    opts: &GtkThemeOptions,
) -> Result<(), String> {
    let themes_root = home_dir.join(".local/share/themes");
    for variant in GtkThemeVariant::ALL {
        let name = variant.theme_name();
        let theme_dir = themes_root.join(name);
        let index = format!(
            "[Desktop Entry]\nType=X-GNOME-Metatheme\nName={name}\nComment=Tema GTK Windows 11 Fluent 2 (ArenaDE)\n\n[X-GNOME-Metatheme]\nGtkTheme={name}\nIconTheme=ArenaDE-Cobre\n"
        );
        write_if_changed(&theme_dir.join("index.theme"), &index)?;

        for version in [GtkVersion::Gtk3, GtkVersion::Gtk4] {
            let vdir = theme_dir.join(version.dir_name());
            let css = render_gtk_stylesheet(variant, version, opts);
            write_if_changed(&vdir.join("gtk.css"), &css)?;
            write_if_changed(&vdir.join("gtk-dark.css"), "@import url(\"gtk.css\");\n")?;
        }

        let gtk2_rc = render_gtk2_gtkrc(variant, opts);
        write_if_changed(&theme_dir.join("gtk-2.0/gtkrc"), &gtk2_rc)?;
    }

    for version in [GtkVersion::Gtk3, GtkVersion::Gtk4] {
        let gtk_dir = config_dir.join(version.dir_name());
        let override_css = render_libadwaita_override_css(active, version, opts);
        write_if_changed(&gtk_dir.join("arena-win11.css"), &override_css)?;

        let main_css_path = gtk_dir.join("gtk.css");
        let existing = std::fs::read_to_string(&main_css_path).unwrap_or_default();
        let updated = ensure_css_import(&existing, "@import 'arena-win11.css';");
        write_if_changed(&main_css_path, &updated)?;
    }

    Ok(())
}

/// Renders a pure-Rust Windows 11 Fluent 2 Qt5/Qt6 stylesheet (`arena-win11.qss`)
/// from the exact same [`FluentPalette`] tokens used by GTK 3/4 and ArenaDE.
pub fn render_qt_stylesheet(variant: GtkThemeVariant, opts: &GtkThemeOptions) -> String {
    let p = FluentPalette::from_variant(variant, opts);
    let (btn_top, btn_bottom) = if p.is_dark {
        (p.control_top_border.as_str(), p.control_border.as_str())
    } else {
        (p.control_border.as_str(), p.control_top_border.as_str())
    };

    format!(
        "\
/* {} — Qt5/Qt6 Fluent 2 Style. Generated in pure Rust by core_ui::gtk_theme. */

QWidget, QMainWindow, QDialog {{
  background-color: {win_bg};
  color: {fg};
}}

QGroupBox, QFrame[frameShape=\"4\"], QFrame[frameShape=\"6\"] {{
  background-color: {card_bg};
  border: 1px solid {card_border};
  border-radius: 8px;
  margin-top: 8px;
  padding-top: 8px;
}}

QGroupBox::title {{
  subcontrol-origin: margin;
  left: 12px;
  padding: 0 4px;
  color: {fg};
}}

QPushButton, QToolButton {{
  background-color: {ctrl_bg};
  color: {fg};
  border: 1px solid {ctrl_border};
  border-top-color: {btn_top};
  border-bottom-color: {btn_bottom};
  border-radius: 4px;
  padding: 5px 12px;
  min-height: 20px;
}}

QPushButton:hover, QToolButton:hover {{
  background-color: {ctrl_hover};
}}

QPushButton:pressed, QToolButton:pressed, QToolButton:checked {{
  background-color: {ctrl_active};
}}

QPushButton:disabled, QToolButton:disabled {{
  color: {fg_dis};
  background-color: {ctrl_active};
}}

QPushButton:default {{
  background-color: {acc};
  color: {acc_fg};
  border: 1px solid {acc};
}}

QPushButton:default:hover {{
  background-color: {acc_hover};
  border-color: {acc_hover};
}}

QLineEdit, QTextEdit, QPlainTextEdit, QSpinBox, QDoubleSpinBox, QComboBox {{
  background-color: {entry_bg};
  color: {fg};
  border: 1px solid {ctrl_border};
  border-bottom: 1px solid {entry_bottom};
  border-radius: 4px;
  padding: 5px 8px;
  selection-background-color: {acc};
  selection-color: {acc_fg};
}}

QLineEdit:focus, QTextEdit:focus, QPlainTextEdit:focus, QSpinBox:focus, QComboBox:focus {{
  background-color: {entry_focus};
  border-bottom: 2px solid {acc};
}}

QComboBox::drop-down {{
  border: none;
  width: 22px;
}}

QMenu, QComboBox QAbstractItemView {{
  background-color: {pop_bg};
  color: {fg};
  border: 1px solid {pop_border};
  border-radius: 8px;
  padding: 4px;
}}

QMenu::item {{
  padding: 6px 14px;
  border-radius: 4px;
}}

QMenu::item:selected {{
  background-color: {row_sel};
  color: {fg};
  border-left: 3px solid {acc};
}}

QListView, QTreeView, QTableView {{
  background-color: {card_bg};
  color: {fg};
  border: 1px solid {card_border};
  border-radius: 8px;
  outline: none;
}}

QListView::item, QTreeView::item, QTableView::item {{
  padding: 5px 8px;
  border-radius: 4px;
}}

QListView::item:hover, QTreeView::item:hover, QTableView::item:hover {{
  background-color: {row_hover};
}}

QListView::item:selected, QTreeView::item:selected, QTableView::item:selected {{
  background-color: {row_sel};
  color: {fg};
  border-left: 3px solid {acc};
}}

QCheckBox::indicator, QRadioButton::indicator {{
  width: 16px;
  height: 16px;
  background-color: transparent;
  border: 1px solid {sw_off_border};
}}

QCheckBox::indicator {{
  border-radius: 4px;
}}

QRadioButton::indicator {{
  border-radius: 8px;
}}

QCheckBox::indicator:checked, QRadioButton::indicator:checked {{
  background-color: {acc};
  border-color: {acc};
}}

QTabWidget::pane {{
  border: 1px solid {card_border};
  border-radius: 8px;
  background-color: {card_bg};
}}

QTabBar::tab {{
  background-color: transparent;
  color: {fg_sec};
  padding: 8px 14px;
  border: none;
}}

QTabBar::tab:selected {{
  color: {fg};
  border-bottom: 2px solid {acc};
}}

QSlider::groove:horizontal, QProgressBar {{
  background-color: {trough_bg};
  height: 4px;
  border-radius: 2px;
  border: none;
}}

QSlider::sub-page:horizontal, QProgressBar::chunk {{
  background-color: {acc};
  border-radius: 2px;
}}

QSlider::handle:horizontal {{
  background-color: {acc};
  border: 3px solid {card_bg};
  width: 12px;
  height: 12px;
  margin: -6px 0;
  border-radius: 9px;
}}

QScrollBar:vertical {{
  background: transparent;
  width: 8px;
  margin: 2px;
}}

QScrollBar::handle:vertical {{
  background: {sb_thumb};
  border-radius: 4px;
  min-height: 24px;
}}

QScrollBar::handle:vertical:hover {{
  background: {sb_hover};
}}

QScrollBar:horizontal {{
  background: transparent;
  height: 8px;
  margin: 2px;
}}

QScrollBar::handle:horizontal {{
  background: {sb_thumb};
  border-radius: 4px;
  min-width: 24px;
}}

QScrollBar::handle:horizontal:hover {{
  background: {sb_hover};
}}

QScrollBar::add-line, QScrollBar::sub-line, QScrollBar::add-page, QScrollBar::sub-page {{
  background: none;
  border: none;
}}

QToolTip {{
  background-color: {pop_bg};
  color: {fg};
  border: 1px solid {pop_border};
  border-radius: 6px;
  padding: 4px 8px;
}}
",
        variant.theme_name(),
        win_bg = p.window_bg,
        fg = p.fg_primary,
        fg_sec = p.fg_secondary,
        fg_dis = p.fg_disabled,
        card_bg = p.card_bg,
        card_border = p.card_border,
        ctrl_bg = p.control_bg,
        ctrl_border = p.control_border,
        btn_top = btn_top,
        btn_bottom = btn_bottom,
        ctrl_hover = p.control_hover_bg,
        ctrl_active = p.control_active_bg,
        acc = p.accent_bg,
        acc_fg = p.accent_fg,
        acc_hover = p.accent_hover,
        entry_bg = p.entry_bg,
        entry_bottom = p.entry_bottom_border,
        entry_focus = p.entry_focus_bg,
        pop_bg = p.popover_bg,
        pop_border = p.popover_border,
        row_hover = p.row_hover_bg,
        row_sel = p.row_selected_bg,
        sw_off_border = p.switch_off_border,
        trough_bg = p.trough_bg,
        sb_thumb = p.scrollbar_thumb,
        sb_hover = p.scrollbar_thumb_hover,
    )
}

/// Installs the pure-Rust Fluent 2 Qt stylesheet (`arena-win11.qss`) into
/// `config_dir/qt5ct/qss/` and `config_dir/qt6ct/qss/`.
pub fn install_qt_style_in(
    config_dir: &Path,
    active: GtkThemeVariant,
    opts: &GtkThemeOptions,
) -> Result<(), String> {
    let qss = render_qt_stylesheet(active, opts);
    for sub in ["qt5ct/qss/arena-win11.qss", "qt6ct/qss/arena-win11.qss"] {
        write_if_changed(&config_dir.join(sub), &qss)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_variants_for_gtk3_and_gtk4() {
        let opts = GtkThemeOptions::default();
        for variant in GtkThemeVariant::ALL {
            for version in [GtkVersion::Gtk3, GtkVersion::Gtk4] {
                let css = render_gtk_stylesheet(variant, version, &opts);
                assert!(css.contains("@define-color window_bg_color"));
                assert!(css.contains("@define-color accent_bg_color"));
                assert!(css.contains("background-size: 3px 16px;"));
                assert!(css.contains("switch:checked"));
            }
        }
    }

    #[test]
    fn renders_all_variants_for_gtk2_without_rgba() {
        let opts = GtkThemeOptions::default();
        for variant in GtkThemeVariant::ALL {
            let gtkrc = render_gtk2_gtkrc(variant, &opts);
            assert!(gtkrc.contains("gtk-color-scheme"));
            assert!(gtkrc.contains("engine \"murrine\""));
            let expected_accent = match variant {
                GtkThemeVariant::ArenaDark | GtkThemeVariant::ArenaAcrylic => "#ed91aa",
                GtkThemeVariant::ArenaLight => "#b8325a",
            };
            assert!(gtkrc.contains(expected_accent));
            assert!(!gtkrc.contains("rgba("));
        }
    }

    #[test]
    fn contrast_fg_adapts_to_accent_luminance() {
        let bright_rose = ColorRgba::rgb(0xed, 0x91, 0xaa);
        assert_eq!(contrast_fg(bright_rose), ColorRgba::rgb(0x1a, 0x12, 0x16));

        let deep_blue = ColorRgba::rgb(0x00, 0x54, 0xa7);
        assert_eq!(contrast_fg(deep_blue), ColorRgba::rgb(0xff, 0xff, 0xff));
    }

    #[test]
    fn custom_accent_and_window_border_are_emitted() {
        let opts = GtkThemeOptions {
            accent_override: Some(ColorRgba::rgb(0x00, 0x78, 0xd4)),
            accent_window_border: true,
            mica_tint: None,
        };
        let css = render_gtk_stylesheet(GtkThemeVariant::ArenaDark, GtkVersion::Gtk4, &opts);
        assert!(css.contains("@define-color accent_bg_color #0078d4;"));
        assert!(css.contains("border: 1px solid #0078d4;"));
    }

    #[test]
    fn install_gtk_themes_in_is_idempotent_and_preserves_fluent_import() {
        let tmp =
            std::env::temp_dir().join(format!("arenade_gtk_theme_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let cfg_dir = tmp.join(".config");
        std::fs::create_dir_all(cfg_dir.join("gtk-4.0")).unwrap();
        std::fs::write(
            cfg_dir.join("gtk-4.0/gtk.css"),
            "@import 'arenade-fluent.css';\n",
        )
        .unwrap();

        let opts = GtkThemeOptions::default();
        install_gtk_themes_in(&tmp, &cfg_dir, GtkThemeVariant::ArenaDark, &opts).unwrap();
        install_gtk_themes_in(&tmp, &cfg_dir, GtkThemeVariant::ArenaDark, &opts).unwrap();

        for variant in GtkThemeVariant::ALL {
            let root = tmp.join(".local/share/themes").join(variant.theme_name());
            assert!(root.join("index.theme").is_file());
            assert!(root.join("gtk-2.0/gtkrc").is_file());
            assert!(root.join("gtk-3.0/gtk.css").is_file());
            assert!(root.join("gtk-3.0/gtk-dark.css").is_file());
            assert!(root.join("gtk-4.0/gtk.css").is_file());
            assert!(root.join("gtk-4.0/gtk-dark.css").is_file());
        }

        let user_gtk4 = std::fs::read_to_string(cfg_dir.join("gtk-4.0/gtk.css")).unwrap();
        assert_eq!(user_gtk4.matches("arena-win11.css").count(), 1);
        assert!(user_gtk4.contains("@import 'arenade-fluent.css';"));
        assert!(cfg_dir.join("gtk-4.0/arena-win11.css").is_file());
        assert!(cfg_dir.join("gtk-3.0/arena-win11.css").is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn wallpaper_gradient_and_mica_tint_apply_cleanly() {
        let wp = WallpaperColors::from_gradient(
            ColorRgba::rgb(0x10, 0x30, 0x60),
            ColorRgba::rgb(0x40, 0x80, 0xe0),
        );
        let opts = GtkThemeOptions {
            accent_override: Some(wp.accent),
            accent_window_border: false,
            mica_tint: Some(wp.mica_tint),
        };
        let css = render_gtk_stylesheet(GtkThemeVariant::ArenaDark, GtkVersion::Gtk4, &opts);
        assert!(css.contains(&format!(
            "@define-color accent_bg_color {};",
            hex_rgb(wp.accent)
        )));
        assert!(!css.contains("@define-color window_bg_color #201e1f;"));

        let mut theme = crate::theme::Theme::lxqt_dark();
        apply_mica_to_theme(&mut theme, wp.mica_tint);
        assert_ne!(theme.bg_window, crate::theme::Theme::lxqt_dark().bg_window);
    }

    #[test]
    fn adapt_accent_for_mode_maintains_legible_lightness() {
        let dark_src = ColorRgba::rgb(0x10, 0x20, 0x40);
        let adapted_dark = adapt_accent_for_mode(dark_src, true);
        let (_, _, l_dark) = rgb_to_hsl(adapted_dark);
        assert!((0.58..=0.78).contains(&l_dark), "dark lightness {l_dark}");

        let bright_src = ColorRgba::rgb(0xf0, 0xd0, 0xe0);
        let adapted_light = adapt_accent_for_mode(bright_src, false);
        let (_, _, l_light) = rgb_to_hsl(adapted_light);
        assert!(
            (0.32..=0.50).contains(&l_light),
            "light lightness {l_light}"
        );
    }

    #[test]
    fn resolve_wallpaper_theme_is_idempotent_and_respects_manual_override() {
        let mut cfg = crate::config::ArenaConfig::default();
        cfg.wallpaper_png.clear();
        cfg.wallpaper_top = ColorRgba::rgb(0x10, 0x30, 0x70);
        cfg.wallpaper_bottom = ColorRgba::rgb(0x30, 0x70, 0xd0);
        let manual_accent = ColorRgba::rgb(0x11, 0x22, 0x33);
        cfg.theme.accent = manual_accent;
        cfg.auto_accent_from_wallpaper = false;

        assert!(!resolve_wallpaper_theme(&mut cfg));
        assert_eq!(cfg.theme.accent, manual_accent);

        cfg.auto_accent_from_wallpaper = true;
        assert!(resolve_wallpaper_theme(&mut cfg));
        assert_ne!(cfg.theme.accent, manual_accent);
        let first_accent = cfg.theme.accent;
        let first_bg = cfg.theme.bg_window;

        assert!(!resolve_wallpaper_theme(&mut cfg));
        assert_eq!(cfg.theme.accent, first_accent);
        assert_eq!(cfg.theme.bg_window, first_bg);
    }

    #[test]
    fn renders_and_installs_qt_fluent_stylesheet() {
        let tmp =
            std::env::temp_dir().join(format!("arenade_qt_style_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let cfg_dir = tmp.join(".config");
        let opts = GtkThemeOptions::default();

        for variant in GtkThemeVariant::ALL {
            let qss = render_qt_stylesheet(variant, &opts);
            assert!(qss.contains("QPushButton"));
            assert!(qss.contains("QListView::item:selected"));
            assert!(qss.contains("border-left: 3px solid"));
        }

        install_qt_style_in(&cfg_dir, GtkThemeVariant::ArenaDark, &opts).unwrap();
        assert!(cfg_dir.join("qt5ct/qss/arena-win11.qss").is_file());
        assert!(cfg_dir.join("qt6ct/qss/arena-win11.qss").is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
