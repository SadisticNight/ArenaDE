//! CPU backdrop prepared off the UI thread; no compositor blur required.
use crate::screen_capture::{
    capture_arenade_kwin_shot_area_pixmap, capture_kwin_dbus_area_pixmap, capture_outputs_pixmap,
    CaptureRect,
};
use crate::{ColorRgba, RectWidget, SurfaceCanvas, Theme, UiRect};
use core_material::BlurTexture;
use tiny_skia::Pixmap;

pub struct Backdrop {
    image: BlurTexture,
    corner: [u8; 144],
}

impl Backdrop {
    pub fn capture(bounds: UiRect) -> Option<Self> {
        if bounds.w < 1.0 || bounds.h < 1.0 {
            return None;
        }
        let rect = CaptureRect {
            x: bounds.x as i32,
            y: bounds.y as i32,
            w: bounds.w as u32,
            h: bounds.h as u32,
        };
        if u64::from(rect.w).checked_mul(u64::from(rect.h))? > 4_194_304 {
            return None;
        }
        let image = capture_outputs_pixmap(Some(rect))
            .or_else(|_| capture_kwin_dbus_area_pixmap(rect))
            .or_else(|_| capture_arenade_kwin_shot_area_pixmap(rect))
            .ok()?;
        Self::new(&image)
    }

    pub fn new(source: &Pixmap) -> Option<Self> {
        let image = BlurTexture::from_pixmap(source, 12)?;
        let mut mask = SurfaceCanvas::new(24, 24)?;
        mask.clear(ColorRgba::rgba(0, 0, 0, 0));
        RectWidget::rounded(
            UiRect::new(0.0, 0.0, 24.0, 24.0),
            ColorRgba::rgb(255, 255, 255),
            12.0,
        )
        .draw(&mut mask, &Theme::lxqt_dark());
        let mut corner = [0; 144];
        for y in 0..12 {
            for x in 0..12 {
                corner[y * 12 + x] = mask.pixmap().data()[(y * 24 + x) * 4 + 3];
            }
        }
        Some(Self { image, corner })
    }

    pub fn sample(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 4] {
        let background = self.image.sample(x, y, width, height);
        let cx = x.min(width.saturating_sub(x + 1));
        let cy = y.min(height.saturating_sub(y + 1));
        let coverage = if cx < 12 && cy < 12 {
            self.corner[(cy * 12 + cx) as usize]
        } else {
            255
        };
        let mut pixel = [0; 4];
        for (dst, src) in pixel.iter_mut().zip(&background) {
            *dst = ((u16::from(*src) * u16::from(coverage) + 127) / 255) as u8;
        }
        pixel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_blur_softens_edges_preserves_flat_color_and_stays_bounded() {
        let mut image = Pixmap::new(128, 64).unwrap();
        for (i, p) in image
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let value = if i % 128 < 64 { 0 } else { 255 };
            p.copy_from_slice(&[value, value, value, 255]);
        }
        let blurred = Backdrop::new(&image).unwrap();
        let row = &blurred.image.pixmap().data()[4 * 16 * 4..5 * 16 * 4];
        assert_eq!(row[3], 255);
        assert!(row[7 * 4] > 0 && row[7 * 4] < 255);
        assert_eq!(row[0], 0);
        assert_eq!(row[15 * 4], 255);
        let ptr = blurred.image.pixmap().data().as_ptr();
        for _ in 0..100 {
            assert_eq!(blurred.sample(40, 20, 80, 40)[3], 255);
        }
        assert_eq!(ptr, blurred.image.pixmap().data().as_ptr());
        assert_eq!(blurred.sample(0, 0, 80, 40)[3], 0);
        assert!(
            std::mem::size_of_val(&blurred.corner) + blurred.image.pixmap().data().len() < 4096
        );
    }
    #[test]
    fn menu_backdrop_retains_less_than_180_kib() {
        let source = Pixmap::new(840, 860).unwrap();
        let blurred = Backdrop::new(&source).unwrap();
        assert_eq!(blurred.image.pixmap().data().len(), 45_360);
        assert!(blurred.image.pixmap().data().len() + std::mem::size_of::<Backdrop>() < 48 * 1024);
    }

    #[test]
    fn blur_keeps_constant_pixels_and_handles_single_pixel() {
        for (w, h) in [(1, 1), (7, 9)] {
            let mut src = Pixmap::new(w, h).unwrap();
            src.fill(tiny_skia::Color::from_rgba8(30, 60, 90, 255));
            let result = Backdrop::new(&src).unwrap();
            assert!(result
                .image
                .pixmap()
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [30, 60, 90, 255]));
        }
    }
}
