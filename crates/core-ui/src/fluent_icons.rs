#![forbid(unsafe_code)]

//! Microsoft Fluent UI 16 px icon atlas and renderer shared across ArenaDE popups and chrome.

use std::sync::LazyLock;

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};

use crate::{ColorRgba, SurfaceCanvas, UiRect};

// Microsoft Fluent UI System Icons (MIT), stacked in FluentIcon order.
static FLUENT_ICONS: LazyLock<Pixmap> = LazyLock::new(|| {
    let atlas = Pixmap::decode_png(include_bytes!("../assets/fluent-icons-16.png"))
        .expect("valid embedded Fluent icons");
    assert_eq!(atlas.width(), 16);
    assert_eq!(atlas.height(), (FluentIcon::FolderZip as u32 + 1) * 16);
    atlas
});

/// Pre-decodes the embedded Fluent icon atlas outside the frame loop.
pub fn load_fluent_icons() {
    LazyLock::force(&FLUENT_ICONS);
}

fn draw_tinted_fluent_icon(
    canvas: &mut SurfaceCanvas,
    pixels: &[tiny_skia::PremultipliedColorU8],
    rect: UiRect,
    fg: ColorRgba,
    flip_x: bool,
) {
    let mut tinted = [0u8; 16 * 16 * 4];
    for (idx, dst) in tinted.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let src = pixels[if flip_x { idx ^ 15 } else { idx }];
        let alpha = (u16::from(src.alpha()) * u16::from(fg.a) + 127) / 255;
        for (channel, component) in dst[..3].iter_mut().zip([fg.r, fg.g, fg.b]) {
            *channel = ((u16::from(component) * alpha + 127) / 255) as u8;
        }
        dst[3] = alpha as u8;
    }
    let icon = PixmapRef::from_bytes(&tinted, 16, 16).expect("16 px Fluent icon buffer");
    let size = rect.w.min(rect.h);
    // Microsoft Fluent UI 16 px bitmaps are pixel-grid hinted; blit 1:1 near 16 px
    // so 1 px strokes stay razor-sharp instead of smearing with bilinear scaling.
    let (quality, scale, draw_size) = if (13.0..=18.5).contains(&size) {
        (FilterQuality::Nearest, 1.0, 16.0)
    } else {
        (FilterQuality::Bilinear, size / 16.0, size)
    };
    let paint = PixmapPaint {
        quality,
        ..PixmapPaint::default()
    };
    let x = (rect.x + (rect.w - draw_size) * 0.5).round();
    let y = (rect.y + (rect.h - draw_size) * 0.5).round();
    let transform = if (scale - 1.0).abs() < f32::EPSILON {
        Transform::from_translate(x, y)
    } else {
        Transform::from_scale(scale, scale).post_translate(x, y)
    };
    canvas
        .pixmap_mut()
        .draw_pixmap(0, 0, icon, &paint, transform, None);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FluentIcon {
    Back,
    Forward,
    Up,
    Refresh,
    ChevronDown,
    ChevronRight,
    ChevronUp,
    Search,
    CloseX,
    Plus,
    NewCirclePlus,
    Cut,
    Copy,
    Paste,
    Rename,
    Share,
    Delete,
    Sort,
    ViewDetails,
    ViewGrid,
    ViewTiles,
    ViewList,
    ViewContent,
    DetailsPane,
    PreviewPane,
    Checkmark,
    RadioDot,
    Pushpin,
    Undo,
    PropertiesWrench,
    OptionsGear,
    SelectAll,
    SelectNone,
    InvertSelection,
    RecentClock,
    StarOutline,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    ShowNavPane,
    CompactView,
    CheckBoxes,
    Extensions,
    HiddenItems,
    LinkArrow,
    Terminal,
    Filter,
    MoreDots,
    Folder,
    Document,
    Image,
    FolderZip,
}

/// Renders a tinted 16 px Fluent icon into `rect`.
pub fn draw_fluent_icon(
    canvas: &mut SurfaceCanvas,
    icon: FluentIcon,
    rect: UiRect,
    fg: ColorRgba,
    accent: ColorRgba,
) {
    let start = icon as usize * 16 * 16;
    let pixels = &FLUENT_ICONS.pixels()[start..start + 16 * 16];
    let color = if icon == FluentIcon::Undo { accent } else { fg };
    // The atlas stores panel_left at slot 23 and 39; mirror horizontally for the right details pane.
    let flip_x = icon == FluentIcon::DetailsPane;
    draw_tinted_fluent_icon(canvas, pixels, rect, color, flip_x);
}
