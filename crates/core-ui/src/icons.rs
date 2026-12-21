//! XDG icon theme resolver (PNG + SVG subset) and SNI `IconPixmap` loader with a bounded
//! fixed-slot cache so steady-state frames perform zero filesystem or heap work.

#[path = "icon_snapshot.rs"]
mod snapshot;

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use core_arena::InlineStr;
use tiny_skia::{
    FillRule, FilterQuality, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapPaint,
    Point, RadialGradient, SpreadMode, Stroke, Transform,
};

use crate::canvas::SurfaceCanvas;
use crate::theme::{ColorRgba, UiRect};
use crate::wayland::WakeHandle;

/// Resolves the themed icon for a file name or directory.
pub fn icon_name_for_entry(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder";
    }
    let lower = name.to_ascii_lowercase();
    if lower == ".env" {
        return "arenade-file-env";
    }
    if lower.ends_with(".d.ts") {
        return "arenade-file-d-ts";
    }
    if lower.ends_with(".blade.php") {
        return "arenade-file-blade-php";
    }
    if lower.ends_with(".tar.gz") {
        return "arenade-file-tar-gz";
    }
    if lower.ends_with(".tar.bz2") {
        return "arenade-file-tar-bz2";
    }
    if lower.ends_with(".tar.xz") {
        return "arenade-file-tar-xz";
    }
    if lower.ends_with(".tar.zst") {
        return "arenade-file-tar-zst";
    }
    if lower.ends_with(".xcf.gz") {
        return "arenade-file-xcf-gz";
    }
    if lower.ends_with(".xcf.bz2") {
        return "arenade-file-xcf-bz2";
    }
    if lower.ends_with(".xcf.xz") {
        return "arenade-file-xcf-xz";
    }
    let ext = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext {
        "png" => "image-png",
        "jpg" => "arenade-file-jpg",
        "jpeg" => "image-jpeg",
        "webp" => "image-x-webp",
        "gif" => "image-gif",
        "bmp" => "image-x-bmp",
        "svg" => "image-svg+xml",
        "svgz" => "image-svg+xml-compressed",
        "tif" => "arenade-file-tif",
        "tiff" => "image-tiff",
        "ico" => "image-vnd.microsoft.icon",
        "avif" => "image-avif",
        "heic" => "image-heic",
        "heif" => "image-heif",
        "jxl" => "image-jxl",
        "psd" => "image-x-adobe-psd",
        "xcf" => "image-x-xcf",
        "ora" => "image-openraster",
        "kra" => "application-x-krita",
        "krz" => "arenade-file-krz",
        "dng" => "image-x-adobe-dng",
        "cr2" => "image-x-canon-cr2",
        "cr3" => "image-x-canon-cr3",
        "nef" => "image-x-nikon-nef",
        "arw" => "image-x-sony-arw",
        "raf" => "image-x-fuji-raf",
        "mp4" => "video-mp4",
        "m4v" => "arenade-file-m4v",
        "mkv" => "video-x-matroska",
        "avi" => "video-x-msvideo",
        "mov" => "video-quicktime",
        "ogv" => "video-ogg",
        "webm" => "video-webm",
        "flv" => "arenade-file-flv",
        "wmv" => "arenade-file-wmv",
        "mpg" => "arenade-file-mpg",
        "mpeg" => "arenade-file-mpeg",
        "m2ts" => "video-m2ts",
        "3gp" => "arenade-file-3gp",
        "3g2" => "arenade-file-3g2",
        "vob" => "arenade-file-vob",
        "mp3" => "audio-mpeg",
        "wav" => "audio-x-wav",
        "flac" => "audio-flac",
        "m4a" => "audio-x-m4a",
        "aac" => "audio-aac",
        "ogg" => "audio-ogg",
        "oga" => "arenade-file-oga",
        "opus" => "audio-x-opus+ogg",
        "aif" => "arenade-file-aif",
        "aiff" => "audio-x-aiff",
        "alac" => "arenade-file-alac",
        "wma" => "arenade-file-wma",
        "amr" => "arenade-file-amr",
        "ac3" => "arenade-file-ac3",
        "mid" => "audio-midi",
        "midi" => "arenade-file-midi",
        "mka" => "audio-x-matroska",
        "aiffc" => "arenade-file-aiffc",
        "zip" => "application-zip",
        "7z" => "application-x-7z-compressed",
        "rar" => "application-x-rar",
        "deb" => "application-x-debian-package",
        "udeb" => "arenade-file-udeb",
        "rpm" => "application-x-rpm",
        "flatpak" => "application-vnd.flatpak",
        "flatpakref" => "application-vnd.flatpak.ref",
        "snap" => "application-vnd.snap",
        "msi" => "application-x-msi",
        "msix" => "arenade-file-msix",
        "iso" => "application-x-iso",
        "tar" => "application-x-tar",
        "gz" => "application-x-gzip",
        "bz2" => "application-x-bzip",
        "xz" => "application-x-xz",
        "zst" => "application-zstd",
        "tgz" => "arenade-file-tgz",
        "tbz2" => "arenade-file-tbz2",
        "txz" => "arenade-file-txz",
        "tzst" => "arenade-file-tzst",
        "cab" => "application-vnd.ms-cab-compressed",
        "pdf" => "application-pdf",
        "doc" => "application-msword",
        "docx" => "application-vnd.openxmlformats-officedocument.wordprocessingml.document",
        "docm" => "application-vnd.ms-word.document.macroEnabled.12",
        "dotm" => "application-vnd.ms-word.template.macroEnabled.12",
        "odt" => "application-vnd.oasis.opendocument.text",
        "xls" => "application-vnd.ms-excel",
        "xlsx" => "application-vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsm" => "application-vnd.ms-excel.sheet.macroenabled.12",
        "xltm" => "application-vnd.ms-excel.template.macroEnabled.12",
        "xlam" => "application-vnd.ms-excel.addin.macroEnabled.12",
        "xlsb" => "application-vnd.ms-excel.sheet.binary.macroEnabled.12",
        "csv" => "text-csv",
        "ods" => "application-vnd.oasis.opendocument.spreadsheet",
        "ppt" => "application-vnd.ms-powerpoint",
        "pptx" => "application-vnd.openxmlformats-officedocument.presentationml.presentation",
        "pptm" => "application-vnd.ms-powerpoint.presentation.macroEnabled.12",
        "potm" => "application-vnd.ms-powerpoint.template.macroEnabled.12",
        "ppsm" => "application-vnd.ms-powerpoint.slideshow.macroEnabled.12",
        "ppam" => "application-vnd.ms-powerpoint.addin.macroEnabled.12",
        "odp" => "application-vnd.oasis.opendocument.presentation",
        "desktop" => "application-x-desktop",
        "appimage" => "application-x-appimage",
        "bin" | "run" => "application-x-executable",
        "exe" => "application-x-ms-dos-executable",
        "com" => "arenade-file-com",
        "apk" => "application-vnd.android.package-archive",
        "ipa" => "arenade-file-ipa",
        "rs" => "text-x-rust",
        "py" => "text-x-python",
        "pyw" => "arenade-file-pyw",
        "pyi" => "arenade-file-pyi",
        "pyx" => "text-x-cython",
        "ipynb" => "application-x-ipynb+json",
        "js" => "text-javascript",
        "mjs" => "arenade-file-mjs",
        "cjs" => "arenade-file-cjs",
        "jsx" => "text-jsx",
        "ts" => "arenade-file-ts",
        "mts" => "arenade-file-mts",
        "cts" => "arenade-file-cts",
        "tsx" => "arenade-file-tsx",
        "c" => "text-x-csrc",
        "h" => "text-x-chdr",
        "cpp" => "text-x-c++src",
        "cc" => "arenade-file-cc",
        "cxx" => "arenade-file-cxx",
        "hpp" => "text-x-c++hdr",
        "hxx" => "arenade-file-hxx",
        "cs" => "arenade-file-cs",
        "csx" => "arenade-file-csx",
        "fs" => "arenade-file-fs",
        "fsx" => "arenade-file-fsx",
        "vb" => "arenade-file-vb",
        "csproj" => "arenade-file-csproj",
        "sln" => "arenade-file-sln",
        "java" => "text-x-java",
        "kt" => "arenade-file-kt",
        "kts" => "arenade-file-kts",
        "scala" => "arenade-file-scala",
        "groovy" => "arenade-file-groovy",
        "gradle" => "arenade-file-gradle",
        "clj" => "arenade-file-clj",
        "swift" => "arenade-file-swift",
        "m" => "arenade-file-objc",
        "mm" => "arenade-file-objcxx",
        "dart" => "arenade-file-dart",
        "go" => "arenade-file-go",
        "zig" => "arenade-file-zig",
        "asm" => "arenade-file-asm",
        "s" => "arenade-file-s",
        "rb" => "text-x-ruby",
        "rake" => "arenade-file-rake",
        "lua" => "text-x-lua",
        "pl" => "text-x-perl",
        "pm" => "arenade-file-pm",
        "tcl" => "text-x-tcl",
        "awk" => "text-x-awk",
        "sh" => "application-x-shellscript",
        "bash" => "arenade-file-bash",
        "zsh" => "arenade-file-zsh",
        "fish" => "arenade-file-fish",
        "ps1" => "arenade-file-ps1",
        "psm1" => "arenade-file-psm1",
        "bat" => "arenade-file-bat",
        "cmd" => "arenade-file-cmd",
        "md" => "text-markdown",
        "r" => "arenade-file-r",
        "rmd" => "arenade-file-rmd",
        "qmd" => "arenade-file-qmd",
        "jl" => "arenade-file-jl",
        "mat" => "arenade-file-mat",
        "f90" => "arenade-file-f90",
        "rst" => "text-x-rst",
        "adoc" => "text-asciidoc",
        "tex" => "text-x-tex",
        "bib" => "text-x-bibtex",
        "po" => "text-x-gettext-translation",
        "pot" => "text-x-gettext-translation-template",
        "json" => "application-json",
        "jsonc" => "arenade-file-jsonc",
        "jsonl" => "arenade-file-jsonl",
        "xsd" => "arenade-file-xsd",
        "tsv" => "text-tab-separated-values",
        "parquet" => "arenade-file-parquet",
        "proto" => "arenade-file-proto",
        "sql" => "arenade-file-sql",
        "sqlite" => "arenade-file-sqlite",
        "sqlite3" => "arenade-file-sqlite3",
        "db" => "arenade-file-db",
        "graphql" => "arenade-file-graphql",
        "gql" => "arenade-file-gql",
        "prisma" => "arenade-file-prisma",
        "toml" => "application-toml",
        "html" => "text-html",
        "htm" => "arenade-file-htm",
        "xhtml" => "application-xhtml+xml",
        "jinja" => "arenade-file-jinja",
        "jinja2" => "arenade-file-jinja2",
        "hbs" => "arenade-file-hbs",
        "mustache" => "arenade-file-mustache",
        "twig" => "arenade-file-twig",
        "ejs" => "arenade-file-ejs",
        "vue" => "arenade-file-vue",
        "svelte" => "arenade-file-svelte",
        "astro" => "arenade-file-astro",
        "mdx" => "arenade-file-mdx",
        "php" => "application-x-php",
        "phtml" => "arenade-file-phtml",
        "css" => "text-css",
        "scss" => "text-x-scss",
        "sass" => "text-x-sass",
        "less" => "text-x-less",
        "styl" => "arenade-file-styl",
        "nmap" => "arenade-file-nmap",
        "nessus" => "arenade-file-nessus",
        "burp" => "arenade-file-burp",
        "gnmap" => "arenade-file-gnmap",
        "xml" => "application-xml",
        "txt" => "arenade-file-txt",
        "log" => "text-x-log",
        "yaml" => "arenade-file-yaml",
        "yml" => "arenade-file-yml",
        "ini" => "arenade-file-ini",
        "conf" => "arenade-file-conf",
        "cfg" => "arenade-file-cfg",
        "env" => "arenade-file-env",
        "properties" => "arenade-file-properties",
        "tf" => "arenade-file-tf",
        "tfvars" => "arenade-file-tfvars",
        "patch" => "arenade-file-patch",
        "diff" => "arenade-file-diff",
        "lock" => "arenade-file-lock",
        "map" => "arenade-file-map",
        "http" => "arenade-file-http",
        "rest" => "arenade-file-rest",
        "wasm" => "arenade-file-wasm",
        "jar" => "arenade-file-jar",
        "class" => "arenade-file-class",
        "pyc" => "application-x-python-bytecode",
        "o" => "arenade-file-o",
        "so" => "arenade-file-so",
        "dll" => "arenade-file-dll",
        "a" => "arenade-file-a",
        "nix" => "arenade-file-nix",
        _ => "text-x-generic",
    }
}

