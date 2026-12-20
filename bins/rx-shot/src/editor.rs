//! Windows 11 Snipping Tool–style main window, annotation editor, OCR, crop, ruler, and settings for `rx-shot`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::fluent_icons::{draw_fluent_icon, FluentIcon};
use core_ui::{
    run_xdg_app_csd, ArenaConfig, ButtonVariant, ButtonWidget, ColorRgba, IconCache, InputState,
    RadioWidget, RectWidget, ResizeEdge, SliderWidget, SurfaceCanvas, TextAlign, TextEngine,
    TextInputWidget, Theme, ToggleSwitchWidget, UiRect, WindowCommand, XdgAppHandler,
    XdgWindowConfig,
};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect as SkiaRect, Stroke,
    Transform,
};

use crate::icons::{draw_icon, draw_sticker, ShotIcon, StickerKind};
use crate::ocr::{self, OcrResult};
use crate::settings::{CaptureKind, CaptureMode, DelaySecs, ShotSettings, ThemePreference};
use crate::{copy_png_to_clipboard, next_shot_path_in};

const PEN_COLORS: [ColorRgba; 30] = [
    ColorRgba::rgb(0x00, 0x00, 0x00),
    ColorRgba::rgb(0xFF, 0xFF, 0xFF),
    ColorRgba::rgb(0xD1, 0xD5, 0xDB),
    ColorRgba::rgb(0x9C, 0xA3, 0xAF),
    ColorRgba::rgb(0x6B, 0x72, 0x80),
    ColorRgba::rgb(0x4B, 0x55, 0x63),
    ColorRgba::rgb(0x9D, 0x17, 0x4D),
    ColorRgba::rgb(0xEF, 0x44, 0x44),
    ColorRgba::rgb(0xF9, 0x73, 0x16),
    ColorRgba::rgb(0xF5, 0x9E, 0x0B),
    ColorRgba::rgb(0xFA, 0xCC, 0x15),
    ColorRgba::rgb(0xFE, 0xF0, 0x8A),
    ColorRgba::rgb(0x84, 0xCC, 0x16),
    ColorRgba::rgb(0x22, 0xC5, 0x5E),
    ColorRgba::rgb(0x15, 0x80, 0x3D),
    ColorRgba::rgb(0x06, 0xB6, 0xD4),
    ColorRgba::rgb(0x25, 0x63, 0xEB),
    ColorRgba::rgb(0x37, 0x30, 0xA3),
    ColorRgba::rgb(0x6D, 0x28, 0xD9),
    ColorRgba::rgb(0x58, 0x1C, 0x87),
    ColorRgba::rgb(0xFD, 0xE6, 0x8A),
    ColorRgba::rgb(0xC0, 0x84, 0xFC),
    ColorRgba::rgb(0x92, 0x40, 0x0E),
    ColorRgba::rgb(0x5C, 0x3A, 0x21),
    ColorRgba::rgb(0xF4, 0x72, 0xB6),
    ColorRgba::rgb(0xFD, 0xBA, 0x74),
    ColorRgba::rgb(0xBE, 0xF2, 0x64),
    ColorRgba::rgb(0x86, 0xEF, 0xAC),
    ColorRgba::rgb(0x7D, 0xD3, 0xFC),
    ColorRgba::rgb(0xA5, 0xB4, 0xFC),
];

