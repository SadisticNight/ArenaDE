//! Frameless always-on-top Wayland `Layer::Top` "Pin to screen" floating capture (`Ctrl+T`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use core_arena::Bump;
use core_ui::wayland::{Anchor, KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig};
use core_ui::{
    run_layer_app, ColorRgba, InputState, RectWidget, SurfaceCanvas, TextEngine, Theme, UiRect,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::icons::{draw_icon, ShotIcon};
use crate::ocr::{self, OcrResult};

type PendingGeom = ((i32, i32, i32, i32), (u32, u32));

struct PinApp {
    path: PathBuf,
    pixmap: Pixmap,
    base_w: f32,
    base_h: f32,
    cur_w: u32,
    cur_h: u32,
    left: i32,
    top: i32,
    zoom: f32,
    opacity: f32,
    dragging: bool,
    drag_last: (f32, f32),
    pending_geom: Option<PendingGeom>,
    ocr_mode: bool,
    ocr_result: Option<OcrResult>,
    ocr_drag_start: Option<(f32, f32)>,
    waker: Option<core_ui::WakeHandle>,
    ocr_rx: Option<std::sync::mpsc::Receiver<Result<OcrResult, String>>>,
}

impl PinApp {
    fn queue_geom(&mut self) {
        self.pending_geom = Some(((self.top, 0, 0, self.left), (self.cur_w, self.cur_h)));
    }

    fn toggle_ocr(&mut self) {
        if self.ocr_mode {
            self.ocr_mode = false;
            self.ocr_drag_start = None;
            return;
        }
        if self.ocr_result.is_some() {
            self.ocr_mode = true;
            return;
        }
        if self.ocr_rx.is_some() {
            return;
        }
        let pm = self.pixmap.clone();
        let waker = self.waker.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.ocr_rx = Some(rx);
        std::thread::spawn(move || {
            let res = ocr::run_ocr(&pm);
            let _ = tx.send(res);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }
}

impl LayerAppHandler for PinApp {
    fn on_tick(&mut self) -> bool {
        false
    }

    fn set_waker(&mut self, waker: core_ui::WakeHandle) {
        self.waker = Some(waker);
    }

    fn poll_background(&mut self) -> bool {
        let Some(rx) = self.ocr_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(Ok(res)) => {
                self.ocr_result = Some(res);
                self.ocr_mode = true;
                self.ocr_rx = None;
                true
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.ocr_rx = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
        }
    }

    fn take_geometry_update(&mut self) -> Option<((i32, i32, i32, i32), (u32, u32))> {
        self.pending_geom.take()
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.ocr_mode {
                self.ocr_mode = false;
                self.ocr_drag_start = None;
                return true;
            }
            return false;
        }
        if input.secondary_just_released {
            return false;
        }
        if input.captured_shortcut.as_str() == "Control+C" {
            if self.ocr_mode {
                if let Some(ref res) = self.ocr_result {
                    ocr::copy_text_to_clipboard(&res.full_text);
                }
            } else {
                let _ = crate::copy_png_to_clipboard(&self.path);
            }
        }
        if !input.mod_ctrl && !input.mod_alt && input.typed_text.as_str().eq_ignore_ascii_case("t")
        {
            self.toggle_ocr();
        }
        if self.ocr_mode && input.key_enter {
            if let Some(ref res) = self.ocr_result {
                ocr::copy_text_to_clipboard(&res.full_text);
            }
            self.ocr_mode = false;
        }

        if input.scroll_delta_y_precise.abs() > 0.01 {
            let step = if input.scroll_delta_y_precise > 0.0 {
                1.0
            } else {
                -1.0
            };
            if input.mod_shift {
                self.opacity = (self.opacity + step * 0.08).clamp(0.20, 1.0);
            } else if input.mod_ctrl {
                let factor = if step > 0.0 { 1.1 } else { 1.0 / 1.1 };
                self.zoom = (self.zoom * factor).clamp(0.25, 3.0);
                let nw = (self.base_w * self.zoom).round().clamp(96.0, 1600.0) as u32;
                let nh = (self.base_h * self.zoom).round().clamp(72.0, 1000.0) as u32;
                if nw != self.cur_w || nh != self.cur_h {
                    self.cur_w = nw;
                    self.cur_h = nh;
                    self.queue_geom();
                }
            }
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));

        let iw = self.pixmap.width().max(1) as f32;
        let ih = self.pixmap.height().max(1) as f32;
        let sx = w / iw;
        let sy = h / ih;
        let paint = PixmapPaint {
            opacity: self.opacity,
            quality: tiny_skia::FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        canvas.pixmap_mut().draw_pixmap(
            0,
            0,
            self.pixmap.as_ref(),
            &paint,
            Transform::from_scale(sx, sy),
            None,
        );

        let (px, py) = input.pointer_pos;
        let hovered = !input.pointer_left && px >= 0.0 && py >= 0.0 && px <= w && py <= h;

        let pill = UiRect::new((w - 122.0).max(4.0), 6.0, 116.0, 28.0);
        let ocr_r = UiRect::new(pill.x + 4.0, pill.y + 3.0, 24.0, 22.0);
        let copy_r = UiRect::new(pill.x + 32.0, pill.y + 3.0, 24.0, 22.0);
        let edit_r = UiRect::new(pill.x + 60.0, pill.y + 3.0, 24.0, 22.0);
        let close_r = UiRect::new(pill.x + 88.0, pill.y + 3.0, 24.0, 22.0);

        if self.ocr_mode {
            canvas.fill_rect(UiRect::new(0.0, 0.0, w, h), ColorRgba::rgba(0, 0, 0, 85));
            let mut copied_txt: Option<String> = None;
            if let Some(ref res) = self.ocr_result {
                for word in &res.words {
                    let wr = UiRect::new(word.x * sx, word.y * sy, word.w * sx, word.h * sy);
                    let whov = wr.contains(px, py);
                    canvas.fill_rounded_rect(
                        wr,
                        2.5,
                        if whov {
                            ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 140)
                        } else {
                            ColorRgba::rgba(255, 255, 255, 160)
                        },
                    );
                }
                if input.pointer_just_pressed && !pill.contains(px, py) {
                    self.ocr_drag_start = Some((px, py));
                } else if let Some((x0, y0)) = self.ocr_drag_start {
                    if input.pointer_pressed {
                        let sel_r =
                            UiRect::new(x0.min(px), y0.min(py), (px - x0).abs(), (py - y0).abs());
                        canvas.fill_rect(
                            sel_r,
                            ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 55),
                        );
                        canvas.stroke_rect(sel_r, 1.5, theme.accent);
                    } else if input.pointer_just_released {
                        if (px - x0).hypot(py - y0) > 8.0 {
                            let txt =
                                ocr::text_in_rect(&res.words, x0 / sx, y0 / sy, px / sx, py / sy);
                            if !txt.is_empty() {
                                copied_txt = Some(txt);
                            }
                        } else if let Some(word) = res.words.iter().find(|word| {
                            UiRect::new(word.x * sx, word.y * sy, word.w * sx, word.h * sy)
                                .contains(px, py)
                        }) {
                            copied_txt = Some(word.text.clone());
                        }
                        self.ocr_drag_start = None;
                    } else {
                        self.ocr_drag_start = None;
                    }
                }
            }
            if let Some(txt) = copied_txt {
                ocr::copy_text_to_clipboard(&txt);
            }
        }

        if hovered || self.ocr_mode {
            canvas.stroke_rect(UiRect::new(0.5, 0.5, w - 1.0, h - 1.0), 1.0, theme.accent);
            RectWidget::rounded_bordered(
                pill,
                ColorRgba::rgba(theme.bg_panel.r, theme.bg_panel.g, theme.bg_panel.b, 228),
                theme.border,
                6.0,
            )
            .draw(canvas, theme);
            if self.ocr_mode {
                canvas.fill_rounded_rect(ocr_r, 4.0, theme.bg_active);
            } else if ocr_r.contains(px, py) {
                canvas.fill_rounded_rect(ocr_r, 4.0, theme.bg_hover);
            }
            for r in [copy_r, edit_r, close_r] {
                if r.contains(px, py) {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                }
            }
            draw_icon(
                canvas,
                ShotIcon::OcrText,
                ocr_r.inset(3.0),
                if self.ocr_mode {
                    theme.accent
                } else {
                    theme.text_primary
                },
                theme.accent,
            );
            draw_icon(
                canvas,
                ShotIcon::Copy,
                copy_r.inset(3.0),
                theme.text_primary,
                theme.accent,
            );
            draw_icon(
                canvas,
                ShotIcon::QuickMarkup,
                edit_r.inset(3.0),
                theme.text_primary,
                theme.accent,
            );
            draw_icon(
                canvas,
                ShotIcon::Close,
                close_r.inset(3.0),
                theme.text_primary,
                theme.accent,
            );
        }

        if !self.ocr_mode {
            if input.pointer_just_pressed && !pill.contains(px, py) {
                self.dragging = true;
                self.drag_last = (px, py);
            } else if self.dragging && input.pointer_pressed {
                let ddx = (px - self.drag_last.0).round() as i32;
                let ddy = (py - self.drag_last.1).round() as i32;
                if ddx != 0 || ddy != 0 {
                    self.left = (self.left + ddx).max(0);
                    self.top = (self.top + ddy).max(0);
                    self.queue_geom();
                }
            } else if !input.pointer_pressed {
                self.dragging = false;
            }
        }

        if input.pointer_just_released && pill.contains(px, py) {
            if close_r.contains(px, py) {
                return false;
            }
            if ocr_r.contains(px, py) {
                self.toggle_ocr();
            } else if copy_r.contains(px, py) {
                let _ = crate::copy_png_to_clipboard(&self.path);
            } else if edit_r.contains(px, py) {
                let _ = core_ui::applet_command("rx-shot")
                    .arg("--edit")
                    .arg(&self.path)
                    .spawn();
                return false;
            }
        }

        true
    }
}