/// Maximum byte length of an icon name or absolute path stored in [`IconRef`].
pub const ICON_REF_CAPACITY: usize = 256;

/// Shared bounded string type for icon theme names and absolute icon paths.
pub type IconRef = InlineStr<ICON_REF_CAPACITY>;

fn strip_ascii_suffix<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let prefix_len = s.len().checked_sub(suffix.len())?;
    if !s.is_char_boundary(prefix_len) {
        return None;
    }
    s[prefix_len..]
        .eq_ignore_ascii_case(suffix)
        .then_some(&s[..prefix_len])
}

/// Normalizes an application identifier or launcher stem without heap allocation.
///
/// Strips Chromium profile ` (...)`, `.desktop`, and `-app` suffixes.
/// Launcher suffixes are matched case-insensitively; absolute icon paths stay intact.
#[must_use]
pub fn normalize_app_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    let trimmed = if !Path::new(trimmed).is_absolute() && trimmed.ends_with(')') {
        trimmed
            .split_once(" (")
            .filter(|(prefix, _)| !prefix.is_empty())
            .map_or(trimmed, |(prefix, _)| prefix)
    } else {
        trimmed
    };
    let without_desktop = strip_ascii_suffix(trimmed, ".desktop").unwrap_or(trimmed);
    if let Some(prefix) = strip_ascii_suffix(without_desktop, "-app") {
        if !prefix.is_empty() {
            return prefix;
        }
    }
    without_desktop
}

/// Extracts the reverse-DNS leaf of a normalized application identifier without heap allocation.
#[must_use]
pub fn normalized_app_leaf(raw: &str) -> &str {
    let norm = normalize_app_id(raw);
    let leaf = norm.rsplit('.').next().unwrap_or(norm);
    if let Some(prefix) = strip_ascii_suffix(leaf, "-app") {
        if !prefix.is_empty() {
            return prefix;
        }
    }
    leaf
}

/// Resolves known third-party and packaging aliases to a canonical icon/app identifier.
#[must_use]
pub fn canonical_app_alias(raw: &str) -> Option<&'static str> {
    const ALIASES: &[(&str, &[&str])] = &[
        (
            "chatgpt",
            &[
                "chatgpt",
                "com.openai.chatgpt",
                "openai-chatgpt",
                "openai-codex-electron",
                "chatgpt-desktop",
                "arenade-cobre-chatgpt",
            ],
        ),
        (
            "antigravity",
            &[
                "antigravity",
                "antigravity-app",
                "com.google.antigravity",
                "google-antigravity",
                "arenade-cobre-antigravity",
            ],
        ),
        (
            "firefox",
            &[
                "firefox",
                "firefox-esr",
                "firefox_firefox",
                "org.mozilla.firefox",
                "arenade-cobre-firefox",
            ],
        ),
    ];
    let trimmed = raw.trim();
    let without_desktop = strip_ascii_suffix(trimmed, ".desktop").unwrap_or(trimmed);
    let base = strip_ascii_suffix(without_desktop, "-symbolic").unwrap_or(without_desktop);
    let norm = normalize_app_id(base);
    let leaf = normalized_app_leaf(base);
    for &(canonical, keys) in ALIASES {
        if keys.iter().any(|k| {
            k.eq_ignore_ascii_case(base)
                || k.eq_ignore_ascii_case(norm)
                || k.eq_ignore_ascii_case(leaf)
        }) {
            return Some(canonical);
        }
    }
    None
}

/// Maximum number of icons kept in [`IconCache`] before LRU eviction.
pub const MAX_ICON_SLOTS: usize = 512;

#[derive(Clone, Debug)]
struct IconSlot {
    key: IconRef,
    size: u16,
    tint_rgba: u32,
    pixmap: Option<Pixmap>,
    last_used: u64,
    occupied: bool,
    source: Option<Box<snapshot::Source>>,
}

impl Default for IconSlot {
    fn default() -> Self {
        Self {
            key: IconRef::new(),
            size: 0,
            tint_rgba: 0,
            pixmap: None,
            last_used: 0,
            occupied: false,
            source: None,
        }
    }
}

type IconRequest = (IconRef, u16, ColorRgba);
type IconResult = (
    IconRef,
    u16,
    u32,
    Option<Pixmap>,
    Option<Box<snapshot::Source>>,
);
#[derive(Debug)]
struct IconWorker {
    tx: std::sync::mpsc::SyncSender<IconRequest>,
    rx: std::sync::mpsc::Receiver<IconResult>,
    waker: Arc<OnceLock<WakeHandle>>,
}

/// Bounded LRU cache of rasterized XDG icons (SVG/PNG) and SNI `IconPixmap` buffers.
#[derive(Debug)]
pub struct IconCache {
    theme_name: InlineStr<64>,
    slots: [IconSlot; MAX_ICON_SLOTS],
    tick: u64,
    path_index: Option<IconIndex>,
    worker: Option<IconWorker>,
    snapshot_path: Option<PathBuf>,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new("Adwaita")
    }
}

impl IconCache {
    /// Creates an empty bounded icon cache for `theme_name` (e.g. `"Adwaita"`, `"Breeze_Light"`).
    #[must_use]
    pub fn new(theme_name: &str) -> Self {
        let name = Self::resolve_theme_alias(theme_name);
        Self {
            theme_name: InlineStr::from_str_truncate(name),
            slots: std::array::from_fn(|_| IconSlot::default()),
            tick: 0,
            path_index: None,
            worker: None,
            snapshot_path: None,
        }
    }

    fn resolve_theme_alias(theme_name: &str) -> &str {
        let trimmed = theme_name.trim();
        if trimmed.is_empty() {
            "Adwaita"
        } else if trimmed.eq_ignore_ascii_case("Psyhododo Fekete") {
            "Fekete"
        } else {
            trimmed
        }
    }

    /// Changes the active XDG icon theme and clears cached entries if the theme changed.
    pub fn set_theme(&mut self, theme_name: &str) {
        let trimmed = Self::resolve_theme_alias(theme_name);
        if theme_name.trim().is_empty() || self.theme_name.as_str() == trimmed {
            return;
        }
        if let Some(prev_worker) = &self.worker {
            let prev_waker = prev_worker.waker.get().cloned();
            *self = if self.snapshot_path.is_some() {
                Self::new_persistent_background(trimmed)
            } else {
                Self::new_background(trimmed)
            };
            if let Some(waker) = prev_waker {
                self.set_waker(waker);
            }
            return;
        }
        self.theme_name = InlineStr::from_str_truncate(trimmed);
        self.path_index = None;
        for slot in &mut self.slots {
            slot.occupied = false;
            slot.pixmap = None;
        }
    }

    /// Returns the active icon theme name.
    #[must_use]
    pub fn theme_name(&self) -> &str {
        self.theme_name.as_str()
    }

