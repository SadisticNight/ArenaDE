//! CPU software canvas (`tiny-skia`) and text shaping/rasterization (`cosmic-text`).

use cosmic_text::{
    Align, Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, Wrap,
};
use tiny_skia::{Paint, PathBuilder, Pixmap, PixmapMut, Rect as SkiaRect, Stroke, Transform};

use crate::theme::{ColorRgba, UiRect};

/// Gamma `1.0 / 1.65` coverage LUT for terminal glyph stem darkening on dark backgrounds.
const TERM_ALPHA_GAMMA_LUT: [u8; 256] = [
    0, 9, 14, 17, 21, 24, 26, 29, 31, 34, 36, 38, 40, 42, 44, 46, 48, 49, 51, 53, 55, 56, 58, 59,
    61, 62, 64, 65, 67, 68, 70, 71, 72, 74, 75, 77, 78, 79, 80, 82, 83, 84, 85, 87, 88, 89, 90, 92,
    93, 94, 95, 96, 97, 98, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113,
    114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132,
    133, 134, 135, 136, 137, 137, 138, 139, 140, 141, 142, 143, 144, 145, 145, 146, 147, 148, 149,
    150, 151, 151, 152, 153, 154, 155, 156, 157, 157, 158, 159, 160, 161, 161, 162, 163, 164, 165,
    166, 166, 167, 168, 169, 170, 170, 171, 172, 173, 173, 174, 175, 176, 177, 177, 178, 179, 180,
    180, 181, 182, 183, 183, 184, 185, 186, 186, 187, 188, 189, 189, 190, 191, 192, 192, 193, 194,
    194, 195, 196, 197, 197, 198, 199, 199, 200, 201, 202, 202, 203, 204, 204, 205, 206, 206, 207,
    208, 209, 209, 210, 211, 211, 212, 213, 213, 214, 215, 215, 216, 217, 217, 218, 219, 219, 220,
    221, 221, 222, 223, 223, 224, 225, 225, 226, 227, 227, 228, 229, 229, 230, 231, 231, 232, 233,
    233, 234, 234, 235, 236, 236, 237, 238, 238, 239, 240, 240, 241, 241, 242, 243, 243, 244, 245,
    245, 246, 246, 247, 248, 248, 249, 250, 250, 251, 251, 252, 253, 253, 254, 254, 255,
];

/// Horizontal text alignment inside a [`UiRect`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Shared font database, glyph raster cache, and scratch layout buffer.
#[derive(Debug)]
pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    layouts: Vec<(String, [u32; 7], Buffer)>,
    system_fonts_loaded: bool,
    #[cfg(test)]
    layout_misses: usize,
}

impl TextEngine {
    /// Default primary font family for ArenaDE UI and monospace text.
    pub const DEFAULT_FONT_FAMILY: &'static str = "Hack Nerd Font";

