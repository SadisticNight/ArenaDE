#![forbid(unsafe_code)]

//! `rx-bg`: interactive Wayland desktop surface (wallpaper cache + desktop icons + right-click menu).

mod desktop_menu;

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::{
    load_fluent_icons, run_layer_app, Anchor, ArenaConfig, ButtonWidget, ColorRgba,
    ContextMenuItem, DropEvent, FluentIcon, IconCache, InputState, KeyboardInteractivity, Layer,
    LayerAppHandler, LayerSurfaceConfig, LocalTimezone, PopupCommand, PopupGravity,
    PopupMenuWidget, PopupRequest, RectWidget, SurfaceCanvas, TextAlign, TextEngine,
    TextInputWidget, Theme, UiRect,
};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

#[derive(Copy, Clone, Debug)]
struct DesktopIconSlot {
    label: InlineStr<32>,
    cmd: InlineStr<128>,
    icon: InlineStr<96>,
    file_path: InlineStr<128>,
    is_path_open: bool,
    is_shortcut: bool,
    selected: bool,
    pos: Option<(f32, f32)>,
}

#[derive(Copy, Clone, Debug)]
enum BgPopupMode {
    None,
    DesktopMenu,
    IconMenu(SlotId),
    Rename(SlotId),
    Properties(SlotId),
    CreateLauncher,
}

fn format_trash_deletion_date(tz: &LocalTimezone, unix_secs: i64) -> InlineStr<32> {
    use core::fmt::Write as _;
    let (year, month, day, _) = tz.local_ymd(unix_secs);
    let (hour, min, sec) = tz.local_hms(unix_secs);
    let mut out = InlineStr::new();
    let _ = write!(
        &mut out,
        "{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}"
    );
    out
}

fn move_to_trash(path: &Path) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let trash_files = Path::new(&home).join(".local/share/Trash/files");
    let trash_info = Path::new(&home).join(".local/share/Trash/info");
    if std::fs::create_dir_all(&trash_files).is_err()
        || std::fs::create_dir_all(&trash_info).is_err()
    {
        return false;
    }
    let Some(base_name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return false;
    };
    let mut dst_name = base_name.clone();
    let mut n = 2usize;
    while trash_files.join(&dst_name).exists()
        || trash_info.join(format!("{dst_name}.trashinfo")).exists()
    {
        dst_name = format!("{base_name}.{n}");
        n += 1;
    }
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let tz = LocalTimezone::load_system();
    let deletion_date = format_trash_deletion_date(&tz, unix_secs);
    let info_content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        path.to_string_lossy(),
        deletion_date.as_str()
    );
    if std::fs::write(
        trash_info.join(format!("{dst_name}.trashinfo")),
        info_content,
    )
    .is_err()
    {
        return false;
    }
    std::fs::rename(path, trash_files.join(&dst_name)).is_ok()
}

fn copy_path_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_path_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

fn positions_file_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join(".config/arenade/desktop-positions.conf"))
}

fn save_desktop_positions(icons: &FixedSlotArena<DesktopIconSlot, 48>) {
    let Some(path) = positions_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = String::new();
    for (_, icon) in icons.iter() {
        if let Some((x, y)) = icon.pos {
            let key = if icon.file_path.is_empty() {
                icon.label.as_str()
            } else {
                icon.file_path.as_str()
            };
            out.push_str(&format!("{key}={x:.1},{y:.1}\n"));
        }
    }
    let _ = std::fs::write(path, out);
}

fn apply_saved_positions(icons: &mut FixedSlotArena<DesktopIconSlot, 48>) {
    let Some(path) = positions_file_path() else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    for line in raw.lines() {
        let Some((key, coords)) = line.split_once('=') else {
            continue;
        };
        let Some((xs, ys)) = coords.split_once(',') else {
            continue;
        };
        let (Ok(x), Ok(y)) = (xs.trim().parse::<f32>(), ys.trim().parse::<f32>()) else {
            continue;
        };
        for (_, icon) in icons.iter_mut() {
            let ikey = if icon.file_path.is_empty() {
                icon.label.as_str()
            } else {
                icon.file_path.as_str()
            };
            if ikey == key {
                icon.pos = Some((x, y));
                break;
            }
        }
    }
}

fn load_wallpaper_pixmap(
    path_str: &str,
    target_w: u32,
    target_h: u32,
    mode: &str,
) -> Option<Pixmap> {
    if path_str.is_empty() {
        return None;
    }
    let p = Path::new(path_str);
    if !p.is_file() {
        return None;
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "png" {
        return Pixmap::load_png(p).ok();
    }
    if matches!(ext.as_str(), "jpg" | "jpeg" | "webp" | "bmp") {
        let w = target_w.max(1);
        let h = target_h.max(1);
        let mode_tag = match mode {
            "stretch" => "stretch",
            "fit" => "fit",
            "center" => "center",
            _ => "zoom",
        };
        let home = std::env::var_os("HOME")?;
        let cache_dir = Path::new(&home).join(".cache/arenade");
        let _ = std::fs::create_dir_all(&cache_dir);
        let cache_png = cache_dir.join(format!("wallpaper-cache-{w}x{h}-{mode_tag}.png"));
        let needs_regen = match (
            std::fs::metadata(p).and_then(|m| m.modified()),
            std::fs::metadata(&cache_png).and_then(|m| m.modified()),
        ) {
            (Ok(src_m), Ok(dst_m)) => src_m > dst_m,
            _ => true,
        };
        if needs_regen {
            if let Ok(entries) = std::fs::read_dir(&cache_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let is_stale = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("wallpaper-cache") && n.ends_with(".png"));
                    if is_stale && path != cache_png {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
            let filter = match mode_tag {
                "stretch" => format!("scale={w}:{h}"),
                "fit" => format!("scale={w}:{h}:force_original_aspect_ratio=decrease"),
                "center" => format!("crop=min(iw\\,{w}):min(ih\\,{h})"),
                _ => format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"),
            };
            let ok = if command_exists("ffmpeg") {
                Command::new("ffmpeg")
                    .args(["-y", "-loglevel", "error", "-i"])
                    .arg(p)
                    .args(["-vf", &filter, "-frames:v", "1"])
                    .arg(&cache_png)
                    .status()
                    .is_ok_and(|s| s.success())
            } else if command_exists("convert") {
                let mut cmd = Command::new("convert");
                cmd.arg(p);
                match mode_tag {
                    "stretch" => {
                        cmd.args(["-resize", &format!("{w}x{h}!")]);
                    }
                    "fit" => {
                        cmd.args(["-resize", &format!("{w}x{h}")]);
                    }
                    "center" => {
                        cmd.args([
                            "-gravity",
                            "center",
                            "-crop",
                            &format!("{w}x{h}+0+0"),
                            "+repage",
                        ]);
                    }
                    _ => {
                        cmd.args([
                            "-resize",
                            &format!("{w}x{h}^"),
                            "-gravity",
                            "center",
                            "-extent",
                            &format!("{w}x{h}"),
                        ]);
                    }
                }
                cmd.arg(&cache_png).status().is_ok_and(|s| s.success())
            } else {
                false
            };
            if !ok {
                return None;
            }
        }
        return Pixmap::load_png(&cache_png).ok();
    }
    None
}

fn command_exists(bin: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    ["/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .any(|dir| Path::new(dir).join(bin).is_file())
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum FileLaunchKind {
    Directory,
    Office,
    Browser,
    TextEditor,
    FallbackXdg,
}

fn classify_path(path: &Path) -> FileLaunchKind {
    if path.is_dir() {
        return FileLaunchKind::Directory;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FileLaunchKind::TextEditor;
    };
    if matches_any_ci(
        ext,
        &[
            "docx", "doc", "odt", "rtf", "xlsx", "xls", "xlsm", "ods", "csv", "tsv", "pptx", "ppt",
            "odp",
        ],
    ) {
        FileLaunchKind::Office
    } else if matches_any_ci(
        ext,
        &[
            "pdf", "html", "htm", "svg", "png", "jpg", "jpeg", "webp", "gif",
        ],
    ) {
        FileLaunchKind::Browser
    } else if matches_any_ci(
        ext,
        &[
            "txt", "md", "rs", "toml", "sh", "py", "json", "log", "yaml", "yml", "xml", "ini",
            "conf",
        ],
    ) {
        FileLaunchKind::TextEditor
    } else {
        FileLaunchKind::FallbackXdg
    }
}

fn matches_any_ci(value: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| value.eq_ignore_ascii_case(c))
}

fn open_with_first(candidates: &[&str], arg: &str) -> bool {
    for bin in candidates {
        if command_exists(bin) {
            spawn_binary(bin, &[arg]);
            return true;
        }
    }
    false
}

fn open_file_path(path: &Path) {
    let target = path.to_string_lossy();
    match classify_path(path) {
        FileLaunchKind::Directory => spawn_binary("rx-fm", &[target.as_ref()]),
        FileLaunchKind::Office => {
            if !core_ui::applications::open_office_document(path) {
                spawn_binary("xdg-open", &[target.as_ref()]);
            }
        }
        FileLaunchKind::Browser => {
            if command_exists("firefox-esr") {
                spawn_binary("firefox-esr", &[target.as_ref()]);
            } else {
                spawn_binary("xdg-open", &[target.as_ref()]);
            }
        }
        FileLaunchKind::TextEditor => {
            if !open_with_first(
                &[
                    "mousepad",
                    "featherpad",
                    "pluma",
                    "geany",
                    "gedit",
                    "kate",
                    "kwrite",
                ],
                target.as_ref(),
            ) {
                spawn_binary("rx-terminal", &["-e", "nano", target.as_ref()]);
            }
        }
        FileLaunchKind::FallbackXdg => spawn_binary("xdg-open", &[target.as_ref()]),
    }
}

fn spawn_desktop_cmd(cmd: &str, is_path_open: bool, live: bool) {
    if !live {
        return;
    }
    if is_path_open {
        if Path::new(cmd)
            .extension()
            .is_some_and(|ext| ext == "desktop")
        {
            if let Some(args) = core_ui::applications::desktop_file_exec(Path::new(cmd)) {
                let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
                spawn_binary(&args[0], &rest);
            }
            return;
        }
        open_file_path(Path::new(cmd));
        return;
    }
    let mut parts = cmd.split_whitespace();
    if let Some(bin) = parts.next() {
        let rest: Vec<&str> = parts.collect();
        spawn_binary(bin, &rest);
    }
}

fn spawn_binary(bin: &str, args: &[&str]) {
    let resolved = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(bin)))
        .filter(|p| p.is_file());
    let mut c = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(bin),
    };
    let _ = c
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn desktop_dir_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
    let desktop = Path::new(&home).join("Desktop");
    if desktop.is_dir() {
        desktop
    } else {
        Path::new(&home).join("Escritorio")
    }
}