    /// Inserts or updates a pre-decoded SNI `IconPixmap` (big-endian ARGB32 network byte order).
    pub fn insert_sni_pixmap(
        &mut self,
        key: &str,
        width: i32,
        height: i32,
        argb_be: &[u8],
        target_size: u16,
    ) {
        if key.is_empty() || width <= 0 || height <= 0 {
            return;
        }
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if argb_be.len() < expected {
            return;
        }
        let Some(mut src) = Pixmap::new(width as u32, height as u32) else {
            return;
        };
        let dst = src.data_mut();
        for (px_in, px_out) in argb_be[..expected]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = px_in[0] as u32;
            let r = px_in[1] as u32;
            let g = px_in[2] as u32;
            let b = px_in[3] as u32;
            // tiny-skia Pixmap stores premultiplied RGBA8888.
            px_out[0] = ((r * a + 127) / 255) as u8;
            px_out[1] = ((g * a + 127) / 255) as u8;
            px_out[2] = ((b * a + 127) / 255) as u8;
            px_out[3] = a as u8;
        }
        let native_size = (width.min(height) as u32).max(8);
        let scaled = scale_pixmap(src, u32::from(target_size.max(8)).min(native_size));
        self.store_slot(key, target_size.max(8), 0, Some(scaled), None);
    }

    /// Resolves `name_or_path` (cached) and draws it inside `rect` onto `canvas`.
    /// Returns `true` if a valid icon was drawn.
    pub fn draw_icon(
        &mut self,
        canvas: &mut SurfaceCanvas,
        name_or_path: &str,
        rect: UiRect,
        current_color: ColorRgba,
    ) -> bool {
        if name_or_path.is_empty() || rect.w < 2.0 || rect.h < 2.0 {
            return false;
        }
        let target_size = (rect.w.min(rect.h).round() as u16).clamp(8, 128);
        let tint_rgba = pack_rgba(current_color);

        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;

        // 1. Check cache hit (match exact tint, or untinted SNI pixmap with tint_rgba == 0).
        for slot in &mut self.slots {
            if slot.occupied
                && slot.size == target_size
                && slot.key.as_str() == name_or_path
                && (slot.tint_rgba == tint_rgba || slot.tint_rgba == 0)
            {
                slot.last_used = tick;
                if let Some(ref pm) = slot.pixmap {
                    let rect = if slot.tint_rgba == 0 && name_or_path.starts_with("sni:") {
                        let w = rect.w.min(pm.width() as f32);
                        let h = rect.h.min(pm.height() as f32);
                        UiRect::new(
                            rect.x + (rect.w - w) * 0.5,
                            rect.y + (rect.h - h) * 0.5,
                            w,
                            h,
                        )
                    } else {
                        rect
                    };
                    blit_icon(canvas, pm, rect);
                    return true;
                }
                return false;
            }
        }

        // 2. Cache miss: resolve from XDG icon index (built once per theme) and rasterize once.
        if let Some(worker) = &self.worker {
            let key = InlineStr::from_str_truncate(name_or_path);
            if worker
                .tx
                .try_send((key, target_size, current_color))
                .is_ok()
            {
                self.store_slot(name_or_path, target_size, tint_rgba, None, None);
            }
            return false;
        }
        let loaded = self.load(name_or_path, target_size, current_color);
        let drawn = if let Some(ref pm) = loaded {
            blit_icon(canvas, pm, rect);
            true
        } else {
            false
        };
        // Move the raster into the cache after drawing; keep only one pixel buffer.
        self.store_slot(name_or_path, target_size, tint_rgba, loaded, None);
        drawn
    }

    /// Draws an icon's original alpha mask in the foreground color of the active theme.
    pub fn draw_monochrome_icon(
        &mut self,
        canvas: &mut SurfaceCanvas,
        name: &str,
        rect: UiRect,
        color: ColorRgba,
    ) -> bool {
        let mut key = IconRef::from_str_truncate("mono:");
        key.push_str_truncate(name);
        self.draw_icon(canvas, key.as_str(), rect, color)
    }

    fn load(
        &mut self,
        name_or_path: &str,
        target_size: u16,
        current_color: ColorRgba,
    ) -> Option<Pixmap> {
        let monochrome = name_or_path.starts_with("mono:");
        let name_or_path = name_or_path.strip_prefix("mono:").unwrap_or(name_or_path);
        let decode_color = if monochrome {
            ColorRgba::rgb(255, 255, 255)
        } else {
            current_color
        };
        self.path_index
            .get_or_insert_with(|| build_icon_index(self.theme_name.as_str()));
        let path = self.source_path(name_or_path, target_size)?;
        let mut loaded = decode_icon_file(&path, u32::from(target_size), decode_color)
            .or_else(|| {
                let index = self.path_index.as_ref()?;
                let stem = path.file_stem()?.to_str()?;
                let sources = index.by_name.get(stem)?;
                let best = sources
                    .iter()
                    .min_by_key(|source| source.rank(target_size))?;
                sources
                    .iter()
                    .filter(|source| source.theme == best.theme)
                    .find_map(|source| {
                        let alternate = source.resolve_path(&index.dirs, stem);
                        (alternate != path)
                            .then(|| {
                                decode_icon_file(&alternate, u32::from(target_size), decode_color)
                            })
                            .flatten()
                    })
            })
            .or_else(|| {
                // An explicit launcher image remains a fallback when its themed replacement
                // cannot be decoded (for example, an unsupported SVG).
                let original = Path::new(name_or_path);
                (original.is_absolute() && original != path)
                    .then(|| decode_icon_file(original, u32::from(target_size), decode_color))
                    .flatten()
            })?;
        if monochrome {
            tint_alpha_mask(&mut loaded, current_color);
        }
        Some(loaded)
    }

    /// Creates an icon cache whose filesystem lookup and rasterization run off the UI thread.
    pub fn new_background(theme_name: &str) -> Self {
        Self::background(theme_name, false)
    }

    fn background(theme_name: &str, persistent: bool) -> Self {
        let mut cache = Self::new(theme_name);
        let mut loader = Self::new(theme_name);
        let (tx, requests) = std::sync::mpsc::sync_channel::<IconRequest>(MAX_ICON_SLOTS);
        let (results, rx) = std::sync::mpsc::sync_channel(MAX_ICON_SLOTS);
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let worker_waker = Arc::clone(&waker);
        std::thread::spawn(move || {
            while let Ok((key, size, color)) = requests.recv() {
                let loaded = loader.load(key.as_str(), size, color);
                let source = if persistent {
                    loaded
                        .as_ref()
                        .and_then(|_| loader.source_path(key.as_str(), size))
                        .and_then(snapshot::Source::capture)
                        .map(Box::new)
                } else {
                    None
                };
                if results
                    .send((key, size, pack_rgba(color), loaded, source))
                    .is_err()
                {
                    break;
                }
                if let Some(w) = worker_waker.get() {
                    w.wake();
                }
            }
        });
        cache.worker = Some(IconWorker { tx, rx, waker });
        cache
    }

    /// Reuses validated startup rasters so recurring menus paint icons on their first frame.
    pub fn new_persistent_background(theme_name: &str) -> Self {
        let mut cache = Self::background(theme_name, true);
        if let Some(path) = snapshot::path(cache.theme_name.as_str()) {
            snapshot::load(&mut cache, &path);
            cache.snapshot_path = Some(path);
        }
        cache
    }

    fn source_path(&self, key: &str, size: u16) -> Option<PathBuf> {
        let name = key.strip_prefix("mono:").unwrap_or(key);
        let path = Path::new(name);
        let index = self.path_index.as_ref()?;
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
        let lookup = if path.is_absolute() { stem } else { name };
        let base = strip_ascii_suffix(lookup, "-symbolic").unwrap_or(lookup);
        let norm = normalize_app_id(base);
        let leaf = normalized_app_leaf(base);
        let alias = canonical_app_alias(base).or_else(|| {
            if base.eq_ignore_ascii_case("ubuntu")
                || base.eq_ignore_ascii_case("distributor-logo-ubuntu")
            {
                Some("distributor-logo")
            } else {
                None
            }
        });
        let themed = [alias.unwrap_or(""), lookup, base, norm, leaf]
            .into_iter()
            .filter(|candidate| !candidate.is_empty())
            .filter_map(|candidate| {
                index
                    .by_name
                    .get_key_value(candidate)
                    .or_else(|| {
                        index
                            .by_name
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case(candidate))
                    })
                    .and_then(|(key, sources)| {
                        sources
                            .iter()
                            .filter(|source| !path.is_absolute() || source.theme == 0)
                            .min_by_key(|source| source.rank(size))
                            .map(|source| {
                                (source.rank(size), source.resolve_path(&index.dirs, key))
                            })
                    })
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, path)| path);
        themed.or_else(|| path.is_absolute().then(|| path.to_path_buf()))
    }

    /// Attaches a [`WakeHandle`] so completed background icon loads wake the UI event loop.
    pub fn set_waker(&self, waker: WakeHandle) {
        if let Some(worker) = &self.worker {
            let _ = worker.waker.set(waker);
        }
    }

    /// Imports completed rasterizations and reports whether another frame is needed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            let result = self.worker.as_ref().and_then(|w| w.rx.try_recv().ok());
            let Some((key, size, tint, loaded, source)) = result else {
                break;
            };
            self.store_slot(key.as_str(), size, tint, loaded, source);
            changed = true;
        }
        changed
    }

    fn store_slot(
        &mut self,
        key: &str,
        size: u16,
        tint_rgba: u32,
        pixmap: Option<Pixmap>,
        source: Option<Box<snapshot::Source>>,
    ) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;

        // Overwrite existing matching slot or pick empty / LRU slot.
        let mut target_idx = None;
        let mut lru_idx = 0usize;
        let mut lru_tick = u64::MAX;

        for (i, slot) in self.slots.iter().enumerate() {
            if slot.occupied
                && slot.size == size
                && slot.tint_rgba == tint_rgba
                && slot.key.as_str() == key
            {
                target_idx = Some(i);
                break;
            }
            if !slot.occupied {
                target_idx = Some(i);
                break;
            }
            if slot.last_used < lru_tick {
                lru_tick = slot.last_used;
                lru_idx = i;
            }
        }

        let idx = target_idx.unwrap_or(lru_idx);
        self.slots[idx] = IconSlot {
            key: InlineStr::from_str_truncate(key),
            size,
            tint_rgba,
            pixmap,
            last_used: tick,
            occupied: true,
            source,
        };
    }
}

impl Drop for IconCache {
    fn drop(&mut self) {
        if let Some(path) = &self.snapshot_path {
            let _ = snapshot::save(self, path);
        }
    }
}

fn pack_rgba(c: ColorRgba) -> u32 {
    ((c.r as u32) << 24) | ((c.g as u32) << 16) | ((c.b as u32) << 8) | (c.a as u32)
}

fn tint_alpha_mask(icon: &mut Pixmap, color: ColorRgba) {
    for pixel in icon.data_mut().as_chunks_mut::<4>().0 {
        let alpha = (u16::from(pixel[3]) * u16::from(color.a) + 127) / 255;
        pixel[0] = ((u16::from(color.r) * alpha + 127) / 255) as u8;
        pixel[1] = ((u16::from(color.g) * alpha + 127) / 255) as u8;
        pixel[2] = ((u16::from(color.b) * alpha + 127) / 255) as u8;
        pixel[3] = alpha as u8;
    }
}

fn blit_icon(canvas: &mut SurfaceCanvas, icon: &Pixmap, rect: UiRect) {
    let sx = rect.w / icon.width().max(1) as f32;
    let sy = rect.h / icon.height().max(1) as f32;
    let scale = sx.min(sy);
    let draw_w = icon.width() as f32 * scale;
    let draw_h = icon.height() as f32 * scale;
    let dx = rect.x + (rect.w - draw_w) * 0.5;
    let dy = rect.y + (rect.h - draw_h) * 0.5;

    let transform = Transform::from_scale(scale, scale).post_translate(dx, dy);
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    canvas
        .pixmap_mut()
        .draw_pixmap(0, 0, icon.as_ref(), &paint, transform, None);
}

fn scale_pixmap(src: Pixmap, target_size: u32) -> Pixmap {
    let size = target_size.max(8);
    if src.width() == size && src.height() == size {
        return src;
    }
    let Some(mut dst) = Pixmap::new(size, size) else {
        return src;
    };
    let sx = size as f32 / src.width().max(1) as f32;
    let sy = size as f32 / src.height().max(1) as f32;
    let scale = sx.min(sy);
    let dx = (size as f32 - src.width() as f32 * scale) * 0.5;
    let dy = (size as f32 - src.height() as f32 * scale) * 0.5;
    let transform = Transform::from_scale(scale, scale).post_translate(dx, dy);
    let paint = PixmapPaint {
        quality: FilterQuality::Bicubic,
        ..PixmapPaint::default()
    };
    dst.draw_pixmap(0, 0, src.as_ref(), &paint, transform, None);
    dst
}