const HIGHLIGHT_COLORS: [ColorRgba; 6] = [
    ColorRgba::rgb(0xFA, 0xEC, 0x15),
    ColorRgba::rgb(0x4A, 0xDE, 0x80),
    ColorRgba::rgb(0x38, 0xBD, 0xF8),
    ColorRgba::rgb(0xF4, 0x72, 0xB6),
    ColorRgba::rgb(0xFB, 0x92, 0x3C),
    ColorRgba::rgb(0xA8, 0x55, 0xF7),
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActiveTool {
    None,
    Pen,
    Highlighter,
    Eraser,
    Shapes,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
    Arrow,
    Mosaic,
    GaussianBlur,
    StepBadge,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SaveFormat {
    Png,
    Jpg,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ShapeDrag {
    None,
    Move,
    Handle0,
    Handle1,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TopPopover {
    None,
    ModeMenu,
    DelayMenu,
    Share,
    MoreMenu,
    ZoomSubmenu,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BottomPopover {
    None,
    Pen,
    Highlighter,
    Eraser,
    ShapeFill,
    ShapeStroke,
    Stickers,
    OcrQuickRedact,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ViewMode {
    Workspace,
    Settings,
}

#[derive(Clone, Debug)]
pub enum AnnotationOp {
    Pen {
        points: Vec<(f32, f32)>,
        color: ColorRgba,
        width: f32,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
        color: ColorRgba,
        width: f32,
    },
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        fill: Option<ColorRgba>,
        stroke: Option<ColorRgba>,
        width: f32,
    },
    Ellipse {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        fill: Option<ColorRgba>,
        stroke: Option<ColorRgba>,
        width: f32,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: ColorRgba,
        width: f32,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: ColorRgba,
        width: f32,
    },
    Mosaic {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        block: u32,
    },
    GaussianBlur {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: u32,
    },
    Redact {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Sticker {
        kind: StickerKind,
        cx: f32,
        cy: f32,
        radius: f32,
    },
    StepBadge {
        cx: f32,
        cy: f32,
        radius: f32,
        number: u32,
        color: ColorRgba,
    },
}

#[derive(Clone)]
enum HistoryEntry {
    AddOp(AnnotationOp),
    EraseOp {
        index: usize,
        op: AnnotationOp,
    },
    ReplaceOp {
        index: usize,
        prev: AnnotationOp,
    },
    ClearAll(Vec<AnnotationOp>),
    Crop {
        prev_base: Pixmap,
        prev_ops: Vec<AnnotationOp>,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CropDrag {
    None,
    Move,
    TL,
    T,
    TR,
    R,
    BR,
    B,
    BL,
    L,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Exit,
    StartCapture {
        kind: CaptureKind,
        mode: CaptureMode,
        delay_secs: u64,
    },
}

enum PendingAction {
    Window(WindowAction),
    OpenImage(PathBuf),
}

pub struct LoadedImage {
    pub path: PathBuf,
    pub base_pixmap: Pixmap,
    pub composited: Pixmap,
    pub dirty: bool,
}

fn apply_pixelate_blur(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, block: u32) {
    let pw = pm.width();
    let ph = pm.height();
    let rx0 = (x0.min(x1).floor().max(0.0) as u32).min(pw);
    let ry0 = (y0.min(y1).floor().max(0.0) as u32).min(ph);
    let rx1 = (x0.max(x1).ceil().max(0.0) as u32).min(pw);
    let ry1 = (y0.max(y1).ceil().max(0.0) as u32).min(ph);
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }
    let step = block.max(4);
    let data = pm.data_mut();
    let mut by = ry0;
    while by < ry1 {
        let bh = (by + step).min(ry1);
        let mut bx = rx0;
        while bx < rx1 {
            let bw = (bx + step).min(rx1);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut sa = 0u64;
            let mut cnt = 0u64;
            for py in by..bh {
                for px in bx..bw {
                    let i = ((py * pw + px) * 4) as usize;
                    sr += data[i] as u64;
                    sg += data[i + 1] as u64;
                    sb += data[i + 2] as u64;
                    sa += data[i + 3] as u64;
                    cnt += 1;
                }
            }
            if let Some(n) = std::num::NonZeroU64::new(cnt) {
                let div = n.get();
                let ar = (sr / div) as u8;
                let ag = (sg / div) as u8;
                let ab = (sb / div) as u8;
                let aa = (sa / div) as u8;
                for py in by..bh {
                    for px in bx..bw {
                        let i = ((py * pw + px) * 4) as usize;
                        data[i] = ar;
                        data[i + 1] = ag;
                        data[i + 2] = ab;
                        data[i + 3] = aa;
                    }
                }
            }
            bx = bw;
        }
        by = bh;
    }
}

fn apply_gaussian_blur_3pass(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, radius: u32) {
    let pw = pm.width();
    let ph = pm.height();
    let rx0 = (x0.min(x1).floor().max(0.0) as u32).min(pw);
    let ry0 = (y0.min(y1).floor().max(0.0) as u32).min(ph);
    let rx1 = (x0.max(x1).ceil().max(0.0) as u32).min(pw);
    let ry1 = (y0.max(y1).ceil().max(0.0) as u32).min(ph);
    let rw = rx1.saturating_sub(rx0) as usize;
    let rh = ry1.saturating_sub(ry0) as usize;
    let r = radius as usize;
    if rw < 2 || rh < 2 || r == 0 {
        return;
    }

    let data = pm.data_mut();
    let mut buf_a = vec![0u8; rw * rh * 4];
    let mut buf_b = vec![0u8; rw * rh * 4];
    for y in 0..rh {
        let src_off = ((ry0 as usize + y) * pw as usize + rx0 as usize) * 4;
        let dst_off = y * rw * 4;
        buf_a[dst_off..dst_off + rw * 4].copy_from_slice(&data[src_off..src_off + rw * 4]);
    }

    let win = (2 * r + 1) as u32;
    let half = win / 2;
    let max_x = rw - 1;
    let max_y = rh - 1;

    for _ in 0..3 {
        for y in 0..rh {
            let row = y * rw * 4;
            let mut acc = [0u32; 4];
            for k in 0..=r {
                let weight = if k == 0 { (r + 1) as u32 } else { 1 };
                let sx = k.min(max_x);
                let si = row + sx * 4;
                for c in 0..4 {
                    acc[c] += u32::from(buf_a[si + c]) * weight;
                }
            }
            for x in 0..rw {
                let di = row + x * 4;
                for c in 0..4 {
                    buf_b[di + c] = ((acc[c] + half) / win).min(255) as u8;
                }
                let rem_x = x.saturating_sub(r);
                let add_x = (x + r + 1).min(max_x);
                let ri = row + rem_x * 4;
                let ai = row + add_x * 4;
                for c in 0..4 {
                    acc[c] = acc[c] + u32::from(buf_a[ai + c]) - u32::from(buf_a[ri + c]);
                }
            }
        }

        for x in 0..rw {
            let mut acc = [0u32; 4];
            for k in 0..=r {
                let weight = if k == 0 { (r + 1) as u32 } else { 1 };
                let sy = k.min(max_y);
                let si = (sy * rw + x) * 4;
                for c in 0..4 {
                    acc[c] += u32::from(buf_b[si + c]) * weight;
                }
            }
            for y in 0..rh {
                let di = (y * rw + x) * 4;
                for c in 0..4 {
                    buf_a[di + c] = ((acc[c] + half) / win).min(255) as u8;
                }
                let rem_y = y.saturating_sub(r);
                let add_y = (y + r + 1).min(max_y);
                let ri = (rem_y * rw + x) * 4;
                let ai = (add_y * rw + x) * 4;
                for c in 0..4 {
                    acc[c] = acc[c] + u32::from(buf_b[ai + c]) - u32::from(buf_b[ri + c]);
                }
            }
        }
    }

    for y in 0..rh {
        let dst_off = ((ry0 as usize + y) * pw as usize + rx0 as usize) * 4;
        let src_off = y * rw * 4;
        data[dst_off..dst_off + rw * 4].copy_from_slice(&buf_a[src_off..src_off + rw * 4]);
    }
}

fn draw_freehand(
    pm: &mut Pixmap,
    points: &[(f32, f32)],
    color: ColorRgba,
    width: f32,
    cap: LineCap,
) {
    if points.is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].0, points[0].1);
    if points.len() == 1 {
        pb.line_to(points[0].0 + 0.1, points[0].1 + 0.1);
    } else {
        for &(px, py) in &points[1..] {
            pb.line_to(px, py);
        }
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            line_cap: cap,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_op(pm: &mut Pixmap, op: &AnnotationOp) {
    match op {
        AnnotationOp::Pen {
            points,
            color,
            width,
        } => draw_freehand(pm, points, *color, *width, LineCap::Round),
        AnnotationOp::Highlighter {
            points,
            color,
            width,
        } => {
            let c = ColorRgba::rgba(color.r, color.g, color.b, 110);
            draw_freehand(pm, points, c, *width, LineCap::Square);
        }
        AnnotationOp::Rect {
            x0,
            y0,
            x1,
            y1,
            fill,
            stroke,
            width,
        } => {
            let lx = x0.min(*x1);
            let ty = y0.min(*y1);
            let rw = (x1 - x0).abs().max(1.0);
            let rh = (y1 - y0).abs().max(1.0);
            if let Some(sk) = SkiaRect::from_xywh(lx, ty, rw, rh) {
                let mut pb = PathBuilder::new();
                pb.push_rect(sk);
                if let Some(path) = pb.finish() {
                    if let Some(fc) = fill {
                        let mut p = Paint::default();
                        p.set_color_rgba8(fc.r, fc.g, fc.b, fc.a);
                        p.anti_alias = true;
                        pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
                    }
                    if let Some(sc) = stroke {
                        let mut p = Paint::default();
                        p.set_color_rgba8(sc.r, sc.g, sc.b, sc.a);
                        p.anti_alias = true;
                        let st = Stroke {
                            width: *width,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Stroke::default()
                        };
                        pm.stroke_path(&path, &p, &st, Transform::identity(), None);
                    }
                }
            }
        }
        AnnotationOp::Ellipse {
            x0,
            y0,
            x1,
            y1,
            fill,
            stroke,
            width,
        } => {
            let lx = x0.min(*x1);
            let ty = y0.min(*y1);
            let rw = (x1 - x0).abs().max(1.0);
            let rh = (y1 - y0).abs().max(1.0);
            if let Some(sk) = SkiaRect::from_xywh(lx, ty, rw, rh) {
                let mut pb = PathBuilder::new();
                pb.push_oval(sk);
                if let Some(path) = pb.finish() {
                    if let Some(fc) = fill {
                        let mut p = Paint::default();
                        p.set_color_rgba8(fc.r, fc.g, fc.b, fc.a);
                        p.anti_alias = true;
                        pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
                    }
                    if let Some(sc) = stroke {
                        let mut p = Paint::default();
                        p.set_color_rgba8(sc.r, sc.g, sc.b, sc.a);
                        p.anti_alias = true;
                        let st = Stroke {
                            width: *width,
                            ..Stroke::default()
                        };
                        pm.stroke_path(&path, &p, &st, Transform::identity(), None);
                    }
                }
            }
        }
        AnnotationOp::Line {
            x0,
            y0,
            x1,
            y1,
            color,
            width,
        } => {
            let mut pb = PathBuilder::new();
            pb.move_to(*x0, *y0);
            pb.line_to(*x1, *y1);
            if let Some(path) = pb.finish() {
                let mut p = Paint::default();
                p.set_color_rgba8(color.r, color.g, color.b, color.a);
                p.anti_alias = true;
                let st = Stroke {
                    width: *width,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &p, &st, Transform::identity(), None);
            }
        }
        AnnotationOp::Arrow {
            x0,
            y0,
            x1,
            y1,
            color,
            width,
        } => {
            let dx = *x1 - *x0;
            let dy = *y1 - *y0;
            let len = (dx * dx + dy * dy).sqrt();
            if len < 2.0 {
                return;
            }
            let ux = dx / len;
            let uy = dy / len;
            let head_len = (*width * 4.0).clamp(12.0, 28.0).min(len * 0.6);
            let head_w = head_len * 0.55;
            let bx = *x1 - ux * head_len;
            let by = *y1 - uy * head_len;

            let mut pb = PathBuilder::new();
            pb.move_to(*x0, *y0);
            pb.line_to(bx, by);
            if let Some(shaft) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: *width,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&shaft, &paint, &stroke, Transform::identity(), None);
            }
            let px = -uy;
            let py = ux;
            let mut hpb = PathBuilder::new();
            hpb.move_to(*x1, *y1);
            hpb.line_to(bx + px * head_w, by + py * head_w);
            hpb.line_to(bx - px * head_w, by - py * head_w);
            hpb.close();
            if let Some(head) = hpb.finish() {
                let mut paint = Paint::default();
                paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                paint.anti_alias = true;
                pm.fill_path(
                    &head,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        AnnotationOp::Mosaic {
            x0,
            y0,
            x1,
            y1,
            block,
        } => apply_pixelate_blur(pm, *x0, *y0, *x1, *y1, *block),
        AnnotationOp::GaussianBlur {
            x0,
            y0,
            x1,
            y1,
            radius,
        } => apply_gaussian_blur_3pass(pm, *x0, *y0, *x1, *y1, *radius),
        AnnotationOp::Redact { x, y, w, h } => {
            if let Some(sk) = SkiaRect::from_xywh(*x, *y, w.max(1.0), h.max(1.0)) {
                let mut pb = PathBuilder::new();
                pb.push_rect(sk);
                if let Some(path) = pb.finish() {
                    let mut p = Paint::default();
                    p.set_color_rgba8(15, 15, 18, 255);
                    pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
                }
            }
        }
        AnnotationOp::Sticker {
            kind,
            cx,
            cy,
            radius,
        } => draw_sticker(pm, *kind, *cx, *cy, *radius),
        AnnotationOp::StepBadge {
            cx,
            cy,
            radius,
            number,
            color,
        } => draw_step_badge(pm, *cx, *cy, *radius, *number, *color),
    }
}

fn draw_vector_digit(pm: &mut Pixmap, digit: u32, cx: f32, cy: f32, w: f32, h: f32, sw: f32) {
    let x0 = cx - w * 0.5;
    let x1 = cx + w * 0.5;
    let y0 = cy - h * 0.5;
    let y1 = cy + h * 0.5;
    let ym = cy;
    let mut pb = PathBuilder::new();
    match digit % 10 {
        0 => {
            if let Some(sk) = SkiaRect::from_xywh(x0, y0, w, h) {
                pb.push_rect(sk);
            }
        }
        1 => {
            pb.move_to(cx - w * 0.28, y0 + h * 0.22);
            pb.line_to(cx + w * 0.05, y0);
            pb.line_to(cx + w * 0.05, y1);
            pb.move_to(x0 + w * 0.12, y1);
            pb.line_to(x1 - w * 0.12, y1);
        }
        2 => {
            pb.move_to(x0, y0 + h * 0.20);
            pb.quad_to(cx, y0 - h * 0.08, x1, y0 + h * 0.22);
            pb.quad_to(x1, ym, x0, y1);
            pb.line_to(x1, y1);
        }
        3 => {
            pb.move_to(x0, y0 + h * 0.12);
            pb.quad_to(x1, y0, x1, y0 + h * 0.26);
            pb.quad_to(x1, ym, cx, ym);
            pb.quad_to(x1, ym, x1, y1 - h * 0.24);
            pb.quad_to(x1, y1, x0, y1 - h * 0.12);
        }
        4 => {
            pb.move_to(x1 - w * 0.12, y1);
            pb.line_to(x1 - w * 0.12, y0);
            pb.line_to(x0, ym + h * 0.12);
            pb.line_to(x1, ym + h * 0.12);
        }
        5 => {
            pb.move_to(x1, y0);
            pb.line_to(x0, y0);
            pb.line_to(x0, ym - h * 0.04);
            pb.quad_to(x1, ym - h * 0.08, x1, y1 - h * 0.22);
            pb.quad_to(x1, y1 + h * 0.05, x0, y1 - h * 0.10);
        }
        6 => {
            pb.move_to(x1 - w * 0.10, y0 + h * 0.06);
            pb.quad_to(x0, y0, x0, ym);
            pb.line_to(x0, y1 - h * 0.22);
            pb.quad_to(cx, y1 + h * 0.08, x1, y1 - h * 0.22);
            pb.quad_to(x1, ym - h * 0.04, x0, ym + h * 0.04);
        }
        7 => {
            pb.move_to(x0, y0);
            pb.line_to(x1, y0);
            pb.line_to(cx - w * 0.10, y1);
        }
        8 => {
            pb.move_to(cx, ym);
            pb.cubic_to(x0 - w * 0.1, ym, x0 - w * 0.1, y0, cx, y0);
            pb.cubic_to(x1 + w * 0.1, y0, x1 + w * 0.1, ym, cx, ym);
            pb.cubic_to(x0 - w * 0.1, ym, x0 - w * 0.1, y1, cx, y1);
            pb.cubic_to(x1 + w * 0.1, y1, x1 + w * 0.1, ym, cx, ym);
        }
        _ => {
            pb.move_to(x1, ym - h * 0.02);
            pb.quad_to(x0, ym, x0, y0 + h * 0.24);
            pb.quad_to(cx, y0 - h * 0.06, x1, y0 + h * 0.24);
            pb.line_to(x1, y1 - h * 0.18);
            pb.quad_to(cx, y1 + h * 0.06, x0 + w * 0.10, y1 - h * 0.08);
        }
    }
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color_rgba8(255, 255, 255, 255);
        p.anti_alias = true;
        let st = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &p, &st, Transform::identity(), None);
    }
}

fn draw_step_badge(pm: &mut Pixmap, cx: f32, cy: f32, radius: f32, number: u32, color: ColorRgba) {
    let r = radius.max(10.0);
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    if let Some(path) = pb.finish() {
        let mut fill = Paint::default();
        fill.set_color_rgba8(color.r, color.g, color.b, 255);
        fill.anti_alias = true;
        pm.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);

        let mut border = Paint::default();
        border.set_color_rgba8(255, 255, 255, 240);
        border.anti_alias = true;
        let st = Stroke {
            width: (r * 0.12).max(1.5),
            ..Stroke::default()
        };
        pm.stroke_path(&path, &border, &st, Transform::identity(), None);
    }
    let sw = (r * 0.15).max(1.8);
    let n = number.clamp(1, 99);
    if n < 10 {
        draw_vector_digit(pm, n, cx, cy, r * 0.56, r * 0.88, sw);
    } else {
        draw_vector_digit(pm, n / 10, cx - r * 0.28, cy, r * 0.42, r * 0.78, sw * 0.9);
        draw_vector_digit(pm, n % 10, cx + r * 0.28, cy, r * 0.42, r * 0.78, sw * 0.9);
    }
}

fn dist_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 0.0001 {
        return ((px - x0).powi(2) + (py - y0).powi(2)).sqrt();
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    let nx = x0 + t * dx;
    let ny = y0 + t * dy;
    ((px - nx).powi(2) + (py - ny).powi(2)).sqrt()
}

fn op_hits_point(op: &AnnotationOp, px: f32, py: f32, tol: f32) -> bool {
    match op {
        AnnotationOp::Pen { points, width, .. }
        | AnnotationOp::Highlighter { points, width, .. } => {
            let r = tol + width * 0.5;
            if points.len() == 1 {
                let (ax, ay) = points[0];
                return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt() <= r;
            }
            points
                .windows(2)
                .any(|w| dist_to_segment(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= r)
        }
        AnnotationOp::Line {
            x0,
            y0,
            x1,
            y1,
            width,
            ..
        }
        | AnnotationOp::Arrow {
            x0,
            y0,
            x1,
            y1,
            width,
            ..
        } => dist_to_segment(px, py, *x0, *y0, *x1, *y1) <= tol + width * 0.5,
        AnnotationOp::Rect { x0, y0, x1, y1, .. }
        | AnnotationOp::Ellipse { x0, y0, x1, y1, .. }
        | AnnotationOp::Mosaic { x0, y0, x1, y1, .. }
        | AnnotationOp::GaussianBlur { x0, y0, x1, y1, .. } => {
            let lx = x0.min(*x1) - tol;
            let rx = x0.max(*x1) + tol;
            let ty = y0.min(*y1) - tol;
            let by = y0.max(*y1) + tol;
            px >= lx && px <= rx && py >= ty && py <= by
        }
        AnnotationOp::Redact { x, y, w, h } => {
            px >= *x - tol && px <= *x + *w + tol && py >= *y - tol && py <= *y + *h + tol
        }
        AnnotationOp::Sticker { cx, cy, radius, .. }
        | AnnotationOp::StepBadge { cx, cy, radius, .. } => {
            ((px - *cx).powi(2) + (py - *cy).powi(2)).sqrt() <= *radius + tol
        }
    }
}

fn is_editable_shape(op: &AnnotationOp) -> bool {
    matches!(
        op,
        AnnotationOp::Rect { .. }
            | AnnotationOp::Ellipse { .. }
            | AnnotationOp::Line { .. }
            | AnnotationOp::Arrow { .. }
            | AnnotationOp::Mosaic { .. }
            | AnnotationOp::GaussianBlur { .. }
            | AnnotationOp::Sticker { .. }
            | AnnotationOp::StepBadge { .. }
    )
}

fn op_handles(op: &AnnotationOp) -> Option<((f32, f32), (f32, f32))> {
    match op {
        AnnotationOp::Rect { x0, y0, x1, y1, .. }
        | AnnotationOp::Ellipse { x0, y0, x1, y1, .. }
        | AnnotationOp::Line { x0, y0, x1, y1, .. }
        | AnnotationOp::Arrow { x0, y0, x1, y1, .. }
        | AnnotationOp::Mosaic { x0, y0, x1, y1, .. }
        | AnnotationOp::GaussianBlur { x0, y0, x1, y1, .. } => Some(((*x0, *y0), (*x1, *y1))),
        AnnotationOp::Sticker { cx, cy, radius, .. }
        | AnnotationOp::StepBadge { cx, cy, radius, .. } => Some((
            (*cx - *radius, *cy - *radius),
            (*cx + *radius, *cy + *radius),
        )),
        AnnotationOp::Pen { .. }
        | AnnotationOp::Highlighter { .. }
        | AnnotationOp::Redact { .. } => None,
    }
}

fn translate_op(op: &mut AnnotationOp, dx: f32, dy: f32) {
    match op {
        AnnotationOp::Rect { x0, y0, x1, y1, .. }
        | AnnotationOp::Ellipse { x0, y0, x1, y1, .. }
        | AnnotationOp::Line { x0, y0, x1, y1, .. }
        | AnnotationOp::Arrow { x0, y0, x1, y1, .. }
        | AnnotationOp::Mosaic { x0, y0, x1, y1, .. }
        | AnnotationOp::GaussianBlur { x0, y0, x1, y1, .. } => {
            *x0 += dx;
            *y0 += dy;
            *x1 += dx;
            *y1 += dy;
        }
        AnnotationOp::Sticker { cx, cy, .. } | AnnotationOp::StepBadge { cx, cy, .. } => {
            *cx += dx;
            *cy += dy;
        }
        _ => {}
    }
}

fn set_op_handle(op: &mut AnnotationOp, is_h1: bool, nx: f32, ny: f32) {
    match op {
        AnnotationOp::Rect { x0, y0, x1, y1, .. }
        | AnnotationOp::Ellipse { x0, y0, x1, y1, .. }
        | AnnotationOp::Line { x0, y0, x1, y1, .. }
        | AnnotationOp::Arrow { x0, y0, x1, y1, .. }
        | AnnotationOp::Mosaic { x0, y0, x1, y1, .. }
        | AnnotationOp::GaussianBlur { x0, y0, x1, y1, .. } => {
            if is_h1 {
                *x1 = nx;
                *y1 = ny;
            } else {
                *x0 = nx;
                *y0 = ny;
            }
        }
        AnnotationOp::Sticker { cx, cy, radius, .. }
        | AnnotationOp::StepBadge { cx, cy, radius, .. } => {
            *radius = (nx - *cx).hypot(ny - *cy).clamp(12.0, 120.0);
        }
        _ => {}
    }
}

fn resolve_theme(base: &Theme, pref: ThemePreference) -> Theme {
    match pref {
        ThemePreference::System => *base,
        ThemePreference::Dark => {
            let mut t = Theme::lxqt_dark();
            t.accent = base.accent;
            t
        }
        ThemePreference::Light => Theme {
            bg_window: ColorRgba::rgb(0xF3, 0xF3, 0xF3),
            bg_panel: ColorRgba::rgb(0xFC, 0xFC, 0xFC),
            bg_widget: ColorRgba::rgb(0xFF, 0xFF, 0xFF),
            bg_hover: ColorRgba::rgb(0xE9, 0xEC, 0xF0),
            bg_active: ColorRgba::rgb(0xDE, 0xE5, 0xEE),
            bg_tooltip: ColorRgba::rgb(0xFC, 0xFC, 0xFC),
            border: ColorRgba::rgb(0xD4, 0xD4, 0xD8),
            border_focus: base.accent,
            separator: ColorRgba::rgb(0xE4, 0xE4, 0xE7),
            text_primary: ColorRgba::rgb(0x18, 0x18, 0x1B),
            text_secondary: ColorRgba::rgb(0x52, 0x52, 0x5B),
            text_tooltip: ColorRgba::rgb(0x18, 0x18, 0x1B),
            scrollbar_track: ColorRgba::rgb(0xF3, 0xF3, 0xF3),
            scrollbar_thumb: ColorRgba::rgb(0xC4, 0xC4, 0xCC),
            scrollbar_thumb_hover: ColorRgba::rgb(0xA1, 0xA1, 0xAA),
            panel_gradient: None,
            widget_gradient: None,
            ..*base
        },
    }
}

pub(crate) fn crop_pixmap_rect(pm: &Pixmap, x: u32, y: u32, w: u32, h: u32) -> Option<Pixmap> {
    let cw = w.min(pm.width().saturating_sub(x));
    let ch = h.min(pm.height().saturating_sub(y));
    if cw == 0 || ch == 0 {
        return None;
    }
    let mut out = Pixmap::new(cw, ch)?;
    let src = pm.data();
    let dst = out.data_mut();
    let src_stride = pm.width() as usize * 4;
    let dst_stride = cw as usize * 4;
    for row in 0..ch as usize {
        let s = (y as usize + row) * src_stride + (x as usize) * 4;
        let d = row * dst_stride;
        dst[d..d + dst_stride].copy_from_slice(&src[s..s + dst_stride]);
    }
    Some(out)
}

pub fn load_image_any_format(path: &Path) -> Result<Pixmap, String> {
    let mut reader = image::ImageReader::open(path)
        .map_err(|e| format!("No se pudo abrir imagen: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Formato inválido: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(crate::MAX_CAPTURE_BYTES as u64);
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| format!("No se pudo abrir imagen: {e}"))?;
    if u64::from(img.width()) * u64::from(img.height()) * 4 > crate::MAX_CAPTURE_BYTES as u64 {
        return Err("Imagen demasiado grande para el editor".to_string());
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut pm = Pixmap::new(w.max(1), h.max(1)).ok_or_else(|| "Imagen vacía".to_string())?;
    let dst = pm.data_mut();
    for (i, px) in rgba.pixels().enumerate() {
        let [r, g, b, a] = px.0;
        let a16 = a as u16;
        let o = i * 4;
        dst[o] = ((r as u16 * a16 + 127) / 255) as u8;
        dst[o + 1] = ((g as u16 * a16 + 127) / 255) as u8;
        dst[o + 2] = ((b as u16 * a16 + 127) / 255) as u8;
        dst[o + 3] = a;
    }
    Ok(pm)
}

const MAX_UNDO_HISTORY: usize = 32;

enum BgResult {
    Ocr {
        gen: u64,
        res: Result<OcrResult, String>,
    },
    Qr {
        gen: u64,
        res: Result<Option<String>, String>,
    },
    SaveDone {
        gen: u64,
        rev: u64,
        res: Result<PathBuf, String>,
    },
    CopyDone {
        silent: bool,
        res: Result<bool, String>,
    },
    ShareDone(Result<(), String>),
    PrintDone(Result<(), String>),
    OpenFilesListed {
        gen: u64,
        files: Vec<PathBuf>,
    },
    ImageLoaded {
        path: PathBuf,
        res: Result<Pixmap, String>,
    },
}

pub struct SnippingApp {
    pub settings: ShotSettings,
    pub image: Option<LoadedImage>,
    ops: Vec<AnnotationOp>,
    active_op: Option<AnnotationOp>,
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    committed_pixmap: Option<Pixmap>,
    committed_dirty: bool,
    needs_recomposite: bool,

    kind: CaptureKind,
    mode: CaptureMode,
    delay: DelaySecs,
    top_popover: TopPopover,
    bottom_popover: BottomPopover,
    view_mode: ViewMode,

    active_tool: ActiveTool,
    shape_kind: ShapeKind,
    pen_color_idx: usize,
    pen_width: f32,
    hl_color_idx: usize,
    hl_width: f32,
    shape_fill_idx: Option<usize>,
    shape_fill_opacity: f32,
    shape_stroke_idx: Option<usize>,
    shape_stroke_opacity: f32,
    shape_stroke_width: f32,
    drawing: bool,
    erasing: bool,

    zoom_fit: bool,
    zoom_factor: f32,
    pan_x: f32,
    pan_y: f32,
    pan_drag_last: Option<(f32, f32)>,
    viewport_mask: Option<tiny_skia::Mask>,
    viewport_clip: Option<UiRect>,

    crop_mode: bool,
    crop_rect: UiRect,
    crop_drag: CropDrag,
    crop_drag_start: (f32, f32),
    crop_orig: UiRect,

    ruler_visible: bool,
    ruler_cx: f32,
    ruler_cy: f32,
    ruler_angle: f32,
    ruler_dragging: bool,
    ruler_drag_offset: (f32, f32),

    ocr_mode: bool,
    ocr_result: Option<OcrResult>,
    ocr_error: InlineStr<96>,
    ocr_drag_start: Option<(f32, f32)>,
    redact_emails: bool,
    redact_phones: bool,
    redact_cards: bool,
    redact_tokens: bool,

    active_sticker: Option<StickerKind>,
    next_step_num: u32,
    selected_op: Option<usize>,
    shape_drag: ShapeDrag,
    shape_drag_start: (f32, f32),
    shape_drag_orig: Option<AnnotationOp>,
    save_picker_rx: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>, String>>>,
    save_picker_waker: Option<core_ui::WakeHandle>,
    bg_tx: std::sync::mpsc::Sender<BgResult>,
    bg_rx: std::sync::mpsc::Receiver<BgResult>,
    image_gen: u64,
    edit_rev: u64,
    ocr_in_flight: bool,
    qr_in_flight: bool,
    copy_in_flight: bool,
    copy_pending: bool,
    copy_pending_silent: bool,
    open_scan_in_flight: bool,
    open_scan_gen: u64,
    editing_shots_dir: bool,
    editing_rec_dir: bool,
    dir_input: InlineStr<128>,
    border_expanded: bool,

    pending_action: Option<PendingAction>,
    close_approved: bool,
    dismissing_popover: bool,
    open_modal: bool,
    open_files: Vec<PathBuf>,
    open_path_input: InlineStr<128>,

    settings_scroll: f32,
    slider_drag: bool,
    icon_cache: IconCache,
    status_msg: InlineStr<96>,
    client_decorations: bool,
    is_maximized: bool,
    pending_window_cmd: Option<WindowCommand>,
    last_title_click: Option<std::time::Instant>,
    exit_out: Rc<RefCell<WindowAction>>,
}

impl SnippingApp {
    pub fn new(
        settings: ShotSettings,
        image: Option<LoadedImage>,
        exit_out: Rc<RefCell<WindowAction>>,
    ) -> Self {
        crate::icons::prepare_icons();
        let kind = settings.last_kind;
        let mode = if kind == CaptureKind::Video
            && !matches!(
                settings.last_mode,
                CaptureMode::Rectangle | CaptureMode::Window
            ) {
            CaptureMode::Rectangle
        } else {
            settings.last_mode
        };
        let delay = DelaySecs::Zero;
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();
        Self {
            settings,
            image,
            ops: Vec::new(),
            active_op: None,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            committed_pixmap: None,
            committed_dirty: false,
            needs_recomposite: false,
            kind,
            mode,
            delay,
            top_popover: TopPopover::None,
            bottom_popover: BottomPopover::None,
            view_mode: ViewMode::Workspace,
            active_tool: ActiveTool::Pen,
            shape_kind: ShapeKind::Rect,
            pen_color_idx: 7,
            pen_width: 4.0,
            hl_color_idx: 0,
            hl_width: 18.0,
            shape_fill_idx: None,
            shape_fill_opacity: 0.0,
            shape_stroke_idx: Some(7),
            shape_stroke_opacity: 1.0,
            shape_stroke_width: 4.0,
            drawing: false,
            erasing: false,
            zoom_fit: true,
            zoom_factor: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            pan_drag_last: None,
            viewport_mask: None,
            viewport_clip: None,
            crop_mode: false,
            crop_rect: UiRect::new(0.0, 0.0, 100.0, 100.0),
            crop_drag: CropDrag::None,
            crop_drag_start: (0.0, 0.0),
            crop_orig: UiRect::new(0.0, 0.0, 100.0, 100.0),
            ruler_visible: false,
            ruler_cx: 480.0,
            ruler_cy: 320.0,
            ruler_angle: 0.0,
            ruler_dragging: false,
            ruler_drag_offset: (0.0, 0.0),
            ocr_mode: false,
            ocr_result: None,
            ocr_error: InlineStr::new(),
            ocr_drag_start: None,
            redact_emails: true,
            redact_phones: true,
            redact_cards: true,
            redact_tokens: true,
            active_sticker: None,
            next_step_num: 1,
            selected_op: None,
            shape_drag: ShapeDrag::None,
            shape_drag_start: (0.0, 0.0),
            shape_drag_orig: None,
            save_picker_rx: None,
            save_picker_waker: None,
            bg_tx,
            bg_rx,
            image_gen: 0,
            edit_rev: 0,
            ocr_in_flight: false,
            qr_in_flight: false,
            copy_in_flight: false,
            copy_pending: false,
            copy_pending_silent: true,
            open_scan_in_flight: false,
            open_scan_gen: 0,
            editing_shots_dir: false,
            editing_rec_dir: false,
            dir_input: InlineStr::new(),
            border_expanded: false,
            pending_action: None,
            close_approved: false,
            dismissing_popover: false,
            open_modal: false,
            open_files: Vec::new(),
            open_path_input: InlineStr::new(),
            settings_scroll: 0.0,
            slider_drag: false,
            icon_cache: IconCache::new(ArenaConfig::load_or_default().effective_panel_icon_theme()),
            status_msg: InlineStr::from_str_truncate("Listo"),
            client_decorations: true,
            is_maximized: false,
            pending_window_cmd: None,
            last_title_click: None,
            exit_out,
        }
    }

    fn csd_h(&self) -> f32 {
        if self.client_decorations {
            32.0
        } else {
            0.0
        }
    }

    // Keep toolbar popovers below the toolbar, including client-side decorations.
    fn top_popover_y(&self) -> f32 {
        self.csd_h() + 46.0
    }

    fn hit_test_csd_edge(&self, px: f32, py: f32, w: f32, h: f32) -> Option<ResizeEdge> {
        if !self.client_decorations || self.is_maximized {
            return None;
        }
        let m = 6.0;
        let left = px <= m;
        let right = px >= w - m;
        let top = py <= m;
        let bottom = py >= h - m;
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(ResizeEdge::TopLeft),
            (_, true, true, _) => Some(ResizeEdge::TopRight),
            (true, _, _, true) => Some(ResizeEdge::BottomLeft),
            (_, true, _, true) => Some(ResizeEdge::BottomRight),
            (true, _, _, _) => Some(ResizeEdge::Left),
            (_, true, _, _) => Some(ResizeEdge::Right),
            (_, _, true, _) => Some(ResizeEdge::Top),
            (_, _, _, true) => Some(ResizeEdge::Bottom),
            _ => None,
        }
    }

    fn render_csd_titlebar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        w: f32,
    ) {
        if !self.client_decorations {
            return;
        }
        let bar_h = 32.0;
        let (px, py) = input.pointer_pos;
        canvas.fill_rect(UiRect::new(0.0, 0.0, w, bar_h), theme.bg_panel);
        canvas.draw_text(
            text,
            "Herramienta Recortes",
            UiRect::new(14.0, 7.0, 220.0, 18.0),
            theme.text_secondary,
            12.0,
        );

        let btn_w = 46.0;
        let min_r = UiRect::new(w - btn_w * 3.0, 0.0, btn_w, bar_h);
        let max_r = UiRect::new(w - btn_w * 2.0, 0.0, btn_w, bar_h);
        let cls_r = UiRect::new(w - btn_w, 0.0, btn_w, bar_h);

        let mut on_btn = false;
        for (r, is_close, ic, action) in [
            (min_r, false, FluentIcon::WindowMinimize, 0u8),
            (
                max_r,
                false,
                if self.is_maximized {
                    FluentIcon::WindowRestore
                } else {
                    FluentIcon::WindowMaximize
                },
                1u8,
            ),
            (cls_r, true, FluentIcon::CloseX, 2u8),
        ] {
            let hov = r.contains(px, py);
            if hov {
                on_btn = true;
                let bg = if is_close {
                    ColorRgba::rgb(0xC4, 0x2B, 0x1C)
                } else {
                    theme.bg_hover
                };
                canvas.fill_rect(r, bg);
            }
            let fg = if hov && is_close {
                ColorRgba::rgb(255, 255, 255)
            } else {
                theme.text_primary
            };
            draw_fluent_icon(
                canvas,
                ic,
                UiRect::new(
                    r.x + (r.w - 14.0) * 0.5,
                    r.y + (r.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                fg,
                theme.accent,
            );
            if hov && input.pointer_just_released {
                match action {
                    0 => self.pending_window_cmd = Some(WindowCommand::Minimize),
                    1 => self.pending_window_cmd = Some(WindowCommand::ToggleMaximize),
                    _ => {
                        let _ = self.request_action(PendingAction::Window(WindowAction::Exit));
                    }
                }
            }
        }

        let drag_r = UiRect::new(0.0, 0.0, (w - btn_w * 3.0).max(0.0), bar_h);
        if !on_btn && drag_r.contains(px, py) {
            if input.pointer_just_pressed {
                let now = std::time::Instant::now();
                let is_dbl = self
                    .last_title_click
                    .is_some_and(|t| now.duration_since(t).as_millis() < 350);
                if is_dbl {
                    self.last_title_click = None;
                    self.pending_window_cmd = Some(WindowCommand::ToggleMaximize);
                } else {
                    self.last_title_click = Some(now);
                    self.pending_window_cmd = Some(WindowCommand::StartMove);
                }
            } else if input.secondary_just_released {
                self.pending_window_cmd = Some(WindowCommand::ShowWindowMenu(px as i32, py as i32));
            }
        }
    }

    fn popover_contains(&self, w: f32, h: f32, px: f32, py: f32) -> bool {
        let top = match self.top_popover {
            TopPopover::None => UiRect::new(0.0, 0.0, 0.0, 0.0),
            TopPopover::ModeMenu => UiRect::new(
                186.0,
                self.top_popover_y(),
                178.0,
                if self.kind == CaptureKind::Video {
                    76.0
                } else {
                    144.0
                },
            ),
            TopPopover::DelayMenu => UiRect::new(240.0, self.top_popover_y(), 196.0, 144.0),
            TopPopover::Share => {
                UiRect::new((w - 310.0).max(8.0), self.top_popover_y(), 300.0, 276.0)
            }
            TopPopover::MoreMenu | TopPopover::ZoomSubmenu => {
                UiRect::new((w - 286.0).max(8.0), self.top_popover_y(), 278.0, 280.0)
            }
        };
        if top.contains(px, py) {
            return true;
        }
        if self.top_popover == TopPopover::ZoomSubmenu
            && UiRect::new((top.x - 236.0).max(6.0), top.y + 4.0, 232.0, 144.0).contains(px, py)
        {
            return true;
        }
        let bar_y = h - 54.0;
        let bottom = match self.bottom_popover {
            BottomPopover::None => UiRect::new(0.0, 0.0, 0.0, 0.0),
            BottomPopover::Pen => {
                UiRect::new((w - 236.0) * 0.5 - 60.0, bar_y - 282.0, 236.0, 274.0)
            }
            BottomPopover::Highlighter => {
                UiRect::new((w - 236.0) * 0.5 - 20.0, bar_y - 156.0, 236.0, 148.0)
            }
            BottomPopover::Eraser => UiRect::new((w - 212.0) * 0.5, bar_y - 42.0, 212.0, 36.0),
            BottomPopover::ShapeFill | BottomPopover::ShapeStroke => {
                let ph = if self.bottom_popover == BottomPopover::ShapeStroke {
                    324.0
                } else {
                    268.0
                };
                UiRect::new((w - 236.0) * 0.5 + 80.0, bar_y - 46.0 - ph, 236.0, ph)
            }
            BottomPopover::Stickers => {
                UiRect::new((w - 474.0) * 0.5 + 8.0, bar_y - 166.0, 196.0, 118.0)
            }
            BottomPopover::OcrQuickRedact => {
                UiRect::new((w - 256.0) * 0.5 + 85.0, bar_y - 198.0, 256.0, 150.0)
            }
        };
        bottom.contains(px, py)
    }

    fn pin_current(&mut self) {
        if self.image.is_none() {
            return;
        }
        if self.needs_recomposite {
            self.recomposite();
        }
        let Some(ref img) = self.image else {
            return;
        };
        let path = if img.path.as_os_str().is_empty() {
            std::env::temp_dir().join(format!("rx-shot-pin-{}.png", std::process::id()))
        } else {
            img.path.clone()
        };
        if let Err(e) = img.composited.save_png(&path) {
            self.set_status(&format!("No se pudo fijar: {e}"));
            return;
        }
        let _ = core_ui::applet_command("rx-shot")
            .arg("--pin")
            .arg(&path)
            .spawn();
        self.set_status("Captura fijada en pantalla");
    }

    fn request_action(&mut self, action: PendingAction) -> bool {
        if self.save_picker_rx.is_some() {
            return false;
        }
        if self.settings.prompt_save_edited && self.image.as_ref().is_some_and(|img| img.dirty) {
            self.pending_action = Some(action);
            self.top_popover = TopPopover::None;
            self.bottom_popover = BottomPopover::None;
            false
        } else {
            self.perform_action(action);
            true
        }
    }

    fn perform_action(&mut self, action: PendingAction) {
        match action {
            PendingAction::Window(action) => {
                *self.exit_out.borrow_mut() = action;
                self.close_approved = true;
            }
            PendingAction::OpenImage(path) => self.load_file_into_editor(&path),
        }
    }

    fn start_new_capture(&mut self) -> bool {
        if self.settings.multi_window && self.image.is_some() {
            let spawn = core_ui::applet_command("rx-shot")
                .args([
                    "--area",
                    "--edit-after-capture",
                    "--capture-mode",
                    self.mode.as_str(),
                    "--capture-kind",
                    self.kind.as_str(),
                    "--delay",
                    &self.delay.seconds().to_string(),
                ])
                .spawn();
            match spawn {
                Ok(_) => self.set_status("Abierta nueva ventana de captura"),
                Err(e) => self.set_status_fmt(format_args!("No se pudo abrir la captura: {e}")),
            }
            false
        } else {
            let action = WindowAction::StartCapture {
                kind: self.kind,
                mode: self.mode,
                delay_secs: self.delay.seconds(),
            };
            self.request_action(PendingAction::Window(action))
        }
    }

    fn change_zoom(&mut self, factor: f32) {
        self.zoom_fit = false;
        self.zoom_factor = (self.zoom_factor * factor).clamp(0.05, 4.0);
    }

    fn set_status(&mut self, msg: &str) {
        self.status_msg = InlineStr::from_str_truncate(msg);
    }

    fn set_status_fmt(&mut self, args: std::fmt::Arguments<'_>) {
        self.status_msg.clear();
        let _ = std::fmt::write(&mut self.status_msg, args);
    }

    fn push_undo(&mut self, entry: HistoryEntry) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(entry);
    }

    fn recomposite(&mut self) {
        let Some(ref mut img) = self.image else {
            self.committed_pixmap = None;
            self.committed_dirty = false;
            self.needs_recomposite = false;
            return;
        };
        let bw = img.base_pixmap.width();
        let bh = img.base_pixmap.height();
        let need_rebuild = self.committed_dirty
            || self
                .committed_pixmap
                .as_ref()
                .is_none_or(|p| p.width() != bw || p.height() != bh);
        if need_rebuild {
            let base_data = img.base_pixmap.data();
            let committed = match self.committed_pixmap.as_mut() {
                Some(p) if p.width() == bw && p.height() == bh => {
                    p.data_mut().copy_from_slice(base_data);
                    p
                }
                _ => {
                    self.committed_pixmap = Some(img.base_pixmap.clone());
                    self.committed_pixmap.as_mut().expect("just assigned")
                }
            };
            for op in &self.ops {
                draw_op(committed, op);
            }
            self.committed_dirty = false;
        }
        if let Some(ref committed) = self.committed_pixmap {
            img.composited.data_mut().copy_from_slice(committed.data());
        } else {
            img.composited
                .data_mut()
                .copy_from_slice(img.base_pixmap.data());
        }
        if let Some(ref op) = self.active_op {
            draw_op(&mut img.composited, op);
        }
        self.needs_recomposite = false;
    }

    fn commit_op(&mut self, op: AnnotationOp) {
        if !matches!(op, AnnotationOp::Redact { .. }) {
            self.ocr_result = None;
            self.ocr_mode = false;
        }
        self.push_undo(HistoryEntry::AddOp(op.clone()));
        self.redo_stack.clear();
        self.ops.push(op);
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.committed_dirty = true;
        self.needs_recomposite = true;
        if let Some(ref mut img) = self.image {
            img.dirty = true;
        }
        self.auto_copy_if_enabled();
    }

    fn auto_copy_if_enabled(&mut self) {
        if !self.settings.auto_copy_edits || self.image.is_none() {
            return;
        }
        self.start_copy_async(true);
    }

    fn resolve_save_target(&mut self) -> Result<PathBuf, String> {
        let Some(ref mut img) = self.image else {
            return Err("No hay captura cargada".to_string());
        };
        let temporary_capture = img.path.parent() == Some(std::env::temp_dir().as_path())
            && img
                .path
                .file_name()
                .and_then(|p| p.to_str())
                .is_some_and(|n| n.starts_with("rx-shot-"));
        let is_png = img
            .path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
        if img.path.as_os_str().is_empty() || temporary_capture || !is_png {
            img.path = next_shot_path_in(&self.settings.screenshots_dir);
        }
        Ok(img.path.clone())
    }

    fn save_current_to_disk(&mut self) -> Result<PathBuf, String> {
        if self.needs_recomposite {
            self.recomposite();
        }
        let target = self.resolve_save_target()?;
        let Some(ref mut img) = self.image else {
            return Err("No hay captura cargada".to_string());
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        img.composited
            .save_png(&target)
            .map_err(|e| format!("Error al guardar: {e}"))?;
        img.dirty = false;
        Ok(target)
    }

    fn save_current_async(&mut self) {
        if self.needs_recomposite {
            self.recomposite();
        }
        let target = match self.resolve_save_target() {
            Ok(p) => p,
            Err(e) => {
                self.set_status_fmt(format_args!("{e}"));
                return;
            }
        };
        let Some(ref img) = self.image else {
            return;
        };
        let snapshot = img.composited.clone();
        let gen = self.image_gen;
        let rev = self.edit_rev;
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        self.set_status("Guardando PNG...");
        std::thread::spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                snapshot
                    .save_png(&target)
                    .map_err(|e| format!("Error al guardar: {e}"))?;
                Ok(target)
            })();
            let _ = tx.send(BgResult::SaveDone { gen, rev, res });
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn encode_composited_bytes(pm: &Pixmap, fmt: SaveFormat) -> Result<Vec<u8>, String> {
        match fmt {
            SaveFormat::Png => pm.encode_png().map_err(|e| format!("PNG: {e}")),
            SaveFormat::Jpg => {
                let w = pm.width();
                let h = pm.height();
                let mut rgb = Vec::with_capacity((w * h * 3) as usize);
                for px in pm.data().as_chunks::<4>().0 {
                    let a = px[3];
                    if a == 0 {
                        rgb.extend_from_slice(&[255, 255, 255]);
                    } else if a == 255 {
                        rgb.extend_from_slice(&px[0..3]);
                    } else {
                        let af = a as f32 / 255.0;
                        rgb.push((px[0] as f32 / af).min(255.0) as u8);
                        rgb.push((px[1] as f32 / af).min(255.0) as u8);
                        rgb.push((px[2] as f32 / af).min(255.0) as u8);
                    }
                }
                let rgb_img = image::RgbImage::from_raw(w, h, rgb)
                    .ok_or_else(|| "Buffer RGB inválido".to_string())?;
                let mut out = Vec::new();
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
                enc.encode_image(&rgb_img)
                    .map_err(|e| format!("JPG: {e}"))?;
                Ok(out)
            }
        }
    }

    fn save_as_with_file_manager(&mut self) {
        if self.save_picker_rx.is_some() {
            return;
        }
        if self.needs_recomposite {
            self.recomposite();
        }
        let Some(image) = self.image.as_ref() else {
            return;
        };
        let stem = image
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && !s.starts_with("rx-shot-"))
            .unwrap_or("Captura");
        let filename = format!("{stem}.png");
        let snapshot = image.composited.clone();
        self.top_popover = TopPopover::None;
        self.bottom_popover = BottomPopover::None;
        let directory = self.settings.screenshots_dir.clone();
        let waker = self.save_picker_waker.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.save_picker_rx = Some(rx);
        self.set_status("Elige dónde guardar la captura en el explorador");
        std::thread::spawn(move || {
            let result = (|| -> Result<Option<PathBuf>, String> {
                std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
                let output = core_ui::applet_command("rx-fm")
                    .arg("--save-file")
                    .arg(&filename)
                    .arg(&directory)
                    .stdin(Stdio::null())
                    .output()
                    .map_err(|error| format!("No se pudo abrir rx-fm: {error}"))?;
                if !output.status.success() {
                    return Err("El explorador no pudo completar Guardar como".into());
                }
                let selected = std::str::from_utf8(&output.stdout)
                    .map_err(|error| error.to_string())?
                    .trim_end_matches(['\r', '\n']);
                if selected.is_empty() {
                    return Ok(None);
                }
                let target = PathBuf::from(selected);
                if !target.is_absolute() {
                    return Err("El explorador devolvió una ruta no absoluta".into());
                }
                let format = match target.extension().and_then(|value| value.to_str()) {
                    Some(ext) if ext.eq_ignore_ascii_case("png") => SaveFormat::Png,
                    Some(ext)
                        if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") =>
                    {
                        SaveFormat::Jpg
                    }
                    _ => return Err("Elige una extensión .png, .jpg o .jpeg".into()),
                };
                let bytes = Self::encode_composited_bytes(&snapshot, format)?;
                std::fs::write(&target, bytes)
                    .map_err(|error| format!("Error al guardar: {error}"))?;
                Ok(Some(target))
            })();
            let _ = tx.send(result);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn share_current(&mut self) {
        if self.needs_recomposite {
            self.recomposite();
        }
        let Some(ref img) = self.image else {
            self.set_status("No hay una captura para compartir");
            return;
        };
        let snapshot = img.composited.clone();
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        self.set_status("Preparando para compartir...");
        std::thread::spawn(move || {
            let res = (|| -> Result<(), String> {
                let cache = std::env::var_os("XDG_CACHE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
                    .unwrap_or_else(std::env::temp_dir)
                    .join("arenade/recortes-compartidos");
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&cache)
                    .map_err(|e| e.to_string())?;
                let path = next_shot_path_in(&cache);
                snapshot.save_png(&path).map_err(|e| e.to_string())?;
                crate::portal::open_with(&path)
            })();
            let _ = tx.send(BgResult::ShareDone(res));
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn search_visual_bing(&mut self) {
        if self.image.is_none() {
            return;
        }
        self.start_copy_async(true);
        match Command::new("xdg-open")
            .arg("https://www.bing.com/visualsearch")
            .spawn()
        {
            Ok(_) => self.set_status("Bing abierto: pegá la imagen o elegí el archivo para buscar"),
            Err(e) => self.set_status_fmt(format_args!("No se pudo abrir Bing: {e}")),
        }
    }

    fn start_copy_async(&mut self, silent: bool) {
        if self.image.is_none() {
            return;
        }
        if self.copy_in_flight {
            self.copy_pending = true;
            self.copy_pending_silent &= silent;
            return;
        }
        if self.needs_recomposite {
            self.recomposite();
        }
        let Some(ref img) = self.image else {
            return;
        };
        self.copy_in_flight = true;
        let snapshot = img.composited.clone();
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        std::thread::spawn(move || {
            let tmp = std::env::temp_dir().join(format!("rx_shot_clip_{}.png", std::process::id()));
            let res = match snapshot.save_png(&tmp) {
                Ok(()) => {
                    let copied = copy_png_to_clipboard(&tmp);
                    let _ = std::fs::remove_file(&tmp);
                    Ok(copied)
                }
                Err(e) => Err(format!("Error al copiar: {e}")),
            };
            let _ = tx.send(BgResult::CopyDone { silent, res });
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn copy_current(&mut self) {
        self.start_copy_async(false);
    }

    fn undo(&mut self) {
        let Some(entry) = self.undo_stack.pop_back() else {
            return;
        };
        match entry {
            HistoryEntry::AddOp(op) => {
                if let Some(popped) = self.ops.pop() {
                    self.redo_stack.push(HistoryEntry::AddOp(popped));
                } else {
                    self.redo_stack.push(HistoryEntry::AddOp(op));
                }
            }
            HistoryEntry::EraseOp { index, op } => {
                let idx = index.min(self.ops.len());
                self.ops.insert(idx, op.clone());
                self.redo_stack
                    .push(HistoryEntry::EraseOp { index: idx, op });
            }
            HistoryEntry::ReplaceOp { index, prev } => {
                if index < self.ops.len() {
                    let cur = std::mem::replace(&mut self.ops[index], prev);
                    self.redo_stack
                        .push(HistoryEntry::ReplaceOp { index, prev: cur });
                } else {
                    self.redo_stack
                        .push(HistoryEntry::ReplaceOp { index, prev });
                }
            }
            HistoryEntry::ClearAll(prev_ops) => {
                let cur = std::mem::take(&mut self.ops);
                self.ops = prev_ops;
                self.redo_stack.push(HistoryEntry::ClearAll(cur));
            }
            HistoryEntry::Crop {
                prev_base,
                prev_ops,
            } => {
                if let Some(ref mut img) = self.image {
                    let cur_base = std::mem::replace(&mut img.base_pixmap, prev_base);
                    let cur_ops = std::mem::replace(&mut self.ops, prev_ops);
                    img.composited = img.base_pixmap.clone();
                    self.committed_pixmap = None;
                    self.redo_stack.push(HistoryEntry::Crop {
                        prev_base: cur_base,
                        prev_ops: cur_ops,
                    });
                }
            }
        }
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.committed_dirty = true;
        self.needs_recomposite = true;
        if let Some(img) = self.image.as_mut() {
            img.dirty = true;
        }
        self.set_status("Deshecho");
        self.auto_copy_if_enabled();
    }

    fn redo(&mut self) {
        let Some(entry) = self.redo_stack.pop() else {
            return;
        };
        match entry {
            HistoryEntry::AddOp(op) => {
                self.ops.push(op.clone());
                self.push_undo(HistoryEntry::AddOp(op));
            }
            HistoryEntry::EraseOp { index, op } => {
                if index < self.ops.len() {
                    let removed = self.ops.remove(index);
                    self.push_undo(HistoryEntry::EraseOp { index, op: removed });
                } else {
                    self.push_undo(HistoryEntry::EraseOp { index, op });
                }
            }
            HistoryEntry::ReplaceOp { index, prev } => {
                if index < self.ops.len() {
                    let cur = std::mem::replace(&mut self.ops[index], prev);
                    self.push_undo(HistoryEntry::ReplaceOp { index, prev: cur });
                } else {
                    self.push_undo(HistoryEntry::ReplaceOp { index, prev });
                }
            }
            HistoryEntry::ClearAll(next_ops) => {
                let prev = std::mem::take(&mut self.ops);
                self.ops = next_ops;
                self.push_undo(HistoryEntry::ClearAll(prev));
            }
            HistoryEntry::Crop {
                prev_base,
                prev_ops,
            } => {
                if let Some(ref mut img) = self.image {
                    let cur_base = std::mem::replace(&mut img.base_pixmap, prev_base);
                    let cur_ops = std::mem::replace(&mut self.ops, prev_ops);
                    img.composited = img.base_pixmap.clone();
                    self.committed_pixmap = None;
                    self.push_undo(HistoryEntry::Crop {
                        prev_base: cur_base,
                        prev_ops: cur_ops,
                    });
                }
            }
        }
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.committed_dirty = true;
        self.needs_recomposite = true;
        if let Some(img) = self.image.as_mut() {
            img.dirty = true;
        }
        self.set_status("Rehecho");
        self.auto_copy_if_enabled();
    }

    fn clear_all_annotations(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let prev = std::mem::take(&mut self.ops);
        self.push_undo(HistoryEntry::ClearAll(prev));
        self.redo_stack.clear();
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.committed_dirty = true;
        self.needs_recomposite = true;
        if let Some(img) = self.image.as_mut() {
            img.dirty = true;
        }
        self.set_status("Todas las revisiones borradas");
        self.auto_copy_if_enabled();
    }

    fn enter_crop_mode(&mut self) {
        if let Some(ref img) = self.image {
            self.crop_mode = true;
            self.ocr_mode = false;
            self.zoom_fit = true;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            self.top_popover = TopPopover::None;
            self.bottom_popover = BottomPopover::None;
            self.crop_rect = UiRect::new(
                0.0,
                0.0,
                img.base_pixmap.width() as f32,
                img.base_pixmap.height() as f32,
            );
            self.crop_drag = CropDrag::None;
        }
    }

    fn apply_crop(&mut self) {
        if !self.crop_mode {
            return;
        }
        if self.needs_recomposite {
            self.recomposite();
        }
        let Some(ref mut img) = self.image else {
            self.crop_mode = false;
            return;
        };
        let x = self.crop_rect.x.max(0.0).floor() as u32;
        let y = self.crop_rect.y.max(0.0).floor() as u32;
        let w = self.crop_rect.w.max(1.0).round() as u32;
        let h = self.crop_rect.h.max(1.0).round() as u32;
        if let Some(cropped) = crop_pixmap_rect(&img.composited, x, y, w, h) {
            let prev_base = std::mem::replace(&mut img.base_pixmap, cropped);
            img.composited = img.base_pixmap.clone();
            img.dirty = true;
            let prev_ops = std::mem::take(&mut self.ops);
            self.committed_pixmap = None;
            self.committed_dirty = false;
            self.image_gen = self.image_gen.wrapping_add(1);
            self.edit_rev = self.edit_rev.wrapping_add(1);
            self.push_undo(HistoryEntry::Crop {
                prev_base,
                prev_ops,
            });
            self.redo_stack.clear();
            self.set_status("Imagen recortada");
            self.auto_copy_if_enabled();
        }
        self.crop_mode = false;
    }

    fn toggle_ocr_mode(&mut self) {
        if self.image.is_none() {
            return;
        }
        self.ocr_mode = !self.ocr_mode;
        self.bottom_popover = BottomPopover::None;
        if self.ocr_mode {
            self.crop_mode = false;
            self.zoom_fit = true;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            if self.ocr_in_flight {
                return;
            }
            if self.needs_recomposite {
                self.recomposite();
            }
            if let Some(snapshot) = self.image.as_ref().map(|img| img.composited.clone()) {
                self.ocr_in_flight = true;
                self.ocr_error.clear();
                self.set_status("Reconociendo texto...");
                let gen = self.image_gen;
                let tx = self.bg_tx.clone();
                let waker = self.save_picker_waker.clone();
                std::thread::spawn(move || {
                    let res = ocr::run_ocr(&snapshot);
                    let _ = tx.send(BgResult::Ocr { gen, res });
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                });
            }
        }
    }

    fn quick_redact_ocr(&mut self) {
        let Some(ref ocr) = self.ocr_result else {
            return;
        };
        let mut to_add = Vec::new();
        for w in &ocr.words {
            let match_email = self.redact_emails && ocr::is_email(&w.text);
            let match_phone = self.redact_phones && ocr::is_phone_token(&w.text);
            let match_card = self.redact_cards && ocr::is_card_number(&w.text);
            let match_token = self.redact_tokens && ocr::is_secret_token(&w.text);
            if match_email || match_phone || match_card || match_token {
                to_add.push(AnnotationOp::Redact {
                    x: (w.x - 2.0).max(0.0),
                    y: (w.y - 2.0).max(0.0),
                    w: w.w + 4.0,
                    h: w.h + 4.0,
                });
            }
        }
        let count = to_add.len();
        if count > 0 {
            let prev = self.ops.clone();
            self.push_undo(HistoryEntry::ClearAll(prev));
            self.redo_stack.clear();
            self.ops.extend(to_add);
            self.edit_rev = self.edit_rev.wrapping_add(1);
            self.committed_dirty = true;
            self.needs_recomposite = true;
            if let Some(img) = self.image.as_mut() {
                img.dirty = true;
            }
            self.auto_copy_if_enabled();
            self.set_status_fmt(format_args!("{count} elementos tapados"));
        } else {
            self.set_status("No se encontraron correos ni teléfonos");
        }
    }

    fn remove_all_redactions(&mut self) {
        let had = self
            .ops
            .iter()
            .any(|op| matches!(op, AnnotationOp::Redact { .. }));
        if !had {
            return;
        }
        let prev = self.ops.clone();
        self.push_undo(HistoryEntry::ClearAll(prev));
        self.redo_stack.clear();
        self.ops
            .retain(|op| !matches!(op, AnnotationOp::Redact { .. }));
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.committed_dirty = true;
        self.needs_recomposite = true;
        if let Some(img) = self.image.as_mut() {
            img.dirty = true;
        }
        self.set_status("Marcas de tapar quitadas");
        self.auto_copy_if_enabled();
    }

    fn open_file_dialog(&mut self) {
        self.open_files.clear();
        self.open_modal = true;
        self.top_popover = TopPopover::None;
        self.open_scan_gen = self.open_scan_gen.wrapping_add(1);
        if self.open_scan_in_flight {
            return;
        }
        self.open_scan_in_flight = true;
        let gen = self.open_scan_gen;
        let mut dirs = vec![self.settings.screenshots_dir.clone()];
        if let Some(home) = std::env::var_os("HOME") {
            let pics = PathBuf::from(home).join("Pictures");
            if pics != self.settings.screenshots_dir {
                dirs.push(pics);
            }
        }
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        std::thread::spawn(move || {
            let mut files = Vec::new();
            for d in dirs {
                if let Ok(entries) = std::fs::read_dir(&d) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let is_img = p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                                matches!(
                                    e.to_ascii_lowercase().as_str(),
                                    "png" | "jpg" | "jpeg" | "webp" | "bmp"
                                )
                            });
                            if is_img {
                                files.push(p);
                            }
                        }
                    }
                }
            }
            files.sort();
            files.reverse();
            files.truncate(30);
            let _ = tx.send(BgResult::OpenFilesListed { gen, files });
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn apply_loaded_pixmap(&mut self, path: PathBuf, pm: Pixmap) {
        let comp = pm.clone();
        self.image = Some(LoadedImage {
            path,
            base_pixmap: pm,
            composited: comp,
            dirty: false,
        });
        self.ops.clear();
        self.active_op = None;
        self.drawing = false;
        self.erasing = false;
        self.committed_pixmap = None;
        self.committed_dirty = false;
        self.needs_recomposite = false;
        self.image_gen = self.image_gen.wrapping_add(1);
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.ocr_mode = false;
        self.ocr_result = None;
        self.crop_mode = false;
        self.zoom_fit = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.open_modal = false;
        self.set_status("Archivo abierto");
    }

    fn load_file_into_editor(&mut self, path: &Path) {
        let path = path.to_path_buf();
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        self.set_status("Abriendo imagen...");
        std::thread::spawn(move || {
            let res = load_image_any_format(&path);
            let _ = tx.send(BgResult::ImageLoaded { path, res });
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn print_current(&mut self) {
        if self.needs_recomposite {
            self.recomposite();
        }
        let target = match self.resolve_save_target() {
            Ok(p) => p,
            Err(e) => {
                self.set_status_fmt(format_args!("{e}"));
                return;
            }
        };
        let Some(ref img) = self.image else {
            return;
        };
        let snapshot = img.composited.clone();
        let tx = self.bg_tx.clone();
        let waker = self.save_picker_waker.clone();
        self.set_status("Enviando a la impresora...");
        std::thread::spawn(move || {
            let res = (|| -> Result<(), String> {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                snapshot
                    .save_png(&target)
                    .map_err(|e| format!("Error al guardar: {e}"))?;
                let out = Command::new("lp")
                    .arg(&target)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .output();
                match out {
                    Ok(o) if o.status.success() => Ok(()),
                    Ok(_) => Err("No hay impresora predeterminada (lp)".to_string()),
                    Err(_) => Err("Comando lp no disponible".to_string()),
                }
            })();
            let _ = tx.send(BgResult::PrintDone(res));
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn open_folder_in_fm(dir: &Path) {
        let _ = std::fs::create_dir_all(dir);
        let mut cmd = core_ui::applet_command("rx-fm");
        if cmd
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_err()
        {
            let _ = Command::new("xdg-open")
                .arg(dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }

    fn snap_to_ruler(&self, ix: f32, iy: f32, dx: f32, dy: f32, scale: f32) -> (f32, f32) {
        if !self.ruler_visible {
            return (ix, iy);
        }
        let sx = dx + ix * scale;
        let sy = dy + iy * scale;
        let cos = self.ruler_angle.cos();
        let sin = self.ruler_angle.sin();
        let vx = sx - self.ruler_cx;
        let vy = sy - self.ruler_cy;
        let along = vx * cos + vy * sin;
        let perp = -vx * sin + vy * cos;
        let half_h = 30.0;
        let half_w = 210.0;
        if along.abs() <= half_w + 18.0 {
            if (perp - (-half_h)).abs() <= 16.0 {
                let snapped_sx = self.ruler_cx + along * cos - (-half_h - 1.0) * sin;
                let snapped_sy = self.ruler_cy + along * sin + (-half_h - 1.0) * cos;
                return ((snapped_sx - dx) / scale, (snapped_sy - dy) / scale);
            }
            if (perp - half_h).abs() <= 16.0 {
                let snapped_sx = self.ruler_cx + along * cos - (half_h + 1.0) * sin;
                let snapped_sy = self.ruler_cy + along * sin + (half_h + 1.0) * cos;
                return ((snapped_sx - dx) / scale, (snapped_sy - dy) / scale);
            }
        }
        (ix, iy)
    }

    fn point_on_ruler_body(&self, sx: f32, sy: f32) -> bool {
        if !self.ruler_visible {
            return false;
        }
        let cos = self.ruler_angle.cos();
        let sin = self.ruler_angle.sin();
        let vx = sx - self.ruler_cx;
        let vy = sy - self.ruler_cy;
        let along = vx * cos + vy * sin;
        let perp = -vx * sin + vy * cos;
        along.abs() <= 210.0 && perp.abs() <= 30.0
    }

    fn draw_ruler(&self, canvas: &mut SurfaceCanvas, theme: &Theme) {
        let half_w = 210.0;
        let half_h = 30.0;
        let cos = self.ruler_angle.cos();
        let sin = self.ruler_angle.sin();
        let pt = |lx: f32, ly: f32| -> (f32, f32) {
            (
                self.ruler_cx + lx * cos - ly * sin,
                self.ruler_cy + lx * sin + ly * cos,
            )
        };
        let p0 = pt(-half_w, -half_h);
        let p1 = pt(half_w, -half_h);
        let p2 = pt(half_w, half_h);
        let p3 = pt(-half_w, half_h);

        let mut pb = PathBuilder::new();
        pb.move_to(p0.0, p0.1);
        pb.line_to(p1.0, p1.1);
        pb.line_to(p2.0, p2.1);
        pb.line_to(p3.0, p3.1);
        pb.close();
        if let Some(path) = pb.finish() {
            let mut fill = Paint::default();
            fill.set_color_rgba8(theme.bg_panel.r, theme.bg_panel.g, theme.bg_panel.b, 210);
            fill.anti_alias = true;
            canvas.pixmap_mut().fill_path(
                &path,
                &fill,
                FillRule::Winding,
                Transform::identity(),
                None,
            );

            let mut border = Paint::default();
            border.set_color_rgba8(theme.border.r, theme.border.g, theme.border.b, 240);
            border.anti_alias = true;
            let st = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            canvas
                .pixmap_mut()
                .stroke_path(&path, &border, &st, Transform::identity(), None);
        }

        let mut x = -half_w + 10.0;
        let mut idx = 0;
        while x <= half_w - 10.0 {
            let tick_len = if idx % 5 == 0 { 12.0 } else { 6.0 };
            let a = pt(x, -half_h);
            let b = pt(x, -half_h + tick_len);
            canvas.draw_line(a.0, a.1, b.0, b.1, 1.0, theme.text_secondary);
            x += 10.0;
            idx += 1;
        }
    }

    fn current_pen_color(&self) -> ColorRgba {
        PEN_COLORS[self.pen_color_idx]
    }

    fn current_hl_color(&self) -> ColorRgba {
        HIGHLIGHT_COLORS[self.hl_color_idx]
    }

    fn current_shape_fill(&self) -> Option<ColorRgba> {
        let idx = self.shape_fill_idx?;
        let c = PEN_COLORS[idx];
        let a = (self.shape_fill_opacity * 255.0).round().clamp(0.0, 255.0) as u8;
        if a == 0 {
            None
        } else {
            Some(ColorRgba::rgba(c.r, c.g, c.b, a))
        }
    }

    fn current_shape_stroke(&self) -> Option<ColorRgba> {
        let idx = self.shape_stroke_idx?;
        let c = PEN_COLORS[idx];
        let a = (self.shape_stroke_opacity * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        if a == 0 {
            None
        } else {
            Some(ColorRgba::rgba(c.r, c.g, c.b, a))
        }
    }
}

impl XdgAppHandler for SnippingApp {
    fn set_waker(&mut self, waker: core_ui::WakeHandle) {
        self.save_picker_waker = Some(waker);
    }

    fn poll_background(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = self.save_picker_rx.as_ref() {
            match rx.try_recv() {
                Ok(result) => {
                    self.save_picker_rx = None;
                    match result {
                        Ok(Some(path)) => {
                            if let Some(image) = self.image.as_mut() {
                                image.path = path;
                                image.dirty = false;
                            }
                            self.set_status("Captura guardada");
                        }
                        Ok(None) => self.set_status("Guardado cancelado"),
                        Err(error) => self.set_status(&error),
                    }
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.save_picker_rx = None;
                    self.set_status("El selector se cerró sin responder");
                    changed = true;
                }
            }
        }
        while let Ok(msg) = self.bg_rx.try_recv() {
            changed = true;
            match msg {
                BgResult::Ocr { gen, res } => {
                    self.ocr_in_flight = false;
                    if gen != self.image_gen || !self.ocr_mode {
                        continue;
                    }
                    match res {
                        Ok(ocr_res) => {
                            self.ocr_error.clear();
                            let cnt = ocr_res.words.len();
                            self.ocr_result = Some(ocr_res);
                            self.set_status_fmt(format_args!("{cnt} palabras detectadas"));
                        }
                        Err(e) => {
                            self.ocr_result = None;
                            self.ocr_error = InlineStr::from_str_truncate(&e);
                            self.set_status_fmt(format_args!("{e}"));
                        }
                    }
                }
                BgResult::Qr { gen, res } => {
                    self.qr_in_flight = false;
                    if gen != self.image_gen {
                        continue;
                    }
                    match res {
                        Ok(Some(payload)) => {
                            self.set_status_fmt(format_args!("QR copiado: {payload}"));
                        }
                        Ok(None) => self.set_status("No se detectó ningún código QR"),
                        Err(e) => self.set_status_fmt(format_args!("{e}")),
                    }
                }
                BgResult::SaveDone { gen, rev, res } => match res {
                    Ok(path) => {
                        if gen == self.image_gen {
                            if let Some(img) = self.image.as_mut() {
                                img.path = path;
                                if rev == self.edit_rev {
                                    img.dirty = false;
                                }
                            }
                        }
                        self.set_status("Guardado en PNG");
                    }
                    Err(e) => self.set_status_fmt(format_args!("{e}")),
                },
                BgResult::CopyDone { silent, res } => {
                    self.copy_in_flight = false;
                    if self.copy_pending {
                        let next_silent = self.copy_pending_silent;
                        self.copy_pending = false;
                        self.copy_pending_silent = true;
                        self.start_copy_async(next_silent);
                    } else if !silent {
                        match res {
                            Ok(true) => self.set_status("Copiado al portapapeles"),
                            Ok(false) => {
                                self.set_status("No se pudo copiar la imagen al portapapeles")
                            }
                            Err(e) => self.set_status_fmt(format_args!("{e}")),
                        }
                    }
                }
                BgResult::ShareDone(res) => match res {
                    Ok(()) => self.set_status("Captura preparada para la aplicación elegida"),
                    Err(e) => self.set_status_fmt(format_args!("{e}")),
                },
                BgResult::PrintDone(res) => match res {
                    Ok(()) => self.set_status("Enviado a imprimir"),
                    Err(e) => self.set_status_fmt(format_args!("{e}")),
                },
                BgResult::OpenFilesListed { gen, files } => {
                    self.open_scan_in_flight = false;
                    if gen == self.open_scan_gen && self.open_modal {
                        self.open_files = files;
                    }
                }
                BgResult::ImageLoaded { path, res } => match res {
                    Ok(pm) => self.apply_loaded_pixmap(path, pm),
                    Err(e) => self.set_status_fmt(format_args!("{e}")),
                },
            }
        }
        changed
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        base_theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let picker_input = InputState::new();
        let input = if self.save_picker_rx.is_some() {
            &picker_input
        } else {
            input
        };
        let theme = resolve_theme(base_theme, self.settings.theme_pref);
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let (px, py) = input.pointer_pos;
        let has_popover =
            self.top_popover != TopPopover::None || self.bottom_popover != BottomPopover::None;
        if has_popover
            && input.pointer_just_pressed
            && py >= 48.0
            && py < h - 100.0
            && !self.popover_contains(w, h, px, py)
        {
            self.top_popover = TopPopover::None;
            self.bottom_popover = BottomPopover::None;
            self.dismissing_popover = true;
        }
        let consume_pointer = self.dismissing_popover;
        if input.pointer_just_released {
            self.dismissing_popover = false;
        }
        let dismissed_input = InputState {
            pointer_pos: (-1.0, -1.0),
            ..InputState::new()
        };
        let input = if consume_pointer {
            &dismissed_input
        } else {
            input
        };

        if self.close_approved {
            return false;
        }
        if input.key_escape {
            if self.pending_action.is_some() {
                self.pending_action = None;
            } else if self.open_modal {
                self.open_modal = false;
            } else if self.crop_mode {
                self.crop_mode = false;
            } else if self.top_popover != TopPopover::None
                || self.bottom_popover != BottomPopover::None
            {
                self.top_popover = TopPopover::None;
                self.bottom_popover = BottomPopover::None;
            } else if self.view_mode == ViewMode::Settings {
                self.view_mode = ViewMode::Workspace;
            } else {
                if self.request_action(PendingAction::Window(WindowAction::Exit)) {
                    return false;
                }
            }
        }

        let shortcut = if self.open_modal || self.pending_action.is_some() {
            ""
        } else {
            input.captured_shortcut.as_str()
        };
        match shortcut {
            "Control+Q" => {
                if self.request_action(PendingAction::Window(WindowAction::Exit)) {
                    return false;
                }
            }
            "Control+N" => {
                if self.start_new_capture() {
                    return false;
                }
            }
            "Control+Z" => self.undo(),
            "Control+Y" | "Control+Shift+Z" => self.redo(),
            "Control+S" => self.save_current_async(),
            "Control+Shift+S" if self.image.is_some() => self.save_as_with_file_manager(),
            "Control+C" => self.copy_current(),
            "Control+R" if self.image.is_some() => {
                self.ruler_visible = !self.ruler_visible;
                if self.ruler_visible {
                    self.ruler_cx = w * 0.5;
                    self.ruler_cy = h * 0.5;
                }
            }
            "Control+O" => self.open_file_dialog(),
            "Control+P" if self.image.is_some() => self.print_current(),
            "Control+T" if self.image.is_some() => self.pin_current(),
            "Control+0" if self.image.is_some() => {
                self.zoom_fit = false;
                self.zoom_factor = 1.0;
                self.pan_x = 0.0;
                self.pan_y = 0.0;
            }
            "Control+1" if self.image.is_some() => {
                self.zoom_fit = true;
                self.pan_x = 0.0;
                self.pan_y = 0.0;
            }
            "Control++" | "Control+=" if self.image.is_some() => {
                self.change_zoom(1.25);
            }
            "Control+-" if self.image.is_some() => {
                self.change_zoom(1.0 / 1.25);
            }
            _ => {}
        }

        if self.crop_mode && input.key_enter {
            self.apply_crop();
        }
        if !self.open_modal
            && self.pending_action.is_none()
            && (input.key_delete || input.key_backspace)
        {
            if let Some(idx) = self.selected_op.take() {
                if idx < self.ops.len() {
                    let removed = self.ops.remove(idx);
                    self.push_undo(HistoryEntry::EraseOp {
                        index: idx,
                        op: removed,
                    });
                    self.redo_stack.clear();
                    self.edit_rev = self.edit_rev.wrapping_add(1);
                    self.committed_dirty = true;
                    self.needs_recomposite = true;
                    if let Some(img) = self.image.as_mut() {
                        img.dirty = true;
                    }
                    self.auto_copy_if_enabled();
                }
            }
        }

        let modal_input = input;
        let neutral_input = InputState {
            pointer_pos: (-1.0, -1.0),
            ..InputState::new()
        };
        let input = if self.open_modal || self.pending_action.is_some() {
            &neutral_input
        } else {
            input
        };
        canvas.clear_window(theme.bg_window);

        if input.pointer_just_pressed {
            if let Some(edge) = self.hit_test_csd_edge(px, py, w, h) {
                self.pending_window_cmd = Some(WindowCommand::StartResize(edge));
            }
        }
        self.render_csd_titlebar(canvas, text, modal_input, &theme, w);
        let csd_h = self.csd_h();

        if self.view_mode == ViewMode::Settings {
            self.render_settings_view(canvas, text, input, &theme, bump);
            if self.pending_action.is_some() {
                self.render_save_confirmation(canvas, text, modal_input, &theme);
            }
            if self.client_decorations && !self.is_maximized {
                core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, theme.border);
            }
            return !self.close_approved;
        }

        let top_bar = UiRect::new(0.0, csd_h, w, 48.0);
        canvas.fill_rect(top_bar, theme.bg_panel);
        canvas.fill_rect(UiRect::new(0.0, csd_h + 47.0, w, 1.0), theme.border);

        if self.crop_mode {
            let apply_r = UiRect::new(w * 0.5 - 98.0, csd_h + 8.0, 92.0, 32.0);
            let cancel_r = UiRect::new(w * 0.5 + 6.0, csd_h + 8.0, 96.0, 32.0);
            let a_hov = apply_r.contains(px, py);
            let c_hov = cancel_r.contains(px, py);
            if a_hov {
                canvas.fill_rounded_rect(apply_r, 6.0, theme.bg_hover);
            }
            if c_hov {
                canvas.fill_rounded_rect(cancel_r, 6.0, theme.bg_hover);
            }
            draw_icon(
                canvas,
                ShotIcon::Check,
                UiRect::new(apply_r.x + 8.0, apply_r.y + 6.0, 20.0, 20.0),
                theme.accent,
                theme.accent,
            );
            canvas.draw_text(
                text,
                "Aplicar",
                UiRect::new(apply_r.x + 32.0, apply_r.y + 6.0, 56.0, 20.0),
                theme.text_primary,
                13.0,
            );
            draw_icon(
                canvas,
                ShotIcon::Close,
                UiRect::new(cancel_r.x + 8.0, cancel_r.y + 6.0, 20.0, 20.0),
                theme.text_primary,
                theme.accent,
            );
            canvas.draw_text(
                text,
                "Cancelar",
                UiRect::new(cancel_r.x + 32.0, cancel_r.y + 6.0, 62.0, 20.0),
                theme.text_primary,
                13.0,
            );
            if a_hov && input.pointer_just_released {
                self.apply_crop();
            } else if c_hov && input.pointer_just_released {
                self.crop_mode = false;
            }
        } else {
            self.render_top_toolbar(canvas, text, input, &theme, w);
        }

        let mut content_y = 48.0 + csd_h;
        if self.image.is_some()
            && self.settings.auto_save_screenshots
            && !self.settings.banner_dismissed
            && !self.crop_mode
        {
            let banner_h = 66.0;
            let banner_r = UiRect::new(10.0, content_y + 8.0, (w - 20.0).max(100.0), banner_h);
            RectWidget::rounded_bordered(banner_r, theme.bg_panel, theme.border, 8.0)
                .draw(canvas, &theme);
            draw_icon(
                canvas,
                ShotIcon::InfoCircle,
                UiRect::new(banner_r.x + 12.0, banner_r.y + 12.0, 20.0, 20.0),
                theme.accent,
                theme.accent,
            );
            canvas.draw_text(
                text,
                "Las capturas de pantalla se guardan automáticamente en la carpeta Capturas de pantalla",
                UiRect::new(banner_r.x + 42.0, banner_r.y + 8.0, banner_r.w - 80.0, 20.0),
                theme.text_primary,
                12.5,
            );
            let link_r = UiRect::new(banner_r.x + 42.0, banner_r.y + 34.0, 290.0, 22.0);
            canvas.draw_text(
                text,
                "Abrir configuración de Herramienta Recortes",
                link_r,
                theme.accent,
                12.0,
            );
            if link_r.contains(px, py) && input.pointer_just_released {
                self.view_mode = ViewMode::Settings;
            }
            let close_b = UiRect::new(
                banner_r.x + banner_r.w - 32.0,
                banner_r.y + 10.0,
                24.0,
                24.0,
            );
            if close_b.contains(px, py) {
                canvas.fill_rounded_rect(close_b, 4.0, theme.bg_hover);
                if input.pointer_just_released {
                    self.settings.banner_dismissed = true;
                    self.settings.save();
                }
            }
            draw_icon(
                canvas,
                ShotIcon::Close,
                close_b.inset(4.0),
                theme.text_secondary,
                theme.accent,
            );
            content_y += banner_h + 14.0;
        }

        let bottom_reserve = if self.image.is_some() && !self.crop_mode {
            54.0
        } else {
            22.0
        };
        let view_r = UiRect::new(
            0.0,
            content_y,
            w,
            (h - content_y - bottom_reserve).max(80.0),
        );

        if self.image.is_some() {
            self.render_canvas_viewport(canvas, text, input, &theme, view_r);
        } else {
            self.render_empty_state(canvas, text, &theme, view_r);
        }

        if self.image.is_some() && !self.crop_mode {
            self.render_bottom_toolbar(canvas, text, input, &theme, w, h, bump);
        }

        self.render_top_popovers(canvas, text, input, &theme, w, bump);
        if self.image.is_some() && !self.crop_mode {
            self.render_bottom_popovers(canvas, text, input, &theme, w, h, bump);
        }

        if self.open_modal {
            self.render_open_modal(
                canvas,
                text,
                if self.pending_action.is_some() {
                    &neutral_input
                } else {
                    modal_input
                },
                &theme,
                bump,
                w,
                h,
            );
        }
        if self.pending_action.is_some() {
            self.render_save_confirmation(canvas, text, modal_input, &theme);
        }

        if self.image.is_none() || !self.status_msg.as_str().is_empty() {
            let st_r = if self.image.is_none() {
                UiRect::new(12.0, h - 22.0, w - 24.0, 18.0)
            } else {
                UiRect::new(12.0, h - 31.0, ((w - 336.0) * 0.5 - 20.0).max(0.0), 18.0)
            };
            canvas.draw_text(
                text,
                self.status_msg.as_str(),
                st_r,
                theme.text_secondary,
                11.0,
            );
        }

        if self.client_decorations && !self.is_maximized {
            core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, theme.border);
        }

        true
    }
}

impl SnippingApp {
    fn render_save_confirmation(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.fill_rect(UiRect::new(0.0, 0.0, w, h), ColorRgba::rgba(0, 0, 0, 130));
        let r = UiRect::new((w - 440.0) * 0.5, (h - 154.0) * 0.5, 440.0, 154.0);
        RectWidget::rounded_bordered(r, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);
        canvas.draw_text(
            text,
            "¿Guardar los cambios de la captura?",
            UiRect::new(r.x + 18.0, r.y + 16.0, r.w - 36.0, 26.0),
            theme.text_primary,
            16.0,
        );
        canvas.draw_text(
            text,
            self.status_msg.as_str(),
            UiRect::new(r.x + 18.0, r.y + 52.0, r.w - 36.0, 24.0),
            theme.text_secondary,
            11.0,
        );
        let mut choice = None;
        for (i, label) in ["Guardar", "Descartar", "Cancelar"].iter().enumerate() {
            if (ButtonWidget {
                rect: UiRect::new(r.x + 18.0 + i as f32 * 136.0, r.y + 100.0, 128.0, 34.0),
                label,
                variant: if i == 0 {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Normal
                },
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                choice = Some(i);
            }
        }
        match choice {
            Some(0) => match self.save_current_to_disk() {
                Ok(_) => {
                    if let Some(action) = self.pending_action.take() {
                        self.perform_action(action);
                    }
                }
                Err(e) => self.set_status(&e),
            },
            Some(1) => {
                if let Some(action) = self.pending_action.take() {
                    self.perform_action(action);
                }
            }
            Some(2) => self.pending_action = None,
            _ => {}
        }
    }

    fn render_empty_state(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        view_r: UiRect,
    ) {
        let cx = view_r.x + view_r.w * 0.5;
        let cy = view_r.y + view_r.h * 0.45;
        let card = UiRect::new(cx - 210.0, cy - 64.0, 420.0, 128.0);
        RectWidget::rounded_bordered(card, theme.bg_panel, theme.border, 12.0).draw(canvas, theme);
        draw_icon(
            canvas,
            ShotIcon::Camera,
            UiRect::new(cx - 20.0, card.y + 18.0, 40.0, 40.0),
            theme.accent,
            theme.accent,
        );
        canvas.draw_text_aligned(
            text,
            "Presiona + Nuevo (Ctrl+N) para capturar",
            UiRect::new(card.x + 16.0, card.y + 68.0, card.w - 32.0, 22.0),
            theme.text_primary,
            14.5,
            18.0,
            TextAlign::Center,
        );
        canvas.draw_text_aligned(
            text,
            "O abre una imagen desde ··· > Abrir archivo (Ctrl+O)",
            UiRect::new(card.x + 16.0, card.y + 92.0, card.w - 32.0, 18.0),
            theme.text_secondary,
            12.0,
            16.0,
            TextAlign::Center,
        );
    }

    fn render_top_toolbar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        w: f32,
    ) {
        let (px, py) = input.pointer_pos;
        let mut x = 10.0;
        let y = 8.0 + self.csd_h();
        let bh = 32.0;

        let new_r = UiRect::new(x, y, 86.0, bh);
        let new_hov = new_r.contains(px, py);
        RectWidget::rounded_bordered(
            new_r,
            if new_hov {
                theme.bg_hover
            } else {
                theme.bg_window
            },
            theme.border,
            6.0,
        )
        .draw(canvas, theme);
        draw_icon(
            canvas,
            ShotIcon::Plus,
            UiRect::new(new_r.x + 8.0, new_r.y + 7.0, 18.0, 18.0),
            theme.accent,
            theme.accent,
        );
        canvas.draw_text(
            text,
            "Nuevo",
            UiRect::new(new_r.x + 30.0, new_r.y + 6.0, 52.0, 20.0),
            theme.text_primary,
            13.0,
        );
        if new_hov && input.pointer_just_released {
            let _ = self.start_new_capture();
        }
        x += 94.0;

        let seg_r = UiRect::new(x, y, 74.0, bh);
        RectWidget::rounded_bordered(seg_r, theme.bg_window, theme.border, 6.0).draw(canvas, theme);
        let p_r = UiRect::new(seg_r.x + 2.0, seg_r.y + 2.0, 34.0, bh - 4.0);
        let v_r = UiRect::new(seg_r.x + 38.0, seg_r.y + 2.0, 34.0, bh - 4.0);
        if self.kind == CaptureKind::Photo {
            canvas.fill_rounded_rect(p_r, 4.0, theme.bg_panel);
            canvas.fill_rounded_rect(
                UiRect::new(p_r.x + 8.0, p_r.y + p_r.h - 3.0, 18.0, 2.5),
                1.0,
                theme.accent,
            );
        } else {
            canvas.fill_rounded_rect(v_r, 4.0, theme.bg_panel);
            canvas.fill_rounded_rect(
                UiRect::new(v_r.x + 8.0, v_r.y + v_r.h - 3.0, 18.0, 2.5),
                1.0,
                theme.accent,
            );
        }
        draw_icon(
            canvas,
            ShotIcon::Camera,
            p_r.inset(0.0),
            if self.kind == CaptureKind::Photo {
                theme.text_primary
            } else {
                theme.text_secondary
            },
            theme.accent,
        );
        draw_icon(
            canvas,
            ShotIcon::Video,
            v_r.inset(0.0),
            if self.kind == CaptureKind::Video {
                theme.text_primary
            } else {
                theme.text_secondary
            },
            theme.accent,
        );
        if p_r.contains(px, py) && input.pointer_just_released {
            self.kind = CaptureKind::Photo;
            self.settings.last_kind = CaptureKind::Photo;
            self.settings.save();
        } else if v_r.contains(px, py) && input.pointer_just_released {
            self.kind = CaptureKind::Video;
            if matches!(self.mode, CaptureMode::Fullscreen | CaptureMode::Freeform) {
                self.mode = CaptureMode::Rectangle;
            }
            self.settings.last_kind = CaptureKind::Video;
            self.settings.last_mode = self.mode;
            self.settings.save();
        }
        x += 82.0;

        let mode_r = UiRect::new(x, y, 48.0, bh);
        if self.top_popover == TopPopover::ModeMenu {
            canvas.fill_rounded_rect(mode_r, 6.0, theme.bg_active);
        } else if mode_r.contains(px, py) {
            canvas.fill_rounded_rect(mode_r, 6.0, theme.bg_hover);
        }
        let m_icon = match self.mode {
            CaptureMode::Rectangle => ShotIcon::ModeRect,
            CaptureMode::Window => ShotIcon::ModeWindow,
            CaptureMode::Fullscreen => ShotIcon::ModeFullscreen,
            CaptureMode::Freeform => ShotIcon::ModeFreeform,
        };
        draw_icon(
            canvas,
            m_icon,
            UiRect::new(mode_r.x + 2.0, mode_r.y + 2.0, 28.0, 28.0),
            theme.text_primary,
            theme.accent,
        );
        draw_icon(
            canvas,
            ShotIcon::ChevronDown,
            UiRect::new(mode_r.x + 28.0, mode_r.y + 10.0, 12.0, 12.0),
            theme.text_secondary,
            theme.accent,
        );
        if mode_r.contains(px, py) && input.pointer_just_released {
            self.top_popover = if self.top_popover == TopPopover::ModeMenu {
                TopPopover::None
            } else {
                TopPopover::ModeMenu
            };
        }
        x += 54.0;

        let delay_label = self.delay.label();
        let delay_w = match self.delay {
            DelaySecs::Zero => 116.0,
            DelaySecs::Three | DelaySecs::Five => 176.0,
            DelaySecs::Ten => 184.0,
        };
        let delay_r = UiRect::new(x, y, delay_w, bh);
        if self.top_popover == TopPopover::DelayMenu {
            canvas.fill_rounded_rect(delay_r, 6.0, theme.bg_active);
        } else if delay_r.contains(px, py) {
            canvas.fill_rounded_rect(delay_r, 6.0, theme.bg_hover);
        }
        let d_icon = if self.delay == DelaySecs::Zero {
            ShotIcon::ClockNone
        } else {
            ShotIcon::ClockDelay
        };
        draw_icon(
            canvas,
            d_icon,
            UiRect::new(delay_r.x + 5.0, delay_r.y + 4.0, 24.0, 24.0),
            theme.text_primary,
            theme.accent,
        );
        canvas.draw_text(
            text,
            delay_label,
            UiRect::new(delay_r.x + 33.0, delay_r.y + 7.0, delay_r.w - 50.0, 18.0),
            theme.text_primary,
            12.0,
        );
        draw_icon(
            canvas,
            ShotIcon::ChevronDown,
            UiRect::new(delay_r.x + delay_r.w - 17.0, delay_r.y + 10.5, 11.0, 11.0),
            theme.text_secondary,
            theme.accent,
        );
        if delay_r.contains(px, py) && input.pointer_just_released {
            self.top_popover = if self.top_popover == TopPopover::DelayMenu {
                TopPopover::None
            } else {
                TopPopover::DelayMenu
            };
        }

        let more_r = UiRect::new(w - 42.0, y, 32.0, bh);
        if self.top_popover == TopPopover::MoreMenu || self.top_popover == TopPopover::ZoomSubmenu {
            canvas.fill_rounded_rect(more_r, 6.0, theme.bg_active);
        } else if more_r.contains(px, py) {
            canvas.fill_rounded_rect(more_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::MoreDots,
            more_r.inset(7.0),
            theme.text_primary,
            theme.accent,
        );
        if more_r.contains(px, py) && input.pointer_just_released {
            self.top_popover = if matches!(
                self.top_popover,
                TopPopover::MoreMenu | TopPopover::ZoomSubmenu
            ) {
                TopPopover::None
            } else {
                TopPopover::MoreMenu
            };
        }

        let has_image = self.image.is_some();
        let right_fg = if has_image {
            theme.text_primary
        } else {
            theme.text_secondary
        };

        let share_r = UiRect::new(more_r.x - 42.0, y, 32.0, bh);
        let copy_r = UiRect::new(share_r.x - 36.0, y, 32.0, bh);
        let save_r = UiRect::new(copy_r.x - 36.0, y, 32.0, bh);
        let save_as_r = UiRect::new(save_r.x - 126.0, y, 120.0, bh);
        let paint_r = UiRect::new(save_as_r.x - 118.0, y, 110.0, bh);

        if has_image && save_as_r.contains(px, py) {
            canvas.fill_rounded_rect(save_as_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::Save,
            UiRect::new(save_as_r.x + 2.0, y + 3.0, 24.0, 24.0),
            right_fg,
            theme.accent,
        );
        canvas.draw_text(
            text,
            "Guardar como…",
            UiRect::new(save_as_r.x + 28.0, y + 7.0, 92.0, 18.0),
            right_fg,
            12.0,
        );
        if has_image && save_as_r.contains(px, py) && input.pointer_just_released {
            self.save_as_with_file_manager();
        }

        // Separator between Share and More (`···`)
        canvas.fill_rect(
            UiRect::new(more_r.x - 6.0, y + 6.0, 1.0, 20.0),
            theme.border,
        );

        // Placeholder for the future Paint app (reuses ArenaDE's `paint` icon; no-op for now).
        if paint_r.x > delay_r.x + delay_r.w + 8.0 {
            if has_image && paint_r.contains(px, py) {
                canvas.fill_rounded_rect(paint_r, 6.0, theme.bg_hover);
            }
            let paint_icon_r = UiRect::new(paint_r.x + 4.0, paint_r.y + 4.0, 24.0, 24.0);
            if !self
                .icon_cache
                .draw_icon(canvas, "paint", paint_icon_r, right_fg)
            {
                draw_icon(
                    canvas,
                    ShotIcon::PaintPalette,
                    paint_icon_r,
                    right_fg,
                    theme.accent,
                );
            }
            canvas.draw_text(
                text,
                "Editar en...",
                UiRect::new(paint_r.x + 34.0, paint_r.y + 7.0, 66.0, 18.0),
                right_fg,
                12.5,
            );
        }

        for (r, ic, active) in [
            (save_r, ShotIcon::Save, false),
            (copy_r, ShotIcon::Copy, false),
            (
                share_r,
                ShotIcon::Share,
                has_image && self.top_popover == TopPopover::Share,
            ),
        ] {
            if active {
                canvas.fill_rounded_rect(r, 6.0, theme.bg_active);
            } else if has_image && r.contains(px, py) {
                canvas.fill_rounded_rect(r, 6.0, theme.bg_hover);
            }
            draw_icon(canvas, ic, r.inset(2.0), right_fg, theme.accent);
        }

        if has_image {
            if save_r.contains(px, py) && input.pointer_just_released {
                self.save_current_async();
            } else if copy_r.contains(px, py) && input.pointer_just_released {
                self.copy_current();
            } else if share_r.contains(px, py) && input.pointer_just_released {
                self.top_popover = if self.top_popover == TopPopover::Share {
                    TopPopover::None
                } else {
                    TopPopover::Share
                };
            }
        }
    }

    fn render_top_popovers(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        w: f32,
        bump: &Bump,
    ) {
        let (px, py) = input.pointer_pos;
        match self.top_popover {
            TopPopover::None => {}
            TopPopover::ModeMenu => {
                let modes: &[CaptureMode] = if self.kind == CaptureKind::Video {
                    &[CaptureMode::Rectangle, CaptureMode::Window]
                } else {
                    &[
                        CaptureMode::Rectangle,
                        CaptureMode::Window,
                        CaptureMode::Fullscreen,
                        CaptureMode::Freeform,
                    ]
                };
                let mr = UiRect::new(
                    186.0,
                    self.top_popover_y(),
                    178.0,
                    modes.len() as f32 * 34.0 + 8.0,
                );
                canvas.draw_drop_shadow(mr, 6.0, 5.0, 45);
                RectWidget::rounded_bordered(mr, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);
                for (i, &m) in modes.iter().enumerate() {
                    let ir =
                        UiRect::new(mr.x + 4.0, mr.y + 4.0 + i as f32 * 34.0, mr.w - 8.0, 32.0);
                    let hov = ir.contains(px, py);
                    if m == self.mode || hov {
                        canvas.fill_rounded_rect(
                            ir,
                            5.0,
                            if m == self.mode {
                                theme.bg_active
                            } else {
                                theme.bg_hover
                            },
                        );
                    }
                    if m == self.mode {
                        canvas.fill_rounded_rect(
                            UiRect::new(ir.x + 2.0, ir.y + 5.0, 3.0, 16.0),
                            1.5,
                            theme.accent,
                        );
                    }
                    let ic = match m {
                        CaptureMode::Rectangle => ShotIcon::ModeRect,
                        CaptureMode::Window => ShotIcon::ModeWindow,
                        CaptureMode::Fullscreen => ShotIcon::ModeFullscreen,
                        CaptureMode::Freeform => ShotIcon::ModeFreeform,
                    };
                    draw_icon(
                        canvas,
                        ic,
                        UiRect::new(ir.x + 7.0, ir.y + 4.0, 24.0, 24.0),
                        theme.text_primary,
                        theme.accent,
                    );
                    canvas.draw_text(
                        text,
                        m.label(),
                        UiRect::new(ir.x + 36.0, ir.y + 7.0, ir.w - 42.0, 18.0),
                        theme.text_primary,
                        12.0,
                    );
                    if hov && input.pointer_just_released {
                        self.mode = m;
                        self.settings.last_mode = m;
                        self.settings.save();
                        self.top_popover = TopPopover::None;
                    }
                }
            }
            TopPopover::DelayMenu => {
                let delays = [
                    DelaySecs::Zero,
                    DelaySecs::Three,
                    DelaySecs::Five,
                    DelaySecs::Ten,
                ];
                let dr = UiRect::new(
                    240.0,
                    self.top_popover_y(),
                    196.0,
                    delays.len() as f32 * 34.0 + 8.0,
                );
                canvas.draw_drop_shadow(dr, 6.0, 5.0, 45);
                RectWidget::rounded_bordered(dr, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);
                for (i, &d) in delays.iter().enumerate() {
                    let ir =
                        UiRect::new(dr.x + 4.0, dr.y + 4.0 + i as f32 * 34.0, dr.w - 8.0, 32.0);
                    let hov = ir.contains(px, py);
                    if d == self.delay || hov {
                        canvas.fill_rounded_rect(
                            ir,
                            5.0,
                            if d == self.delay {
                                theme.bg_active
                            } else {
                                theme.bg_hover
                            },
                        );
                    }
                    if d == self.delay {
                        canvas.fill_rounded_rect(
                            UiRect::new(ir.x + 2.0, ir.y + 5.0, 3.0, 16.0),
                            1.5,
                            theme.accent,
                        );
                    }
                    let ic = if d == DelaySecs::Zero {
                        ShotIcon::ClockNone
                    } else {
                        ShotIcon::ClockDelay
                    };
                    draw_icon(
                        canvas,
                        ic,
                        UiRect::new(ir.x + 7.0, ir.y + 4.0, 24.0, 24.0),
                        theme.text_primary,
                        theme.accent,
                    );
                    canvas.draw_text(
                        text,
                        d.label(),
                        UiRect::new(ir.x + 36.0, ir.y + 7.0, ir.w - 42.0, 18.0),
                        theme.text_primary,
                        12.0,
                    );
                    if hov && input.pointer_just_released {
                        self.delay = d;
                        self.top_popover = TopPopover::None;
                    }
                }
            }
            TopPopover::Share => {
                let sr = UiRect::new((w - 310.0).max(8.0), self.top_popover_y(), 300.0, 276.0);
                canvas.draw_drop_shadow(sr, 10.0, 10.0, 100);
                RectWidget::rounded_bordered(sr, theme.bg_panel, theme.border, 10.0)
                    .draw(canvas, theme);
                canvas.draw_text(
                    text,
                    "Compartir captura",
                    UiRect::new(sr.x + 14.0, sr.y + 10.0, 200.0, 20.0),
                    theme.text_primary,
                    13.5,
                );
                if let Some(ref img) = self.image {
                    let thumb_r = UiRect::new(sr.x + 14.0, sr.y + 36.0, 44.0, 44.0);
                    RectWidget::rounded_bordered(thumb_r, theme.bg_window, theme.border, 6.0)
                        .draw(canvas, theme);
                    let iw = img.composited.width().max(1) as f32;
                    let ih = img.composited.height().max(1) as f32;
                    let s = (40.0 / iw).min(40.0 / ih);
                    let tx = thumb_r.x + (44.0 - iw * s) * 0.5;
                    let ty = thumb_r.y + (44.0 - ih * s) * 0.5;
                    canvas.pixmap_mut().draw_pixmap(
                        0,
                        0,
                        img.composited.as_ref(),
                        &PixmapPaint::default(),
                        Transform::from_scale(s, s).post_translate(tx, ty),
                        None,
                    );
                    let fname = img
                        .path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("captura.png");
                    canvas.draw_text(
                        text,
                        fname,
                        UiRect::new(sr.x + 66.0, sr.y + 38.0, sr.w - 80.0, 18.0),
                        theme.text_primary,
                        12.5,
                    );
                    let dims = CycleArena::alloc_fmt(
                        bump,
                        format_args!(
                            "{}×{} px • PNG",
                            img.composited.width(),
                            img.composited.height()
                        ),
                    );
                    canvas.draw_text(
                        text,
                        dims,
                        UiRect::new(sr.x + 66.0, sr.y + 58.0, sr.w - 80.0, 16.0),
                        theme.text_secondary,
                        11.5,
                    );
                }
                let b1 = UiRect::new(sr.x + 14.0, sr.y + 90.0, sr.w - 28.0, 32.0);
                let b2 = UiRect::new(sr.x + 14.0, sr.y + 126.0, sr.w - 28.0, 32.0);
                let b3 = UiRect::new(sr.x + 14.0, sr.y + 162.0, sr.w - 28.0, 32.0);
                let half_w = (sr.w - 34.0) * 0.5;
                let b4 = UiRect::new(sr.x + 14.0, sr.y + 198.0, half_w, 32.0);
                let b5 = UiRect::new(sr.x + 20.0 + half_w, sr.y + 198.0, half_w, 32.0);
                let b6 = UiRect::new(sr.x + 14.0, sr.y + 234.0, sr.w - 28.0, 30.0);
                if (ButtonWidget {
                    rect: b1,
                    label: "Compartir con otra aplicación…",
                    variant: ButtonVariant::Normal,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    self.share_current();
                    self.top_popover = TopPopover::None;
                }
                if (ButtonWidget {
                    rect: b2,
                    label: "Copiar ruta del archivo",
                    variant: ButtonVariant::Normal,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    if let Ok(p) = self.save_current_to_disk() {
                        ocr::copy_text_to_clipboard(&p.to_string_lossy());
                        self.set_status("Ruta copiada al portapapeles");
                    }
                    self.top_popover = TopPopover::None;
                }
                if (ButtonWidget {
                    rect: b3,
                    label: "Abrir en Visor de imágenes",
                    variant: ButtonVariant::Accent,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    if let Ok(p) = self.save_current_to_disk() {
                        let _ = core_ui::applet_command("rx-image").arg(&p).spawn();
                    }
                    self.top_popover = TopPopover::None;
                }
                if (ButtonWidget {
                    rect: b4,
                    label: "Abrir carpeta",
                    variant: ButtonVariant::Normal,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    Self::open_folder_in_fm(&self.settings.screenshots_dir);
                    self.top_popover = TopPopover::None;
                }
                if (ButtonWidget {
                    rect: b5,
                    label: "Copiar imagen al portapapeles",
                    variant: ButtonVariant::Normal,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    self.copy_current();
                    self.top_popover = TopPopover::None;
                }
                if (ButtonWidget {
                    rect: b6,
                    label: "Imprimir captura",
                    variant: ButtonVariant::Normal,
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    self.print_current();
                    self.top_popover = TopPopover::None;
                }
            }
            TopPopover::MoreMenu | TopPopover::ZoomSubmenu => {
                let mr = UiRect::new((w - 286.0).max(8.0), self.top_popover_y(), 278.0, 280.0);
                canvas.draw_drop_shadow(mr, 6.0, 5.0, 45);
                RectWidget::rounded_bordered(mr, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);

                let items = [
                    (ShotIcon::ZoomIn, "Zoom", "▸", self.image.is_some()),
                    (
                        ShotIcon::Ruler,
                        "Mostrar regla",
                        "Ctrl+R",
                        self.image.is_some(),
                    ),
                    (
                        ShotIcon::ModeWindow,
                        "Fijar en pantalla",
                        "Ctrl+T",
                        self.image.is_some(),
                    ),
                    (
                        ShotIcon::ZoomIn,
                        "Búsqueda visual con Bing…",
                        "",
                        self.image.is_some(),
                    ),
                    (ShotIcon::OpenFile, "Abrir archivo", "Ctrl+O", true),
                    (ShotIcon::Folder, "Abrir carpeta de capturas", "", true),
                    (ShotIcon::Print, "Imprimir", "Ctrl+P", self.image.is_some()),
                    (ShotIcon::Settings, "Configuración", "", true),
                ];
                for (i, (ic, lbl, sc, enabled)) in items.iter().enumerate() {
                    let ir =
                        UiRect::new(mr.x + 4.0, mr.y + 4.0 + i as f32 * 34.0, mr.w - 8.0, 32.0);
                    let hov = *enabled && ir.contains(px, py);
                    if hov {
                        canvas.fill_rounded_rect(ir, 5.0, theme.bg_hover);
                    }
                    let fg = if *enabled {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    };
                    draw_icon(
                        canvas,
                        *ic,
                        UiRect::new(ir.x + 6.0, ir.y + 4.0, 24.0, 24.0),
                        fg,
                        theme.accent,
                    );
                    canvas.draw_text(
                        text,
                        lbl,
                        UiRect::new(ir.x + 36.0, ir.y + 7.0, ir.w - 90.0, 18.0),
                        fg,
                        12.0,
                    );
                    if !sc.is_empty() {
                        canvas.draw_text_aligned(
                            text,
                            sc,
                            UiRect::new(ir.x + ir.w - 56.0, ir.y + 4.0, 48.0, 18.0),
                            theme.text_secondary,
                            11.0,
                            16.0,
                            TextAlign::Right,
                        );
                    }
                    if i == 0 && hov {
                        self.top_popover = TopPopover::ZoomSubmenu;
                    }
                    if hov && input.pointer_just_released {
                        match i {
                            0 => self.top_popover = TopPopover::ZoomSubmenu,
                            1 => {
                                self.ruler_visible = !self.ruler_visible;
                                if self.ruler_visible {
                                    self.ruler_cx = w * 0.5;
                                    self.ruler_cy = canvas.height() as f32 * 0.5;
                                }
                                self.top_popover = TopPopover::None;
                            }
                            2 => {
                                self.pin_current();
                                self.top_popover = TopPopover::None;
                            }
                            3 => {
                                self.search_visual_bing();
                                self.top_popover = TopPopover::None;
                            }
                            4 => self.open_file_dialog(),
                            5 => {
                                Self::open_folder_in_fm(&self.settings.screenshots_dir);
                                self.top_popover = TopPopover::None;
                            }
                            6 => {
                                self.print_current();
                                self.top_popover = TopPopover::None;
                            }
                            7 => {
                                self.view_mode = ViewMode::Settings;
                                self.top_popover = TopPopover::None;
                            }
                            _ => {}
                        }
                    }
                }

                if self.top_popover == TopPopover::ZoomSubmenu {
                    let zr = UiRect::new((mr.x - 236.0).max(6.0), mr.y + 4.0, 232.0, 144.0);
                    canvas.draw_drop_shadow(zr, 6.0, 5.0, 45);
                    RectWidget::rounded_bordered(zr, theme.bg_panel, theme.border, 6.0)
                        .draw(canvas, theme);
                    let zitems = [
                        ("100%", "Ctrl+0"),
                        ("Acercar", "Ctrl++"),
                        ("Alejar", "Ctrl+-"),
                        ("Ajustar a la ventana", "Ctrl+1"),
                    ];
                    for (i, (lbl, sc)) in zitems.iter().enumerate() {
                        let ir =
                            UiRect::new(zr.x + 4.0, zr.y + 4.0 + i as f32 * 34.0, zr.w - 8.0, 32.0);
                        let hov = ir.contains(px, py);
                        if hov {
                            canvas.fill_rounded_rect(ir, 5.0, theme.bg_hover);
                        }
                        canvas.draw_text(
                            text,
                            lbl,
                            UiRect::new(ir.x + 8.0, ir.y + 4.0, 162.0, 18.0),
                            theme.text_primary,
                            12.0,
                        );
                        canvas.draw_text_aligned(
                            text,
                            sc,
                            UiRect::new(ir.x + ir.w - 52.0, ir.y + 4.0, 44.0, 18.0),
                            theme.text_secondary,
                            11.0,
                            16.0,
                            TextAlign::Right,
                        );
                        if hov && input.pointer_just_released {
                            match i {
                                0 => {
                                    self.zoom_fit = false;
                                    self.zoom_factor = 1.0;
                                }
                                1 => {
                                    self.change_zoom(1.25);
                                }
                                2 => {
                                    self.change_zoom(1.0 / 1.25);
                                }
                                _ => {
                                    self.zoom_fit = true;
                                    self.pan_x = 0.0;
                                    self.pan_y = 0.0;
                                }
                            }
                            self.top_popover = TopPopover::None;
                        }
                    }
                }
            }
        }
    }

    fn render_canvas_viewport(
        &mut self,
        canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        view_r: UiRect,
    ) {
        if self.needs_recomposite {
            self.recomposite();
        }
        let (iw, ih) = {
            let Some(ref img) = self.image else { return };
            (
                img.base_pixmap.width().max(1) as f32,
                img.base_pixmap.height().max(1) as f32,
            )
        };

        let fit_scale = ((view_r.w - 32.0) / iw)
            .min((view_r.h - 32.0) / ih)
            .clamp(0.05, 1.0);
        if self.zoom_fit {
            self.zoom_factor = fit_scale;
        }

        let (px, py) = input.pointer_pos;
        let auxiliary_width = if self.ocr_mode { 540.0 } else { 474.0 };
        let auxiliary_toolbar = (self.ocr_mode || self.active_tool == ActiveTool::Shapes)
            && UiRect::new(
                (canvas.width() as f32 - auxiliary_width) * 0.5,
                canvas.height() as f32 - 96.0,
                auxiliary_width,
                34.0,
            )
            .contains(px, py);
        let blocked = self.open_modal
            || self.top_popover != TopPopover::None
            || self.bottom_popover != BottomPopover::None
            || auxiliary_toolbar;
        let neutral_input = InputState {
            pointer_pos: (-1.0, -1.0),
            ..InputState::new()
        };
        let input = if blocked { &neutral_input } else { input };
        let (px, py) = input.pointer_pos;
        if !self.crop_mode
            && !self.ocr_mode
            && view_r.contains(px, py)
            && input.scroll_delta_y_precise.abs() > 0.01
        {
            if input.mod_ctrl {
                let factor = if input.scroll_delta_y_precise < 0.0 {
                    1.12
                } else {
                    1.0 / 1.12
                };
                self.change_zoom(factor);
            } else if self.ruler_visible && self.point_on_ruler_body(px, py) {
                self.ruler_angle += input.scroll_delta_y_precise * 0.004;
            }
        }

        let scale = self.zoom_factor;
        let draw_w = iw * scale;
        let draw_h = ih * scale;
        let dx = view_r.x + (view_r.w - draw_w) * 0.5 + self.pan_x;
        let dy = view_r.y + (view_r.h - draw_h) * 0.5 + self.pan_y;
        let img_rect = UiRect::new(dx, dy, draw_w, draw_h);

        if !self.crop_mode
            && !self.ocr_mode
            && input.key_space
            && input.pointer_pressed
            && view_r.contains(px, py)
        {
            if let Some((lx, ly)) = self.pan_drag_last {
                self.pan_x += px - lx;
                self.pan_y += py - ly;
            }
            self.pan_drag_last = Some((px, py));
        } else {
            self.pan_drag_last = None;
        }

        let to_img = |sx: f32, sy: f32| -> (f32, f32) {
            (
                ((sx - dx) / scale).clamp(0.0, iw),
                ((sy - dy) / scale).clamp(0.0, ih),
            )
        };

        let mask_size_changed = self
            .viewport_mask
            .as_ref()
            .is_none_or(|m| m.width() != canvas.width() || m.height() != canvas.height());
        if mask_size_changed {
            self.viewport_mask = tiny_skia::Mask::new(canvas.width(), canvas.height());
        }
        if mask_size_changed || self.viewport_clip != Some(view_r) {
            if let Some(mask) = self.viewport_mask.as_mut() {
                mask.data_mut().fill(0);
                let stride = canvas.width() as usize;
                let x0 = view_r.x.max(0.0).ceil() as usize;
                let x1 = (view_r.x + view_r.w)
                    .min(canvas.width() as f32)
                    .floor()
                    .max(0.0) as usize;
                let y0 = view_r.y.max(0.0).ceil() as usize;
                let y1 = (view_r.y + view_r.h)
                    .min(canvas.height() as f32)
                    .floor()
                    .max(0.0) as usize;
                if x0 < x1 && y0 < y1 {
                    for row in mask.data_mut()[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                        row[x0..x1].fill(255);
                    }
                }
            }
            self.viewport_clip = Some(view_r);
        }
        if let Some(ref img) = self.image {
            if img_rect.x >= view_r.x + 8.0
                && img_rect.y >= view_r.y + 8.0
                && img_rect.x + img_rect.w <= view_r.x + view_r.w - 8.0
                && img_rect.y + img_rect.h <= view_r.y + view_r.h - 8.0
            {
                canvas.draw_drop_shadow(img_rect, 4.0, 8.0, 60);
            }
            let tf = Transform::from_scale(scale, scale).post_translate(dx, dy);
            canvas.pixmap_mut().draw_pixmap(
                0,
                0,
                img.composited.as_ref(),
                &PixmapPaint::default(),
                tf,
                self.viewport_mask.as_ref(),
            );
        }

        if self.crop_mode {
            let cr = UiRect::new(
                dx + self.crop_rect.x * scale,
                dy + self.crop_rect.y * scale,
                self.crop_rect.w * scale,
                self.crop_rect.h * scale,
            );
            let dim = ColorRgba::rgba(0, 0, 0, 145);
            canvas.fill_rect(
                UiRect::new(
                    img_rect.x,
                    img_rect.y,
                    img_rect.w,
                    (cr.y - img_rect.y).max(0.0),
                ),
                dim,
            );
            canvas.fill_rect(
                UiRect::new(
                    img_rect.x,
                    cr.y + cr.h,
                    img_rect.w,
                    (img_rect.y + img_rect.h - (cr.y + cr.h)).max(0.0),
                ),
                dim,
            );
            canvas.fill_rect(
                UiRect::new(img_rect.x, cr.y, (cr.x - img_rect.x).max(0.0), cr.h),
                dim,
            );
            canvas.fill_rect(
                UiRect::new(
                    cr.x + cr.w,
                    cr.y,
                    (img_rect.x + img_rect.w - (cr.x + cr.w)).max(0.0),
                    cr.h,
                ),
                dim,
            );

            canvas.stroke_rect(cr, 2.0, ColorRgba::rgb(255, 255, 255));
            let handles = [
                (CropDrag::TL, cr.x, cr.y),
                (CropDrag::T, cr.x + cr.w * 0.5, cr.y),
                (CropDrag::TR, cr.x + cr.w, cr.y),
                (CropDrag::R, cr.x + cr.w, cr.y + cr.h * 0.5),
                (CropDrag::BR, cr.x + cr.w, cr.y + cr.h),
                (CropDrag::B, cr.x + cr.w * 0.5, cr.y + cr.h),
                (CropDrag::BL, cr.x, cr.y + cr.h),
                (CropDrag::L, cr.x, cr.y + cr.h * 0.5),
            ];
            for &(_, hx, hy) in &handles {
                canvas.fill_rect(
                    UiRect::new(hx - 5.0, hy - 5.0, 10.0, 10.0),
                    ColorRgba::rgb(255, 255, 255),
                );
            }
            if input.pointer_just_pressed && view_r.contains(px, py) {
                self.crop_orig = self.crop_rect;
                self.crop_drag_start = (px, py);
                self.crop_drag = handles
                    .iter()
                    .find(|&&(_, hx, hy)| (px - hx).abs() <= 12.0 && (py - hy).abs() <= 12.0)
                    .map(|&(d, _, _)| d)
                    .unwrap_or_else(|| {
                        if cr.contains(px, py) {
                            CropDrag::Move
                        } else {
                            CropDrag::None
                        }
                    });
            } else if self.crop_drag != CropDrag::None && input.pointer_pressed {
                let ddx = (px - self.crop_drag_start.0) / scale;
                let ddy = (py - self.crop_drag_start.1) / scale;
                let o = self.crop_orig;
                let min_w = 16.0_f32.min(iw);
                let min_h = 16.0_f32.min(ih);
                let mut nx = o.x;
                let mut ny = o.y;
                let mut nw = o.w;
                let mut nh = o.h;
                match self.crop_drag {
                    CropDrag::Move => {
                        nx = (o.x + ddx).clamp(0.0, iw - o.w);
                        ny = (o.y + ddy).clamp(0.0, ih - o.h);
                    }
                    CropDrag::TL => {
                        nx = (o.x + ddx).clamp(0.0, o.x + o.w - min_w);
                        ny = (o.y + ddy).clamp(0.0, o.y + o.h - min_h);
                        nw = o.x + o.w - nx;
                        nh = o.y + o.h - ny;
                    }
                    CropDrag::TR => {
                        ny = (o.y + ddy).clamp(0.0, o.y + o.h - min_h);
                        nw = (o.w + ddx).clamp(min_w, iw - o.x);
                        nh = o.y + o.h - ny;
                    }
                    CropDrag::BL => {
                        nx = (o.x + ddx).clamp(0.0, o.x + o.w - min_w);
                        nw = o.x + o.w - nx;
                        nh = (o.h + ddy).clamp(min_h, ih - o.y);
                    }
                    CropDrag::BR => {
                        nw = (o.w + ddx).clamp(min_w, iw - o.x);
                        nh = (o.h + ddy).clamp(min_h, ih - o.y);
                    }
                    CropDrag::T => {
                        ny = (o.y + ddy).clamp(0.0, o.y + o.h - min_h);
                        nh = o.y + o.h - ny;
                    }
                    CropDrag::B => nh = (o.h + ddy).clamp(min_h, ih - o.y),
                    CropDrag::L => {
                        nx = (o.x + ddx).clamp(0.0, o.x + o.w - min_w);
                        nw = o.x + o.w - nx;
                    }
                    CropDrag::R => nw = (o.w + ddx).clamp(min_w, iw - o.x),
                    CropDrag::None => {}
                }
                self.crop_rect = UiRect::new(nx, ny, nw, nh);
            } else if !input.pointer_pressed {
                self.crop_drag = CropDrag::None;
            }
            return;
        }

        if self.ocr_mode {
            canvas.fill_rect(img_rect, ColorRgba::rgba(0, 0, 0, 95));
            canvas.stroke_rounded_rect(img_rect, 4.0, 2.5, theme.accent);
            if input.pointer_just_pressed && img_rect.contains(px, py) {
                self.ocr_drag_start = Some((px, py));
            }
            let mut drag_copied: Option<String> = None;
            let mut clicked_word: Option<String> = None;
            if let Some(ref res) = self.ocr_result {
                for word in &res.words {
                    let wr = UiRect::new(
                        dx + word.x * scale,
                        dy + word.y * scale,
                        word.w * scale,
                        word.h * scale,
                    );
                    let hov = wr.contains(px, py);
                    canvas.fill_rounded_rect(
                        wr,
                        3.0,
                        if hov {
                            ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 130)
                        } else {
                            ColorRgba::rgba(255, 255, 255, 165)
                        },
                    );
                    if hov && input.pointer_just_released && self.ocr_drag_start.is_none() {
                        clicked_word = Some(word.text.clone());
                    }
                }
                if let Some((sx, sy)) = self.ocr_drag_start {
                    if input.pointer_pressed {
                        let rx = sx.min(px);
                        let ry = sy.min(py);
                        let rw = (px - sx).abs();
                        let rh = (py - sy).abs();
                        let sel_r = UiRect::new(rx, ry, rw, rh);
                        canvas.fill_rect(
                            sel_r,
                            ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 55),
                        );
                        canvas.stroke_rect(sel_r, 1.5, theme.accent);
                    } else if input.pointer_just_released {
                        if (px - sx).hypot(py - sy) > 8.0 {
                            let (ix0, iy0) = to_img(sx, sy);
                            let (ix1, iy1) = to_img(px, py);
                            let txt = ocr::text_in_rect(&res.words, ix0, iy0, ix1, iy1);
                            if !txt.is_empty() {
                                drag_copied = Some(txt);
                            }
                        } else if let Some(w) = res.words.iter().find(|w| {
                            UiRect::new(
                                dx + w.x * scale,
                                dy + w.y * scale,
                                w.w * scale,
                                w.h * scale,
                            )
                            .contains(px, py)
                        }) {
                            clicked_word = Some(w.text.clone());
                        }
                        self.ocr_drag_start = None;
                    } else {
                        self.ocr_drag_start = None;
                    }
                }
            } else if !input.pointer_pressed {
                self.ocr_drag_start = None;
            }
            if let Some(txt) = drag_copied {
                ocr::copy_text_to_clipboard(&txt);
                self.set_status("Selección copiada al portapapeles");
            } else if let Some(txt) = clicked_word {
                ocr::copy_text_to_clipboard(&txt);
                self.set_status_fmt(format_args!("Texto copiado: {txt}"));
            }
            return;
        }

        if self.ruler_visible && input.pointer_just_pressed && self.point_on_ruler_body(px, py) {
            self.ruler_dragging = true;
            self.ruler_drag_offset = (px - self.ruler_cx, py - self.ruler_cy);
        } else if self.ruler_dragging && input.pointer_pressed {
            self.ruler_cx = px - self.ruler_drag_offset.0;
            self.ruler_cy = py - self.ruler_drag_offset.1;
        } else if self.ruler_dragging && !input.pointer_pressed {
            self.ruler_dragging = false;
        }

        let no_popover = self.top_popover == TopPopover::None
            && self.bottom_popover == BottomPopover::None
            && !self.open_modal
            && !self.ruler_dragging
            && !input.key_space;

        let mut handled_shape_drag = false;
        if no_popover
            && input.pointer_just_pressed
            && img_rect.contains(px, py)
            && view_r.contains(px, py)
        {
            let (mut ix, mut iy) = to_img(px, py);
            if matches!(self.active_tool, ActiveTool::Pen | ActiveTool::Highlighter) {
                (ix, iy) = self.snap_to_ruler(ix, iy, dx, dy, scale);
            }
            if matches!(self.active_tool, ActiveTool::Shapes | ActiveTool::None) {
                if let Some(sel_idx) = self.selected_op {
                    if let Some((h0, h1)) = self.ops.get(sel_idx).and_then(op_handles) {
                        let s0 = (dx + h0.0 * scale, dy + h0.1 * scale);
                        let s1 = (dx + h1.0 * scale, dy + h1.1 * scale);
                        if (px - s0.0).abs() <= 8.0 && (py - s0.1).abs() <= 8.0 {
                            self.shape_drag = ShapeDrag::Handle0;
                            self.shape_drag_start = (ix, iy);
                            self.shape_drag_orig = self.ops.get(sel_idx).cloned();
                            handled_shape_drag = true;
                        } else if (px - s1.0).abs() <= 8.0 && (py - s1.1).abs() <= 8.0 {
                            self.shape_drag = ShapeDrag::Handle1;
                            self.shape_drag_start = (ix, iy);
                            self.shape_drag_orig = self.ops.get(sel_idx).cloned();
                            handled_shape_drag = true;
                        }
                    }
                }
                if !handled_shape_drag {
                    if let Some(hit_idx) = self.ops.iter().rposition(|op| {
                        is_editable_shape(op) && op_hits_point(op, ix, iy, 8.0 / scale)
                    }) {
                        self.selected_op = Some(hit_idx);
                        self.shape_drag = ShapeDrag::Move;
                        self.shape_drag_start = (ix, iy);
                        self.shape_drag_orig = self.ops.get(hit_idx).cloned();
                        handled_shape_drag = true;
                    } else {
                        self.selected_op = None;
                    }
                }
            } else {
                self.selected_op = None;
            }
            if !handled_shape_drag {
                match self.active_tool {
                    ActiveTool::None => {}
                    ActiveTool::Eraser => {
                        self.erasing = true;
                        if let Some(idx) = self
                            .ops
                            .iter()
                            .rposition(|op| op_hits_point(op, ix, iy, 10.0 / scale))
                        {
                            if let Some(img) = self.image.as_mut() {
                                img.dirty = true;
                            }
                            let removed = self.ops.remove(idx);
                            self.push_undo(HistoryEntry::EraseOp {
                                index: idx,
                                op: removed,
                            });
                            self.redo_stack.clear();
                            self.edit_rev = self.edit_rev.wrapping_add(1);
                            self.committed_dirty = true;
                            self.needs_recomposite = true;
                            self.auto_copy_if_enabled();
                        }
                    }
                    ActiveTool::Pen => {
                        self.drawing = true;
                        self.active_op = Some(AnnotationOp::Pen {
                            points: vec![(ix, iy)],
                            color: self.current_pen_color(),
                            width: self.pen_width,
                        });
                        self.needs_recomposite = true;
                    }
                    ActiveTool::Highlighter => {
                        self.drawing = true;
                        self.active_op = Some(AnnotationOp::Highlighter {
                            points: vec![(ix, iy)],
                            color: self.current_hl_color(),
                            width: self.hl_width,
                        });
                        self.needs_recomposite = true;
                    }
                    ActiveTool::Shapes => {
                        self.drawing = true;
                        if let Some(sk) = self.active_sticker {
                            self.active_op = Some(AnnotationOp::Sticker {
                                kind: sk,
                                cx: ix,
                                cy: iy,
                                radius: 24.0,
                            });
                        } else {
                            let fill = self.current_shape_fill();
                            let stroke = self.current_shape_stroke();
                            let stroke_col = stroke.unwrap_or_else(|| self.current_pen_color());
                            let sw = self.shape_stroke_width;
                            self.active_op = Some(match self.shape_kind {
                                ShapeKind::Rect => AnnotationOp::Rect {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    fill,
                                    stroke,
                                    width: sw,
                                },
                                ShapeKind::Ellipse => AnnotationOp::Ellipse {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    fill,
                                    stroke,
                                    width: sw,
                                },
                                ShapeKind::Line => AnnotationOp::Line {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    color: stroke_col,
                                    width: sw,
                                },
                                ShapeKind::Arrow => AnnotationOp::Arrow {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    color: stroke_col,
                                    width: sw,
                                },
                                ShapeKind::Mosaic => AnnotationOp::Mosaic {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    block: 14,
                                },
                                ShapeKind::GaussianBlur => AnnotationOp::GaussianBlur {
                                    x0: ix,
                                    y0: iy,
                                    x1: ix,
                                    y1: iy,
                                    radius: 8,
                                },
                                ShapeKind::StepBadge => {
                                    let num = self.next_step_num;
                                    self.next_step_num = (self.next_step_num + 1).min(99);
                                    AnnotationOp::StepBadge {
                                        cx: ix,
                                        cy: iy,
                                        radius: 16.0,
                                        number: num,
                                        color: self.current_pen_color(),
                                    }
                                }
                            });
                        }
                        self.needs_recomposite = true;
                    }
                }
            }
        } else if self.shape_drag != ShapeDrag::None && input.pointer_pressed {
            let (ix, iy) = to_img(px, py);
            if let (Some(sel_idx), Some(orig)) = (self.selected_op, self.shape_drag_orig.as_ref()) {
                if let Some(target) = self.ops.get_mut(sel_idx) {
                    *target = orig.clone();
                    match self.shape_drag {
                        ShapeDrag::Move => {
                            translate_op(
                                target,
                                ix - self.shape_drag_start.0,
                                iy - self.shape_drag_start.1,
                            );
                        }
                        ShapeDrag::Handle0 => set_op_handle(target, false, ix, iy),
                        ShapeDrag::Handle1 => set_op_handle(target, true, ix, iy),
                        ShapeDrag::None => {}
                    }
                    self.committed_dirty = true;
                    self.needs_recomposite = true;
                }
            }
        } else if self.shape_drag != ShapeDrag::None && !input.pointer_pressed {
            if let (Some(sel_idx), Some(prev)) = (self.selected_op, self.shape_drag_orig.take()) {
                if sel_idx < self.ops.len() {
                    self.push_undo(HistoryEntry::ReplaceOp {
                        index: sel_idx,
                        prev,
                    });
                    self.redo_stack.clear();
                    self.edit_rev = self.edit_rev.wrapping_add(1);
                    if let Some(img) = self.image.as_mut() {
                        img.dirty = true;
                    }
                    self.auto_copy_if_enabled();
                }
            }
            self.shape_drag = ShapeDrag::None;
        } else if self.erasing && input.pointer_pressed {
            let (ix, iy) = to_img(px, py);
            if let Some(idx) = self
                .ops
                .iter()
                .rposition(|op| op_hits_point(op, ix, iy, 10.0 / scale))
            {
                if let Some(img) = self.image.as_mut() {
                    img.dirty = true;
                }
                let removed = self.ops.remove(idx);
                self.push_undo(HistoryEntry::EraseOp {
                    index: idx,
                    op: removed,
                });
                self.redo_stack.clear();
                self.edit_rev = self.edit_rev.wrapping_add(1);
                self.committed_dirty = true;
                self.needs_recomposite = true;
            }
        } else if self.erasing && !input.pointer_pressed {
            self.erasing = false;
            self.auto_copy_if_enabled();
        } else if self.drawing && (input.pointer_pressed || input.pointer_just_released) {
            let (mut ix, mut iy) = to_img(px, py);
            if matches!(self.active_tool, ActiveTool::Pen | ActiveTool::Highlighter) {
                (ix, iy) = self.snap_to_ruler(ix, iy, dx, dy, scale);
            }
            if let Some(ref mut op) = self.active_op {
                match op {
                    AnnotationOp::Pen { points, .. } | AnnotationOp::Highlighter { points, .. } => {
                        if points
                            .last()
                            .is_none_or(|&(lx, ly)| (lx - ix).abs() + (ly - iy).abs() >= 1.5)
                        {
                            points.push((ix, iy));
                        }
                    }
                    AnnotationOp::Rect { x1, y1, .. }
                    | AnnotationOp::Ellipse { x1, y1, .. }
                    | AnnotationOp::Line { x1, y1, .. }
                    | AnnotationOp::Arrow { x1, y1, .. }
                    | AnnotationOp::Mosaic { x1, y1, .. }
                    | AnnotationOp::GaussianBlur { x1, y1, .. } => {
                        *x1 = ix;
                        *y1 = iy;
                    }
                    AnnotationOp::Sticker { cx, cy, radius, .. }
                    | AnnotationOp::StepBadge { cx, cy, radius, .. } => {
                        let d = (ix - *cx).hypot(iy - *cy);
                        if d > 4.0 {
                            *radius = d.clamp(14.0, 120.0);
                        }
                    }
                    AnnotationOp::Redact { .. } => {}
                }
                self.needs_recomposite = true;
            }
            if input.pointer_just_released {
                self.drawing = false;
                if let Some(op) = self.active_op.take() {
                    let select_after = is_editable_shape(&op);
                    self.commit_op(op);
                    if select_after {
                        self.selected_op = self.ops.len().checked_sub(1);
                    }
                }
            }
        } else if self.drawing && !input.pointer_pressed {
            self.drawing = false;
            if let Some(op) = self.active_op.take() {
                let select_after = is_editable_shape(&op);
                self.commit_op(op);
                if select_after {
                    self.selected_op = self.ops.len().checked_sub(1);
                }
            }
        }

        if self.needs_recomposite {
            self.recomposite();
            if let Some(img) = self.image.as_ref() {
                canvas.pixmap_mut().draw_pixmap(
                    0,
                    0,
                    img.composited.as_ref(),
                    &PixmapPaint::default(),
                    Transform::from_scale(scale, scale).post_translate(dx, dy),
                    self.viewport_mask.as_ref(),
                );
            }
        }
        if let Some(sel_idx) = self.selected_op {
            if let Some((h0, h1)) = self.ops.get(sel_idx).and_then(op_handles) {
                let s0 = (dx + h0.0 * scale, dy + h0.1 * scale);
                let s1 = (dx + h1.0 * scale, dy + h1.1 * scale);
                let box_r = UiRect::new(
                    s0.0.min(s1.0) - 4.0,
                    s0.1.min(s1.1) - 4.0,
                    (s1.0 - s0.0).abs() + 8.0,
                    (s1.1 - s0.1).abs() + 8.0,
                );
                canvas.stroke_rect(box_r, 1.0, theme.accent);
                for (hx, hy) in [s0, s1] {
                    let hr = UiRect::new(hx - 4.0, hy - 4.0, 8.0, 8.0);
                    canvas.fill_rect(hr, ColorRgba::rgb(255, 255, 255));
                    canvas.stroke_rect(hr, 1.5, theme.accent);
                }
            }
        }
        if self.ruler_visible {
            self.draw_ruler(canvas, theme);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_bottom_toolbar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        w: f32,
        h: f32,
        _bump: &Bump,
    ) {
        let (px, py) = input.pointer_pos;
        let bar_h = 54.0;
        let bar_r = UiRect::new(0.0, h - bar_h, w, bar_h);
        canvas.fill_rect(bar_r, theme.bg_panel);
        canvas.fill_rect(UiRect::new(0.0, bar_r.y, w, 1.0), theme.border);

        let group_w = 372.0;
        let gx = (w - group_w) * 0.5;
        let by = bar_r.y + 7.0;
        let pen_r = UiRect::new(gx, by, 40.0, 40.0);
        let hl_r = UiRect::new(pen_r.x + 46.0, by, 40.0, 40.0);
        let er_r = UiRect::new(hl_r.x + 46.0, by, 40.0, 40.0);
        let sh_r = UiRect::new(er_r.x + 46.0, by, 40.0, 40.0);
        let crop_r = UiRect::new(sh_r.x + 52.0, by, 40.0, 40.0);
        let ocr_r = UiRect::new(crop_r.x + 46.0, by, 40.0, 40.0);
        let undo_r = UiRect::new(ocr_r.x + 52.0, by, 40.0, 40.0);
        let redo_r = UiRect::new(undo_r.x + 44.0, by, 40.0, 40.0);

        canvas.fill_rect(
            UiRect::new(sh_r.x + 46.0, bar_r.y + 12.0, 1.0, 22.0),
            theme.border,
        );
        canvas.fill_rect(
            UiRect::new(ocr_r.x + 46.0, bar_r.y + 12.0, 1.0, 22.0),
            theme.border,
        );

        let btn = |canvas: &mut SurfaceCanvas,
                   r: UiRect,
                   ic: ShotIcon,
                   active: bool,
                   disabled: bool,
                   acc: ColorRgba,
                   has_chev: bool| {
            if active {
                canvas.fill_rounded_rect(r, 5.0, theme.bg_active);
                canvas.stroke_rounded_rect(r, 5.0, 1.0, theme.accent);
            } else if !disabled && r.contains(px, py) {
                canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
            }
            let fg = if disabled {
                theme.text_secondary
            } else {
                theme.text_primary
            };
            draw_icon(canvas, ic, r.inset(6.0), fg, acc);
            if has_chev && active {
                draw_icon(
                    canvas,
                    ShotIcon::ChevronDown,
                    UiRect::new(r.x + r.w * 0.5 - 4.0, r.y + r.h - 9.0, 8.0, 8.0),
                    theme.text_secondary,
                    acc,
                );
            }
        };

        btn(
            canvas,
            pen_r,
            ShotIcon::Pen,
            self.active_tool == ActiveTool::Pen,
            false,
            self.current_pen_color(),
            true,
        );
        btn(
            canvas,
            hl_r,
            ShotIcon::Highlighter,
            self.active_tool == ActiveTool::Highlighter,
            false,
            self.current_hl_color(),
            true,
        );
        btn(
            canvas,
            er_r,
            ShotIcon::Eraser,
            self.active_tool == ActiveTool::Eraser,
            false,
            theme.accent,
            true,
        );
        btn(
            canvas,
            sh_r,
            ShotIcon::Shapes,
            self.active_tool == ActiveTool::Shapes,
            false,
            theme.accent,
            false,
        );
        btn(
            canvas,
            crop_r,
            ShotIcon::Crop,
            self.crop_mode,
            false,
            theme.accent,
            false,
        );
        btn(
            canvas,
            ocr_r,
            ShotIcon::OcrText,
            self.ocr_mode,
            false,
            theme.accent,
            false,
        );
        btn(
            canvas,
            undo_r,
            ShotIcon::Undo,
            false,
            self.undo_stack.is_empty(),
            theme.accent,
            false,
        );
        btn(
            canvas,
            redo_r,
            ShotIcon::Redo,
            false,
            self.redo_stack.is_empty(),
            theme.accent,
            false,
        );

        if input.pointer_just_released {
            if pen_r.contains(px, py) {
                if self.active_tool == ActiveTool::Pen {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::Pen {
                        BottomPopover::None
                    } else {
                        BottomPopover::Pen
                    };
                } else {
                    self.active_tool = ActiveTool::Pen;
                    self.bottom_popover = BottomPopover::None;
                }
            } else if hl_r.contains(px, py) {
                if self.active_tool == ActiveTool::Highlighter {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::Highlighter {
                        BottomPopover::None
                    } else {
                        BottomPopover::Highlighter
                    };
                } else {
                    self.active_tool = ActiveTool::Highlighter;
                    self.bottom_popover = BottomPopover::None;
                }
            } else if er_r.contains(px, py) {
                if self.active_tool == ActiveTool::Eraser {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::Eraser {
                        BottomPopover::None
                    } else {
                        BottomPopover::Eraser
                    };
                } else {
                    self.active_tool = ActiveTool::Eraser;
                    self.bottom_popover = BottomPopover::None;
                }
            } else if sh_r.contains(px, py) {
                self.active_tool = if self.active_tool == ActiveTool::Shapes {
                    ActiveTool::None
                } else {
                    ActiveTool::Shapes
                };
                self.bottom_popover = BottomPopover::None;
            } else if crop_r.contains(px, py) {
                self.enter_crop_mode();
            } else if ocr_r.contains(px, py) {
                self.toggle_ocr_mode();
            } else if undo_r.contains(px, py) && !self.undo_stack.is_empty() {
                self.undo();
            } else if redo_r.contains(px, py) && !self.redo_stack.is_empty() {
                self.redo();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_bottom_popovers(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        w: f32,
        h: f32,
        _bump: &Bump,
    ) {
        let (px, py) = input.pointer_pos;
        let bar_y = h - 54.0;

        if self.ocr_mode {
            let ob_w = 656.0;
            let ob_r = UiRect::new((w - ob_w) * 0.5, bar_y - 42.0, ob_w, 34.0);
            canvas.draw_drop_shadow(ob_r, 7.0, 5.0, 45);
            RectWidget::rounded_bordered(ob_r, theme.bg_panel, theme.border, 7.0)
                .draw(canvas, theme);

            let copy_all = UiRect::new(ob_r.x + 8.0, ob_r.y + 3.0, 140.0, 28.0);
            let noln_btn = UiRect::new(copy_all.x + 144.0, ob_r.y + 3.0, 88.0, 28.0);
            let table_btn = UiRect::new(noln_btn.x + 92.0, ob_r.y + 3.0, 114.0, 28.0);
            let qr_btn = UiRect::new(table_btn.x + 118.0, ob_r.y + 3.0, 48.0, 28.0);
            let redact_btn = UiRect::new(qr_btn.x + 52.0, ob_r.y + 3.0, 134.0, 28.0);
            let redact_chev = UiRect::new(redact_btn.x + 138.0, ob_r.y + 3.0, 32.0, 28.0);

            if (ButtonWidget {
                rect: copy_all,
                label: "Copiar todo el texto",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.ocr_result.is_none(),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if let Some(ref res) = self.ocr_result {
                    ocr::copy_text_to_clipboard(&res.full_text);
                    self.set_status("Todo el texto copiado");
                }
            }
            if (ButtonWidget {
                rect: noln_btn,
                label: "Sin saltos",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.ocr_result.is_none(),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if let Some(ref res) = self.ocr_result {
                    let flat = ocr::join_without_newlines(&res.full_text);
                    ocr::copy_text_to_clipboard(&flat);
                    self.set_status("Texto copiado en una línea");
                }
            }
            if (ButtonWidget {
                rect: table_btn,
                label: "   Tabla",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.ocr_result.is_none(),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if let Some(ref res) = self.ocr_result {
                    let tbl = ocr::format_as_table(&res.words);
                    ocr::copy_text_to_clipboard(&tbl);
                    self.set_status("Tabla copiada al portapapeles");
                }
            }
            draw_icon(
                canvas,
                ShotIcon::Table,
                UiRect::new(table_btn.x + 4.0, table_btn.y + 2.0, 24.0, 24.0),
                if self.ocr_result.is_some() {
                    theme.text_primary
                } else {
                    theme.text_secondary
                },
                theme.accent,
            );
            if (ButtonWidget {
                rect: qr_btn,
                label: "QR",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.image.is_none() || self.qr_in_flight,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if self.needs_recomposite {
                    self.recomposite();
                }
                if let Some(snapshot) = self.image.as_ref().map(|img| img.composited.clone()) {
                    self.qr_in_flight = true;
                    self.set_status("Buscando código QR...");
                    let gen = self.image_gen;
                    let tx = self.bg_tx.clone();
                    let waker = self.save_picker_waker.clone();
                    std::thread::spawn(move || {
                        let res = ocr::scan_qr(&snapshot);
                        if let Ok(Some(ref payload)) = res {
                            ocr::copy_text_to_clipboard(payload);
                        }
                        let _ = tx.send(BgResult::Qr { gen, res });
                        if let Some(waker) = waker {
                            waker.wake();
                        }
                    });
                }
            }
            if (ButtonWidget {
                rect: redact_btn,
                label: "Tapar rápidamente",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.ocr_result.is_none(),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.quick_redact_ocr();
            }
            if redact_chev.contains(px, py) {
                canvas.fill_rounded_rect(redact_chev, 6.0, theme.bg_hover);
            }
            draw_icon(
                canvas,
                ShotIcon::ChevronDown,
                redact_chev.inset(7.0),
                theme.text_primary,
                theme.accent,
            );
            if redact_chev.contains(px, py) && input.pointer_just_released {
                self.bottom_popover = if self.bottom_popover == BottomPopover::OcrQuickRedact {
                    BottomPopover::None
                } else {
                    BottomPopover::OcrQuickRedact
                };
            }
        }

        if self.active_tool == ActiveTool::Shapes && !self.ocr_mode {
            let sb_w = 508.0;
            let sb_r = UiRect::new((w - sb_w) * 0.5, bar_y - 42.0, sb_w, 34.0);
            canvas.draw_drop_shadow(sb_r, 7.0, 5.0, 45);
            RectWidget::rounded_bordered(sb_r, theme.bg_panel, theme.border, 7.0)
                .draw(canvas, theme);

            let shapes = [
                (ShapeKind::Rect, ShotIcon::ShapeRect),
                (ShapeKind::Ellipse, ShotIcon::ShapeCircle),
                (ShapeKind::Line, ShotIcon::ShapeLine),
                (ShapeKind::Arrow, ShotIcon::ShapeArrow),
                (ShapeKind::Mosaic, ShotIcon::ShapeMosaic),
                (ShapeKind::GaussianBlur, ShotIcon::ShapeBlur),
            ];
            let sticker_r = UiRect::new(sb_r.x + 8.0, sb_r.y + 2.0, 34.0, 30.0);
            let mut sx = sb_r.x + 46.0;
            for (sk, ic) in shapes {
                let sr = UiRect::new(sx, sb_r.y + 4.0, 32.0, 30.0);
                if self.active_sticker.is_none() && self.shape_kind == sk {
                    canvas.fill_rounded_rect(sr, 6.0, theme.bg_active);
                    canvas.stroke_rounded_rect(sr, 6.0, 1.0, theme.accent);
                } else if sr.contains(px, py) {
                    canvas.fill_rounded_rect(sr, 6.0, theme.bg_hover);
                }
                draw_icon(canvas, ic, sr.inset(2.0), theme.text_primary, theme.accent);
                if sr.contains(px, py) && input.pointer_just_released {
                    self.shape_kind = sk;
                    self.active_sticker = None;
                }
                sx += 34.0;
            }
            let step_r = UiRect::new(sx, sb_r.y + 4.0, 32.0, 30.0);
            if self.active_sticker.is_none() && self.shape_kind == ShapeKind::StepBadge {
                canvas.fill_rounded_rect(step_r, 6.0, theme.bg_active);
                canvas.stroke_rounded_rect(step_r, 6.0, 1.0, theme.accent);
            } else if step_r.contains(px, py) {
                canvas.fill_rounded_rect(step_r, 6.0, theme.bg_hover);
            }
            canvas.fill_circle(
                step_r.x + 16.0,
                step_r.y + 15.0,
                9.0,
                self.current_pen_color(),
            );
            canvas.draw_text_aligned(
                text,
                "1",
                step_r,
                ColorRgba::rgb(255, 255, 255),
                11.0,
                14.0,
                TextAlign::Center,
            );
            if step_r.contains(px, py) && input.pointer_just_released {
                self.shape_kind = ShapeKind::StepBadge;
                self.active_sticker = None;
            }
            sx += 34.0;
            canvas.fill_rect(UiRect::new(sx + 2.0, sb_r.y + 8.0, 1.0, 22.0), theme.border);
            let fill_r = UiRect::new(sx + 8.0, sb_r.y + 4.0, 92.0, 30.0);
            let stroke_r = UiRect::new(fill_r.x + 96.0, sb_r.y + 4.0, 96.0, 30.0);

            if self.bottom_popover == BottomPopover::ShapeFill {
                canvas.fill_rounded_rect(fill_r, 6.0, theme.bg_active);
            } else if fill_r.contains(px, py) {
                canvas.fill_rounded_rect(fill_r, 6.0, theme.bg_hover);
            }
            if let Some(fc) = self.current_shape_fill() {
                canvas.fill_circle(fill_r.x + 14.0, fill_r.y + 15.0, 7.0, fc);
            } else {
                draw_icon(
                    canvas,
                    ShotIcon::NoFill,
                    UiRect::new(fill_r.x + 5.0, fill_r.y + 6.0, 18.0, 18.0),
                    theme.text_secondary,
                    theme.accent,
                );
            }
            canvas.draw_text(
                text,
                "Rellenar",
                UiRect::new(fill_r.x + 26.0, fill_r.y + 5.0, 56.0, 20.0),
                theme.text_primary,
                12.0,
            );
            draw_icon(
                canvas,
                ShotIcon::ChevronDown,
                UiRect::new(fill_r.x + 76.0, fill_r.y + 9.0, 11.0, 11.0),
                theme.text_secondary,
                theme.accent,
            );

            if self.bottom_popover == BottomPopover::ShapeStroke {
                canvas.fill_rounded_rect(stroke_r, 6.0, theme.bg_active);
            } else if stroke_r.contains(px, py) {
                canvas.fill_rounded_rect(stroke_r, 6.0, theme.bg_hover);
            }
            if let Some(sc) = self.current_shape_stroke() {
                canvas.stroke_circle(stroke_r.x + 14.0, stroke_r.y + 15.0, 6.5, 2.5, sc);
            } else {
                draw_icon(
                    canvas,
                    ShotIcon::NoFill,
                    UiRect::new(stroke_r.x + 5.0, stroke_r.y + 6.0, 18.0, 18.0),
                    theme.text_secondary,
                    theme.accent,
                );
            }
            canvas.draw_text(
                text,
                "Esquema",
                UiRect::new(stroke_r.x + 26.0, stroke_r.y + 5.0, 58.0, 20.0),
                theme.text_primary,
                12.0,
            );
            draw_icon(
                canvas,
                ShotIcon::ChevronDown,
                UiRect::new(stroke_r.x + 80.0, stroke_r.y + 9.0, 11.0, 11.0),
                theme.text_secondary,
                theme.accent,
            );
            if self.active_sticker.is_some() || self.bottom_popover == BottomPopover::Stickers {
                canvas.fill_rounded_rect(sticker_r, 6.0, theme.bg_active);
            } else if sticker_r.contains(px, py) {
                canvas.fill_rounded_rect(sticker_r, 6.0, theme.bg_hover);
            }
            draw_icon(
                canvas,
                ShotIcon::Emoji,
                sticker_r.inset(2.0),
                theme.text_primary,
                theme.accent,
            );

            if input.pointer_just_released {
                if fill_r.contains(px, py) {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::ShapeFill {
                        BottomPopover::None
                    } else {
                        BottomPopover::ShapeFill
                    };
                } else if stroke_r.contains(px, py) {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::ShapeStroke {
                        BottomPopover::None
                    } else {
                        BottomPopover::ShapeStroke
                    };
                } else if sticker_r.contains(px, py) {
                    self.bottom_popover = if self.bottom_popover == BottomPopover::Stickers {
                        BottomPopover::None
                    } else {
                        BottomPopover::Stickers
                    };
                }
            }
        }

        match self.bottom_popover {
            BottomPopover::None => {}
            BottomPopover::Pen => {
                let pr = UiRect::new((w - 236.0) * 0.5 - 60.0, bar_y - 282.0, 236.0, 274.0);
                canvas.draw_drop_shadow(pr, 10.0, 10.0, 105);
                RectWidget::rounded_bordered(pr, theme.bg_panel, theme.border, 10.0)
                    .draw(canvas, theme);
                canvas.draw_text(
                    text,
                    "Colores",
                    UiRect::new(pr.x + 14.0, pr.y + 10.0, 100.0, 18.0),
                    theme.text_primary,
                    12.5,
                );
                for (i, &c) in PEN_COLORS.iter().enumerate() {
                    let col = i % 6;
                    let row = i / 6;
                    let cx = pr.x + 26.0 + col as f32 * 36.0;
                    let cy = pr.y + 46.0 + row as f32 * 34.0;
                    if i == self.pen_color_idx {
                        canvas.stroke_circle(cx, cy, 13.0, 2.0, theme.text_primary);
                    }
                    canvas.fill_circle(cx, cy, 10.5, c);
                    if ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() <= 13.0
                        && input.pointer_just_released
                    {
                        self.pen_color_idx = i;
                    }
                }
                canvas.draw_text(
                    text,
                    "Tamaño",
                    UiRect::new(pr.x + 14.0, pr.y + 206.0, 80.0, 18.0),
                    theme.text_primary,
                    12.5,
                );
                let mut sw = self.pen_width;
                let s_rect = UiRect::new(pr.x + 14.0, pr.y + 242.0, pr.w - 28.0, 22.0);
                SliderWidget::new(s_rect, 1.0, 24.0).show(
                    canvas,
                    input,
                    theme,
                    &mut sw,
                    &mut self.slider_drag,
                );
                self.pen_width = sw;
                canvas.draw_line(
                    pr.x + 24.0,
                    pr.y + 230.0,
                    pr.x + pr.w - 24.0,
                    pr.y + 230.0,
                    self.pen_width.min(12.0),
                    self.current_pen_color(),
                );
            }
            BottomPopover::Highlighter => {
                let pr = UiRect::new((w - 236.0) * 0.5 - 20.0, bar_y - 156.0, 236.0, 148.0);
                canvas.draw_drop_shadow(pr, 10.0, 10.0, 105);
                RectWidget::rounded_bordered(pr, theme.bg_panel, theme.border, 10.0)
                    .draw(canvas, theme);
                canvas.draw_text(
                    text,
                    "Colores",
                    UiRect::new(pr.x + 14.0, pr.y + 10.0, 100.0, 18.0),
                    theme.text_primary,
                    12.5,
                );
                for (i, &c) in HIGHLIGHT_COLORS.iter().enumerate() {
                    let cx = pr.x + 26.0 + i as f32 * 36.0;
                    let cy = pr.y + 48.0;
                    if i == self.hl_color_idx {
                        canvas.stroke_circle(cx, cy, 13.0, 2.0, theme.text_primary);
                    }
                    canvas.fill_circle(cx, cy, 10.5, c);
                    if ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() <= 13.0
                        && input.pointer_just_released
                    {
                        self.hl_color_idx = i;
                    }
                }
                canvas.draw_text(
                    text,
                    "Tamaño",
                    UiRect::new(pr.x + 14.0, pr.y + 78.0, 80.0, 18.0),
                    theme.text_primary,
                    12.5,
                );
                let mut hw = self.hl_width;
                let s_rect = UiRect::new(pr.x + 14.0, pr.y + 114.0, pr.w - 28.0, 22.0);
                SliderWidget::new(s_rect, 8.0, 40.0).show(
                    canvas,
                    input,
                    theme,
                    &mut hw,
                    &mut self.slider_drag,
                );
                self.hl_width = hw;
                let hc = self.current_hl_color();
                canvas.draw_line(
                    pr.x + 24.0,
                    pr.y + 104.0,
                    pr.x + pr.w - 24.0,
                    pr.y + 104.0,
                    (self.hl_width * 0.45).clamp(4.0, 14.0),
                    ColorRgba::rgba(hc.r, hc.g, hc.b, 140),
                );
            }
            BottomPopover::Eraser => {
                let er = UiRect::new((w - 212.0) * 0.5, bar_y - 42.0, 212.0, 36.0);
                canvas.draw_drop_shadow(er, 6.0, 5.0, 45);
                RectWidget::rounded_bordered(er, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);
                let btn_r = er.inset(4.0);
                if btn_r.contains(px, py) {
                    canvas.fill_rounded_rect(btn_r, 5.0, theme.bg_hover);
                }
                draw_icon(
                    canvas,
                    ShotIcon::Trash,
                    UiRect::new(btn_r.x + 6.0, btn_r.y + 6.0, 16.0, 16.0),
                    theme.text_primary,
                    theme.accent,
                );
                canvas.draw_text(
                    text,
                    "Borrar todas las revisiones",
                    UiRect::new(btn_r.x + 28.0, btn_r.y + 5.0, btn_r.w - 34.0, 18.0),
                    theme.text_primary,
                    12.0,
                );
                if btn_r.contains(px, py) && input.pointer_just_released {
                    self.clear_all_annotations();
                    self.bottom_popover = BottomPopover::None;
                }
            }
            BottomPopover::ShapeFill | BottomPopover::ShapeStroke => {
                let is_stroke = self.bottom_popover == BottomPopover::ShapeStroke;
                let ph = if is_stroke { 324.0 } else { 268.0 };
                let pr = UiRect::new((w - 236.0) * 0.5 + 80.0, bar_y - 46.0 - ph - 6.0, 236.0, ph);
                canvas.draw_drop_shadow(pr, 10.0, 10.0, 105);
                RectWidget::rounded_bordered(pr, theme.bg_panel, theme.border, 10.0)
                    .draw(canvas, theme);
                canvas.draw_text(
                    text,
                    "Colores",
                    UiRect::new(pr.x + 14.0, pr.y + 10.0, 100.0, 18.0),
                    theme.text_primary,
                    12.5,
                );

                let active_idx = if is_stroke {
                    self.shape_stroke_idx
                } else {
                    self.shape_fill_idx
                };
                for slot in 0..30 {
                    let col = slot % 6;
                    let row = slot / 6;
                    let cx = pr.x + 26.0 + col as f32 * 36.0;
                    let cy = pr.y + 46.0 + row as f32 * 34.0;
                    let is_sel = if slot == 0 {
                        active_idx.is_none()
                    } else {
                        active_idx == Some(slot - 1)
                    };
                    if is_sel {
                        canvas.stroke_circle(cx, cy, 13.0, 2.0, theme.accent);
                    }
                    if slot == 0 {
                        draw_icon(
                            canvas,
                            ShotIcon::NoFill,
                            UiRect::new(cx - 10.0, cy - 10.0, 20.0, 20.0),
                            theme.text_primary,
                            theme.accent,
                        );
                    } else {
                        canvas.fill_circle(cx, cy, 10.5, PEN_COLORS[slot - 1]);
                    }
                    if ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() <= 13.0
                        && input.pointer_just_released
                    {
                        if slot == 0 {
                            if is_stroke {
                                self.shape_stroke_idx = None;
                            } else {
                                self.shape_fill_idx = None;
                            }
                        } else if is_stroke {
                            self.shape_stroke_idx = Some(slot - 1);
                            if self.shape_stroke_opacity == 0.0 {
                                self.shape_stroke_opacity = 1.0;
                            }
                        } else {
                            self.shape_fill_idx = Some(slot - 1);
                            if self.shape_fill_opacity == 0.0 {
                                self.shape_fill_opacity = 0.5;
                            }
                        }
                    }
                }
                canvas.draw_text(
                    text,
                    "Opacidad",
                    UiRect::new(pr.x + 14.0, pr.y + 206.0, 80.0, 18.0),
                    theme.text_primary,
                    12.5,
                );
                let mut op = if is_stroke {
                    self.shape_stroke_opacity
                } else {
                    self.shape_fill_opacity
                };
                SliderWidget::new(
                    UiRect::new(pr.x + 14.0, pr.y + 230.0, pr.w - 28.0, 22.0),
                    0.0,
                    1.0,
                )
                .show(canvas, input, theme, &mut op, &mut self.slider_drag);
                if is_stroke {
                    self.shape_stroke_opacity = op;
                    canvas.draw_text(
                        text,
                        "Tamaño",
                        UiRect::new(pr.x + 14.0, pr.y + 260.0, 80.0, 18.0),
                        theme.text_primary,
                        12.5,
                    );
                    let mut sw = self.shape_stroke_width;
                    SliderWidget::new(
                        UiRect::new(pr.x + 14.0, pr.y + 286.0, pr.w - 28.0, 22.0),
                        1.0,
                        24.0,
                    )
                    .show(canvas, input, theme, &mut sw, &mut self.slider_drag);
                    self.shape_stroke_width = sw;
                } else {
                    self.shape_fill_opacity = op;
                }
            }
            BottomPopover::OcrQuickRedact => {
                let rr = UiRect::new((w - 256.0) * 0.5 + 85.0, bar_y - 198.0, 256.0, 150.0);
                canvas.draw_drop_shadow(rr, 6.0, 5.0, 45);
                RectWidget::rounded_bordered(rr, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);
                let r1 = UiRect::new(rr.x + 4.0, rr.y + 4.0, rr.w - 8.0, 26.0);
                let r2 = UiRect::new(rr.x + 4.0, rr.y + 32.0, rr.w - 8.0, 26.0);
                let r3 = UiRect::new(rr.x + 4.0, rr.y + 60.0, rr.w - 8.0, 26.0);
                let r4 = UiRect::new(rr.x + 4.0, rr.y + 88.0, rr.w - 8.0, 26.0);
                let r5 = UiRect::new(rr.x + 4.0, rr.y + 116.0, rr.w - 8.0, 26.0);
                for (r, lbl, checked) in [
                    (r1, "Direcciones de correo electrónico", self.redact_emails),
                    (r2, "Números de teléfono", self.redact_phones),
                    (r3, "Tarjetas bancarias (Luhn)", self.redact_cards),
                    (r4, "Claves / tokens API", self.redact_tokens),
                ] {
                    if r.contains(px, py) {
                        canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                    }
                    if checked {
                        draw_icon(
                            canvas,
                            ShotIcon::Check,
                            UiRect::new(r.x + 6.0, r.y + 5.0, 16.0, 16.0),
                            theme.accent,
                            theme.accent,
                        );
                    }
                    canvas.draw_text(
                        text,
                        lbl,
                        UiRect::new(r.x + 26.0, r.y + 4.0, r.w - 30.0, 18.0),
                        theme.text_primary,
                        12.0,
                    );
                }
                if r5.contains(px, py) {
                    canvas.fill_rounded_rect(r5, 5.0, theme.bg_hover);
                }
                canvas.draw_text(
                    text,
                    "Quitar todas las marcas de tapar",
                    UiRect::new(r5.x + 26.0, r5.y + 4.0, r5.w - 30.0, 18.0),
                    theme.text_primary,
                    12.0,
                );
                if input.pointer_just_released {
                    if r1.contains(px, py) {
                        self.redact_emails = !self.redact_emails;
                    } else if r2.contains(px, py) {
                        self.redact_phones = !self.redact_phones;
                    } else if r3.contains(px, py) {
                        self.redact_cards = !self.redact_cards;
                    } else if r4.contains(px, py) {
                        self.redact_tokens = !self.redact_tokens;
                    } else if r5.contains(px, py) {
                        self.remove_all_redactions();
                        self.bottom_popover = BottomPopover::None;
                    }
                }
            }
            BottomPopover::Stickers => {
                let sr = UiRect::new((w - 474.0) * 0.5 + 8.0, bar_y - 166.0, 196.0, 118.0);
                canvas.draw_drop_shadow(sr, 8.0, 6.0, 60);
                RectWidget::rounded_bordered(sr, theme.bg_panel, theme.border, 8.0)
                    .draw(canvas, theme);
                canvas.draw_text(
                    text,
                    "Emojis y adhesivos",
                    UiRect::new(sr.x + 12.0, sr.y + 8.0, sr.w - 24.0, 18.0),
                    theme.text_primary,
                    12.0,
                );
                for (i, &sk) in StickerKind::ALL.iter().enumerate() {
                    let col = i % 4;
                    let row = i / 4;
                    let cell = UiRect::new(
                        sr.x + 12.0 + col as f32 * 44.0,
                        sr.y + 30.0 + row as f32 * 40.0,
                        38.0,
                        36.0,
                    );
                    if self.active_sticker == Some(sk) {
                        canvas.fill_rounded_rect(cell, 6.0, theme.bg_active);
                        canvas.stroke_rounded_rect(cell, 6.0, 1.0, theme.accent);
                    } else if cell.contains(px, py) {
                        canvas.fill_rounded_rect(cell, 6.0, theme.bg_hover);
                    }
                    draw_sticker(
                        canvas.pixmap_mut(),
                        sk,
                        cell.x + cell.w * 0.5,
                        cell.y + cell.h * 0.5,
                        13.0,
                    );
                    if cell.contains(px, py) && input.pointer_just_released {
                        self.active_sticker = Some(sk);
                        self.bottom_popover = BottomPopover::None;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_open_modal(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        w: f32,
        h: f32,
    ) {
        canvas.fill_rect(UiRect::new(0.0, 0.0, w, h), ColorRgba::rgba(0, 0, 0, 130));
        let mr = UiRect::new((w - 460.0) * 0.5, (h - 360.0) * 0.5, 460.0, 360.0);
        canvas.draw_drop_shadow(mr, 12.0, 12.0, 120);
        RectWidget::rounded_bordered(mr, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);
        canvas.draw_text(
            text,
            "Abrir archivo de imagen",
            UiRect::new(mr.x + 16.0, mr.y + 12.0, 260.0, 22.0),
            theme.text_primary,
            15.0,
        );

        let inp_r = UiRect::new(mr.x + 16.0, mr.y + 44.0, mr.w - 110.0, 32.0);
        let res = TextInputWidget {
            rect: inp_r,
            placeholder: "/ruta/a/imagen.png",
            password_mode: false,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.open_path_input);

        if (ButtonWidget {
            rect: UiRect::new(inp_r.x + inp_r.w + 8.0, inp_r.y, 70.0, 32.0),
            label: "Abrir",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.open_path_input.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            || (res.submitted && !self.open_path_input.is_empty())
        {
            let p = PathBuf::from(self.open_path_input.as_str());
            self.request_action(PendingAction::OpenImage(p));
        }

        let mut chosen: Option<PathBuf> = None;
        for (i, p) in self.open_files.iter().take(7).enumerate() {
            let ir = UiRect::new(
                mr.x + 16.0,
                mr.y + 88.0 + i as f32 * 30.0,
                mr.w - 32.0,
                28.0,
            );
            let hov = ir.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hov {
                canvas.fill_rounded_rect(ir, 5.0, theme.bg_hover);
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("imagen");
            canvas.draw_text(text, name, ir.inset(5.0), theme.text_primary, 12.5);
            if hov && input.pointer_just_released {
                chosen = Some(p.clone());
            }
        }
        if let Some(p) = chosen {
            self.request_action(PendingAction::OpenImage(p));
        }

        if (ButtonWidget {
            rect: UiRect::new(mr.x + mr.w - 104.0, mr.y + mr.h - 42.0, 88.0, 30.0),
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.open_modal = false;
        }
    }

    fn render_settings_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let (px, py) = input.pointer_pos;

        let csd_h = self.csd_h();
        let back_r = UiRect::new(14.0, 12.0 + csd_h, 34.0, 34.0);
        if back_r.contains(px, py) {
            canvas.fill_rounded_rect(back_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::BackArrow,
            back_r.inset(7.0),
            theme.text_primary,
            theme.accent,
        );
        canvas.draw_text(
            text,
            "Configuración",
            UiRect::new(56.0, 15.0 + csd_h, 220.0, 28.0),
            theme.text_primary,
            20.0,
        );
        if back_r.contains(px, py) && input.pointer_just_released {
            self.view_mode = ViewMode::Workspace;
            return;
        }

        if input.scroll_delta_y_precise.abs() > 0.01 {
            self.settings_scroll =
                (self.settings_scroll - input.scroll_delta_y_precise * 0.6).max(0.0);
        }

        let wide = w >= 820.0;
        let col_w = if wide {
            (w - 300.0).min(640.0)
        } else {
            (w - 40.0).max(260.0)
        };
        let col_x = 24.0;
        let mut y = 62.0 + csd_h - self.settings_scroll;
        let mut changed = false;

        let draw_toggle_card = |canvas: &mut SurfaceCanvas,
                                text: &mut TextEngine,
                                title: &str,
                                sub: &str,
                                y: f32,
                                val: &mut bool|
         -> bool {
            let r = UiRect::new(col_x, y, col_w, 60.0);
            RectWidget::rounded_bordered(r, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);
            canvas.draw_text(
                text,
                title,
                UiRect::new(r.x + 14.0, r.y + 10.0, r.w - 110.0, 20.0),
                theme.text_primary,
                13.0,
            );
            canvas.draw_text(
                text,
                sub,
                UiRect::new(r.x + 14.0, r.y + 32.0, r.w - 110.0, 18.0),
                theme.text_secondary,
                11.5,
            );
            let lbl = if *val { "Activado" } else { "Desactivado" };
            ToggleSwitchWidget::new(UiRect::new(r.x + r.w - 96.0, r.y + 18.0, 82.0, 24.0), lbl)
                .show(canvas, text, input, theme, val)
                .toggled
        };

        canvas.draw_text(
            text,
            "Recorte y captura",
            UiRect::new(col_x, y, col_w, 22.0),
            theme.text_primary,
            14.0,
        );
        y += 28.0;
        changed |= draw_toggle_card(
            canvas,
            text,
            "Copiar cambios automáticamente",
            "Las ediciones de la captura de pantalla se copian automáticamente en el portapapeles",
            y,
            &mut self.settings.auto_copy_edits,
        );
        y += 66.0;
        let shots_sub = CycleArena::alloc_fmt(
            bump,
            format_args!("Carpeta: {}", self.settings.screenshots_dir.display()),
        );
        changed |= draw_toggle_card(
            canvas,
            text,
            "Guardar automáticamente capturas de pantalla originales",
            shots_sub,
            y,
            &mut self.settings.auto_save_screenshots,
        );
        if (ButtonWidget {
            rect: UiRect::new(col_x + col_w - 208.0, y + 32.0, 80.0, 24.0),
            label: "Cambiar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            match crate::portal::choose_folder(&self.settings.screenshots_dir) {
                Ok(Some(path)) => {
                    self.settings.screenshots_dir = path;
                    changed = true;
                }
                Ok(None) => {}
                Err(e) => {
                    self.set_status(&e);
                    self.editing_shots_dir = true;
                    self.editing_rec_dir = false;
                    self.dir_input = InlineStr::from_str_truncate(
                        &self.settings.screenshots_dir.to_string_lossy(),
                    );
                }
            }
        }
        if (ButtonWidget {
            rect: UiRect::new(col_x + col_w - 122.0, y + 32.0, 110.0, 24.0),
            label: "Abrir carpeta",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            Self::open_folder_in_fm(&self.settings.screenshots_dir);
        }
        y += 66.0;
        if self.editing_shots_dir {
            let er = UiRect::new(col_x, y, col_w, 42.0);
            RectWidget::rounded_bordered(er, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);
            let ir = UiRect::new(er.x + 10.0, er.y + 7.0, er.w - 104.0, 28.0);
            let tr = TextInputWidget {
                rect: ir,
                placeholder: "/ruta/capturas",
                password_mode: false,
                focused: true,
            }
            .show(canvas, text, input, theme, bump, &mut self.dir_input);
            let apply_r = UiRect::new(ir.x + ir.w + 8.0, er.y + 7.0, 76.0, 28.0);
            let apply_clicked = (ButtonWidget {
                rect: apply_r,
                label: "Aplicar",
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked;
            if apply_clicked || tr.submitted {
                let raw = self.dir_input.as_str().trim();
                let path = PathBuf::from(raw);
                if !path.is_absolute() {
                    self.set_status("Escribí una ruta absoluta para la carpeta");
                } else {
                    match std::fs::create_dir_all(&path) {
                        Ok(()) => {
                            self.settings.screenshots_dir = path;
                            changed = true;
                            self.editing_shots_dir = false;
                        }
                        Err(e) => self.set_status_fmt(format_args!("No se pudo usar esa carpeta: {e}")),
                    }
                }
            }
            y += 48.0;
        }
        changed |= draw_toggle_card(
            canvas,
            text,
            "Varias ventanas",
            "Abre las nuevas capturas en una ventana independiente en lugar de reemplazar la actual",
            y,
            &mut self.settings.multi_window,
        );
        y += 66.0;
        changed |= draw_toggle_card(
            canvas,
            text,
            "Pedir que se guarden las capturas de pantalla editadas",
            "Avisar antes de descartar cambios sin guardar",
            y,
            &mut self.settings.prompt_save_edited,
        );
        y += 66.0;
        changed |= draw_toggle_card(
            canvas,
            text,
            "Agregar borde a cada captura de pantalla",
            "Dibuja un marco sutil alrededor de las nuevas capturas",
            y,
            &mut self.settings.add_border,
        );
        let exp_r = UiRect::new(col_x + col_w - 130.0, y + 18.0, 26.0, 24.0);
        if exp_r.contains(px, py) {
            canvas.fill_rounded_rect(exp_r, 5.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            if self.border_expanded {
                ShotIcon::ChevronUp
            } else {
                ShotIcon::ChevronDown
            },
            exp_r.inset(5.0),
            theme.text_primary,
            theme.accent,
        );
        if exp_r.contains(px, py) && input.pointer_just_released {
            self.border_expanded = !self.border_expanded;
        }
        y += 66.0;
        if self.border_expanded {
            let br = UiRect::new(col_x, y, col_w, 86.0);
            RectWidget::rounded_bordered(br, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);
            canvas.draw_text(
                text,
                "Color del borde",
                UiRect::new(br.x + 14.0, br.y + 10.0, 120.0, 18.0),
                theme.text_secondary,
                12.0,
            );
            let swatches = [
                ColorRgba::rgb(0x64, 0x74, 0x8B),
                ColorRgba::rgb(0x00, 0x00, 0x00),
                ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                ColorRgba::rgb(0xDC, 0x26, 0x26),
                ColorRgba::rgb(0xEA, 0x58, 0x0C),
                ColorRgba::rgb(0x16, 0xA3, 0x4A),
                ColorRgba::rgb(0x25, 0x63, 0xEB),
                ColorRgba::rgb(0x7C, 0x3A, 0xED),
            ];
            for (i, c) in swatches.iter().enumerate() {
                let cx = br.x + 146.0 + i as f32 * 26.0;
                let cy = br.y + 19.0;
                if self.settings.border_color == *c {
                    canvas.stroke_circle(cx, cy, 10.5, 2.0, theme.accent);
                }
                canvas.fill_circle(cx, cy, 8.0, *c);
                if ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() <= 11.0
                    && input.pointer_just_released
                {
                    self.settings.border_color = *c;
                    changed = true;
                }
            }
            let bw_lbl = CycleArena::alloc_fmt(
                bump,
                format_args!("Grosor: {} px", self.settings.border_width),
            );
            canvas.draw_text(
                text,
                bw_lbl,
                UiRect::new(br.x + 14.0, br.y + 46.0, 110.0, 18.0),
                theme.text_secondary,
                12.0,
            );
            let mut bw = self.settings.border_width as f32;
            if SliderWidget::new(
                UiRect::new(br.x + 132.0, br.y + 45.0, br.w - 148.0, 22.0),
                1.0,
                12.0,
            )
            .show(canvas, input, theme, &mut bw, &mut self.slider_drag)
            .changed
            {
                let nw = (bw.round() as u32).clamp(1, 12);
                if nw != self.settings.border_width {
                    self.settings.border_width = nw;
                    changed = true;
                }
            }
            y += 92.0;
        }
        changed |= draw_toggle_card(
            canvas,
            text,
            "Corrector de color HDR",
            "Reduce altas luces en la imagen capturada; no recupera detalles ya saturados",
            y,
            &mut self.settings.hdr_color_corrector,
        );
        y += 76.0;

        canvas.draw_text(
            text,
            "Grabación de pantalla",
            UiRect::new(col_x, y, col_w, 22.0),
            theme.text_primary,
            14.0,
        );
        y += 28.0;
        let recs_sub = CycleArena::alloc_fmt(
            bump,
            format_args!("Carpeta: {}", self.settings.recordings_dir.display()),
        );
        changed |= draw_toggle_card(
            canvas,
            text,
            "Guardar grabaciones de pantalla automáticamente",
            recs_sub,
            y,
            &mut self.settings.auto_save_recordings,
        );
        if (ButtonWidget {
            rect: UiRect::new(col_x + col_w - 208.0, y + 32.0, 80.0, 24.0),
            label: "Cambiar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            match crate::portal::choose_folder(&self.settings.recordings_dir) {
                Ok(Some(path)) => {
                    self.settings.recordings_dir = path;
                    changed = true;
                }
                Ok(None) => {}
                Err(e) => {
                    self.set_status(&e);
                    self.editing_rec_dir = true;
                    self.editing_shots_dir = false;
                    self.dir_input = InlineStr::from_str_truncate(
                        &self.settings.recordings_dir.to_string_lossy(),
                    );
                }
            }
        }
        if (ButtonWidget {
            rect: UiRect::new(col_x + col_w - 122.0, y + 32.0, 110.0, 24.0),
            label: "Abrir carpeta",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            Self::open_folder_in_fm(&self.settings.recordings_dir);
        }
        y += 66.0;
        if self.editing_rec_dir {
            let er = UiRect::new(col_x, y, col_w, 42.0);
            RectWidget::rounded_bordered(er, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);
            let ir = UiRect::new(er.x + 10.0, er.y + 7.0, er.w - 104.0, 28.0);
            let tr = TextInputWidget {
                rect: ir,
                placeholder: "/ruta/grabaciones",
                password_mode: false,
                focused: true,
            }
            .show(canvas, text, input, theme, bump, &mut self.dir_input);
            let apply_r = UiRect::new(ir.x + ir.w + 8.0, er.y + 7.0, 76.0, 28.0);
            let apply_clicked = (ButtonWidget {
                rect: apply_r,
                label: "Aplicar",
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked;
            if apply_clicked || tr.submitted {
                let raw = self.dir_input.as_str().trim();
                let path = PathBuf::from(raw);
                if !path.is_absolute() {
                    self.set_status("Escribí una ruta absoluta para la carpeta");
                } else {
                    match std::fs::create_dir_all(&path) {
                        Ok(()) => {
                            self.settings.recordings_dir = path;
                            changed = true;
                            self.editing_rec_dir = false;
                        }
                        Err(e) => self.set_status_fmt(format_args!("No se pudo usar esa carpeta: {e}")),
                    }
                }
            }
            y += 48.0;
        }
        changed |= draw_toggle_card(
            canvas,
            text,
            "Incluir entrada de micrófono de forma predeterminada",
            "Activa el micrófono al iniciar una nueva grabación de pantalla",
            y,
            &mut self.settings.record_mic,
        );
        y += 66.0;
        changed |= draw_toggle_card(
            canvas,
            text,
            "Incluir audio del sistema de forma predeterminada",
            "Captura el sonido del escritorio al grabar vídeo",
            y,
            &mut self.settings.record_system_audio,
        );
        y += 76.0;

        canvas.draw_text(
            text,
            "Apariencia — Tema de la aplicación",
            UiRect::new(col_x, y, col_w, 22.0),
            theme.text_primary,
            14.0,
        );
        y += 28.0;
        let tr = UiRect::new(col_x, y, col_w, 108.0);
        RectWidget::rounded_bordered(tr, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);
        for (i, (pref, lbl)) in [
            (ThemePreference::Light, "Claro"),
            (ThemePreference::Dark, "Oscuro"),
            (ThemePreference::System, "Usar configuración del sistema"),
        ]
        .iter()
        .enumerate()
        {
            if RadioWidget::new(
                UiRect::new(
                    tr.x + 14.0,
                    tr.y + 10.0 + i as f32 * 30.0,
                    tr.w - 28.0,
                    26.0,
                ),
                lbl,
                self.settings.theme_pref == *pref,
            )
            .show(canvas, text, input, theme)
            .toggled
            {
                self.settings.theme_pref = *pref;
                changed = true;
            }
        }

        let content_height = y + self.settings_scroll + 28.0;
        self.settings_scroll = self
            .settings_scroll
            .clamp(0.0, (content_height - h).max(0.0));
        if changed {
            self.settings.save();
        }
        if !self.status_msg.as_str().is_empty() {
            canvas.draw_text(
                text,
                self.status_msg.as_str(),
                UiRect::new(24.0, h - 24.0, col_w, 20.0),
                theme.text_secondary,
                11.0,
            );
        }

        if wide {
            let ax = col_x + col_w + 28.0;
            let aw = (w - ax - 24.0).max(180.0);
            canvas.draw_text(
                text,
                "Acerca de esta aplicación",
                UiRect::new(ax, 62.0, aw, 22.0),
                theme.text_primary,
                14.0,
            );
            let info = CycleArena::alloc_fmt(
                bump,
                format_args!("Herramienta Recortes — ArenaDE\nRust puro (#![forbid(unsafe_code)])\nConfig: ~/.config/arenade/shot.conf"),
            );
            canvas.draw_text_wrapped(
                text,
                info,
                UiRect::new(ax, 92.0, aw, 90.0),
                theme.text_secondary,
                12.0,
                18.0,
                TextAlign::Left,
                4,
            );
        }
        let _ = h;
    }
}

pub fn run_snipping_window(
    settings: &mut ShotSettings,
    image_path: Option<&Path>,
) -> Result<WindowAction, String> {
    let loaded = match image_path {
        Some(p) => {
            let pm = load_image_any_format(p)?;
            let comp = pm.clone();
            Some(LoadedImage {
                path: p.to_path_buf(),
                base_pixmap: pm,
                composited: comp,
                dirty: false,
            })
        }
        None => None,
    };
    let exit_out = Rc::new(RefCell::new(WindowAction::Exit));
    let app = SnippingApp::new(settings.clone(), loaded, exit_out.clone());
    let win_cfg = XdgWindowConfig {
        title: "Herramienta Recortes — ArenaDE",
        app_id: "rx-shot",
        width: 980,
        height: 640,
        resizable: true,
    };
    struct Wrapper {
        inner: SnippingApp,
    }
    impl XdgAppHandler for Wrapper {
        fn set_waker(&mut self, waker: core_ui::WakeHandle) {
            self.inner.set_waker(waker);
        }

        fn poll_background(&mut self) -> bool {
            self.inner.poll_background()
        }

        fn on_config_reload(&mut self, cfg: &ArenaConfig) {
            self.inner
                .icon_cache
                .set_theme(cfg.effective_panel_icon_theme());
        }

        fn on_window_state(&mut self, maximized: bool, client_decorations: bool) {
            self.inner.is_maximized = maximized;
            self.inner.client_decorations = client_decorations;
        }

        fn take_window_command(&mut self) -> Option<WindowCommand> {
            self.inner.pending_window_cmd.take()
        }

        fn close_requested(&mut self) -> bool {
            self.inner
                .request_action(PendingAction::Window(WindowAction::Exit))
        }

        fn frame(
            &mut self,
            canvas: &mut SurfaceCanvas,
            text: &mut TextEngine,
            input: &InputState,
            theme: &Theme,
            bump: &Bump,
        ) -> bool {
            let cont = self.inner.frame(canvas, text, input, theme, bump);
            if !matches!(*self.inner.exit_out.borrow(), WindowAction::Exit) {
                return false;
            }
            cont && !self.inner.close_approved
        }
    }
    let wrapper = Wrapper { inner: app };
    run_xdg_app_csd(win_cfg, wrapper).map_err(|e| format!("Wayland error: {e}"))?;
    *settings = ShotSettings::load();
    let act = exit_out.borrow().clone();
    Ok(act)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_picker_encodes_the_selected_image_format() {
        let mut snapshot = Pixmap::new(3, 2).unwrap();
        snapshot.fill(tiny_skia::Color::from_rgba8(120, 60, 30, 255));
        for (format, expected) in [
            (SaveFormat::Png, image::ImageFormat::Png),
            (SaveFormat::Jpg, image::ImageFormat::Jpeg),
        ] {
            let bytes = SnippingApp::encode_composited_bytes(&snapshot, format).unwrap();
            assert_eq!(image::guess_format(&bytes).unwrap(), expected);
            let decoded = image::load_from_memory(&bytes).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
    }

    fn loaded_test_app(width: u32, height: u32) -> SnippingApp {
        let pm = Pixmap::new(width, height).unwrap();
        SnippingApp::new(
            ShotSettings {
                auto_copy_edits: false,
                ..ShotSettings::default()
            },
            Some(LoadedImage {
                path: PathBuf::new(),
                base_pixmap: pm.clone(),
                composited: pm,
                dirty: false,
            }),
            Rc::new(RefCell::new(WindowAction::Exit)),
        )
    }

    #[test]
    fn zoomed_image_does_not_paint_over_toolbars() {
        let mut app = loaded_test_app(2000, 1000);
        app.zoom_fit = false;
        app.zoom_factor = 1.0;
        app.image
            .as_mut()
            .unwrap()
            .composited
            .fill(tiny_skia::Color::WHITE);
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        canvas.clear(ColorRgba::rgb(1, 2, 3));
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        app.render_canvas_viewport(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &theme,
            UiRect::new(0.0, 48.0, 980.0, 500.0),
        );
        assert_eq!(&canvas.pixmap().data()[0..4], &[1, 2, 3, 255]);
        let offset = (300 * 980 + 400) * 4;
        assert_eq!(
            &canvas.pixmap().data()[offset..offset + 4],
            &[255, 255, 255, 255]
        );
    }

    #[test]
    fn shape_uses_release_position_and_paints_without_an_extra_event() {
        let mut app = loaded_test_app(64, 64);
        app.active_tool = ActiveTool::Shapes;
        app.shape_kind = ShapeKind::Line;
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let view = UiRect::new(0.0, 48.0, 980.0, 500.0);
        let press = InputState {
            pointer_pos: (470.0, 280.0),
            pointer_pressed: true,
            pointer_just_pressed: true,
            ..InputState::new()
        };
        app.render_canvas_viewport(&mut canvas, &mut text, &press, &theme, view);
        let release = InputState {
            pointer_pos: (510.0, 310.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        app.render_canvas_viewport(&mut canvas, &mut text, &release, &theme, view);
        assert_eq!(app.ops.len(), 1);
        match &app.ops[0] {
            AnnotationOp::Line { x0, y0, x1, y1, .. } => {
                assert!(x1 - x0 > 30.0);
                assert!(y1 - y0 > 20.0);
            }
            _ => panic!("expected line"),
        }
        assert!(!app.needs_recomposite);
        assert!(app
            .image
            .as_ref()
            .unwrap()
            .composited
            .data()
            .iter()
            .any(|b| *b != 0));
    }

    #[test]
    fn zoom_starts_from_the_fitted_image_scale() {
        let mut app = loaded_test_app(2000, 1000);
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        app.render_canvas_viewport(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            UiRect::new(0.0, 48.0, 980.0, 500.0),
        );
        let fitted = app.zoom_factor;
        assert!(fitted < 0.5);
        app.change_zoom(1.25);
        assert!((app.zoom_factor - fitted * 1.25).abs() < 0.001);
        app.change_zoom(1.0 / 1.25);
        assert!((app.zoom_factor - fitted).abs() < 0.001);
    }

    #[test]
    fn crop_handles_images_smaller_than_sixteen_pixels() {
        let mut app = loaded_test_app(4, 4);
        app.enter_crop_mode();
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let view = UiRect::new(0.0, 48.0, 980.0, 500.0);
        app.crop_drag = CropDrag::TL;
        app.crop_orig = app.crop_rect;
        let input = InputState {
            pointer_pressed: true,
            pointer_pos: (490.0, 298.0),
            ..InputState::new()
        };
        app.render_canvas_viewport(&mut canvas, &mut text, &input, &theme, view);
        app.apply_crop();
        assert_eq!(app.image.as_ref().unwrap().base_pixmap.width(), 4);
        assert_eq!(app.image.as_ref().unwrap().base_pixmap.height(), 4);
    }

    #[test]
    fn unsaved_changes_guard_quit_new_capture_and_open_image() {
        let mut app = loaded_test_app(64, 64);
        app.settings.prompt_save_edited = true;
        app.image.as_mut().unwrap().dirty = true;
        assert!(!app.request_action(PendingAction::Window(WindowAction::Exit)));
        assert!(!app.close_approved);
        assert!(app.pending_action.is_some());
        app.pending_action = None;
        assert!(
            !app.request_action(PendingAction::Window(WindowAction::StartCapture {
                kind: CaptureKind::Photo,
                mode: CaptureMode::Rectangle,
                delay_secs: 3,
            }))
        );
        assert!(!app.close_approved);
        app.pending_action = None;
        assert!(!app.request_action(PendingAction::OpenImage(PathBuf::from("/missing.png"))));
        assert_eq!(app.image.as_ref().unwrap().base_pixmap.width(), 64);
        app.pending_action = None;
        app.image.as_mut().unwrap().dirty = false;
        assert!(app.request_action(PendingAction::Window(WindowAction::Exit)));
        assert!(app.close_approved);
    }

    #[test]
    fn file_chooser_consumes_workspace_shortcuts_and_toolbar_clicks() {
        let mut app = loaded_test_app(64, 64);
        app.open_modal = true;
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let input = InputState {
            pointer_pos: (50.0, 20.0),
            pointer_just_released: true,
            captured_shortcut: InlineStr::from_str_truncate("Control+N"),
            ..InputState::new()
        };
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(app.open_modal);
        assert!(!app.close_approved);
        assert!(matches!(*app.exit_out.borrow(), WindowAction::Exit));
    }

    #[test]
    fn saving_jpeg_source_creates_png_without_overwriting_original() {
        let dir = std::env::temp_dir().join(format!("rx-shot-save-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("source.jpg");
        std::fs::write(&original, b"original jpeg data").unwrap();
        let mut app = loaded_test_app(16, 16);
        app.settings.screenshots_dir = dir.clone();
        app.image.as_mut().unwrap().path = original.clone();
        let saved = app.save_current_to_disk().unwrap();
        assert_ne!(saved, original);
        assert!(Pixmap::load_png(&saved).is_ok());
        assert_eq!(std::fs::read(&original).unwrap(), b"original jpeg data");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gaussian_blur_3pass_smooths_sharp_edge_and_stays_inside_rect() {
        let mut pm = Pixmap::new(32, 32).unwrap();
        for y in 0..32 {
            for x in 0..32 {
                let i = (y * 32 + x) * 4;
                let v = if x < 16 { 0 } else { 255 };
                pm.data_mut()[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let original = pm.data().to_vec();
        apply_gaussian_blur_3pass(&mut pm, 8.0, 8.0, 24.0, 24.0, 3);
        let left_edge = pm.data()[(16 * 32 + 15) * 4];
        let right_edge = pm.data()[(16 * 32 + 16) * 4];
        assert!(left_edge > 20 && left_edge < 235, "left_edge={left_edge}");
        assert!(
            right_edge > 20 && right_edge < 235,
            "right_edge={right_edge}"
        );
        for y in 0..32 {
            for x in 0..32 {
                if !(8..24).contains(&x) || !(8..24).contains(&y) {
                    let i = (y * 32 + x) * 4;
                    assert_eq!(&pm.data()[i..i + 4], &original[i..i + 4]);
                }
            }
        }
    }

    #[test]
    fn undo_redo_eraser_and_crop_work_cleanly() {
        let mut pm = Pixmap::new(64, 64).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(20, 30, 40, 255));
        let exit_out = Rc::new(RefCell::new(WindowAction::Exit));
        let mut app = SnippingApp::new(
            ShotSettings::default(),
            Some(LoadedImage {
                path: PathBuf::new(),
                base_pixmap: pm.clone(),
                composited: pm,
                dirty: false,
            }),
            exit_out,
        );
        app.settings.auto_copy_edits = false;

        app.commit_op(AnnotationOp::Rect {
            x0: 10.0,
            y0: 10.0,
            x1: 30.0,
            y1: 30.0,
            fill: None,
            stroke: Some(ColorRgba::rgb(255, 0, 0)),
            width: 3.0,
        });
        assert_eq!(app.ops.len(), 1);
        app.undo();
        assert_eq!(app.ops.len(), 0);
        app.redo();
        assert_eq!(app.ops.len(), 1);

        app.crop_mode = true;
        app.crop_rect = UiRect::new(8.0, 8.0, 32.0, 32.0);
        app.apply_crop();
        let img = app.image.as_ref().unwrap();
        assert_eq!(img.base_pixmap.width(), 32);
        assert_eq!(img.base_pixmap.height(), 32);
        app.undo();
        assert_eq!(app.image.as_ref().unwrap().base_pixmap.width(), 64);
    }

    #[test]
    fn frame_renders_empty_and_loaded_states_without_panic() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        let exit_out = Rc::new(RefCell::new(WindowAction::Exit));
        let mut app = SnippingApp::new(ShotSettings::default(), None, exit_out);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }

    #[test]
    fn undo_history_is_bounded_and_committed_cache_reused_while_drawing() {
        let mut app = loaded_test_app(64, 64);
        for i in 0..(MAX_UNDO_HISTORY + 10) {
            app.commit_op(AnnotationOp::Line {
                x0: i as f32,
                y0: 0.0,
                x1: i as f32 + 5.0,
                y1: 5.0,
                color: ColorRgba::rgb(255, 0, 0),
                width: 2.0,
            });
        }
        assert_eq!(app.undo_stack.len(), MAX_UNDO_HISTORY);

        app.recomposite();
        assert!(!app.committed_dirty);
        assert!(app.committed_pixmap.is_some());

        app.active_op = Some(AnnotationOp::Line {
            x0: 1.0,
            y0: 1.0,
            x1: 20.0,
            y1: 20.0,
            color: ColorRgba::rgb(0, 255, 0),
            width: 3.0,
        });
        app.needs_recomposite = true;
        app.recomposite();
        assert!(!app.committed_dirty);
        assert!(!app.needs_recomposite);
    }
}
