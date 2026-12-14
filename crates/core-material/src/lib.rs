#![forbid(unsafe_code)]

//! Arena's reusable CPU material renderer. Textures use premultiplied RGBA8.
//! Preparation allocates bounded buffers; sampling and composition allocate nothing.

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

pub const MAX_SOURCE_PIXELS: u64 = 16_777_216;
pub const MAX_TEXTURE_EDGE: u32 = 1024;
pub const MAX_BLUR_RADIUS: u8 = 48;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaterialKind {
    Solid,
    Glass,
    #[default]
    Mica,
    Acrylic,
}

impl MaterialKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Glass => "glass",
            Self::Mica => "mica",
            Self::Acrylic => "acrylic",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "solid" => Some(Self::Solid),
            "glass" => Some(Self::Glass),
            "mica" => Some(Self::Mica),
            "acrylic" => Some(Self::Acrylic),
            _ => None,
        }
    }

    pub const fn uses_texture(self) -> bool {
        matches!(self, Self::Mica | Self::Acrylic)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Material {
    pub kind: MaterialKind,
    pub opacity: u8,
    pub blur_radius: u8,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            kind: MaterialKind::Mica,
            opacity: 90,
            blur_radius: 18,
        }
    }
}

/// A small, reusable blurred texture. Its source is supplied by the caller:
/// wallpaper for Mica, or a desktop capture for a stationary Acrylic popup.
#[derive(Debug)]
pub struct BlurTexture {
    image: Pixmap,
}

impl BlurTexture {
    pub fn from_pixmap(source: &Pixmap, radius: u8) -> Option<Self> {
        if u64::from(source.width()) * u64::from(source.height()) > MAX_SOURCE_PIXELS {
            return None;
        }
        let divisor = source
            .width()
            .max(source.height())
            .div_ceil(MAX_TEXTURE_EDGE)
            .max(8);
        let w = source.width().div_ceil(divisor);
        let h = source.height().div_ceil(divisor);
        let mut image = Pixmap::new(w, h)?;
        image.draw_pixmap(
            0,
            0,
            source.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            },
            Transform::from_scale(
                w as f32 / source.width() as f32,
                h as f32 / source.height() as f32,
            ),
            None,
        );
        let radius = radius.min(MAX_BLUR_RADIUS).div_ceil(divisor.min(255) as u8) as usize;
        if radius > 0 {
            let mut scratch = image.clone();
            for _ in 0..3 {
                box_pass(
                    image.data(),
                    scratch.data_mut(),
                    w as usize,
                    h as usize,
                    true,
                    radius,
                );
                box_pass(
                    scratch.data(),
                    image.data_mut(),
                    w as usize,
                    h as usize,
                    false,
                    radius,
                );
            }
        }
        Some(Self { image })
    }

    /// Adopt an already prepared, bounded texture without resizing or blurring it again.
    pub fn from_prepared(image: Pixmap) -> Option<Self> {
        if image.width() > MAX_TEXTURE_EDGE || image.height() > MAX_TEXTURE_EDGE {
            return None;
        }
        Some(Self { image })
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.image
    }

    fn sample_bilinear(&self, u_fp: u64, v_fp: u64) -> [u8; 4] {
        let tw = self.image.width() as usize;
        let th = self.image.height() as usize;
        let x0 = ((u_fp >> 8) as usize).min(tw - 1);
        let y0 = ((v_fp >> 8) as usize).min(th - 1);
        let x1 = (x0 + 1).min(tw - 1);
        let y1 = (y0 + 1).min(th - 1);
        let fx = (u_fp & 0xFF) as u32;
        let fy = (v_fp & 0xFF) as u32;
        let wx0 = 256 - fx;
        let wx1 = fx;
        let wy0 = 256 - fy;
        let wy1 = fy;

        let data = self.image.data();
        let o00 = (y0 * tw + x0) * 4;
        let o10 = (y0 * tw + x1) * 4;
        let o01 = (y1 * tw + x0) * 4;
        let o11 = (y1 * tw + x1) * 4;

        let mut out = [0u8; 4];
        for c in 0..4 {
            let top = u32::from(data[o00 + c]) * wx0 + u32::from(data[o10 + c]) * wx1;
            let bot = u32::from(data[o01 + c]) * wx0 + u32::from(data[o11 + c]) * wx1;
            out[c] = ((top * wy0 + bot * wy1 + 32_768) >> 16) as u8;
        }
        out
    }

    pub fn sample(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 4] {
        let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
        let (tw, th) = (
            u64::from(self.image.width()),
            u64::from(self.image.height()),
        );
        let u_fp = ((2 * u64::from(x) + 1) * tw * 128 / w)
            .saturating_sub(128)
            .min((tw - 1) * 256);
        let v_fp = ((2 * u64::from(y) + 1) * th * 128 / h)
            .saturating_sub(128)
            .min((th - 1) * 256);
        self.sample_bilinear(u_fp, v_fp)
    }

    pub fn sample_cover(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 4] {
        let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
        let (tw, th) = (
            u64::from(self.image.width()),
            u64::from(self.image.height()),
        );
        let (u_fp, v_fp) = if tw * h > th * w {
            let cropped_fp = (th * w * 256 / h).max(256).min(tw * 256);
            let origin_fp = (tw * 256 - cropped_fp) / 2;
            let u = (origin_fp + ((2 * u64::from(x) + 1) * cropped_fp / (2 * w)))
                .saturating_sub(128)
                .min((tw - 1) * 256);
            let v = ((2 * u64::from(y) + 1) * th * 128 / h)
                .saturating_sub(128)
                .min((th - 1) * 256);
            (u, v)
        } else {
            let cropped_fp = (tw * h * 256 / w).max(256).min(th * 256);
            let origin_fp = (th * 256 - cropped_fp) / 2;
            let u = ((2 * u64::from(x) + 1) * tw * 128 / w)
                .saturating_sub(128)
                .min((tw - 1) * 256);
            let v = (origin_fp + ((2 * u64::from(y) + 1) * cropped_fp / (2 * h)))
                .saturating_sub(128)
                .min((th - 1) * 256);
            (u, v)
        };
        self.sample_bilinear(u_fp, v_fp)
    }
}