fn parse_desktop_shortcut_file(path: &Path) -> Option<DesktopIconSlot> {
    let raw = core_ui::security::read_text(path, core_ui::security::DESKTOP_LIMIT).ok()?;
    let mut in_main = false;
    let mut name = InlineStr::<32>::new();
    let mut exec = InlineStr::<128>::new();
    let mut icon = InlineStr::<96>::from_str_truncate("application-x-executable");
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_main = t == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            match k.trim() {
                "Name" if name.is_empty() => name = InlineStr::from_str_truncate(v.trim()),
                "Exec" if exec.is_empty() => {
                    let clean = v.trim().split(" %").next().unwrap_or(v.trim());
                    exec = InlineStr::from_str_truncate(clean);
                }
                "Icon" => icon = InlineStr::from_str_truncate(v.trim()),
                _ => {}
            }
        }
    }
    if name.is_empty() || exec.is_empty() {
        None
    } else {
        Some(DesktopIconSlot {
            label: name,
            cmd: InlineStr::from_str_truncate(path.to_str()?),
            icon,
            file_path: InlineStr::from_str_truncate(&path.to_string_lossy()),
            is_path_open: true,
            is_shortcut: true,
            selected: false,
            pos: None,
        })
    }
}

fn load_desktop_icons(icons: &mut FixedSlotArena<DesktopIconSlot, 48>) {
    icons.clear();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
    let _ = icons.insert(DesktopIconSlot {
        label: InlineStr::from_str_truncate("Carpeta personal"),
        cmd: InlineStr::from_str_truncate(&home),
        icon: InlineStr::from_str_truncate("user-home"),
        file_path: InlineStr::new(),
        is_path_open: true,
        is_shortcut: false,
        selected: false,
        pos: None,
    });
    let _ = icons.insert(DesktopIconSlot {
        label: InlineStr::from_str_truncate("Archivos"),
        cmd: InlineStr::from_str_truncate("rx-fm"),
        icon: InlineStr::from_str_truncate("system-file-manager"),
        file_path: InlineStr::new(),
        is_path_open: false,
        is_shortcut: false,
        selected: false,
        pos: None,
    });
    let _ = icons.insert(DesktopIconSlot {
        label: InlineStr::from_str_truncate("Terminal"),
        cmd: InlineStr::from_str_truncate("rx-terminal"),
        icon: InlineStr::from_str_truncate("rx-terminal"),
        file_path: InlineStr::new(),
        is_path_open: false,
        is_shortcut: false,
        selected: false,
        pos: None,
    });
    let _ = icons.insert(DesktopIconSlot {
        label: InlineStr::from_str_truncate("Pantallas"),
        cmd: InlineStr::from_str_truncate("rx-display"),
        icon: InlineStr::from_str_truncate("rx-settings"),
        file_path: InlineStr::new(),
        is_path_open: false,
        is_shortcut: false,
        selected: false,
        pos: None,
    });

    for sub in ["Desktop", "Escritorio"] {
        let dir = Path::new(&home).join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut items: Vec<_> = rd.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let name = item.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let p = item.path();
            if p.extension().and_then(|e| e.to_str()) == Some("desktop") {
                if let Some(slot) = parse_desktop_shortcut_file(&p) {
                    if icons.insert(slot).is_none() {
                        return;
                    }
                }
            } else {
                let is_shortcut =
                    std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink());
                let slot = DesktopIconSlot {
                    label: InlineStr::from_str_truncate(&name.to_string_lossy()),
                    cmd: InlineStr::from_str_truncate(&p.to_string_lossy()),
                    icon: InlineStr::from_str_truncate(core_ui::icons::icon_name_for_entry(
                        name.to_string_lossy().as_ref(),
                        p.is_dir(),
                    )),
                    file_path: InlineStr::from_str_truncate(&p.to_string_lossy()),
                    is_path_open: true,
                    is_shortcut,
                    selected: false,
                    pos: None,
                };
                if icons.insert(slot).is_none() {
                    return;
                }
            }
        }
    }
}

enum WallpaperCache {
    OpaqueRgb(Box<[u8]>),
    Pixmap(Pixmap),
}

impl WallpaperCache {
    fn new(pixmap: Pixmap, opaque: bool) -> Self {
        if !opaque {
            return Self::Pixmap(pixmap);
        }

        // An opaque background has the same alpha for every pixel. Compact
        // the existing allocation in place and keep all eight bits per channel.
        let mut bytes = pixmap.take();
        let pixel_count = bytes.len() / 4;
        for pixel in 1..pixel_count {
            let rgba = pixel * 4;
            bytes.copy_within(rgba..rgba + 3, pixel * 3);
        }
        bytes.truncate(pixel_count * 3);
        bytes.shrink_to_fit();
        Self::OpaqueRgb(bytes.into_boxed_slice())
    }

