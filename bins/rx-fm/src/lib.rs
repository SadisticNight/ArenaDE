#![forbid(unsafe_code)]

//! Windows 11-inspired Wayland file explorer (`rx-fm`) for ArenaDE.

mod chrome;
mod content;
mod context_menu;
mod directory;
mod extras;
mod flyouts;
mod folder_options;
mod fs_ops;
mod location;
mod model;
mod panes;
mod sidebar;
mod theme_win11;
mod udisks;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_xdg_app_csd, ArenaConfig, CursorIcon, DragRequest, DropEvent, IconCache, InputState,
    RectWidget, ResizeEdge, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect, WakeHandle,
    WindowCommand, XdgAppHandler, XdgWindowConfig,
};

use crate::chrome::{hit_test_resize_edge, PICKER_BAR_H, STATUS_BAR_H, TOP_CHROME_H};
use crate::directory::Directory;
use crate::extras::{
    rebuild_tree_this_pc, spawn_bg_copy_or_move, ActiveBgOp, PreviewCache, ThumbCache, TreeNodeSlot,
};
use crate::fs_ops::{
    add_gtk_bookmark, home_dir, icon_name_for_entry, inspect_properties,
    load_places_and_bookmarks_for, move_path, move_to_trash, read_pcmanfm_show_hidden,
    trash_files_dir, unique_dest_path, BookmarkSlot, FileProperties,
};
use crate::model::{
    ActiveModal, BookmarkDragState, ClipboardOp, DirEntrySlot, DragBadge, DragState, DropTarget,
    DropZoneSlot, FileTypeFilter, FlyoutState, FmOptions, GalleryItem, GroupBy, HomeTab,
    InlineRenameState, Location, RecentEntry, RightPaneMode, SortKey, TabState, UndoAction,
    ViewMode, VolumeInfo, MAX_DROP_ZONES, MAX_TABS,
};
use crate::panes::RIGHT_PANE_W;
use crate::theme_win11::{draw_pixmap_clipped, FmPalette};
use crate::udisks::{query_udisks2_devices, UDisksDevice};

const FILE_CLIPBOARD_MIME: &str = "x-special/gnome-copied-files";

fn publish_file_clipboard(op: &ClipboardOp) -> std::io::Result<()> {
    let (verb, paths) = match op {
        ClipboardOp::Copy(paths) => ("copy", paths),
        ClipboardOp::Cut(paths) => ("cut", paths),
    };
    let uris = core_ui::paths_to_uri_list(paths.iter().filter_map(|path| path.to_str()));
    let mut child = Command::new("wl-copy")
        .args(["--type", FILE_CLIPBOARD_MIME])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("wl-copy stdin is piped");
    let written = writeln!(stdin, "{verb}").and_then(|()| stdin.write_all(uris.as_bytes()));
    drop(stdin);
    let status = child.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("wl-copy failed"))
    }
}

fn read_file_clipboard() -> Option<ClipboardOp> {
    for mime in [FILE_CLIPBOARD_MIME, "text/uri-list"] {
        let out = Command::new("wl-paste")
            .args(["--no-newline", "--type", mime])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            continue;
        }
        let text = std::str::from_utf8(&out.stdout).ok()?;
        let (cut, uris) = if mime == FILE_CLIPBOARD_MIME {
            let (verb, uris) = text.split_once('\n')?;
            match verb.trim_end() {
                "cut" => (true, uris),
                "copy" => (false, uris),
                _ => return None,
            }
        } else {
            (false, text)
        };
        let mut paths = core_ui::parse_uri_list(uris);
        paths.retain(|path| path.is_absolute());
        if !paths.is_empty() {
            return Some(if cut {
                ClipboardOp::Cut(paths)
            } else {
                ClipboardOp::Copy(paths)
            });
        }
    }
    None
}

pub(crate) fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let n = needle.trim();
    if n.is_empty() {
        return true;
    }
    let h_bytes = haystack.as_bytes();
    let n_bytes = n.as_bytes();
    if n_bytes.len() > h_bytes.len() {
        return false;
    }
    h_bytes
        .windows(n_bytes.len())
        .any(|w| w.eq_ignore_ascii_case(n_bytes))
}

pub(crate) fn is_pickable_wallpaper_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
    )
}

pub(crate) fn open_file_path(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("deb"))
        {
            let _ = Command::new("rx-install").arg(&path).spawn();
            return;
        }
        if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
            if let Some(args) = core_ui::applications::desktop_file_exec(&path) {
                if let Some((bin, rest)) = args.split_first() {
                    let _ = Command::new(bin)
                        .args(rest)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                    return;
                }
            }
        }
        if core_ui::applications::open_office_document(&path) {
            return;
        }
        let _ = Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

pub(crate) const VIEW_SHORTCUTS: [&str; 8] = [
    "Ctrl+Mayús+1",
    "Ctrl+Mayús+2",
    "Ctrl+Mayús+3",
    "Ctrl+Mayús+4",
    "Ctrl+Mayús+5",
    "Ctrl+Mayús+6",
    "Ctrl+Mayús+7",
    "Ctrl+Mayús+8",
];

fn view_shortcut_index(input: &InputState) -> Option<usize> {
    input
        .captured_shortcut
        .as_str()
        .strip_prefix("Control+Shift+")?;
    // Wayland uses evdev codes 2 through 9 for the physical 1 through 8 keys.
    // The translated symbol is layout-dependent when Shift is held.
    match input.captured_key_code? {
        code @ 2..=9 => Some((code - 2) as usize),
        _ => None,
    }
}

type FileWork = Box<dyn FnOnce() + Send>;
type FileWorker = std::sync::mpsc::Sender<FileWork>;

fn start_file_worker() -> FileWorker {
    let (tx, rx) = std::sync::mpsc::channel::<FileWork>();
    std::thread::spawn(move || {
        while let Ok(work) = rx.recv() {
            work();
        }
    });
    tx
}

enum FileJobResult {
    Created {
        dir: PathBuf,
        is_dir: bool,
        result: Result<PathBuf, String>,
    },
    Pasted {
        dir: PathBuf,
        outcome: PasteOutcome,
    },
    Trashed {
        dir: PathBuf,
        count: usize,
    },
    Undone,
    Archive {
        result: Result<Option<PathBuf>, String>,
    },
}

enum PasteOutcome {
    Empty,
    BackgroundCopy(Vec<PathBuf>),
    Finished {
        undo: Option<UndoAction>,
        local_cut: Option<(Option<ClipboardOp>, Option<ClipboardOp>)>,
        status: InlineStr<96>,
    },
}

fn paste_from_clipboard(dst: &Path, local: Option<ClipboardOp>, live: bool) -> PasteOutcome {
    let from_local = local.is_some();
    let Some(op) = local.or_else(|| live.then(read_file_clipboard).flatten()) else {
        return PasteOutcome::Empty;
    };
    let mut error = None;
    let mut undo = None;
    let mut local_cut = None;
    let status = match op {
        ClipboardOp::Copy(sources) => {
            if live && sources.len() > 2 {
                return PasteOutcome::BackgroundCopy(sources);
            }
            let mut created = Vec::new();
            for src in sources {
                match fs_ops::paste_path(&src, dst, false) {
                    Ok(path) => created.push(path),
                    Err(message) => error = Some(message),
                }
            }
            if !created.is_empty() {
                undo = Some(UndoAction::Copy(created));
            }
            "Elementos pegados"
        }
        ClipboardOp::Cut(sources) => {
            let original = ClipboardOp::Cut(sources.clone());
            let mut moved = Vec::new();
            let mut remaining = Vec::new();
            for src in sources {
                match fs_ops::paste_path(&src, dst, true) {
                    Ok(path) if src != path => moved.push((src, path)),
                    Ok(_) => {}
                    Err(message) => {
                        remaining.push(src);
                        error = Some(message);
                    }
                }
            }
            if !moved.is_empty() {
                undo = Some(UndoAction::Move(moved));
            }
            let remaining = (!remaining.is_empty()).then_some(ClipboardOp::Cut(remaining));
            if from_local {
                local_cut = Some((Some(original), remaining));
            } else if Some(original) == read_file_clipboard() {
                if let Some(ref op) = remaining {
                    if publish_file_clipboard(op).is_err() {
                        // Preserve the failed paths for a later retry if publishing fails.
                        local_cut = Some((None, remaining));
                    }
                } else {
                    let _ = Command::new("wl-copy").arg("--clear").status();
                }
            }
            "Elementos movidos"
        }
    };
    PasteOutcome::Finished {
        undo,
        local_cut,
        status: InlineStr::from_str_truncate(error.as_deref().unwrap_or(status)),
    }
}

fn execute_undo(action: UndoAction) {
    match action {
        UndoAction::Rename { from, to } => {
            let _ = std::fs::rename(&to, &from);
        }
        UndoAction::Create(path) => {
            let _ = move_to_trash(&path);
        }
        UndoAction::Copy(items) => {
            for path in items {
                let _ = move_to_trash(&path);
            }
        }
        UndoAction::Move(pairs) => {
            for (src, dst) in pairs {
                let _ = move_path(&dst, &src);
            }
        }
    }
}

struct ViewPreference {
    path: PathBuf,
    writer: Option<(
        std::sync::mpsc::Sender<ViewMode>,
        std::thread::JoinHandle<()>,
    )>,
}

impl ViewPreference {
    fn for_home(home: &Path) -> Self {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Self {
            path: config.join("arenade/rx-fm-view"),
            writer: None,
        }
    }

    fn load(&self) -> Option<ViewMode> {
        let saved = core_ui::security::read_text(&self.path, 128).ok()?;
        ViewMode::ALL
            .into_iter()
            .find(|mode| mode.preference_key() == saved.trim())
    }

    fn save(&mut self, mode: ViewMode) {
        let (writer, _) = self.writer.get_or_insert_with(|| {
            let path = self.path.clone();
            let (tx, rx) = std::sync::mpsc::channel::<ViewMode>();
            let worker = std::thread::spawn(move || {
                while let Ok(first) = rx.recv() {
                    let latest = rx.try_iter().last().unwrap_or(first);
                    if let Err(error) = Self::write(&path, latest) {
                        eprintln!("rx-fm: error al guardar la vista: {error}");
                    }
                }
            });
            (tx, worker)
        });
        let _ = writer.send(mode);
    }

    fn write(path: &Path, mode: ViewMode) -> std::io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("ruta sin directorio"))?;
        std::fs::create_dir_all(parent)?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(pending, "{}", mode.preference_key())?;
        pending.persist(path)?;
        Ok(())
    }
}

impl Drop for ViewPreference {
    fn drop(&mut self) {
        if let Some((writer, worker)) = self.writer.take() {
            drop(writer);
            let _ = worker.join();
        }
    }
}

pub struct FmApp {
    pub(crate) tabs: Vec<TabState>,
    pub(crate) active_tab: usize,
    pub(crate) entries: Directory,
    pub(crate) split_view: bool,
    pub(crate) split_tab: TabState,
    pub(crate) split_entries: Directory,
    pub(crate) split_focused: bool,
    pub(crate) view_mode: ViewMode,
    view_preference: Option<ViewPreference>,
    pub(crate) sort_key: SortKey,
    pub(crate) sort_asc: bool,
    pub(crate) group_by: GroupBy,
    pub(crate) group_asc: bool,
    pub(crate) groups_collapsed_by_default: bool,
    pub(crate) collapsed_groups: [InlineStr<48>; 16],
    pub(crate) collapsed_groups_len: usize,
    pub(crate) home_tab: HomeTab,
    pub(crate) home_filter: FileTypeFilter,
    pub(crate) right_pane: RightPaneMode,
    pub(crate) options: FmOptions,
    pub(crate) options_mtime: Option<std::time::SystemTime>,
    pub(crate) options_checked_at: Instant,
    pub(crate) context_menu: context_menu::ContextMenu,
    pub(crate) context_settings_request: Option<bool>,
    pub(crate) sidebar_width: f32,
    pub(crate) sidebar_resizing: Option<(f32, f32)>,
    pub(crate) sidebar_scroll: usize,
    pub(crate) this_pc_expanded: bool,
    pub(crate) network_expanded: bool,
    pub(crate) tree_nodes: FixedSlotArena<TreeNodeSlot, 256>,
    pub(crate) tree_expanded: Vec<PathBuf>,
    pub(crate) volumes: Vec<VolumeInfo>,
    pub(crate) recent_files: Vec<RecentEntry>,
    pub(crate) gallery_items: Vec<GalleryItem>,
    pub(crate) multi_selected: Vec<PathBuf>,
    pub(crate) last_anchor_idx: Option<usize>,
    pub(crate) selection_explicit: bool,
    pub(crate) marquee_start: Option<(f32, f32)>,
    pub(crate) marquee_base: Vec<PathBuf>,
    pub(crate) bookmarks: FixedSlotArena<BookmarkSlot, 48>,
    pub(crate) devices: FixedSlotArena<UDisksDevice, 16>,
    pub(crate) show_hidden: bool,
    pub(crate) clipboard: Option<ClipboardOp>,
    pub(crate) undo_stack: Vec<UndoAction>,
    pub(crate) inline_rename: Option<InlineRenameState>,
    inline_rename_rects: [Option<UiRect>; 2],
    inline_rename_refresh: Option<(usize, bool)>,
    pub(crate) flyout: Option<FlyoutState>,
    pub(crate) sibling_dirs: [InlineStr<64>; 16],
    pub(crate) sibling_dirs_len: usize,
    pub(crate) modal: ActiveModal,
    pub(crate) favorite_files: Vec<PathBuf>,
    pub(crate) open_with_apps: Vec<crate::context_menu::OpenWithApp>,
    pub(crate) open_with_mime: InlineStr<96>,
    pub(crate) location: location::LocationBar,
    pub(crate) search_rect: UiRect,
    file_worker: Option<FileWorker>,
    clipboard_fallback: Arc<Mutex<Option<ClipboardOp>>>,
    file_job_rx: Option<std::sync::mpsc::Receiver<FileJobResult>>,
    pub(crate) properties_rx: Option<std::sync::mpsc::Receiver<Option<FileProperties>>>,
    pub(crate) motion_regions: FixedSlotArena<UiRect, 384>,
    pub(crate) status_msg: InlineStr<96>,
    pub(crate) terminal_cmd: InlineStr<64>,
    pub(crate) filter_active: bool,
    pub(crate) col_widths: [f32; 4],
    pub(crate) col_resizing: Option<(usize, f32, f32)>,
    pub(crate) col_divider_hovered: bool,
    pub(crate) scrollbar_drag: Option<(u8, f32, usize)>,
    pub(crate) thumbs: ThumbCache,
    pub(crate) preview_cache: PreviewCache,
    pub(crate) bg_op: Option<ActiveBgOp>,
    pub(crate) live_system: bool,
    pub(crate) icons: IconCache,
    pub(crate) last_click: Option<(Instant, usize)>,
    pub(crate) last_titlebar_click: Option<Instant>,
    pub(crate) drag: Option<DragState>,
    pub(crate) bookmark_drag: Option<BookmarkDragState>,
    pub(crate) pending_redraw: bool,
    pub(crate) pending_external_drag: Option<DragRequest>,
    pub(crate) dnd_hover_pos: Option<(f32, f32)>,
    pub(crate) drop_zones: FixedSlotArena<DropZoneSlot, MAX_DROP_ZONES>,
    pub(crate) tab_rects: [UiRect; MAX_TABS],
    pub(crate) tab_rects_len: usize,
    pub(crate) tab_drag_hover: Option<(usize, Instant)>,
    pub(crate) pick_image_mode: bool,
    pub(crate) save_file_name: Option<InlineStr<128>>,
    pub(crate) save_name_focused: bool,
    pub(crate) overwrite_target: Option<PathBuf>,
    pub(crate) picked_output: Option<Arc<Mutex<Option<PathBuf>>>>,
    pub(crate) home_path: PathBuf,
    pub(crate) trash_path: PathBuf,
    pub(crate) client_decorations: bool,
    pub(crate) is_maximized: bool,
    pub(crate) resize_edge_hovered: Option<(ResizeEdge, CursorIcon)>,
    pub(crate) pending_window_cmd: Option<WindowCommand>,
    pub(crate) window_title_update: Option<InlineStr<128>>,
    pub(crate) waker: Option<WakeHandle>,
    pub(crate) should_exit: bool,
}

impl FmApp {
    pub fn new(
        start_dir: PathBuf,
        live_system: bool,
        pick_image_mode: bool,
        picked_output: Option<Arc<Mutex<Option<PathBuf>>>>,
    ) -> Self {
        let initial_loc = Location::from_path(&start_dir);
        Self::build_app(
            initial_loc,
            start_dir,
            home_dir(),
            trash_files_dir(),
            live_system,
            pick_image_mode,
            picked_output,
        )
    }

    pub fn new_home(
        live_system: bool,
        pick_image_mode: bool,
        picked_output: Option<Arc<Mutex<Option<PathBuf>>>>,
    ) -> Self {
        let home = home_dir();
        Self::build_app(
            Location::Home,
            home.clone(),
            home,
            trash_files_dir(),
            live_system,
            pick_image_mode,
            picked_output,
        )
    }

    #[cfg(test)]
    pub(crate) fn with_home_trash(
        start_dir: PathBuf,
        home_path: PathBuf,
        trash_path: PathBuf,
        live_system: bool,
    ) -> Self {
        let initial_loc = Location::from_path(&start_dir);
        Self::build_app(
            initial_loc,
            start_dir,
            home_path,
            trash_path,
            live_system,
            false,
            None,
        )
    }