    /// Loads `Hack Nerd Font` as the primary UI and monospace font directly without scanning
    /// the full fontconfig database, with `Hack`, `JetBrainsMono Nerd Font`, `DejaVu Sans Mono`,
    /// `Noto Sans`, and `DejaVu Sans` as fallbacks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_font_family(Self::DEFAULT_FONT_FAMILY)
    }

    /// Creates a [`TextEngine`] prioritizing `preferred_family` while loading direct font files
    /// without a full fontconfig directory scan.
    #[must_use]
    pub fn with_font_family(preferred_family: &str) -> Self {
        let mut db = cosmic_text::fontdb::Database::new();
        let home = std::env::var("HOME").ok();

        let mut loaded_primary: Option<&'static str> = None;
        let mut loaded_mono: Option<&'static str> = None;

        // 1. Primary Hack Nerd Font (user and system paths).
        let mut hack_nerd_candidates = [
            (
                "/usr/local/share/fonts/NerdFonts/HackNerdFont-Regular.ttf".to_string(),
                "/usr/local/share/fonts/NerdFonts/HackNerdFont-Bold.ttf".to_string(),
            ),
            (
                "/usr/share/fonts/NerdFonts/HackNerdFont-Regular.ttf".to_string(),
                "/usr/share/fonts/NerdFonts/HackNerdFont-Bold.ttf".to_string(),
            ),
            (
                "/usr/share/fonts/truetype/hack-nerd/HackNerdFont-Regular.ttf".to_string(),
                "/usr/share/fonts/truetype/hack-nerd/HackNerdFont-Bold.ttf".to_string(),
            ),
            (String::new(), String::new()),
            (String::new(), String::new()),
        ];
        if let Some(ref h) = home {
            hack_nerd_candidates[3] = (
                format!("{h}/.local/share/fonts/NerdFonts/HackNerdFont-Regular.ttf"),
                format!("{h}/.local/share/fonts/NerdFonts/HackNerdFont-Bold.ttf"),
            );
            hack_nerd_candidates[4] = (
                format!("{h}/.local/share/fonts/HackNerdFont-Regular.ttf"),
                format!("{h}/.local/share/fonts/HackNerdFont-Bold.ttf"),
            );
        }
        for (reg, bold) in &hack_nerd_candidates {
            if !reg.is_empty() && db.load_font_file(reg).is_ok() {
                let _ = db.load_font_file(bold);
                loaded_primary = Some("Hack Nerd Font");
                loaded_mono = Some("Hack Nerd Font");
                break;
            }
        }

        // 2. Fallback monospace / UI fonts (also provides Unicode symbol fallback glyphs).
        let mut jb_candidates = [
            (
                "/usr/share/fonts/truetype/jetbrains-nerd/JetBrainsMonoNerdFont-Regular.ttf"
                    .to_string(),
                "/usr/share/fonts/truetype/jetbrains-nerd/JetBrainsMonoNerdFont-Bold.ttf"
                    .to_string(),
            ),
            (String::new(), String::new()),
        ];
        if let Some(ref h) = home {
            jb_candidates[1] = (
                format!("{h}/.local/share/fonts/JetBrainsMonoNerdFont-Regular.ttf"),
                format!("{h}/.local/share/fonts/JetBrainsMonoNerdFont-Bold.ttf"),
            );
        }

        for (regular, bold, family, is_mono) in [
            (
                "/usr/share/fonts/truetype/hack/Hack-Regular.ttf",
                "/usr/share/fonts/truetype/hack/Hack-Bold.ttf",
                "Hack",
                true,
            ),
            (
                jb_candidates[0].0.as_str(),
                jb_candidates[0].1.as_str(),
                "JetBrainsMono Nerd Font",
                true,
            ),
            (
                jb_candidates[1].0.as_str(),
                jb_candidates[1].1.as_str(),
                "JetBrainsMono Nerd Font",
                true,
            ),
            (
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
                "DejaVu Sans Mono",
                true,
            ),
            (
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                "Noto Sans",
                false,
            ),
            (
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "DejaVu Sans",
                false,
            ),
        ] {
            if !regular.is_empty() && db.load_font_file(regular).is_ok() {
                let _ = db.load_font_file(bold);
                if loaded_primary.is_none() {
                    loaded_primary = Some(family);
                }
                if is_mono && loaded_mono.is_none() {
                    loaded_mono = Some(family);
                }
            }
        }

        let req = preferred_family.trim();
        let resolved_primary = if !req.is_empty()
            && db.faces().any(|f| {
                f.families
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(req))
            }) {
            req
        } else {
            loaded_primary.unwrap_or(Self::DEFAULT_FONT_FAMILY)
        };
        let resolved_mono = loaded_mono.unwrap_or(resolved_primary);

        db.set_sans_serif_family(resolved_primary);
        db.set_monospace_family(resolved_mono);

        let mut system_fonts_loaded = false;
        if db.is_empty() {
            db.load_system_fonts();
            system_fonts_loaded = true;
        }
        let font_system = FontSystem::new_with_locale_and_db("es-PY".into(), db);
        let swash_cache = SwashCache::new();
        let layouts = Vec::with_capacity(256);
        Self {
            font_system,
            swash_cache,
            layouts,
            system_fonts_loaded,
            #[cfg(test)]
            layout_misses: 0,
        }
    }

    /// Loads optional system fonts used by the terminal and activates `family` as the monospace
    /// font if present in the font database.
    pub fn set_terminal_font_family(&mut self, family: &str) {
        self.set_terminal_fonts(family, "");
    }

    /// Selects the first available family, optionally loading explicit local font files.
    pub fn set_terminal_fonts(&mut self, families: &str, files: &str) {
        let db = self.font_system.db_mut();
        for path in [
            "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/firacode/FiraCode-Regular.ttf",
            "/usr/share/fonts/truetype/firacode/FiraCode-Bold.ttf",
        ] {
            let _ = db.load_font_file(path);
        }
        for path in files
            .split(',')
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            let _ = db.load_font_file(path);
        }
        let mut matched = find_matching_family(db, families);
        if matched.is_none()
            && !self.system_fonts_loaded
            && families.split(',').any(|f| !f.trim().is_empty())
        {
            db.load_system_fonts();
            self.system_fonts_loaded = true;
            matched = find_matching_family(db, families);
        }
        if let Some(name) = matched {
            db.set_monospace_family(name);
        }
        self.layouts.clear();
        self.swash_cache = SwashCache::new();
    }

    /// Loads all system font directories into this engine's font database if not yet loaded.
    pub fn ensure_system_fonts_loaded(&mut self) {
        if !self.system_fonts_loaded {
            self.font_system.db_mut().load_system_fonts();
            self.system_fonts_loaded = true;
        }
    }

    /// Lists all font families currently loaded in this engine without scanning disk.
    pub fn loaded_font_families(&self) -> Vec<core_arena::InlineStr<128>> {
        collect_font_families(self.font_system.db(), false)
    }

    /// Scans system font directories and returns all discovered font families sorted by name.
    /// Intended to be called from a background worker rather than during rendering.
    pub fn discover_system_font_families() -> Vec<core_arena::InlineStr<128>> {
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_system_fonts();
        collect_font_families(&db, false)
    }

    /// Lists loaded monospace families without scanning font directories.
    /// Call when opening a font selector, rather than during rendering.
    pub fn monospace_families(&self) -> Vec<core_arena::InlineStr<128>> {
        collect_font_families(self.font_system.db(), true)
    }

    /// Loads optional system fonts used by the terminal, independently of desktop text.
    pub fn terminal_fonts(&mut self, use_fira_code: bool) {
        self.set_terminal_font_family(if use_fira_code {
            "Fira Code"
        } else {
            Self::DEFAULT_FONT_FAMILY
        });
    }

    /// Shapes and rasterizes a single line of text left-aligned inside `rect`.
    pub fn draw_text_line(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        rect: UiRect,
        font_size: f32,
        line_height: f32,
        color: ColorRgba,
    ) {
        self.draw_text_aligned(
            pixmap,
            text,
            rect,
            font_size,
            line_height,
            color,
            TextAlign::Left,
        );
    }

    /// Shapes and rasterizes single-line proportional UI text clipped cleanly to `rect` with alignment.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        rect: UiRect,
        font_size: f32,
        line_height: f32,
        color: ColorRgba,
        align: TextAlign,
    ) {
        self.draw_text_with_family(
            pixmap,
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::SansSerif,
            1,
            None,
            0,
        );
    }

    /// Shapes and rasterizes multi-line wrapped proportional UI text clipped to `rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_wrapped(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        rect: UiRect,
        font_size: f32,
        line_height: f32,
        color: ColorRgba,
        align: TextAlign,
        max_lines: usize,
    ) {
        self.draw_text_with_family(
            pixmap,
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::SansSerif,
            max_lines.max(1),
            None,
            0,
        );
    }

    /// Shapes and rasterizes single-line monospace text clipped cleanly to `rect` with alignment.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned_mono(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        rect: UiRect,
        font_size: f32,
        line_height: f32,
        color: ColorRgba,
        align: TextAlign,
    ) {
        self.draw_text_with_family(
            pixmap,
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::Monospace,
            1,
            None,
            0,
        );
    }

    /// Measures the rendered pixel width of a single line of proportional UI text using the
    /// internal layout LRU cache without allocating on repeated calls.
    pub fn measure_text_width(
        &mut self,
        text: &str,
        font_size: f32,
        line_height: f32,
        bold: bool,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let style = (if bold { 1 } else { 0 }) | 4;
        let rect_w = 4096.0_f32;
        let rect_h = line_height.max(8.0);
        let _ = self.ensure_layout(
            text,
            rect_w,
            rect_h,
            font_size,
            line_height,
            TextAlign::Left,
            Family::SansSerif,
            1,
            style,
        );
        let scratch = &mut self.layouts.last_mut().expect("layout inserted").2;
        scratch.shape_until_scroll(&mut self.font_system, false);
        scratch
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0_f32, f32::max)
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_layout(
        &mut self,
        text: &str,
        rect_w: f32,
        rect_h: f32,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
        family: Family<'_>,
        max_lines: usize,
        style: u32,
    ) -> &mut Buffer {
        let metrics = Metrics::new(font_size.max(6.0), line_height.max(8.0));
        let cosmic_align = match align {
            TextAlign::Left => Align::Left,
            TextAlign::Center => Align::Center,
            TextAlign::Right => Align::Right,
        };

        // Include every layout-affecting input; color and position affect only composition.
        let key = [
            font_size.to_bits(),
            line_height.to_bits(),
            rect_w.to_bits(),
            rect_h.to_bits(),
            align as u32,
            match family {
                Family::Monospace => 1,
                Family::Name("DejaVu Sans") => 2,
                _ => 0,
            },
            max_lines as u32 | (style << 24),
        ];
        let hit = self
            .layouts
            .iter()
            .position(|(cached_text, cached_key, _)| cached_text == text && cached_key == &key);
        let index = if let Some(index) = hit {
            index
        } else {
            #[cfg(test)]
            {
                self.layout_misses += 1;
            }
            if self.layouts.len() == 256 {
                self.layouts.remove(0);
            }
            self.layouts
                .push((text.to_owned(), key, Buffer::new_empty(metrics)));
            let index = self.layouts.len() - 1;
            let mut buf = self.layouts[index].2.borrow_with(&mut self.font_system);
            if max_lines <= 1 {
                buf.set_wrap(Wrap::None);
                buf.set_ellipsize(if style & 4 != 0 {
                    Ellipsize::None
                } else {
                    Ellipsize::End(EllipsizeHeightLimit::Lines(1))
                });
            } else {
                buf.set_wrap(Wrap::WordOrGlyph);
                buf.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(max_lines)));
            }
            buf.set_metrics_and_size(
                metrics,
                Some(rect_w.max(1.0)),
                Some(rect_h.max(metrics.line_height)),
            );
            buf.set_text(
                text,
                &Attrs::new()
                    .family(family)
                    .weight(if style & 1 != 0 {
                        cosmic_text::Weight::BOLD
                    } else {
                        cosmic_text::Weight::NORMAL
                    })
                    .style(if style & 2 != 0 {
                        cosmic_text::Style::Italic
                    } else {
                        cosmic_text::Style::Normal
                    }),
                Shaping::Advanced,
                Some(cosmic_align),
            );
            index
        };
        // Move hits to the most recently used end without reallocating the vector.
        self.layouts[index..].rotate_left(1);
        &mut self.layouts.last_mut().expect("layout inserted").2
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_with_family(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        rect: UiRect,
        font_size: f32,
        line_height: f32,
        color: ColorRgba,
        align: TextAlign,
        family: Family<'_>,
        max_lines: usize,
        clip: Option<UiRect>,
        style: u32,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || color.a == 0 {
            return;
        }
        let line_height_clamped = line_height.max(8.0);
        let _ = self.ensure_layout(
            text,
            rect.w,
            rect.h,
            font_size,
            line_height,
            align,
            family,
            max_lines,
            style,
        );

        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let clip = clip.unwrap_or(rect);
        let clip_x0 = (rect.x.max(clip.x).floor() as i32).clamp(0, pw);
        let clip_y0 = (rect.y.max(clip.y).floor() as i32).clamp(0, ph);
        let clip_x1 = ((rect.x + rect.w).min(clip.x + clip.w).ceil() as i32).clamp(0, pw);
        let clip_y1 = ((rect.y + rect.h).min(clip.y + clip.h).ceil() as i32).clamp(0, ph);
        if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            return;
        }

        let origin_x = rect.x.round() as i32;
        let origin_y = if max_lines <= 1 {
            (rect.y + ((rect.h - line_height_clamped) * 0.5).max(0.0)).round() as i32
        } else {
            rect.y.round() as i32
        };
        let pixels = pixmap.data_mut();
        let stride_px = pw as usize;
        let base_alpha = color.a as u32;
        let is_terminal = style & 4 != 0;
        let scratch = &mut self.layouts.last_mut().expect("layout inserted").2;

        scratch.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            color.to_cosmic(),
            |gx, gy, w, h, px_color| {
                let mut sa = (px_color.a() as u32 * base_alpha + 127) / 255;
                if sa == 0 {
                    return;
                }
                if is_terminal
                    && (px_color.r() as u32 + px_color.g() as u32 + px_color.b() as u32) > 180
                {
                    sa = u32::from(TERM_ALPHA_GAMMA_LUT[sa.min(255) as usize]);
                }
                let x_start = (origin_x + gx).max(clip_x0);
                let y_start = (origin_y + gy).max(clip_y0);
                let x_end = (origin_x + gx + w as i32).min(clip_x1);
                let y_end = (origin_y + gy + h as i32).min(clip_y1);
                if x_start >= x_end || y_start >= y_end {
                    return;
                }

                let sr = px_color.r() as u32;
                let sg = px_color.g() as u32;
                let sb = px_color.b() as u32;
                let sr_p = (sr * sa + 127) / 255;
                let sg_p = (sg * sa + 127) / 255;
                let sb_p = (sb * sa + 127) / 255;
                let inv_a = 255 - sa;

                for py in y_start..y_end {
                    let row_base = py as usize * stride_px;
                    for px in x_start..x_end {
                        let off = (row_base + px as usize) * 4;
                        if sa == 255 {
                            pixels[off] = sr as u8;
                            pixels[off + 1] = sg as u8;
                            pixels[off + 2] = sb as u8;
                            pixels[off + 3] = 255;
                        } else {
                            pixels[off] =
                                (sr_p + (pixels[off] as u32 * inv_a + 127) / 255).min(255) as u8;
                            pixels[off + 1] = (sg_p + (pixels[off + 1] as u32 * inv_a + 127) / 255)
                                .min(255) as u8;
                            pixels[off + 2] = (sb_p + (pixels[off + 2] as u32 * inv_a + 127) / 255)
                                .min(255) as u8;
                            pixels[off + 3] =
                                (sa + (pixels[off + 3] as u32 * inv_a + 127) / 255).min(255) as u8;
                        }
                    }
                }
            },
        );
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Offscreen software pixel buffer wrapping [`tiny_skia::Pixmap`].
#[derive(Clone, Debug)]
pub struct SurfaceCanvas {
    pixmap: Pixmap,
    material_source: Option<std::sync::Arc<crate::materials::PreparedMaterial>>,
    material_style: crate::Material,
    material_tint: ColorRgba,
    material_background: Option<Pixmap>,
}

