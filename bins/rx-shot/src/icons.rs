//! Official Microsoft Fluent UI System Icons (MIT) and native annotation stickers.

use core_ui::{ColorRgba, SurfaceCanvas, UiRect};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ShotIcon {
    Plus,
    Camera,
    Video,
    ModeRect,
    ModeWindow,
    ModeFullscreen,
    ModeFreeform,
    ClockNone,
    ClockDelay,
    ChevronDown,
    BackArrow,
    PaintPalette,
    Save,
    Copy,
    Share,
    MoreDots,
    Pen,
    Highlighter,
    Eraser,
    Shapes,
    ShapeRect,
    ShapeCircle,
    ShapeLine,
    ShapeArrow,
    ShapeMosaic,
    ShapeBlur,
    Crop,
    OcrText,
    Undo,
    Redo,
    Ruler,
    Eyedropper,
    QuickMarkup,
    Close,
    Check,
    Trash,
    Folder,
    OpenFile,
    Print,
    Settings,
    ZoomIn,
    InfoCircle,
    NoFill,
    Emoji,
    Table,
    Pause,
    Play,
    Stop,
    Mic,
    SystemAudio,
    ChevronUp,
}

fn make_paint(color: ColorRgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(color.r, color.g, color.b, color.a);
    p.anti_alias = true;
    p
}

fn make_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

const ICON_SIZE: usize = 48;
static FLUENT_ATLAS: std::sync::LazyLock<Pixmap> = std::sync::LazyLock::new(|| {
    Pixmap::decode_png(include_bytes!("../assets/fluent-icons-48.png"))
        .expect("valid Fluent icon atlas")
});

pub(crate) fn prepare_icons() {
    std::sync::LazyLock::force(&FLUENT_ATLAS);
}