    fn build_app(
        initial_loc: Location,
        start_dir: PathBuf,
        home_path: PathBuf,
        trash_path: PathBuf,
        live_system: bool,
        pick_image_mode: bool,
        picked_output: Option<Arc<Mutex<Option<PathBuf>>>>,
    ) -> Self {
        let cfg = if live_system {
            ArenaConfig::load_or_default()
        } else {
            ArenaConfig::default()
        };
        let icon_theme = if cfg.icon_theme.is_empty() {
            "ArenaDE-Cobre"
        } else {
            cfg.icon_theme.as_str()
        };
        let icons = if live_system {
            IconCache::new_background(icon_theme)
        } else {
            IconCache::new(icon_theme)
        };
        let options = if live_system {
            let mut opts = FmOptions::load();
            if FmOptions::mtime().is_none() {
                opts.show_hidden = read_pcmanfm_show_hidden();
            }
            opts
        } else {
            FmOptions::default()
        };
        let options_mtime = if live_system {
            FmOptions::mtime()
        } else {
            None
        };
        let show_hidden = options.show_hidden;
        let mut bookmarks = FixedSlotArena::new();
        load_places_and_bookmarks_for(&home_path, &trash_path, &mut bookmarks);

        let mut devices = FixedSlotArena::new();
        if live_system {
            query_udisks2_devices(&mut devices);
        }

        let context_menu = context_menu::ContextMenu::new(&home_path, live_system);
        let view_preference =
            (live_system && !pick_image_mode).then(|| ViewPreference::for_home(&home_path));
        let view_mode = if pick_image_mode {
            ViewMode::LargeIcons
        } else {
            view_preference
                .as_ref()
                .and_then(ViewPreference::load)
                .unwrap_or(ViewMode::Details)
        };

        let title = InlineStr::from_str_truncate(&format!(
            "{} - Explorador de archivos",
            initial_loc.title()
        ));

        let mut app = Self {
            tabs: vec![TabState::new(initial_loc)],
            active_tab: 0,
            entries: Directory::new(live_system),
            split_view: false,
            split_tab: TabState::new(Location::Dir(start_dir)),
            split_entries: Directory::new(live_system),
            split_focused: false,
            view_mode,
            view_preference,
            sort_key: SortKey::Name,
            sort_asc: true,
            group_by: GroupBy::None,
            group_asc: true,
            groups_collapsed_by_default: false,
            collapsed_groups: [InlineStr::new(); 16],
            collapsed_groups_len: 0,
            home_tab: HomeTab::Recent,
            home_filter: FileTypeFilter::All,
            right_pane: RightPaneMode::None,
            options,
            options_mtime,
            options_checked_at: Instant::now(),
            context_menu,
            context_settings_request: None,
            sidebar_width: 214.0,
            sidebar_resizing: None,
            sidebar_scroll: 0,
            this_pc_expanded: false,
            network_expanded: false,
            tree_nodes: FixedSlotArena::new(),
            tree_expanded: Vec::new(),
            volumes: Vec::new(),
            recent_files: Vec::new(),
            gallery_items: Vec::new(),
            multi_selected: Vec::new(),
            last_anchor_idx: None,
            selection_explicit: false,
            marquee_start: None,
            marquee_base: Vec::new(),
            bookmarks,
            devices,
            show_hidden,
            clipboard: None,
            undo_stack: Vec::new(),
            inline_rename: None,
            inline_rename_rects: [None; 2],
            inline_rename_refresh: None,
            flyout: None,
            sibling_dirs: [InlineStr::new(); 16],
            sibling_dirs_len: 0,
            modal: ActiveModal::None,
            favorite_files: if live_system {
                crate::fs_ops::load_favorite_files_at(&home_path)
            } else {
                Vec::new()
            },
            open_with_apps: Vec::new(),
            open_with_mime: InlineStr::new(),
            location: location::LocationBar::default(),
            search_rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
            file_worker: live_system.then(start_file_worker),
            clipboard_fallback: Arc::new(Mutex::new(None)),
            file_job_rx: None,
            properties_rx: None,
            motion_regions: FixedSlotArena::new(),
            status_msg: InlineStr::new(),
            terminal_cmd: if cfg.terminal_cmd.is_empty() {
                InlineStr::from_str_truncate("rx-terminal")
            } else {
                cfg.terminal_cmd
            },
            filter_active: false,
            col_widths: [286.0, 178.0, 152.0, 96.0],
            col_resizing: None,
            col_divider_hovered: false,
            scrollbar_drag: None,
            thumbs: ThumbCache::new(),
            preview_cache: PreviewCache::new(live_system),
            bg_op: None,
            live_system,
            icons,
            last_click: None,
            last_titlebar_click: None,
            drag: None,
            bookmark_drag: None,
            pending_redraw: false,
            pending_external_drag: None,
            dnd_hover_pos: None,
            drop_zones: FixedSlotArena::new(),
            tab_rects: [UiRect::new(0.0, 0.0, 0.0, 0.0); MAX_TABS],
            tab_rects_len: 0,
            tab_drag_hover: None,
            pick_image_mode,
            save_file_name: None,
            save_name_focused: true,
            overwrite_target: None,
            picked_output,
            home_path,
            trash_path,
            client_decorations: true,
            is_maximized: false,
            resize_edge_hovered: None,
            pending_window_cmd: None,
            window_title_update: Some(title),
            waker: None,
            should_exit: false,
        };
        if live_system {
            app.refresh_system_views();
        }
        app.reload_dir();
        app
    }

    pub(crate) fn tab(&self) -> &TabState {
        if self.split_view && self.split_focused {
            &self.split_tab
        } else {
            &self.tabs[self.active_tab]
        }
    }

    pub(crate) fn tab_mut(&mut self) -> &mut TabState {
        if self.split_view && self.split_focused {
            &mut self.split_tab
        } else {
            &mut self.tabs[self.active_tab]
        }
    }

    pub(crate) fn active_entries(&self) -> &Directory {
        if self.split_view && self.split_focused {
            &self.split_entries
        } else {
            &self.entries
        }
    }

    fn active_entries_mut(&mut self) -> &mut Directory {
        if self.split_view && self.split_focused {
            &mut self.split_entries
        } else {
            &mut self.entries
        }
    }

    pub(crate) fn in_trash(&self) -> bool {
        let t = self.tab();
        t.location == Location::Trash || t.cwd == self.trash_path
    }

    pub(crate) fn set_status(&mut self, msg: &str) {
        self.status_msg = InlineStr::from_str_truncate(msg);
        self.pending_redraw = true;
    }

    pub(crate) fn schedule_redraw(&mut self) {
        self.pending_redraw = true;
    }

    pub(crate) fn selected_entry(&self) -> Option<DirEntrySlot> {
        let sel_idx = self.tab().selected_idx;
        let query = self.tab().entry_filter();
        let filtered = self.active_entries().filtered(query);
        let id = *filtered.get(sel_idx)?;
        self.active_entries().get(id).copied()
    }

    pub(crate) fn effective_selected_paths(&self) -> Vec<PathBuf> {
        if !self.multi_selected.is_empty() {
            return self.multi_selected.clone();
        }
        // An explicit empty selection means the user cleared it. Otherwise the
        // highlighted entry (including keyboard/filter selection) is selected.
        if self.selection_explicit {
            return Vec::new();
        }
        if let Some(ent) = self.selected_entry() {
            return vec![PathBuf::from(ent.path.as_str())];
        }
        Vec::new()
    }

    pub(crate) fn reload_dir(&mut self) {
        let loc = self.tab().location.clone();
        match loc {
            Location::Home if self.tab().searching_home() => {
                let cwd = self.home_path.clone();
                let query = self.tab().query;
                let hidden = self.show_hidden;
                let sort = (self.sort_key, self.sort_asc, self.options.dirs_first);
                self.thumbs.bump_generation();
                self.active_entries_mut().search(cwd, query, hidden, sort);
            }
            Location::Dir(cwd) => {
                let (hidden, key, asc, dirs) = (
                    self.show_hidden,
                    self.sort_key,
                    self.sort_asc,
                    self.options.dirs_first,
                );
                self.thumbs.bump_generation();
                self.active_entries_mut()
                    .request(cwd, hidden, key, asc, dirs);
            }
            Location::Trash => {
                let trash = self.trash_path.clone();
                let (key, asc, dirs) = (self.sort_key, self.sort_asc, self.options.dirs_first);
                self.thumbs.bump_generation();
                self.active_entries_mut()
                    .request(trash, true, key, asc, dirs);
            }
            _ => {
                self.active_entries_mut().clear();
            }
        }
        self.update_window_title();
    }

    pub(crate) fn apply_sort_settings(&mut self) {
        self.reload_dir();
    }

    pub(crate) fn set_group_by(&mut self, group: GroupBy) {
        if self.group_by != group {
            self.group_by = group;
            self.groups_collapsed_by_default = false;
            self.collapsed_groups_len = 0;
            self.tab_mut().scroll_offset = 0;
        }
    }

    pub(crate) fn shortcut_view_mode(&self, index: usize) -> ViewMode {
        if index == 6 && self.tab().location == Location::Home && !self.tab().searching_home() {
            ViewMode::MediumIcons
        } else {
            ViewMode::ALL[index]
        }
    }

    pub(crate) fn set_view_mode(&mut self, mode: ViewMode) {
        self.apply_view_mode(mode);
        if let Some(preference) = &mut self.view_preference {
            preference.save(mode);
        }
    }

    pub(crate) fn apply_view_mode(&mut self, mode: ViewMode) {
        self.view_mode = mode;
        self.tab_mut().scroll_offset = 0;
        self.pending_redraw = true;
    }

    pub(crate) fn open_folder_options(&mut self) {
        if self.live_system {
            self.options.show_hidden = self.show_hidden;
            let _ = self.options.save();
            self.options_mtime = FmOptions::mtime();
            let _ = core_ui::applet_command("rx-fm")
                .arg("--folder-options")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        } else {
            self.modal = ActiveModal::Options;
        }
    }

    pub(crate) fn reload_options_if_changed(&mut self) -> bool {
        if !self.live_system || self.options_checked_at.elapsed() < Duration::from_millis(500) {
            return false;
        }
        self.options_checked_at = Instant::now();
        let mtime = FmOptions::mtime();
        if mtime == self.options_mtime {
            return false;
        }
        self.options_mtime = mtime;
        let next = FmOptions::load();
        let hidden_changed = next.show_hidden != self.show_hidden;
        let dirs_changed = next.dirs_first != self.options.dirs_first;
        self.options = next;
        if hidden_changed {
            self.show_hidden = next.show_hidden;
            if self.live_system {
                rebuild_tree_this_pc(
                    &mut self.tree_nodes,
                    &self.volumes,
                    &self.tree_expanded,
                    self.show_hidden,
                );
            }
            self.reload_dir();
        } else if dirs_changed {
            self.apply_sort_settings();
        }
        true
    }

    pub(crate) fn toggle_hidden_files(&mut self) {
        self.show_hidden = !self.show_hidden;
        if self.live_system {
            rebuild_tree_this_pc(
                &mut self.tree_nodes,
                &self.volumes,
                &self.tree_expanded,
                self.show_hidden,
            );
        }
        self.reload_dir();
    }

    pub(crate) fn toggle_split_view(&mut self) {
        self.split_view = !self.split_view;
        if self.split_view {
            let loc = self.tabs[self.active_tab].location.clone();
            self.split_tab = TabState::new(loc.clone());
            self.split_focused = false;
            if let Location::Dir(cwd) = loc {
                self.split_entries.request(
                    cwd,
                    self.show_hidden,
                    self.sort_key,
                    self.sort_asc,
                    self.options.dirs_first,
                );
            } else if loc == Location::Trash {
                self.split_entries.request(
                    self.trash_path.clone(),
                    true,
                    self.sort_key,
                    self.sort_asc,
                    self.options.dirs_first,
                );
            }
        }
    }

    fn update_window_title(&mut self) {
        let t = format!("{} - Explorador de archivos", self.tab().title_text());
        self.window_title_update = Some(InlineStr::from_str_truncate(&t));
    }

    pub(crate) fn navigate_location(&mut self, loc: Location) {
        self.inline_rename = None;
        self.flyout = None;
        self.location.focused = false;
        self.filter_active = false;
        self.multi_selected.clear();
        self.last_anchor_idx = None;
        self.selection_explicit = false;
        self.tab_mut().push_location(loc);
        self.reload_dir();
        if self.options.sidebar_flags[4] {
            self.expand_sidebar_to_current();
        }
        if self.live_system
            && matches!(
                self.tab().location,
                Location::Home | Location::Gallery | Location::ThisPc | Location::Network
            )
        {
            self.refresh_system_views();
        }
    }

    pub(crate) fn navigate_to(&mut self, dir: &Path) {
        if dir == self.trash_path {
            self.navigate_location(Location::Trash);
        } else {
            self.navigate_location(Location::Dir(dir.to_path_buf()));
        }
    }

    pub(crate) fn can_navigate_up(&self) -> bool {
        match &self.tab().location {
            Location::Dir(p) => p.parent().is_some(),
            Location::Home | Location::ThisPc | Location::Network => true,
            Location::Gallery | Location::Trash | Location::ShellRoot => true,
        }
    }

    pub(crate) fn navigate_up(&mut self) {
        let loc = self.tab().location.clone();
        match loc {
            Location::Dir(p) => {
                if let Some(parent) = p.parent() {
                    self.navigate_to(parent);
                    self.select_returned_folder(&p);
                } else {
                    self.navigate_location(Location::ThisPc);
                }
            }
            Location::Gallery | Location::Trash => self.navigate_location(Location::Home),
            Location::ThisPc | Location::Network | Location::Home => {
                self.navigate_location(Location::ShellRoot)
            }
            Location::ShellRoot => {}
        }
    }

    pub(crate) fn navigate_back(&mut self) {
        let can = self.tab().can_back();
        if !can {
            return;
        }
        let departed = self.tab().cwd.clone();
        self.inline_rename = None;
        self.flyout = None;
        self.location.focused = false;
        self.filter_active = false;
        self.multi_selected.clear();
        self.last_anchor_idx = None;
        self.selection_explicit = false;
        {
            let t = self.tab_mut();
            t.history_idx -= 1;
            let loc = t.history[t.history_idx].clone();
            t.apply_location_direct(loc);
        }
        self.reload_dir();
        self.select_returned_folder(&departed);
    }

    fn select_returned_folder(&mut self, departed: &Path) {
        if !matches!(self.tab().location, Location::Dir(_)) {
            return;
        }
        let Ok(relative) = departed.strip_prefix(&self.tab().cwd) else {
            return;
        };
        let Some(child) = relative.components().next() else {
            return;
        };
        let path = self.tab().cwd.join(child);
        self.multi_selected = vec![path];
        self.selection_explicit = true;
        self.tab_mut().reveal_selection = true;
        if !self.active_entries().pending {
            self.sync_selected_entry();
        }
    }

    fn sync_selected_entry(&mut self) {
        if let [selected] = self.multi_selected.as_slice() {
            let entries = self.active_entries();
            let visible = entries.filtered(self.tab().entry_filter());
            if let Some(index) = visible.iter().position(|&id| {
                entries
                    .get(id)
                    .is_some_and(|entry| Path::new(entry.path.as_str()) == selected)
            }) {
                self.tab_mut().selected_idx = index;
                self.last_anchor_idx = Some(index);
            } else if self.tab().reveal_selection {
                self.multi_selected.clear();
                self.selection_explicit = false;
                self.tab_mut().reveal_selection = false;
            }
        }
    }

    pub(crate) fn navigate_forward(&mut self) {
        let can = self.tab().can_forward();
        if !can {
            return;
        }
        self.inline_rename = None;
        self.flyout = None;
        self.multi_selected.clear();
        self.selection_explicit = false;
        {
            let t = self.tab_mut();
            t.history_idx += 1;
            let loc = t.history[t.history_idx].clone();
            t.apply_location_direct(loc);
        }
        self.reload_dir();
    }

    pub(crate) fn open_new_tab(&mut self, dir: PathBuf) {
        self.open_new_tab_loc(Location::from_path(&dir));
    }

    pub(crate) fn open_new_tab_loc(&mut self, loc: Location) {
        if self.tabs.len() >= MAX_TABS {
            self.set_status("Máximo de 8 pestañas alcanzado");
            return;
        }
        self.split_focused = false;
        self.tabs.push(TabState::new(loc));
        self.active_tab = self.tabs.len() - 1;
        self.multi_selected.clear();
        self.selection_explicit = false;
        self.reload_dir();
    }

    pub(crate) fn close_tab(&mut self, idx: usize) {
        if self.tabs.len() <= 1 || idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if idx < self.active_tab {
            self.active_tab -= 1;
        }
        self.multi_selected.clear();
        self.selection_explicit = false;
        self.reload_dir();
    }

    pub(crate) fn update_tab_drag_hover(&mut self, dnd_pos: Option<(f32, f32)>) {
        let Some((x, y)) = dnd_pos else {
            self.tab_drag_hover = None;
            return;
        };
        let hovered_idx = (0..self.tab_rects_len).find(|&i| self.tab_rects[i].contains(x, y));
        match (hovered_idx, self.tab_drag_hover) {
            (Some(idx), Some((prev_idx, started))) if idx == prev_idx => {
                if started.elapsed() >= Duration::from_millis(550) && self.active_tab != idx {
                    self.active_tab = idx;
                    self.reload_dir();
                    self.tab_drag_hover = Some((idx, Instant::now()));
                }
            }
            (Some(idx), _) => {
                self.tab_drag_hover = Some((idx, Instant::now()));
            }
            (None, _) => {
                self.tab_drag_hover = None;
            }
        }
    }

    pub(crate) fn file_action_dir(&self) -> Option<&Path> {
        match &self.tab().location {
            Location::Home => Some(&self.home_path),
            Location::Dir(dir) if !self.in_trash() => Some(dir),
            _ => None,
        }
    }