/// Deterministic zero-allocation anti-banding grain (`±1` per RGB channel, clamped to premultiplied alpha).
pub fn apply_subtle_grain(pixel: [u8; 4], x: u32, y: u32) -> [u8; 4] {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    let delta = ((h & 3) as i16) - 1; // -1, 0, +1, +2 -> clamp to -1..=1 below
    let delta = delta.clamp(-1, 1);
    let alpha = i16::from(pixel[3]);
    [
        (i16::from(pixel[0]) + delta).clamp(0, alpha) as u8,
        (i16::from(pixel[1]) + delta).clamp(0, alpha) as u8,
        (i16::from(pixel[2]) + delta).clamp(0, alpha) as u8,
        pixel[3],
    ]
}

/// Premultiplied source-over, shared by native and language-bridge callers.
pub fn composite_over(foreground: [u8; 4], background: [u8; 4]) -> [u8; 4] {
    let inverse = 255 - u16::from(foreground[3]);
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = (u16::from(foreground[i]) + (u16::from(background[i]) * inverse + 127) / 255)
            .min(255) as u8;
    }
    out
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, horizontal: bool, radius: usize) {
    let (lines, length) = if horizontal { (h, w) } else { (w, h) };
    for line in 0..lines {
        let at = |p: usize| {
            if horizontal {
                (line * w + p) * 4
            } else {
                (p * w + line) * 4
            }
        };
        let mut sum = [0u32; 4];
        for k in 0..=radius * 2 {
            let p = k.saturating_sub(radius).min(length - 1);
            for c in 0..4 {
                sum[c] += u32::from(src[at(p) + c]);
            }
        }
        for p in 0..length {
            for c in 0..4 {
                dst[at(p) + c] = ((sum[c] + radius as u32) / (radius as u32 * 2 + 1)) as u8;
            }
            let remove = p.saturating_sub(radius);
            let add = (p + radius + 1).min(length - 1);
            for c in 0..4 {
                sum[c] = sum[c] - u32::from(src[at(remove) + c]) + u32::from(src[at(add) + c]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blur_is_bounded_and_preserves_constant_color() {
        let mut source = Pixmap::new(4096, 8).unwrap();
        source.fill(tiny_skia::Color::from_rgba8(40, 80, 120, 255));
        let texture = BlurTexture::from_pixmap(&source, 18).unwrap();
        assert!(texture.pixmap().width() <= MAX_TEXTURE_EDGE);
        assert_eq!(texture.sample(12, 2, 100, 20), [40, 80, 120, 255]);
        assert_eq!(texture.sample_cover(99, 19, 100, 20), [40, 80, 120, 255]);
    }
    #[test]
    fn blur_softens_a_hard_boundary_and_composition_preserves_opacity() {
        let mut source = Pixmap::new(128, 32).unwrap();
        for y in 0..32 {
            for x in 64..128 {
                let at = (y * 128 + x) * 4;
                source.data_mut()[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let texture = BlurTexture::from_pixmap(&source, 12).unwrap();
        let p = texture.sample(64, 16, 128, 32);
        assert!(p[0] > 0 && p[0] < 255);
        assert_eq!(
            composite_over([128, 0, 0, 128], [0, 0, 255, 255]),
            [128, 0, 127, 255]
        );
    }
    #[test]
    fn settings_and_single_pixel_inputs_remain_valid() {
        assert_eq!(MaterialKind::parse("mica"), Some(MaterialKind::Mica));
        assert_eq!(MaterialKind::parse("unknown"), None);
        let mut p = Pixmap::new(1, 1).unwrap();
        p.fill(tiny_skia::Color::from_rgba8(12, 34, 56, 255));
        assert_eq!(
            BlurTexture::from_pixmap(&p, 48)
                .unwrap()
                .sample_cover(0, 0, 0, 0),
            [12, 34, 56, 255]
        );
    }
    #[test]
    fn downscale_by_8_reduces_menu_texture_4x_and_bilinear_smooths_step() {
        let source = Pixmap::new(840, 860).unwrap();
        let texture = BlurTexture::from_pixmap(&source, 12).unwrap();
        assert_eq!(texture.pixmap().width(), 105);
        assert_eq!(texture.pixmap().height(), 108);
        assert_eq!(texture.pixmap().data().len(), 45_360);

        let mut two_tone = Pixmap::new(2, 1).unwrap();
        two_tone.data_mut()[0..4].copy_from_slice(&[0, 0, 0, 255]);
        two_tone.data_mut()[4..8].copy_from_slice(&[200, 200, 200, 255]);
        let smooth = BlurTexture::from_prepared(two_tone).unwrap();
        let mid_left = smooth.sample(3, 0, 8, 1);
        let mid_right = smooth.sample(4, 0, 8, 1);
        assert!(mid_left[0] > 0 && mid_left[0] < mid_right[0] && mid_right[0] < 200);
    }
    #[test]
    fn subtle_grain_is_bounded_and_preserves_premultiplied_alpha() {
        for y in 0..16 {
            for x in 0..16 {
                let p = [100, 120, 140, 140];
                let g = apply_subtle_grain(p, x, y);
                assert_eq!(g[3], 140);
                for c in 0..3 {
                    assert!(g[c] <= g[3]);
                    assert!((i16::from(g[c]) - i16::from(p[c])).abs() <= 1);
                }
            }
        }
    }
}