fn decode_icon_file(path: &Path, target_size: u32, current_color: ColorRgba) -> Option<Pixmap> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => decode_png_file(path, target_size),
        "svg" => {
            let svg = crate::security::read_text(path, crate::security::THEME_LIMIT).ok()?;
            rasterize_svg_subset(&svg, target_size, current_color)
        }
        _ => None,
    }
}

fn decode_png_file(path: &Path, target_size: u32) -> Option<Pixmap> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().ok()?;
    let size = reader.output_buffer_size()?;
    if size > 4 * 1024 * 1024 || reader.info().width > 1024 || reader.info().height > 1024 {
        return None;
    }
    let mut buf = vec![0u8; size];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let mut pm = Pixmap::new(w, h)?;
    let dst = pm.data_mut();
    let src = &buf[..info.buffer_size()];
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                let a = s[3] as u32;
                d[0] = ((s[0] as u32 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
                d[2] = ((s[2] as u32 * a + 127) / 255) as u8;
                d[3] = a as u8;
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in src
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in src
                .as_chunks::<2>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                let a = s[1] as u32;
                let v = ((s[0] as u32 * a + 127) / 255) as u8;
                d[0] = v;
                d[1] = v;
                d[2] = v;
                d[3] = a as u8;
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in src.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some(scale_pixmap(pm, target_size))
}

#[derive(Debug, Default)]
struct IconIndex {
    dirs: Vec<PathBuf>,
    by_name: HashMap<Box<str>, Vec<IconSource>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum IconExt {
    Svg,
    Png,
    Other(Box<str>),
}

impl IconExt {
    fn as_str(&self) -> &str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Other(ext) => ext,
        }
    }
}

#[derive(Debug)]
struct IconSource {
    dir_idx: u16,
    ext: IconExt,
    theme: u8,
    size: Option<u16>,
}

impl IconSource {
    fn is_scalable(&self) -> bool {
        match &self.ext {
            IconExt::Svg => true,
            IconExt::Png => false,
            IconExt::Other(ext) => ext.eq_ignore_ascii_case("svg"),
        }
    }

    fn rank(&self, target: u16) -> (u8, u8, u16) {
        let scalable = self.is_scalable();
        let (quality, distance) = match self.size {
            Some(size) if size == target => (u8::from(scalable), 0),
            _ if scalable => (1, 0),
            Some(size) if size > target => (2, size - target),
            Some(size) => (4, target - size),
            None => (3, 0),
        };
        (self.theme, quality, distance)
    }

    fn resolve_path(&self, dirs: &[PathBuf], stem: &str) -> PathBuf {
        let mut path = dirs[self.dir_idx as usize].clone();
        path.push(format!("{stem}.{}", self.ext.as_str()));
        path
    }
}

fn index_icon_dir(dir: &Path, theme: u8, size: Option<u16>, out: &mut IconIndex) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut cached_dir_idx: Option<u16> = None;
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(ext) = p.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        let icon_ext = if ext == "svg" {
            IconExt::Svg
        } else if ext == "png" {
            IconExt::Png
        } else if ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("png") {
            IconExt::Other(ext.into())
        } else {
            continue;
        };
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(existing) = out.by_name.get(stem) {
            if existing.first().is_some_and(|e| e.theme < theme) {
                continue;
            }
        }
        let dir_idx = match cached_dir_idx {
            Some(idx) => idx,
            None => {
                if out.dirs.len() >= u16::MAX as usize {
                    return;
                }
                let idx = out.dirs.len() as u16;
                out.dirs.push(dir.to_path_buf());
                cached_dir_idx = Some(idx);
                idx
            }
        };
        let entry = if let Some(sources) = out.by_name.get_mut(stem) {
            sources
        } else {
            out.by_name.entry(stem.into()).or_default()
        };
        entry.push(IconSource {
            dir_idx,
            ext: icon_ext,
            theme,
            size,
        });
    }
}

fn icon_dir_size(dir: &str) -> Option<u16> {
    dir.split('x').next()?.parse().ok()
}

fn build_icon_index(theme: &str) -> IconIndex {
    let mut out = IconIndex {
        dirs: Vec::with_capacity(128),
        by_name: HashMap::with_capacity(2048),
    };
    let mut bases: Vec<PathBuf> = Vec::with_capacity(4);
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| h.join(".local/share"));
        bases.push(data.join("icons"));
        bases.push(h.join(".icons"));
    }
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for data in std::env::split_paths(&data_dirs).filter(|p| p.is_absolute()) {
        let icons = data.join("icons");
        if !bases.contains(&icons) {
            bases.push(icons);
        }
    }

    let mut themes: Vec<String> = Vec::with_capacity(6);
    themes.push(theme.to_string());
    if let Some(inherits) = read_theme_inherits(&bases, theme) {
        for inh in inherits {
            if !themes.iter().any(|t| t == &inh) {
                themes.push(inh);
            }
        }
    }
    if !themes.iter().any(|t| t == "Adwaita") {
        themes.push("Adwaita".to_string());
    }
    if !themes.iter().any(|t| t == "hicolor") {
        themes.push("hicolor".to_string());
    }

    let size_dirs = [
        "32x32", "24x24", "48x48", "scalable", "22x22", "16x16", "64x64", "128x128", "256x256",
        "512x512", "symbolic",
    ];
    let categories = [
        "apps",
        "actions",
        "status",
        "devices",
        "places",
        "categories",
        "panel",
        "emblems",
        "mimetypes",
    ];
    let sub_sizes = [
        "32", "24", "48", "16", "22", "64", "32x32", "24x24", "48x48", "16x16", "22x22", "128",
        "256", "512", "128x128", "256x256", "512x512", "scalable", "symbolic",
    ];

    for (priority, th) in themes.iter().enumerate() {
        let theme_prio = u8::try_from(priority).unwrap_or(u8::MAX);
        for base in &bases {
            let theme_dir = base.join(th);
            if !theme_dir.is_dir() {
                continue;
            }
            for sdir in &size_dirs {
                let size_path = theme_dir.join(sdir);
                if !size_path.is_dir() {
                    continue;
                }
                for cat in &categories {
                    let cat_path = size_path.join(cat);
                    if cat_path.is_dir() {
                        index_icon_dir(&cat_path, theme_prio, icon_dir_size(sdir), &mut out);
                    }
                }
            }
            for cat in &categories {
                let cat_path = theme_dir.join(cat);
                if !cat_path.is_dir() {
                    continue;
                }
                index_icon_dir(&cat_path, theme_prio, None, &mut out);
                for sdir in &sub_sizes {
                    let sub = cat_path.join(sdir);
                    if sub.is_dir() {
                        index_icon_dir(&sub, theme_prio, icon_dir_size(sdir), &mut out);
                    }
                }
            }
        }
    }

    index_icon_dir(
        Path::new("/usr/share/pixmaps"),
        u8::try_from(themes.len()).unwrap_or(u8::MAX),
        None,
        &mut out,
    );
    out
}