    fn run_file_job(&mut self, job: impl FnOnce() -> FileJobResult + Send + 'static) {
        let Some(worker) = &self.file_worker else {
            self.finish_file_job(job());
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let waker = self.waker.clone();
        if worker
            .send(Box::new(move || {
                let _ = tx.send(job());
                if let Some(waker) = waker {
                    waker.wake();
                }
            }))
            .is_ok()
        {
            self.file_job_rx = Some(rx);
        } else {
            self.set_status("El trabajador de archivos no está disponible");
        }
    }

    pub(crate) fn file_job_available(&self) -> bool {
        self.file_job_rx.is_none() && self.bg_op.is_none()
    }

    pub(crate) fn create_in_folder(
        &mut self,
        dir: PathBuf,
        is_dir: bool,
        create: impl FnOnce(&Path) -> Result<PathBuf, String> + Send + 'static,
    ) {
        if self.file_job_available() {
            self.run_file_job(move || {
                let result = create(&dir);
                FileJobResult::Created {
                    dir,
                    is_dir,
                    result,
                }
            });
        }
    }

    pub(crate) fn action_create_folder(&mut self) {
        let Some(dir) = self.file_action_dir().map(Path::to_path_buf) else {
            self.set_status("No se puede crear una carpeta aquí");
            return;
        };
        self.create_in_folder(dir, true, fs_ops::create_unique_folder);
    }

    pub(crate) fn run_archive_job(
        &mut self,
        perform: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
    ) {
        if self.file_job_available() {
            self.run_file_job(move || FileJobResult::Archive { result: perform() });
        }
    }

    fn finish_file_job(&mut self, outcome: FileJobResult) {
        match outcome {
            FileJobResult::Created {
                dir,
                is_dir,
                result,
            } => match result {
                Ok(path) => {
                    self.undo_stack.push(UndoAction::Create(path.clone()));
                    if self.file_action_dir() == Some(dir.as_path()) {
                        if matches!(self.tab().location, Location::Home) {
                            self.navigate_to(&dir);
                        } else {
                            self.reload_dir();
                        }
                        self.begin_inline_rename_for(path, is_dir);
                    }
                    if is_dir {
                        self.set_status("Carpeta creada");
                    }
                }
                Err(error) => self.set_status(&error),
            },
            FileJobResult::Pasted { dir, outcome } => {
                if !matches!(outcome, PasteOutcome::Empty)
                    && matches!(self.tab().location, Location::Home)
                    && self.file_action_dir() == Some(dir.as_path())
                {
                    self.navigate_to(&dir);
                }
                match outcome {
                    PasteOutcome::Empty => self.set_status("No hay archivos para pegar"),
                    PasteOutcome::BackgroundCopy(sources) => {
                        self.bg_op = Some(spawn_bg_copy_or_move(sources, dir, self.waker.clone()));
                    }
                    PasteOutcome::Finished {
                        undo,
                        local_cut,
                        status,
                    } => {
                        if let Some(undo) = undo {
                            self.undo_stack.push(undo);
                            self.reload_dir();
                        }
                        if let Some((original, remaining)) = local_cut {
                            if self.clipboard == original {
                                self.clipboard = remaining;
                            }
                        }
                        self.set_status(status.as_str());
                    }
                }
            }
            FileJobResult::Archive { result } => match result {
                Ok(path) => {
                    let status = if let Some(path) = path {
                        self.undo_stack.push(UndoAction::Create(path));
                        "ZIP creado"
                    } else {
                        "Archivo extraído"
                    };
                    self.reload_dir();
                    self.set_status(status);
                }
                Err(error) => self.set_status(&error),
            },
            FileJobResult::Trashed { dir, count } => {
                if count > 0 {
                    if self.tab().cwd == dir {
                        self.multi_selected.clear();
                        self.selection_explicit = false;
                        self.reload_dir();
                    }
                    self.set_status(if count == 1 {
                        "Movido a la Papelera"
                    } else {
                        "Elementos movidos a la Papelera"
                    });
                }
            }
            FileJobResult::Undone => {
                self.reload_dir();
                self.set_status("Acción deshecha");
            }
        }
    }

    pub(crate) fn prepare_open_with_for(&mut self, path: &Path) {
        if self.live_system {
            let (mime, apps) = crate::context_menu::discover_open_with_apps(path);
            self.open_with_mime = mime;
            self.open_with_apps = apps;
        } else {
            self.open_with_mime = crate::context_menu::guess_mime_type(path);
        }
    }

    pub(crate) fn can_paste(&self) -> bool {
        self.file_job_available()
            && self.file_action_dir().is_some()
            && (self.live_system || self.clipboard.is_some())
    }

    fn set_file_clipboard(&mut self, op: ClipboardOp) {
        self.clipboard = Some(op.clone());
        if let Some(worker) = &self.file_worker {
            let fallback = Arc::clone(&self.clipboard_fallback);
            let _ = worker.send(Box::new(move || {
                let local = publish_file_clipboard(&op).is_err().then_some(op);
                if let Ok(mut fallback) = fallback.lock() {
                    *fallback = local;
                }
            }));
        } else {
            self.clipboard = Some(op);
        }
    }

    pub(crate) fn action_copy_selected(&mut self) {
        let sel = self.effective_selected_paths();
        if !sel.is_empty() {
            self.set_file_clipboard(ClipboardOp::Copy(sel));
            self.set_status("Elementos copiados al portapapeles");
        }
    }

    pub(crate) fn action_cut_selected(&mut self) {
        let sel = self.effective_selected_paths();
        if !sel.is_empty() && !self.in_trash() {
            self.set_file_clipboard(ClipboardOp::Cut(sel));
            self.set_status("Elementos cortados al portapapeles");
        }
    }

    pub(crate) fn perform_paste(&mut self) {
        let Some(dst_dir) = self.file_action_dir().map(Path::to_path_buf) else {
            self.set_status("No se puede pegar aquí");
            return;
        };
        if !self.file_job_available() {
            return;
        }
        let clipboard = (!self.live_system)
            .then(|| self.clipboard.clone())
            .flatten();
        let fallback = self
            .file_worker
            .as_ref()
            .map(|_| Arc::clone(&self.clipboard_fallback));
        self.run_file_job(move || {
            let clipboard = fallback
                .as_ref()
                .and_then(|state| state.lock().ok()?.clone())
                .or(clipboard);
            let mut outcome = paste_from_clipboard(&dst_dir, clipboard, fallback.is_some());
            if let (Some(fallback), PasteOutcome::Finished { local_cut, .. }) =
                (fallback, &mut outcome)
            {
                if let Some((original, remaining)) = local_cut.take() {
                    if let Ok(mut current) = fallback.lock() {
                        if *current == original {
                            *current = remaining;
                        }
                    }
                }
            }
            FileJobResult::Pasted {
                dir: dst_dir,
                outcome,
            }
        });
    }

    pub(crate) fn perform_trash_or_delete(&mut self, paths: Vec<PathBuf>, force_permanent: bool) {
        if paths.is_empty() {
            return;
        }
        if force_permanent || self.in_trash() {
            self.modal = ActiveModal::confirm_perm_delete(paths);
            return;
        }
        if self.file_job_available() {
            let dir = self.tab().cwd.clone();
            self.run_file_job(move || FileJobResult::Trashed {
                dir,
                count: paths
                    .iter()
                    .filter(|path| move_to_trash(path).is_ok())
                    .count(),
            });
        }
    }

    pub(crate) fn undo_last(&mut self) {
        if !self.file_job_available() {
            return;
        }
        if let Some(action) = self.undo_stack.pop() {
            self.run_file_job(move || {
                execute_undo(action);
                FileJobResult::Undone
            });
        }
    }

    pub(crate) fn select_all_visible(&mut self) {
        let ids = self.active_entries().filtered(self.tab().entry_filter());
        self.multi_selected.clear();
        for id in ids.iter() {
            if let Some(e) = self.active_entries().get(*id) {
                self.multi_selected.push(PathBuf::from(e.path.as_str()));
            }
        }
        self.selection_explicit = !self.multi_selected.is_empty();
    }

    pub(crate) fn invert_selection_visible(&mut self) {
        let ids = self.active_entries().filtered(self.tab().entry_filter());
        let prev = self.effective_selected_paths();
        let mut next = Vec::new();
        for id in ids.iter() {
            if let Some(e) = self.active_entries().get(*id) {
                let p = PathBuf::from(e.path.as_str());
                if !prev.iter().any(|old| old == &p) {
                    next.push(p);
                }
            }
        }
        self.multi_selected = next;
        self.selection_explicit = !self.multi_selected.is_empty();
    }

    pub(crate) fn request_properties(&mut self, path: &Path) {
        if !self.live_system {
            if let Some(props) = inspect_properties(path) {
                self.modal = ActiveModal::Properties(props);
            }
            return;
        }
        let path = path.to_path_buf();
        let waker = self.waker.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.properties_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(inspect_properties(&path));
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    pub(crate) fn begin_inline_rename_selected(&mut self) {
        if self.in_trash() || !self.tab().shows_directory_entries() {
            return;
        }
        let Some(ent) = self.selected_entry() else {
            return;
        };
        self.begin_inline_rename_for(PathBuf::from(ent.path.as_str()), ent.is_dir);
    }

    pub(crate) fn begin_inline_rename_for(&mut self, path: PathBuf, is_dir: bool) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            return;
        }
        self.location.focused = false;
        self.filter_active = false;
        self.flyout = None;
        self.inline_rename = Some(InlineRenameState::new(path, is_dir, &name));
        self.inline_rename_rects = [None; 2];
    }

    fn commit_inline_rename(&mut self, by_pointer: bool) {
        let Some(st) = self.inline_rename.take() else {
            return;
        };
        let new_name = st.value.as_str().trim();
        if new_name.is_empty() || new_name.contains('/') {
            return;
        }
        let Some(parent) = st.target.parent() else {
            return;
        };
        let dst = parent.join(new_name);
        if dst == st.target {
            return;
        }
        if dst.exists() {
            self.set_status("Ya existe un elemento con ese nombre");
            return;
        }
        match std::fs::rename(&st.target, &dst) {
            Ok(()) => {
                if by_pointer {
                    // Keep row positions stable until the click has been handled.
                    self.entries.rename_entry(&st.target, &dst);
                    self.split_entries.rename_entry(&st.target, &dst);
                    self.inline_rename_refresh = Some((self.active_tab, self.split_focused));
                }
                self.undo_stack.push(UndoAction::Rename {
                    from: st.target,
                    to: dst.clone(),
                });
                self.multi_selected = vec![dst];
                self.selection_explicit = true;
                if !by_pointer {
                    self.reload_dir();
                }
                self.set_status("Nombre cambiado");
            }
            Err(e) => self.set_status(&format!("Error al renombrar: {e}")),
        }
    }

    fn handle_inline_rename_keys(&mut self, input: &InputState) -> bool {
        let Some(mut st) = self.inline_rename.clone() else {
            return false;
        };
        if input.key_escape || input.focus_lost {
            self.inline_rename = None;
            return true;
        }
        if input.key_enter {
            self.commit_inline_rename(false);
            return true;
        }
        let char_count = st.value.as_str().chars().count();
        let mut modified = false;

        let replace_sel =
            |buf: &mut InlineStr<128>, cur: &mut usize, anc: &mut usize, ins: &str| {
                let a = (*cur).min(*anc);
                let b = (*cur).max(*anc);
                let s = buf.as_str();
                let byte_a = s.char_indices().nth(a).map_or(s.len(), |(i, _)| i);
                let byte_b = s.char_indices().nth(b).map_or(s.len(), |(i, _)| i);
                let mut next = InlineStr::<128>::from_str_truncate(&s[..byte_a]);
                let mut added = 0usize;
                for ch in ins.chars().filter(|c| !c.is_control() && *c != '/') {
                    if next.push_char(ch) {
                        added += 1;
                    }
                }
                next.push_str_truncate(&s[byte_b..]);
                *buf = next;
                *cur = a + added;
                *anc = *cur;
            };

        let shortcut = input.captured_shortcut.as_str();
        match shortcut {
            "Control+A" => {
                st.anchor = 0;
                st.cursor = char_count;
                modified = true;
            }
            "Control+C" | "Control+X" => {
                let a = st.cursor.min(st.anchor);
                let b = st.cursor.max(st.anchor);
                let value = st.value.as_str();
                let byte_a = value.char_indices().nth(a).map_or(value.len(), |(i, _)| i);
                let byte_b = value.char_indices().nth(b).map_or(value.len(), |(i, _)| i);
                if a != b {
                    if let Ok(mut child) = Command::new("wl-copy")
                        .args(["--type", "text/plain;charset=utf-8"])
                        .stdin(Stdio::piped())
                        .spawn()
                    {
                        let written = child.stdin.take().is_some_and(|mut stdin| {
                            stdin.write_all(&value.as_bytes()[byte_a..byte_b]).is_ok()
                        });
                        if written
                            && child.wait().is_ok_and(|status| status.success())
                            && shortcut == "Control+X"
                        {
                            replace_sel(&mut st.value, &mut st.cursor, &mut st.anchor, "");
                            modified = true;
                        }
                    }
                }
            }
            "Control+V" => {
                if let Ok(output) = Command::new("wl-paste")
                    .args(["--no-newline", "--type", "text"])
                    .output()
                {
                    if output.status.success() {
                        if let Ok(value) = std::str::from_utf8(&output.stdout) {
                            replace_sel(&mut st.value, &mut st.cursor, &mut st.anchor, value);
                            modified = true;
                        }
                    }
                }
            }
            "Home" => {
                st.cursor = 0;
                st.anchor = 0;
                modified = true;
            }
            "End" => {
                st.cursor = char_count;
                st.anchor = char_count;
                modified = true;
            }
            _ => {
                if input.key_left {
                    if st.cursor != st.anchor && !input.mod_shift {
                        st.cursor = st.cursor.min(st.anchor);
                    } else {
                        st.cursor = st.cursor.saturating_sub(1);
                    }
                    if !input.mod_shift {
                        st.anchor = st.cursor;
                    }
                    modified = true;
                } else if input.key_right {
                    if st.cursor != st.anchor && !input.mod_shift {
                        st.cursor = st.cursor.max(st.anchor);
                    } else {
                        st.cursor = (st.cursor + 1).min(char_count);
                    }
                    if !input.mod_shift {
                        st.anchor = st.cursor;
                    }
                    modified = true;
                } else if input.key_backspace {
                    if st.cursor == st.anchor && st.cursor > 0 {
                        st.anchor = st.cursor - 1;
                    }
                    replace_sel(&mut st.value, &mut st.cursor, &mut st.anchor, "");
                    modified = true;
                } else if input.key_delete {
                    if st.cursor == st.anchor && st.cursor < char_count {
                        st.anchor = st.cursor + 1;
                    }
                    replace_sel(&mut st.value, &mut st.cursor, &mut st.anchor, "");
                    modified = true;
                } else if !input.mod_ctrl && !input.mod_alt && !input.typed_text.is_empty() {
                    replace_sel(
                        &mut st.value,
                        &mut st.cursor,
                        &mut st.anchor,
                        input.typed_text.as_str(),
                    );
                    modified = true;
                }
            }
        }

        if modified || st.just_started {
            st.just_started = false;
            self.inline_rename = Some(st);
        }
        true
    }

    pub(crate) fn clear_search(&mut self) {
        self.filter_active = false;
        self.tab_mut().query.clear();
        if self.tab().searching_home() {
            self.multi_selected.clear();
            self.last_anchor_idx = None;
            self.selection_explicit = false;
            self.tab_mut().selected_idx = 0;
            self.tab_mut().scroll_offset = 0;
        }
        if self.tab().search_recursive_active {
            self.tab_mut().search_recursive_active = false;
            self.reload_dir();
        }
    }

    fn handle_search_keys(&mut self, input: &InputState) {
        if input.key_escape {
            self.clear_search();
            return;
        }
        if input.key_enter {
            // The content view opens the highlighted result in this same frame.
            self.filter_active = false;
            return;
        }
        let previous_query = self.tab().query;
        if input.key_backspace {
            self.tab_mut().query.pop_char();
        } else if !input.mod_ctrl
            && !input.mod_alt
            && !input.mod_super
            && !input.typed_text.is_empty()
        {
            for ch in input.typed_text.as_str().chars() {
                if !ch.is_control() {
                    let _ = self.tab_mut().query.push_char(ch);
                }
            }
        }
        if previous_query.as_str() != self.tab().query.as_str() {
            // A changed filter starts a fresh selection in the visible results.
            self.tab_mut().selected_idx = 0;
            self.tab_mut().scroll_offset = 0;
            self.multi_selected.clear();
            self.last_anchor_idx = None;
            self.selection_explicit = false;
            if self.tab().location == Location::Home {
                self.tab_mut().search_recursive_active =
                    !self.tab().query.as_str().trim().is_empty();
                self.reload_dir();
            }
        }
    }

