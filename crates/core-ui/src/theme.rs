//! Flat LXQt-inspired color palette, theme tokens, and 2D layout rectangle helpers.

use cosmic_text::Color as CosmicColor;
use tiny_skia::Color as SkiaColor;

/// Non-premultiplied 8-bit sRGBA color used across `core-ui`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    /// Creates an opaque RGB color (`a = 255`).
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Creates an RGBA color with explicit alpha.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Converts to `tiny_skia::Color`.
    #[must_use]
    pub fn to_tiny_skia(self) -> SkiaColor {
        SkiaColor::from_rgba8(self.r, self.g, self.b, self.a)
    }

    /// Converts to `cosmic_text::Color`.
    #[must_use]
    pub const fn to_cosmic(self) -> CosmicColor {
        CosmicColor::rgba(self.r, self.g, self.b, self.a)
    }
}

/// Flat desktop theme with complete LXQt-style color and typography tokens.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Theme {
    pub bg_window: ColorRgba,
    pub bg_panel: ColorRgba,
    pub bg_widget: ColorRgba,
    pub bg_hover: ColorRgba,
    pub bg_active: ColorRgba,
    pub bg_tooltip: ColorRgba,
    pub border: ColorRgba,
    pub border_focus: ColorRgba,
    pub separator: ColorRgba,
    pub accent: ColorRgba,
    pub text_on_accent: ColorRgba,
    pub danger: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub text_tooltip: ColorRgba,
    pub scrollbar_track: ColorRgba,
    pub scrollbar_thumb: ColorRgba,
    pub scrollbar_thumb_hover: ColorRgba,
    pub border_radius: f32,
    pub panel_gradient: Option<(ColorRgba, ColorRgba)>,
    pub widget_gradient: Option<(ColorRgba, ColorRgba)>,
    pub font_size: f32,
    pub line_height: f32,
    pub is_dark: bool,
}

