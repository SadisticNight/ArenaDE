#![forbid(unsafe_code)]

//! Domain types and bounded state models for the Windows 11-style `rx-fm` file explorer.

use std::path::{Path, PathBuf};

use core_arena::InlineStr;
use core_ui::{ColorRgba, UiRect};

use crate::extras::{BulkRenameModal, ENTRY_PATH_CAP};
use crate::fs_ops::{trash_files_dir, FileProperties};

pub const MAX_TABS: usize = 8;
pub const MAX_DROP_ZONES: usize = 384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Home,
    Gallery,
    ThisPc,
    Network,
    ShellRoot,
    Trash,
    Dir(PathBuf),
}

impl Location {
    pub fn from_path(path: &Path) -> Self {
        if path == trash_files_dir() {
            Self::Trash
        } else {
            Self::Dir(path.to_path_buf())
        }
    }

    pub fn as_dir_path(&self) -> Option<&Path> {
        match self {
            Self::Dir(p) => Some(p.as_path()),
            _ => None,
        }
    }

    pub fn is_virtual(&self) -> bool {
        !matches!(self, Self::Dir(_))
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Home => "Inicio",
            Self::Gallery => "Galería",
            Self::ThisPc => "Este equipo",
            Self::Network => "Red",
            Self::ShellRoot => "Escritorio",
            Self::Trash => "Papelera",
            Self::Dir(p) => {
                if p == &trash_files_dir() {
                    return "Papelera";
                }
                p.file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Sistema (/)")
            }
        }
    }

    pub fn icon_name(&self, home: &Path, trash: &Path) -> &'static str {
        match self {
            Self::Home => "go-home",
            Self::Gallery => "folder-pictures",
            Self::ThisPc => "computer",
            Self::Network => "network-workgroup",
            Self::ShellRoot => "user-desktop",
            Self::Trash => "user-trash",
            Self::Dir(p) => crate::fs_ops::icon_name_for_dir_path(p, home, trash),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewMode {
    ExtraLargeIcons,
    LargeIcons,
    MediumIcons,
    SmallIcons,
    List,
    Details,
    Tiles,
    Content,
}

impl ViewMode {
    pub const ALL: [Self; 8] = [
        Self::ExtraLargeIcons,
        Self::LargeIcons,
        Self::MediumIcons,
        Self::SmallIcons,
        Self::List,
        Self::Details,
        Self::Tiles,
        Self::Content,
    ];

    pub(crate) const fn preference_key(self) -> &'static str {
        match self {
            Self::ExtraLargeIcons => "extra-large-icons",
            Self::LargeIcons => "large-icons",
            Self::MediumIcons => "medium-icons",
            Self::SmallIcons => "small-icons",
            Self::List => "list",
            Self::Details => "details",
            Self::Tiles => "tiles",
            Self::Content => "content",
        }
    }

    pub fn is_grid_icons(self) -> bool {
        matches!(
            self,
            Self::ExtraLargeIcons | Self::LargeIcons | Self::MediumIcons
        )
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Kind,
    Size,
    Created,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GroupBy {
    None,
    Name,
    Modified,
    Kind,
    Size,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HomeTab {
    Recent,
    Favorites,
    Trash,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileTypeFilter {
    All,
    Documents,
    Spreadsheets,
    Presentations,
    Images,
    Videos,
    Pdf,
}

impl FileTypeFilter {
    pub const ALL: [Self; 7] = [
        Self::All,
        Self::Documents,
        Self::Spreadsheets,
        Self::Presentations,
        Self::Images,
        Self::Videos,
        Self::Pdf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Todos los archivos",
            Self::Documents => "Documentos",
            Self::Spreadsheets => "Hojas de cálculo",
            Self::Presentations => "Presentaciones",
            Self::Images => "Imágenes",
            Self::Videos => "Vídeos",
            Self::Pdf => "PDF",
        }
    }

    pub fn matches_path(self, path: &Path) -> bool {
        if self == Self::All {
            return true;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        let low = ext.to_ascii_lowercase();
        match self {
            Self::All => true,
            Self::Documents => {
                matches!(low.as_str(), "doc" | "docx" | "odt" | "rtf" | "txt" | "md")
            }
            Self::Spreadsheets => matches!(low.as_str(), "xls" | "xlsx" | "xlsm" | "ods" | "csv"),
            Self::Presentations => matches!(low.as_str(), "ppt" | "pptx" | "odp"),
            Self::Images => matches!(
                low.as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "tiff" | "tif"
            ),
            Self::Videos => matches!(
                low.as_str(),
                "mp4" | "mkv" | "webm" | "avi" | "mov" | "m4v" | "flv" | "wmv"
            ),
            Self::Pdf => low == "pdf",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RightPaneMode {
    None,
    Details,
    Preview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSubmenu {
    View,
    Sort,
    Group,
    New,
    Extensions,
    Compress,
    OpenWith,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CommandFlyout {
    New,
    Sort {
        sub_more: bool,
        sub_group: bool,
    },
    View {
        sub_show: bool,
    },
    Filter,
    More,
    History,
    BreadcrumbSiblings {
        parent_dir: PathBuf,
    },
    QuickAccessContext {
        path: InlineStr<192>,
        submenu: Option<FolderSubmenu>,
    },
    FolderItemContext {
        path: InlineStr<ENTRY_PATH_CAP>,
        submenu: Option<FolderSubmenu>,
    },
    SidebarHome,
    SidebarBackground,
    HomeGroupContext {
        quick_access: bool,
    },
    FolderContext {
        expanded: bool,
        submenu: Option<FolderSubmenu>,
    },
    FileContext {
        target: Option<(InlineStr<ENTRY_PATH_CAP>, bool)>,
        submenu: Option<FolderSubmenu>,
    },
    RecentFileContext {
        path: InlineStr<ENTRY_PATH_CAP>,
        submenu: Option<FolderSubmenu>,
    },
    TrashContext {
        target: Option<(InlineStr<ENTRY_PATH_CAP>, bool)>,
        submenu: Option<FolderSubmenu>,
    },
    SidebarBookmark {
        path: PathBuf,
        label: InlineStr<64>,
    },
    DriveContext {
        mount_point: PathBuf,
        dev_idx: Option<usize>,
    },
    AddressBarContext,
}

#[derive(Clone, Debug)]
pub struct FlyoutState {
    pub kind: CommandFlyout,
    pub anchor: UiRect,
    pub main_rect: UiRect,
    pub sub_rect: Option<UiRect>,
    pub hover_rect: Option<UiRect>,
    pub selection: Option<std::sync::Arc<[PathBuf]>>,
}

#[derive(Clone, Debug)]
pub enum ActiveModal {
    None,
    Share(Vec<PathBuf>),
    Properties(FileProperties),
    BulkRename(BulkRenameModal),
    Options,
    ConfirmPermDelete {
        paths: Vec<PathBuf>,
        /// `0` = Eliminar, `1` = Cancelar.
        focused_btn: u8,
        /// Cached single-item metadata captured once when opening the modal.
        single_is_dir: bool,
        single_size_bytes: Option<u64>,
    },
    NewSymlink {
        target_input: InlineStr<256>,
        name_input: InlineStr<128>,
        active_field: u8,
    },
    RenameBookmark {
        path: PathBuf,
        input: InlineStr<64>,
    },
    OpenWith {
        path: PathBuf,
        ext: InlineStr<32>,
        mime: InlineStr<96>,
        selected_idx: usize,
        scroll: usize,
    },
}

impl ActiveModal {
    /// Builds a permanent-delete confirmation modal with initial focus on `"Eliminar"` (`0`)
    /// and cached single-item metadata to avoid per-frame filesystem syscalls.
    pub(crate) fn confirm_perm_delete(paths: Vec<PathBuf>) -> Self {
        let (single_is_dir, single_size_bytes) = if paths.len() == 1 {
            match std::fs::symlink_metadata(&paths[0]) {
                Ok(meta) => (
                    meta.is_dir(),
                    if meta.is_dir() {
                        None
                    } else {
                        Some(meta.len())
                    },
                ),
                Err(_) => (false, None),
            }
        } else {
            (false, None)
        };
        Self::ConfirmPermDelete {
            paths,
            focused_btn: 0,
            single_is_dir,
            single_size_bytes,
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct DirEntrySlot {
    pub name: InlineStr<96>,
    pub path: InlineStr<ENTRY_PATH_CAP>,
    pub is_dir: bool,
    pub is_shortcut: bool,
    pub display_name: InlineStr<64>,
    pub icon_override: InlineStr<64>,
    pub size_bytes: u64,
    pub modified_secs: u64,
    pub created_secs: u64,
    pub ext: InlineStr<16>,
}

#[derive(Clone, Debug)]
pub struct TabState {
    pub location: Location,
    pub cwd: PathBuf,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub reveal_selection: bool,
    pub query: InlineStr<64>,
    pub history: Vec<Location>,
    pub history_idx: usize,
    pub search_recursive_active: bool,
}

impl TabState {
    pub fn new(location: Location) -> Self {
        let cwd = match &location {
            Location::Dir(p) => p.clone(),
            Location::Trash => trash_files_dir(),
            _ => crate::fs_ops::home_dir(),
        };
        Self {
            history: vec![location.clone()],
            history_idx: 0,
            location,
            cwd,
            selected_idx: 0,
            scroll_offset: 0,
            reveal_selection: false,
            query: InlineStr::new(),
            search_recursive_active: false,
        }
    }

    pub(crate) fn searching_home(&self) -> bool {
        self.location == Location::Home && self.search_recursive_active
    }

    pub(crate) fn shows_directory_entries(&self) -> bool {
        self.searching_home() || !self.location.is_virtual()
    }

    pub(crate) fn entry_filter(&self) -> &str {
        if self.searching_home() {
            ""
        } else {
            self.query.as_str()
        }
    }

    pub fn push_location(&mut self, loc: Location) {
        if self.location == loc && !self.search_recursive_active {
            return;
        }
        self.history.truncate(self.history_idx + 1);
        self.history.push(loc.clone());
        self.history_idx = self.history.len() - 1;
        self.apply_location_direct(loc);
    }

    pub fn apply_location_direct(&mut self, loc: Location) {
        self.cwd = match &loc {
            Location::Dir(p) => p.clone(),
            Location::Trash => trash_files_dir(),
            _ => crate::fs_ops::home_dir(),
        };
        self.location = loc;
        self.query.clear();
        self.search_recursive_active = false;
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.reveal_selection = false;
    }

    pub fn can_back(&self) -> bool {
        self.history_idx > 0
    }

    pub fn can_forward(&self) -> bool {
        self.history_idx + 1 < self.history.len()
    }

    pub fn title_text(&self) -> &str {
        self.location.title()
    }
}

#[derive(Clone, Debug)]
pub struct VolumeInfo {
    pub label: InlineStr<64>,
    pub mount_point: InlineStr<192>,
    pub avail_bytes: u64,
    pub total_bytes: u64,
    pub is_removable: bool,
    pub is_network: bool,
    pub is_optical: bool,
    pub mounted: bool,
    pub udisks_idx: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct RecentEntry {
    pub name: InlineStr<96>,
    pub path: PathBuf,
    pub parent_label: InlineStr<96>,
    pub accessed_secs: u64,
    pub is_dir: bool,
}

#[derive(Clone, Debug)]
pub struct GalleryItem {
    pub name: InlineStr<96>,
    pub path: InlineStr<ENTRY_PATH_CAP>,
    pub modified_secs: u64,
    pub month_label: InlineStr<32>,
}

#[derive(Clone, Debug)]
pub struct InlineRenameState {
    pub target: PathBuf,
    pub value: InlineStr<128>,
    pub cursor: usize,
    pub anchor: usize,
    pub just_started: bool,
}

impl InlineRenameState {
    pub fn new(target: PathBuf, is_dir: bool, current_name: &str) -> Self {
        let value = InlineStr::from_str_truncate(current_name);
        let char_count = value.as_str().chars().count();
        let stem_chars = if is_dir {
            char_count
        } else if let Some(dot_byte) = current_name.rfind('.') {
            if dot_byte > 0 {
                current_name[..dot_byte].chars().count()
            } else {
                char_count
            }
        } else {
            char_count
        };
        Self {
            target,
            value,
            cursor: stem_chars,
            anchor: 0,
            just_started: true,
        }
    }
}

#[derive(Clone, Debug)]
pub enum UndoAction {
    Rename { from: PathBuf, to: PathBuf },
    Create(PathBuf),
    Copy(Vec<PathBuf>),
    Move(Vec<(PathBuf, PathBuf)>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FmOptions {
    pub open_home_on_startup: bool,
    pub open_target: u8,
    pub open_each_folder_new_window: bool,
    pub dirs_first: bool,
    pub single_click_open: bool,
    pub show_extensions: bool,
    pub compact_view: bool,
    pub show_checkboxes: bool,
    pub show_nav_pane: bool,
    pub show_hidden: bool,
    pub show_recent_files: bool,
    pub show_frequent_folders: bool,
    pub show_status_bar: bool,
    pub show_full_path_title: bool,
    pub search_include_system: bool,
    pub search_include_archives: bool,
    pub search_file_contents: bool,
    pub sidebar_flags: [bool; 5],
}

impl Default for FmOptions {
    fn default() -> Self {
        Self {
            open_home_on_startup: true,
            open_target: 0,
            open_each_folder_new_window: false,
            dirs_first: true,
            single_click_open: false,
            show_extensions: true,
            compact_view: false,
            show_checkboxes: false,
            show_nav_pane: true,
            show_hidden: false,
            show_recent_files: true,
            show_frequent_folders: true,
            show_status_bar: true,
            show_full_path_title: false,
            search_include_system: true,
            search_include_archives: false,
            search_file_contents: false,
            sidebar_flags: [true, true, false, false, false],
        }
    }
}

impl FmOptions {
    pub fn config_path() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
            })?;
        Some(config.join("arenade/rx-fm-options.conf"))
    }

    pub fn mtime() -> Option<std::time::SystemTime> {
        Self::config_path()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok())
    }

    pub fn load() -> Self {
        let mut opts = Self::default();
        let Some(path) = Self::config_path() else {
            return opts;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return opts;
        };
        for line in raw.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let b = v == "1";
            match k {
                "open_home_on_startup" => opts.open_home_on_startup = b,
                "open_target" => opts.open_target = v.parse::<u8>().unwrap_or(0).min(2),
                "open_each_folder_new_window" => opts.open_each_folder_new_window = b,
                "dirs_first" => opts.dirs_first = b,
                "single_click_open" => opts.single_click_open = b,
                "show_extensions" => opts.show_extensions = b,
                "compact_view" => opts.compact_view = b,
                "show_checkboxes" => opts.show_checkboxes = b,
                "show_nav_pane" => opts.show_nav_pane = b,
                "show_hidden" => opts.show_hidden = b,
                "show_recent_files" => opts.show_recent_files = b,
                "show_frequent_folders" => opts.show_frequent_folders = b,
                "show_status_bar" => opts.show_status_bar = b,
                "show_full_path_title" => opts.show_full_path_title = b,
                "search_include_system" => opts.search_include_system = b,
                "search_include_archives" => opts.search_include_archives = b,
                "search_file_contents" => opts.search_file_contents = b,
                "sidebar_0" => opts.sidebar_flags[0] = b,
                "sidebar_1" => opts.sidebar_flags[1] = b,
                "sidebar_2" => opts.sidebar_flags[2] = b,
                "sidebar_3" => opts.sidebar_flags[3] = b,
                "sidebar_4" => opts.sidebar_flags[4] = b,
                _ => {}
            }
        }
        opts.open_home_on_startup = opts.open_target == 0;
        opts
    }

    pub fn save(&self) -> Result<(), String> {
        use std::io::Write;
        let path = Self::config_path()
            .ok_or_else(|| "No se pudo resolver XDG_CONFIG_HOME".to_string())?;
        let parent = path.parent().ok_or("Ruta sin directorio")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut pending = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        let open_target = if self.open_home_on_startup && self.open_target == 0 {
            0
        } else if !self.open_home_on_startup && self.open_target == 0 {
            1
        } else {
            self.open_target.min(2)
        };
        let content = format!(
            "open_home_on_startup={}\nopen_target={}\nopen_each_folder_new_window={}\ndirs_first={}\nsingle_click_open={}\nshow_extensions={}\ncompact_view={}\nshow_checkboxes={}\nshow_nav_pane={}\nshow_hidden={}\nshow_recent_files={}\nshow_frequent_folders={}\nshow_status_bar={}\nshow_full_path_title={}\nsearch_include_system={}\nsearch_include_archives={}\nsearch_file_contents={}\nsidebar_0={}\nsidebar_1={}\nsidebar_2={}\nsidebar_3={}\nsidebar_4={}\n",
            u8::from(open_target == 0),
            open_target,
            u8::from(self.open_each_folder_new_window),
            u8::from(self.dirs_first),
            u8::from(self.single_click_open),
            u8::from(self.show_extensions),
            u8::from(self.compact_view),
            u8::from(self.show_checkboxes),
            u8::from(self.show_nav_pane),
            u8::from(self.show_hidden),
            u8::from(self.show_recent_files),
            u8::from(self.show_frequent_folders),
            u8::from(self.show_status_bar),
            u8::from(self.show_full_path_title),
            u8::from(self.search_include_system),
            u8::from(self.search_include_archives),
            u8::from(self.search_file_contents),
            u8::from(self.sidebar_flags[0]),
            u8::from(self.sidebar_flags[1]),
            u8::from(self.sidebar_flags[2]),
            u8::from(self.sidebar_flags[3]),
            u8::from(self.sidebar_flags[4]),
        );
        pending
            .write_all(content.as_bytes())
            .map_err(|e| e.to_string())?;
        pending.persist(&path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardOp {
    Copy(Vec<PathBuf>),
    Cut(Vec<PathBuf>),
}

#[derive(Clone, Debug)]
pub struct DragState {
    pub sources: Vec<PathBuf>,
    pub label: InlineStr<64>,
    pub is_dir_single: bool,
    pub has_dirs: bool,
    pub start_pos: (f32, f32),
    pub active: bool,
}

#[derive(Clone, Debug)]
pub struct BookmarkDragState {
    pub path: PathBuf,
    pub label: InlineStr<32>,
    pub icon: &'static str,
    pub start_y: f32,
    pub active: bool,
}

pub struct DragBadge<'a> {
    pub pos: (f32, f32),
    pub border_col: ColorRgba,
    pub icon_name: &'a str,
    pub is_dir: bool,
    pub label: &'a str,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum DropTarget {
    Dir {
        path: InlineStr<256>,
        label: InlineStr<48>,
    },
    Trash,
    PinBookmark {
        index: usize,
    },
}

impl DropTarget {
    pub fn dir(path: &Path, label: &str) -> Self {
        Self::Dir {
            path: InlineStr::from_str_truncate(&path.to_string_lossy()),
            label: InlineStr::from_str_truncate(label),
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct DropZoneSlot {
    pub rect: UiRect,
    pub target: DropTarget,
    pub is_pane_fallback: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct PreviewSnapshot {
    pub kind_label: InlineStr<48>,
    pub text_lines: [InlineStr<96>; 24],
    pub text_lines_len: usize,
}
