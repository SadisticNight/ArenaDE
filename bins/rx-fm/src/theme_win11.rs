#![forbid(unsafe_code)]

//! Windows 11 Fluent palette derivation and crisp vector chrome icons for `rx-fm`.

pub use core_ui::{draw_fluent_icon, load_fluent_icons, FluentIcon};
use core_ui::{ColorRgba, SurfaceCanvas, Theme, UiRect};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

#[derive(Copy, Clone, Debug)]
pub struct FmPalette {
    pub is_dark: bool,
    pub tab_strip_bg: ColorRgba,
    pub active_tab_bg: ColorRgba,
    pub inactive_tab_hover: ColorRgba,
    pub toolbar_bg: ColorRgba,
    pub command_bar_bg: ColorRgba,
    pub sidebar_bg: ColorRgba,
    pub content_bg: ColorRgba,
    pub details_bg: ColorRgba,
    pub status_bg: ColorRgba,
    pub input_bg: ColorRgba,
    pub input_bg_focused: ColorRgba,
    pub flyout_bg: ColorRgba,
    pub flyout_border: ColorRgba,
    pub card_bg: ColorRgba,
    pub card_border: ColorRgba,
    pub border_subtle: ColorRgba,
    pub divider: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub text_disabled: ColorRgba,
    pub accent: ColorRgba,
    pub text_on_accent: ColorRgba,
    pub danger: ColorRgba,
    pub row_hover_bg: ColorRgba,
    pub row_selected_bg: ColorRgba,
    pub row_selected_border: ColorRgba,
    pub sidebar_selected_bg: ColorRgba,
    pub group_header_fg: ColorRgba,
    pub close_hover_bg: ColorRgba,
    pub bar_track: ColorRgba,
    pub bar_fill: ColorRgba,
    pub bar_fill_full: ColorRgba,
    pub rename_bg: ColorRgba,
    pub rename_sel_bg: ColorRgba,
}

fn shift(c: ColorRgba, delta: i16) -> ColorRgba {
    let clamp = |v: u8| -> u8 { (i16::from(v) + delta).clamp(0, 255) as u8 };
    ColorRgba::rgba(clamp(c.r), clamp(c.g), clamp(c.b), c.a)
}

fn lerp(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        ((x as f32) + ((y as f32) - (x as f32)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a))
}

fn with_alpha(c: ColorRgba, a: u8) -> ColorRgba {
    ColorRgba::rgba(c.r, c.g, c.b, a)
}

