#![forbid(unsafe_code)]

//! Headless golden PNG comparison (`PSNR`, `p99`, `max_abs`) for `core-ui` and ArenaDE applets.

use std::fmt;
use std::fs;
use std::io::{BufReader, Cursor, Write as _};
use std::path::Path;

use crate::canvas::SurfaceCanvas;

/// Unpremultiplied 8-bit RGBA image buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8 {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Rgba8 {
    /// Converts a premultiplied [`tiny_skia::Pixmap`] into straight RGBA8 bytes.
    #[must_use]
    pub fn from_pixmap(pm: &tiny_skia::Pixmap) -> Self {
        let (w, h) = (pm.width(), pm.height());
        let src = pm.data();
        let mut px = vec![0u8; src.len()];
        for (s, d) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(px.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = s[3];
            if a == 0 {
                d[0] = 0;
                d[1] = 0;
                d[2] = 0;
                d[3] = 0;
            } else if a == 255 {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            } else {
                let a32 = u32::from(a);
                let half = a32 / 2;
                d[0] = ((u32::from(s[0]) * 255 + half) / a32).min(255) as u8;
                d[1] = ((u32::from(s[1]) * 255 + half) / a32).min(255) as u8;
                d[2] = ((u32::from(s[2]) * 255 + half) / a32).min(255) as u8;
                d[3] = a;
            }
        }
        Self { w, h, px }
    }

    /// Captures the current pixels of a [`SurfaceCanvas`] into an [`Rgba8`] buffer.
    #[must_use]
    pub fn from_canvas(canvas: &SurfaceCanvas) -> Self {
        Self::from_pixmap(canvas.pixmap())
    }

    /// Returns `true` if every pixel in the image has alpha `255`.
    #[must_use]
    pub fn is_opaque(&self) -> bool {
        self.px.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
    }
}

/// Encodes `img` into PNG bytes (RGB8 when opaque, RGBA8 otherwise).
pub fn encode_png(img: &Rgba8) -> Result<Vec<u8>, String> {
    let expected_len = (img.w as usize)
        .checked_mul(img.h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if img.px.len() != expected_len {
        return Err(format!(
            "buffer length {} does not match {}x{}x4 ({expected_len})",
            img.px.len(),
            img.w,
            img.h
        ));
    }

    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        let opaque = img.is_opaque();
        enc.set_color(if opaque {
            png::ColorType::Rgb
        } else {
            png::ColorType::Rgba
        });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("PNG header failed: {e}"))?;
        if opaque {
            let mut rgb = Vec::with_capacity((img.w as usize) * (img.h as usize) * 3);
            for p in img.px.as_chunks::<4>().0 {
                rgb.push(p[0]);
                rgb.push(p[1]);
                rgb.push(p[2]);
            }
            writer
                .write_image_data(&rgb)
                .map_err(|e| format!("PNG write failed: {e}"))?;
        } else {
            writer
                .write_image_data(&img.px)
                .map_err(|e| format!("PNG write failed: {e}"))?;
        }
        writer
            .finish()
            .map_err(|e| format!("PNG finish failed: {e}"))?;
    }
    Ok(out)
}

/// Decodes a PNG byte slice (8-bit gray/RGB/RGBA, palette expanded) to [`Rgba8`].
pub fn decode_png(bytes: &[u8]) -> Result<Rgba8, String> {
    let mut dec = png::Decoder::new(BufReader::new(Cursor::new(bytes)));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec
        .read_info()
        .map_err(|e| format!("PNG read_info failed: {e}"))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG too large".to_string())?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG decode failed: {e}"))?;
    let (w, h) = (info.width, info.height);
    let n = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "PNG dimensions overflow".to_string())?;
    let px = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..n * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("unexpanded palette PNG".to_string()),
    };
    Ok(Rgba8 { w, h, px })
}

/// Reads and decodes a PNG file from `path`.
pub fn read_png(path: &Path) -> Result<Rgba8, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    decode_png(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Atomically encodes and writes `img` as a PNG at `path`, creating parent directories.
pub fn write_png(path: &Path, img: &Rgba8) -> Result<u64, String> {
    let bytes = encode_png(img)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let mut pending =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("tempfile failed: {e}"))?;
    pending
        .as_file_mut()
        .write_all(&bytes)
        .and_then(|()| pending.as_file_mut().flush())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    pending
        .persist(path)
        .map_err(|e| format!("{}: {}", path.display(), e.error))?;
    Ok(bytes.len() as u64)
}

/// Atomically writes the current contents of `canvas` to `path` as a PNG.
pub fn write_canvas_png(path: &Path, canvas: &SurfaceCanvas) -> Result<u64, String> {
    let img = Rgba8::from_canvas(canvas);
    write_png(path, &img)
}

/// Per-pixel difference statistics over all four RGBA8 channels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diff {
    /// Largest absolute channel difference across all pixels.
    pub max_abs: u8,
    /// Mean absolute channel difference across all channels.
    pub mean_abs: f64,
    /// 99th percentile of the per-pixel maximum channel difference.
    pub p99: u8,
    /// Peak signal-to-noise ratio in dB (`f64::INFINITY` when identical).
    pub psnr: f64,
    /// Number of pixels with at least one differing channel.
    pub differing: usize,
}