impl Theme {
    /// Default flat dark LXQt-style theme (`dark`).
    #[must_use]
    pub const fn lxqt_dark() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0x21, 0x21, 0x21),
            bg_panel: ColorRgba::rgb(0x1B, 0x1B, 0x1B),
            bg_widget: ColorRgba::rgb(0x2E, 0x2E, 0x2D),
            bg_hover: ColorRgba::rgb(0x36, 0x3B, 0x44),
            bg_active: ColorRgba::rgb(0x41, 0x48, 0x54),
            bg_tooltip: ColorRgba::rgb(0x14, 0x14, 0x14),
            border: ColorRgba::rgb(0x45, 0x4B, 0x56),
            border_focus: ColorRgba::rgb(0x00, 0x54, 0xA7),
            separator: ColorRgba::rgb(0x38, 0x3C, 0x44),
            accent: ColorRgba::rgb(0x00, 0x54, 0xA7),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xB9, 0x1C, 0x1C),
            text_primary: ColorRgba::rgb(0xF9, 0xF9, 0xF9),
            text_secondary: ColorRgba::rgb(0xC8, 0xCC, 0xD4),
            text_tooltip: ColorRgba::rgb(0xF9, 0xF9, 0xF9),
            scrollbar_track: ColorRgba::rgb(0x18, 0x18, 0x18),
            scrollbar_thumb: ColorRgba::rgb(0x4C, 0x52, 0x5E),
            scrollbar_thumb_hover: ColorRgba::rgb(0x64, 0x6C, 0x7A),
            border_radius: 3.0,
            panel_gradient: Some((
                ColorRgba::rgb(0x22, 0x22, 0x24),
                ColorRgba::rgb(0x16, 0x16, 0x18),
            )),
            widget_gradient: Some((
                ColorRgba::rgb(0x34, 0x35, 0x38),
                ColorRgba::rgb(0x2A, 0x2A, 0x2C),
            )),
            font_size: 14.0,
            line_height: 20.0,
            is_dark: true,
        }
    }

    /// Classic LXQt light theme (`/usr/share/lxqt/themes/light`).
    #[must_use]
    pub const fn lxqt_light() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0xEF, 0xEF, 0xEF),
            bg_panel: ColorRgba::rgb(0xDF, 0xDF, 0xDF),
            bg_widget: ColorRgba::rgb(0xF8, 0xF8, 0xF8),
            bg_hover: ColorRgba::rgb(0xD6, 0xE4, 0xF2),
            bg_active: ColorRgba::rgb(0xC0, 0xD4, 0xEB),
            bg_tooltip: ColorRgba::rgb(0xFF, 0xFF, 0xDC),
            border: ColorRgba::rgb(0xB0, 0xB0, 0xB0),
            border_focus: ColorRgba::rgb(0x00, 0x54, 0xA7),
            separator: ColorRgba::rgb(0xC4, 0xC4, 0xC4),
            accent: ColorRgba::rgb(0x00, 0x54, 0xA7),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xC6, 0x28, 0x28),
            text_primary: ColorRgba::rgb(0x1E, 0x1E, 0x1E),
            text_secondary: ColorRgba::rgb(0x55, 0x55, 0x55),
            text_tooltip: ColorRgba::rgb(0x1E, 0x1E, 0x1E),
            scrollbar_track: ColorRgba::rgb(0xE2, 0xE2, 0xE2),
            scrollbar_thumb: ColorRgba::rgb(0xAE, 0xAE, 0xAE),
            scrollbar_thumb_hover: ColorRgba::rgb(0x88, 0x88, 0x88),
            border_radius: 2.0,
            panel_gradient: Some((
                ColorRgba::rgb(0xEF, 0xEF, 0xEF),
                ColorRgba::rgb(0xC0, 0xC0, 0xC0),
            )),
            widget_gradient: Some((
                ColorRgba::rgb(0xFA, 0xFA, 0xFA),
                ColorRgba::rgb(0xE2, 0xE2, 0xE2),
            )),
            font_size: 14.0,
            line_height: 20.0,
            is_dark: false,
        }
    }

    /// KDE Plasma / Breeze Light theme (`/usr/share/lxqt/themes/KDE-Plasma`).
    #[must_use]
    pub const fn lxqt_breeze() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0xEF, 0xF0, 0xF1),
            bg_panel: ColorRgba::rgb(0xF0, 0xF0, 0xF0),
            bg_widget: ColorRgba::rgb(0xFC, 0xFC, 0xFC),
            bg_hover: ColorRgba::rgb(0xD8, 0xEE, 0xFA),
            bg_active: ColorRgba::rgb(0xB3, 0xDF, 0xF7),
            bg_tooltip: ColorRgba::rgb(0x31, 0x36, 0x3B),
            border: ColorRgba::rgb(0xBD, 0xC3, 0xC7),
            border_focus: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            separator: ColorRgba::rgb(0xD5, 0xD9, 0xDC),
            accent: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xDA, 0x44, 0x53),
            text_primary: ColorRgba::rgb(0x31, 0x36, 0x3B),
            text_secondary: ColorRgba::rgb(0x6E, 0x76, 0x7E),
            text_tooltip: ColorRgba::rgb(0xEF, 0xF0, 0xF1),
            scrollbar_track: ColorRgba::rgb(0xE3, 0xE5, 0xE7),
            scrollbar_thumb: ColorRgba::rgb(0xA8, 0xB0, 0xB6),
            scrollbar_thumb_hover: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            border_radius: 4.0,
            panel_gradient: Some((
                ColorRgba::rgb(0xF5, 0xF6, 0xF7),
                ColorRgba::rgb(0xE6, 0xE8, 0xEA),
            )),
            widget_gradient: Some((
                ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                ColorRgba::rgb(0xF0, 0xF2, 0xF4),
            )),
            font_size: 14.0,
            line_height: 20.0,
            is_dark: false,
        }
    }

    /// KDE Breeze Dark theme.
    #[must_use]
    pub const fn lxqt_breeze_dark() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0x23, 0x26, 0x29),
            bg_panel: ColorRgba::rgb(0x1D, 0x20, 0x23),
            bg_widget: ColorRgba::rgb(0x31, 0x36, 0x3B),
            bg_hover: ColorRgba::rgb(0x29, 0x48, 0x5C),
            bg_active: ColorRgba::rgb(0x2D, 0x62, 0x82),
            bg_tooltip: ColorRgba::rgb(0x1B, 0x1E, 0x20),
            border: ColorRgba::rgb(0x4D, 0x54, 0x5B),
            border_focus: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            separator: ColorRgba::rgb(0x3D, 0x43, 0x49),
            accent: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xDA, 0x44, 0x53),
            text_primary: ColorRgba::rgb(0xEF, 0xF0, 0xF1),
            text_secondary: ColorRgba::rgb(0xBD, 0xC3, 0xC7),
            text_tooltip: ColorRgba::rgb(0xEF, 0xF0, 0xF1),
            scrollbar_track: ColorRgba::rgb(0x1B, 0x1E, 0x20),
            scrollbar_thumb: ColorRgba::rgb(0x52, 0x59, 0x60),
            scrollbar_thumb_hover: ColorRgba::rgb(0x3D, 0xAE, 0xE9),
            border_radius: 4.0,
            panel_gradient: Some((
                ColorRgba::rgb(0x23, 0x26, 0x29),
                ColorRgba::rgb(0x19, 0x1C, 0x1F),
            )),
            widget_gradient: Some((
                ColorRgba::rgb(0x36, 0x3B, 0x41),
                ColorRgba::rgb(0x2B, 0x30, 0x35),
            )),
            font_size: 14.0,
            line_height: 20.0,
            is_dark: true,
        }
    }

    /// LXQt Frost cool light theme (`/usr/share/lxqt/themes/frost`).
    #[must_use]
    pub const fn lxqt_frost() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0xF0, 0xF4, 0xF8),
            bg_panel: ColorRgba::rgb(0xE2, 0xE8, 0xF0),
            bg_widget: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            bg_hover: ColorRgba::rgb(0xDB, 0xEA, 0xFE),
            bg_active: ColorRgba::rgb(0xBF, 0xDB, 0xFE),
            bg_tooltip: ColorRgba::rgb(0x1E, 0x29, 0x3B),
            border: ColorRgba::rgb(0xCB, 0xD5, 0xE1),
            border_focus: ColorRgba::rgb(0x25, 0x63, 0xEB),
            separator: ColorRgba::rgb(0xCB, 0xD5, 0xE1),
            accent: ColorRgba::rgb(0x25, 0x63, 0xEB),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xDC, 0x26, 0x26),
            text_primary: ColorRgba::rgb(0x1E, 0x29, 0x3B),
            text_secondary: ColorRgba::rgb(0x47, 0x55, 0x69),
            text_tooltip: ColorRgba::rgb(0xF8, 0xFA, 0xFC),
            scrollbar_track: ColorRgba::rgb(0xE2, 0xE8, 0xF0),
            scrollbar_thumb: ColorRgba::rgb(0x94, 0xA3, 0xB8),
            scrollbar_thumb_hover: ColorRgba::rgb(0x64, 0x74, 0x8B),
            border_radius: 4.0,
            panel_gradient: Some((
                ColorRgba::rgb(0xEB, 0xF0, 0xF5),
                ColorRgba::rgb(0xD8, 0xE1, 0xEC),
            )),
            widget_gradient: Some((
                ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                ColorRgba::rgb(0xF1, 0xF5, 0xF9),
            )),
            font_size: 14.0,
            line_height: 20.0,
            is_dark: false,
        }
    }

    /// Resolves a theme from the user's GTK system configuration,
    /// falling back to [`Theme::lxqt_dark`] if no preference is found.
    #[must_use]
    pub fn lxqt_system() -> Self {
        if let Some(home) = std::env::var_os("HOME") {
            let home = std::path::PathBuf::from(home);
            if let Ok(gtk_ini) = crate::security::read_text(
                home.join(".config/gtk-3.0/settings.ini"),
                crate::security::THEME_LIMIT,
            ) {
                let mut prefer_dark = None;
                let mut theme_name = None;
                for line in gtk_ini.lines() {
                    let trimmed = line.trim();
                    if let Some(val) = trimmed.strip_prefix("gtk-application-prefer-dark-theme=") {
                        prefer_dark =
                            Some(val.trim() == "1" || val.trim().eq_ignore_ascii_case("true"));
                    } else if let Some(val) = trimmed.strip_prefix("gtk-theme-name=") {
                        theme_name = Some(val.trim().to_ascii_lowercase());
                    }
                }
                if prefer_dark == Some(false) {
                    return Self::lxqt_breeze();
                }
                if let Some(name) = theme_name {
                    if name.contains("light") && !name.contains("dark") {
                        return Self::lxqt_light();
                    }
                    if name.contains("breeze") && !name.contains("dark") {
                        return Self::lxqt_breeze();
                    }
                }
            }
        }
        Self::lxqt_dark()
    }

    /// Windows 11 Fluent 2 dark ArenaDE preset (`arena-dark`).
    #[must_use]
    pub const fn arena_dark() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0x20, 0x1E, 0x1F),
            bg_panel: ColorRgba::rgb(0x24, 0x22, 0x23),
            bg_widget: ColorRgba::rgb(0x29, 0x26, 0x27),
            bg_hover: ColorRgba::rgb(0x34, 0x30, 0x32),
            bg_active: ColorRgba::rgb(0x3A, 0x35, 0x37),
            bg_tooltip: ColorRgba::rgb(0x2C, 0x29, 0x2A),
            border: ColorRgba::rgb(0x3A, 0x36, 0x38),
            border_focus: ColorRgba::rgb(0xED, 0x91, 0xAA),
            separator: ColorRgba::rgb(0x33, 0x2F, 0x31),
            accent: ColorRgba::rgb(0xED, 0x91, 0xAA),
            text_on_accent: ColorRgba::rgb(0x1A, 0x12, 0x16),
            danger: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
            text_primary: ColorRgba::rgb(0xF5, 0xF2, 0xF3),
            text_secondary: ColorRgba::rgb(0xB5, 0xAE, 0xB1),
            text_tooltip: ColorRgba::rgb(0xF5, 0xF2, 0xF3),
            scrollbar_track: ColorRgba::rgb(0x20, 0x1E, 0x1F),
            scrollbar_thumb: ColorRgba::rgb(0x54, 0x4E, 0x51),
            scrollbar_thumb_hover: ColorRgba::rgb(0x7A, 0x72, 0x76),
            border_radius: 8.0,
            panel_gradient: None,
            widget_gradient: None,
            font_size: 13.5,
            line_height: 18.0,
            is_dark: true,
        }
    }

    /// Windows 11 Fluent 2 light ArenaDE preset (`arena-light`).
    #[must_use]
    pub const fn arena_light() -> Self {
        Self {
            bg_window: ColorRgba::rgb(0xF3, 0xF3, 0xF3),
            bg_panel: ColorRgba::rgb(0xF0, 0xF0, 0xF0),
            bg_widget: ColorRgba::rgb(0xFB, 0xFB, 0xFB),
            bg_hover: ColorRgba::rgb(0xE9, 0xE9, 0xE9),
            bg_active: ColorRgba::rgb(0xE0, 0xE0, 0xE0),
            bg_tooltip: ColorRgba::rgb(0xFC, 0xFC, 0xFC),
            border: ColorRgba::rgb(0xD4, 0xD4, 0xD4),
            border_focus: ColorRgba::rgb(0xB8, 0x32, 0x5A),
            separator: ColorRgba::rgb(0xE2, 0xE2, 0xE2),
            accent: ColorRgba::rgb(0xB8, 0x32, 0x5A),
            text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            danger: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
            text_primary: ColorRgba::rgb(0x1A, 0x1A, 0x1A),
            text_secondary: ColorRgba::rgb(0x5D, 0x5D, 0x5D),
            text_tooltip: ColorRgba::rgb(0x1A, 0x1A, 0x1A),
            scrollbar_track: ColorRgba::rgb(0xF3, 0xF3, 0xF3),
            scrollbar_thumb: ColorRgba::rgb(0xB8, 0xB8, 0xB8),
            scrollbar_thumb_hover: ColorRgba::rgb(0x8C, 0x8C, 0x8C),
            border_radius: 8.0,
            panel_gradient: None,
            widget_gradient: None,
            font_size: 13.5,
            line_height: 18.0,
            is_dark: false,
        }
    }

    /// Resolves a named LXQt or ArenaDE preset (`arena-dark`, `arena-light`, `dark`, `light`, `breeze`, `breeze-dark`, `frost`, `system`).
    #[must_use]
    pub fn from_preset_name(name: &str) -> Option<Self> {
        let lower = name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "arena" | "arena-dark" | "arena_dark" => Some(Self::arena_dark()),
            "arena-light" | "arena_light" => Some(Self::arena_light()),
            "dark" | "lxqt-dark" | "ambiance" | "graphite" => Some(Self::lxqt_dark()),
            "light" | "lxqt-light" | "clearlooks" | "silver" => Some(Self::lxqt_light()),
            "breeze" | "breeze-light" | "kde-plasma" => Some(Self::lxqt_breeze()),
            "breeze-dark" => Some(Self::lxqt_breeze_dark()),
            "frost" => Some(Self::lxqt_frost()),
            "system" => Some(Self::lxqt_system()),
            _ => None,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::lxqt_dark()
    }
}