impl FmPalette {
    pub fn from_theme(theme: &Theme) -> Self {
        let accent = theme.accent;
        if theme.is_dark {
            let tab_strip_bg = shift(theme.bg_panel, -5);
            let toolbar_bg = shift(theme.bg_window, 8);
            let content_bg = theme.bg_window;
            let sidebar_bg = theme.bg_panel;
            let flyout_bg = shift(theme.bg_widget, 4);
            Self {
                is_dark: true,
                tab_strip_bg,
                active_tab_bg: toolbar_bg,
                inactive_tab_hover: shift(tab_strip_bg, 14),
                toolbar_bg,
                command_bar_bg: shift(theme.bg_window, 4),
                sidebar_bg,
                content_bg,
                details_bg: sidebar_bg,
                status_bg: shift(theme.bg_panel, 2),
                input_bg: shift(theme.bg_window, -2),
                input_bg_focused: shift(theme.bg_window, -5),
                flyout_bg,
                flyout_border: shift(theme.border, 8),
                card_bg: shift(theme.bg_window, 6),
                card_border: theme.border,
                border_subtle: shift(theme.separator, 2),
                divider: theme.separator,
                text_primary: theme.text_primary,
                text_secondary: theme.text_secondary,
                text_disabled: lerp(theme.text_secondary, content_bg, 0.55),
                accent,
                text_on_accent: theme.text_on_accent,
                danger: theme.danger,
                row_hover_bg: ColorRgba::rgba(255, 255, 255, 16),
                row_selected_bg: with_alpha(accent, 48),
                row_selected_border: with_alpha(accent, 185),
                sidebar_selected_bg: ColorRgba::rgba(255, 255, 255, 22),
                group_header_fg: lerp(accent, ColorRgba::rgb(255, 255, 255), 0.25),
                close_hover_bg: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
                bar_track: shift(theme.bg_widget, 8),
                bar_fill: accent,
                bar_fill_full: ColorRgba::rgb(0xDA, 0x3B, 0x01),
                rename_bg: shift(theme.bg_panel, -4),
                rename_sel_bg: accent,
            }
        } else {
            let tab_strip_bg = lerp(theme.bg_panel, ColorRgba::rgb(0xE8, 0xEC, 0xF2), 0.65);
            let toolbar_bg = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let content_bg = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let sidebar_bg = lerp(theme.bg_panel, ColorRgba::rgb(0xF6, 0xF7, 0xF9), 0.70);
            let command_bar_bg = ColorRgba::rgb(0xF8, 0xF9, 0xFB);
            Self {
                is_dark: false,
                tab_strip_bg,
                active_tab_bg: toolbar_bg,
                inactive_tab_hover: lerp(tab_strip_bg, toolbar_bg, 0.55),
                toolbar_bg,
                command_bar_bg,
                sidebar_bg,
                content_bg,
                details_bg: sidebar_bg,
                status_bg: command_bar_bg,
                input_bg: ColorRgba::rgb(0xF2, 0xF4, 0xF7),
                input_bg_focused: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                flyout_bg: ColorRgba::rgb(0xFC, 0xFC, 0xFD),
                flyout_border: ColorRgba::rgb(0xD8, 0xDD, 0xE3),
                card_bg: ColorRgba::rgb(0xF9, 0xFA, 0xFB),
                card_border: ColorRgba::rgb(0xDD, 0xE2, 0xE8),
                border_subtle: ColorRgba::rgb(0xE5, 0xE8, 0xEC),
                divider: ColorRgba::rgb(0xE3, 0xE6, 0xEA),
                text_primary: theme.text_primary,
                text_secondary: theme.text_secondary,
                text_disabled: ColorRgba::rgb(0xA6, 0xAA, 0xB0),
                accent,
                text_on_accent: theme.text_on_accent,
                danger: theme.danger,
                row_hover_bg: ColorRgba::rgba(0, 0, 0, 12),
                row_selected_bg: with_alpha(accent, 34),
                row_selected_border: with_alpha(accent, 175),
                sidebar_selected_bg: ColorRgba::rgba(0, 0, 0, 16),
                group_header_fg: lerp(accent, ColorRgba::rgb(0x0B, 0x2F, 0x5E), 0.48),
                close_hover_bg: ColorRgba::rgb(0xC4, 0x2B, 0x1C),
                bar_track: ColorRgba::rgb(0xE6, 0xE6, 0xE6),
                bar_fill: accent,
                bar_fill_full: ColorRgba::rgb(0xDA, 0x3B, 0x01),
                rename_bg: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                rename_sel_bg: accent,
            }
        }
    }
}

/// Draws a Windows 11 top tab with rounded top corners and a flat bottom merging into the toolbar.
pub fn draw_top_rounded_tab(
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
        canvas.fill_rounded_rect(UiRect::new(rect.x, rect.y, rect.w, rect.h + r), r, brd);
        let inner = UiRect::new(
            rect.x + 1.0,
            rect.y + 1.0,
            (rect.w - 2.0).max(0.0),
            rect.h + r,
        );
        canvas.fill_rounded_rect(inner, (r - 1.0).max(0.0), fill);
        // Flatten the rounded bottom extension by re-clipping to exact tab height.
        canvas.fill_rect(UiRect::new(rect.x, rect.y + rect.h, rect.w, r + 2.0), fill);
    } else {
        canvas.fill_rounded_rect(rect, r, fill);
        canvas.fill_rect(UiRect::new(rect.x, rect.y + rect.h - r, rect.w, r), fill);
    }
}

/// Draws a Windows 11 Fluent input field with subtle border and optional 2px bottom accent line.
pub fn draw_input_box_fluent(
    canvas: &mut SurfaceCanvas,
    rect: UiRect,
    radius: f32,
    fill: ColorRgba,
    border: ColorRgba,
    focused: bool,
    accent: ColorRgba,
) {
    canvas.draw_rounded_box_sdf(rect, radius, Some((fill, fill)), 1.0, Some(border));
    if focused {
        let pad = (radius * 0.6).max(3.0);
        let w = (rect.w - pad * 2.0).max(4.0);
        canvas.fill_rect(
            UiRect::new(rect.x + pad, rect.y + rect.h - 2.0, w, 2.0),
            accent,
        );
    }
}

