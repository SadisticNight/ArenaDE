//! Fullscreen Wayland `Layer::Overlay` capture bar (Windows 11 `Win+Shift+S` style).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena};
use core_ui::wayland::{Anchor, KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig};
use core_ui::{
    run_layer_app, ColorRgba, InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme,
    UiRect,
};
use tiny_skia::{
    LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

use crate::icons::{draw_icon, ShotIcon};
use crate::settings::{CaptureKind, CaptureMode};
use crate::wayland_capture::WindowCandidate;
use crate::{normalize_selection, SelectionRect};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OverlayTool {
    Capture,
    Eyedropper,
    OcrRegion,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InlineTool {
    Pen,
    Arrow,
    Eraser,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InlineAction {
    Copy,
    Save,
    OpenEditor,
    Pin,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InlineOp {
    Pen {
        points: Vec<(f32, f32)>,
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum OverlayOutcome {
    Cancelled,
    Rect {
        rect: SelectionRect,
        quick_markup: bool,
    },
    Window {
        uuid: String,
        rect: SelectionRect,
        quick_markup: bool,
    },
    Freeform {
        points: Vec<(f32, f32)>,
        quick_markup: bool,
    },
    Fullscreen {
        quick_markup: bool,
    },
    ActiveWindow {
        quick_markup: bool,
    },
    ColorPicked(ColorRgba),
    OcrRegion(SelectionRect),
    RecordRegion(SelectionRect),
    RecordWindow(Option<SelectionRect>),
    InlineFinished {
        rect: SelectionRect,
        ops: Vec<InlineOp>,
        action: InlineAction,
    },
}

pub struct OverlayApp {
    pub kind: CaptureKind,
    pub mode: CaptureMode,
    pub tool: OverlayTool,
    pub quick_markup: bool,
    mode_menu_open: bool,
    frozen: Option<Rc<Pixmap>>,
    windows: Vec<WindowCandidate>,
    surface_size: Rc<Cell<(u32, u32)>>,
    window_press_armed: bool,
    drag_start: Option<(f32, f32)>,
    freeform_pts: Vec<(f32, f32)>,
    copied_hex_until: Option<Instant>,
    inline_sel: Option<SelectionRect>,
    inline_tool: InlineTool,
    inline_ops: Vec<InlineOp>,
    inline_active_op: Option<InlineOp>,
    inline_drawing: bool,
    selection_mask: Option<tiny_skia::Mask>,
    outcome: Rc<RefCell<OverlayOutcome>>,
}

impl OverlayApp {
    pub fn new(
        kind: CaptureKind,
        mode: CaptureMode,
        frozen: Option<Rc<Pixmap>>,
        windows: Vec<WindowCandidate>,
        outcome: Rc<RefCell<OverlayOutcome>>,
    ) -> Self {
        crate::icons::prepare_icons();
        let valid_mode = if kind == CaptureKind::Video
            && !matches!(mode, CaptureMode::Rectangle | CaptureMode::Window)
        {
            CaptureMode::Rectangle
        } else {
            mode
        };
        Self {
            kind,
            mode: valid_mode,
            tool: OverlayTool::Capture,
            quick_markup: false,
            mode_menu_open: false,
            frozen,
            windows,
            surface_size: Rc::new(Cell::new((1, 1))),
            window_press_armed: false,
            drag_start: None,
            freeform_pts: Vec::new(),
            copied_hex_until: None,
            inline_sel: None,
            inline_tool: InlineTool::Pen,
            inline_ops: Vec::new(),
            inline_active_op: None,
            inline_drawing: false,
            selection_mask: None,
            outcome,
        }
    }

    fn window_under_cursor(&self, px: f32, py: f32) -> Option<&WindowCandidate> {
        self.windows.iter().find(|w| {
            let x0 = w.rect.x as f32;
            let y0 = w.rect.y as f32;
            let x1 = x0 + w.rect.w as f32;
            let y1 = y0 + w.rect.h as f32;
            px >= x0 && px <= x1 && py >= y0 && py <= y1
        })
    }

    fn mode_icon(&self) -> ShotIcon {
        match self.mode {
            CaptureMode::Rectangle => ShotIcon::ModeRect,
            CaptureMode::Window => ShotIcon::ModeWindow,
            CaptureMode::Fullscreen => ShotIcon::ModeFullscreen,
            CaptureMode::Freeform => ShotIcon::ModeFreeform,
        }
    }

    fn sample_frozen(&self, sx: f32, sy: f32, surf_w: f32, surf_h: f32) -> ColorRgba {
        let Some(ref pm) = self.frozen else {
            return ColorRgba::rgb(0x20, 0x20, 0x24);
        };
        let px = ((sx / surf_w.max(1.0)) * pm.width() as f32)
            .floor()
            .clamp(0.0, (pm.width().saturating_sub(1)) as f32) as u32;
        let py = ((sy / surf_h.max(1.0)) * pm.height() as f32)
            .floor()
            .clamp(0.0, (pm.height().saturating_sub(1)) as f32) as u32;
        let i = ((py * pm.width() + px) * 4) as usize;
        let d = pm.data();
        if i + 3 < d.len() {
            ColorRgba::rgb(d[i], d[i + 1], d[i + 2])
        } else {
            ColorRgba::rgb(0, 0, 0)
        }
    }

    fn draw_un_dimmed_rect(&mut self, canvas: &mut SurfaceCanvas, sel: SelectionRect, w: f32, h: f32) {
        let Some(ref pm) = self.frozen else {
            canvas.fill_rect(
                UiRect::new(sel.x as f32, sel.y as f32, sel.w as f32, sel.h as f32),
                ColorRgba::rgba(255, 255, 255, 24),
            );
            return;
        };
        let sx = pm.width() as f32 / w.max(1.0);
        let sy = pm.height() as f32 / h.max(1.0);
        let cw = canvas.width();
        let ch = canvas.height();
        let mask_size_changed = self
            .selection_mask
            .as_ref()
            .is_none_or(|m| m.width() != cw || m.height() != ch);
        if mask_size_changed {
            self.selection_mask = tiny_skia::Mask::new(cw, ch);
        }
        if let Some(mask) = self.selection_mask.as_mut() {
            mask.data_mut().fill(0);
            let stride = cw as usize;
            let x0 = sel.x.max(0).min(cw as i32) as usize;
            let x1 = sel.x.saturating_add(sel.w as i32).max(0).min(cw as i32) as usize;
            let y0 = sel.y.max(0).min(ch as i32) as usize;
            let y1 = sel.y.saturating_add(sel.h as i32).max(0).min(ch as i32) as usize;
            if x0 < x1 && y0 < y1 {
                for row in mask.data_mut()[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                    row[x0..x1].fill(255);
                }
            }
        }
        let tf = Transform::from_scale(1.0 / sx, 1.0 / sy);
        canvas.pixmap_mut().draw_pixmap(
            0,
            0,
            pm.as_ref().as_ref(),
            &PixmapPaint::default(),
            tf,
            self.selection_mask.as_ref(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_loupe(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        px: f32,
        py: f32,
        w: f32,
        h: f32,
        theme: &Theme,
        bump: &Bump,
    ) {
        let sampled = self.sample_frozen(px, py, w, h);
        let box_w = 114.0;
        let box_h = 148.0;
        let lx = if px + 18.0 + box_w > w {
            (px - box_w - 14.0).max(4.0)
        } else {
            px + 18.0
        };
        let ly = if py + 18.0 + box_h > h {
            (py - box_h - 14.0).max(4.0)
        } else {
            py + 18.0
        };
        let r = UiRect::new(lx, ly, box_w, box_h);
        canvas.draw_drop_shadow(r, 8.0, 8.0, 95);
        RectWidget::rounded_bordered(r, theme.bg_panel, theme.border, 8.0).draw(canvas, theme);

        // 6x magnifier: 15x15 pixels sampled around (px, py), each rendered at 6x6 px
        let gx = r.x + 12.0;
        let gy = r.y + 10.0;
        let cell = 6.0;
        for row in 0..15 {
            for col in 0..15 {
                let sx = px + (col as f32 - 7.0);
                let sy = py + (row as f32 - 7.0);
                let c = self.sample_frozen(sx, sy, w, h);
                canvas.fill_rect(
                    UiRect::new(gx + col as f32 * cell, gy + row as f32 * cell, cell, cell),
                    c,
                );
            }
        }
        canvas.stroke_rect(UiRect::new(gx, gy, 90.0, 90.0), 1.0, theme.border);
        canvas.stroke_rect(
            UiRect::new(gx + 7.0 * cell, gy + 7.0 * cell, cell, cell),
            1.4,
            theme.accent,
        );

        let swatch = UiRect::new(r.x + 12.0, r.y + 106.0, 16.0, 16.0);
        canvas.fill_rounded_rect(swatch, 3.0, sampled);
        canvas.stroke_rounded_rect(swatch, 3.0, 1.0, theme.border);

        let hex = CycleArena::alloc_fmt(
            bump,
            format_args!("#{:02X}{:02X}{:02X}", sampled.r, sampled.g, sampled.b),
        );
        canvas.draw_text(
            text,
            hex,
            UiRect::new(r.x + 34.0, r.y + 105.0, 72.0, 18.0),
            theme.text_primary,
            12.0,
        );
        let hint = if self
            .copied_hex_until
            .is_some_and(|until| Instant::now() < until)
        {
            "Copiado!"
        } else {
            "C: copiar HEX"
        };
        canvas.draw_text(
            text,
            hint,
            UiRect::new(r.x + 12.0, r.y + 126.0, 92.0, 16.0),
            theme.text_secondary,
            10.5,
        );
    }
}

fn draw_inline_op(pm: &mut Pixmap, op: &InlineOp, sx: f32, sy: f32, ox: f32, oy: f32) {
    let scale = ((sx + sy) * 0.5).max(0.1);
    match op {
        InlineOp::Pen {
            points,
            color,
            width,
        } => {
            if points.is_empty() {
                return;
            }
            let mut pb = PathBuilder::new();
            pb.move_to((points[0].0 + ox) * sx, (points[0].1 + oy) * sy);
            for &(x, y) in &points[1..] {
                pb.line_to((x + ox) * sx, (y + oy) * sy);
            }
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: width * scale,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        InlineOp::Arrow {
            x0,
            y0,
            x1,
            y1,
            color,
            width,
        } => {
            let ax0 = (x0 + ox) * sx;
            let ay0 = (y0 + oy) * sy;
            let ax1 = (x1 + ox) * sx;
            let ay1 = (y1 + oy) * sy;
            let mut pb = PathBuilder::new();
            pb.move_to(ax0, ay0);
            pb.line_to(ax1, ay1);
            let angle = (ay1 - ay0).atan2(ax1 - ax0);
            let head = (12.0 + width * 1.4) * scale;
            let spread = 0.48;
            pb.move_to(ax1, ay1);
            pb.line_to(
                ax1 - head * (angle - spread).cos(),
                ay1 - head * (angle - spread).sin(),
            );
            pb.move_to(ax1, ay1);
            pb.line_to(
                ax1 - head * (angle + spread).cos(),
                ay1 - head * (angle + spread).sin(),
            );
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: width * scale,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }
}

pub fn render_inline_ops(
    pm: &mut Pixmap,
    rect: SelectionRect,
    _logical_size: (u32, u32),
    ops: &[InlineOp],
) {
    let sx = pm.width() as f32 / rect.w.max(1) as f32;
    let sy = pm.height() as f32 / rect.h.max(1) as f32;
    let ox = -(rect.x as f32);
    let oy = -(rect.y as f32);
    for op in ops {
        draw_inline_op(pm, op, sx, sy, ox, oy);
    }
}

fn dist_seg(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 0.0001 {
        return (px - x0).hypot(py - y0);
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    (px - (x0 + t * dx)).hypot(py - (y0 + t * dy))
}

fn inline_op_hits(op: &InlineOp, px: f32, py: f32, tol: f32) -> bool {
    match op {
        InlineOp::Pen { points, width, .. } => {
            let r = tol + width * 0.5;
            if points.len() == 1 {
                return (px - points[0].0).hypot(py - points[0].1) <= r;
            }
            points
                .windows(2)
                .any(|w| dist_seg(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= r)
        }
        InlineOp::Arrow {
            x0,
            y0,
            x1,
            y1,
            width,
            ..
        } => dist_seg(px, py, *x0, *y0, *x1, *y1) <= tol + width * 0.5,
    }
}

fn draw_pin_vector(canvas: &mut SurfaceCanvas, rect: UiRect, color: ColorRgba) {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let r = rect.w.min(rect.h) * 0.36;
    let sw = 1.3;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.38, cy - r * 0.62);
    pb.line_to(cx + r * 0.38, cy - r * 0.62);
    pb.line_to(cx + r * 0.26, cy - r * 0.04);
    pb.line_to(cx + r * 0.54, cy + r * 0.20);
    pb.line_to(cx - r * 0.54, cy + r * 0.20);
    pb.line_to(cx - r * 0.26, cy - r * 0.04);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        canvas
            .pixmap_mut()
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
    canvas.draw_line(cx, cy + r * 0.20, cx, cy + r * 0.78, sw, color);
}

impl LayerAppHandler for OverlayApp {
    fn on_tick(&mut self) -> bool {
        false
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        self.copied_hex_until
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    fn on_timer_ready(&mut self) -> bool {
        if self
            .copied_hex_until
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.copied_hex_until = None;
            return true;
        }
        false
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.inline_sel.is_some() {
                self.inline_sel = None;
                self.inline_ops.clear();
                self.inline_active_op = None;
                self.inline_drawing = false;
                return true;
            }
            *self.outcome.borrow_mut() = OverlayOutcome::Cancelled;
            return false;
        }
        if input.captured_shortcut.as_str() == "Control+E" {
            self.quick_markup = !self.quick_markup;
        }

        self.surface_size.set((canvas.width(), canvas.height()));
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let (px, py) = input.pointer_pos;

        if self.inline_sel.is_none() && !input.mod_ctrl && !input.mod_alt {
            match input.typed_text.as_str() {
                "r" | "R" => {
                    self.tool = OverlayTool::Capture;
                    self.mode = CaptureMode::Rectangle;
                    self.mode_menu_open = false;
                }
                "w" | "W" => {
                    self.tool = OverlayTool::Capture;
                    self.mode = CaptureMode::Window;
                    self.mode_menu_open = false;
                }
                "s" | "S" if self.kind == CaptureKind::Photo => {
                    self.tool = OverlayTool::Capture;
                    self.mode = CaptureMode::Fullscreen;
                    self.mode_menu_open = false;
                }
                "f" | "F" if self.kind == CaptureKind::Photo => {
                    self.tool = OverlayTool::Capture;
                    self.mode = CaptureMode::Freeform;
                    self.mode_menu_open = false;
                }
                "c" | "C" if self.frozen.is_some() => {
                    let c = self.sample_frozen(px, py, w, h);
                    let hex = CycleArena::alloc_fmt(
                        bump,
                        format_args!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b),
                    );
                    crate::ocr::copy_text_to_clipboard(hex);
                    self.copied_hex_until = Some(Instant::now() + Duration::from_millis(1200));
                }
                _ => {}
            }
        }

        // 1. Background: frozen screen + dim scrim, or translucent scrim
        if let Some(ref pm) = self.frozen {
            let sx = w / pm.width().max(1) as f32;
            let sy = h / pm.height().max(1) as f32;
            canvas.pixmap_mut().draw_pixmap(
                0,
                0,
                pm.as_ref().as_ref(),
                &PixmapPaint::default(),
                Transform::from_scale(sx, sy),
                None,
            );
            canvas.fill_rect(UiRect::new(0.0, 0.0, w, h), ColorRgba::rgba(0, 0, 0, 118));
        } else {
            canvas.clear(ColorRgba::rgba(0, 0, 0, 128));
        }

        if let Some(sel) = self.inline_sel {
            if input.captured_shortcut.as_str() == "Control+Z" {
                self.inline_ops.pop();
            }
            if input.key_enter {
                *self.outcome.borrow_mut() = OverlayOutcome::InlineFinished {
                    rect: sel,
                    ops: std::mem::take(&mut self.inline_ops),
                    action: InlineAction::Copy,
                };
                return false;
            }

            self.draw_un_dimmed_rect(canvas, sel, w, h);
            let sel_rect = UiRect::new(sel.x as f32, sel.y as f32, sel.w as f32, sel.h as f32);
            for op in &self.inline_ops {
                draw_inline_op(canvas.pixmap_mut(), op, 1.0, 1.0, 0.0, 0.0);
            }
            if let Some(ref op) = self.inline_active_op {
                draw_inline_op(canvas.pixmap_mut(), op, 1.0, 1.0, 0.0, 0.0);
            }
            canvas.stroke_rect(sel_rect, 2.0, theme.accent);

            let ib_w = 322.0;
            let ib_h = 36.0;
            let ib_x = (sel_rect.x + sel_rect.w - ib_w)
                .max(8.0)
                .min((w - ib_w - 8.0).max(8.0));
            let ib_y = if sel_rect.y + sel_rect.h + 8.0 + ib_h <= h - 8.0 {
                sel_rect.y + sel_rect.h + 8.0
            } else {
                (sel_rect.y - ib_h - 8.0).max(8.0)
            };
            let ib_r = UiRect::new(ib_x, ib_y, ib_w, ib_h);
            canvas.draw_drop_shadow(ib_r, 8.0, 8.0, 95);
            RectWidget::rounded_bordered(ib_r, theme.bg_panel, theme.border, 8.0)
                .draw(canvas, theme);

            let pen_r = UiRect::new(ib_r.x + 6.0, ib_r.y + 4.0, 28.0, 28.0);
            let arrow_r = UiRect::new(pen_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);
            let eraser_r = UiRect::new(arrow_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);
            let undo_r = UiRect::new(eraser_r.x + 36.0, ib_r.y + 4.0, 28.0, 28.0);
            let pin_r = UiRect::new(undo_r.x + 36.0, ib_r.y + 4.0, 28.0, 28.0);
            let copy_r = UiRect::new(pin_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);
            let save_r = UiRect::new(copy_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);
            let edit_r = UiRect::new(save_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);
            let close_r = UiRect::new(edit_r.x + 30.0, ib_r.y + 4.0, 28.0, 28.0);

            canvas.fill_rect(
                UiRect::new(eraser_r.x + 31.0, ib_r.y + 8.0, 1.0, 20.0),
                theme.border,
            );
            canvas.fill_rect(
                UiRect::new(undo_r.x + 31.0, ib_r.y + 8.0, 1.0, 20.0),
                theme.border,
            );

            let draw_ib_btn = |canvas: &mut SurfaceCanvas, r: UiRect, active: bool| {
                if active {
                    canvas.fill_rounded_rect(r, 5.0, theme.bg_active);
                    canvas.stroke_rounded_rect(r, 5.0, 1.0, theme.accent);
                } else if r.contains(px, py) {
                    canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                }
            };
            let red = ColorRgba::rgb(0xEF, 0x44, 0x44);
            draw_ib_btn(canvas, pen_r, self.inline_tool == InlineTool::Pen);
            draw_icon(
                canvas,
                ShotIcon::Pen,
                pen_r.inset(5.0),
                theme.text_primary,
                red,
            );
            draw_ib_btn(canvas, arrow_r, self.inline_tool == InlineTool::Arrow);
            draw_icon(
                canvas,
                ShotIcon::ShapeArrow,
                arrow_r.inset(5.0),
                theme.text_primary,
                theme.accent,
            );
            draw_ib_btn(canvas, eraser_r, self.inline_tool == InlineTool::Eraser);
            draw_icon(
                canvas,
                ShotIcon::Eraser,
                eraser_r.inset(5.0),
                theme.text_primary,
                theme.accent,
            );
            draw_ib_btn(canvas, undo_r, false);
            draw_icon(
                canvas,
                ShotIcon::Undo,
                undo_r.inset(5.0),
                if self.inline_ops.is_empty() {
                    theme.text_secondary
                } else {
                    theme.text_primary
                },
                theme.accent,
            );
            draw_ib_btn(canvas, pin_r, false);
            draw_pin_vector(canvas, pin_r.inset(5.0), theme.text_primary);
            draw_ib_btn(canvas, copy_r, false);
            draw_icon(
                canvas,
                ShotIcon::Copy,
                copy_r.inset(5.0),
                theme.accent,
                theme.accent,
            );
            draw_ib_btn(canvas, save_r, false);
            draw_icon(
                canvas,
                ShotIcon::Save,
                save_r.inset(5.0),
                theme.text_primary,
                theme.accent,
            );
            draw_ib_btn(canvas, edit_r, false);
            draw_icon(
                canvas,
                ShotIcon::QuickMarkup,
                edit_r.inset(5.0),
                theme.text_primary,
                theme.accent,
            );
            draw_ib_btn(canvas, close_r, false);
            draw_icon(
                canvas,
                ShotIcon::Close,
                close_r.inset(5.0),
                theme.text_primary,
                theme.accent,
            );

            let tip: Option<(&str, UiRect)> = if pen_r.contains(px, py) {
                Some(("Bolígrafo", pen_r))
            } else if arrow_r.contains(px, py) {
                Some(("Flecha", arrow_r))
            } else if eraser_r.contains(px, py) {
                Some(("Borrador", eraser_r))
            } else if undo_r.contains(px, py) {
                Some(("Deshacer (Ctrl+Z)", undo_r))
            } else if pin_r.contains(px, py) {
                Some(("Fijar en pantalla", pin_r))
            } else if copy_r.contains(px, py) {
                Some(("Copiar (Enter)", copy_r))
            } else if save_r.contains(px, py) {
                Some(("Guardar", save_r))
            } else if edit_r.contains(px, py) {
                Some(("Abrir en editor", edit_r))
            } else if close_r.contains(px, py) {
                Some(("Descartar (Esc)", close_r))
            } else {
                None
            };
            if let Some((lbl, tr)) = tip {
                let tw = (lbl.len() as f32 * 6.5 + 16.0).max(66.0);
                let tx = (tr.x + tr.w * 0.5 - tw * 0.5).clamp(6.0, (w - tw - 6.0).max(6.0));
                let ty = if ib_r.y + ib_r.h + 28.0 <= h - 4.0 {
                    ib_r.y + ib_r.h + 4.0
                } else {
                    (ib_r.y - 26.0).max(4.0)
                };
                let tip_r = UiRect::new(tx, ty, tw, 22.0);
                RectWidget::rounded_bordered(tip_r, theme.bg_panel, theme.border, 5.0)
                    .draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    lbl,
                    tip_r,
                    theme.text_primary,
                    11.0,
                    15.0,
                    TextAlign::Center,
                );
            }

            if ib_r.contains(px, py) && input.pointer_just_released {
                if pen_r.contains(px, py) {
                    self.inline_tool = InlineTool::Pen;
                } else if arrow_r.contains(px, py) {
                    self.inline_tool = InlineTool::Arrow;
                } else if eraser_r.contains(px, py) {
                    self.inline_tool = InlineTool::Eraser;
                } else if undo_r.contains(px, py) {
                    self.inline_ops.pop();
                } else if close_r.contains(px, py) {
                    self.inline_sel = None;
                    self.inline_ops.clear();
                    self.inline_active_op = None;
                    self.inline_drawing = false;
                } else {
                    let act = if pin_r.contains(px, py) {
                        Some(InlineAction::Pin)
                    } else if copy_r.contains(px, py) {
                        Some(InlineAction::Copy)
                    } else if save_r.contains(px, py) {
                        Some(InlineAction::Save)
                    } else if edit_r.contains(px, py) {
                        Some(InlineAction::OpenEditor)
                    } else {
                        None
                    };
                    if let Some(action) = act {
                        *self.outcome.borrow_mut() = OverlayOutcome::InlineFinished {
                            rect: sel,
                            ops: std::mem::take(&mut self.inline_ops),
                            action,
                        };
                        return false;
                    }
                }
            } else if !ib_r.contains(px, py)
                && input.pointer_just_pressed
                && sel_rect.contains(px, py)
            {
                match self.inline_tool {
                    InlineTool::Pen => {
                        self.inline_drawing = true;
                        self.inline_active_op = Some(InlineOp::Pen {
                            points: vec![(px, py)],
                            color: red,
                            width: 3.0,
                        });
                    }
                    InlineTool::Arrow => {
                        self.inline_drawing = true;
                        self.inline_active_op = Some(InlineOp::Arrow {
                            x0: px,
                            y0: py,
                            x1: px,
                            y1: py,
                            color: red,
                            width: 3.0,
                        });
                    }
                    InlineTool::Eraser => {
                        self.inline_drawing = true;
                        if let Some(idx) = self
                            .inline_ops
                            .iter()
                            .rposition(|op| inline_op_hits(op, px, py, 10.0))
                        {
                            self.inline_ops.remove(idx);
                        }
                    }
                }
            } else if self.inline_drawing && (input.pointer_pressed || input.pointer_just_released)
            {
                let cx = px.clamp(sel_rect.x, sel_rect.x + sel_rect.w);
                let cy = py.clamp(sel_rect.y, sel_rect.y + sel_rect.h);
                if self.inline_tool == InlineTool::Eraser {
                    if let Some(idx) = self
                        .inline_ops
                        .iter()
                        .rposition(|op| inline_op_hits(op, cx, cy, 10.0))
                    {
                        self.inline_ops.remove(idx);
                    }
                } else if let Some(ref mut op) = self.inline_active_op {
                    match op {
                        InlineOp::Pen { points, .. } => {
                            if points
                                .last()
                                .is_none_or(|&(lx, ly)| (lx - cx).abs() + (ly - cy).abs() >= 1.5)
                            {
                                points.push((cx, cy));
                            }
                        }
                        InlineOp::Arrow { x1, y1, .. } => {
                            *x1 = cx;
                            *y1 = cy;
                        }
                    }
                }
                if input.pointer_just_released {
                    self.inline_drawing = false;
                    if let Some(op) = self.inline_active_op.take() {
                        self.inline_ops.push(op);
                    }
                }
            } else if !input.pointer_pressed {
                self.inline_drawing = false;
                if let Some(op) = self.inline_active_op.take() {
                    self.inline_ops.push(op);
                }
            }

            return true;
        }

        // Toolbar geometry (top-center floating pill)
        let bar_w = 342.0;
        let bar_h = 44.0;
        let bar_rect = UiRect::new((w - bar_w) * 0.5, 16.0, bar_w, bar_h);

        let photo_rect = UiRect::new(bar_rect.x + 6.0, bar_rect.y + 5.0, 38.0, 34.0);
        let video_rect = UiRect::new(photo_rect.x + 40.0, bar_rect.y + 5.0, 38.0, 34.0);
        let mode_rect = UiRect::new(video_rect.x + 48.0, bar_rect.y + 5.0, 48.0, 34.0);
        let markup_rect = UiRect::new(mode_rect.x + 56.0, bar_rect.y + 5.0, 36.0, 34.0);
        let dropper_rect = UiRect::new(markup_rect.x + 40.0, bar_rect.y + 5.0, 36.0, 34.0);
        let ocr_rect = UiRect::new(dropper_rect.x + 40.0, bar_rect.y + 5.0, 36.0, 34.0);
        let close_rect = UiRect::new(bar_rect.x + bar_rect.w - 40.0, bar_rect.y + 5.0, 34.0, 34.0);

        let dropdown_rect = if self.mode_menu_open {
            let count = if self.kind == CaptureKind::Video {
                2.0
            } else {
                4.0
            };
            UiRect::new(
                mode_rect.x,
                bar_rect.y + bar_rect.h + 6.0,
                178.0,
                count * 34.0 + 8.0,
            )
        } else {
            UiRect::new(0.0, 0.0, 0.0, 0.0)
        };

        let (px, py) = input.pointer_pos;
        let over_ui =
            bar_rect.contains(px, py) || (self.mode_menu_open && dropdown_rect.contains(px, py));

        // Handle UI clicks first
        let mut consumed_click = false;
        if input.pointer_just_released && over_ui {
            consumed_click = true;
            if photo_rect.contains(px, py) {
                self.kind = CaptureKind::Photo;
                self.tool = OverlayTool::Capture;
                self.mode_menu_open = false;
            } else if video_rect.contains(px, py) {
                self.kind = CaptureKind::Video;
                self.tool = OverlayTool::Capture;
                if matches!(self.mode, CaptureMode::Fullscreen | CaptureMode::Freeform) {
                    self.mode = CaptureMode::Rectangle;
                }
                self.mode_menu_open = false;
            } else if mode_rect.contains(px, py) {
                self.tool = OverlayTool::Capture;
                self.mode_menu_open = !self.mode_menu_open;
            } else if markup_rect.contains(px, py) {
                self.quick_markup = !self.quick_markup;
                self.mode_menu_open = false;
            } else if dropper_rect.contains(px, py) {
                self.tool = if self.tool == OverlayTool::Eyedropper {
                    OverlayTool::Capture
                } else {
                    OverlayTool::Eyedropper
                };
                self.mode_menu_open = false;
            } else if ocr_rect.contains(px, py) {
                self.tool = if self.tool == OverlayTool::OcrRegion {
                    OverlayTool::Capture
                } else {
                    OverlayTool::OcrRegion
                };
                self.mode_menu_open = false;
            } else if close_rect.contains(px, py) {
                *self.outcome.borrow_mut() = OverlayOutcome::Cancelled;
                return false;
            } else if self.mode_menu_open && dropdown_rect.contains(px, py) {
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
                for (i, &m) in modes.iter().enumerate() {
                    let item_r = UiRect::new(
                        dropdown_rect.x + 4.0,
                        dropdown_rect.y + 4.0 + i as f32 * 34.0,
                        dropdown_rect.w - 8.0,
                        32.0,
                    );
                    if item_r.contains(px, py) {
                        self.mode = m;
                        self.mode_menu_open = false;
                        break;
                    }
                }
            }
        } else if input.pointer_just_pressed && !over_ui {
            self.mode_menu_open = false;
            match self.tool {
                OverlayTool::Eyedropper => {
                    let c = self.sample_frozen(px, py, w, h);
                    *self.outcome.borrow_mut() = OverlayOutcome::ColorPicked(c);
                    return false;
                }
                OverlayTool::Capture
                    if self.kind == CaptureKind::Photo && self.mode == CaptureMode::Fullscreen =>
                {
                    *self.outcome.borrow_mut() = OverlayOutcome::Fullscreen {
                        quick_markup: self.quick_markup,
                    };
                    return false;
                }
                OverlayTool::Capture if self.mode == CaptureMode::Window => {
                    self.window_press_armed = true;
                }
                OverlayTool::Capture
                    if self.mode == CaptureMode::Freeform && self.kind == CaptureKind::Photo =>
                {
                    self.drag_start = Some((px, py));
                    self.freeform_pts.clear();
                    self.freeform_pts.push((px, py));
                }
                _ => {
                    self.drag_start = Some((px, py));
                }
            }
        }

        if self.tool == OverlayTool::Capture
            && self.mode == CaptureMode::Window
            && self.window_press_armed
            && input.pointer_just_released
            && !consumed_click
            && !over_ui
        {
            self.window_press_armed = false;
            if let Some(win) = self.window_under_cursor(px, py) {
                *self.outcome.borrow_mut() = if self.kind == CaptureKind::Video {
                    OverlayOutcome::RecordWindow(Some(win.rect))
                } else {
                    OverlayOutcome::Window {
                        uuid: win.uuid.clone(),
                        rect: win.rect,
                        quick_markup: self.quick_markup,
                    }
                };
                return false;
            } else if self.windows.is_empty() {
                *self.outcome.borrow_mut() = if self.kind == CaptureKind::Video {
                    OverlayOutcome::RecordWindow(None)
                } else {
                    OverlayOutcome::ActiveWindow {
                        quick_markup: self.quick_markup,
                    }
                };
                return false;
            }
        } else if !input.pointer_pressed && !input.pointer_just_released {
            self.window_press_armed = false;
        }

        // Crosshair / selection rendering
        if self.tool == OverlayTool::Capture && self.mode == CaptureMode::Window && !over_ui {
            if let Some((win_rect, lbl)) = self.window_under_cursor(px, py).map(|win| {
                let lbl = if win.title.is_empty() {
                    CycleArena::alloc_fmt(bump, format_args!("{} × {}", win.rect.w, win.rect.h))
                } else {
                    CycleArena::alloc_fmt(bump, format_args!("{}", win.title.as_str()))
                };
                (win.rect, lbl)
            }) {
                self.draw_un_dimmed_rect(canvas, win_rect, w, h);
                let wr = UiRect::new(
                    win_rect.x as f32,
                    win_rect.y as f32,
                    win_rect.w as f32,
                    win_rect.h as f32,
                );
                canvas.stroke_rect(
                    UiRect::new(wr.x - 1.5, wr.y - 1.5, wr.w + 3.0, wr.h + 3.0),
                    1.0,
                    ColorRgba::rgba(0, 0, 0, 180),
                );
                canvas.stroke_rect(wr, 2.0, ColorRgba::rgb(255, 255, 255));
                let bw = (lbl.len() as f32 * 6.8 + 20.0).clamp(96.0, 320.0);
                let br = UiRect::new(
                    wr.x.clamp(4.0, (w - bw - 4.0).max(4.0)),
                    (wr.y - 26.0).max(4.0),
                    bw,
                    22.0,
                );
                RectWidget::rounded_bordered(
                    br,
                    theme.bg_panel,
                    ColorRgba::rgb(255, 255, 255),
                    5.0,
                )
                .draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    lbl,
                    br.inset(4.0),
                    theme.text_primary,
                    11.5,
                    15.0,
                    TextAlign::Center,
                );
            }
        } else if !over_ui || self.drag_start.is_some() {
            let guide = ColorRgba::rgba(255, 255, 255, 65);
            canvas.fill_rect(UiRect::new(px.floor(), 0.0, 1.0, h), guide);
            canvas.fill_rect(UiRect::new(0.0, py.floor(), w, 1.0), guide);
        }

        if let Some((x0, y0)) = self.drag_start {
            if self.tool == OverlayTool::Capture
                && self.mode == CaptureMode::Freeform
                && self.kind == CaptureKind::Photo
            {
                if input.pointer_pressed
                    && self
                        .freeform_pts
                        .last()
                        .is_none_or(|&(lx, ly)| (lx - px).abs() + (ly - py).abs() >= 3.0)
                {
                    self.freeform_pts.push((px, py));
                }
                if self.freeform_pts.len() >= 2 {
                    let mut pb = PathBuilder::new();
                    pb.move_to(self.freeform_pts[0].0, self.freeform_pts[0].1);
                    for &(fx, fy) in &self.freeform_pts[1..] {
                        pb.line_to(fx, fy);
                    }
                    if let Some(path) = pb.finish() {
                        let mut paint = Paint::default();
                        paint.set_color_rgba8(theme.accent.r, theme.accent.g, theme.accent.b, 255);
                        paint.anti_alias = true;
                        let stroke = Stroke {
                            width: 2.5,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Stroke::default()
                        };
                        canvas.pixmap_mut().stroke_path(
                            &path,
                            &paint,
                            &stroke,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                if input.pointer_just_released && !consumed_click {
                    self.drag_start = None;
                    if self.freeform_pts.len() >= 4 {
                        *self.outcome.borrow_mut() = OverlayOutcome::Freeform {
                            points: std::mem::take(&mut self.freeform_pts),
                            quick_markup: self.quick_markup,
                        };
                        return false;
                    }
                    self.freeform_pts.clear();
                }
            } else {
                let sel = normalize_selection(x0, y0, px, py);
                if sel.w >= 2 && sel.h >= 2 {
                    self.draw_un_dimmed_rect(canvas, sel, w, h);
                    let sel_rect =
                        UiRect::new(sel.x as f32, sel.y as f32, sel.w as f32, sel.h as f32);
                    canvas.stroke_rect(sel_rect, 2.0, theme.accent);
                    let badge = CycleArena::alloc_fmt(bump, format_args!("{} × {}", sel.w, sel.h));
                    let badge_r = UiRect::new(sel_rect.x, (sel_rect.y - 24.0).max(4.0), 96.0, 20.0);
                    RectWidget::rounded_bordered(badge_r, theme.bg_panel, theme.accent, 5.0)
                        .draw(canvas, theme);
                    canvas.draw_text_aligned(
                        text,
                        badge,
                        badge_r,
                        theme.text_primary,
                        11.5,
                        15.0,
                        TextAlign::Center,
                    );
                }
                if input.pointer_just_released && !consumed_click {
                    self.drag_start = None;
                    if sel.w >= 4 && sel.h >= 4 {
                        if self.quick_markup
                            && self.tool == OverlayTool::Capture
                            && self.kind == CaptureKind::Photo
                        {
                            self.inline_sel = Some(sel);
                            self.inline_ops.clear();
                            return true;
                        }
                        *self.outcome.borrow_mut() = match self.tool {
                            OverlayTool::OcrRegion => OverlayOutcome::OcrRegion(sel),
                            OverlayTool::Capture if self.kind == CaptureKind::Video => {
                                OverlayOutcome::RecordRegion(sel)
                            }
                            _ => OverlayOutcome::Rect {
                                rect: sel,
                                quick_markup: self.quick_markup,
                            },
                        };
                        return false;
                    }
                }
            }
        }
        if self.frozen.is_some()
            && ((self.tool == OverlayTool::Eyedropper && !over_ui)
                || (self.drag_start.is_some() && self.mode != CaptureMode::Freeform))
        {
            self.draw_loupe(canvas, text, px, py, w, h, theme, bump);
        }

        // Draw floating pill toolbar
        canvas.draw_drop_shadow(bar_rect, 10.0, 10.0, 100);
        RectWidget::rounded_bordered(bar_rect, theme.bg_panel, theme.border, 10.0)
            .draw(canvas, theme);

        let draw_tb_btn = |canvas: &mut SurfaceCanvas,
                           r: UiRect,
                           icon: ShotIcon,
                           active: bool,
                           bottom_bar: bool| {
            let hov = r.contains(px, py);
            if active {
                canvas.fill_rounded_rect(r, 6.0, theme.bg_active);
            } else if hov {
                canvas.fill_rounded_rect(r, 6.0, theme.bg_hover);
            }
            let fg = if active && !bottom_bar {
                theme.accent
            } else {
                theme.text_primary
            };
            draw_icon(canvas, icon, r.inset(3.0), fg, theme.accent);
            if bottom_bar && active {
                canvas.fill_rounded_rect(
                    UiRect::new(r.x + 11.0, r.y + r.h - 3.5, r.w - 22.0, 2.5),
                    1.2,
                    theme.accent,
                );
            }
        };

        draw_tb_btn(
            canvas,
            photo_rect,
            ShotIcon::Camera,
            self.kind == CaptureKind::Photo,
            true,
        );
        draw_tb_btn(
            canvas,
            video_rect,
            ShotIcon::Video,
            self.kind == CaptureKind::Video,
            true,
        );

        // Separator
        canvas.fill_rect(
            UiRect::new(
                video_rect.x + video_rect.w + 4.0,
                bar_rect.y + 10.0,
                1.0,
                24.0,
            ),
            theme.border,
        );

        // Mode button with chevron
        let mode_hov = mode_rect.contains(px, py);
        if self.mode_menu_open {
            canvas.fill_rounded_rect(mode_rect, 6.0, theme.bg_active);
        } else if mode_hov {
            canvas.fill_rounded_rect(mode_rect, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            self.mode_icon(),
            UiRect::new(mode_rect.x + 2.0, mode_rect.y + 3.0, 28.0, 28.0),
            theme.text_primary,
            theme.accent,
        );
        draw_icon(
            canvas,
            ShotIcon::ChevronDown,
            UiRect::new(mode_rect.x + 29.0, mode_rect.y + 11.0, 12.0, 12.0),
            theme.text_secondary,
            theme.accent,
        );

        draw_tb_btn(
            canvas,
            markup_rect,
            ShotIcon::QuickMarkup,
            self.quick_markup,
            false,
        );
        draw_tb_btn(
            canvas,
            dropper_rect,
            ShotIcon::Eyedropper,
            self.tool == OverlayTool::Eyedropper,
            false,
        );
        draw_tb_btn(
            canvas,
            ocr_rect,
            ShotIcon::OcrText,
            self.tool == OverlayTool::OcrRegion,
            false,
        );
        draw_tb_btn(canvas, close_rect, ShotIcon::Close, false, false);

        // Mode dropdown
        if self.mode_menu_open {
            canvas.draw_drop_shadow(dropdown_rect, 6.0, 5.0, 45);
            RectWidget::rounded_bordered(dropdown_rect, theme.bg_panel, theme.border, 6.0)
                .draw(canvas, theme);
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
            for (i, &m) in modes.iter().enumerate() {
                let item_r = UiRect::new(
                    dropdown_rect.x + 4.0,
                    dropdown_rect.y + 4.0 + i as f32 * 34.0,
                    dropdown_rect.w - 8.0,
                    32.0,
                );
                let hov = item_r.contains(px, py);
                if m == self.mode || hov {
                    canvas.fill_rounded_rect(
                        item_r,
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
                        UiRect::new(item_r.x + 2.0, item_r.y + 5.0, 3.0, 16.0),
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
                    UiRect::new(item_r.x + 6.0, item_r.y + 4.0, 24.0, 24.0),
                    theme.text_primary,
                    theme.accent,
                );
                canvas.draw_text(
                    text,
                    m.label(),
                    UiRect::new(item_r.x + 36.0, item_r.y + 4.0, item_r.w - 38.0, 18.0),
                    theme.text_primary,
                    12.0,
                );
            }
        } else {
            // Hover tooltip beneath toolbar
            let tip: Option<(&str, UiRect)> = if markup_rect.contains(px, py) {
                Some(("Marcado rápido (Ctrl+E)", markup_rect))
            } else if dropper_rect.contains(px, py) {
                Some(("Selector de colores", dropper_rect))
            } else if ocr_rect.contains(px, py) {
                Some(("Extractor de texto", ocr_rect))
            } else if photo_rect.contains(px, py) {
                Some(("Captura de imagen", photo_rect))
            } else if video_rect.contains(px, py) {
                Some(("Grabación de vídeo", video_rect))
            } else if close_rect.contains(px, py) {
                Some(("Cerrar (Esc)", close_rect))
            } else {
                None
            };
            if let Some((msg, anchor)) = tip {
                let tw = (msg.len() as f32 * 6.8 + 18.0).max(96.0);
                let tr = UiRect::new(
                    (anchor.x + anchor.w * 0.5 - tw * 0.5).clamp(8.0, w - tw - 8.0),
                    bar_rect.y + bar_rect.h + 6.0,
                    tw,
                    26.0,
                );
                RectWidget::rounded_bordered(tr, theme.bg_panel, theme.border, 6.0)
                    .draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    msg,
                    tr,
                    theme.text_primary,
                    11.5,
                    15.0,
                    TextAlign::Center,
                );
            }
        }

        true
    }
}

pub fn run_overlay(
    kind: CaptureKind,
    mode: CaptureMode,
    frozen: Option<Rc<Pixmap>>,
    windows: Vec<WindowCandidate>,
) -> Result<(OverlayOutcome, (u32, u32)), String> {
    let outcome = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
    let app = OverlayApp::new(kind, mode, frozen, windows, outcome.clone());
    let surface_size = app.surface_size.clone();
    let cfg = LayerSurfaceConfig {
        namespace: "rx-shot-area",
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        width: 0,
        height: 0,
        exclusive_zone: -1,
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        margin: (0, 0, 0, 0),
        tick_interval: Duration::from_secs(60),
    };
    run_layer_app(cfg, app).map_err(|e| format!("Wayland overlay error: {e}"))?;
    let res = outcome.borrow().clone();
    Ok((res, surface_size.get()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_handles_drag_escape_and_eyedropper() {
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut pm = Pixmap::new(100, 100).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            Some(Rc::new(pm)),
            Vec::new(),
            out.clone(),
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut press = InputState::new();
        press.pointer_pos = (100.0, 120.0);
        press.pointer_just_pressed = true;
        press.pointer_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &press, &theme, bump)));

        let mut rel = InputState::new();
        rel.pointer_pos = (240.0, 220.0);
        rel.pointer_just_released = true;
        assert!(!arena.scope(|bump| app.frame(&mut canvas, &mut text, &rel, &theme, bump)));
        assert_eq!(
            *out.borrow(),
            OverlayOutcome::Rect {
                rect: SelectionRect {
                    x: 100,
                    y: 120,
                    w: 140,
                    h: 100,
                },
                quick_markup: false,
            }
        );

        // Eyedropper mode
        let out2 = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut pm2 = Pixmap::new(10, 10).unwrap();
        pm2.fill(tiny_skia::Color::from_rgba8(0xAA, 0xBB, 0xCC, 255));
        let mut app2 = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            Some(Rc::new(pm2)),
            Vec::new(),
            out2.clone(),
        );
        app2.tool = OverlayTool::Eyedropper;
        let mut pick = InputState::new();
        pick.pointer_pos = (400.0, 300.0);
        pick.pointer_just_pressed = true;
        assert!(!arena.scope(|bump| app2.frame(&mut canvas, &mut text, &pick, &theme, bump)));
        assert_eq!(
            *out2.borrow(),
            OverlayOutcome::ColorPicked(ColorRgba::rgb(0xAA, 0xBB, 0xCC))
        );
    }

    #[test]
    fn window_mode_highlights_on_hover_and_captures_only_on_click() {
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let wins = vec![WindowCandidate {
            uuid: "win-1".to_string(),
            app_id: "rx-terminal".to_string(),
            title: "Terminal".to_string(),
            rect: SelectionRect {
                x: 80,
                y: 90,
                w: 300,
                h: 200,
            },
        }];
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Window,
            None,
            wins,
            out.clone(),
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        // Hover over window must keep overlay running (never capture on hover)
        let mut hover = InputState::new();
        hover.pointer_pos = (150.0, 150.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &hover, &theme, bump)));
        assert_eq!(*out.borrow(), OverlayOutcome::Cancelled);

        // Press then release captures the hovered window
        let mut press = InputState::new();
        press.pointer_pos = (150.0, 150.0);
        press.pointer_just_pressed = true;
        press.pointer_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &press, &theme, bump)));

        let mut release = InputState::new();
        release.pointer_pos = (150.0, 150.0);
        release.pointer_just_released = true;
        assert!(!arena.scope(|bump| app.frame(&mut canvas, &mut text, &release, &theme, bump)));
        assert_eq!(
            *out.borrow(),
            OverlayOutcome::Window {
                uuid: "win-1".to_string(),
                rect: SelectionRect {
                    x: 80,
                    y: 90,
                    w: 300,
                    h: 200,
                },
                quick_markup: false,
            }
        );
    }

    #[test]
    fn single_key_shortcuts_switch_modes() {
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            None,
            Vec::new(),
            out,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        for (key, expected) in [
            ("w", CaptureMode::Window),
            ("s", CaptureMode::Fullscreen),
            ("f", CaptureMode::Freeform),
            ("r", CaptureMode::Rectangle),
        ] {
            let mut inp = InputState::new();
            inp.typed_text = core_arena::InlineStr::from_str_truncate(key);
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &inp, &theme, bump)));
            assert_eq!(app.mode, expected);
        }
    }

    #[test]
    fn inline_quick_markup_draws_and_confirms_on_enter() {
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            None,
            Vec::new(),
            out.clone(),
        );
        app.quick_markup = true;
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut down = InputState::new();
        down.pointer_pos = (100.0, 100.0);
        down.pointer_just_pressed = true;
        down.pointer_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &down, &theme, bump)));

        let mut up = InputState::new();
        up.pointer_pos = (300.0, 260.0);
        up.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &up, &theme, bump)));
        assert!(app.inline_sel.is_some());

        let mut enter = InputState::new();
        enter.key_enter = true;
        assert!(!arena.scope(|bump| app.frame(&mut canvas, &mut text, &enter, &theme, bump)));
        assert!(matches!(
            *out.borrow(),
            OverlayOutcome::InlineFinished {
                action: InlineAction::Copy,
                ..
            }
        ));
    }

    #[test]
    fn overlay_idle_tick_does_not_redraw_and_timer_only_runs_for_copied_hex() {
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            None,
            Vec::new(),
            out,
        );
        assert!(!app.on_tick());
        assert!(app.next_timer_timeout().is_none());
        app.copied_hex_until = Some(Instant::now() + Duration::from_millis(50));
        assert!(app.next_timer_timeout().is_some());
        app.copied_hex_until = Some(Instant::now() - Duration::from_millis(1));
        assert!(app.on_timer_ready());
        assert!(app.copied_hex_until.is_none());
    }

    #[test]
    fn overlay_zero_arena_growth_over_100_frames_after_warmup() {
        let mut pm = Pixmap::new(128, 128).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(20, 40, 60, 255));
        let out = Rc::new(RefCell::new(OverlayOutcome::Cancelled));
        let mut app = OverlayApp::new(
            CaptureKind::Photo,
            CaptureMode::Rectangle,
            Some(Rc::new(pm)),
            Vec::new(),
            out,
        );
        app.inline_sel = Some(SelectionRect {
            x: 20,
            y: 20,
            w: 80,
            h: 60,
        });
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        for _ in 0..5 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }
}