    fn handle_shortcuts(&mut self, input: &InputState) {
        let shortcut = input.captured_shortcut.as_str();
        match shortcut {
            "Control+T" => self.open_new_tab_loc(Location::Home),
            "Control+N" | "Control+Shift+N" => self.action_create_folder(),
            "Control+W" => {
                if self.tabs.len() > 1 {
                    let idx = self.active_tab;
                    self.close_tab(idx);
                } else {
                    self.should_exit = true;
                }
            }
            "Control+C" => self.action_copy_selected(),
            "Control+X" => self.action_cut_selected(),
            "Control+V" => self.perform_paste(),
            "Control+Z" => self.undo_last(),
            "Control+A" => self.select_all_visible(),
            "Control+H" => self.toggle_hidden_files(),
            "Control+F" => {
                self.filter_active = true;
                self.location.focused = false;
            }
            "Control+Shift+C" => {
                if let Some(first) = self.effective_selected_paths().first() {
                    let _ = fs_ops::percent_encode_path(&first.to_string_lossy());
                    self.set_status("Ruta lista");
                }
            }
            "F2" => self.begin_inline_rename_selected(),
            "F3" => self.toggle_split_view(),
            "F5" => self.reload_dir(),
            "Alt+Left" | "BackSpace" => self.navigate_back(),
            "Alt+Right" => self.navigate_forward(),
            "Alt+Up" => self.navigate_up(),
            "Alt+Return" => {
                if let Some(p) = self
                    .effective_selected_paths()
                    .first()
                    .cloned()
                    .or_else(|| self.tab().location.as_dir_path().map(Path::to_path_buf))
                {
                    self.request_properties(&p);
                }
            }
            "Alt+P" => {
                self.right_pane = if self.right_pane == RightPaneMode::Preview {
                    RightPaneMode::None
                } else {
                    RightPaneMode::Preview
                };
            }
            "Alt+Shift+P" => {
                self.right_pane = if self.right_pane == RightPaneMode::Details {
                    RightPaneMode::None
                } else {
                    RightPaneMode::Details
                };
            }
            "Shift+Delete" | "Control+Shift+Delete" => {
                let sel = self.effective_selected_paths();
                self.perform_trash_or_delete(sel, true);
            }
            "Delete" => {
                let sel = self.effective_selected_paths();
                self.perform_trash_or_delete(sel, false);
            }
            _ => {
                if self.tab().searching_home() {
                    return;
                }
                // Each content view handles arrows once, using its own layout.
                if input.key_escape {
                    self.multi_selected.clear();
                    self.selection_explicit = false;
                }
            }
        }
    }

    pub(crate) fn draw_entry_thumb_or_icon(
        &mut self,
        canvas: &mut SurfaceCanvas,
        entry: &DirEntrySlot,
        icon_r: UiRect,
        theme: &Theme,
        clip: UiRect,
    ) {
        let background = canvas
            .pixmap()
            .pixel(icon_r.x.max(0.0) as u32, icon_r.y.max(0.0) as u32);
        let cut = matches!(&self.clipboard, Some(ClipboardOp::Cut(paths))
            if paths.iter().any(|path| path == Path::new(entry.path.as_str())));
        self.draw_entry_image(canvas, entry, icon_r, theme, clip);
        if cut {
            if let Some(color) = background {
                canvas.fill_rect(
                    icon_r,
                    core_ui::ColorRgba::rgba(color.red(), color.green(), color.blue(), 140),
                );
            }
        }
    }

    fn draw_entry_image(
        &mut self,
        canvas: &mut SurfaceCanvas,
        entry: &DirEntrySlot,
        icon_r: UiRect,
        theme: &Theme,
        clip: UiRect,
    ) {
        if !entry.is_dir {
            if let Some(pm) = self.thumbs.get(entry.path.as_str()) {
                draw_pixmap_clipped(canvas, pm, icon_r, clip);
                if entry.is_shortcut {
                    canvas.draw_shortcut_badge(icon_r);
                }
                return;
            }
        }
        let icon_name = if !entry.icon_override.is_empty() {
            entry.icon_override.as_str()
        } else if entry.is_dir && self.tab().location != Location::Trash {
            fs_ops::icon_name_for_dir_path(
                Path::new(entry.path.as_str()),
                &self.home_path,
                &self.trash_path,
            )
        } else {
            icon_name_for_entry(entry.name.as_str(), entry.is_dir)
        };
        self.draw_entry_icon(canvas, icon_name, entry.is_dir, icon_r, theme);
        if entry.is_shortcut {
            canvas.draw_shortcut_badge(icon_r);
        }
    }

    pub(crate) fn draw_entry_icon(
        &mut self,
        canvas: &mut SurfaceCanvas,
        icon_name: &str,
        is_dir: bool,
        rect: UiRect,
        theme: &Theme,
    ) {
        if self
            .icons
            .draw_icon(canvas, icon_name, rect, theme.text_primary)
        {
            return;
        }
        let fallback = if is_dir { "folder" } else { "text-x-generic" };
        if self
            .icons
            .draw_icon(canvas, fallback, rect, theme.text_primary)
        {
            return;
        }
        // Geometric fallback when icon theme files aren't available in headless tests
        if is_dir {
            let tab_r = UiRect::new(
                rect.x + 1.0,
                rect.y + rect.h * 0.14,
                rect.w * 0.44,
                rect.h * 0.22,
            );
            canvas.fill_rounded_rect(tab_r, 2.0, theme.accent);
            let body_r = UiRect::new(
                rect.x + 1.0,
                rect.y + rect.h * 0.26,
                rect.w - 2.0,
                rect.h * 0.62,
            );
            canvas.fill_rounded_rect(body_r, 3.0, theme.accent);
        } else {
            let doc_r = UiRect::new(
                rect.x + rect.w * 0.16,
                rect.y + rect.h * 0.10,
                rect.w * 0.68,
                rect.h * 0.80,
            );
            RectWidget::rounded_bordered(doc_r, theme.bg_widget, theme.border, 2.5)
                .draw(canvas, theme);
        }
    }

    pub(crate) fn draw_drag_preview_badge(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        win_size: (f32, f32),
        badge: DragBadge<'_>,
    ) {
        let bx = (badge.pos.0 + 14.0).clamp(8.0, (win_size.0 - 224.0).max(8.0));
        let by = (badge.pos.1 + 14.0).clamp(8.0, (win_size.1 - 42.0).max(8.0));
        let br = UiRect::new(bx, by, 216.0, 34.0);
        // Keep a crisp 1px outer border at y=by so DnD badge pixel assertions and visual affordance stay exact.
        RectWidget::bordered(br, theme.bg_widget, badge.border_col).draw(canvas, theme);
        let ic_r = UiRect::new(bx + 8.0, by + 7.0, 20.0, 20.0);
        self.draw_entry_icon(canvas, badge.icon_name, badge.is_dir, ic_r, theme);
        canvas.draw_text_aligned(
            text,
            badge.label,
            UiRect::new(bx + 34.0, by + 6.0, 172.0, 22.0),
            theme.text_primary,
            (theme.font_size - 1.5).clamp(11.0, 13.0),
            theme.line_height,
            TextAlign::Left,
        );
    }

    pub(crate) fn target_accepts_drag(
        drag: Option<&DragState>,
        in_trash: bool,
        target: DropTarget,
        drag_copy: bool,
    ) -> bool {
        let Some(d) = drag else {
            return !in_trash || !matches!(target, DropTarget::Trash);
        };
        if d.sources.is_empty() {
            return false;
        }
        match target {
            DropTarget::PinBookmark { .. } => d.has_dirs && !in_trash,
            DropTarget::Trash => !in_trash,
            DropTarget::Dir { path, .. } => {
                let dst = Path::new(path.as_str());
                for src in &d.sources {
                    if src == dst || dst.starts_with(src) {
                        return false;
                    }
                }
                drag_copy || !d.sources.iter().all(|s| s.parent() == Some(dst))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_drop_zone(
        zones: &mut FixedSlotArena<DropZoneSlot, MAX_DROP_ZONES>,
        drag: Option<&DragState>,
        in_trash: bool,
        rect: UiRect,
        target: DropTarget,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
    ) -> bool {
        let _ = zones.insert(DropZoneSlot {
            rect,
            target,
            is_pane_fallback: false,
        });
        let hovered = dnd_pos.is_some_and(|(px, py)| rect.contains(px, py));
        if hovered && Self::target_accepts_drag(drag, in_trash, target, drag_copy) {
            *hovered_drop = Some(target);
            true
        } else {
            false
        }
    }

    fn build_outgoing_drag_request(&self) -> Option<DragRequest> {
        let drag = self.drag.as_ref()?;
        if drag.sources.is_empty() {
            return None;
        }
        let mut uris = String::new();
        for p in &drag.sources {
            uris.push_str("file://");
            uris.push_str(&fs_ops::percent_encode_path(&p.to_string_lossy()));
            uris.push_str("\r\n");
        }
        Some(DragRequest {
            uri_list: uris,
            application: false,
            copy_only: false,
            label: drag.label,
            is_dir: drag.is_dir_single,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_internal_split_pane(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        content_r: UiRect,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) -> usize {
        let half_w = ((content_r.w - 4.0) * 0.5).floor();
        let left_r = UiRect::new(content_r.x, content_r.y, half_w, content_r.h);
        let right_r = UiRect::new(
            content_r.x + half_w + 4.0,
            content_r.y,
            content_r.w - half_w - 4.0,
            content_r.h,
        );

        let mut next_focus = self.split_focused;
        if !overlay_open && self.inline_rename.is_none() && input.pointer_just_pressed {
            if left_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                next_focus = false;
            } else if right_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                next_focus = true;
            }
        }

        // Draw primary (left) pane
        self.split_focused = false;
        let left_cnt = self.draw_main_content(
            canvas,
            text,
            input,
            theme,
            palette,
            bump,
            left_r,
            is_dragging,
            dnd_pos,
            drag_copy,
            hovered_drop,
            overlay_open,
        );

        // Divider between split panes
        canvas.fill_rect(
            UiRect::new(left_r.right(), content_r.y, 4.0, content_r.h),
            palette.divider,
        );

        // Swap primary & split state to render right pane cleanly without duplicated code
        let act = self.active_tab;
        std::mem::swap(&mut self.tabs[act], &mut self.split_tab);
        std::mem::swap(&mut self.entries, &mut self.split_entries);
        let right_cnt = self.draw_main_content(
            canvas,
            text,
            input,
            theme,
            palette,
            bump,
            right_r,
            is_dragging,
            dnd_pos,
            drag_copy,
            hovered_drop,
            overlay_open,
        );
        std::mem::swap(&mut self.tabs[act], &mut self.split_tab);
        std::mem::swap(&mut self.entries, &mut self.split_entries);

        self.split_focused = next_focus;
        let focus_r = if self.split_focused { right_r } else { left_r };
        canvas.stroke_rect(focus_r, 1.5, palette.accent);

        if self.split_focused {
            right_cnt
        } else {
            left_cnt
        }
    }
}

impl XdgAppHandler for FmApp {
    fn set_waker(&mut self, waker: WakeHandle) {
        self.waker = Some(waker.clone());
        self.entries.set_waker(waker.clone());
        self.split_entries.set_waker(waker.clone());
        self.thumbs.set_waker(waker.clone());
        self.preview_cache.set_waker(waker.clone());
        self.icons.set_waker(waker);
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        let icon_theme = if cfg.icon_theme.is_empty() {
            "ArenaDE-Cobre"
        } else {
            cfg.icon_theme.as_str()
        };
        self.icons.set_theme(icon_theme);
        if !cfg.terminal_cmd.is_empty() {
            self.terminal_cmd = cfg.terminal_cmd;
        }
        self.pending_redraw = true;
    }

    fn on_window_state(&mut self, maximized: bool, client_decorations: bool) {
        self.is_maximized = maximized;
        self.client_decorations = client_decorations;
    }

    fn take_window_command(&mut self) -> Option<WindowCommand> {
        self.pending_window_cmd.take()
    }

    fn desired_cursor(&self) -> CursorIcon {
        if let Some((_, cur)) = self.resize_edge_hovered {
            return cur;
        }
        if self.sidebar_resizing.is_some()
            || self.col_resizing.is_some()
            || self.col_divider_hovered
        {
            return CursorIcon::EwResize;
        }
        CursorIcon::Default
    }

    fn poll_background(&mut self) -> bool {
        let primary_changed = self.entries.poll();
        let split_changed = self.split_entries.poll();
        let active_changed = if self.split_view && self.split_focused {
            split_changed
        } else {
            primary_changed
        };
        if active_changed && self.selection_explicit {
            self.sync_selected_entry();
        }
        let mut changed = primary_changed || split_changed;
        if changed {
            if let Some(ClipboardOp::Cut(paths)) = &mut self.clipboard {
                paths.retain(|path| path.exists());
                if paths.is_empty() {
                    self.clipboard = None;
                }
            }
        }
        changed |= self.context_menu.reload_if_changed();
        changed |= self.reload_options_if_changed();
        if let Some(extensions) = self.context_settings_request.take() {
            if self.live_system {
                let page = if extensions {
                    "context-extensions"
                } else {
                    "context-menu"
                };
                match Command::new("rx-settings").args(["--tab", page]).spawn() {
                    Ok(mut child) => {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(error) => {
                        self.set_status(&format!("No se pudo abrir Configuración: {error}"))
                    }
                }
            }
        }
        changed |= self.thumbs.poll();
        changed |= self.preview_cache.poll();
        changed |= self.icons.poll();
        if let Some(rx) = &self.file_job_rx {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.file_job_rx = None;
                    self.finish_file_job(outcome);
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.file_job_rx = None;
                    self.set_status("La operación se interrumpió");
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.properties_rx {
            if let Ok(res) = rx.try_recv() {
                self.properties_rx = None;
                if let Some(props) = res {
                    self.modal = ActiveModal::Properties(props);
                }
                changed = true;
            }
        }
        let mut op_done = false;
        if let Some(op) = &self.bg_op {
            if let Ok(mut st) = op.state.lock() {
                if st.dirty {
                    st.dirty = false;
                    changed = true;
                }
                if st.finished {
                    op_done = true;
                    if let Some(err) = &st.error {
                        self.status_msg = InlineStr::from_str_truncate(err.as_str());
                    }
                }
            }
        }
        if op_done {
            self.bg_op = None;
            self.reload_dir();
            changed = true;
        }
        if self.pending_redraw {
            self.pending_redraw = false;
            changed = true;
        }
        changed
    }

    fn motion_redraw(&self, old: (f32, f32), new: (f32, f32)) -> bool {
        if self.drag.is_some()
            || self.bookmark_drag.is_some()
            || self.marquee_start.is_some()
            || self.sidebar_resizing.is_some()
            || self.col_resizing.is_some()
            || self.scrollbar_drag.is_some()
            || !matches!(self.modal, ActiveModal::None)
        {
            return true;
        }
        if let Some(menu) = &self.flyout {
            let same_row = menu
                .hover_rect
                .is_some_and(|rect| rect.contains(old.0, old.1) && rect.contains(new.0, new.1));
            let inside_child = |(x, y)| menu.sub_rect.is_some_and(|rect| rect.contains(x, y));
            return !same_row || inside_child(old) != inside_child(new);
        }
        let find_region = |pt: (f32, f32)| -> Option<usize> {
            self.motion_regions
                .iter()
                .position(|(_, r)| r.contains(pt.0, pt.1))
        };
        find_region(old) != find_region(new)
    }

    fn take_title_update(&mut self) -> Option<InlineStr<128>> {
        self.window_title_update.take()
    }

    fn accepts_dnd_drop(&self) -> bool {
        true
    }

    fn on_dnd_motion(&mut self, x: f32, y: f32) {
        self.dnd_hover_pos = Some((x, y));
        self.pending_redraw = true;
    }

    fn on_dnd_leave(&mut self) {
        self.dnd_hover_pos = None;
        self.tab_drag_hover = None;
        self.pending_redraw = true;
    }

    fn on_dnd_drop(&mut self, drop: DropEvent) {
        self.dnd_hover_pos = None;
        self.tab_drag_hover = None;
        if drop.paths.is_empty() {
            return;
        }
        let hit = self
            .drop_zones
            .iter()
            .filter(|(_, z)| !z.is_pane_fallback && z.rect.contains(drop.x, drop.y))
            .map(|(_, z)| z.target)
            .next()
            .or_else(|| {
                self.drop_zones
                    .iter()
                    .find(|(_, z)| z.is_pane_fallback && z.rect.contains(drop.x, drop.y))
                    .map(|(_, z)| z.target)
            });

        let Some(target) = hit else {
            return;
        };
        match target {
            DropTarget::PinBookmark { index } => {
                for (offset, p) in drop.paths.iter().enumerate() {
                    if p.is_dir() {
                        let _ = add_gtk_bookmark(p, index.saturating_add(offset));
                    }
                }
                load_places_and_bookmarks_for(
                    &self.home_path,
                    &self.trash_path,
                    &mut self.bookmarks,
                );
                self.set_status("Anclado a Acceso rápido");
            }
            DropTarget::Trash => {
                self.perform_trash_or_delete(drop.paths, false);
            }
            DropTarget::Dir { path, .. } => {
                let dst_dir = PathBuf::from(path.as_str());
                for src in drop.paths {
                    if let Some(name) = src.file_name().and_then(|n| n.to_str()) {
                        let dst = unique_dest_path(&dst_dir, name);
                        if core_ui::applications::installed_launcher(&src) {
                            let _ = std::os::unix::fs::symlink(&src, &dst);
                        } else if drop.is_move {
                            let _ = move_path(&src, &dst);
                        } else {
                            let _ = fs_ops::copy_recursive(&src, &dst);
                        }
                    }
                }
                self.reload_dir();
            }
        }
        self.pending_redraw = true;
    }

    fn take_drag_request(&mut self) -> Option<DragRequest> {
        self.pending_external_drag.take()
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        let (_, started) = self.tab_drag_hover?;
        Some(Duration::from_millis(550).saturating_sub(started.elapsed()))
    }

    fn on_timer_ready(&mut self) -> bool {
        if let Some((idx, started)) = self.tab_drag_hover {
            if started.elapsed() >= Duration::from_millis(550) && idx < self.tabs.len() {
                self.active_tab = idx;
                self.reload_dir();
                self.tab_drag_hover = None;
                return true;
            }
        }
        false
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if self.should_exit {
            return false;
        }
        let picker_input = input;
        if self.save_file_name.is_some() && input.pointer_just_pressed {
            self.save_name_focused = input.pointer_pos.1 >= canvas.height() as f32 - PICKER_BAR_H
                && input.pointer_pos.0 < canvas.width() as f32 - 250.0;
        }
        let filename_input = InputState {
            pointer_pos: input.pointer_pos,
            pointer_left: input.pointer_left,
            pointer_pressed: input.pointer_pressed,
            pointer_just_pressed: input.pointer_just_pressed,
            primary_press_pos: input.primary_press_pos,
            pointer_just_released: input.pointer_just_released,
            primary_release_pos: input.primary_release_pos,
            secondary_just_released: input.secondary_just_released,
            scroll_delta_y: input.scroll_delta_y,
            scroll_delta_y_precise: input.scroll_delta_y_precise,
            scroll_continuous: input.scroll_continuous,
            ..InputState::new()
        };
        let input = if self.save_file_name.is_some() && self.save_name_focused {
            &filename_input
        } else {
            input
        };
        self.motion_regions.clear();
        self.drop_zones.clear();
        self.col_divider_hovered = false;

        let win_w = canvas.width() as f32;
        let win_h = canvas.height() as f32;
        let palette = FmPalette::from_theme(theme);
        canvas.clear(palette.content_bg);

        if input.secondary_just_released
            && self.flyout.as_ref().is_some_and(|flyout| {
                let (x, y) = input.pointer_pos;
                !flyout.main_rect.contains(x, y)
                    && !flyout.sub_rect.is_some_and(|rect| rect.contains(x, y))
            })
        {
            self.flyout = None;
        }
        let overlay_open = self.flyout.is_some() || !matches!(self.modal, ActiveModal::None);

        let rename_rects = std::mem::take(&mut self.inline_rename_rects);
        if self.inline_rename.is_some()
            && !input.key_escape
            && (input.pointer_just_pressed || input.secondary_just_released)
            && !rename_rects
                .into_iter()
                .flatten()
                .any(|rect| rect.contains(input.pointer_pos.0, input.pointer_pos.1))
        {
            self.commit_inline_rename(true);
        }

        // CSD outer resize border detection before child controls
        self.resize_edge_hovered = if !overlay_open {
            hit_test_resize_edge(
                input.pointer_pos.0,
                input.pointer_pos.1,
                win_w,
                win_h,
                self.is_maximized,
                self.client_decorations,
            )
        } else {
            None
        };
        if let Some((edge, _)) = self.resize_edge_hovered {
            if input.pointer_just_pressed {
                self.pending_window_cmd = Some(WindowCommand::StartResize(edge));
            }
        }

        // Filename input owns keyboard events while focused; navigation keeps pointer input.
        let filename_editing = self.save_file_name.is_some() && self.save_name_focused;
        // Inline rename / LocationBar / Search / Global keyboard routing
        let editing_inline = if !overlay_open && !filename_editing {
            self.handle_inline_rename_keys(input)
        } else {
            false
        };
        if !overlay_open
            && !editing_inline
            && !filename_editing
            && input.captured_shortcut.as_str() == "F5"
        {
            self.reload_dir();
        } else if !overlay_open && !editing_inline && !filename_editing {
            let cwd_buf = CycleArena::alloc_str(bump, &self.tab().cwd.to_string_lossy());
            let loc_changed = self.location.update(input, cwd_buf);
            if loc_changed && self.location.focused {
                self.filter_active = false;
            }
            if !self.location.focused && input.key_enter && !self.location.value.is_empty() {
                // Handled inside LocationBar::update via focus transition or Return check below
            }
            if !self.location.focused {
                if let Some(index) = view_shortcut_index(input) {
                    self.set_view_mode(self.shortcut_view_mode(index));
                } else {
                    if !self.filter_active
                        && (self.tab().location == Location::Home
                            || !self.tab().location.is_virtual())
                        && !input.mod_ctrl
                        && !input.mod_alt
                        && !input.mod_super
                        && input
                            .typed_text
                            .as_str()
                            .chars()
                            .any(|ch| !ch.is_whitespace())
                    {
                        self.filter_active = true;
                    }
                    if matches!(
                        input.captured_shortcut.as_str(),
                        "Control+C" | "Control+X" | "Control+V"
                    ) {
                        self.handle_shortcuts(input);
                    } else if self.filter_active
                        || (self.tab().searching_home() && input.key_escape)
                    {
                        self.handle_search_keys(input);
                    } else {
                        self.handle_shortcuts(input);
                    }
                }
            }
            if self.location.focused && input.key_enter {
                let target = PathBuf::from(self.location.value.as_str().trim());
                self.location.focused = false;
                if target.is_dir() {
                    self.navigate_to(&target);
                } else {
                    self.set_status("Carpeta no encontrada");
                }
            }
        }

        // Compute drag state
        let mut is_dragging = false;
        let mut drag_pos = input.valid_pointer_pos();
        let drag_copy = input.mod_ctrl;
        if let Some(d) = &mut self.drag {
            let dx = input.pointer_pos.0 - d.start_pos.0;
            let dy = input.pointer_pos.1 - d.start_pos.1;
            if !d.active && input.pointer_pressed && (dx * dx + dy * dy).sqrt() >= 6.0 {
                d.active = true;
            }
            if d.active {
                is_dragging = true;
            }
        }
        if let Some(b) = &mut self.bookmark_drag {
            if !b.active && input.pointer_pressed && (input.pointer_pos.1 - b.start_y).abs() >= 6.0
            {
                b.active = true;
            }
        }
        if let Some(ext_pos) = self.dnd_hover_pos {
            is_dragging = true;
            drag_pos = Some(ext_pos);
        }

        let mut hovered_drop: Option<DropTarget> = None;

        // 1. Top Chrome (Tab Bar + Address/Breadcrumb/Search + Command Bar)
        self.draw_top_chrome(
            canvas,
            text,
            input,
            theme,
            &palette,
            bump,
            win_w,
            is_dragging,
            drag_pos,
            drag_copy,
            &mut hovered_drop,
            overlay_open,
        );

        let bottom_bar_h = if self.pick_image_mode || self.save_file_name.is_some() {
            PICKER_BAR_H
        } else {
            STATUS_BAR_H
        };
        let body_y = TOP_CHROME_H;
        let body_h = (win_h - body_y - bottom_bar_h).max(60.0);

        // 2. Left Sidebar + Splitter Resize
        let sidebar_w = if self.options.show_nav_pane {
            self.sidebar_width.clamp(150.0, (win_w * 0.42).max(160.0))
        } else {
            0.0
        };
        if self.options.show_nav_pane {
            let sidebar_r = UiRect::new(0.0, body_y, sidebar_w, body_h);
            self.draw_sidebar(
                canvas,
                text,
                input,
                theme,
                &palette,
                bump,
                sidebar_r,
                (win_w, win_h),
                is_dragging,
                drag_pos,
                drag_copy,
                &mut hovered_drop,
                overlay_open,
            );

            // Draggable splitter on right edge of sidebar
            let split_hit = UiRect::new(sidebar_r.right() - 3.0, body_y, 6.0, body_h);
            if !overlay_open && split_hit.contains(input.pointer_pos.0, input.pointer_pos.1) {
                self.col_divider_hovered = true;
                if input.pointer_just_pressed {
                    self.sidebar_resizing = Some((input.pointer_pos.0, self.sidebar_width));
                }
            }
            if let Some((start_x, start_w)) = self.sidebar_resizing {
                if input.pointer_pressed {
                    self.sidebar_width = (start_w + (input.pointer_pos.0 - start_x))
                        .clamp(150.0, (win_w * 0.42).max(160.0));
                } else {
                    self.sidebar_resizing = None;
                }
            }
        }

        // 3. Right Pane width + Main Content area
        let pane_w = if self.right_pane != RightPaneMode::None && win_w >= 720.0 {
            RIGHT_PANE_W.min(win_w * 0.34)
        } else {
            0.0
        };
        let content_x = sidebar_w;
        let content_w = (win_w - sidebar_w - pane_w).max(180.0);
        let content_r = UiRect::new(content_x, body_y, content_w, body_h);

        let item_count = if self.split_view {
            self.render_internal_split_pane(
                canvas,
                text,
                input,
                theme,
                &palette,
                bump,
                content_r,
                is_dragging,
                drag_pos,
                drag_copy,
                &mut hovered_drop,
                overlay_open,
            )
        } else {
            self.draw_main_content(
                canvas,
                text,
                input,
                theme,
                &palette,
                bump,
                content_r,
                is_dragging,
                drag_pos,
                drag_copy,
                &mut hovered_drop,
                overlay_open,
            )
        };

        // 4. Right Details / Preview Pane
        if pane_w > 0.0 {
            let pane_r = UiRect::new(content_r.right(), body_y, pane_w, body_h);
            self.draw_right_pane(
                canvas,
                text,
                input,
                theme,
                &palette,
                bump,
                pane_r,
                item_count,
                overlay_open || self.inline_rename.is_some(),
            );
        }

        // 5. Status Bar / Picker Footer
        let status_r = UiRect::new(0.0, body_y + body_h, win_w, bottom_bar_h);
        if !self.draw_status_bar(
            canvas,
            text,
            picker_input,
            theme,
            &palette,
            bump,
            status_r,
            item_count,
            overlay_open || self.inline_rename.is_some(),
        ) {
            return false;
        }

        // 6. Complete internal drag drop on pointer release (or hand off outside window)
        if let Some(d) = self.drag.clone() {
            if d.active && input.pointer_pressed {
                if let Some(pos) = drag_pos {
                    let outside = pos.0 < 0.0 || pos.1 < 0.0 || pos.0 >= win_w || pos.1 >= win_h;
                    if outside && self.live_system {
                        self.pending_external_drag = self.build_outgoing_drag_request();
                        self.drag = None;
                    } else {
                        let ic_name = if d.sources.len() == 1 {
                            let fname = d.sources[0]
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("");
                            icon_name_for_entry(fname, d.is_dir_single)
                        } else if d.has_dirs {
                            "folder"
                        } else {
                            "text-x-generic"
                        };
                        let border_col = if hovered_drop.is_some() {
                            palette.accent
                        } else {
                            palette.flyout_border
                        };
                        let badge_lbl = CycleArena::alloc_str(bump, d.label.as_str());
                        self.draw_drag_preview_badge(
                            canvas,
                            text,
                            theme,
                            (win_w, win_h),
                            DragBadge {
                                pos,
                                border_col,
                                icon_name: ic_name,
                                is_dir: d.is_dir_single,
                                label: badge_lbl,
                            },
                        );
                    }
                }
            } else if !input.pointer_pressed {
                if d.active {
                    if let Some(target) = hovered_drop {
                        self.on_dnd_drop(DropEvent {
                            x: drag_pos.map_or(0.0, |p| p.0),
                            y: drag_pos.map_or(0.0, |p| p.1),
                            paths: d.sources,
                            is_move: !drag_copy,
                        });
                        let _ = target;
                    }
                }
                self.drag = None;
            }
        }

        // 7. Overlays: Command Flyouts / Context Menus + Center Modals + Bg Toast
        self.draw_flyout_overlay(canvas, text, input, theme, &palette, bump, win_w, win_h);
        self.draw_modal_overlay(canvas, text, input, theme, &palette, bump, win_w, win_h);

        // Crisp anti-aliased Windows 11 rounded 8px outer corners + 1px border (shared core-ui Fluent library)
        if self.client_decorations && !self.is_maximized {
            core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, palette.flyout_border);
        }

        if !input.pointer_pressed {
            if let Some((tab, split_focused)) = self.inline_rename_refresh.take() {
                if tab == self.active_tab {
                    let focused = std::mem::replace(&mut self.split_focused, split_focused);
                    self.reload_dir();
                    self.split_focused = focused;
                    self.update_window_title();
                    self.last_click = None;
                    self.pending_redraw = true;
                }
            }
        }

        !self.should_exit
    }
}

fn run_self_test() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = FmApp::new_home(false, false, None);
    let mut canvas = SurfaceCanvas::new(1100, 680).ok_or("canvas")?;
    let mut text = TextEngine::new();
    let theme = Theme::default();
    let input = InputState::new();
    let mut arena = CycleArena::new();

    for _ in 0..5 {
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
        });
    }
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
        });
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    Ok(())
}