impl SurfaceCanvas {
    /// Allocates a `width x height` canvas filled with transparent black.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let pixmap = Pixmap::new(width.max(1), height.max(1))?;
        Some(Self {
            pixmap,
            material_source: None,
            material_style: crate::Material {
                kind: crate::MaterialKind::Solid,
                opacity: 100,
                blur_radius: 0,
            },
            material_tint: ColorRgba::rgb(32, 32, 32),
            material_background: None,
        })
    }

    /// Returns the canvas width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.pixmap.width()
    }

    /// Returns the canvas height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.pixmap.height()
    }

    /// Resizes the backing pixmap only when dimensions actually changed.
    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.pixmap.width() != w || self.pixmap.height() != h {
            if let Some(new_pixmap) = Pixmap::new(w, h) {
                self.pixmap = new_pixmap;
                self.rebuild_material_background();
            }
        }
    }

    /// Fills the entire canvas with a solid color.
    pub fn clear(&mut self, color: ColorRgba) {
        self.pixmap.fill(color.to_tiny_skia());
    }

    /// Prepare outside frame(). Source decoding/blur is never part of window startup.
    pub fn configure_material(&mut self, cfg: &crate::ArenaConfig) {
        self.configure_material_source(
            cfg,
            crate::materials::PreparedMaterial::cached(cfg).map(std::sync::Arc::new),
        );
    }
    /// Stores material style/source without allocating a full-surface backing pixmap,
    /// so child popups can still inherit the material via [`Self::inherit_material`].
    pub fn configure_material_metadata(&mut self, cfg: &crate::ArenaConfig) {
        self.material_style = cfg.window_material;
        self.material_tint = cfg.theme.bg_window;
        self.material_source =
            crate::materials::PreparedMaterial::cached(cfg).map(std::sync::Arc::new);
        self.material_background = None;
    }
    pub fn configure_material_source(
        &mut self,
        cfg: &crate::ArenaConfig,
        source: Option<std::sync::Arc<crate::materials::PreparedMaterial>>,
    ) {
        self.material_style = cfg.window_material;
        self.material_tint = cfg.theme.bg_window;
        self.material_source = source;
        self.rebuild_material_background();
    }
    pub fn inherit_material(&mut self, source: &Self) {
        self.material_style = source.material_style;
        self.material_tint = source.material_tint;
        self.material_source = source.material_source.clone();
        self.rebuild_material_background();
    }
    fn rebuild_material_background(&mut self) {
        self.material_background = None;
        if self.material_style.kind == crate::MaterialKind::Solid
            || u64::from(self.width()) * u64::from(self.height()) > 2_097_152
        {
            return;
        }
        if let Some(mut background) = Pixmap::new(self.width(), self.height()) {
            if let Some(source) = self
                .material_source
                .as_ref()
                .filter(|_| self.material_style.kind.uses_texture())
            {
                source.paint_pixmap(
                    &mut background,
                    self.material_tint,
                    self.material_style.opacity,
                );
            } else {
                let mut color = self.material_tint;
                color.a = (u16::from(self.material_style.opacity.min(100)) * 255 / 100) as u8;
                background.fill(color.to_tiny_skia());
            }
            self.material_background = Some(background);
        }
    }
    /// Native window background: cached memcpy, no allocation, decoding or blur per frame.
    pub fn clear_window(&mut self, fallback: ColorRgba) {
        if let Some(background) = &self.material_background {
            self.pixmap.data_mut().copy_from_slice(background.data());
        } else {
            self.clear(fallback);
        }
    }
    /// Paint a rounded material surface without affecting transparent overlay margins.
    pub fn draw_material_surface(&mut self, rect: UiRect, fallback: ColorRgba, radius: f32) {
        let Some(background) = &self.material_background else {
            self.draw_rounded_box_sdf(rect, radius, Some((fallback, fallback)), 0.0, None);
            return;
        };
        let width = self.pixmap.width() as usize;
        let height = self.pixmap.height();
        let left = rect.x.max(0.0) as u32;
        let top = rect.y.max(0.0) as u32;
        let right = (rect.x + rect.w).max(0.0).min(width as f32) as u32;
        let bottom = (rect.y + rect.h).max(0.0).min(height as f32) as u32;
        if right <= left || bottom <= top {
            return;
        }
        let radius = radius.max(0.0).min(rect.w.min(rect.h) * 0.5);
        let source = background.data();
        let target = self.pixmap.data_mut();
        let surface_alpha = fallback.a;
        for y in top..bottom {
            if surface_alpha == 255
                && self.material_style.kind != crate::MaterialKind::Glass
                && (radius == 0.0
                    || (y as f32 >= rect.y + radius
                        && (y as f32 + 1.0) <= rect.y + rect.h - radius))
            {
                let start = (y as usize * width + left as usize) * 4;
                let end = (y as usize * width + right as usize) * 4;
                target[start..end].copy_from_slice(&source[start..end]);
                continue;
            }
            for x in left..right {
                let dx = ((x as f32 + 0.5 - rect.x - rect.w * 0.5).abs() - rect.w * 0.5 + radius)
                    .max(0.0);
                let dy = ((y as f32 + 0.5 - rect.y - rect.h * 0.5).abs() - rect.h * 0.5 + radius)
                    .max(0.0);
                let coverage = if dx > 0.0 && dy > 0.0 {
                    ((radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u8
                } else {
                    255
                };
                let coverage = ((u16::from(coverage) * u16::from(surface_alpha) + 127) / 255) as u8;
                let i = (y as usize * width + x as usize) * 4;
                if coverage == 255 && source[i + 3] == 255 {
                    target[i..i + 4].copy_from_slice(&source[i..i + 4]);
                } else if coverage > 0 {
                    let mut pixel = [0; 4];
                    for c in 0..4 {
                        pixel[c] =
                            ((u16::from(source[i + c]) * u16::from(coverage) + 127) / 255) as u8;
                    }
                    let back = target[i..i + 4].try_into().expect("RGBA pixel");
                    target[i..i + 4].copy_from_slice(&core_material::composite_over(pixel, back));
                }
            }
        }
    }

    /// Draws a filled axis-aligned rectangle.
    pub fn fill_rect(&mut self, rect: UiRect, color: ColorRgba) {
        let Some(skia_rect) = SkiaRect::from_xywh(rect.x, rect.y, rect.w, rect.h) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: false,
            ..Paint::default()
        };
        paint.set_color(color.to_tiny_skia());
        self.pixmap
            .fill_rect(skia_rect, &paint, Transform::identity(), None);
    }

    /// Draws a crisp pixel-aligned rectangular outline inside `rect` with stroke width `thickness`.
    pub fn stroke_rect(&mut self, rect: UiRect, thickness: f32, color: ColorRgba) {
        let t = thickness.max(1.0);
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let inner_h = (rect.h - 2.0 * t).max(0.0);
        self.fill_rect(UiRect::new(rect.x, rect.y, rect.w, t.min(rect.h)), color);
        if rect.h > t {
            self.fill_rect(UiRect::new(rect.x, rect.y + rect.h - t, rect.w, t), color);
        }
        if inner_h > 0.0 {
            self.fill_rect(
                UiRect::new(rect.x, rect.y + t, t.min(rect.w), inner_h),
                color,
            );
            if rect.w > t {
                self.fill_rect(
                    UiRect::new(rect.x + rect.w - t, rect.y + t, t, inner_h),
                    color,
                );
            }
        }
    }

    /// Draws left-aligned text inside `rect` using the provided `font_size`.
    pub fn draw_text(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
    ) {
        let line_height = (font_size * 1.4).max(font_size + 4.0);
        let mut pm = self.pixmap.as_mut();
        text_engine.draw_text_line(&mut pm, text, rect, font_size, line_height, color);
    }

    /// Draws text inside `rect` with explicit line height and alignment.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
    ) {
        let mut pm = self.pixmap.as_mut();
        text_engine.draw_text_aligned(&mut pm, text, rect, font_size, line_height, color, align);
    }

    /// Draws system sans-serif text independently of the configured UI font.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_system_sans(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
    ) {
        text_engine.draw_text_with_family(
            &mut self.pixmap.as_mut(),
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::Name("DejaVu Sans"),
            1,
            None,
            0,
        );
    }

    /// Draws bold proportional text inside `rect` with explicit line height and alignment.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned_bold(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
    ) {
        text_engine.draw_text_with_family(
            &mut self.pixmap.as_mut(),
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::SansSerif,
            1,
            None,
            1,
        );
    }

    /// Draws text using fixed layout bounds and a separate, allocation-free viewport clip.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned_clipped(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        clip: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
    ) {
        text_engine.draw_text_with_family(
            &mut self.pixmap.as_mut(),
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::SansSerif,
            1,
            Some(clip),
            0,
        );
    }

    /// Draws wrapped multi-line text inside `rect` up to `max_lines` with ellipsis.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_wrapped(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
        max_lines: usize,
    ) {
        let mut pm = self.pixmap.as_mut();
        text_engine.draw_text_wrapped(
            &mut pm,
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            max_lines,
        );
    }

    /// Draws monospace text (for terminal / technical values) inside `rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_mono(
        &mut self,
        text_engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
    ) {
        let mut pm = self.pixmap.as_mut();
        text_engine.draw_text_aligned_mono(
            &mut pm,
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
        );
    }

    /// Shapes terminal text without inserting ellipses into a cell or run.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_terminal_text(
        &mut self,
        engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        bold: bool,
        italic: bool,
    ) {
        engine.draw_text_with_family(
            &mut self.pixmap.as_mut(),
            text,
            rect,
            font_size,
            rect.h,
            color,
            TextAlign::Left,
            Family::Monospace,
            1,
            None,
            4 | u32::from(bold) | (u32::from(italic) << 1),
        );
    }

    /// Draws single-line styled monospace text aligned and clipped inside `rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_terminal_text_aligned(
        &mut self,
        engine: &mut TextEngine,
        text: &str,
        rect: UiRect,
        color: ColorRgba,
        font_size: f32,
        line_height: f32,
        align: TextAlign,
        bold: bool,
        italic: bool,
    ) {
        engine.draw_text_with_family(
            &mut self.pixmap.as_mut(),
            text,
            rect,
            font_size,
            line_height,
            color,
            align,
            Family::Monospace,
            1,
            Some(rect),
            u32::from(bold) | (u32::from(italic) << 1),
        );
    }

    /// Draws a filled anti-aliased circle centered at `(cx, cy)` with radius `r`.
    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: ColorRgba) {
        if r <= 0.0 {
            return;
        }
        let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color.to_tiny_skia());
        self.pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// Draws a stroked anti-aliased circle centered at `(cx, cy)` with radius `r`.
    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, width: f32, color: ColorRgba) {
        if r <= 0.0 {
            return;
        }
        let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color.to_tiny_skia());
        let stroke = Stroke {
            width: width.max(1.0),
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    /// Draws a line segment from `(x0, y0)` to `(x1, y1)`.
    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: ColorRgba) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        let Some(path) = pb.finish() else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color.to_tiny_skia());
        let stroke = Stroke {
            width: width.max(1.0),
            line_cap: tiny_skia::LineCap::Round,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    /// Zero-allocation analytic SDF rasterizer for a rounded rectangle with optional
    /// vertical gradient fill and anti-aliased inner border.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_rounded_box_sdf(
        &mut self,
        rect: UiRect,
        radius: f32,
        fill: Option<(ColorRgba, ColorRgba)>,
        border_width: f32,
        border_color: Option<ColorRgba>,
    ) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let pw = self.pixmap.width() as i32;
        let ph = self.pixmap.height() as i32;
        let x0 = (rect.x.floor() as i32).clamp(0, pw);
        let y0 = (rect.y.floor() as i32).clamp(0, ph);
        let x1 = ((rect.x + rect.w).ceil() as i32).clamp(0, pw);
        let y1 = ((rect.y + rect.h).ceil() as i32).clamp(0, ph);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let r = radius.clamp(0.0, (rect.w * 0.5).min(rect.h * 0.5));
        let bw = if border_color.is_some() {
            border_width.max(1.0)
        } else {
            0.0
        };
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let ix = (rect.w * 0.5 - r).max(0.0);
        let iy = (rect.h * 0.5 - r).max(0.0);
        let inv_h = 1.0 / rect.h.max(1.0);

        let (br, bg, bb, ba) = match border_color {
            Some(c) if c.a > 0 => {
                let a = c.a as f32 / 255.0;
                (
                    (c.r as f32 / 255.0) * a,
                    (c.g as f32 / 255.0) * a,
                    (c.b as f32 / 255.0) * a,
                    a,
                )
            }
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        // In the fully covered interior, an opaque fill is a contiguous pixel copy.
        // Keep the analytic coverage calculation for the rounded edges and translucent fills.
        let solid = fill.and_then(|(top, bottom)| {
            (top == bottom && top.a == 255).then_some([top.r, top.g, top.b, 255])
        });
        let inset = (bw + 0.5).max(r);
        let solid_x0 = ((rect.x + inset - 0.5).ceil() as i32).clamp(x0, x1);
        let solid_x1 = (((rect.right() - inset - 0.5).floor() as i32) + 1).clamp(solid_x0, x1);
        let pixels = self.pixmap.data_mut();
        let stride = pw as usize;

        for py in y0..y1 {
            let py_c = py as f32 + 0.5;
            let t = ((py_c - rect.y) * inv_h).clamp(0.0, 1.0);
            let (fr, fg, fb, fa) = match fill {
                Some((top, bot)) => {
                    let a = ((top.a as f32) + (bot.a as f32 - top.a as f32) * t) / 255.0;
                    let cr = ((top.r as f32) + (bot.r as f32 - top.r as f32) * t) / 255.0;
                    let cg = ((top.g as f32) + (bot.g as f32 - top.g as f32) * t) / 255.0;
                    let cb = ((top.b as f32) + (bot.b as f32 - top.b as f32) * t) / 255.0;
                    (cr * a, cg * a, cb * a, a)
                }
                None => (0.0, 0.0, 0.0, 0.0),
            };

            let dy = (py_c - cy).abs() - iy;
            let dy_pos = dy.max(0.0);
            let row_off = py as usize * stride;

            let interior =
                solid.filter(|_| py_c >= rect.y + bw + 0.5 && py_c <= rect.bottom() - bw - 0.5);
            let (left_end, right_start) = if let Some(rgba) = interior {
                let start = (row_off + solid_x0 as usize) * 4;
                let end = (row_off + solid_x1 as usize) * 4;
                pixels[start..end].as_chunks_mut::<4>().0.fill(rgba);
                (solid_x0, solid_x1)
            } else {
                (x1, x1)
            };
            for px in (x0..left_end).chain(right_start..x1) {
                let px_c = px as f32 + 0.5;
                let dx = (px_c - cx).abs() - ix;
                let dist = if dx > 0.0 && dy > 0.0 {
                    dx.hypot(dy_pos)
                } else {
                    dx.max(dy)
                } - r;

                let outer_cov = (0.5 - dist).clamp(0.0, 1.0);
                if outer_cov <= 0.0 {
                    continue;
                }

                let (fill_cov, border_cov) = if bw > 0.0 {
                    let inner_cov = (0.5 - (dist + bw)).clamp(0.0, 1.0);
                    let f_cov = if fill.is_some() { inner_cov } else { 0.0 };
                    let b_cov = (outer_cov - inner_cov).max(0.0);
                    (f_cov, b_cov)
                } else if fill.is_some() {
                    (outer_cov, 0.0)
                } else {
                    (0.0, 0.0)
                };

                let sr = fr * fill_cov + br * border_cov;
                let sg = fg * fill_cov + bg * border_cov;
                let sb = fb * fill_cov + bb * border_cov;
                let sa = (fa * fill_cov + ba * border_cov).clamp(0.0, 1.0);
                if sa <= 0.0 {
                    continue;
                }

                let off = (row_off + px as usize) * 4;
                if sa >= 0.999 {
                    pixels[off] = (sr * 255.0 + 0.5).min(255.0) as u8;
                    pixels[off + 1] = (sg * 255.0 + 0.5).min(255.0) as u8;
                    pixels[off + 2] = (sb * 255.0 + 0.5).min(255.0) as u8;
                    pixels[off + 3] = 255;
                } else {
                    let inv = 1.0 - sa;
                    pixels[off] = ((sr * 255.0) + pixels[off] as f32 * inv + 0.5).min(255.0) as u8;
                    pixels[off + 1] =
                        ((sg * 255.0) + pixels[off + 1] as f32 * inv + 0.5).min(255.0) as u8;
                    pixels[off + 2] =
                        ((sb * 255.0) + pixels[off + 2] as f32 * inv + 0.5).min(255.0) as u8;
                    pixels[off + 3] =
                        ((sa * 255.0) + pixels[off + 3] as f32 * inv + 0.5).min(255.0) as u8;
                }
            }
        }
    }

    /// Draws a filled rounded rectangle with solid `color`.
    pub fn fill_rounded_rect(&mut self, rect: UiRect, radius: f32, color: ColorRgba) {
        if radius <= 0.5 {
            self.fill_rect(rect, color);
        } else {
            self.draw_rounded_box_sdf(rect, radius, Some((color, color)), 0.0, None);
        }
    }

    /// Draws a filled rounded rectangle with a vertical gradient from `top` to `bottom`.
    pub fn fill_rounded_rect_gradient(
        &mut self,
        rect: UiRect,
        radius: f32,
        top: ColorRgba,
        bottom: ColorRgba,
    ) {
        self.draw_rounded_box_sdf(rect, radius, Some((top, bottom)), 0.0, None);
    }

    /// Draws a rounded rectangular outline inside `rect`.
    pub fn stroke_rounded_rect(
        &mut self,
        rect: UiRect,
        radius: f32,
        thickness: f32,
        color: ColorRgba,
    ) {
        if radius <= 0.5 {
            self.stroke_rect(rect, thickness, color);
        } else {
            self.draw_rounded_box_sdf(rect, radius, None, thickness, Some(color));
        }
    }

    /// Draws a soft multi-step compositor-friendly drop shadow behind `rect`.
    pub fn draw_drop_shadow(&mut self, rect: UiRect, radius: f32, spread: f32, max_alpha: u8) {
        let steps = 4usize;
        let step_px = (spread / steps as f32).max(1.0);
        for i in (1..=steps).rev() {
            let expand = step_px * i as f32;
            let a = (u32::from(max_alpha) / (i as u32 * 2 + 1)).min(255) as u8;
            if a == 0 {
                continue;
            }
            let sh = UiRect::new(
                rect.x - expand,
                rect.y - expand + 1.5,
                rect.w + expand * 2.0,
                rect.h + expand * 2.0,
            );
            self.fill_rounded_rect(sh, radius + expand * 0.6, ColorRgba::rgba(0, 0, 0, a));
        }
    }

    /// Draws a Windows-style shortcut badge (light rounded card with a curved blue arrow)
    /// in the bottom-left corner of `icon_rect`.
    pub fn draw_shortcut_badge(&mut self, icon_rect: UiRect) {
        if icon_rect.w < 12.0 || icon_rect.h < 12.0 {
            return;
        }
        let s = (icon_rect.w.min(icon_rect.h) * 0.36).clamp(8.0, 22.0);
        let x = icon_rect.x;
        let y = icon_rect.y + icon_rect.h - s;
        let badge = UiRect::new(x, y, s, s);
        let radius = (s * 0.22).max(1.5);
        let fill = ColorRgba::rgba(255, 255, 255, 240);
        self.draw_rounded_box_sdf(
            badge,
            radius,
            Some((fill, fill)),
            1.0,
            Some(ColorRgba::rgba(15, 23, 42, 175)),
        );

        let arrow_color = ColorRgba::rgb(0x00, 0x67, 0xC0);
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(arrow_color.to_tiny_skia());

        let mut stem = PathBuilder::new();
        stem.move_to(x + s * 0.24, y + s * 0.76);
        stem.quad_to(x + s * 0.24, y + s * 0.36, x + s * 0.64, y + s * 0.36);
        if let Some(path) = stem.finish() {
            let stroke = Stroke {
                width: (s * 0.14).clamp(1.2, 2.4),
                line_cap: tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }

        let mut head = PathBuilder::new();
        head.move_to(x + s * 0.80, y + s * 0.36);
        head.line_to(x + s * 0.52, y + s * 0.18);
        head.line_to(x + s * 0.52, y + s * 0.54);
        head.close();
        if let Some(path) = head.finish() {
            self.pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// Draws a filled time-series area chart with an anti-aliased top stroke inside `rect`.
    /// Zero heap allocations.
    pub fn draw_area_series(
        &mut self,
        rect: UiRect,
        samples: &[f32],
        max_val: f32,
        fill: ColorRgba,
        stroke: ColorRgba,
        stroke_width: f32,
    ) {
        if samples.len() < 2 || rect.w <= 1.0 || rect.h <= 1.0 || max_val <= 0.0 {
            return;
        }
        let pw = self.pixmap.width() as i32;
        let ph = self.pixmap.height() as i32;
        let x0 = (rect.x.floor() as i32).clamp(0, pw);
        let x1 = ((rect.x + rect.w).ceil() as i32).clamp(0, pw);
        let y0 = (rect.y.floor() as i32).clamp(0, ph);
        let y1 = ((rect.y + rect.h).ceil() as i32).clamp(0, ph);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let stride = pw as usize;
        let pixels = self.pixmap.data_mut();
        let n_minus_1 = (samples.len() - 1) as f32;
        let inv_w = 1.0 / (rect.w - 1.0).max(1.0);
        let bottom = rect.bottom();
        let half_sw = (stroke_width * 0.5).max(0.5);
        let mut prev_top_y: Option<f32> = None;

        for px in x0..x1 {
            let t = (((px as f32 + 0.5) - rect.x) * inv_w).clamp(0.0, 1.0);
            let fidx = t * n_minus_1;
            let idx = (fidx.floor() as usize).min(samples.len() - 2);
            let frac = fidx - idx as f32;
            let v = samples[idx] + (samples[idx + 1] - samples[idx]) * frac;
            let norm = (v / max_val).clamp(0.0, 1.0);
            let top_y = (bottom - norm * rect.h).clamp(rect.y, bottom);

            if fill.a > 0 {
                let fill_start = (top_y.floor() as i32).clamp(y0, y1);
                for py in fill_start..y1 {
                    let py_f = py as f32 + 0.5;
                    let cov = (py_f - top_y + 0.5).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        blend_pixel_premul(pixels, stride, px, py, fill, cov);
                    }
                }
            }

            if stroke.a > 0 && stroke_width > 0.0 {
                let seg_min = prev_top_y.map_or(top_y, |p| p.min(top_y));
                let seg_max = prev_top_y.map_or(top_y, |p| p.max(top_y));
                let sy0 = ((seg_min - half_sw - 1.0).floor() as i32).clamp(y0, y1);
                let sy1 = ((seg_max + half_sw + 1.0).ceil() as i32).clamp(y0, y1);
                for py in sy0..sy1 {
                    let py_f = py as f32 + 0.5;
                    let dist = if py_f < seg_min {
                        seg_min - py_f
                    } else if py_f > seg_max {
                        py_f - seg_max
                    } else {
                        0.0
                    };
                    let cov = (half_sw + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        blend_pixel_premul(pixels, stride, px, py, stroke, cov);
                    }
                }
            }
            prev_top_y = Some(top_y);
        }
    }

    /// Draws a dashed time-series polyline inside `rect` with zero heap allocations.
    pub fn draw_dashed_series(
        &mut self,
        rect: UiRect,
        samples: &[f32],
        max_val: f32,
        color: ColorRgba,
        dash_px: f32,
    ) {
        if samples.len() < 2 || rect.w <= 1.0 || rect.h <= 1.0 || max_val <= 0.0 || color.a == 0 {
            return;
        }
        let pw = self.pixmap.width() as i32;
        let ph = self.pixmap.height() as i32;
        let x0 = (rect.x.floor() as i32).clamp(0, pw);
        let x1 = ((rect.x + rect.w).ceil() as i32).clamp(0, pw);
        let y0 = (rect.y.floor() as i32).clamp(0, ph);
        let y1 = ((rect.y + rect.h).ceil() as i32).clamp(0, ph);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let stride = pw as usize;
        let pixels = self.pixmap.data_mut();
        let n_minus_1 = (samples.len() - 1) as f32;
        let inv_w = 1.0 / (rect.w - 1.0).max(1.0);
        let bottom = rect.bottom();
        let period = (dash_px.max(2.0)) * 2.0;
        let mut prev_top_y: Option<f32> = None;

        for px in x0..x1 {
            let t = (((px as f32 + 0.5) - rect.x) * inv_w).clamp(0.0, 1.0);
            let fidx = t * n_minus_1;
            let idx = (fidx.floor() as usize).min(samples.len() - 2);
            let frac = fidx - idx as f32;
            let v = samples[idx] + (samples[idx + 1] - samples[idx]) * frac;
            let norm = (v / max_val).clamp(0.0, 1.0);
            let top_y = (bottom - norm * rect.h).clamp(rect.y, bottom);

            let phase = (px - x0) as f32 % period;
            if phase < dash_px.max(2.0) {
                let seg_min = prev_top_y.map_or(top_y, |p| p.min(top_y));
                let seg_max = prev_top_y.map_or(top_y, |p| p.max(top_y));
                let sy0 = ((seg_min - 1.0).floor() as i32).clamp(y0, y1);
                let sy1 = ((seg_max + 1.0).ceil() as i32).clamp(y0, y1);
                for py in sy0..sy1 {
                    let py_f = py as f32 + 0.5;
                    let dist = if py_f < seg_min {
                        seg_min - py_f
                    } else if py_f > seg_max {
                        py_f - seg_max
                    } else {
                        0.0
                    };
                    let cov = (1.0 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        blend_pixel_premul(pixels, stride, px, py, color, cov);
                    }
                }
            }
            prev_top_y = Some(top_y);
        }
    }

    /// Exposes the underlying `tiny_skia::Pixmap`.
    #[must_use]
    pub fn pixmap(&self) -> &Pixmap {
        &self.pixmap
    }

    /// Exposes a mutable reference to the underlying `tiny_skia::Pixmap`.
    pub fn pixmap_mut(&mut self) -> &mut Pixmap {
        &mut self.pixmap
    }

    /// Copies premultiplied RGBA pixels from `tiny-skia` into Wayland `wl_shm::Format::Argb8888`
    /// little-endian byte order (`[B, G, R, A]`).
    pub fn blit_to_wayland_argb8888(&self, dst: &mut [u8]) {
        let src = self.pixmap.data();
        let copy_len = src.len().min(dst.len());
        for (s, d) in src[..copy_len]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst[..copy_len].as_chunks_mut::<4>().0.iter_mut())
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    }
}