impl fmt::Display for Diff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PSNR {:.2} dB, max {}, p99 {}, mean {:.3}, {} pixels differ",
            self.psnr, self.max_abs, self.p99, self.mean_abs, self.differing
        )
    }
}

/// Acceptance thresholds for [`assert_matches`] and [`assert_golden_png`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tolerance {
    pub min_psnr: f64,
    pub max_abs: u8,
    pub p99: u8,
}

impl Tolerance {
    /// Bit-exact match.
    pub const EXACT: Self = Self {
        min_psnr: f64::INFINITY,
        max_abs: 0,
        p99: 0,
    };

    /// Tolerant threshold suitable for cross-platform anti-aliased text rendering.
    pub const TEXT_AA: Self = Self {
        min_psnr: 45.0,
        max_abs: 24,
        p99: 2,
    };
}

/// Computes pixel difference statistics between two equal-sized [`Rgba8`] images.
pub fn diff(a: &Rgba8, b: &Rgba8) -> Result<Diff, String> {
    if (a.w, a.h) != (b.w, b.h) {
        return Err(format!("size {}x{} vs {}x{}", a.w, a.h, b.w, b.h));
    }
    let mut hist = [0usize; 256];
    let (mut sum, mut sq, mut max, mut differing) = (0u64, 0u64, 0u8, 0usize);
    for (p, q) in a.px.as_chunks::<4>().0.iter().zip(b.px.as_chunks::<4>().0) {
        let mut m = 0u8;
        for k in 0..4 {
            let d = p[k].abs_diff(q[k]);
            sum += u64::from(d);
            sq += u64::from(d) * u64::from(d);
            m = m.max(d);
        }
        hist[m as usize] += 1;
        max = max.max(m);
        differing += usize::from(m > 0);
    }
    let pixels = (a.w as usize * a.h as usize).max(1);
    let target = (pixels * 99).div_ceil(100);
    let mut acc = 0usize;
    let mut p99 = 0u8;
    for (v, count) in hist.iter().enumerate() {
        acc += count;
        if acc >= target {
            p99 = v as u8;
            break;
        }
    }
    let channels = (pixels * 4) as f64;
    let mse = sq as f64 / channels;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0_f64 * 255.0 / mse).log10()
    };
    Ok(Diff {
        max_abs: max,
        mean_abs: sum as f64 / channels,
        p99,
        psnr,
        differing,
    })
}

/// Checks whether `actual` matches `expected` within `tol`, returning the computed [`Diff`].
pub fn assert_matches(actual: &Rgba8, expected: &Rgba8, tol: Tolerance) -> Result<Diff, String> {
    let d = diff(actual, expected)?;
    if d.psnr < tol.min_psnr || d.max_abs > tol.max_abs || d.p99 > tol.p99 {
        return Err(format!(
            "image mismatch ({d}); required PSNR >= {:.2}, max <= {}, p99 <= {}",
            tol.min_psnr, tol.max_abs, tol.p99
        ));
    }
    Ok(d)
}

fn assert_golden_png_with_bless(
    path: &Path,
    actual: &Rgba8,
    tol: Tolerance,
    bless: bool,
) -> Result<Diff, String> {
    if bless {
        write_png(path, actual)?;
        return Ok(Diff {
            max_abs: 0,
            mean_abs: 0.0,
            p99: 0,
            psnr: f64::INFINITY,
            differing: 0,
        });
    }
    if !path.exists() {
        return Err(format!(
            "missing golden image {} (run with ARENADE_BLESS=1 to create it)",
            path.display()
        ));
    }
    let expected = read_png(path)?;
    match assert_matches(actual, &expected, tol) {
        Ok(d) => Ok(d),
        Err(err) => {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("golden");
            let actual_path = path.with_file_name(format!("{stem}.actual.png"));
            let _ = write_png(&actual_path, actual);
            Err(format!(
                "{} (wrote actual output to {}): {err}",
                path.display(),
                actual_path.display()
            ))
        }
    }
}

