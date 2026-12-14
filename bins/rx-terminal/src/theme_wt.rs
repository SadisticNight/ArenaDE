#![forbid(unsafe_code)]

//! Windows 11 Fluent Design System palette, crisp vector icons, and tab color swatches
//! matching Microsoft Windows Terminal (`App.xaml`, `MainPage.xaml`, `ColorPickupFlyout.xaml`).

use core_ui::{ColorRgba, CursorIcon, ResizeEdge, SurfaceCanvas, UiRect};

use super::settings::ProfileIcon;

#[derive(Copy, Clone, Debug)]
pub(crate) struct WtPalette {
    pub titlebar_bg: ColorRgba,
    pub inactive_tab_hover: ColorRgba,
    pub tab_border: ColorRgba,
    pub tab_separator: ColorRgba,
    pub flyout_bg: ColorRgba,
    pub flyout_border: ColorRgba,
    pub settings_bg: ColorRgba,
    pub settings_nav_bg: ColorRgba,
    pub card_bg: ColorRgba,
    pub card_border: ColorRgba,
    pub control_bg: ColorRgba,
    pub control_hover: ColorRgba,
    pub control_border: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub text_muted: ColorRgba,
    pub accent: ColorRgba,
    pub text_on_accent: ColorRgba,
    pub close_hover_bg: ColorRgba,
    pub row_hover_bg: ColorRgba,
    pub row_selected_bg: ColorRgba,
    pub key_badge_bg: ColorRgba,
    pub key_badge_border: ColorRgba,
    pub scrollbar_track: ColorRgba,
    pub scrollbar_thumb: ColorRgba,
    pub danger: ColorRgba,
    pub success: ColorRgba,
    pub warning: ColorRgba,
}

impl WtPalette {
    pub fn new(is_dark: bool) -> Self {
        if is_dark {
            Self {
                titlebar_bg: ColorRgba::rgb(0x20, 0x20, 0x20),
                inactive_tab_hover: ColorRgba::rgb(0x2D, 0x2D, 0x2D),
                tab_border: ColorRgba::rgb(0x3D, 0x3D, 0x3D),
                tab_separator: ColorRgba::rgb(0x38, 0x38, 0x38),
                flyout_bg: ColorRgba::rgb(0x2C, 0x2C, 0x2C),
                flyout_border: ColorRgba::rgb(0x3E, 0x3E, 0x3E),
                settings_bg: ColorRgba::rgb(0x28, 0x28, 0x28),
                settings_nav_bg: ColorRgba::rgb(0x20, 0x20, 0x20),
                card_bg: ColorRgba::rgb(0x32, 0x32, 0x32),
                card_border: ColorRgba::rgb(0x3E, 0x3E, 0x3E),
                control_bg: ColorRgba::rgb(0x3A, 0x3A, 0x3A),
                control_hover: ColorRgba::rgb(0x45, 0x45, 0x45),
                control_border: ColorRgba::rgb(0x4F, 0x4F, 0x4F),
                text_primary: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                text_secondary: ColorRgba::rgb(0xC5, 0xC5, 0xC5),
                text_muted: ColorRgba::rgb(0x8D, 0x8D, 0x8D),
                accent: ColorRgba::rgb(0x60, 0xCD, 0xFF),
                text_on_accent: ColorRgba::rgb(0x00, 0x00, 0x00),
                close_hover_bg: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
                row_hover_bg: ColorRgba::rgba(255, 255, 255, 16),
                row_selected_bg: ColorRgba::rgba(255, 255, 255, 24),
                key_badge_bg: ColorRgba::rgb(0x23, 0x23, 0x23),
                key_badge_border: ColorRgba::rgb(0x46, 0x46, 0x46),
                scrollbar_track: ColorRgba::rgba(255, 255, 255, 10),
                scrollbar_thumb: ColorRgba::rgba(255, 255, 255, 110),
                danger: ColorRgba::rgb(0xFF, 0x6B, 0x6B),
                success: ColorRgba::rgb(0x6C, 0xCB, 0x5F),
                warning: ColorRgba::rgb(0xFC, 0xE1, 0x00),
            }
        } else {
            Self {
                titlebar_bg: ColorRgba::rgb(0xE8, 0xE8, 0xE8),
                inactive_tab_hover: ColorRgba::rgb(0xEF, 0xEF, 0xEF),
                tab_border: ColorRgba::rgb(0xD5, 0xD5, 0xD5),
                tab_separator: ColorRgba::rgb(0xCF, 0xCF, 0xCF),
                flyout_bg: ColorRgba::rgb(0xFC, 0xFC, 0xFC),
                flyout_border: ColorRgba::rgb(0xD8, 0xD8, 0xD8),
                settings_bg: ColorRgba::rgb(0xF9, 0xF9, 0xF9),
                settings_nav_bg: ColorRgba::rgb(0xF2, 0xF2, 0xF2),
                card_bg: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                card_border: ColorRgba::rgb(0xE5, 0xE5, 0xE5),
                control_bg: ColorRgba::rgb(0xFB, 0xFB, 0xFB),
                control_hover: ColorRgba::rgb(0xF0, 0xF0, 0xF0),
                control_border: ColorRgba::rgb(0xD1, 0xD1, 0xD1),
                text_primary: ColorRgba::rgb(0x1A, 0x1A, 0x1A),
                text_secondary: ColorRgba::rgb(0x5D, 0x5D, 0x5D),
                text_muted: ColorRgba::rgb(0x88, 0x88, 0x88),
                accent: ColorRgba::rgb(0x00, 0x5F, 0xB8),
                text_on_accent: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                close_hover_bg: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
                row_hover_bg: ColorRgba::rgba(0, 0, 0, 12),
                row_selected_bg: ColorRgba::rgba(0, 0, 0, 20),
                key_badge_bg: ColorRgba::rgb(0xF3, 0xF3, 0xF3),
                key_badge_border: ColorRgba::rgb(0xD5, 0xD5, 0xD5),
                scrollbar_track: ColorRgba::rgba(0, 0, 0, 10),
                scrollbar_thumb: ColorRgba::rgba(0, 0, 0, 100),
                danger: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
                success: ColorRgba::rgb(0x0F, 0x7B, 0x0F),
                warning: ColorRgba::rgb(0x9D, 0x5D, 0x00),
            }
        }
    }
}