#[inline]
fn blend_pixel_premul(
    pixels: &mut [u8],
    stride: usize,
    px: i32,
    py: i32,
    color: ColorRgba,
    coverage: f32,
) {
    if px < 0 || py < 0 {
        return;
    }
    let idx = ((py as usize) * stride + (px as usize)) * 4;
    if idx + 3 >= pixels.len() {
        return;
    }
    let sa = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    let sr = (color.r as f32 / 255.0) * sa;
    let sg = (color.g as f32 / 255.0) * sa;
    let sb = (color.b as f32 / 255.0) * sa;
    let inv_sa = 1.0 - sa;

    let dr = pixels[idx] as f32 / 255.0;
    let dg = pixels[idx + 1] as f32 / 255.0;
    let db = pixels[idx + 2] as f32 / 255.0;
    let da = pixels[idx + 3] as f32 / 255.0;

    pixels[idx] = ((sr + dr * inv_sa).clamp(0.0, 1.0) * 255.0).round() as u8;
    pixels[idx + 1] = ((sg + dg * inv_sa).clamp(0.0, 1.0) * 255.0).round() as u8;
    pixels[idx + 2] = ((sb + db * inv_sa).clamp(0.0, 1.0) * 255.0).round() as u8;
    pixels[idx + 3] = ((sa + da * inv_sa).clamp(0.0, 1.0) * 255.0).round() as u8;
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let cmp = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if cmp != std::cmp::Ordering::Equal {
            return cmp;
        }
    }
    a.len().cmp(&b.len())
}