/// Compares `actual` against the golden PNG at `path` (or updates it when `ARENADE_BLESS=1`).
pub fn assert_golden_png(path: &Path, actual: &Rgba8, tol: Tolerance) -> Result<Diff, String> {
    let bless = std::env::var_os("ARENADE_BLESS")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    assert_golden_png_with_bless(path, actual, tol, bless)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputState;
    use crate::theme::{Theme, UiRect};
    use crate::widgets::{RectWidget, ScrollbarWidget, SeparatorWidget, SliderWidget};

    #[test]
    fn png_roundtrip_opaque_and_alpha_unpremultiply() {
        let mut pm = tiny_skia::Pixmap::new(4, 2).unwrap();
        // Premultiplied pixel (128, 64, 0, 128) unpremultiplies close to (255, 128, 0, 128).
        pm.data_mut()[0..4].copy_from_slice(&[128, 64, 0, 128]);
        pm.data_mut()[4..8].copy_from_slice(&[10, 20, 30, 255]);

        let alpha_img = Rgba8::from_pixmap(&pm);
        assert!(!alpha_img.is_opaque());
        assert_eq!(&alpha_img.px[0..4], &[255, 128, 0, 128]);
        assert_eq!(&alpha_img.px[4..8], &[10, 20, 30, 255]);

        let decoded_alpha = decode_png(&encode_png(&alpha_img).unwrap()).unwrap();
        assert_eq!(decoded_alpha, alpha_img);

        let opaque_img = Rgba8 {
            w: 2,
            h: 2,
            px: vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ],
        };
        assert!(opaque_img.is_opaque());
        let decoded_opaque = decode_png(&encode_png(&opaque_img).unwrap()).unwrap();
        assert_eq!(decoded_opaque, opaque_img);
    }

    #[test]
    fn diff_metrics_detect_exact_match_single_pixel_change_and_size_mismatch() {
        let a = Rgba8 {
            w: 10,
            h: 10,
            px: vec![128u8; 10 * 10 * 4],
        };
        let exact = diff(&a, &a).unwrap();
        assert_eq!(exact.max_abs, 0);
        assert_eq!(exact.p99, 0);
        assert_eq!(exact.differing, 0);
        assert!(exact.psnr.is_infinite());

        let mut b = a.clone();
        b.px[0] = 148; // +20 on 1 of 100 pixels -> 99% of pixels have delta 0 => p99 == 0
        let d = diff(&a, &b).unwrap();
        assert_eq!(d.max_abs, 20);
        assert_eq!(d.p99, 0);
        assert_eq!(d.differing, 1);
        assert!(d.psnr > 40.0 && d.psnr < 60.0);

        assert!(assert_matches(&a, &b, Tolerance::EXACT).is_err());
        assert!(assert_matches(&a, &b, Tolerance::TEXT_AA).is_ok());

        let smaller = Rgba8 {
            w: 8,
            h: 10,
            px: vec![0u8; 8 * 10 * 4],
        };
        assert!(diff(&a, &smaller).is_err());
    }

    #[test]
    fn assert_golden_png_detects_regression_and_writes_actual_png() {
        let dir = tempfile::tempdir().unwrap();
        let golden_path = dir.path().join("panel.png");
        let expected = Rgba8 {
            w: 4,
            h: 4,
            px: vec![50u8; 4 * 4 * 4],
        };

        // Missing golden without bless errors cleanly.
        assert!(
            assert_golden_png_with_bless(&golden_path, &expected, Tolerance::EXACT, false).is_err()
        );

        // Bless creates the golden PNG.
        assert_golden_png_with_bless(&golden_path, &expected, Tolerance::EXACT, true).unwrap();
        assert!(golden_path.is_file());
        assert_golden_png_with_bless(&golden_path, &expected, Tolerance::EXACT, false).unwrap();

        // Regression writes panel.actual.png alongside panel.png.
        let mut regressed = expected.clone();
        regressed.px[0] = 200;
        let err = assert_golden_png_with_bless(&golden_path, &regressed, Tolerance::EXACT, false)
            .unwrap_err();
        assert!(err.contains("image mismatch"));
        let actual_path = dir.path().join("panel.actual.png");
        assert!(actual_path.is_file());
        assert_eq!(read_png(&actual_path).unwrap(), regressed);
    }

    #[test]
    fn headless_widgets_canvas_golden_roundtrip() {
        let theme = Theme::lxqt_dark();
        let mut canvas = SurfaceCanvas::new(320, 180).unwrap();
        let input = InputState::new();

        canvas.clear(theme.bg_window);
        RectWidget::bordered(
            UiRect::new(8.0, 8.0, 304.0, 164.0),
            theme.bg_panel,
            theme.border,
        )
        .draw(&mut canvas, &theme);
        SeparatorWidget::horizontal(UiRect::new(16.0, 36.0, 260.0, 4.0)).draw(&mut canvas, &theme);

        let mut slider_val = 42.0_f32;
        let mut slider_drag = false;
        let _ = SliderWidget::new(UiRect::new(16.0, 52.0, 240.0, 24.0), 0.0, 100.0).show(
            &mut canvas,
            &input,
            &theme,
            &mut slider_val,
            &mut slider_drag,
        );

        let mut sb_offset = 2usize;
        let mut sb_drag = false;
        let _ = ScrollbarWidget {
            rect: UiRect::new(294.0, 16.0, 10.0, 148.0),
            total_items: 20,
            visible_items: 5,
        }
        .show(&mut canvas, &input, &theme, &mut sb_offset, &mut sb_drag);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("widgets.png");
        write_canvas_png(&path, &canvas).unwrap();

        let actual = Rgba8::from_canvas(&canvas);
        assert_golden_png_with_bless(&path, &actual, Tolerance::EXACT, false).unwrap();

        let mut mutated = actual.clone();
        mutated.px[400] = mutated.px[400].wrapping_add(120);
        assert!(assert_matches(&mutated, &actual, Tolerance::EXACT).is_err());
    }
}