/// Axis-aligned rectangle in logical surface pixels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    /// Creates a new rectangle with clamped non-negative dimensions.
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w: if w < 0.0 { 0.0 } else { w },
            h: if h < 0.0 { 0.0 } else { h },
        }
    }

    /// Returns the right edge coordinate (`x + w`).
    #[must_use]
    pub const fn right(self) -> f32 {
        self.x + self.w
    }

    /// Returns the bottom edge coordinate (`y + h`).
    #[must_use]
    pub const fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// Returns `true` when `(px, py)` lies within the rectangle bounds.
    #[must_use]
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    /// Returns a rectangle inset uniformly on all four sides by `pad`.
    #[must_use]
    pub fn inset(self, pad: f32) -> Self {
        Self::new(
            self.x + pad,
            self.y + pad,
            (self.w - pad * 2.0).max(0.0),
            (self.h - pad * 2.0).max(0.0),
        )
    }

    /// Splits a band of height `h` off the top, returning `(top, remainder)`.
    #[must_use]
    pub fn split_top(self, h: f32) -> (Self, Self) {
        let top_h = h.clamp(0.0, self.h);
        (
            Self::new(self.x, self.y, self.w, top_h),
            Self::new(self.x, self.y + top_h, self.w, self.h - top_h),
        )
    }

    /// Splits a column of width `w` off the left, returning `(left, remainder)`.
    #[must_use]
    pub fn split_left(self, w: f32) -> (Self, Self) {
        let left_w = w.clamp(0.0, self.w);
        (
            Self::new(self.x, self.y, left_w, self.h),
            Self::new(self.x + left_w, self.y, self.w - left_w, self.h),
        )
    }
}