fn collect_font_families(
    db: &cosmic_text::fontdb::Database,
    monospace_only: bool,
) -> Vec<core_arena::InlineStr<128>> {
    let mut families = Vec::new();
    for face in db.faces() {
        if monospace_only && !face.monospaced {
            continue;
        }
        for (name, _) in &face.families {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                families.push(core_arena::InlineStr::from_str_truncate(trimmed));
            }
        }
    }
    families.sort_by(|a, b| {
        cmp_ascii_case_insensitive(a.as_str(), b.as_str())
            .then_with(|| a.as_str().cmp(b.as_str()))
    });
    families.dedup_by(|a, b| a.as_str().eq_ignore_ascii_case(b.as_str()));
    families
}

fn find_matching_family(db: &cosmic_text::fontdb::Database, families: &str) -> Option<String> {
    families
        .split(',')
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .find_map(|family| {
            db.faces()
                .flat_map(|face| &face.families)
                .find_map(|(name, _)| name.eq_ignore_ascii_case(family).then(|| name.clone()))
        })
}

#[cfg(test)]
mod layout_cache_tests {
    use super::*;

    #[test]
    fn unchanged_labels_reuse_layout_and_width_changes_miss() {
        let mut engine = TextEngine::new();
        let mut pixmap = Pixmap::new(240, 40).unwrap();
        for _ in 0..100 {
            for label in ["Aplicaciones", "12:34:56"] {
                engine.draw_text_line(
                    &mut pixmap.as_mut(),
                    label,
                    UiRect::new(0.0, 0.0, 180.0, 30.0),
                    14.0,
                    20.0,
                    ColorRgba::rgba(255, 255, 255, 255),
                );
            }
        }
        assert_eq!(engine.layout_misses, 2);
        engine.draw_text_line(
            &mut pixmap.as_mut(),
            "Aplicaciones",
            UiRect::new(10.0, 2.0, 180.0, 30.0),
            14.0,
            20.0,
            ColorRgba::rgba(0, 0, 0, 255),
        );
        assert_eq!(engine.layout_misses, 2);
        engine.draw_text_line(
            &mut pixmap.as_mut(),
            "Aplicaciones",
            UiRect::new(0.0, 0.0, 100.0, 30.0),
            14.0,
            20.0,
            ColorRgba::rgba(255, 255, 255, 255),
        );
        assert_eq!(engine.layout_misses, 3);
    }