/// Blits `pixmap` centered & aspect-fitted inside `dst`, clipped cleanly to `clip`.
pub fn draw_pixmap_clipped(canvas: &mut SurfaceCanvas, pixmap: &Pixmap, dst: UiRect, clip: UiRect) {
    let pw = pixmap.width().max(1) as f32;
    let ph = pixmap.height().max(1) as f32;
    let scale = (dst.w / pw).min(dst.h / ph);
    if scale <= 0.0 || dst.w <= 1.0 || dst.h <= 1.0 {
        return;
    }
    let dw = pw * scale;
    let dh = ph * scale;
    let dx = dst.x + (dst.w - dw) * 0.5;
    let dy = dst.y + (dst.h - dh) * 0.5;

    let inside_clip =
        dx >= clip.x && dy >= clip.y && dx + dw <= clip.x + clip.w && dy + dh <= clip.y + clip.h;
    if inside_clip {
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        let ts = Transform::from_scale(scale, scale).post_translate(dx, dy);
        canvas
            .pixmap_mut()
            .draw_pixmap(0, 0, pixmap.as_ref(), &paint, ts, None);
        return;
    }

    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let x0 = (dx.max(clip.x).floor() as i32).clamp(0, cw);
    let y0 = (dy.max(clip.y).floor() as i32).clamp(0, ch);
    let x1 = ((dx + dw).min(clip.x + clip.w).ceil() as i32).clamp(0, cw);
    let y1 = ((dy + dh).min(clip.y + clip.h).ceil() as i32).clamp(0, ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let src_w = pixmap.width() as i32;
    let src_h = pixmap.height() as i32;
    let src_px = pixmap.data();
    let dst_px = canvas.pixmap_mut().data_mut();
    let dst_stride = cw as usize;
    let inv_scale = 1.0 / scale;

    for py in y0..y1 {
        let sy = (((py as f32 + 0.5) - dy) * inv_scale).floor() as i32;
        if sy < 0 || sy >= src_h {
            continue;
        }
        let srow = sy as usize * src_w as usize;
        let drow = py as usize * dst_stride;
        for px in x0..x1 {
            let sx = (((px as f32 + 0.5) - dx) * inv_scale).floor() as i32;
            if sx < 0 || sx >= src_w {
                continue;
            }
            let soff = (srow + sx as usize) * 4;
            let sa = src_px[soff + 3];
            if sa == 0 {
                continue;
            }
            let doff = (drow + px as usize) * 4;
            if sa == 255 {
                dst_px[doff..doff + 4].copy_from_slice(&src_px[soff..soff + 4]);
            } else {
                let inv = 255 - sa as u32;
                dst_px[doff] =
                    (src_px[soff] as u32 + (dst_px[doff] as u32 * inv + 127) / 255).min(255) as u8;
                dst_px[doff + 1] = (src_px[soff + 1] as u32
                    + (dst_px[doff + 1] as u32 * inv + 127) / 255)
                    .min(255) as u8;
                dst_px[doff + 2] = (src_px[soff + 2] as u32
                    + (dst_px[doff + 2] as u32 * inv + 127) / 255)
                    .min(255) as u8;
                dst_px[doff + 3] =
                    (sa as u32 + (dst_px[doff + 3] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// Draws a Windows 11 disk space bar inside `rect` with `ratio` in `0.0..=1.0`.
pub fn draw_usage_bar_win11(
    canvas: &mut SurfaceCanvas,
    rect: UiRect,
    ratio: f32,
    palette: &FmPalette,
) {
    let clamped = ratio.clamp(0.0, 1.0);
    canvas.draw_rounded_box_sdf(
        rect,
        2.5,
        Some((palette.bar_track, palette.bar_track)),
        1.0,
        Some(palette.border_subtle),
    );
    let fill_w = ((rect.w - 2.0) * clamped).max(if clamped > 0.0 { 3.0 } else { 0.0 });
    if fill_w > 0.5 && rect.h > 2.0 {
        let fill_col = if clamped >= 0.90 {
            palette.bar_fill_full
        } else {
            palette.bar_fill
        };
        canvas.fill_rounded_rect(
            UiRect::new(rect.x + 1.0, rect.y + 1.0, fill_w, (rect.h - 2.0).max(1.0)),
            1.5,
            fill_col,
        );
    }
}

/// Draws the Windows 11 3px vertical accent pill on the left edge of an active sidebar row.
pub fn draw_sidebar_accent_pill(canvas: &mut SurfaceCanvas, row_r: UiRect, accent: ColorRgba) {
    let pill_h = (row_r.h * 0.54).clamp(12.0, 18.0);
    let pill_y = row_r.y + (row_r.h - pill_h) * 0.5;
    canvas.fill_rounded_rect(UiRect::new(row_r.x + 1.0, pill_y, 3.0, pill_h), 1.5, accent);
}
