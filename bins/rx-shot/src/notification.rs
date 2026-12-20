//! Native post-capture thumbnail and editor action; expires without polling.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use core_arena::Bump;
use core_ui::wayland::{Anchor, KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig};
use core_ui::{
    run_layer_app, ButtonVariant, ButtonWidget, ColorRgba, InputState, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::icons::{draw_icon, ShotIcon};

struct CaptureNotification {
    path: PathBuf,
    thumbnail: Pixmap,
    saved: bool,
    copied: bool,
    deadline: Instant,
}

impl LayerAppHandler for CaptureNotification {
    fn on_tick(&mut self) -> bool {
        false
    }
    fn next_timer_timeout(&self) -> Option<Duration> {
        Some(self.deadline.saturating_duration_since(Instant::now()))
    }
    fn on_timer_ready(&mut self) -> bool {
        true
    }
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let (px, py) = input.pointer_pos;
        if input.key_escape {
            return false;
        }
        if Instant::now() >= self.deadline {
            if !input.pointer_left && UiRect::new(4.0, 4.0, w - 8.0, h - 8.0).contains(px, py) {
                self.deadline = Instant::now() + Duration::from_secs(2);
            } else {
                return false;
            }
        }
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        let card = UiRect::new(4.0, 4.0, w - 8.0, h - 8.0);
        RectWidget::rounded_bordered(card, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);
        let image_rect = UiRect::new(12.0, 12.0, w - 24.0, 116.0);
        canvas.fill_rounded_rect(image_rect, 5.0, theme.bg_window);
        let scale = (image_rect.w / self.thumbnail.width() as f32)
            .min(image_rect.h / self.thumbnail.height() as f32);
        let x = image_rect.x + (image_rect.w - self.thumbnail.width() as f32 * scale) * 0.5;
        let y = image_rect.y + (image_rect.h - self.thumbnail.height() as f32 * scale) * 0.5;
        canvas.pixmap_mut().draw_pixmap(
            0,
            0,
            self.thumbnail.as_ref(),
            &PixmapPaint::default(),
            Transform::from_scale(scale, scale).post_translate(x, y),
            None,
        );
        canvas.draw_text(
            text,
            "Herramienta Recortes",
            UiRect::new(16.0, 138.0, w - 58.0, 22.0),
            theme.text_primary,
            13.0,
        );
        let close = UiRect::new(w - 38.0, 134.0, 26.0, 26.0);
        if close.contains(px, py) {
            canvas.fill_rounded_rect(close, 4.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::Close,
            close.inset(6.0),
            theme.text_secondary,
            theme.accent,
        );
        if close.contains(px, py) && input.pointer_just_released {
            return false;
        }
        let message = if self.copied {
            "Captura copiada en el portapapeles"
        } else {
            "Captura realizada; no se pudo copiar"
        };
        canvas.draw_text_wrapped(
            text,
            message,
            UiRect::new(16.0, 167.0, w - 32.0, 36.0),
            theme.text_primary,
            12.0,
            17.0,
            TextAlign::Left,
            2,
        );
        canvas.draw_text(
            text,
            if self.saved {
                "Guardada en la carpeta de capturas"
            } else {
                "Sin guardar: abrila para conservarla"
            },
            UiRect::new(16.0, 204.0, w - 32.0, 20.0),
            theme.text_secondary,
            11.0,
        );
        !(((ButtonWidget {
            rect: UiRect::new(16.0, 234.0, w - 32.0, 32.0),
            label: "Marcado y uso compartido",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
            || (image_rect.contains(px, py) && input.pointer_just_released))
            && core_ui::applet_command("rx-shot")
                .arg("--edit")
                .arg(&self.path)
                .spawn()
                .is_ok())
    }
}

pub(crate) fn run(path: &Path, saved: bool, copied: bool) -> Result<(), String> {
    crate::icons::prepare_icons();
    let image = crate::editor::load_image_any_format(path)?;
    let scale = (320.0 / image.width() as f32)
        .min(116.0 / image.height() as f32)
        .min(1.0);
    let mut thumbnail = Pixmap::new(
        (image.width() as f32 * scale).round().max(1.0) as u32,
        (image.height() as f32 * scale).round().max(1.0) as u32,
    )
    .ok_or("No se pudo crear la miniatura")?;
    thumbnail.draw_pixmap(
        0,
        0,
        image.as_ref(),
        &PixmapPaint::default(),
        Transform::from_scale(scale, scale),
        None,
    );
    drop(image);
    let app = CaptureNotification {
        path: path.to_path_buf(),
        thumbnail,
        saved,
        copied,
        deadline: Instant::now() + Duration::from_secs(8),
    };
    run_layer_app(
        LayerSurfaceConfig {
            namespace: "rx-shot-preview",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width: 352,
            height: 282,
            exclusive_zone: 0,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (0, 16, 62, 0),
            tick_interval: Duration::from_secs(60),
        },
        app,
    )
    .map_err(|e| format!("No se pudo mostrar la captura: {e}"))
}