    fn draw(&self, canvas: &mut SurfaceCanvas) {
        match self {
            Self::OpaqueRgb(bytes) => {
                let output = canvas.pixmap_mut().data_mut();
                for (rgb, rgba) in bytes
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(output.as_chunks_mut::<4>().0)
                {
                    *rgba = [rgb[0], rgb[1], rgb[2], 255];
                }
            }
            Self::Pixmap(pixmap) => {
                canvas.pixmap_mut().draw_pixmap(
                    0,
                    0,
                    pixmap.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
    }
}

struct BgLayerApp {
    cfg: ArenaConfig,
    last_wallpaper_path: InlineStr<128>,
    wallpaper_cache: Option<WallpaperCache>,
    rendered_size: Option<(u32, u32)>,
    icons: FixedSlotArena<DesktopIconSlot, 48>,
    desktop_view: desktop_menu::DesktopView,
    desktop_submenu: usize,
    desktop_extensions: core_ui::context_menu::ContextMenu,
    desktop_templates: [InlineStr<512>; 4],
    desktop_extension_page: usize,
    desktop_key_row: Option<usize>,
    desktop_key_submenu: bool,
    icon_cache: IconCache,
    pending_popup: Option<PopupCommand>,
    popup_mode: BgPopupMode,
    rename_buf: InlineStr<64>,
    launcher_name: InlineStr<64>,
    launcher_cmd: InlineStr<128>,
    launcher_focus_cmd: bool,
    drag_start: Option<(f32, f32)>,
    drag_icon: Option<(SlotId, f32, f32, f32, f32)>,
    clipboard: [InlineStr<128>; 16],
    clipboard_len: usize,
    clipboard_cut: bool,
    last_click_slot: Option<(SlotId, std::time::Instant)>,
    last_action: Option<InlineStr<64>>,
    live_system: bool,
}

impl BgLayerApp {
    fn new(cfg: ArenaConfig, live_system: bool) -> Self {
        load_fluent_icons();
        let desktop_view = desktop_menu::DesktopView::load(live_system);
        let mut icons = FixedSlotArena::new();
        if live_system {
            load_desktop_icons(&mut icons);
            apply_saved_positions(&mut icons);
            if desktop_view.auto {
                for (_, icon) in icons.iter_mut() {
                    icon.pos = None;
                }
            }
        }
        let icon_cache = IconCache::new(cfg.icon_theme.as_str());
        let last_wallpaper_path = cfg.wallpaper_png;
        Self {
            cfg,
            last_wallpaper_path,
            wallpaper_cache: None,
            rendered_size: None,
            icons,
            desktop_view,
            desktop_submenu: 0,
            desktop_extensions: core_ui::context_menu::ContextMenu::new(
                Path::new(&std::env::var("HOME").unwrap_or_default()),
                live_system,
            ),
            desktop_templates: desktop_menu::load_templates(live_system),
            desktop_extension_page: 0,
            desktop_key_row: None,
            desktop_key_submenu: false,
            icon_cache,
            pending_popup: None,
            popup_mode: BgPopupMode::None,
            rename_buf: InlineStr::new(),
            launcher_name: InlineStr::new(),
            launcher_cmd: InlineStr::new(),
            launcher_focus_cmd: false,
            drag_start: None,
            drag_icon: None,
            clipboard: [InlineStr::new(); 16],
            clipboard_len: 0,
            clipboard_cut: false,
            last_click_slot: None,
            last_action: None,
            live_system,
        }
    }

    fn ensure_wallpaper_cache(&mut self, w: u32, h: u32) {
        if self.rendered_size == Some((w, h)) && self.wallpaper_cache.is_some() {
            return;
        }
        self.wallpaper_cache = None;
        let src_png = if self.live_system {
            load_wallpaper_pixmap(
                self.cfg.wallpaper_png.as_str(),
                w,
                h,
                self.cfg.wallpaper_mode.as_str(),
            )
        } else {
            None
        };
        if let Some(png) = src_png {
            if png.width() == w && png.height() == h {
                self.wallpaper_cache =
                    Some(WallpaperCache::new(png, self.cfg.wallpaper_top.a == 255));
                self.rendered_size = Some((w, h));
                return;
            }
            let Some(mut cache) = Pixmap::new(w.max(1), h.max(1)) else {
                return;
            };
            cache.fill(self.cfg.wallpaper_top.to_tiny_skia());
            let pw = png.width().max(1) as f32;
            let ph = png.height().max(1) as f32;
            let cw = w as f32;
            let ch = h as f32;
            let (sx, sy, dx, dy) = match self.cfg.wallpaper_mode.as_str() {
                "stretch" => (cw / pw, ch / ph, 0.0, 0.0),
                "fit" => {
                    let s = (cw / pw).min(ch / ph);
                    (s, s, (cw - pw * s) * 0.5, (ch - ph * s) * 0.5)
                }
                "center" => (1.0, 1.0, (cw - pw) * 0.5, (ch - ph) * 0.5),
                _ => {
                    // "zoom" (cover)
                    let s = (cw / pw).max(ch / ph);
                    (s, s, (cw - pw * s) * 0.5, (ch - ph * s) * 0.5)
                }
            };
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            };
            let transform = Transform::from_scale(sx, sy).post_translate(dx, dy);
            cache.draw_pixmap(0, 0, png.as_ref(), &paint, transform, None);
            self.wallpaper_cache =
                Some(WallpaperCache::new(cache, self.cfg.wallpaper_top.a == 255));
            self.rendered_size = Some((w, h));
            return;
        }
        let Some(mut cache) = Pixmap::new(w.max(1), h.max(1)) else {
            return;
        };
        {
            let top = self.cfg.wallpaper_top;
            let bot = self.cfg.wallpaper_bottom;
            let denom = (h.saturating_sub(1)).max(1) as f32;
            let mut paint = tiny_skia::Paint::default();
            for y in 0..h {
                let t = y as f32 / denom;
                let lerp = |a: u8, b: u8| -> u8 {
                    (a as f32 + (b as f32 - a as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                paint.set_color(
                    ColorRgba::rgb(lerp(top.r, bot.r), lerp(top.g, bot.g), lerp(top.b, bot.b))
                        .to_tiny_skia(),
                );
                if let Some(rect) = tiny_skia::Rect::from_xywh(0.0, y as f32, w as f32, 1.0) {
                    cache.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
        }
        self.wallpaper_cache = Some(WallpaperCache::new(cache, self.cfg.wallpaper_top.a == 255));
        self.rendered_size = Some((w, h));
    }
}

impl LayerAppHandler for BgLayerApp {
    fn uses_window_material(&self) -> bool {
        false
    }

    fn popup_blur_rects(&self, width: u32, height: u32) -> Option<([UiRect; 2], usize)> {
        match self.popup_mode {
            BgPopupMode::DesktopMenu => Some(self.desktop_menu_blur_rects()),
            BgPopupMode::IconMenu(_) => Some((
                [
                    UiRect::new(0.0, 0.0, width as f32, height as f32).inset(5.0),
                    UiRect::new(0.0, 0.0, 0.0, 0.0),
                ],
                1,
            )),
            _ => None,
        }
    }
    fn on_tick(&mut self) -> bool {
        false
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.icon_cache.set_theme(cfg.icon_theme.as_str());
        let mut next_cfg = cfg.clone();
        if self.live_system
            && next_cfg.auto_accent_from_wallpaper
            && next_cfg.wallpaper_png != self.last_wallpaper_path
        {
            self.last_wallpaper_path = next_cfg.wallpaper_png;
            if core_ui::gtk_theme::resolve_wallpaper_theme(&mut next_cfg) {
                let _ = next_cfg.save();
                let _ = core_ui::sync::sync_desktop_appearance(&next_cfg);
            }
        } else {
            self.last_wallpaper_path = next_cfg.wallpaper_png;
        }
        self.cfg = next_cfg;
        self.wallpaper_cache = None;
        self.rendered_size = None;
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        let cw = canvas.width();
        let ch = canvas.height();
        let w = cw as f32;
        let h = ch as f32;

        self.ensure_wallpaper_cache(cw, ch);
        if let Some(ref cache) = self.wallpaper_cache {
            cache.draw(canvas);
        } else {
            canvas.clear(self.cfg.wallpaper_top);
        }

        if self.desktop_view.hidden {
            if input.secondary_just_released {
                self.open_desktop_menu(input.pointer_pos.0, input.pointer_pos.1, w, h);
            }
            return true;
        }

        if input.key_escape {
            self.pending_popup = Some(PopupCommand::Close);
            for (_, icon) in self.icons.iter_mut() {
                icon.selected = false;
            }
        }
        if input.mod_ctrl
            && (input.typed_text.as_str().contains('a') || input.typed_text.as_str().contains('A'))
        {
            for (_, icon) in self.icons.iter_mut() {
                icon.selected = true;
            }
        }
        if input.mod_ctrl
            && (input.typed_text.as_str().contains('c') || input.typed_text.as_str().contains('C'))
        {
            self.clipboard_len = 0;
            self.clipboard_cut = false;
            for (_, icon) in self.icons.iter() {
                if icon.selected && !icon.file_path.is_empty() && self.clipboard_len < 16 {
                    self.clipboard[self.clipboard_len] = icon.file_path;
                    self.clipboard_len += 1;
                }
            }
        }
        if input.mod_ctrl
            && (input.typed_text.as_str().contains('x') || input.typed_text.as_str().contains('X'))
        {
            self.clipboard_len = 0;
            self.clipboard_cut = true;
            for (_, icon) in self.icons.iter() {
                if icon.selected && !icon.file_path.is_empty() && self.clipboard_len < 16 {
                    self.clipboard[self.clipboard_len] = icon.file_path;
                    self.clipboard_len += 1;
                }
            }
        }
        if input.mod_ctrl
            && (input.typed_text.as_str().contains('v') || input.typed_text.as_str().contains('V'))
            && self.clipboard_len > 0
            && self.live_system
        {
            let base = desktop_dir_path();
            let _ = std::fs::create_dir_all(&base);
            for src_s in &self.clipboard[..self.clipboard_len] {
                let src = Path::new(src_s.as_str());
                if let Some(fname) = src.file_name() {
                    let dst = base.join(fname);
                    if self.clipboard_cut {
                        let _ = std::fs::rename(src, &dst);
                    } else {
                        let _ = copy_path_recursive(src, &dst);
                    }
                }
            }
            if self.clipboard_cut {
                self.clipboard_len = 0;
                self.clipboard_cut = false;
            }
            load_desktop_icons(&mut self.icons);
            apply_saved_positions(&mut self.icons);
        }
        if input.key_delete && self.live_system {
            let mut deleted = false;
            for (_, icon) in self.icons.iter() {
                if icon.selected
                    && !icon.file_path.is_empty()
                    && move_to_trash(Path::new(icon.file_path.as_str()))
                {
                    deleted = true;
                }
            }
            if deleted {
                load_desktop_icons(&mut self.icons);
                apply_saved_positions(&mut self.icons);
            }
        }
        if input.key_f2 {
            let target = self
                .icons
                .iter()
                .find(|(_, icon)| icon.selected && !icon.file_path.is_empty())
                .map(|(sid, icon)| (sid, icon.label));
            if let Some((sid, label)) = target {
                self.rename_buf = InlineStr::from_str_truncate(label.as_str());
                self.popup_mode = BgPopupMode::Rename(sid);
                self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                    anchor_rect: UiRect::new(120.0, 120.0, 1.0, 1.0),
                    width: 240,
                    height: 64,
                    gravity: PopupGravity::BottomRight,
                    grab: true,
                }));
            }
        }

        // Desktop icon grid (84x76 tiles with 36x36 XDG icon + label).
        let icon_size = self.desktop_view.size;
        let tile_w = icon_size + 48.0;
        let tile_h = icon_size + 40.0;
        let gap = 12.0;
        let mut ix = 16.0;
        let mut iy = 16.0;
        let mut clicked_slot: Option<SlotId> = None;
        let mut pressed_slot: Option<(SlotId, f32, f32)> = None;
        let mut right_clicked_slot: Option<SlotId> = None;
        let mut hit_any = false;

        // Compute rubber-band selection box if dragging on empty desktop.
        let drag_box = if let Some((sx, sy)) = self.drag_start {
            if input.pointer_pressed {
                if let Some((px, py)) = input.valid_pointer_pos() {
                    let x0 = sx.min(px);
                    let y0 = sy.min(py);
                    let x1 = sx.max(px);
                    let y1 = sy.max(py);
                    Some(UiRect::new(x0, y0, x1 - x0, y1 - y0))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Update dragged icon position if moving >= 6px from press point.
        let mut active_drag_move = false;
        let mut drag_moved_any = false;
        if let Some((dsid, psx, psy, ox, oy)) = self.drag_icon.filter(|_| !self.desktop_view.auto) {
            if let Some((px, py)) = input.valid_pointer_pos() {
                let dx = px - psx;
                let dy = py - psy;
                if dx.abs() > 6.0 || dy.abs() > 6.0 {
                    drag_moved_any = true;
                    if input.pointer_pressed {
                        active_drag_move = true;
                        if let Some(icon) = self.icons.get_mut(dsid) {
                            icon.pos = Some((
                                (ox + dx).clamp(8.0, (w - tile_w - 8.0).max(8.0)),
                                (oy + dy).clamp(8.0, (h - tile_h - 48.0).max(8.0)),
                            ));
                        }
                    }
                }
            }
        }

        for (sid, icon) in self.icons.iter_mut() {
            let (rx, ry) = if let Some((px, py)) = icon.pos {
                (px, py)
            } else {
                if iy + tile_h > h - 48.0 {
                    iy = 16.0;
                    ix += tile_w + gap;
                }
                if ix + tile_w > w - 16.0 {
                    break;
                }
                let out = (ix, iy);
                iy += tile_h + gap;
                out
            };
            let r = UiRect::new(rx, ry, tile_w, tile_h);
            let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered {
                hit_any = true;
                if input.pointer_just_pressed {
                    pressed_slot = Some((sid, rx, ry));
                }
                if input.pointer_just_released && !drag_moved_any {
                    clicked_slot = Some(sid);
                } else if input.secondary_just_released {
                    right_clicked_slot = Some(sid);
                }
            }
            if let Some(dbox) = drag_box {
                let intersects = r.x < dbox.x + dbox.w
                    && r.x + r.w > dbox.x
                    && r.y < dbox.y + dbox.h
                    && r.y + r.h > dbox.y;
                icon.selected = intersects;
            }

            let is_drop_folder = active_drag_move
                && hovered
                && self.drag_icon.is_some_and(|(dsid, _, _, _, _)| dsid != sid)
                && icon.is_path_open
                && Path::new(icon.cmd.as_str()).is_dir();
            if is_drop_folder || icon.selected || hovered {
                let bg = if is_drop_folder {
                    ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 145)
                } else if icon.selected {
                    ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 110)
                } else {
                    ColorRgba::rgba(theme.bg_hover.r, theme.bg_hover.g, theme.bg_hover.b, 90)
                };
                let border = if is_drop_folder || icon.selected {
                    theme.accent
                } else {
                    theme.border
                };
                RectWidget::bordered(r, bg, border).draw(canvas, theme);
            }

            let icon_r = UiRect::new(
                r.x + (tile_w - icon_size) * 0.5,
                r.y + 6.0,
                icon_size,
                icon_size,
            );
            let icon_name = icon.icon.as_str();
            let icon_color = ColorRgba::rgb(0xF8, 0xFA, 0xFC);
            if !self
                .icon_cache
                .draw_icon(canvas, icon_name, icon_r, icon_color)
            {
                let fallback = match icon_name {
                    "rx-terminal" | "kitty" => "utilities-terminal",
                    "rx-settings" => "preferences-desktop-display",
                    _ => "text-x-generic",
                };
                self.icon_cache
                    .draw_icon(canvas, fallback, icon_r, icon_color);
            }
            if icon.is_shortcut {
                canvas.draw_shortcut_badge(icon_r);
            }

            let lbl_r = UiRect::new(r.x + 2.0, r.y + icon_size + 10.0, tile_w - 4.0, 26.0);
            canvas.draw_text_aligned(
                text,
                icon.label.as_str(),
                lbl_r,
                ColorRgba::rgb(0xF8, 0xFA, 0xFC),
                (theme.font_size - 1.5).max(10.0),
                theme.line_height,
                TextAlign::Center,
            );
        }

        if let Some(dbox) = drag_box {
            RectWidget::bordered(
                dbox,
                ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 45),
                theme.accent,
            )
            .draw(canvas, theme);
        }

        if let Some((psid, ox, oy)) = pressed_slot {
            if let Some((px, py)) = input.valid_pointer_pos() {
                self.drag_icon = Some((psid, px, py, ox, oy));
            }
        } else if input.pointer_just_pressed && !hit_any {
            if let Some(pos) = input.valid_pointer_pos() {
                self.drag_start = Some(pos);
            }
            if !input.mod_ctrl {
                for (_, icon) in self.icons.iter_mut() {
                    icon.selected = false;
                }
            }
        }
        if !input.pointer_pressed {
            if let Some((dsid, psx, psy, ox, oy)) =
                self.drag_icon.filter(|_| !self.desktop_view.auto)
            {
                let moved = input
                    .valid_pointer_pos()
                    .is_some_and(|(px, py)| (px - psx).abs() > 6.0 || (py - psy).abs() > 6.0);
                if moved {
                    let mut dropped_on_folder: Option<InlineStr<128>> = None;
                    let mut g_ix = 16.0_f32;
                    let mut g_iy = 16.0_f32;
                    for (sid, icon) in self.icons.iter() {
                        let (rx, ry) = if let Some((px, py)) = icon.pos {
                            (px, py)
                        } else {
                            if g_iy + tile_h > h - 48.0 {
                                g_iy = 16.0;
                                g_ix += tile_w + gap;
                            }
                            let out = (g_ix, g_iy);
                            g_iy += tile_h + gap;
                            out
                        };
                        if sid != dsid {
                            let tr = UiRect::new(rx, ry, tile_w, tile_h);
                            if tr.contains(input.pointer_pos.0, input.pointer_pos.1)
                                && icon.is_path_open
                                && Path::new(icon.cmd.as_str()).is_dir()
                            {
                                dropped_on_folder = Some(icon.cmd);
                                break;
                            }
                        }
                    }
                    let src_has_file = self
                        .icons
                        .get(dsid)
                        .is_some_and(|i| !i.file_path.is_empty());
                    if let (Some(dest_dir), true) =
                        (dropped_on_folder, src_has_file && self.live_system)
                    {
                        if let Some(icon) = self.icons.get_mut(dsid) {
                            icon.pos = Some((ox, oy));
                        }
                        let dragged_fp = self
                            .icons
                            .get(dsid)
                            .map(|i| i.file_path)
                            .unwrap_or_default();
                        for (_, icon) in self.icons.iter() {
                            if (icon.selected || icon.file_path == dragged_fp)
                                && !icon.file_path.is_empty()
                            {
                                let src = Path::new(icon.file_path.as_str());
                                if let Some(fname) = src.file_name() {
                                    let _ = std::fs::rename(
                                        src,
                                        Path::new(dest_dir.as_str()).join(fname),
                                    );
                                }
                            }
                        }
                        load_desktop_icons(&mut self.icons);
                        apply_saved_positions(&mut self.icons);
                    } else if self.live_system {
                        if self.desktop_view.align {
                            for (_, icon) in self.icons.iter_mut() {
                                if let Some((x, y)) = icon.pos {
                                    icon.pos = Some((
                                        16.0 + ((x - 16.0) / (tile_w + gap)).round()
                                            * (tile_w + gap),
                                        16.0 + ((y - 16.0) / (tile_h + gap)).round()
                                            * (tile_h + gap),
                                    ));
                                }
                            }
                        }
                        save_desktop_positions(&self.icons);
                    }
                }
            }
            self.drag_start = None;
            self.drag_icon = None;
        }

        if let Some(sid) = clicked_slot {
            if input.mod_ctrl {
                if let Some(icon) = self.icons.get_mut(sid) {
                    icon.selected = !icon.selected;
                }
                self.last_click_slot = None;
            } else {
                let is_double = self.last_click_slot.is_some_and(|(prev, t)| {
                    prev == sid && t.elapsed() < Duration::from_millis(450)
                });
                for (id, icon) in self.icons.iter_mut() {
                    icon.selected = id == sid;
                }
                if is_double {
                    if let Some(icon) = self.icons.get(sid) {
                        self.last_action = Some(InlineStr::from_str_truncate(icon.cmd.as_str()));
                        spawn_desktop_cmd(icon.cmd.as_str(), icon.is_path_open, self.live_system);
                    }
                    self.last_click_slot = None;
                } else {
                    self.last_click_slot = Some((sid, std::time::Instant::now()));
                }
            }
        }

        if input.key_enter {
            for (_, icon) in self.icons.iter() {
                if icon.selected {
                    self.last_action = Some(InlineStr::from_str_truncate(icon.cmd.as_str()));
                    spawn_desktop_cmd(icon.cmd.as_str(), icon.is_path_open, self.live_system);
                }
            }
        }

        if let Some(sid) = right_clicked_slot {
            if !self.icons.get(sid).is_some_and(|i| i.selected) {
                for (id, icon) in self.icons.iter_mut() {
                    icon.selected = id == sid;
                }
            }
            let is_desktop = self
                .icons
                .get(sid)
                .is_some_and(|i| i.is_shortcut || i.file_path.as_str().ends_with(".desktop"));
            self.popup_mode = BgPopupMode::IconMenu(sid);
            self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                anchor_rect: UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                width: if is_desktop { 280 } else { 212 },
                height: if is_desktop { 340 } else { 248 },
                gravity: PopupGravity::BottomRight,
                grab: true,
            }));
        } else if input.secondary_just_released {
            self.open_desktop_menu(input.pointer_pos.0, input.pointer_pos.1, w, h);
        }

        true
    }

    fn take_popup_command(&mut self) -> Option<PopupCommand> {
        self.pending_popup.take()
    }

    fn on_popup_closed(&mut self) {
        self.popup_mode = BgPopupMode::None;
    }

    fn popup_frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let full = UiRect::new(0.0, 0.0, canvas.width() as f32, canvas.height() as f32);
        match self.popup_mode {
            BgPopupMode::None => false,
            BgPopupMode::DesktopMenu => {
                let has_clip = self.clipboard_len > 0;
                let Some(idx) = self.desktop_menu(canvas, text, input, theme) else {
                    return true;
                };
                {
                    match idx {
                        0 if self.live_system => {
                            let base = desktop_dir_path();
                            let _ = std::fs::create_dir_all(&base);
                            let mut target = base.join("Nueva carpeta");
                            let mut n = 2usize;
                            while target.exists() {
                                target = base.join(format!("Nueva carpeta ({n})"));
                                n += 1;
                            }
                            let _ = std::fs::create_dir_all(target);
                            load_desktop_icons(&mut self.icons);
                        }
                        1 if self.live_system => {
                            let base = desktop_dir_path();
                            let _ = std::fs::create_dir_all(&base);
                            let mut target = base.join("nuevo.txt");
                            let mut n = 2usize;
                            while target.exists() {
                                target = base.join(format!("nuevo_{n}.txt"));
                                n += 1;
                            }
                            let _ = std::fs::write(target, "");
                            load_desktop_icons(&mut self.icons);
                        }
                        2 => {
                            self.launcher_name = InlineStr::from_str_truncate("Mi App");
                            self.launcher_cmd = InlineStr::new();
                            self.launcher_focus_cmd = false;
                            self.popup_mode = BgPopupMode::CreateLauncher;
                            self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                                anchor_rect: UiRect::new(140.0, 140.0, 1.0, 1.0),
                                width: 280,
                                height: 148,
                                gravity: PopupGravity::BottomRight,
                                grab: true,
                            }));
                            return false;
                        }
                        4 if has_clip && self.live_system => {
                            let base = desktop_dir_path();
                            let _ = std::fs::create_dir_all(&base);
                            for src_s in &self.clipboard[..self.clipboard_len] {
                                let src = Path::new(src_s.as_str());
                                if let Some(fname) = src.file_name() {
                                    let dst = base.join(fname);
                                    if self.clipboard_cut {
                                        let _ = std::fs::rename(src, &dst);
                                    } else {
                                        let _ = copy_path_recursive(src, &dst);
                                    }
                                }
                            }
                            if self.clipboard_cut {
                                self.clipboard_len = 0;
                                self.clipboard_cut = false;
                            }
                            load_desktop_icons(&mut self.icons);
                        }
                        5 => {
                            for (_, icon) in self.icons.iter_mut() {
                                icon.selected = true;
                            }
                        }
                        6 => {
                            self.sort_desktop(0);
                        }
                        7 => {
                            for (_, icon) in self.icons.iter_mut() {
                                icon.pos = None;
                            }
                            if self.live_system {
                                if let Some(p) = positions_file_path() {
                                    let _ = std::fs::remove_file(p);
                                }
                            }
                        }
                        9 => {
                            let term = if self.cfg.terminal_cmd.is_empty() {
                                "rx-terminal"
                            } else {
                                self.cfg.terminal_cmd.as_str()
                            };
                            self.last_action = Some(InlineStr::from_str_truncate(term));
                            spawn_desktop_cmd(term, false, self.live_system);
                        }
                        10 => {
                            self.last_action = Some(InlineStr::from_str_truncate("rx-fm"));
                            spawn_desktop_cmd("rx-fm", false, self.live_system);
                        }
                        11 if self.live_system => load_desktop_icons(&mut self.icons),
                        13 => {
                            self.last_action = Some(InlineStr::from_str_truncate("rx-display"));
                            spawn_desktop_cmd("rx-display", false, self.live_system);
                        }
                        14 => {
                            self.last_action = Some(InlineStr::from_str_truncate("rx-settings"));
                            spawn_desktop_cmd("rx-settings", false, self.live_system);
                        }
                        15 => {
                            self.last_action = Some(InlineStr::from_str_truncate("rx-lock"));
                            if self.live_system {
                                let _ = core_ui::config::spawn_screen_locker();
                            }
                        }
                        _ => {}
                    }
                    self.popup_mode = BgPopupMode::None;
                    false
                }
            }
            BgPopupMode::IconMenu(sid) => {
                let has_file = self.icons.get(sid).is_some_and(|i| !i.file_path.is_empty());
                let is_desktop = self
                    .icons
                    .get(sid)
                    .is_some_and(|i| i.is_shortcut || i.file_path.as_str().ends_with(".desktop"));
                let open_icon = if self.icons.get(sid).is_some_and(|i| {
                    !i.file_path.is_empty() && Path::new(i.file_path.as_str()).is_dir()
                }) {
                    FluentIcon::Folder
                } else {
                    FluentIcon::LinkArrow
                };
                let std_items = [
                    ContextMenuItem::item("Abrir").with_icon(open_icon),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Cortar")
                        .with_icon(FluentIcon::Cut)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Copiar")
                        .with_icon(FluentIcon::Copy)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Renombrar...")
                        .with_icon(FluentIcon::Rename)
                        .with_enabled(has_file),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Mover a Papelera")
                        .with_icon(FluentIcon::Delete)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Eliminar")
                        .with_icon(FluentIcon::Delete)
                        .with_enabled(has_file),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Propiedades").with_icon(FluentIcon::PropertiesWrench),
                ];
                let desktop_items = [
                    ContextMenuItem::item("Abrir")
                        .with_icon(open_icon)
                        .with_hint("Intro"),
                    ContextMenuItem::item("Ejecutar como administrador")
                        .with_icon(FluentIcon::OptionsGear),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Cortar")
                        .with_icon(FluentIcon::Cut)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Copiar")
                        .with_icon(FluentIcon::Copy)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Renombrar...")
                        .with_icon(FluentIcon::Rename)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Copiar como ruta de acceso")
                        .with_icon(FluentIcon::LinkArrow)
                        .with_enabled(has_file),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Mover a Papelera")
                        .with_icon(FluentIcon::Delete)
                        .with_enabled(has_file),
                    ContextMenuItem::item("Eliminar")
                        .with_icon(FluentIcon::Delete)
                        .with_enabled(has_file),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Propiedades")
                        .with_icon(FluentIcon::PropertiesWrench)
                        .with_hint("Alt+Intro"),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Personalizar menú").with_icon(FluentIcon::OptionsGear),
                ];
                let items: &[ContextMenuItem<'_>] = if is_desktop {
                    &desktop_items
                } else {
                    &std_items
                };
                let res = PopupMenuWidget::new(full, items).show(canvas, text, input, theme);
                if let Some(idx) = res.activated_index {
                    let action = if is_desktop {
                        match idx {
                            0 => 0,
                            1 => 10,
                            3 => 2,
                            4 => 3,
                            5 => 4,
                            6 => 11,
                            8 => 6,
                            9 => 7,
                            11 => 9,
                            13 => 12,
                            _ => usize::MAX,
                        }
                    } else {
                        idx
                    };
                    match action {
                        0 => {
                            if let Some(icon) = self.icons.get(sid) {
                                self.last_action =
                                    Some(InlineStr::from_str_truncate(icon.cmd.as_str()));
                                spawn_desktop_cmd(
                                    icon.cmd.as_str(),
                                    icon.is_path_open,
                                    self.live_system,
                                );
                            }
                        }
                        10 => {
                            if let Some(icon) = self.icons.get(sid) {
                                self.last_action =
                                    Some(InlineStr::from_str_truncate("rx-sudo"));
                                if self.live_system {
                                    let mut cmd = core_ui::applet_command("rx-sudo");
                                    cmd.arg("--");
                                    if icon.is_path_open {
                                        cmd.arg(icon.cmd.as_str());
                                    } else if let Some(first) =
                                        icon.cmd.as_str().split_whitespace().next()
                                    {
                                        cmd.arg(first);
                                        for arg in icon.cmd.as_str().split_whitespace().skip(1) {
                                            cmd.arg(arg);
                                        }
                                    }
                                    let _ = cmd
                                        .stdin(Stdio::null())
                                        .stdout(Stdio::null())
                                        .stderr(Stdio::null())
                                        .spawn();
                                }
                            }
                        }
                        11 if has_file => {
                            if let Some(icon) = self.icons.get(sid) {
                                if self.live_system {
                                    let path_str = icon.file_path.as_str().to_string();
                                    std::thread::spawn(move || {
                                        use std::io::Write;
                                        if let Ok(mut child) = Command::new("wl-copy")
                                            .args(["--type", "text/plain;charset=utf-8"])
                                            .stdin(Stdio::piped())
                                            .stdout(Stdio::null())
                                            .stderr(Stdio::null())
                                            .spawn()
                                        {
                                            if let Some(mut stdin) = child.stdin.take() {
                                                let _ = stdin.write_all(path_str.as_bytes());
                                            }
                                            let _ = child.wait();
                                        }
                                    });
                                }
                            }
                        }
                        12 => {
                            self.last_action = Some(InlineStr::from_str_truncate("rx-settings"));
                            spawn_desktop_cmd(
                                "rx-settings --tab context-menu",
                                false,
                                self.live_system,
                            );
                        }
                        2 | 3 if has_file => {
                            self.clipboard_len = 0;
                            self.clipboard_cut = action == 2;
                            let target_fp =
                                self.icons.get(sid).map(|s| s.file_path).unwrap_or_default();
                            for (_, icon) in self.icons.iter() {
                                if (icon.selected || icon.file_path == target_fp)
                                    && !icon.file_path.is_empty()
                                    && self.clipboard_len < 16
                                {
                                    self.clipboard[self.clipboard_len] = icon.file_path;
                                    self.clipboard_len += 1;
                                }
                            }
                        }
                        4 if has_file => {
                            if let Some(icon) = self.icons.get(sid) {
                                self.rename_buf = InlineStr::from_str_truncate(icon.label.as_str());
                                self.popup_mode = BgPopupMode::Rename(sid);
                                self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                                    anchor_rect: UiRect::new(120.0, 120.0, 1.0, 1.0),
                                    width: 240,
                                    height: 64,
                                    gravity: PopupGravity::BottomRight,
                                    grab: true,
                                }));
                            }
                            return false;
                        }
                        6 if has_file && self.live_system => {
                            let target_fp =
                                self.icons.get(sid).map(|s| s.file_path).unwrap_or_default();
                            for (_, icon) in self.icons.iter() {
                                if (icon.selected || icon.file_path == target_fp)
                                    && !icon.file_path.is_empty()
                                {
                                    let _ = move_to_trash(Path::new(icon.file_path.as_str()));
                                }
                            }
                            load_desktop_icons(&mut self.icons);
                        }
                        7 if has_file && self.live_system => {
                            let target_fp =
                                self.icons.get(sid).map(|s| s.file_path).unwrap_or_default();
                            for (_, icon) in self.icons.iter() {
                                if (icon.selected || icon.file_path == target_fp)
                                    && !icon.file_path.is_empty()
                                {
                                    let p = Path::new(icon.file_path.as_str());
                                    if p.is_dir() {
                                        let _ = std::fs::remove_dir_all(p);
                                    } else {
                                        let _ = std::fs::remove_file(p);
                                    }
                                }
                            }
                            load_desktop_icons(&mut self.icons);
                        }
                        9 => {
                            self.popup_mode = BgPopupMode::Properties(sid);
                            self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                                anchor_rect: UiRect::new(140.0, 140.0, 1.0, 1.0),
                                width: 280,
                                height: 124,
                                gravity: PopupGravity::BottomRight,
                                grab: true,
                            }));
                            return false;
                        }
                        _ => {}
                    }
                    self.popup_mode = BgPopupMode::None;
                    return false;
                }
                true
            }
            BgPopupMode::Properties(sid) => {
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                let inner = full.inset(10.0);
                let (r1, rest) = inner.split_top(22.0);
                let (r2, rest) = rest.split_top(22.0);
                let (r3, r4) = rest.split_top(22.0);
                if let Some(icon) = self.icons.get(sid) {
                    let name_s = CycleArena::alloc_fmt(
                        bump,
                        format_args!("Nombre: {}", icon.label.as_str()),
                    );
                    let path_str = if icon.file_path.is_empty() {
                        icon.cmd.as_str()
                    } else {
                        icon.file_path.as_str()
                    };
                    let path_s = CycleArena::alloc_fmt(bump, format_args!("Ruta: {path_str}"));
                    let meta_s = if !icon.file_path.is_empty() {
                        if let Ok(md) = std::fs::metadata(icon.file_path.as_str()) {
                            if md.is_dir() {
                                "Tipo: Carpeta".to_string()
                            } else {
                                format!("Tamaño: {} bytes", md.len())
                            }
                        } else {
                            "Tipo: Acceso".to_string()
                        }
                    } else {
                        "Tipo: Acceso del sistema".to_string()
                    };
                    canvas.draw_text(text, name_s, r1, theme.text_primary, theme.font_size);
                    canvas.draw_text(
                        text,
                        path_s,
                        r2,
                        theme.text_secondary,
                        theme.font_size - 1.5,
                    );
                    canvas.draw_text(
                        text,
                        &meta_s,
                        r3,
                        theme.text_secondary,
                        theme.font_size - 1.5,
                    );
                }
                if ButtonWidget::new(
                    UiRect::new(r4.x + r4.w - 76.0, r4.y + 4.0, 76.0, 26.0),
                    "Cerrar",
                )
                .show(canvas, text, input, theme)
                .clicked
                {
                    self.popup_mode = BgPopupMode::None;
                    return false;
                }
                true
            }
            BgPopupMode::CreateLauncher => {
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                let inner = full.inset(10.0);
                let (lbl1, rest) = inner.split_top(18.0);
                let (inp1, rest) = rest.split_top(28.0);
                let (_, rest) = rest.split_top(6.0);
                let (lbl2, rest) = rest.split_top(18.0);
                let (inp2, rest) = rest.split_top(28.0);
                if input.key_tab {
                    self.launcher_focus_cmd = !self.launcher_focus_cmd;
                }
                if inp1.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.pointer_just_pressed
                {
                    self.launcher_focus_cmd = false;
                } else if inp2.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.pointer_just_pressed
                {
                    self.launcher_focus_cmd = true;
                }
                canvas.draw_text(
                    text,
                    "Nombre:",
                    lbl1,
                    theme.text_primary,
                    theme.font_size - 1.0,
                );
                let r1 = TextInputWidget {
                    rect: inp1,
                    placeholder: "Nombre...",
                    password_mode: false,
                    focused: !self.launcher_focus_cmd,
                }
                .show(canvas, text, input, theme, bump, &mut self.launcher_name);
                canvas.draw_text(
                    text,
                    "Comando:",
                    lbl2,
                    theme.text_primary,
                    theme.font_size - 1.0,
                );
                let r2 = TextInputWidget {
                    rect: inp2,
                    placeholder: "ej. rx-terminal",
                    password_mode: false,
                    focused: self.launcher_focus_cmd,
                }
                .show(canvas, text, input, theme, bump, &mut self.launcher_cmd);
                let create_clicked = ButtonWidget::new(
                    UiRect::new(rest.x + rest.w - 84.0, rest.y + 6.0, 84.0, 24.0),
                    "Crear",
                )
                .show(canvas, text, input, theme)
                .clicked;
                if r1.submitted || r2.submitted || create_clicked {
                    let name = self.launcher_name.as_str().trim();
                    let cmd = self.launcher_cmd.as_str().trim();
                    if !name.is_empty() && !cmd.is_empty() && self.live_system {
                        let base = desktop_dir_path();
                        let _ = std::fs::create_dir_all(&base);
                        let safe_name: String = name
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                            .collect();
                        let target = base.join(format!("{safe_name}.desktop"));
                        let body = format!(
                            "[Desktop Entry]\nType=Application\nName={name}\nExec={cmd}\nIcon=application-x-executable\n"
                        );
                        let _ = std::fs::write(target, body);
                        load_desktop_icons(&mut self.icons);
                    }
                    self.popup_mode = BgPopupMode::None;
                    return false;
                }
                true
            }
            BgPopupMode::Rename(sid) => {
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                let inner = full.inset(8.0);
                let (lbl_r, inp_r) = inner.split_top(18.0);
                canvas.draw_text(
                    text,
                    "Renombrar:",
                    lbl_r,
                    theme.text_primary,
                    theme.font_size - 1.0,
                );
                let inp_res = TextInputWidget {
                    rect: inp_r,
                    placeholder: "Nombre...",
                    password_mode: false,
                    focused: true,
                }
                .show(canvas, text, input, theme, bump, &mut self.rename_buf);
                if inp_res.submitted {
                    let new_name = self.rename_buf.as_str().trim();
                    if !new_name.is_empty() && !new_name.contains('/') && self.live_system {
                        if let Some(icon) = self.icons.get(sid) {
                            let src = Path::new(icon.file_path.as_str());
                            if let Some(parent) = src.parent() {
                                let _ = std::fs::rename(src, parent.join(new_name));
                                load_desktop_icons(&mut self.icons);
                            }
                        }
                    }
                    self.popup_mode = BgPopupMode::None;
                    return false;
                }
                true
            }
        }
    }

    fn on_dnd_drop(&mut self, drop: DropEvent) {
        if !self.live_system || self.desktop_view.hidden || drop.paths.is_empty() {
            return;
        }
        let mut dest_dir = desktop_dir_path();
        let _ = std::fs::create_dir_all(&dest_dir);
        for (_, icon) in self.icons.iter() {
            let Some((ix, iy)) = icon.pos else { continue };
            let r = UiRect::new(ix, iy, 88.0, 88.0);
            if r.contains(drop.x, drop.y) && !icon.file_path.is_empty() {
                let p = Path::new(icon.file_path.as_str());
                if p.is_dir() {
                    dest_dir = p.to_path_buf();
                    break;
                }
            }
        }
        for src in drop.paths {
            if core_ui::applications::installed_launcher(&src) {
                if let Some(name) = src.file_name() {
                    let shortcut = dest_dir.join(name);
                    if let Err(err) = std::os::unix::fs::symlink(&src, shortcut) {
                        if err.kind() != std::io::ErrorKind::AlreadyExists {
                            eprintln!("rx-bg: error al crear acceso directo: {err}");
                        }
                    }
                }
                continue;
            }
            if src == dest_dir || dest_dir.starts_with(&src) {
                continue;
            }
            let Some(fname) = src.file_name() else {
                continue;
            };
            let dst = dest_dir.join(fname);
            if src == dst {
                continue;
            }
            if drop.is_move {
                if std::fs::rename(&src, &dst).is_err()
                    && Command::new("cp")
                        .arg("-a")
                        .arg(&src)
                        .arg(&dst)
                        .status()
                        .is_ok_and(|s| s.success())
                {
                    let _ = if src.is_dir() {
                        std::fs::remove_dir_all(&src)
                    } else {
                        std::fs::remove_file(&src)
                    };
                }
            } else {
                let _ = Command::new("cp").arg("-a").arg(&src).arg(&dst).status();
            }
        }
        load_desktop_icons(&mut self.icons);
        apply_saved_positions(&mut self.icons);
    }
}