/// Exact 16 preset colors from `ColorPickupFlyout.xaml` in Microsoft Windows Terminal.
pub(crate) const WT_TAB_COLORS: [(&str, ColorRgba); 16] = [
    ("Crimson", ColorRgba::rgb(0xDC, 0x14, 0x3C)),
    ("SteelBlue", ColorRgba::rgb(0x46, 0x82, 0xB4)),
    ("MediumSeaGreen", ColorRgba::rgb(0x3C, 0xB3, 0x71)),
    ("DarkOrange", ColorRgba::rgb(0xFF, 0x8C, 0x00)),
    ("MediumVioletRed", ColorRgba::rgb(0xC7, 0x15, 0x85)),
    ("DodgerBlue", ColorRgba::rgb(0x1E, 0x90, 0xFF)),
    ("LimeGreen", ColorRgba::rgb(0x32, 0xCD, 0x32)),
    ("Yellow", ColorRgba::rgb(0xFF, 0xFF, 0x00)),
    ("BlueViolet", ColorRgba::rgb(0x8A, 0x2B, 0xE2)),
    ("SlateBlue", ColorRgba::rgb(0x6A, 0x5A, 0xCD)),
    ("Lime", ColorRgba::rgb(0x00, 0xFF, 0x00)),
    ("Tan", ColorRgba::rgb(0xD2, 0xB4, 0x8C)),
    ("Magenta", ColorRgba::rgb(0xFF, 0x00, 0xFF)),
    ("Cyan", ColorRgba::rgb(0x00, 0xFF, 0xFF)),
    ("SkyBlue", ColorRgba::rgb(0x87, 0xCE, 0xEB)),
    ("DarkGray", ColorRgba::rgb(0xA9, 0xA9, 0xA9)),
];

pub(crate) fn contrasting_text(bg: ColorRgba) -> ColorRgba {
    let lum = 0.299 * f32::from(bg.r) + 0.587 * f32::from(bg.g) + 0.114 * f32::from(bg.b);
    if lum > 150.0 {
        ColorRgba::rgb(0x14, 0x14, 0x14)
    } else {
        ColorRgba::rgb(0xFF, 0xFF, 0xFF)
    }
}

pub(crate) fn hit_test_resize_edge(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    maximized: bool,
    csd: bool,
) -> Option<(ResizeEdge, CursorIcon)> {
    if maximized || !csd || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let m = 6.0;
    let left = x < m;
    let right = x >= w - m;
    let top = y < m;
    let bottom = y >= h - m;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some((ResizeEdge::TopLeft, CursorIcon::NwResize)),
        (_, true, true, _) => Some((ResizeEdge::TopRight, CursorIcon::NeResize)),
        (true, _, _, true) => Some((ResizeEdge::BottomLeft, CursorIcon::SwResize)),
        (_, true, _, true) => Some((ResizeEdge::BottomRight, CursorIcon::SeResize)),
        (true, _, _, _) => Some((ResizeEdge::Left, CursorIcon::WResize)),
        (_, true, _, _) => Some((ResizeEdge::Right, CursorIcon::EResize)),
        (_, _, true, _) => Some((ResizeEdge::Top, CursorIcon::NResize)),
        (_, _, _, true) => Some((ResizeEdge::Bottom, CursorIcon::SResize)),
        _ => None,
    }
}