fn read_theme_inherits(bases: &[PathBuf], theme: &str) -> Option<Vec<String>> {
    for base in bases {
        let idx = base.join(theme).join("index.theme");
        if let Ok(content) = crate::security::read_text(idx, crate::security::THEME_LIMIT) {
            for line in content.lines() {
                if let Some(val) = line.trim().strip_prefix("Inherits=") {
                    let list: Vec<String> = val
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !list.is_empty() {
                        return Some(list);
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Compact pure-Rust SVG subset rasterizer backed by `tiny-skia`
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug)]
struct SvgStyle {
    fill: Option<ColorRgba>,
    fill_grad: Option<usize>,
    stroke: Option<ColorRgba>,
    stroke_width: f32,
    opacity: f32,
    transform: Transform,
}

#[derive(Clone, Debug)]
struct SvgGrad {
    id: String,
    href: String,
    is_radial: bool,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    cx: f32,
    cy: f32,
    r: f32,
    stops: Vec<(f32, ColorRgba)>,
}

fn resolve_grad_stops(grads: &[SvgGrad], idx: usize) -> Option<&[(f32, ColorRgba)]> {
    let mut cur = idx;
    for _ in 0..8 {
        let g = grads.get(cur)?;
        if !g.stops.is_empty() {
            return Some(&g.stops);
        }
        if g.href.is_empty() {
            return None;
        }
        cur = grads.iter().position(|other| other.id == g.href)?;
    }
    None
}

fn build_grad_shader(
    grads: &[SvgGrad],
    idx: usize,
    bounds: tiny_skia::Rect,
    opacity: f32,
) -> Option<tiny_skia::Shader<'static>> {
    let g = grads.get(idx)?;
    let raw_stops = resolve_grad_stops(grads, idx)?;
    if raw_stops.is_empty() {
        return None;
    }
    let mut stops: Vec<GradientStop> = Vec::with_capacity(raw_stops.len().max(2));
    for &(off, mut col) in raw_stops {
        col.a = ((col.a as f32) * opacity).round().clamp(0.0, 255.0) as u8;
        stops.push(GradientStop::new(off.clamp(0.0, 1.0), col.to_tiny_skia()));
    }
    if stops.len() == 1 {
        let mut c0 = raw_stops[0].1;
        c0.a = ((c0.a as f32) * opacity).round().clamp(0.0, 255.0) as u8;
        stops.push(GradientStop::new(1.0, c0.to_tiny_skia()));
    }
    if g.is_radial {
        let cx = if g.cx <= 1.0 && g.cx >= 0.0 {
            bounds.left() + bounds.width() * g.cx
        } else {
            g.cx
        };
        let cy = if g.cy <= 1.0 && g.cy >= 0.0 {
            bounds.top() + bounds.height() * g.cy
        } else {
            g.cy
        };
        let r = if g.r <= 1.0 && g.r > 0.0 {
            bounds.width().max(bounds.height()) * g.r
        } else {
            g.r.max(1.0)
        };
        RadialGradient::new(
            Point::from_xy(cx, cy),
            r.max(0.5),
            Point::from_xy(cx, cy),
            0.0,
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
    } else {
        let use_bbox = g.x1 <= 1.0 && g.x2 <= 1.0 && g.y1 <= 1.0 && g.y2 <= 1.0;
        let (x1, y1, x2, y2) = if use_bbox {
            (
                bounds.left() + bounds.width() * g.x1,
                bounds.top() + bounds.height() * g.y1,
                bounds.left() + bounds.width() * g.x2,
                bounds.top() + bounds.height() * g.y2,
            )
        } else {
            (g.x1, g.y1, g.x2, g.y2)
        };
        LinearGradient::new(
            Point::from_xy(x1, y1),
            Point::from_xy(x2, y2),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
    }
}

/// Rasterizes a standard XDG SVG icon (`<svg>`, `<g>`, `<path>`, `<rect>`, `<circle>`,
/// `<ellipse>`, `<line>`, `<polygon>`, `<polyline>`) into a `target_size x target_size` `Pixmap`.
#[must_use]
pub fn rasterize_svg_subset(
    svg: &str,
    target_size: u32,
    current_color: ColorRgba,
) -> Option<Pixmap> {
    if svg.len() > crate::security::THEME_LIMIT || target_size > 1024 {
        return None;
    }
    let size = target_size.max(8);
    let mut pixmap = Pixmap::new(size, size)?;

    let mut view_box = (0.0_f32, 0.0_f32, 16.0_f32, 16.0_f32);
    let mut vb_set = false;
    let mut root_w = None;
    let mut root_h = None;

    let mut stack: Vec<SvgStyle> = vec![SvgStyle {
        fill: Some(current_color),
        fill_grad: None,
        stroke: None,
        stroke_width: 1.0,
        opacity: 1.0,
        transform: Transform::identity(),
    }];
    let mut grads: Vec<SvgGrad> = Vec::new();
    let mut cur_grad: Option<SvgGrad> = None;

    let mut pos = 0usize;
    let bytes = svg.as_bytes();
    while pos < bytes.len() {
        let Some(lt_rel) = svg[pos..].find('<') else {
            break;
        };
        let tag_start = pos + lt_rel + 1;
        if tag_start >= bytes.len() {
            break;
        }
        // Skip comments & processing instructions.
        if svg[tag_start..].starts_with("!--") {
            if let Some(end) = svg[tag_start..].find("-->") {
                pos = tag_start + end + 3;
                continue;
            }
            break;
        }
        if svg[tag_start..].starts_with('?') || svg[tag_start..].starts_with('!') {
            if let Some(end) = svg[tag_start..].find('>') {
                pos = tag_start + end + 1;
                continue;
            }
            break;
        }
        let Some(gt_rel) = svg[tag_start..].find('>') else {
            break;
        };
        let raw_tag = svg[tag_start..tag_start + gt_rel].trim();
        pos = tag_start + gt_rel + 1;

        if let Some(closing) = raw_tag.strip_prefix('/') {
            let name = closing.trim();
            if name == "g" && stack.len() > 1 {
                stack.pop();
            } else if name == "linearGradient" || name == "radialGradient" {
                if let Some(g) = cur_grad.take() {
                    grads.push(g);
                }
            }
            continue;
        }

        let self_closing = raw_tag.ends_with('/');
        let tag_body = raw_tag.trim_end_matches('/').trim();
        let mut split_idx = tag_body.len();
        for (i, ch) in tag_body.char_indices() {
            if ch.is_ascii_whitespace() {
                split_idx = i;
                break;
            }
        }
        let tag_name = &tag_body[..split_idx];
        let attrs_str = &tag_body[split_idx..];

        if tag_name == "svg" {
            if let Some(vb) = find_attr(attrs_str, "viewBox") {
                if let Some(parsed) = parse_viewbox(vb) {
                    view_box = parsed;
                    vb_set = true;
                }
            }
            if let Some(w_str) = find_attr(attrs_str, "width") {
                root_w = parse_svg_len(w_str);
            }
            if let Some(h_str) = find_attr(attrs_str, "height") {
                root_h = parse_svg_len(h_str);
            }
            if !vb_set {
                let w = root_w.unwrap_or(16.0);
                let h = root_h.unwrap_or(16.0);
                view_box = (0.0, 0.0, w.max(1.0), h.max(1.0));
            }
            let sx = size as f32 / view_box.2.max(1.0);
            let sy = size as f32 / view_box.3.max(1.0);
            let scale = sx.min(sy);
            let ox = (size as f32 - view_box.2 * scale) * 0.5 - view_box.0 * scale;
            let oy = (size as f32 - view_box.3 * scale) * 0.5 - view_box.1 * scale;
            if let Some(root) = stack.last_mut() {
                root.transform = Transform::from_scale(scale, scale).post_translate(ox, oy);
                apply_style_attrs(attrs_str, root, current_color, &grads);
            }
            continue;
        }

        if tag_name == "linearGradient" || tag_name == "radialGradient" {
            let id = find_attr(attrs_str, "id").unwrap_or("").to_string();
            let href = find_attr(attrs_str, "xlink:href")
                .or_else(|| find_attr(attrs_str, "href"))
                .unwrap_or("")
                .trim_start_matches('#')
                .to_string();
            let g = SvgGrad {
                id,
                href,
                is_radial: tag_name == "radialGradient",
                x1: find_attr(attrs_str, "x1")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0),
                y1: find_attr(attrs_str, "y1")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0),
                x2: find_attr(attrs_str, "x2")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1.0),
                y2: find_attr(attrs_str, "y2")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0),
                cx: find_attr(attrs_str, "cx")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.5),
                cy: find_attr(attrs_str, "cy")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.5),
                r: find_attr(attrs_str, "r")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.5),
                stops: Vec::new(),
            };
            if self_closing {
                grads.push(g);
            } else {
                cur_grad = Some(g);
            }
            continue;
        }

        if tag_name == "stop" {
            if let Some(ref mut g) = cur_grad {
                let offset = find_attr(attrs_str, "offset")
                    .and_then(|v| {
                        v.trim_end_matches('%').parse::<f32>().ok().map(|n| {
                            if v.ends_with('%') {
                                n / 100.0
                            } else {
                                n
                            }
                        })
                    })
                    .unwrap_or(0.0);
                let mut stop_col = find_attr(attrs_str, "stop-color")
                    .and_then(|v| parse_svg_color(v, current_color));
                let mut stop_op = find_attr(attrs_str, "stop-opacity")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(1.0);
                if let Some(st) = find_attr(attrs_str, "style") {
                    for decl in st.split(';') {
                        if let Some((k, v)) = decl.split_once(':') {
                            match k.trim() {
                                "stop-color" => stop_col = parse_svg_color(v.trim(), current_color),
                                "stop-opacity" => {
                                    if let Ok(o) = v.trim().parse::<f32>() {
                                        stop_op = o;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if let Some(mut c) = stop_col {
                    c.a = ((c.a as f32) * stop_op).round().clamp(0.0, 255.0) as u8;
                    g.stops.push((offset, c));
                }
            }
            continue;
        }

        if tag_name == "defs" {
            continue;
        }

        if tag_name == "style" || tag_name == "metadata" {
            if !self_closing {
                let close_pat = format!("</{tag_name}>");
                if let Some(end) = svg[pos..].find(&close_pat) {
                    pos += end + close_pat.len();
                }
            }
            continue;
        }

        let parent_style = *stack.last().unwrap();
        let mut style = parent_style;
        apply_style_attrs(attrs_str, &mut style, current_color, &grads);

        if tag_name == "g" {
            if !self_closing {
                stack.push(style);
            }
            continue;
        }

        let path = match tag_name {
            "path" => find_attr(attrs_str, "d").and_then(parse_svg_path),
            "rect" => build_rect_path(attrs_str),
            "circle" => build_circle_path(attrs_str),
            "ellipse" => build_ellipse_path(attrs_str),
            "line" => build_line_path(attrs_str),
            "polygon" => build_poly_path(attrs_str, true),
            "polyline" => build_poly_path(attrs_str, false),
            _ => None,
        };

        if let Some(p) = path {
            if let Some(g_idx) = style.fill_grad {
                if let Some(shader) = build_grad_shader(&grads, g_idx, p.bounds(), style.opacity) {
                    let paint = Paint {
                        shader,
                        anti_alias: true,
                        ..Paint::default()
                    };
                    pixmap.fill_path(&p, &paint, FillRule::Winding, style.transform, None);
                }
            } else if let Some(mut fill) = style.fill {
                fill.a = ((fill.a as f32) * style.opacity).round().clamp(0.0, 255.0) as u8;
                if fill.a > 0 {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    paint.set_color(fill.to_tiny_skia());
                    pixmap.fill_path(&p, &paint, FillRule::Winding, style.transform, None);
                }
            }
            if let Some(mut stroke_col) = style.stroke {
                stroke_col.a = ((stroke_col.a as f32) * style.opacity)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                if stroke_col.a > 0 {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    paint.set_color(stroke_col.to_tiny_skia());
                    let stroke = Stroke {
                        width: style.stroke_width.max(0.5),
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&p, &paint, &stroke, style.transform, None);
                }
            }
        }
    }

    Some(pixmap)
}

fn find_attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut i = 0usize;
    let bytes = attrs.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let attr_name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            if attr_name == key {
                return Some(val);
            }
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if attr_name == key {
                return Some(&attrs[val_start..i]);
            }
        }
    }
    None
}

fn apply_style_attrs(
    attrs: &str,
    style: &mut SvgStyle,
    current_color: ColorRgba,
    grads: &[SvgGrad],
) {
    let effective_color = match find_attr(attrs, "class") {
        Some(c) if c.contains("ColorScheme-Highlight") => ColorRgba::rgb(0x36, 0x7b, 0xf0),
        Some(c) if c.contains("ColorScheme-PositiveText") => ColorRgba::rgb(0x3d, 0xb4, 0x7e),
        Some(c) if c.contains("ColorScheme-NeutralText") => ColorRgba::rgb(0xff, 0xcc, 0x44),
        Some(c) if c.contains("ColorScheme-NegativeText") => ColorRgba::rgb(0xdd, 0x47, 0x47),
        _ => current_color,
    };
    if let Some(inline_style) = find_attr(attrs, "style") {
        for decl in inline_style.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                apply_css_prop(k.trim(), v.trim(), style, effective_color, grads);
            }
        }
    }
    for key in [
        "fill",
        "stroke",
        "stroke-width",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
    ] {
        if let Some(val) = find_attr(attrs, key) {
            apply_css_prop(key, val, style, effective_color, grads);
        }
    }
    if let Some(tr) = find_attr(attrs, "transform") {
        if let Some(t) = parse_svg_transform(tr) {
            style.transform = style.transform.pre_concat(t);
        }
    }
}

fn apply_css_prop(
    key: &str,
    val: &str,
    style: &mut SvgStyle,
    current_color: ColorRgba,
    grads: &[SvgGrad],
) {
    match key {
        "fill" => {
            if val.eq_ignore_ascii_case("none") || val.eq_ignore_ascii_case("transparent") {
                style.fill = None;
                style.fill_grad = None;
            } else if let Some(inner) = val.strip_prefix("url(#").and_then(|s| s.strip_suffix(')'))
            {
                if let Some(idx) = grads.iter().position(|g| g.id == inner) {
                    style.fill_grad = Some(idx);
                    style.fill = None;
                }
            } else if let Some(c) = parse_svg_color(val, current_color) {
                style.fill = Some(c);
                style.fill_grad = None;
            }
        }
        "stroke" => {
            if val.eq_ignore_ascii_case("none") || val.eq_ignore_ascii_case("transparent") {
                style.stroke = None;
            } else if let Some(c) = parse_svg_color(val, current_color) {
                style.stroke = Some(c);
            }
        }
        "stroke-width" => {
            if let Some(w) = parse_svg_len(val) {
                style.stroke_width = w;
            }
        }
        "opacity" => {
            if let Ok(o) = val.parse::<f32>() {
                style.opacity = (style.opacity * o).clamp(0.0, 1.0);
            }
        }
        "fill-opacity" => {
            if let (Ok(o), Some(ref mut f)) = (val.parse::<f32>(), &mut style.fill) {
                f.a = ((f.a as f32) * o.clamp(0.0, 1.0)).round() as u8;
            }
        }
        "stroke-opacity" => {
            if let (Ok(o), Some(ref mut s)) = (val.parse::<f32>(), &mut style.stroke) {
                s.a = ((s.a as f32) * o.clamp(0.0, 1.0)).round() as u8;
            }
        }
        _ => {}
    }
}