fn audit_100_frames_zero_growth() {
    let cfg = ArenaConfig::default();
    let mut app = BgLayerApp::new(cfg.clone(), false);
    let _ = app.icons.insert(DesktopIconSlot {
        label: InlineStr::from_str_truncate("Terminal"),
        cmd: InlineStr::from_str_truncate("rx-terminal"),
        icon: InlineStr::from_str_truncate("rx-terminal"),
        file_path: InlineStr::new(),
        is_path_open: false,
        is_shortcut: false,
        selected: false,
        pos: None,
    });
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(640, 360).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    let cfg = ArenaConfig::default();
    let mut app = BgLayerApp::new(cfg.clone(), false);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(320, 180).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    assert_eq!(app.rendered_size, Some((320, 180)));
    let top_px = canvas.pixmap().pixel(0, 0).unwrap();
    let bot_px = canvas.pixmap().pixel(0, 179).unwrap();
    assert_eq!(top_px.red(), cfg.wallpaper_top.r);
    assert_eq!(bot_px.blue(), cfg.wallpaper_bottom.b);
    println!("rx-bg self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let cfg = ArenaConfig::load_or_default();
    let layer_cfg = LayerSurfaceConfig {
        namespace: "rx-bg",
        layer: Layer::Background,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        width: 1920,
        height: 1080,
        exclusive_zone: -1,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        margin: (0, 0, 0, 0),
        tick_interval: Duration::from_secs(3600),
    };

    if let Err(err) = run_layer_app(layer_cfg, BgLayerApp::new(cfg, true)) {
        eprintln!("rx-bg: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_wallpaper_preserves_pixels_after_repeated_redraws() {
        let mut wallpaper = Pixmap::new(256, 128).unwrap();
        wallpaper.fill(ColorRgba::rgb(12, 34, 56).to_tiny_skia());
        wallpaper.fill_rect(
            tiny_skia::Rect::from_xywh(0.0, 0.0, 128.0, 64.0).unwrap(),
            &{
                let mut paint = tiny_skia::Paint::default();
                paint.set_color(ColorRgba::rgb(78, 90, 123).to_tiny_skia());
                paint
            },
            Transform::identity(),
            None,
        );
        let original = wallpaper.clone();
        let cache = WallpaperCache::new(wallpaper, true);
        let WallpaperCache::OpaqueRgb(ref bytes) = cache else {
            panic!("opaque wallpaper should use the packed cache");
        };
        assert_eq!(bytes.len(), 256 * 128 * 3);

        let mut canvas = SurfaceCanvas::new(256, 128).unwrap();
        for _ in 0..2 {
            canvas.clear(ColorRgba::rgb(255, 255, 255));
            cache.draw(&mut canvas);
            assert_eq!(canvas.pixmap().data(), original.data());
        }
    }

    #[test]
    fn renders_vertical_gradient_and_caches_size() {
        let cfg = ArenaConfig::default();
        let mut app = BgLayerApp::new(cfg.clone(), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(100, 100).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();

        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
        assert_eq!(app.rendered_size, Some((100, 100)));
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
        let top = canvas.pixmap().pixel(10, 0).unwrap();
        let bot = canvas.pixmap().pixel(10, 99).unwrap();
        assert_eq!(top.red(), cfg.wallpaper_top.r);
        assert_eq!(bot.red(), cfg.wallpaper_bottom.r);
    }

    #[test]
    fn right_click_opens_context_menu_and_launches_action() {
        let cfg = ArenaConfig::default();
        let mut app = BgLayerApp::new(cfg.clone(), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(640, 360).unwrap();
        let mut text = TextEngine::new();

        let mut rc = InputState::new();
        rc.pointer_pos = (300.0, 120.0);
        rc.secondary_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &rc, &cfg.theme, bump)));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));

        // Terminal stays available in the desktop menu below the visibility toggle.
        let mut pop_canvas = SurfaceCanvas::new(600, 450).unwrap();
        let mut click = InputState::new();
        click.pointer_pos = (50.0, 365.0);
        click.pointer_just_released = true;
        let keep_open = arena
            .scope(|bump| app.popup_frame(&mut pop_canvas, &mut text, &click, &cfg.theme, bump));
        assert!(!keep_open);
        assert_eq!(
            app.last_action.as_ref().map(|s| s.as_str()),
            Some("rx-terminal")
        );
    }

    #[test]
    fn hidden_desktop_has_no_icon_hit_targets_and_can_restore_from_menu() {
        let cfg = ArenaConfig::default();
        let mut app = BgLayerApp::new(cfg.clone(), false);
        let _ = app.icons.insert(DesktopIconSlot {
            label: InlineStr::from_str_truncate("Terminal"),
            cmd: InlineStr::from_str_truncate("rx-terminal"),
            icon: InlineStr::from_str_truncate("rx-terminal"),
            file_path: InlineStr::new(),
            is_path_open: false,
            is_shortcut: false,
            selected: true,
            pos: None,
        });
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let mut popup = SurfaceCanvas::new(640, 450).unwrap();
        let mut toggle = InputState::new();
        toggle.pointer_pos = (80.0, 280.0);
        toggle.pointer_just_released = true;
        app.popup_mode = BgPopupMode::DesktopMenu;
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &toggle, &cfg.theme, b)));
        assert!(app.desktop_view.hidden);
        assert!(app.icons.iter().all(|(_, icon)| !icon.selected));
        let mut desktop = SurfaceCanvas::new(640, 450).unwrap();
        let mut input = InputState::new();
        input.pointer_pos = (40.0, 40.0);
        input.pointer_just_released = true;
        input.key_enter = true;
        arena.scope(|b| app.frame(&mut desktop, &mut text, &input, &cfg.theme, b));
        assert!(app.last_action.is_none());
        assert_eq!(app.icons.len(), 1);
        input.secondary_just_released = true;
        arena.scope(|b| app.frame(&mut desktop, &mut text, &input, &cfg.theme, b));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &toggle, &cfg.theme, b)));
        assert!(!app.desktop_view.hidden);
    }

    #[test]
    fn desktop_submenus_open_on_hover_and_change_icon_size() {
        let cfg = ArenaConfig::default();
        let mut app = BgLayerApp::new(cfg.clone(), false);
        app.popup_mode = BgPopupMode::DesktopMenu;
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let mut canvas = SurfaceCanvas::new(640, 450).unwrap();
        let mut input = InputState::new();
        input.pointer_pos = (50.0, 25.0);
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        assert_eq!(app.desktop_submenu, 1);
        input.pointer_pos = (320.0, 25.0);
        input.pointer_just_released = true;
        assert!(!arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        assert_eq!(app.desktop_view.size, 48.0);
    }

    #[test]
    fn desktop_menu_keyboard_opens_submenu_and_activates_item() {
        let cfg = ArenaConfig::default();
        let mut app = BgLayerApp::new(cfg.clone(), false);
        app.popup_mode = BgPopupMode::DesktopMenu;
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let mut canvas = SurfaceCanvas::new(640, 450).unwrap();
        let mut input = InputState::new();
        input.key_down = true;
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        input.key_down = false;
        input.key_right = true;
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        assert!(app.desktop_key_submenu);
        input.key_right = false;
        input.key_down = true;
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        input.key_down = false;
        input.key_enter = true;
        assert!(!arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &cfg.theme, b)));
        assert_eq!(app.desktop_view.size, 48.0);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }

    #[test]
    fn file_path_classification_avoids_chatgpt_hijack() {
        assert_eq!(
            classify_path(Path::new("/home/demo/Desktop/documento-ejemplo.docx")),
            FileLaunchKind::Office
        );
        assert_eq!(
            classify_path(Path::new("/home/demo/Desktop/Manual.pdf")),
            FileLaunchKind::Browser
        );
        assert_eq!(
            classify_path(Path::new("/home/demo/Desktop/INFORME")),
            FileLaunchKind::TextEditor
        );
        assert_eq!(
            classify_path(Path::new("/home/demo/Desktop/notas.md")),
            FileLaunchKind::TextEditor
        );
    }

    #[test]
    fn trash_deletion_date_formats_iso8601_local() {
        let tz = LocalTimezone::fixed_offset(-3 * 3600);
        // 2026-11-18T19:00:00-03:00 == 2026-11-18T22:00:00Z
        let formatted = format_trash_deletion_date(&tz, 1_795_039_200);
        assert_eq!(formatted.as_str(), "2026-11-18T19:00:00");
    }
}