    #[test]
    fn default_text_engine_prefers_hack_nerd_font() {
        let engine = TextEngine::new();
        let db = engine.font_system.db();
        if std::path::Path::new("/usr/local/share/fonts/NerdFonts/HackNerdFont-Regular.ttf")
            .is_file()
        {
            for fam in [Family::SansSerif, Family::Monospace] {
                let query = cosmic_text::fontdb::Query {
                    families: &[fam],
                    ..cosmic_text::fontdb::Query::default()
                };
                let id = db.query(&query).expect("font matched");
                let face = db.face(id).expect("face exists");
                assert!(
                    face.families
                        .iter()
                        .any(|(name, _)| name == "Hack Nerd Font"),
                    "expected Hack Nerd Font for {fam:?}, got {:?}",
                    face.families
                );
            }
        }
    }
}

#[cfg(test)]
mod viewport_clip_tests {
    use super::*;

    #[test]
    fn moving_text_keeps_layout_cached_and_cannot_paint_outside_viewport() {
        let mut canvas = SurfaceCanvas::new(180, 100).unwrap();
        let mut text = TextEngine::new();
        let background = ColorRgba::rgb(12, 34, 56);
        let clip = UiRect::new(10.0, 20.0, 150.0, 40.0);
        for step in 0..40 {
            canvas.clear(background);
            canvas.draw_text_aligned_clipped(
                &mut text,
                "Scrolling example",
                UiRect::new(10.0, 10.0 + step as f32 * 0.5, 150.0, 38.0),
                clip,
                ColorRgba::rgb(255, 255, 255),
                14.0,
                20.0,
                TextAlign::Left,
            );
            for (index, pixel) in canvas.pixmap.data().as_chunks::<4>().0.iter().enumerate() {
                let y = index / 180;
                if !(20..60).contains(&y) {
                    assert_eq!(pixel, &[12, 34, 56, 255]);
                }
            }
        }
        assert_eq!(text.layout_misses, 1);
    }
}