pub fn draw_icon(
    canvas: &mut SurfaceCanvas,
    icon: ShotIcon,
    rect: UiRect,
    color: ColorRgba,
    accent: ColorRgba,
) {
    let slot = match icon {
        ShotIcon::Plus => 0,
        ShotIcon::Camera => 1,
        ShotIcon::Video => 2,
        ShotIcon::ModeRect => 3,
        ShotIcon::ModeWindow => 4,
        ShotIcon::ModeFullscreen => 5,
        ShotIcon::ModeFreeform => 6,
        ShotIcon::ClockNone => 7,
        ShotIcon::ClockDelay => 8,
        ShotIcon::ChevronDown => 9,
        ShotIcon::BackArrow => 10,
        ShotIcon::PaintPalette => 11,
        ShotIcon::Save => 12,
        ShotIcon::Copy => 13,
        ShotIcon::Share => 14,
        ShotIcon::MoreDots => 15,
        ShotIcon::Pen => 16,
        ShotIcon::Highlighter => 17,
        ShotIcon::Eraser => 18,
        ShotIcon::Shapes => 19,
        ShotIcon::ShapeRect => 20,
        ShotIcon::ShapeCircle => 21,
        ShotIcon::ShapeLine => 22,
        ShotIcon::ShapeArrow => 23,
        ShotIcon::ShapeMosaic => 24,
        ShotIcon::ShapeBlur => 25,
        ShotIcon::Crop => 26,
        ShotIcon::OcrText => 27,
        ShotIcon::Undo => 28,
        ShotIcon::Redo => 29,
        ShotIcon::Ruler => 30,
        ShotIcon::Eyedropper => 31,
        ShotIcon::QuickMarkup => 32,
        ShotIcon::Close => 33,
        ShotIcon::Check => 34,
        ShotIcon::Trash => 35,
        ShotIcon::Folder => 36,
        ShotIcon::OpenFile => 37,
        ShotIcon::Print => 38,
        ShotIcon::Settings => 39,
        ShotIcon::ZoomIn => 40,
        ShotIcon::InfoCircle => 41,
        ShotIcon::NoFill => 42,
        ShotIcon::Emoji => 43,
        ShotIcon::Table => 44,
        ShotIcon::Pause => 45,
        ShotIcon::Play => 46,
        ShotIcon::Stop => 47,
        ShotIcon::Mic => 48,
        ShotIcon::SystemAudio => 49,
        ShotIcon::ChevronUp => 50,
    };
    let start = slot * ICON_SIZE * ICON_SIZE;
    let pixels = &FLUENT_ATLAS.pixels()[start..start + ICON_SIZE * ICON_SIZE];
    let tint = color;
    let mut rgba = [0u8; ICON_SIZE * ICON_SIZE * 4];
    for (source, target) in pixels.iter().zip(rgba.as_chunks_mut::<4>().0) {
        if icon == ShotIcon::PaintPalette {
            target.copy_from_slice(&[source.red(), source.green(), source.blue(), source.alpha()]);
        } else {
            let alpha = (u16::from(source.alpha()) * u16::from(tint.a) + 127) / 255;
            for (dst, channel) in target[..3].iter_mut().zip([tint.r, tint.g, tint.b]) {
                *dst = ((u16::from(channel) * alpha + 127) / 255) as u8;
            }
            target[3] = alpha as u8;
        }
    }
    let image = tiny_skia::PixmapRef::from_bytes(&rgba, ICON_SIZE as u32, ICON_SIZE as u32)
        .expect("fixed icon buffer");
    let size = if icon == ShotIcon::PaintPalette {
        rect.w.min(rect.h)
    } else {
        (rect.w.min(rect.h) * 0.90).max(10.0)
    };
    let transform = Transform::from_scale(size / ICON_SIZE as f32, size / ICON_SIZE as f32)
        .post_translate(
            rect.x + (rect.w - size) * 0.5,
            rect.y + (rect.h - size) * 0.5,
        );
    let paint = tiny_skia::PixmapPaint {
        quality: tiny_skia::FilterQuality::Bilinear,
        ..tiny_skia::PixmapPaint::default()
    };
    canvas
        .pixmap_mut()
        .draw_pixmap(0, 0, image, &paint, transform, None);
    // Preserve a contrasting outline; only the ink/nib uses the selected drawing color.
    if icon == ShotIcon::Pen {
        canvas.fill_circle(
            rect.x + size * 0.22,
            rect.y + size * 0.78,
            size * 0.055,
            accent,
        );
    } else if icon == ShotIcon::Highlighter {
        canvas.fill_rect(
            UiRect::new(
                rect.x + size * 0.45,
                rect.y + size * 0.79,
                size * 0.10,
                size * 0.07,
            ),
            accent,
        );
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StickerKind {
    Smiley,
    CheckBadge,
    CrossBadge,
    Star,
    Heart,
    Exclamation,
    Question,
    Pin,
}

impl StickerKind {
    pub const ALL: [StickerKind; 8] = [
        Self::Smiley,
        Self::CheckBadge,
        Self::CrossBadge,
        Self::Star,
        Self::Heart,
        Self::Exclamation,
        Self::Question,
        Self::Pin,
    ];
}

fn pm_fill(pm: &mut Pixmap, pb: PathBuilder, color: ColorRgba) {
    if let Some(path) = pb.finish() {
        let paint = make_paint(color);
        pm.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn pm_stroke(pm: &mut Pixmap, pb: PathBuilder, width: f32, color: ColorRgba) {
    if let Some(path) = pb.finish() {
        let paint = make_paint(color);
        let stroke = make_stroke(width);
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn pm_circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: ColorRgba) {
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    pm_fill(pm, pb, color);
}

pub fn draw_sticker(pm: &mut Pixmap, kind: StickerKind, cx: f32, cy: f32, radius: f32) {
    let r = radius.max(6.0);
    let sw = (r * 0.14).max(1.5);
    match kind {
        StickerKind::Smiley => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0xFB, 0xBF, 0x24));
            let dark = ColorRgba::rgb(0x1F, 0x29, 0x37);
            pm_circle(pm, cx - r * 0.34, cy - r * 0.20, r * 0.11, dark);
            pm_circle(pm, cx + r * 0.34, cy - r * 0.20, r * 0.11, dark);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.42, cy + r * 0.16);
            pb.quad_to(cx, cy + r * 0.62, cx + r * 0.42, cy + r * 0.16);
            pm_stroke(pm, pb, sw, dark);
        }
        StickerKind::CheckBadge => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0x16, 0xA3, 0x4A));
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.44, cy + r * 0.04);
            pb.line_to(cx - r * 0.12, cy + r * 0.36);
            pb.line_to(cx + r * 0.48, cy - r * 0.30);
            pm_stroke(pm, pb, sw * 1.2, ColorRgba::rgb(0xFF, 0xFF, 0xFF));
        }
        StickerKind::CrossBadge => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0xDC, 0x26, 0x26));
            let white = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let mut pb1 = PathBuilder::new();
            pb1.move_to(cx - r * 0.36, cy - r * 0.36);
            pb1.line_to(cx + r * 0.36, cy + r * 0.36);
            pm_stroke(pm, pb1, sw * 1.2, white);
            let mut pb2 = PathBuilder::new();
            pb2.move_to(cx + r * 0.36, cy - r * 0.36);
            pb2.line_to(cx - r * 0.36, cy + r * 0.36);
            pm_stroke(pm, pb2, sw * 1.2, white);
        }
        StickerKind::Star => {
            let mut pb = PathBuilder::new();
            for i in 0..10 {
                let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
                let rad = if i % 2 == 0 { r } else { r * 0.44 };
                let x = cx + rad * angle.cos();
                let y = cy + rad * angle.sin();
                if i == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            pb.close();
            pm_fill(pm, pb, ColorRgba::rgb(0xF5, 0x9E, 0x0B));
        }
        StickerKind::Heart => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy + r * 0.78);
            pb.cubic_to(
                cx - r * 1.15,
                cy + r * 0.12,
                cx - r * 0.90,
                cy - r * 0.85,
                cx,
                cy - r * 0.25,
            );
            pb.cubic_to(
                cx + r * 0.90,
                cy - r * 0.85,
                cx + r * 1.15,
                cy + r * 0.12,
                cx,
                cy + r * 0.78,
            );
            pb.close();
            pm_fill(pm, pb, ColorRgba::rgb(0xEF, 0x44, 0x44));
        }
        StickerKind::Exclamation => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0xEA, 0x58, 0x0C));
            let white = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - r * 0.50);
            pb.line_to(cx, cy + r * 0.14);
            pm_stroke(pm, pb, sw * 1.3, white);
            pm_circle(pm, cx, cy + r * 0.46, sw * 0.75, white);
        }
        StickerKind::Question => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0x25, 0x63, 0xEB));
            let white = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.28, cy - r * 0.24);
            pb.cubic_to(
                cx - r * 0.28,
                cy - r * 0.60,
                cx + r * 0.34,
                cy - r * 0.58,
                cx + r * 0.26,
                cy - r * 0.16,
            );
            pb.quad_to(cx + r * 0.20, cy + r * 0.04, cx, cy + r * 0.14);
            pb.line_to(cx, cy + r * 0.22);
            pm_stroke(pm, pb, sw * 1.1, white);
            pm_circle(pm, cx, cy + r * 0.48, sw * 0.75, white);
        }
        StickerKind::Pin => {
            pm_circle(pm, cx, cy, r, ColorRgba::rgb(0x02, 0x84, 0xC7));
            let white = ColorRgba::rgb(0xFF, 0xFF, 0xFF);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.30, cy - r * 0.44);
            pb.line_to(cx + r * 0.30, cy - r * 0.44);
            pb.line_to(cx + r * 0.20, cy - r * 0.02);
            pb.line_to(cx + r * 0.42, cy + r * 0.14);
            pb.line_to(cx - r * 0.42, cy + r * 0.14);
            pb.line_to(cx - r * 0.20, cy - r * 0.02);
            pb.close();
            pm_fill(pm, pb, white);
            let mut stem = PathBuilder::new();
            stem.move_to(cx, cy + r * 0.14);
            stem.line_to(cx, cy + r * 0.62);
            pm_stroke(pm, stem, sw, white);
        }
    }
}