fn parse_svg_color(raw: &str, current_color: ColorRgba) -> Option<ColorRgba> {
    let v = raw.trim();
    if v.eq_ignore_ascii_case("currentColor") {
        return Some(current_color);
    }
    if let Some(hex) = v.strip_prefix('#') {
        if hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some(ColorRgba::rgb(r, g, b));
        }
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(ColorRgba::rgb(r, g, b));
        }
    }
    match v.to_ascii_lowercase().as_str() {
        "black" => Some(ColorRgba::rgb(0, 0, 0)),
        "white" => Some(ColorRgba::rgb(255, 255, 255)),
        "red" => Some(ColorRgba::rgb(255, 0, 0)),
        "green" => Some(ColorRgba::rgb(0, 128, 0)),
        "blue" => Some(ColorRgba::rgb(0, 0, 255)),
        "gray" | "grey" => Some(ColorRgba::rgb(128, 128, 128)),
        _ => None,
    }
}

fn parse_svg_len(raw: &str) -> Option<f32> {
    let trimmed = raw
        .trim()
        .trim_end_matches("px")
        .trim_end_matches("pt")
        .trim();
    trimmed.parse::<f32>().ok()
}

fn parse_viewbox(raw: &str) -> Option<(f32, f32, f32, f32)> {
    let nums: Vec<f32> = raw
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() == 4 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

fn parse_svg_transform(raw: &str) -> Option<Transform> {
    let mut out = Transform::identity();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(open) = rest.find('(') else {
            break;
        };
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let op = rest[..open].trim();
        let args: Vec<f32> = rest[open + 1..open + close]
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        match op {
            "translate" if !args.is_empty() => {
                let tx = args[0];
                let ty = args.get(1).copied().unwrap_or(0.0);
                out = out.pre_translate(tx, ty);
            }
            "scale" if !args.is_empty() => {
                let sx = args[0];
                let sy = args.get(1).copied().unwrap_or(sx);
                out = out.pre_scale(sx, sy);
            }
            "matrix" if args.len() == 6 => {
                let m = Transform::from_row(args[0], args[1], args[2], args[3], args[4], args[5]);
                out = out.pre_concat(m);
            }
            _ => {}
        }
        rest = rest[open + close + 1..].trim();
    }
    Some(out)
}

fn build_rect_path(attrs: &str) -> Option<tiny_skia::Path> {
    let x = find_attr(attrs, "x").and_then(parse_svg_len).unwrap_or(0.0);
    let y = find_attr(attrs, "y").and_then(parse_svg_len).unwrap_or(0.0);
    let w = find_attr(attrs, "width").and_then(parse_svg_len)?;
    let h = find_attr(attrs, "height").and_then(parse_svg_len)?;
    let rect = tiny_skia::Rect::from_xywh(x, y, w, h)?;
    Some(PathBuilder::from_rect(rect))
}

fn build_circle_path(attrs: &str) -> Option<tiny_skia::Path> {
    let cx = find_attr(attrs, "cx")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let cy = find_attr(attrs, "cy")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let r = find_attr(attrs, "r").and_then(parse_svg_len)?;
    PathBuilder::from_circle(cx, cy, r)
}

fn build_ellipse_path(attrs: &str) -> Option<tiny_skia::Path> {
    let cx = find_attr(attrs, "cx")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let cy = find_attr(attrs, "cy")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let rx = find_attr(attrs, "rx").and_then(parse_svg_len)?;
    let ry = find_attr(attrs, "ry").and_then(parse_svg_len)?;
    let rect = tiny_skia::Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0)?;
    PathBuilder::from_oval(rect)
}

fn build_line_path(attrs: &str) -> Option<tiny_skia::Path> {
    let x1 = find_attr(attrs, "x1")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let y1 = find_attr(attrs, "y1")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let x2 = find_attr(attrs, "x2")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let y2 = find_attr(attrs, "y2")
        .and_then(parse_svg_len)
        .unwrap_or(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    pb.finish()
}

fn build_poly_path(attrs: &str, close: bool) -> Option<tiny_skia::Path> {
    let pts_str = find_attr(attrs, "points")?;
    let nums: Vec<f32> = pts_str
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(nums[0], nums[1]);
    for pair in nums[2..].as_chunks::<2>().0 {
        pb.line_to(pair[0], pair[1]);
    }
    if close {
        pb.close();
    }
    pb.finish()
}

fn parse_svg_path(d: &str) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let bytes = d.as_bytes();
    let mut i = 0usize;
    let mut cmd = b'M';
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;
    let mut prev_c2: Option<(f32, f32)> = None;
    let mut prev_q: Option<(f32, f32)> = None;

    let skip_ws_comma = |idx: &mut usize| {
        while *idx < bytes.len() && (bytes[*idx].is_ascii_whitespace() || bytes[*idx] == b',') {
            *idx += 1;
        }
    };

    let next_num = |idx: &mut usize| -> Option<f32> {
        skip_ws_comma(idx);
        if *idx >= bytes.len() {
            return None;
        }
        let start = *idx;
        if bytes[*idx] == b'+' || bytes[*idx] == b'-' {
            *idx += 1;
        }
        let mut saw_digit = false;
        let mut saw_dot = false;
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if b.is_ascii_digit() {
                saw_digit = true;
                *idx += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                *idx += 1;
            } else if (b == b'e' || b == b'E') && saw_digit {
                *idx += 1;
                if *idx < bytes.len() && (bytes[*idx] == b'+' || bytes[*idx] == b'-') {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
        if !saw_digit {
            *idx = start;
            return None;
        }
        d[start..*idx].parse::<f32>().ok()
    };

    while i < bytes.len() {
        skip_ws_comma(&mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        }
        match cmd {
            b'M' | b'm' => {
                let Some(x) = next_num(&mut i) else { break };
                let Some(y) = next_num(&mut i) else { break };
                if cmd == b'm' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                sx = cx;
                sy = cy;
                pb.move_to(cx, cy);
                cmd = if cmd == b'm' { b'l' } else { b'L' };
                prev_c2 = None;
                prev_q = None;
            }
            b'L' | b'l' => {
                let Some(x) = next_num(&mut i) else { break };
                let Some(y) = next_num(&mut i) else { break };
                if cmd == b'l' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                pb.line_to(cx, cy);
                prev_c2 = None;
                prev_q = None;
            }
            b'H' | b'h' => {
                let Some(x) = next_num(&mut i) else { break };
                cx = if cmd == b'h' { cx + x } else { x };
                pb.line_to(cx, cy);
                prev_c2 = None;
                prev_q = None;
            }
            b'V' | b'v' => {
                let Some(y) = next_num(&mut i) else { break };
                cy = if cmd == b'v' { cy + y } else { y };
                pb.line_to(cx, cy);
                prev_c2 = None;
                prev_q = None;
            }
            b'C' | b'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1, ax2, ay2, ax, ay) = if cmd == b'c' {
                    (cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                pb.cubic_to(ax1, ay1, ax2, ay2, ax, ay);
                prev_c2 = Some((ax2, ay2));
                prev_q = None;
                cx = ax;
                cy = ay;
            }
            b'S' | b's' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1) = match prev_c2 {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax2, ay2, ax, ay) = if cmd == b's' {
                    (cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x2, y2, x, y)
                };
                pb.cubic_to(ax1, ay1, ax2, ay2, ax, ay);
                prev_c2 = Some((ax2, ay2));
                prev_q = None;
                cx = ax;
                cy = ay;
            }
            b'Q' | b'q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1, ax, ay) = if cmd == b'q' {
                    (cx + x1, cy + y1, cx + x, cy + y)
                } else {
                    (x1, y1, x, y)
                };
                pb.quad_to(ax1, ay1, ax, ay);
                prev_q = Some((ax1, ay1));
                prev_c2 = None;
                cx = ax;
                cy = ay;
            }
            b'T' | b't' => {
                let (Some(x), Some(y)) = (next_num(&mut i), next_num(&mut i)) else {
                    break;
                };
                let (ax1, ay1) = match prev_q {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax, ay) = if cmd == b't' {
                    (cx + x, cy + y)
                } else {
                    (x, y)
                };
                pb.quad_to(ax1, ay1, ax, ay);
                prev_q = Some((ax1, ay1));
                prev_c2 = None;
                cx = ax;
                cy = ay;
            }
            b'A' | b'a' => {
                // Approximate SVG elliptical arc with endpoint line_to if degenerate,
                // keeping cursor synchronized cleanly.
                let (Some(_rx), Some(_ry), Some(_rot), Some(_la), Some(_sw), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                if cmd == b'a' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                pb.line_to(cx, cy);
                prev_c2 = None;
                prev_q = None;
            }
            b'Z' | b'z' => {
                pb.close();
                cx = sx;
                cy = sy;
                prev_c2 = None;
                prev_q = None;
            }
            _ => break,
        }
    }
    pb.finish()
}

/// Procedural 24x24-grid vector icons rendered crisply at any DPI without external assets.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum VectorIcon {
    Check,
    Close,
    Plus,
    Minus,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    Search,
    Settings,
    Folder,
    File,
    Image,
    Home,
    Trash,
    Copy,
    Download,
    Upload,
    Refresh,
    Volume,
    VolumeMute,
    Wifi,
    Battery,
    Lock,
    Power,
    Info,
    Alert,
    Edit,
    Eye,
    Maximize,
    Minimize,
    Menu,
}

impl VectorIcon {
    /// All supported [`VectorIcon`] variants.
    pub const ALL: [Self; 32] = [
        Self::Check,
        Self::Close,
        Self::Plus,
        Self::Minus,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::ChevronUp,
        Self::ChevronDown,
        Self::Search,
        Self::Settings,
        Self::Folder,
        Self::File,
        Self::Image,
        Self::Home,
        Self::Trash,
        Self::Copy,
        Self::Download,
        Self::Upload,
        Self::Refresh,
        Self::Volume,
        Self::VolumeMute,
        Self::Wifi,
        Self::Battery,
        Self::Lock,
        Self::Power,
        Self::Info,
        Self::Alert,
        Self::Edit,
        Self::Eye,
        Self::Maximize,
        Self::Minimize,
        Self::Menu,
    ];
}