#[cfg(test)]
mod material_tests {
    use super::*;
    use crate::{ArenaConfig, MaterialKind};
    #[test]
    fn material_repaints_reuse_storage_and_preserve_overlay_margins() {
        let mut cfg = ArenaConfig::default();
        cfg.wallpaper_png.clear();
        let mut canvas = SurfaceCanvas::new(128, 96).unwrap();
        canvas.configure_material(&cfg);
        let source = canvas.material_source.as_ref().unwrap().clone();
        let pixels = canvas.material_background.as_ref().unwrap().data().as_ptr();
        let output = canvas.pixmap.data().as_ptr();
        for _ in 0..100 {
            canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
            canvas.draw_material_surface(
                UiRect::new(16.0, 16.0, 80.0, 60.0),
                cfg.theme.bg_window,
                12.0,
            );
            canvas.draw_material_surface(
                UiRect::new(200.0, 0.0, 10.0, 20.0),
                cfg.theme.bg_window,
                0.0,
            );
        }
        assert_eq!(canvas.pixmap.data()[3], 0);
        assert_eq!(canvas.pixmap.data()[(16 * 128 + 16) * 4 + 3], 0);
        assert_eq!(canvas.pixmap.data()[(40 * 128 + 40) * 4 + 3], 255);
        assert_eq!(
            pixels,
            canvas.material_background.as_ref().unwrap().data().as_ptr()
        );
        assert_eq!(output, canvas.pixmap.data().as_ptr());
        let mut popup = SurfaceCanvas::new(40, 40).unwrap();
        popup.inherit_material(&canvas);
        assert!(std::sync::Arc::ptr_eq(
            &source,
            popup.material_source.as_ref().unwrap()
        ));
    }
    #[test]
    fn material_memory_is_bounded_and_glass_does_not_reuse_a_mica_texture() {
        let mut cfg = ArenaConfig::default();
        cfg.wallpaper_png.clear();
        let mut canvas = SurfaceCanvas::new(32, 32).unwrap();
        canvas.configure_material(&cfg);
        let source = canvas.material_source.clone();
        cfg.window_material.kind = MaterialKind::Glass;
        cfg.window_material.opacity = 50;
        canvas.configure_material_source(&cfg, source);
        canvas.clear_window(cfg.theme.bg_window);
        assert_eq!(canvas.pixmap.data()[3], 127);
        canvas.resize(2049, 1024);
        assert!(canvas.material_background.is_none());
        cfg.window_material.kind = MaterialKind::Solid;
        canvas.configure_material(&cfg);
        assert!(canvas.material_background.is_none());
        assert!(canvas.material_source.is_none());
    }
    #[test]
    fn shortcut_badge_draws_only_in_bottom_left_corner() {
        let mut canvas = SurfaceCanvas::new(64, 64).unwrap();
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        canvas.draw_shortcut_badge(UiRect::new(8.0, 8.0, 48.0, 48.0));
        let data = canvas.pixmap().data();
        let pixel_alpha = |px: usize, py: usize| data[(py * 64 + px) * 4 + 3];
        // Bottom-left corner of (8, 8, 48, 48) -> around (16, 48)
        assert!(pixel_alpha(16, 48) > 0);
        // Top-right corner of (8, 8, 48, 48) -> around (50, 12)
        assert_eq!(pixel_alpha(50, 12), 0);
    }

    #[test]
    fn measure_text_width_caches_and_measures_non_empty() {
        let mut engine = TextEngine::new();
        assert_eq!(engine.measure_text_width("", 13.0, 19.0, false), 0.0);
        let misses_before = engine.layout_misses;
        let w1 = engine.measure_text_width("eliminar", 13.0, 19.0, true);
        assert!(w1 > 0.0);
        assert_eq!(engine.layout_misses, misses_before + 1);
        let w2 = engine.measure_text_width("eliminar", 13.0, 19.0, true);
        assert_eq!(w1, w2);
        assert_eq!(engine.layout_misses, misses_before + 1);
    }
}