pub fn run_pin_window(path: &Path, initial_pos: Option<(i32, i32)>) -> Result<(), String> {
    crate::icons::prepare_icons();
    let pixmap = Pixmap::load_png(path).map_err(|e| format!("No se pudo abrir pin: {e}"))?;
    let base_w = (pixmap.width().clamp(140, 1200)) as f32;
    let base_h = (pixmap.height().clamp(100, 760)) as f32;
    let cur_w = base_w as u32;
    let cur_h = base_h as u32;
    let (left, top) = initial_pos.unwrap_or((120, 100));
    let left = left.max(0);
    let top = top.max(0);

    let app = PinApp {
        path: path.to_path_buf(),
        pixmap,
        base_w,
        base_h,
        cur_w,
        cur_h,
        left,
        top,
        zoom: 1.0,
        opacity: 1.0,
        dragging: false,
        drag_last: (0.0, 0.0),
        pending_geom: None,
        ocr_mode: false,
        ocr_result: None,
        ocr_drag_start: None,
        waker: None,
        ocr_rx: None,
    };

    run_layer_app(
        LayerSurfaceConfig {
            namespace: "rx-shot-pin",
            layer: Layer::Top,
            anchor: Anchor::TOP | Anchor::LEFT,
            width: cur_w,
            height: cur_h,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (top, 0, 0, left),
            tick_interval: Duration::from_secs(60),
        },
        app,
    )
    .map_err(|e| format!("No se pudo abrir pin Wayland: {e}"))
}