pub fn run_main() {
    let mut show_folder: Option<PathBuf> = None;
    let mut open_with: Option<PathBuf> = None;
    let mut folder_options = false;
    let mut pos_arg: Option<PathBuf> = None;
    let mut pick_image = false;
    let mut save_file_name = None;
    let mut desktop_arg = false;
    let mut self_test = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => self_test = true,
            "--pick-image" => pick_image = true,
            "--save-file" => {
                save_file_name = args.next();
            }
            "--desktop" => desktop_arg = true,
            "--folder-options" => folder_options = true,
            "--open-with" => {
                if let Some(p) = args.next() {
                    open_with = Some(PathBuf::from(p));
                }
            }
            "--show-folder" => {
                if let Some(p) = args.next() {
                    let pb = PathBuf::from(p);
                    show_folder = Some(if pb.is_file() {
                        pb.parent().unwrap_or(Path::new("/")).to_path_buf()
                    } else {
                        pb
                    });
                }
            }
            other if !other.starts_with('-') && pos_arg.is_none() => {
                pos_arg = Some(PathBuf::from(other));
            }
            _ => {}
        }
    }

    theme_win11::load_fluent_icons();

    if folder_options {
        crate::folder_options::run_folder_options_window();
        return;
    }

    if let Some(path) = open_with {
        crate::context_menu::run_open_with_window(path);
        return;
    }

    if self_test {
        if let Err(e) = run_self_test() {
            eprintln!("[rx-fm] self-test failed: {e}");
            std::process::exit(1);
        }
        return;
    }

    let picked_output = if pick_image || save_file_name.is_some() {
        Some(Arc::new(Mutex::new(None)))
    } else {
        None
    };

    let mut app = if let Some(dir) = show_folder.or(pos_arg) {
        let target = if dir.exists() { dir } else { home_dir() };
        FmApp::new(target, true, pick_image, picked_output.clone())
    } else if desktop_arg {
        let desk = home_dir().join("Desktop");
        let target = if desk.is_dir() { desk } else { home_dir() };
        FmApp::new(target, true, pick_image, picked_output.clone())
    } else if pick_image {
        let pics = home_dir().join("Pictures");
        let target = if pics.is_dir() { pics } else { home_dir() };
        FmApp::new(target, true, true, picked_output.clone())
    } else {
        FmApp::new_home(true, false, None)
    };

    if let Some(name) = save_file_name {
        app.save_file_name = Some(InlineStr::from_str_truncate(&name));
        app.window_title_update = Some(InlineStr::from_str_truncate("Guardar como"));
    }

    let cfg = XdgWindowConfig {
        title: "Explorador de archivos",
        app_id: "rx-fm",
        width: 1100,
        height: 680,
        resizable: true,
    };
    let res = run_xdg_app_csd(cfg, app);

    if let Some(out) = picked_output {
        if let Ok(guard) = out.lock() {
            if let Some(chosen) = &*guard {
                println!("{}", chosen.to_string_lossy());
            }
        }
    }
    if let Err(e) = res {
        eprintln!("[rx-fm] {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CommandFlyout;

    fn test_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "arenade_rxfm_{tag}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn address_context_edits_clears_history_and_opens_while_editing() {
        let dir = test_temp_dir("address_context");
        let child = dir.join("Carpeta con espacios");
        std::fs::create_dir(&child).unwrap();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.navigate_to(&child);
        let current = app.tab().location.clone();
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };
        let mut input = InputState::new();
        input.pointer_pos = (300.0, 60.0);
        input.secondary_just_released = true;
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::AddressBarContext
        ));
        assert_eq!(app.tab().location, current);
        assert!(!app.location.focused);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input = InputState::new();
        input.pointer_pos = (menu.x + 20.0, menu.y + 6.0 + 2.0 * 32.0 + 16.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.flyout.is_none());
        assert!(app.location.focused);
        assert_eq!(app.location.value.as_str(), child.to_str().unwrap());

        // An active location editor must not swallow its context menu.
        input = InputState::new();
        input.pointer_pos = (300.0, 60.0);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        assert!(menu.right() <= 1100.0 && menu.bottom() <= 680.0);
        input = InputState::new();
        input.pointer_pos = (menu.x + 20.0, menu.y + 6.0 + 3.0 * 32.0 + 16.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.flyout.is_none());
        assert_eq!(app.tab().history, vec![current.clone()]);
        assert_eq!(app.tab().history_idx, 0);
        assert_eq!(app.tab().location, current);
        assert!(!app.tab().can_back());

        // With no previous navigation, the history row stays disabled.
        input = InputState::new();
        input.pointer_pos = (300.0, 60.0);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input = InputState::new();
        input.pointer_pos = (menu.x + 20.0, menu.y + 118.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.flyout.is_some());
        input = InputState::new();
        input.key_escape = true;
        render(&mut app, &input);
        assert!(app.flyout.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sidebar_expansion_requests_repaint_and_survives_other_actions() {
        let dir = test_temp_dir("sidebar_expansion");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.options.sidebar_flags[4] = false;
        app.bookmarks.clear();
        app.options.compact_view = false;
        app.volumes.clear();
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let palette = FmPalette::from_theme(&theme);
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, pos, released| {
            let mut input = InputState::new();
            input.pointer_pos = pos;
            input.pointer_just_released = released;
            arena.scope(|bump| {
                app.draw_sidebar(
                    &mut canvas,
                    &mut text,
                    &input,
                    &theme,
                    &palette,
                    bump,
                    UiRect::new(0.0, 0.0, 220.0, 680.0),
                    (1100.0, 680.0),
                    false,
                    None,
                    false,
                    &mut None,
                    false,
                );
            });
        };
        app.pending_redraw = false;
        // Two rows and two separators precede Este equipo.
        render(&mut app, (12.0, 110.0), true);
        assert!(app.this_pc_expanded);
        assert!(app.pending_redraw);
        app.pending_redraw = false;
        render(&mut app, (22.0, 141.0), true);
        assert!(app.tree_expanded.iter().any(|p| p == Path::new("/")));
        assert!(app.pending_redraw);
        render(&mut app, (500.0, 400.0), true);
        app.navigate_location(Location::Dir(dir.clone()));
        render(&mut app, (500.0, 400.0), false);
        assert!(app.this_pc_expanded);
        assert!(app
            .tree_nodes
            .iter()
            .any(|(_, n)| n.path.as_str() == "/" && n.expanded));
        render(&mut app, (22.0, 141.0), true);
        assert!(app.tree_expanded.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sidebar_does_not_auto_expand_by_default_on_navigation() {
        assert!(!crate::model::FmOptions::default().sidebar_flags[4]);
        let dir = test_temp_dir("sidebar_no_auto_expand");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.options.sidebar_flags[4] = false;
        app.this_pc_expanded = false;
        app.tree_expanded.clear();

        app.navigate_location(Location::Dir(dir.clone()));
        assert!(!app.this_pc_expanded);
        assert!(app.tree_expanded.is_empty());

        app.options.sidebar_flags[4] = true;
        app.navigate_location(Location::Dir(dir.clone()));
        assert!(app.this_pc_expanded);
        assert!(!app.tree_expanded.is_empty());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn home_background_context_opens_cascades_and_options() {
        use crate::model::FolderSubmenu;

        let dir = test_temp_dir("home_background_context");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.navigate_location(Location::Home);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };
        let mut input = InputState::new();
        input.pointer_pos = (1060.0, 605.0);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        assert!(menu.right() <= 1100.0 && menu.bottom() <= 680.0);
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 22.0);
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FolderContext {
                submenu: Some(FolderSubmenu::View),
                ..
            }
        ));
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();
        input.pointer_pos = (child.x + 20.0, child.y + 54.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert_eq!(app.view_mode, ViewMode::Content);
        assert!(app.flyout.is_none());

        input.pointer_just_released = false;
        input.secondary_just_released = true;
        input.pointer_pos = (1060.0, 605.0);
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 54.0);
        render(&mut app, &input);
        assert!(app.flyout.as_ref().unwrap().sub_rect.is_none());
        input.pointer_pos = (menu.x + 20.0, menu.bottom() - 22.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.modal, ActiveModal::None));
        assert_eq!(app.context_settings_request, Some(false));
        assert!(app.flyout.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn home_groups_extensions_and_personalization_respond_to_input() {
        use crate::model::{CommandFlyout, FolderSubmenu};
        let dir = test_temp_dir("context_menu_controls");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.navigate_location(Location::Home);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };
        let mut input = InputState::new();
        input.captured_shortcut.push_str_truncate("Control+Shift+&");
        input.captured_key_code = Some(8);
        render(&mut app, &input);
        assert_eq!(app.view_mode, ViewMode::MediumIcons);
        input = InputState::new();
        app.open_flyout_at(
            CommandFlyout::FolderContext {
                expanded: false,
                submenu: Some(FolderSubmenu::View),
            },
            UiRect::new(900.0, 500.0, 1.0, 1.0),
            276.0,
            240.0,
        );
        render(&mut app, &input);
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();
        input.pointer_pos = (child.x + 20.0, child.bottom() - 22.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.groups_collapsed_by_default);
        assert!(app.flyout.is_none());
        input = InputState::new();
        app.open_flyout_at(
            CommandFlyout::FolderContext {
                expanded: false,
                submenu: Some(FolderSubmenu::View),
            },
            UiRect::new(900.0, 500.0, 1.0, 1.0),
            276.0,
            240.0,
        );
        render(&mut app, &input);
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();
        input.pointer_pos = (child.x + 20.0, child.bottom() - 54.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(!app.groups_collapsed_by_default);
        input = InputState::new();
        app.open_flyout_at(
            CommandFlyout::FolderContext {
                expanded: false,
                submenu: Some(FolderSubmenu::Extensions),
            },
            UiRect::new(900.0, 500.0, 1.0, 1.0),
            276.0,
            240.0,
        );
        render(&mut app, &input);
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();
        input.pointer_pos = (child.x + 20.0, child.bottom() - 22.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.modal, ActiveModal::None));
        assert_eq!(app.context_settings_request, Some(true));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_context_keeps_the_cascade_clickable_near_the_window_edge() {
        use crate::model::FolderSubmenu;

        let dir = test_temp_dir("folder_context");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };

        // A fast key chord can finish before the next frame, releasing both modifiers.
        let mut shortcut = InputState::new();
        shortcut
            .captured_shortcut
            .push_str_truncate("Control+Shift+#");
        shortcut.captured_key_code = Some(4);
        shortcut.typed_text.push_str_truncate("#");
        render(&mut app, &shortcut);
        assert_eq!(app.view_mode, ViewMode::MediumIcons);
        assert!(!app.filter_active);
        app.set_view_mode(ViewMode::Details);

        let mut input = InputState::new();
        input.pointer_pos = (1060.0, 605.0);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        assert!(menu.bottom() <= input.pointer_pos.1);

        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 6.0 + 4.5 * 32.0 + 8.0);
        render(&mut app, &input);
        let flyout = app.flyout.as_ref().unwrap();
        assert!(matches!(
            flyout.kind,
            CommandFlyout::FolderContext {
                submenu: Some(FolderSubmenu::New),
                ..
            }
        ));
        let child = flyout.sub_rect.unwrap();
        assert!(child.x < menu.x);
        // Real pointer motion crosses other rows and menu padding before the child.
        for pos in [
            (menu.x + 10.0, child.y + 48.0),
            (menu.x + 1.0, menu.bottom() - 2.0),
            (menu.x - 4.0, menu.bottom() + 4.0),
        ] {
            input.pointer_pos = pos;
            render(&mut app, &input);
            assert_eq!(app.flyout.as_ref().unwrap().sub_rect, Some(child));
        }
        input.pointer_pos = (child.x + 25.0, child.y + 6.0 + 3.5 * 32.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.flyout.is_none());
        assert!(std::fs::read_dir(&dir).unwrap().any(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "txt")
        }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_item_context_menu_matches_win11_layout_and_actions() {
        use crate::model::{CommandFlyout, FolderSubmenu};

        let dir = test_temp_dir("folder_item_context");
        std::fs::create_dir_all(dir.join("subdir")).unwrap();
        std::fs::write(dir.join("note.txt"), "hello").unwrap();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.active_entries().filtered("").len() != 2 {
            assert!(Instant::now() < deadline, "directory load stalled");
            app.poll_background();
            std::thread::yield_now();
        }
        app.set_view_mode(ViewMode::Details);
        app.options.compact_view = false;

        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };

        let row_x = app.sidebar_width + 40.0;
        let row0_y = TOP_CHROME_H + 32.0 + 14.0;
        let row1_y = TOP_CHROME_H + 32.0 + 28.0 + 14.0;

        let mut input = InputState::new();
        render(&mut app, &input);

        // Right-clicking a folder opens FolderItemContext.
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FolderItemContext { submenu: None, .. }
        ));
        let menu = app.flyout.as_ref().unwrap().main_rect;

        // Hovering "Comprimir en" (row index 4) opens the Compress submenu.
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 50.0 + 8.0 + 6.0 + 4.5 * 32.0);
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FolderItemContext {
                submenu: Some(FolderSubmenu::Compress),
                ..
            }
        ));
        assert!(app.flyout.as_ref().unwrap().sub_rect.is_some());

        // Hovering "Extensiones de aplicaciones" (after 8 rows + 1 divider) opens Extensions.
        input.pointer_pos = (
            menu.x + 20.0,
            menu.y + 50.0 + 8.0 + 6.0 + 8.0 * 32.0 + 8.0 + 0.5 * 32.0,
        );
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FolderItemContext {
                submenu: Some(FolderSubmenu::Extensions),
                ..
            }
        ));
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();
        input.pointer_pos = (child.x + 20.0, child.bottom() - 22.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert_eq!(app.context_settings_request, Some(true));
        assert!(app.flyout.is_none());

        // Re-open and click "Cortar" in the top action bar.
        input = InputState::new();
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 25.0, menu.y + 20.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.clipboard, Some(ClipboardOp::Cut(_))));
        assert!(app.flyout.is_none());

        // Re-open and click "Cambiar nombre" in the top action bar.
        input = InputState::new();
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 6.0 + 362.0 * 0.60, menu.y + 20.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.inline_rename.is_some());
        assert!(app.flyout.is_none());
        app.inline_rename = None;

        // Right-clicking a regular file still opens FileContext.
        input = InputState::new();
        input.pointer_pos = (row_x, row1_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FileContext { .. }
        ));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_context_menu_open_with_favorites_and_modal() {
        use crate::context_menu::OpenWithApp;
        use crate::model::{CommandFlyout, FolderSubmenu};

        let dir = test_temp_dir("file_item_context");
        let file_path = dir.join("sample.txt");
        std::fs::write(&file_path, "hello").unwrap();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.open_with_apps = vec![
            OpenWithApp {
                id: InlineStr::from_str_truncate("editor-a.desktop"),
                name: InlineStr::from_str_truncate("Editor A"),
                desktop_path: InlineStr::from_str_truncate(
                    "/usr/share/applications/editor-a.desktop",
                ),
                exec: InlineStr::from_str_truncate("editor-a %f"),
                icon: InlineStr::from_str_truncate("text-editor"),
                is_default: true,
                is_suggested: true,
            },
            OpenWithApp {
                id: InlineStr::from_str_truncate("editor-b.desktop"),
                name: InlineStr::from_str_truncate("Editor B"),
                desktop_path: InlineStr::from_str_truncate(
                    "/usr/share/applications/editor-b.desktop",
                ),
                exec: InlineStr::from_str_truncate("editor-b %f"),
                icon: InlineStr::from_str_truncate("text-editor"),
                is_default: false,
                is_suggested: true,
            },
            OpenWithApp {
                id: InlineStr::from_str_truncate("extra-c.desktop"),
                name: InlineStr::from_str_truncate("Extra C"),
                desktop_path: InlineStr::from_str_truncate(
                    "/usr/share/applications/extra-c.desktop",
                ),
                exec: InlineStr::from_str_truncate("extra-c %f"),
                icon: InlineStr::from_str_truncate("applications-other"),
                is_default: false,
                is_suggested: false,
            },
        ];

        let deadline = Instant::now() + Duration::from_secs(5);
        while app.active_entries().filtered("").len() != 1 {
            assert!(Instant::now() < deadline, "directory load stalled");
            app.poll_background();
            std::thread::yield_now();
        }
        app.set_view_mode(ViewMode::Details);
        app.options.compact_view = false;

        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump));
        };

        let row_x = app.sidebar_width + 40.0;
        let row0_y = TOP_CHROME_H + 32.0 + 14.0;
        let mut input = InputState::new();
        render(&mut app, &input);

        // Right-clicking a file opens FileContext.
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FileContext { submenu: None, .. }
        ));
        let menu = app.flyout.as_ref().unwrap().main_rect;

        // Hovering "Abrir con" (row index 1) opens OpenWith submenu.
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 50.0 + 8.0 + 6.0 + 1.5 * 32.0);
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FileContext {
                submenu: Some(FolderSubmenu::OpenWith),
                ..
            }
        ));
        let child = app.flyout.as_ref().unwrap().sub_rect.unwrap();

        // Clicking "Elegir otra aplicación" opens ActiveModal::OpenWith.
        input.pointer_pos = (child.x + 20.0, child.bottom() - 22.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.modal, ActiveModal::OpenWith { .. }));
        assert!(app.flyout.is_none());

        // Escape closes the modal.
        input = InputState::new();
        input.key_escape = true;
        render(&mut app, &input);
        assert!(matches!(app.modal, ActiveModal::None));

        // Re-open FileContext, hover "Comprimir en" (row index 3).
        input = InputState::new();
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 20.0, menu.y + 50.0 + 8.0 + 6.0 + 3.5 * 32.0);
        render(&mut app, &input);
        assert!(matches!(
            app.flyout.as_ref().unwrap().kind,
            CommandFlyout::FileContext {
                submenu: Some(FolderSubmenu::Compress),
                ..
            }
        ));

        // Click "Agregar a Favoritos" (row index 4).
        input.pointer_pos = (menu.x + 20.0, menu.y + 50.0 + 8.0 + 6.0 + 4.5 * 32.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(app.favorite_files.contains(&file_path));
        assert!(app.flyout.is_none());

        // Re-open FileContext and click "Compartir" (4th of 5 buttons in top bar).
        input = InputState::new();
        input.pointer_pos = (row_x, row0_y);
        input.secondary_just_released = true;
        render(&mut app, &input);
        let menu = app.flyout.as_ref().unwrap().main_rect;
        input.secondary_just_released = false;
        input.pointer_pos = (menu.x + 6.0 + 362.0 * 0.72, menu.y + 20.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.modal, ActiveModal::Share(_)));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn view_preference_is_saved_when_explorer_closes() {
        let dir = test_temp_dir("view_preference");
        let path = dir.join("settings/rx-fm-view");
        let mut preference = ViewPreference {
            path: path.clone(),
            writer: None,
        };
        assert_eq!(preference.load(), None);
        preference.save(ViewMode::List);
        preference.save(ViewMode::Tiles);
        drop(preference);

        let preference = ViewPreference { path, writer: None };
        assert_eq!(preference.load(), Some(ViewMode::Tiles));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filtering_replaces_old_selection_and_keeps_arrows_working() {
        let dir = test_temp_dir("filter_navigation");
        for name in ["old.txt", "result-a.txt", "result-b.txt"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.active_entries().filtered("").len() != 3 {
            assert!(Instant::now() < deadline, "directory load stalled");
            app.poll_background();
            std::thread::yield_now();
        }
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        app.set_view_mode(ViewMode::Details);
        app.multi_selected = vec![dir.join("old.txt")];
        app.selection_explicit = true;
        app.tab_mut().selected_idx = 2;
        let mut input = InputState::new();
        input.typed_text.push_str_truncate("result");
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(app.filter_active);
        assert!(app.multi_selected.is_empty());
        assert!(!app.selection_explicit);
        assert_eq!(app.selected_entry().unwrap().name.as_str(), "result-a.txt");
        input = InputState::new();
        input.key_down = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.selected_entry().unwrap().name.as_str(), "result-b.txt");
        input.key_down = false;
        input.key_up = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.selected_entry().unwrap().name.as_str(), "result-a.txt");
        input.key_up = false;
        input.key_down = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        input.key_down = false;
        input.key_backspace = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.tab().selected_idx, 0);
        assert_eq!(app.selected_entry().unwrap().name.as_str(), "result-a.txt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn modified_arrows_preserve_selection_and_shift_ranges_keep_the_anchor() {
        let dir = test_temp_dir("modified_selection");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.active_entries().filtered("").len() != 4 {
            assert!(Instant::now() < deadline, "directory load stalled");
            app.poll_background();
            std::thread::yield_now();
        }
        let ids = app.active_entries().filtered("");
        app.tab_mut().selected_idx = 0;
        let mut input = InputState::new();
        input.mod_shift = true;
        app.move_file_focus(&ids, 2, &input);
        assert_eq!(app.effective_selected_paths().len(), 3);
        app.move_file_focus(&ids, 1, &input);
        assert_eq!(app.effective_selected_paths().len(), 2);
        assert_eq!(app.last_anchor_idx, Some(0));
        let selection = app.effective_selected_paths();
        input.mod_shift = false;
        input.mod_ctrl = true;
        app.move_file_focus(&ids, 3, &input);
        assert_eq!(app.effective_selected_paths(), selection);
        assert_eq!(app.tab().selected_idx, 3);
        input.mod_shift = true;
        app.move_file_focus(&ids, 2, &input);
        assert_eq!(app.effective_selected_paths().len(), 4);
        input.mod_ctrl = false;
        input.mod_shift = false;
        app.move_file_focus(&ids, 1, &input);
        assert_eq!(app.effective_selected_paths(), vec![dir.join("b.txt")]);
        assert_eq!(app.last_anchor_idx, Some(1));
        app.extend_file_selection(&ids, 3, false);
        assert_eq!(app.effective_selected_paths().len(), 3);
        app.extend_file_selection(&ids, 2, false);
        assert_eq!(app.effective_selected_paths().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn arrow_navigation_moves_one_file_per_frame() {
        let dir = test_temp_dir("arrow_navigation");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app
            .active_entries()
            .filtered(app.tab().entry_filter())
            .len()
            != 4
        {
            assert!(Instant::now() < deadline, "directory load stalled");
            app.poll_background();
            std::thread::yield_now();
        }
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        for mode in [ViewMode::Details, ViewMode::List, ViewMode::Content] {
            app.set_view_mode(mode);
            app.tab_mut().selected_idx = 0;
            let mut input = InputState::new();
            input.key_down = true;
            for expected in [1, 2, 3, 3] {
                arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
                assert_eq!(app.tab().selected_idx, expected, "{mode:?} down");
            }
            input.key_down = false;
            input.key_up = true;
            for expected in [2, 1, 0, 0] {
                arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
                assert_eq!(app.tab().selected_idx, expected, "{mode:?} up");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_file_job_leaves_ui_free_and_applies_completion() {
        let dir = test_temp_dir("async_file_job");
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.file_worker = Some(start_file_worker());
        let (release, gate) = std::sync::mpsc::channel();
        let (finished, done) = std::sync::mpsc::channel();
        app.create_in_folder(dir.clone(), true, move |dir| {
            gate.recv().unwrap();
            let result = fs_ops::create_unique_folder(dir);
            let _ = finished.send(());
            result
        });
        assert!(!app.file_job_available());
        assert!(app.inline_rename.is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !app.file_job_available() && Instant::now() < deadline {
            app.poll_background();
            std::thread::yield_now();
        }
        assert!(app.file_job_available());
        assert!(app.inline_rename.is_some());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn create_and_paste_files_from_home() {
        let home = test_temp_dir("file_actions");
        let source_dir = home.join("origen");
        std::fs::create_dir(&source_dir).unwrap();
        let copy = source_dir.join("café #1.txt");
        let cut = source_dir.join("mover.txt");
        std::fs::write(&copy, "copiar").unwrap();
        std::fs::write(&cut, "mover").unwrap();
        let mut app = FmApp::with_home_trash(home.clone(), home.clone(), home.join("trash"), false);

        app.navigate_location(Location::Home);
        app.action_create_folder();
        assert!(home.join("Nueva carpeta").is_dir());
        assert_eq!(app.tab().location, Location::Dir(home.clone()));

        app.navigate_location(Location::Home);
        app.clipboard = Some(ClipboardOp::Copy(vec![copy.clone()]));
        app.perform_paste();
        assert_eq!(
            std::fs::read_to_string(home.join("café #1.txt")).unwrap(),
            "copiar"
        );
        assert!(copy.is_file());

        app.clipboard = Some(ClipboardOp::Cut(vec![
            cut.clone(),
            source_dir.join("ausente"),
        ]));
        app.perform_paste();
        assert!(!cut.exists());
        assert_eq!(
            std::fs::read_to_string(home.join("mover.txt")).unwrap(),
            "mover"
        );
        assert_eq!(
            app.clipboard,
            Some(ClipboardOp::Cut(vec![source_dir.join("ausente")]))
        );

        app.navigate_to(&source_dir);
        app.clipboard = Some(ClipboardOp::Copy(vec![source_dir.clone()]));
        app.perform_paste();
        assert!(!source_dir.join("origen").exists());

        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn typing_in_home_searches_nested_files_and_escape_restores_home() {
        let home = test_temp_dir("home_search");
        let documents = home.join("Documents");
        let hidden = home.join(".hidden");
        std::fs::create_dir(&documents).unwrap();
        std::fs::create_dir(&hidden).unwrap();
        let report = documents.join("Informe.pdf");
        std::fs::write(&report, b"").unwrap();
        std::fs::write(hidden.join("Informe privado.pdf"), b"").unwrap();

        let mut app = FmApp::with_home_trash(home.clone(), home.clone(), home.join("trash"), false);
        app.navigate_location(Location::Home);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_breeze();
        let mut arena = CycleArena::new();
        let mut frame = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, input, &theme, bump));
            });
        };

        let mut input = InputState::new();
        input.typed_text.push_str_truncate("informe");
        frame(&mut app, &input);
        assert!(app.filter_active);
        assert_eq!(app.tab().query.as_str(), "informe");
        assert_eq!(app.active_entries().len(), 1);
        assert_eq!(
            Path::new(app.selected_entry().unwrap().path.as_str()),
            report
        );

        input.end_frame();
        input.key_escape = true;
        frame(&mut app, &input);
        assert_eq!(app.tab().location, Location::Home);
        assert!(!app.tab().searching_home());
        assert!(!app.filter_active);
        assert!(app.tab().query.is_empty());
        assert!(app.active_entries().is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let dir = test_temp_dir("zero_growth");
        std::fs::create_dir_all(dir.join("Proyectos")).unwrap();
        std::fs::write(dir.join("Informe.pdf"), b"pdf").unwrap();
        std::fs::write(dir.join("Notas.txt"), b"hola").unwrap();

        let mut app = FmApp::new_home(false, false, None);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_breeze();
        let mut arena = CycleArena::new();

        // Warmup Home, ThisPc, and Dir
        for loc in [Location::Home, Location::ThisPc, Location::Dir(dir.clone())] {
            app.navigate_location(loc);
            for _ in 0..3 {
                arena.scope(|bump| {
                    assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
                });
            }
        }

        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_grid_uses_last_complete_row_and_draws_partial_row() {
        let dir = test_temp_dir("grid_visible_rows");
        for i in 0..42 {
            std::fs::create_dir(dir.join(format!("folder_{i:02}"))).unwrap();
        }
        let mut app = FmApp::new(dir.clone(), false, false, None);
        app.view_mode = ViewMode::ExtraLargeIcons;
        let mut canvas = SurfaceCanvas::new(880, 560).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let palette = FmPalette::from_theme(&theme);
        let mut arena = CycleArena::new();
        for height in [524.0, 400.0] {
            app.motion_regions.clear();
            arena.scope(|bump| {
                let count = app.draw_main_content(
                    &mut canvas,
                    &mut text,
                    &InputState::new(),
                    &theme,
                    &palette,
                    bump,
                    UiRect::new(0.0, 0.0, 880.0, height),
                    false,
                    None,
                    false,
                    &mut None,
                    false,
                );
                assert_eq!(count, 42);
            });
            let third_row = app
                .motion_regions
                .iter()
                .filter(|(_, r)| r.y == 348.0)
                .map(|(_, r)| *r)
                .collect::<Vec<_>>();
            assert_eq!(third_row.len(), 5, "third row missing at height {height}");
            assert!(third_row.iter().all(|r| r.bottom() <= height));
            assert_eq!(third_row[0].h, if height == 524.0 { 160.0 } else { 52.0 });
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn idle_frame_does_not_retrigger_poll_background_redraw() {
        let dir = test_temp_dir("idle_poll");
        std::fs::write(dir.join("archivo.txt"), b"ok").unwrap();

        let mut app = FmApp::new_home(false, false, None);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        for loc in [Location::Home, Location::Dir(dir.clone())] {
            app.navigate_location(loc);
            app.on_resize(1100, 680);
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
            assert!(!app.poll_background());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn motion_within_row_is_idle_and_scroll_retains_magnitude() {
        let dir = test_temp_dir("motion_scroll");
        for i in 0..30 {
            std::fs::write(dir.join(format!("item_{i:02}.txt")), b"x").unwrap();
        }
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        let idle_in = InputState::new();
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &idle_in, &theme, bump));
        });

        let row = *app
            .motion_regions
            .iter()
            .map(|(_, r)| r)
            .find(|r| r.x > app.sidebar_width && r.y > TOP_CHROME_H + 30.0)
            .expect("content row motion region");

        let p1 = (row.x + 12.0, row.y + row.h * 0.5);
        let p2 = (row.x + 28.0, row.y + row.h * 0.5);
        assert!(!app.motion_redraw(p1, p2));

        let cached_before = rc_ptr_addr(&app);
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &idle_in, &theme, bump));
        });
        assert_eq!(rc_ptr_addr(&app), cached_before);

        let mut scroll_in = InputState::new();
        scroll_in.pointer_pos = p2;
        scroll_in.scroll_delta_y = 7.0;
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &scroll_in, &theme, bump));
        });
        assert_eq!(app.tab().scroll_offset, 7);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rc_ptr_addr(app: &FmApp) -> usize {
        let rc = app.active_entries().filtered("");
        std::rc::Rc::as_ptr(&rc) as *const () as usize
    }

    #[test]
    fn add_gtk_bookmark_inserts_at_exact_index_and_persists_across_reloads() {
        let fake_home = test_temp_dir("bm_persist");
        let trash = fake_home.join(".local/share/Trash/files");
        let docs = fake_home.join("Documents");
        let down = fake_home.join("Downloads");
        let pics = fake_home.join("Pictures");
        let proj = fake_home.join("Proyectos");
        for d in [&trash, &docs, &down, &pics, &proj] {
            std::fs::create_dir_all(d).unwrap();
        }
        fs_ops::add_gtk_bookmark_in(&fake_home, &trash, &proj, 1).unwrap();
        let mut out = FixedSlotArena::new();
        load_places_and_bookmarks_for(&fake_home, &trash, &mut out);
        let bms: Vec<_> = out
            .iter()
            .filter(|(_, b)| b.is_bookmark)
            .map(|(_, b)| PathBuf::from(b.path.as_str()))
            .collect();
        assert_eq!(bms[0], docs);
        assert_eq!(bms[1], proj);
        assert_eq!(bms[2], down);
        assert_eq!(bms[3], pics);
        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn bookmark_three_zone_hit_testing_and_wayland_dnd_line() {
        let fake_home = test_temp_dir("bm_zones");
        let trash = fake_home.join(".local/share/Trash/files");
        let docs = fake_home.join("Documents");
        let down = fake_home.join("Downloads");
        let pics = fake_home.join("Pictures");
        for d in [&trash, &docs, &down, &pics] {
            std::fs::create_dir_all(d).unwrap();
        }

        let mut app = FmApp::with_home_trash(docs.clone(), fake_home.clone(), trash.clone(), false);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        // Render baseline to populate drop_zones
        let idle = InputState::new();
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &idle, &theme, bump));
        });

        let down_zone = app
            .drop_zones
            .iter()
            .map(|(_, z)| z)
            .find(|z| match &z.target {
                DropTarget::Dir { path, .. } => Path::new(path.as_str()) == down,
                _ => false,
            })
            .copied()
            .expect("Downloads row zone");

        // Trigger active bookmark drag + pointer release away from bookmarks checks reorder badge
        app.dnd_hover_pos = Some((down_zone.rect.x + 20.0, down_zone.rect.y + 1.0));
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &idle, &theme, bump));
        });
        let top_hit = app
            .drop_zones
            .iter()
            .find(|(_, z)| {
                !z.is_pane_fallback
                    && z.rect
                        .contains(down_zone.rect.x + 20.0, down_zone.rect.y + 1.0)
            })
            .map(|(_, z)| z.target);
        assert_eq!(top_hit, Some(DropTarget::PinBookmark { index: 1 }));

        app.dnd_hover_pos = Some((down_zone.rect.x + 20.0, down_zone.rect.bottom() - 1.0));
        let bot_hit = app
            .drop_zones
            .iter()
            .find(|(_, z)| {
                !z.is_pane_fallback
                    && z.rect
                        .contains(down_zone.rect.x + 20.0, down_zone.rect.bottom() - 1.0)
            })
            .map(|(_, z)| z.target);
        assert_eq!(bot_hit, Some(DropTarget::PinBookmark { index: 2 }));

        app.dnd_hover_pos = None;
        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn bookmark_reorder_draws_divider_line_and_floating_preview_card() {
        let fake_home = test_temp_dir("bm_card");
        let trash = fake_home.join(".local/share/Trash/files");
        let docs = fake_home.join("Documents");
        let down = fake_home.join("Downloads");
        let pics = fake_home.join("Pictures");
        for d in [&trash, &docs, &down, &pics] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut app = FmApp::with_home_trash(docs.clone(), fake_home.clone(), trash.clone(), false);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        let idle = InputState::new();
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &idle, &theme, bump));
        });

        let down_rect = app
            .drop_zones
            .iter()
            .map(|(_, z)| z)
            .find(|z| match &z.target {
                DropTarget::Dir { path, .. } => Path::new(path.as_str()) == down,
                _ => false,
            })
            .expect("Downloads zone")
            .rect;

        app.bookmark_drag = Some(BookmarkDragState {
            path: pics,
            label: InlineStr::from_str_truncate("Imágenes"),
            icon: "folder-pictures",
            start_y: down_rect.bottom() + 20.0,
            active: true,
        });
        let drag_pt = (down_rect.x + 40.0, down_rect.y + 1.0);
        let mut drag_in = InputState::new();
        drag_in.pointer_pressed = true;
        drag_in.pointer_pos = drag_pt;

        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &drag_in, &theme, bump));
        });

        let bx = (drag_pt.0 + 14.0).clamp(8.0, 1100.0 - 224.0);
        let by = (drag_pt.1 + 14.0).clamp(8.0, 680.0 - 42.0);
        let px = canvas
            .pixmap()
            .pixel((bx + 108.0) as u32, by as u32)
            .expect("badge top border px");
        assert_eq!(
            (px.red(), px.green(), px.blue()),
            (theme.accent.r, theme.accent.g, theme.accent.b)
        );

        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn bookmark_drag_release_requests_pending_redraw_and_clears_divider() {
        let fake_home = test_temp_dir("bm_release");
        let trash = fake_home.join(".local/share/Trash/files");
        let docs = fake_home.join("Documents");
        let down = fake_home.join("Downloads");
        for d in [&trash, &docs, &down] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut app = FmApp::with_home_trash(docs.clone(), fake_home.clone(), trash, false);
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        app.bookmark_drag = Some(BookmarkDragState {
            path: down,
            label: InlineStr::from_str_truncate("Descargas"),
            icon: "folder-download",
            start_y: 260.0,
            active: true,
        });
        let mut rel_in = InputState::new();
        rel_in.pointer_pressed = false;
        rel_in.pointer_just_released = true;
        rel_in.pointer_pos = (400.0, 300.0);

        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &rel_in, &theme, bump));
        });
        assert!(app.bookmark_drag.is_none());
        assert!(app.pending_redraw);

        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn clicking_files_releases_search_focus_for_clipboard_shortcuts() {
        check_file_clipboard_shortcuts(false, false);
    }

    #[test]
    fn enter_opens_filtered_result_once_in_home_and_directories() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("target-folder");
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        let image = base.path().join("sample.png");
        std::fs::write(&image, b"test").unwrap();
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::default();
        for home in [false, true] {
            for mode in ViewMode::ALL {
                for (query, expected, is_dir) in
                    [("target-folder", &folder, true), ("sample", &image, false)]
                {
                    let mut app = FmApp::with_home_trash(
                        base.path().to_path_buf(),
                        base.path().to_path_buf(),
                        base.path().join("trash"),
                        false,
                    );
                    if home {
                        app.navigate_location(Location::Home);
                    }
                    app.set_view_mode(mode);
                    app.pick_image_mode = !is_dir;
                    let picked = Arc::new(Mutex::new(None));
                    app.picked_output = Some(Arc::clone(&picked));
                    let mut input = InputState::new();
                    input.typed_text.push_str_truncate(query);
                    arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
                    assert_eq!(
                        Path::new(app.selected_entry().unwrap().path.as_str()),
                        expected
                    );
                    input = InputState::new();
                    input.key_enter = true;
                    input.captured_shortcut = InlineStr::from_str_truncate("Return");
                    arena.scope(|bump| {
                        app.frame(&mut canvas, &mut text, &input, &theme, bump);
                    });
                    if is_dir {
                        assert_eq!(app.tab().cwd, *expected, "{mode:?}, home={home}");
                        assert!(app.tab().query.is_empty());
                    } else {
                        assert!(app.should_exit, "{mode:?}, home={home}");
                        assert_eq!(picked.lock().unwrap().as_ref(), Some(expected));
                    }
                }
            }
        }
    }

    #[test]
    fn recent_files_select_in_the_click_frame_and_support_keyboard_scrolling() {
        let base = tempfile::tempdir().unwrap();
        let mut app = FmApp::new(base.path().to_path_buf(), false, false, None);
        app.navigate_location(Location::Home);
        app.bookmarks.clear();
        app.recent_files = (0..40)
            .map(|i| RecentEntry {
                name: InlineStr::from_str_truncate(&format!("recent-{i:02}")),
                path: base.path().join(format!("recent-{i:02}")),
                parent_label: InlineStr::from_str_truncate("Test"),
                accessed_secs: 0,
                is_dir: true,
            })
            .collect();
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::default();
        let mut input = InputState::new();
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        let rows: Vec<_> = app
            .motion_regions
            .iter()
            .map(|(_, rect)| *rect)
            .filter(|rect| rect.x > app.sidebar_width && rect.w > 600.0 && rect.h == 28.0)
            .collect();
        assert!(rows.len() > 2);
        let row = rows[1];
        input.pointer_pos = (row.x + row.w - 30.0, row.y + 14.0);
        input.pointer_just_pressed = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.tab().selected_idx, 1);
        let clicked_pixel = canvas
            .pixmap()
            .pixel(input.pointer_pos.0 as u32, input.pointer_pos.1 as u32);
        input.pointer_just_pressed = false;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(
            clicked_pixel,
            canvas
                .pixmap()
                .pixel(input.pointer_pos.0 as u32, input.pointer_pos.1 as u32)
        );
        input = InputState::new();
        input.key_down = true;
        for expected in 2..40 {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
            assert_eq!(app.tab().selected_idx, expected);
        }
        assert!(app.tab().scroll_offset > 0);
        input.key_down = false;
        input.key_up = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.tab().selected_idx, 38);
        input.key_up = false;
        input.key_enter = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert_eq!(app.tab().cwd, base.path().join("recent-38"));
    }

    #[test]
    fn returning_to_parent_selects_and_reveals_departed_folder() {
        let base = tempfile::tempdir().unwrap();
        let parent = base.path();
        for index in 0..80 {
            std::fs::create_dir(parent.join(format!("folder-{index:02}"))).unwrap();
        }
        let child = parent.join("folder-79");
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        for background in [false, true] {
            let mut app = FmApp::new(parent.to_path_buf(), false, false, None);
            if background {
                app.entries = directory::Directory::new(true);
                app.reload_dir();
            }
            for mode in ViewMode::ALL {
                app.set_view_mode(mode);
                for backspace in [false, true] {
                    app.navigate_to(&child);
                    if backspace {
                        let mut input = InputState::new();
                        input.captured_shortcut = InlineStr::from_str_truncate("BackSpace");
                        arena.scope(|bump| {
                            app.frame(&mut canvas, &mut text, &input, &Theme::default(), bump)
                        });
                    } else {
                        app.navigate_back();
                    }
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while app.active_entries().pending {
                        assert!(Instant::now() < deadline, "directory load stalled");
                        app.poll_background();
                        std::thread::yield_now();
                    }
                    arena.scope(|bump| {
                        app.frame(
                            &mut canvas,
                            &mut text,
                            &InputState::new(),
                            &Theme::default(),
                            bump,
                        )
                    });
                    assert_eq!(app.tab().cwd, parent);
                    assert_eq!(app.effective_selected_paths(), vec![child.clone()]);
                    assert_eq!(
                        app.selected_entry().unwrap().path.as_str(),
                        child.to_str().unwrap()
                    );
                    assert!(
                        app.tab().scroll_offset > 0,
                        "{mode:?}, background={background}"
                    );
                }
            }
        }
    }

    #[test]
    fn keyboard_and_filtered_selection_copy_cut_paste_once() {
        check_file_clipboard_shortcuts(false, true);
    }

    #[test]
    #[ignore = "requires an isolated Wayland compositor and wl-clipboard"]
    fn wayland_file_clipboard_shortcuts() {
        check_file_clipboard_shortcuts(true, false);
        check_file_clipboard_shortcuts(true, true);
    }

    fn check_file_clipboard_shortcuts(live_clipboard: bool, keyboard_selection: bool) {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("source");
        let destination = base.path().join("destination");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        let path = source.join("clipboard.txt");
        std::fs::write(&path, b"clipboard regression").unwrap();
        let folder = source.join("clipboard-folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("nested.txt"), b"nested regression").unwrap();
        let mut app = FmApp::new(source.clone(), false, false, None);
        if live_clipboard {
            app.live_system = true;
            app.file_worker = Some(start_file_worker());
        }
        app.filter_active = true;
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let mut render = |app: &mut FmApp, input: &InputState| {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, input, &Theme::default(), bump));
            });
        };
        render(&mut app, &InputState::new());
        let mut input = InputState::new();
        if keyboard_selection {
            input.typed_text.push_str_truncate("clipboard");
            render(&mut app, &input);
            input = InputState::new();
            input.key_down = true;
            render(&mut app, &input);
            assert!(app.filter_active);
            assert_eq!(app.effective_selected_paths(), vec![path.clone()]);
        } else {
            let row = *app
                .motion_regions
                .iter()
                .map(|(_, r)| r)
                .find(|r| r.x > app.sidebar_width && r.y > TOP_CHROME_H + 30.0)
                .expect("file row");
            input.pointer_pos = (row.x + 12.0, row.y + row.h * 0.5);
            input.pointer_pressed = true;
            input.pointer_just_pressed = true;
            render(&mut app, &input);
            input.pointer_pressed = false;
            input.pointer_just_pressed = false;
            input.pointer_just_released = true;
            render(&mut app, &input);
            assert!(!app.filter_active);
            assert_eq!(app.effective_selected_paths(), vec![folder.clone()]);
        }
        let selected = if keyboard_selection { &path } else { &folder };
        let pasted = destination.join(selected.file_name().unwrap());
        fn settle(app: &mut FmApp) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !app.file_job_available() {
                assert!(Instant::now() < deadline, "clipboard operation stalled");
                app.poll_background();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        for shortcut in ["Control+C", "Control+X"] {
            input = InputState::new();
            input.mod_ctrl = !keyboard_selection;
            input.captured_shortcut = InlineStr::from_str_truncate(shortcut);
            render(&mut app, &input);
            assert!(app.clipboard.is_some());
            app.navigate_to(&destination);
            input.captured_shortcut = InlineStr::from_str_truncate("Control+V");
            render(&mut app, &input);
            settle(&mut app);
            assert_eq!(
                std::fs::read(if keyboard_selection {
                    pasted.clone()
                } else {
                    pasted.join("nested.txt")
                })
                .unwrap(),
                if keyboard_selection {
                    b"clipboard regression".as_slice()
                } else {
                    b"nested regression".as_slice()
                }
            );
            if shortcut == "Control+C" {
                assert!(selected.exists());
                if keyboard_selection {
                    std::fs::remove_file(&pasted).unwrap();
                } else {
                    std::fs::remove_dir_all(&pasted).unwrap();
                }
                app.navigate_to(&source);
                app.multi_selected = vec![selected.clone()];
                app.selection_explicit = true;
                app.filter_active = keyboard_selection;
            } else {
                assert!(!selected.exists());
            }
        }
    }

    #[test]
    fn refresh_works_while_search_is_focused_and_cut_is_tracked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha.txt");
        std::fs::write(&path, b"hello").unwrap();
        let mut app = FmApp::new(dir.path().to_path_buf(), false, false, None);
        app.multi_selected = vec![path.clone()];
        app.selection_explicit = true;
        app.action_cut_selected();
        assert_eq!(app.clipboard, Some(ClipboardOp::Cut(vec![path.clone()])));
        app.filter_active = true;
        std::fs::remove_file(path).unwrap();
        let mut input = InputState::new();
        input.captured_shortcut = InlineStr::from_str_truncate("F5");
        let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &input, &Theme::default(), bump));
        });
        assert!(app.active_entries().is_empty());
    }

    #[test]
    fn win11_inline_rename_selects_stem_only_and_csd_resize_edges_hit_cleanly() {
        let ir = InlineRenameState::new(
            PathBuf::from("/tmp/presupuesto_final.pdf"),
            false,
            "presupuesto_final.pdf",
        );
        assert_eq!(ir.anchor, 0);
        assert_eq!(ir.cursor, "presupuesto_final".chars().count());

        let folder_ir = InlineRenameState::new(PathBuf::from("/tmp/mis.docs"), true, "mis.docs");
        assert_eq!(folder_ir.cursor, "mis.docs".chars().count());

        assert_eq!(
            hit_test_resize_edge(1.0, 1.0, 1100.0, 680.0, false, true).map(|(e, _)| e),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            hit_test_resize_edge(1098.0, 678.0, 1100.0, 680.0, false, true).map(|(e, _)| e),
            Some(ResizeEdge::BottomRight)
        );
        assert!(hit_test_resize_edge(1.0, 1.0, 1100.0, 680.0, true, true).is_none());
        assert!(hit_test_resize_edge(500.0, 300.0, 1100.0, 680.0, false, true).is_none());
    }

    #[test]
    #[ignore]
    fn dump_win11_visual_previews() {
        let out_dir = PathBuf::from("/tmp/rx-fm-visual-check");
        let _ = std::fs::remove_dir_all(&out_dir);
        std::fs::create_dir_all(&out_dir).unwrap();

        let demo_dir = test_temp_dir("visual_demo");
        let docs = demo_dir.join("Documentos");
        let imgs = demo_dir.join("Imágenes");
        let proj = demo_dir.join("Proyectos");
        let music = demo_dir.join("Música");
        let vids = demo_dir.join("Vídeos");
        let dl = demo_dir.join("Descargas");
        let desk = demo_dir.join("Desktop");
        let trash = demo_dir.join(".local/share/Trash/files");
        for d in [&docs, &imgs, &proj, &music, &vids, &dl, &desk, &trash] {
            std::fs::create_dir_all(d).unwrap();
        }
        for (i, d) in [&dl, &docs, &imgs, &music, &vids, &proj].iter().enumerate() {
            let _ = fs_ops::add_gtk_bookmark_in(&demo_dir, &trash, d, i);
        }
        let sample_png = demo_dir.join("Captura_Win11.png");
        let img = image::RgbaImage::from_pixel(160, 110, image::Rgba([45, 130, 220, 255]));
        img.save_with_format(&sample_png, image::ImageFormat::Png)
            .unwrap();
        let photo_jpg = demo_dir.join("Wallpaper_Montaña.jpg");
        image::RgbImage::from_pixel(160, 110, image::Rgb([220, 115, 65]))
            .save_with_format(&photo_jpg, image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(
            demo_dir.join("Informe_Trimestral_2026.pdf"),
            b"%PDF-1.7 sample",
        )
        .unwrap();
        std::fs::write(demo_dir.join("Presupuesto_ArenaDE.xlsx"), b"xlsx").unwrap();
        std::fs::write(
            demo_dir.join("notas_reunion.txt"),
            b"Notas importantes de Sprint\n- Redisenar rx-fm a Win11",
        )
        .unwrap();
        std::fs::write(demo_dir.join("codigo_fuente.zip"), b"PK\x05\x06").unwrap();

        // Populate a real image in thumbs cache manually? No, live app uses ThumbCache or icons.
        let light_theme = Theme::lxqt_breeze();
        let dark_cfg = ArenaConfig::load_or_default();
        let dark_theme = dark_cfg.theme;

        let render_save = |app: &mut FmApp, theme: &Theme, filename: &str| {
            let mut canvas = SurfaceCanvas::new(1100, 680).unwrap();
            let mut text = TextEngine::new();
            let input = InputState::new();
            let mut arena = CycleArena::new();
            for _ in 0..2 {
                arena.scope(|bump| {
                    assert!(app.frame(&mut canvas, &mut text, &input, theme, bump));
                });
            }
            canvas
                .pixmap()
                .save_png(out_dir.join(filename))
                .expect("save preview png");
        };

        for (tag, theme) in [("light", &light_theme), ("dark", &dark_theme)] {
            let mut app =
                FmApp::with_home_trash(demo_dir.clone(), demo_dir.clone(), trash.clone(), false);
            app.icons.set_theme("ArenaDE-Cobre");
            app.volumes = vec![
                VolumeInfo {
                    label: InlineStr::from_str_truncate("Windows (C:)"),
                    mount_point: InlineStr::from_str_truncate("/"),
                    avail_bytes: 185 * 1024 * 1024 * 1024,
                    total_bytes: 476 * 1024 * 1024 * 1024,
                    is_removable: false,
                    is_network: false,
                    is_optical: false,
                    mounted: true,
                    udisks_idx: None,
                },
                VolumeInfo {
                    label: InlineStr::from_str_truncate("Datos (D:)"),
                    mount_point: InlineStr::from_str_truncate("/home"),
                    avail_bytes: 72 * 1024 * 1024 * 1024,
                    total_bytes: 931 * 1024 * 1024 * 1024,
                    is_removable: false,
                    is_network: false,
                    is_optical: false,
                    mounted: true,
                    udisks_idx: None,
                },
            ];
            rebuild_tree_this_pc(&mut app.tree_nodes, &app.volumes, &app.tree_expanded, false);
            app.recent_files = vec![
                RecentEntry {
                    name: InlineStr::from_str_truncate("Informe_Trimestral_2026.pdf"),
                    path: demo_dir.join("Informe_Trimestral_2026.pdf"),
                    parent_label: InlineStr::from_str_truncate("Documentos"),
                    accessed_secs: 1_760_000_000,
                    is_dir: false,
                },
                RecentEntry {
                    name: InlineStr::from_str_truncate("Presupuesto_ArenaDE.xlsx"),
                    path: demo_dir.join("Presupuesto_ArenaDE.xlsx"),
                    parent_label: InlineStr::from_str_truncate("Proyectos"),
                    accessed_secs: 1_759_900_000,
                    is_dir: false,
                },
                RecentEntry {
                    name: InlineStr::from_str_truncate("Captura_Win11.png"),
                    path: sample_png.clone(),
                    parent_label: InlineStr::from_str_truncate("Imágenes"),
                    accessed_secs: 1_759_800_000,
                    is_dir: false,
                },
            ];

            // 1. Home
            app.navigate_location(Location::Home);
            app.open_new_tab_loc(Location::Dir(docs.clone()));
            app.active_tab = 0;
            render_save(&mut app, theme, &format!("01_home_{tag}.png"));

            // 2. This PC
            app.navigate_location(Location::ThisPc);
            render_save(&mut app, theme, &format!("02_this_pc_{tag}.png"));

            // 3. Details + GroupBy::Kind
            app.navigate_location(Location::Dir(demo_dir.clone()));
            app.set_view_mode(ViewMode::Details);
            app.group_by = GroupBy::Kind;
            render_save(&mut app, theme, &format!("03_details_grouped_{tag}.png"));

            // 4. LargeIcons + InlineRename + Details Pane
            app.group_by = GroupBy::None;
            app.set_view_mode(ViewMode::LargeIcons);
            app.right_pane = RightPaneMode::Details;
            app.selection_explicit = true;
            let pdf_path = demo_dir.join("Informe_Trimestral_2026.pdf");
            app.multi_selected = vec![pdf_path.clone()];
            if let Some(pos) = app.active_entries().filtered("").iter().position(|id| {
                app.active_entries()
                    .get(*id)
                    .is_some_and(|e| Path::new(e.path.as_str()) == pdf_path.as_path())
            }) {
                app.tab_mut().selected_idx = pos;
            }
            app.begin_inline_rename_for(demo_dir.join("notas_reunion.txt"), false);
            render_save(
                &mut app,
                theme,
                &format!("06_large_details_rename_{tag}.png"),
            );
            app.inline_rename = None;
            app.right_pane = RightPaneMode::None;

            // 5. Flyouts + Modals + ShellRoot (light preview focus)
            if tag == "light" {
                app.set_view_mode(ViewMode::Details);
                app.open_flyout_at(
                    CommandFlyout::View { sub_show: true },
                    UiRect::new(410.0, 122.0, 84.0, 32.0),
                    236.0,
                    330.0,
                );
                render_save(&mut app, theme, "04_view_show_flyout_light.png");

                app.open_flyout_at(
                    CommandFlyout::Sort {
                        sub_more: false,
                        sub_group: true,
                    },
                    UiRect::new(304.0, 122.0, 102.0, 32.0),
                    232.0,
                    270.0,
                );
                render_save(&mut app, theme, "05_sort_groupby_flyout_light.png");
                app.flyout = None;

                app.modal = ActiveModal::Share(vec![demo_dir.join("Informe_Trimestral_2026.pdf")]);
                render_save(&mut app, theme, "07_share_modal_light.png");
                app.modal = ActiveModal::None;

                app.navigate_location(Location::ShellRoot);
                render_save(&mut app, theme, "08_shell_root_light.png");
            }
        }

        let _ = std::fs::remove_dir_all(&demo_dir);
        println!("Visual previews written to /tmp/rx-fm-visual-check/");
    }

    #[test]
    fn hover_over_caption_close_button_triggers_motion_redraw() {
        let theme = Theme::default();
        let mut app = FmApp::new_home(false, false, None);
        let mut canvas = SurfaceCanvas::new(980, 620).expect("canvas");
        let mut text = TextEngine::new();
        let input = InputState::new();
        let mut arena = CycleArena::new();

        arena.scope(|bump| {
            assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
        });

        // Moving from empty area onto the top-right Close caption button (980 - 20, 18) must redraw.
        assert!(app.motion_redraw((500.0, 200.0), (960.0, 18.0)));
        // Moving from Close button onto Maximize button (980 - 65, 18) must also redraw.
        assert!(app.motion_redraw((960.0, 18.0), (915.0, 18.0)));
    }

    #[test]
    fn shift_and_ctrl_shift_delete_open_confirm_modal_with_focus_on_delete() {
        let dir = std::env::temp_dir().join(format!("rx_fm_del_open_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("sample.txt");
        std::fs::write(&file, b"hello").expect("write temp file");

        let theme = Theme::default();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let mut canvas = SurfaceCanvas::new(980, 620).expect("canvas");
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();

        for shortcut in ["Shift+Delete", "Control+Shift+Delete"] {
            app.modal = ActiveModal::None;
            app.multi_selected = vec![file.clone()];
            let mut input = InputState::new();
            input.captured_shortcut = InlineStr::from_str_truncate(shortcut);
            arena.scope(|bump| {
                app.frame(&mut canvas, &mut text, &input, &theme, bump);
            });
            match &app.modal {
                ActiveModal::ConfirmPermDelete {
                    paths,
                    focused_btn,
                    single_is_dir,
                    single_size_bytes,
                } => {
                    assert_eq!(paths, std::slice::from_ref(&file));
                    assert_eq!(*focused_btn, 0);
                    assert!(!*single_is_dir);
                    assert_eq!(*single_size_bytes, Some(5));
                }
                other => panic!("expected ConfirmPermDelete for {shortcut}, got {other:?}"),
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirm_perm_delete_keyboard_focus_navigation_and_activation() {
        let dir = std::env::temp_dir().join(format!("rx_fm_del_nav_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("target.txt");
        std::fs::write(&file, b"payload").expect("write temp file");

        let theme = Theme::default();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let mut canvas = SurfaceCanvas::new(980, 620).expect("canvas");
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();

        // 1. Open modal -> focused_btn == 0. Move focus right -> 1, then Enter -> cancels without deleting.
        app.modal = ActiveModal::confirm_perm_delete(vec![file.clone()]);
        let mut right = InputState::new();
        right.key_right = true;
        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &right, &theme, bump);
        });
        assert!(matches!(
            app.modal,
            ActiveModal::ConfirmPermDelete { focused_btn: 1, .. }
        ));

        let mut enter = InputState::new();
        enter.key_enter = true;
        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &enter, &theme, bump);
        });
        assert!(matches!(app.modal, ActiveModal::None));
        assert!(file.exists(), "Enter on Cancelar must not delete file");

        // 2. Open modal -> Tab to 1, Left back to 0, then Enter -> deletes permanently.
        app.modal = ActiveModal::confirm_perm_delete(vec![file.clone()]);
        let mut tab = InputState::new();
        tab.key_tab = true;
        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &tab, &theme, bump);
        });
        assert!(matches!(
            app.modal,
            ActiveModal::ConfirmPermDelete { focused_btn: 1, .. }
        ));

        let mut left = InputState::new();
        left.key_left = true;
        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &left, &theme, bump);
        });
        assert!(matches!(
            app.modal,
            ActiveModal::ConfirmPermDelete { focused_btn: 0, .. }
        ));

        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &enter, &theme, bump);
        });
        assert!(matches!(app.modal, ActiveModal::None));
        assert!(!file.exists(), "Enter on Eliminar must delete file");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirm_perm_delete_escape_cancels_without_deleting() {
        let dir = std::env::temp_dir().join(format!("rx_fm_del_esc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("keep.txt");
        std::fs::write(&file, b"keep").expect("write temp file");

        let theme = Theme::default();
        let mut app = FmApp::new(dir.clone(), false, false, None);
        let mut canvas = SurfaceCanvas::new(980, 620).expect("canvas");
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();

        app.modal = ActiveModal::confirm_perm_delete(vec![file.clone()]);
        let mut esc = InputState::new();
        esc.key_escape = true;
        arena.scope(|bump| {
            app.frame(&mut canvas, &mut text, &esc, &theme, bump);
        });
        assert!(matches!(app.modal, ActiveModal::None));
        assert!(file.exists(), "Escape must not delete file");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