struct IconGrid<'a> {
    pm: &'a mut Pixmap,
    ox: f32,
    oy: f32,
    scale: f32,
    stroke: Stroke,
    paint: Paint<'static>,
}

impl<'a> IconGrid<'a> {
    fn new(pm: &'a mut Pixmap, rect: UiRect, color: ColorRgba) -> Self {
        let side = rect.w.min(rect.h);
        let ox = rect.x + (rect.w - side) * 0.5;
        let oy = rect.y + (rect.h - side) * 0.5;
        let scale = side / 24.0;
        let mut paint = Paint::default();
        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: (1.75 * scale).max(1.1),
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Stroke::default()
        };
        Self {
            pm,
            ox,
            oy,
            scale,
            stroke,
            paint,
        }
    }

    #[inline]
    fn px(&self, x: f32) -> f32 {
        self.ox + x * self.scale
    }

    #[inline]
    fn py(&self, y: f32) -> f32 {
        self.oy + y * self.scale
    }

    fn line(&mut self, pts: &[(f32, f32)]) {
        if pts.len() < 2 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(self.px(pts[0].0), self.py(pts[0].1));
        for &(x, y) in &pts[1..] {
            pb.line_to(self.px(x), self.py(y));
        }
        if let Some(path) = pb.finish() {
            self.pm.stroke_path(
                &path,
                &self.paint,
                &self.stroke,
                Transform::identity(),
                None,
            );
        }
    }

    fn closed(&mut self, pts: &[(f32, f32)]) {
        if pts.len() < 3 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(self.px(pts[0].0), self.py(pts[0].1));
        for &(x, y) in &pts[1..] {
            pb.line_to(self.px(x), self.py(y));
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.pm.stroke_path(
                &path,
                &self.paint,
                &self.stroke,
                Transform::identity(),
                None,
            );
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let rw = w * self.scale;
        let rh = h * self.scale;
        let x0 = self.px(x);
        let y0 = self.py(y);
        let rr = (r * self.scale).min(rw * 0.5).min(rh * 0.5);
        let mut pb = PathBuilder::new();
        if rr <= 0.5 {
            if let Some(sk) = tiny_skia::Rect::from_xywh(x0, y0, rw, rh) {
                pb.push_rect(sk);
            }
        } else {
            let k = rr * 0.552_284_8;
            let x1 = x0 + rw;
            let y1 = y0 + rh;
            pb.move_to(x0 + rr, y0);
            pb.line_to(x1 - rr, y0);
            pb.cubic_to(x1 - rr + k, y0, x1, y0 + rr - k, x1, y0 + rr);
            pb.line_to(x1, y1 - rr);
            pb.cubic_to(x1, y1 - rr + k, x1 - rr + k, y1, x1 - rr, y1);
            pb.line_to(x0 + rr, y1);
            pb.cubic_to(x0 + rr - k, y1, x0, y1 - rr + k, x0, y1 - rr);
            pb.line_to(x0, y0 + rr);
            pb.cubic_to(x0, y0 + rr - k, x0 + rr - k, y0, x0 + rr, y0);
            pb.close();
        }
        if let Some(path) = pb.finish() {
            self.pm.stroke_path(
                &path,
                &self.paint,
                &self.stroke,
                Transform::identity(),
                None,
            );
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        let mut pb = PathBuilder::new();
        pb.push_circle(self.px(cx), self.py(cy), (r * self.scale).max(0.5));
        if let Some(path) = pb.finish() {
            self.pm.stroke_path(
                &path,
                &self.paint,
                &self.stroke,
                Transform::identity(),
                None,
            );
        }
    }

    fn dot(&mut self, cx: f32, cy: f32, r: f32) {
        let mut pb = PathBuilder::new();
        pb.push_circle(self.px(cx), self.py(cy), (r * self.scale).max(0.75));
        if let Some(path) = pb.finish() {
            self.pm.fill_path(
                &path,
                &self.paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn arc(&mut self, cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32) {
        const STEPS: usize = 20;
        let mut pb = PathBuilder::new();
        for i in 0..=STEPS {
            let a = (from_deg + (to_deg - from_deg) * (i as f32 / STEPS as f32)).to_radians();
            let x = self.px(cx + r * a.cos());
            let y = self.py(cy + r * a.sin());
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        if let Some(path) = pb.finish() {
            self.pm.stroke_path(
                &path,
                &self.paint,
                &self.stroke,
                Transform::identity(),
                None,
            );
        }
    }
}

/// Draws a crisp procedural [`VectorIcon`] centered inside `rect` using `color`.
pub fn draw_vector_icon(
    canvas: &mut SurfaceCanvas,
    icon: VectorIcon,
    rect: UiRect,
    color: ColorRgba,
) {
    if rect.w < 2.0 || rect.h < 2.0 {
        return;
    }
    let mut g = IconGrid::new(canvas.pixmap_mut(), rect, color);
    match icon {
        VectorIcon::Check => g.line(&[(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)]),
        VectorIcon::Close => {
            g.line(&[(6.0, 6.0), (18.0, 18.0)]);
            g.line(&[(18.0, 6.0), (6.0, 18.0)]);
        }
        VectorIcon::Plus => {
            g.line(&[(12.0, 5.0), (12.0, 19.0)]);
            g.line(&[(5.0, 12.0), (19.0, 12.0)]);
        }
        VectorIcon::Minus => g.line(&[(5.0, 12.0), (19.0, 12.0)]),
        VectorIcon::ChevronLeft => g.line(&[(15.0, 6.0), (9.0, 12.0), (15.0, 18.0)]),
        VectorIcon::ChevronRight => g.line(&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)]),
        VectorIcon::ChevronUp => g.line(&[(6.0, 15.0), (12.0, 9.0), (18.0, 15.0)]),
        VectorIcon::ChevronDown => g.line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
        VectorIcon::Search => {
            g.circle(11.0, 11.0, 6.5);
            g.line(&[(16.0, 16.0), (20.5, 20.5)]);
        }
        VectorIcon::Settings => {
            g.circle(12.0, 12.0, 3.2);
            g.circle(12.0, 12.0, 7.5);
            for deg in [0.0_f32, 90.0, 180.0, 270.0] {
                let rad = deg.to_radians();
                g.line(&[
                    (12.0 + 7.5 * rad.cos(), 12.0 + 7.5 * rad.sin()),
                    (12.0 + 10.2 * rad.cos(), 12.0 + 10.2 * rad.sin()),
                ]);
            }
        }
        VectorIcon::Folder => {
            g.closed(&[
                (3.0, 6.0),
                (9.5, 6.0),
                (11.5, 8.5),
                (21.0, 8.5),
                (21.0, 19.0),
                (3.0, 19.0),
            ]);
        }
        VectorIcon::File => {
            g.closed(&[
                (6.0, 3.0),
                (14.5, 3.0),
                (18.5, 7.0),
                (18.5, 21.0),
                (6.0, 21.0),
            ]);
            g.line(&[(14.5, 3.0), (14.5, 7.0), (18.5, 7.0)]);
        }
        VectorIcon::Image => {
            g.rect(3.0, 4.0, 18.0, 16.0, 2.0);
            g.dot(8.5, 9.0, 1.3);
            g.line(&[
                (5.0, 18.0),
                (11.0, 12.5),
                (14.5, 16.0),
                (17.0, 13.5),
                (20.0, 17.5),
            ]);
        }
        VectorIcon::Home => {
            g.line(&[(3.5, 11.0), (12.0, 4.0), (20.5, 11.0)]);
            g.line(&[(5.5, 10.0), (5.5, 20.0), (18.5, 20.0), (18.5, 10.0)]);
        }
        VectorIcon::Trash => {
            g.line(&[(4.5, 6.5), (19.5, 6.5)]);
            g.line(&[(9.5, 6.5), (9.5, 4.0), (14.5, 4.0), (14.5, 6.5)]);
            g.line(&[(6.5, 6.5), (7.5, 20.0), (16.5, 20.0), (17.5, 6.5)]);
            g.line(&[(10.5, 10.0), (10.5, 16.5)]);
            g.line(&[(13.5, 10.0), (13.5, 16.5)]);
        }
        VectorIcon::Copy => {
            g.rect(9.0, 9.0, 11.0, 11.0, 1.5);
            g.line(&[
                (15.0, 9.0),
                (15.0, 4.5),
                (4.5, 4.5),
                (4.5, 15.0),
                (9.0, 15.0),
            ]);
        }
        VectorIcon::Download => {
            g.line(&[(12.0, 4.0), (12.0, 15.5)]);
            g.line(&[(7.5, 11.5), (12.0, 16.0), (16.5, 11.5)]);
            g.line(&[(4.5, 19.5), (19.5, 19.5)]);
        }
        VectorIcon::Upload => {
            g.line(&[(12.0, 16.0), (12.0, 4.5)]);
            g.line(&[(7.5, 8.5), (12.0, 4.0), (16.5, 8.5)]);
            g.line(&[(4.5, 19.5), (19.5, 19.5)]);
        }
        VectorIcon::Refresh => {
            g.arc(12.0, 12.0, 7.5, -45.0, 255.0);
            g.line(&[(16.0, 4.5), (19.5, 7.0), (16.0, 9.5)]);
        }
        VectorIcon::Volume => {
            g.closed(&[
                (4.0, 9.5),
                (8.0, 9.5),
                (13.0, 5.0),
                (13.0, 19.0),
                (8.0, 14.5),
                (4.0, 14.5),
            ]);
            g.arc(13.0, 12.0, 4.0, -45.0, 45.0);
            g.arc(13.0, 12.0, 7.0, -45.0, 45.0);
        }
        VectorIcon::VolumeMute => {
            g.closed(&[
                (4.0, 9.5),
                (8.0, 9.5),
                (13.0, 5.0),
                (13.0, 19.0),
                (8.0, 14.5),
                (4.0, 14.5),
            ]);
            g.line(&[(16.0, 9.0), (21.0, 15.0)]);
            g.line(&[(21.0, 9.0), (16.0, 15.0)]);
        }
        VectorIcon::Wifi => {
            g.arc(12.0, 18.0, 11.0, -135.0, -45.0);
            g.arc(12.0, 18.0, 7.5, -135.0, -45.0);
            g.arc(12.0, 18.0, 4.0, -135.0, -45.0);
            g.dot(12.0, 18.5, 1.2);
        }
        VectorIcon::Battery => {
            g.rect(3.0, 7.0, 16.0, 10.0, 1.5);
            g.line(&[(20.5, 10.0), (20.5, 14.0)]);
            g.line(&[(6.5, 10.0), (6.5, 14.0)]);
            g.line(&[(10.0, 10.0), (10.0, 14.0)]);
        }
        VectorIcon::Lock => {
            g.rect(5.0, 11.0, 14.0, 9.5, 2.0);
            g.arc(12.0, 11.0, 4.0, 180.0, 360.0);
            g.dot(12.0, 15.5, 1.2);
        }
        VectorIcon::Power => {
            g.arc(12.0, 12.5, 7.5, -55.0, 235.0);
            g.line(&[(12.0, 4.0), (12.0, 12.0)]);
        }
        VectorIcon::Info => {
            g.circle(12.0, 12.0, 9.0);
            g.dot(12.0, 8.2, 1.1);
            g.line(&[(12.0, 11.5), (12.0, 16.5)]);
        }
        VectorIcon::Alert => {
            g.closed(&[(12.0, 4.0), (21.0, 19.5), (3.0, 19.5)]);
            g.line(&[(12.0, 9.5), (12.0, 14.0)]);
            g.dot(12.0, 16.8, 1.0);
        }
        VectorIcon::Edit => {
            g.closed(&[
                (4.5, 19.5),
                (5.5, 14.5),
                (16.5, 3.5),
                (20.5, 7.5),
                (9.5, 18.5),
            ]);
        }
        VectorIcon::Eye => {
            g.arc(12.0, 15.5, 9.5, -145.0, -35.0);
            g.arc(12.0, 8.5, 9.5, 35.0, 145.0);
            g.circle(12.0, 12.0, 2.8);
        }
        VectorIcon::Maximize => g.rect(5.0, 5.0, 14.0, 14.0, 1.0),
        VectorIcon::Minimize => g.line(&[(6.0, 17.0), (18.0, 17.0)]),
        VectorIcon::Menu => {
            g.line(&[(4.5, 6.5), (19.5, 6.5)]);
            g.line(&[(4.5, 12.0), (19.5, 12.0)]);
            g.line(&[(4.5, 17.5), (19.5, 17.5)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sni_pixmaps_keep_native_detail_at_each_display_size() {
        let mut cache = IconCache::new("Adwaita");
        let argb = [255, 240, 20, 30].repeat(16 * 16);
        cache.insert_sni_pixmap("sni:test", 16, 16, &argb, 34);
        let slot = cache
            .slots
            .iter()
            .find(|s| s.key.as_str() == "sni:test")
            .unwrap();
        assert_eq!(slot.size, 34);
        assert_eq!(slot.pixmap.as_ref().unwrap().width(), 16);
        let mut canvas = SurfaceCanvas::new(34, 34).unwrap();
        assert!(cache.draw_icon(
            &mut canvas,
            "sni:test",
            UiRect::new(0.0, 0.0, 34.0, 34.0),
            ColorRgba::rgb(255, 255, 255)
        ));
        assert_eq!(
            canvas.pixmap().data()[3],
            0,
            "small sources are centered, never magnified"
        );
        assert_eq!(canvas.pixmap().data()[(17 * 34 + 17) * 4 + 3], 255);
        let detailed = [255, 240, 20, 30].repeat(64 * 64);
        cache.insert_sni_pixmap("sni:detail", 64, 64, &detailed, 34);
        assert_eq!(
            cache
                .slots
                .iter()
                .find(|s| s.key.as_str() == "sni:detail")
                .unwrap()
                .pixmap
                .as_ref()
                .unwrap()
                .width(),
            34
        );
    }

    #[test]
    fn cache_miss_and_hit_render_identical_pixels_without_source_file() {
        let path =
            std::env::temp_dir().join(format!("arenade-icon-cache-{}.png", std::process::id()));
        let mut source = Pixmap::new(32, 32).unwrap();
        source.fill(tiny_skia::Color::from_rgba8(80, 160, 240, 255));
        source.save_png(&path).unwrap();
        let mut cache = IconCache::new("Adwaita");
        let mut miss = SurfaceCanvas::new(40, 40).unwrap();
        let mut hit = SurfaceCanvas::new(40, 40).unwrap();
        let rect = UiRect::new(4.0, 4.0, 32.0, 32.0);
        let name = path.to_str().unwrap();
        assert!(cache.draw_icon(&mut miss, name, rect, ColorRgba::rgb(255, 255, 255)));
        std::fs::remove_file(&path).unwrap();
        assert!(cache.draw_icon(&mut hit, name, rect, ColorRgba::rgb(255, 255, 255)));
        assert_eq!(miss.pixmap().data(), hit.pixmap().data());
    }
    #[test]
    fn icon_source_selection_preserves_theme_and_avoids_upscaling() {
        let source = |theme, size, scalable| IconSource {
            dir_idx: 0,
            ext: if scalable { IconExt::Svg } else { IconExt::Png },
            theme,
            size,
        };
        let exact = source(0, Some(48), false);
        let vector = source(0, None, true);
        let larger = source(0, Some(64), false);
        let smaller = source(0, Some(32), false);
        let inherited = source(1, Some(48), false);
        assert!(exact.rank(48) < vector.rank(48));
        assert!(vector.rank(48) < larger.rank(48));
        assert!(larger.rank(48) < smaller.rank(48));
        assert!(smaller.rank(48) < inherited.rank(48));
    }

    #[test]
    fn index_skips_lower_priority_shadowed_themes_and_resolves_interned_paths() {
        let root = std::env::temp_dir().join(format!("arenade-icon-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let high_dir = root.join("primary/32x32/apps");
        let low_dir = root.join("fallback/32x32/apps");
        std::fs::create_dir_all(&high_dir).unwrap();
        std::fs::create_dir_all(&low_dir).unwrap();
        std::fs::write(high_dir.join("shared-app.png"), b"").unwrap();
        std::fs::write(low_dir.join("shared-app.svg"), b"").unwrap();
        std::fs::write(low_dir.join("only-fallback.svg"), b"").unwrap();

        let mut index = IconIndex::default();
        index_icon_dir(&high_dir, 0, Some(32), &mut index);
        index_icon_dir(&low_dir, 1, Some(32), &mut index);

        let shared = index.by_name.get("shared-app").expect("shared-app indexed");
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].theme, 0);
        assert_eq!(
            shared[0].resolve_path(&index.dirs, "shared-app"),
            high_dir.join("shared-app.png")
        );

        let fallback = index
            .by_name
            .get("only-fallback")
            .expect("only-fallback indexed");
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].theme, 1);
        assert_eq!(
            fallback[0].resolve_path(&index.dirs, "only-fallback"),
            low_dir.join("only-fallback.svg")
        );
        assert_eq!(index.dirs.len(), 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matching_icon_size_reuses_the_original_pixel_buffer() {
        let source = Pixmap::new(32, 32).unwrap();
        let original = source.data().as_ptr();
        let scaled = scale_pixmap(source, 32);
        assert_eq!(scaled.data().as_ptr(), original);
    }
    #[test]
    fn monochrome_tint_preserves_the_original_shape_and_pixel_buffer() {
        let mut source = Pixmap::new(2, 2).unwrap();
        source.data_mut().copy_from_slice(&[
            0, 0, 0, 0, 10, 20, 30, 64, 20, 40, 60, 128, 40, 80, 120, 255,
        ]);
        let buffer = source.data().as_ptr();
        tint_alpha_mask(&mut source, ColorRgba::rgb(12, 34, 56));
        assert_eq!(source.data().as_ptr(), buffer);
        assert_eq!(
            source.data(),
            &[0, 0, 0, 0, 3, 9, 14, 64, 6, 17, 28, 128, 12, 34, 56, 255]
        );
    }

    #[test]
    fn draw_vector_icon_renders_all_variants_and_handles_tiny_rects() {
        let mut tiny = SurfaceCanvas::new(16, 16).unwrap();
        tiny.clear(ColorRgba::rgb(0, 0, 0));
        draw_vector_icon(
            &mut tiny,
            VectorIcon::Check,
            UiRect::new(0.0, 0.0, 0.0, 0.0),
            ColorRgba::rgb(255, 255, 255),
        );
        assert!(tiny
            .pixmap()
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0));

        for icon in VectorIcon::ALL {
            let mut canvas = SurfaceCanvas::new(32, 32).unwrap();
            canvas.clear(ColorRgba::rgb(10, 10, 10));
            draw_vector_icon(
                &mut canvas,
                icon,
                UiRect::new(4.0, 4.0, 24.0, 24.0),
                ColorRgba::rgb(240, 240, 240),
            );
            let painted = canvas
                .pixmap()
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] > 20 || px[1] > 20 || px[2] > 20);
            assert!(painted, "expected vector icon {icon:?} to draw pixels");
        }
    }

    #[test]
    fn icon_cache_preserves_long_absolute_paths_over_96_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "arenade-long-icon-path-{}/home/usuario_muy_largo_ubuntu/.local/share/icons/hicolor/256x256/apps",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("antigravity-desktop-custom.png");
        let path_str = path.to_str().unwrap();
        assert!(path_str.len() > 96, "expected path > 96 bytes: {path_str}");
        let mut source = Pixmap::new(32, 32).unwrap();
        source.fill(tiny_skia::Color::from_rgba8(200, 110, 40, 255));
        source.save_png(&path).unwrap();

        let mut cache = IconCache::new("Adwaita");
        let mut canvas = SurfaceCanvas::new(36, 36).unwrap();
        let rect = UiRect::new(2.0, 2.0, 32.0, 32.0);
        assert!(cache.draw_icon(&mut canvas, path_str, rect, ColorRgba::rgb(255, 255, 255)));
        assert!(
            cache
                .slots
                .iter()
                .any(|slot| slot.occupied && slot.key.as_str() == path_str),
            "long absolute icon key must not truncate"
        );
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("arenade-long-icon-path-{}", std::process::id())),
        );
    }

    #[test]
    fn source_path_normalizes_app_suffix_reverse_dns_and_aliases() {
        let root = std::env::temp_dir().join(format!("arenade-alias-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let apps_dir = root.join("ArenaDE-Cobre/32x32/apps");
        std::fs::create_dir_all(&apps_dir).unwrap();
        for icon in ["antigravity.png", "chatgpt.png", "mytool.png"] {
            std::fs::write(apps_dir.join(icon), b"").unwrap();
        }
        let mut index = IconIndex::default();
        index_icon_dir(&apps_dir, 0, Some(32), &mut index);
        let mut cache = IconCache::new("ArenaDE-Cobre");
        cache.path_index = Some(index);

        for (query, expected_file) in [
            ("antigravity-app", "antigravity.png"),
            ("Antigravity-app.desktop", "antigravity.png"),
            ("com.google.antigravity", "antigravity.png"),
            ("com.openai.chatgpt", "chatgpt.png"),
            ("Chatgpt", "chatgpt.png"),
            ("chatgpt (/home/luis/.config/Codex)", "chatgpt.png"),
            (
                "chatgpt-app.desktop (/home/luis/.config/Codex)",
                "chatgpt.png",
            ),
            ("openai-codex-electron", "chatgpt.png"),
            ("org.example.mytool-app.desktop", "mytool.png"),
        ] {
            let resolved = cache
                .source_path(query, 32)
                .unwrap_or_else(|| panic!("expected themed match for {query}"));
            assert_eq!(resolved, apps_dir.join(expected_file));
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