/// Draws a Windows 11 top tab with rounded top corners and a flat bottom merging into the content.
pub(crate) fn draw_top_rounded_tab(
    canvas: &mut SurfaceCanvas,
    rect: UiRect,
    radius: f32,
    fill: ColorRgba,
    border: Option<ColorRgba>,
) {
    if rect.w <= 2.0 || rect.h <= 2.0 {
        return;
    }
    let r = radius.min(rect.h * 0.5).min(rect.w * 0.4);
    if let Some(brd) = border {
        // Everything stays inside `rect`: no color bleeding into the terminal area.
        canvas.fill_rounded_rect(rect, r, brd);
        canvas.fill_rect(UiRect::new(rect.x, rect.y + rect.h - r, rect.w, r), brd);
        let inner = UiRect::new(
            rect.x + 1.0,
            rect.y + 1.0,
            (rect.w - 2.0).max(0.0),
            (rect.h - 1.0).max(0.0),
        );
        canvas.fill_rounded_rect(inner, (r - 1.0).max(0.0), fill);
        canvas.fill_rect(
            UiRect::new(inner.x, inner.y + inner.h - r, inner.w, r),
            fill,
        );
    } else {
        canvas.fill_rounded_rect(rect, r, fill);
        canvas.fill_rect(UiRect::new(rect.x, rect.y + rect.h - r, rect.w, r), fill);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum WtIcon {
    Plus,
    ChevronDown,
    ChevronUp,
    Close,
    Minimize,
    Maximize,
    Restore,
    Search,
    SettingsGear,
    CommandPalette,
    SplitRight,
    SplitDown,
    Info,
}

pub(crate) fn draw_wt_icon(canvas: &mut SurfaceCanvas, icon: WtIcon, rect: UiRect, fg: ColorRgba) {
    let cx = (rect.x + rect.w * 0.5).round();
    let cy = (rect.y + rect.h * 0.5).round();
    match icon {
        WtIcon::Plus => {
            canvas.draw_line(cx - 4.5, cy, cx + 4.5, cy, 1.3, fg);
            canvas.draw_line(cx, cy - 4.5, cx, cy + 4.5, 1.3, fg);
        }
        WtIcon::ChevronDown => {
            canvas.draw_line(cx - 4.0, cy - 2.0, cx, cy + 2.0, 1.3, fg);
            canvas.draw_line(cx, cy + 2.0, cx + 4.0, cy - 2.0, 1.3, fg);
        }
        WtIcon::ChevronUp => {
            canvas.draw_line(cx - 4.0, cy + 2.0, cx, cy - 2.0, 1.3, fg);
            canvas.draw_line(cx, cy - 2.0, cx + 4.0, cy + 2.0, 1.3, fg);
        }
        WtIcon::Close => {
            canvas.draw_line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 1.3, fg);
            canvas.draw_line(cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, 1.3, fg);
        }
        WtIcon::Minimize => {
            canvas.draw_line(cx - 5.0, cy, cx + 5.0, cy, 1.2, fg);
        }
        WtIcon::Maximize => {
            canvas.stroke_rect(UiRect::new(cx - 4.5, cy - 4.5, 9.0, 9.0), 1.2, fg);
        }
        WtIcon::Restore => {
            canvas.stroke_rect(UiRect::new(cx - 4.5, cy - 2.5, 7.0, 7.0), 1.1, fg);
            canvas.draw_line(cx - 2.5, cy - 4.5, cx + 4.5, cy - 4.5, 1.1, fg);
            canvas.draw_line(cx + 4.5, cy - 4.5, cx + 4.5, cy + 2.5, 1.1, fg);
        }
        WtIcon::Search => {
            canvas.stroke_circle(cx - 1.5, cy - 1.5, 4.0, 1.3, fg);
            canvas.draw_line(cx + 1.5, cy + 1.5, cx + 5.0, cy + 5.0, 1.4, fg);
        }
        WtIcon::SettingsGear => {
            canvas.stroke_circle(cx, cy, 3.6, 1.3, fg);
            for (dx, dy) in [
                (0.0, -5.5),
                (0.0, 5.5),
                (-5.5, 0.0),
                (5.5, 0.0),
                (-4.0, -4.0),
                (4.0, 4.0),
                (-4.0, 4.0),
                (4.0, -4.0),
            ] {
                canvas.fill_circle(cx + dx, cy + dy, 1.1, fg);
            }
        }
        WtIcon::CommandPalette => {
            canvas.stroke_rect(UiRect::new(cx - 5.5, cy - 4.5, 11.0, 9.0), 1.2, fg);
            canvas.draw_line(cx - 3.5, cy - 1.5, cx - 1.0, cy + 0.5, 1.2, fg);
            canvas.draw_line(cx - 1.0, cy + 0.5, cx - 3.5, cy + 2.5, 1.2, fg);
            canvas.draw_line(cx + 0.5, cy + 2.5, cx + 3.5, cy + 2.5, 1.2, fg);
        }
        WtIcon::SplitRight => {
            canvas.stroke_rect(UiRect::new(cx - 5.5, cy - 4.5, 11.0, 9.0), 1.2, fg);
            canvas.draw_line(cx, cy - 4.5, cx, cy + 4.5, 1.2, fg);
        }
        WtIcon::SplitDown => {
            canvas.stroke_rect(UiRect::new(cx - 5.5, cy - 4.5, 11.0, 9.0), 1.2, fg);
            canvas.draw_line(cx - 5.5, cy, cx + 5.5, cy, 1.2, fg);
        }
        WtIcon::Info => {
            canvas.stroke_circle(cx, cy, 5.5, 1.2, fg);
            canvas.fill_circle(cx, cy - 2.6, 0.9, fg);
            canvas.draw_line(cx, cy - 0.5, cx, cy + 3.2, 1.3, fg);
        }
    }
}

/// Draws a crisp 16x16 Fluent-style profile badge icon.
pub(crate) fn draw_profile_icon(
    canvas: &mut SurfaceCanvas,
    icon: ProfileIcon,
    rect: UiRect,
    fg: ColorRgba,
) {
    let box_r = UiRect::new(rect.x + 1.0, rect.y + 2.0, rect.w - 2.0, rect.h - 4.0);
    let badge_bg = match icon {
        ProfileIcon::Zsh => ColorRgba::rgb(0x1E, 0x3A, 0x5F),
        ProfileIcon::Bash => ColorRgba::rgb(0x1E, 0x46, 0x2A),
        ProfileIcon::PowerShell => ColorRgba::rgb(0x01, 0x43, 0x8A),
        ProfileIcon::Fish => ColorRgba::rgb(0x4E, 0x34, 0x1A),
        ProfileIcon::Linux => ColorRgba::rgb(0x36, 0x36, 0x36),
        ProfileIcon::Root => ColorRgba::rgb(0x6E, 0x1D, 0x1D),
    };
    let accent = match icon {
        ProfileIcon::Zsh => ColorRgba::rgb(0x60, 0xCD, 0xFF),
        ProfileIcon::Bash => ColorRgba::rgb(0x6C, 0xCB, 0x5F),
        ProfileIcon::PowerShell => ColorRgba::rgb(0xFF, 0xFF, 0xFF),
        ProfileIcon::Fish => ColorRgba::rgb(0xFF, 0xB9, 0x00),
        ProfileIcon::Linux => fg,
        ProfileIcon::Root => ColorRgba::rgb(0xFF, 0x8A, 0x8A),
    };
    canvas.fill_rounded_rect(box_r, 3.0, badge_bg);
    canvas.stroke_rounded_rect(box_r, 3.0, 1.0, accent);

    let cx = box_r.x + box_r.w * 0.5;
    let cy = box_r.y + box_r.h * 0.5;
    match icon {
        ProfileIcon::Zsh | ProfileIcon::PowerShell => {
            // ">_" glyph
            canvas.draw_line(cx - 4.0, cy - 2.5, cx - 1.0, cy, 1.3, accent);
            canvas.draw_line(cx - 1.0, cy, cx - 4.0, cy + 2.5, 1.3, accent);
            canvas.draw_line(cx + 0.5, cy + 2.5, cx + 4.0, cy + 2.5, 1.3, accent);
        }
        ProfileIcon::Bash => {
            // "$_"-inspired prompt glyph
            canvas.draw_line(cx - 3.5, cy - 2.5, cx - 1.5, cy, 1.3, accent);
            canvas.draw_line(cx - 1.5, cy, cx - 3.5, cy + 2.5, 1.3, accent);
            canvas.draw_line(cx, cy - 2.0, cx + 3.5, cy - 2.0, 1.2, accent);
            canvas.draw_line(cx, cy + 2.0, cx + 3.5, cy + 2.0, 1.2, accent);
        }
        ProfileIcon::Fish | ProfileIcon::Linux => {
            canvas.draw_line(cx - 3.5, cy - 1.5, cx + 3.5, cy - 1.5, 1.2, accent);
            canvas.draw_line(cx - 3.5, cy + 1.5, cx + 3.5, cy + 1.5, 1.2, accent);
            canvas.draw_line(cx - 1.5, cy - 3.2, cx - 1.5, cy + 3.2, 1.2, accent);
            canvas.draw_line(cx + 1.5, cy - 3.2, cx + 1.5, cy + 3.2, 1.2, accent);
        }
        ProfileIcon::Root => {
            canvas.draw_line(cx - 2.5, cy - 2.5, cx + 2.5, cy + 2.5, 1.4, accent);
            canvas.draw_line(cx + 2.5, cy - 2.5, cx - 2.5, cy + 2.5, 1.4, accent);
        }
    }
}

/// Renders Powerline separator glyphs (`U+E0B0..=U+E0B7`) as pixel-perfect vectors
/// filling the exact `cell_w × cell_h` bounds with zero seams or clipping.
pub(crate) fn draw_powerline_glyph(
    canvas: &mut SurfaceCanvas,
    text: &str,
    rect: UiRect,
    fg: ColorRgba,
) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    let cp = u32::from(ch);
    let x0 = rect.x.round();
    let y0 = rect.y.round();
    let w = rect.w.round().max(1.0);
    let h = rect.h.round().max(2.0);
    let mid_y = y0 + h * 0.5;
    let half_h = (h * 0.5).max(1.0);

    match cp {
        // U+E0B0: Rightward solid triangle 
        0xE0B0 => {
            let rows = h as i32;
            for dy in 0..rows {
                let py = y0 + dy as f32 + 0.5;
                let dist = (py - mid_y).abs() / half_h;
                let span_w = (w * (1.0 - dist)).clamp(0.0, w);
                if span_w > 0.0 {
                    canvas.fill_rect(UiRect::new(x0, y0 + dy as f32, span_w, 1.0), fg);
                }
            }
            true
        }
        // U+E0B2: Leftward solid triangle 
        0xE0B2 => {
            let rows = h as i32;
            for dy in 0..rows {
                let py = y0 + dy as f32 + 0.5;
                let dist = (py - mid_y).abs() / half_h;
                let span_w = (w * (1.0 - dist)).clamp(0.0, w);
                if span_w > 0.0 {
                    canvas.fill_rect(
                        UiRect::new(x0 + w - span_w, y0 + dy as f32, span_w, 1.0),
                        fg,
                    );
                }
            }
            true
        }
        // U+E0B1: Rightward thin chevron 
        0xE0B1 => {
            canvas.draw_line(x0, y0, x0 + w, mid_y, 1.2, fg);
            canvas.draw_line(x0 + w, mid_y, x0, y0 + h, 1.2, fg);
            true
        }
        // U+E0B3: Leftward thin chevron 
        0xE0B3 => {
            canvas.draw_line(x0 + w, y0, x0, mid_y, 1.2, fg);
            canvas.draw_line(x0, mid_y, x0 + w, y0 + h, 1.2, fg);
            true
        }
        // U+E0B4: Rightward solid semicircle 
        0xE0B4 => {
            let rows = h as i32;
            for dy in 0..rows {
                let norm_y = ((dy as f32 + 0.5) - half_h) / half_h;
                let span_w = (w * (1.0 - norm_y * norm_y).max(0.0).sqrt()).clamp(0.0, w);
                if span_w > 0.0 {
                    canvas.fill_rect(UiRect::new(x0, y0 + dy as f32, span_w, 1.0), fg);
                }
            }
            true
        }
        // U+E0B6: Leftward solid semicircle 
        0xE0B6 => {
            let rows = h as i32;
            for dy in 0..rows {
                let norm_y = ((dy as f32 + 0.5) - half_h) / half_h;
                let span_w = (w * (1.0 - norm_y * norm_y).max(0.0).sqrt()).clamp(0.0, w);
                if span_w > 0.0 {
                    canvas.fill_rect(
                        UiRect::new(x0 + w - span_w, y0 + dy as f32, span_w, 1.0),
                        fg,
                    );
                }
            }
            true
        }
        _ => false,
    }
}

/// Applies crisp anti-aliased Windows 11 rounded outer window corners and a 1px border.
pub(crate) fn apply_rounded_window_corners(
    canvas: &mut SurfaceCanvas,
    radius: f32,
    border_color: ColorRgba,
) {
    core_ui::fluent_theme::apply_rounded_window_corners(canvas, radius, border_color);
}
