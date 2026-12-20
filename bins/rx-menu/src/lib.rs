#![forbid(unsafe_code)]

//! `rx-menu`: Fluent-style start menu anchored above `rx-panel` (`wlr-layer-shell` / `org_kde_plasma_shell`).

use std::cell::RefCell;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, IconCache, IconRef, InputState, KeyboardInteractivity,
    Layer, LayerAppHandler, LayerSurfaceConfig, ListItem, ListScrollState, ListWidget, RectWidget,
    SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme, UiRect,
};

mod backdrop;
mod cache;
mod search;
use search::{file_roots, freeze_files, scan_files, FileIndex, SearchFilter};

const MENU_WIDTH: u32 = 840;
const MENU_HEIGHT: u32 = 860;
const PREFERRED_APPS: [&str; 12] = [
    "rx-fm",
    "firefox",
    "brave",
    "rx-terminal",
    "rx-settings",
    "rx-calc",
    "code",
    "kate",
    "libreoffice",
    "rx-shot",
    "rx-image",
    "rx-display",
];
fn preferred_rank(entry: &MenuEntrySlot) -> usize {
    PREFERRED_APPS
        .iter()
        .position(|needle| contains_ascii_ci(entry.exec.as_str(), needle))
        .unwrap_or(usize::MAX)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum AppCategory {
    All,
    Internet,
    Development,
    System,
    Accessories,
    Settings,
    Office,
    Creative,
    Games,
}

impl AppCategory {
    const ALL_TABS: [Self; 9] = [
        Self::All,
        Self::Office,
        Self::Creative,
        Self::Accessories,
        Self::Games,
        Self::Internet,
        Self::Development,
        Self::System,
        Self::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Todas",
            Self::Internet => "Internet",
            Self::Development => "Desarrollo",
            Self::System => "Sistema",
            Self::Accessories => "Utilidades",
            Self::Settings => "Preferencias",
            Self::Office => "Productividad",
            Self::Creative => "Creatividad",
            Self::Games => "Entretenimiento",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::All => "applications-other",
            Self::Internet => "applications-internet",
            Self::Development => "applications-development",
            Self::System => "applications-system",
            Self::Accessories => "applications-accessories",
            Self::Settings => "preferences-system",
            Self::Office => "applications-office",
            Self::Creative => "applications-multimedia",
            Self::Games => "applications-games",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct MenuEntrySlot {
    path: InlineStr<512>,
    name: InlineStr<64>,
    exec: InlineStr<128>,
    comment: InlineStr<64>,
    icon: IconRef,
    category: AppCategory,
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn classify_categories(raw: &str) -> AppCategory {
    for tok in raw.split(';').filter(|t| !t.trim().is_empty()) {
        let t = tok.trim();
        if matches!(
            t,
            "Office" | "WordProcessor" | "Spreadsheet" | "Presentation"
        ) {
            return AppCategory::Office;
        }
        if matches!(
            t,
            "Graphics" | "AudioVideo" | "Audio" | "Video" | "Photography"
        ) {
            return AppCategory::Creative;
        }
        if matches!(t, "Game" | "Games" | "Amusement") {
            return AppCategory::Games;
        }

        if matches!(
            t,
            "Settings" | "DesktopSettings" | "HardwareSettings" | "PackageManager" | "Preferences"
        ) {
            return AppCategory::Settings;
        }
        if matches!(
            t,
            "Network"
                | "WebBrowser"
                | "Email"
                | "InstantMessaging"
                | "FileTransfer"
                | "RemoteAccess"
                | "IRCClient"
        ) {
            return AppCategory::Internet;
        }
        if matches!(
            t,
            "Development" | "IDE" | "Debugger" | "RevisionControl" | "WebDevelopment" | "Security"
        ) || t.starts_with("01-")
            || t.starts_with("02-")
            || t.starts_with("03-")
            || t.starts_with("04-")
            || t.starts_with("05-")
            || t.starts_with("06-")
            || t.starts_with("07-")
            || t.starts_with("08-")
            || t.starts_with("09-")
            || t.starts_with("10-")
            || t.starts_with("11-")
            || t.starts_with("12-")
            || t.starts_with("13-")
            || t.starts_with("14-")
        {
            return AppCategory::Development;
        }
        if matches!(
            t,
            "System"
                | "TerminalEmulator"
                | "Monitor"
                | "Filesystem"
                | "Emulator"
                | "Administration"
        ) {
            return AppCategory::System;
        }
        if matches!(
            t,
            "Utility"
                | "Accessory"
                | "TextEditor"
                | "Archiving"
                | "Calculator"
                | "Graphics"
                | "AudioVideo"
                | "Office"
                | "Viewer"
        ) {
            return AppCategory::Accessories;
        }
    }
    AppCategory::Accessories
}

fn parse_desktop_content(content: &str) -> Option<MenuEntrySlot> {
    parse_desktop_at(content, None)
}

fn parse_desktop_at(content: &str, path: Option<&std::path::Path>) -> Option<MenuEntrySlot> {
    let mut in_main_section = false;
    let mut name = InlineStr::<64>::new();
    let mut raw_exec = None;
    let mut comment = InlineStr::<64>::new();
    let mut icon = IconRef::new();
    let mut category = AppCategory::Accessories;
    let mut is_app = true;
    let mut hidden = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main_section = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" if name.is_empty() => name = InlineStr::from_str_truncate(val.trim()),
            "Exec" if raw_exec.is_none() => raw_exec = Some(val.trim()),
            "Comment" if comment.is_empty() => {
                comment = InlineStr::from_str_truncate(val.trim());
            }
            "Icon" if icon.is_empty() => {
                icon = InlineStr::from_str_truncate(val.trim());
            }
            "Categories" => category = classify_categories(val.trim()),
            "Type" => is_app = val.trim() == "Application",
            "NoDisplay" | "Hidden" if val.trim().eq_ignore_ascii_case("true") => hidden = true,
            _ => {}
        }
    }

    if !is_app || hidden || name.is_empty() {
        return None;
    }
    let argv = core_ui::applications::desktop_exec(raw_exec?, name.as_str(), icon.as_str(), path)?;
    let encoded = core_ui::security::encode_command(&argv)?;
    let exec = InlineStr::from_str_truncate(&encoded);
    if exec.as_str() != encoded {
        return None;
    }
    Some(MenuEntrySlot {
        path: InlineStr::new(),
        name,
        exec,
        comment,
        icon,
        category,
    })
}

fn scan_applications(roots: &[PathBuf]) -> Vec<MenuEntrySlot> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for root in roots {
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for item in entries.flatten() {
                let path = item.path();
                if item.file_type().is_ok_and(|ty| ty.is_dir()) {
                    dirs.push(path);
                    continue;
                }
                if !path.extension().is_some_and(|ext| ext == "desktop") || !path.is_file() {
                    continue;
                }
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                if !seen.insert(relative.to_string_lossy().replace('/', "-")) {
                    continue;
                }
                let Ok(raw) = core_ui::security::read_text(&path, core_ui::security::DESKTOP_LIMIT)
                else {
                    continue;
                };
                if let Some(mut entry) = parse_desktop_at(&raw, Some(&path)) {
                    if let Some(path) = path.to_str().filter(|p| p.len() <= 512) {
                        entry.path = InlineStr::from_str_truncate(path);
                    }
                    apps.push(entry);
                }
            }
        }
    }
    apps.sort_unstable_by(|a, b| {
        (a.name.as_str(), a.path.as_str()).cmp(&(b.name.as_str(), b.path.as_str()))
    });
    apps
}

type ApplicationIndex = Box<[FixedSlotArena<MenuEntrySlot, 64>]>;

fn freeze_index(entries: &[MenuEntrySlot]) -> ApplicationIndex {
    entries
        .chunks(64)
        .map(|entries| {
            let mut block = FixedSlotArena::new();
            for entry in entries {
                let _ = block.insert(*entry);
            }
            block
        })
        .collect()
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct DragPayload {
    pub path: InlineStr<512>,
    pub label: InlineStr<64>,
    pub is_dir: bool,
    pub application: bool,
}

impl DragPayload {
    pub(crate) fn app(entry: &MenuEntrySlot) -> Self {
        Self {
            path: entry.path,
            label: entry.name,
            is_dir: false,
            application: true,
        }
    }

    pub(crate) fn file(file: &search::SearchFile) -> Self {
        Self {
            path: file.path,
            label: InlineStr::from_str_truncate(file.name.as_str()),
            is_dir: file.kind == search::FileKind::Folder,
            application: false,
        }
    }
}

struct MenuApp {
    updates: Option<std::sync::mpsc::Receiver<ApplicationIndex>>,
    next_refresh: std::time::Instant,
    pressed_drag: Option<(DragPayload, (f32, f32))>,
    drag_payload: Option<DragPayload>,
    drag_active: bool,
    entries: ApplicationIndex,
    active_cat: AppCategory,
    query: InlineStr<64>,
    query_selected: bool,
    search_filter: SearchFilter,
    search_options: bool,
    search_recent: bool,
    files: FileIndex,
    file_updates: Option<std::sync::mpsc::Receiver<FileIndex>>,
    chosen_file: Rc<RefCell<Option<InlineStr<512>>>>,
    menu_canvas: Option<SurfaceCanvas>,
    menu_material_dirty: bool,
    backdrop: Option<backdrop::Backdrop>,
    backdrop_updates: Option<std::sync::mpsc::Receiver<Option<backdrop::Backdrop>>>,
    appearance: ArenaConfig,
    gtk_palette: Option<Theme>,
    usage: Vec<(InlineStr<128>, u32, u64)>,
    selected_idx: usize,
    scroll_offset: usize,
    chosen_exec: Rc<RefCell<Option<InlineStr<128>>>>,
    icon_cache: IconCache,
    hover_cat: Option<(AppCategory, std::time::Instant)>,
    show_all: bool,
    redraw_pending: bool,
    popup: Option<bool>,
    popup_selected: usize,
    home_scroll: ListScrollState,
    list_scroll: ListScrollState,
    keyboard_focus: bool,
    user_name: InlineStr<64>,
    fluent_dir: PathBuf,
    close_requested: Arc<AtomicBool>,
}

impl MenuApp {
    fn new(
        entries: ApplicationIndex,
        chosen_exec: Rc<RefCell<Option<InlineStr<128>>>>,
        close_requested: Arc<AtomicBool>,
    ) -> Self {
        let cfg = ArenaConfig::load_or_default();
        Self {
            entries,
            updates: None,
            next_refresh: std::time::Instant::now(),
            pressed_drag: None,
            drag_payload: None,
            drag_active: false,
            active_cat: AppCategory::All,
            query: InlineStr::new(),
            query_selected: false,
            search_filter: SearchFilter::All,
            search_options: false,
            search_recent: false,
            files: freeze_files(&[]),
            file_updates: None,
            chosen_file: Rc::new(RefCell::new(None)),
            menu_canvas: SurfaceCanvas::new(MENU_WIDTH, MENU_HEIGHT),
            menu_material_dirty: true,
            backdrop: None,
            backdrop_updates: None,
            gtk_palette: gtk_palette(&cfg),
            appearance: cfg.clone(),
            usage: load_usage(),
            selected_idx: 0,
            scroll_offset: 0,
            chosen_exec,
            icon_cache: IconCache::new_persistent_background(cfg.icon_theme.as_str()),
            hover_cat: None,
            show_all: false,
            redraw_pending: false,
            popup: None,
            popup_selected: 0,
            home_scroll: ListScrollState::default(),
            list_scroll: ListScrollState::default(),
            keyboard_focus: false,
            user_name: InlineStr::from_str_truncate(
                &std::env::var("USER").unwrap_or_else(|_| "ArenaDE".into()),
            ),
            fluent_dir: std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
                .unwrap_or_else(|| PathBuf::from("/usr/share"))
                .join("arenade/menu-icons"),
            close_requested,
        }
    }
}

fn menu_label(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    theme: &Theme,
    label: &str,
    rect: UiRect,
    align: TextAlign,
) {
    canvas.draw_text_aligned(
        text,
        label,
        rect,
        theme.text_primary,
        theme.font_size,
        theme.line_height,
        align,
    );
}

impl MenuApp {
    fn fluent(
        &mut self,
        canvas: &mut SurfaceCanvas,
        name: &str,
        rect: UiRect,
        theme: &Theme,
        bump: &Bump,
    ) {
        let mut path = core_arena::ArenaString::new_in(bump);
        use std::fmt::Write as _;
        let _ = write!(
            path,
            "{}/{}_24_regular.svg",
            self.fluent_dir.display(),
            name
        );
        self.icon_cache
            .draw_monochrome_icon(canvas, &path, rect, theme.text_primary);
    }

    fn home(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        body: UiRect,
    ) -> bool {
        let x = body.x + 28.0;
        let width = body.w - 56.0;
        let columns = if width >= 700.0 { 8 } else { 6 };
        let category_columns = if columns == 8 { 4 } else { 3 };
        let recent_columns = if columns == 8 { 3 } else { 2 };
        let pinned_count = columns * 2;
        let mut apps = ArenaVec::new_in(bump);
        for needle in PREFERRED_APPS {
            if let Some((_, entry)) = self
                .entries
                .iter()
                .flat_map(FixedSlotArena::iter)
                .find(|(_, e)| contains_ascii_ci(e.exec.as_str(), needle))
            {
                if !apps.contains(&entry) {
                    apps.push(entry);
                }
            }
        }
        for (_, entry) in self.entries.iter().flat_map(FixedSlotArena::iter) {
            if !apps.contains(&entry) {
                apps.push(entry);
            }
        }
        if !self.usage.is_empty() {
            apps.sort_unstable_by(|a, b| {
                let score = |entry: &MenuEntrySlot| {
                    self.usage
                        .iter()
                        .find(|(exec, _, _)| *exec == entry.exec)
                        .map(|(_, count, last)| (*count, *last))
                        .unwrap_or_default()
                };
                score(b)
                    .cmp(&score(a))
                    .then_with(|| preferred_rank(a).cmp(&preferred_rank(b)))
                    .then_with(|| a.name.as_str().cmp(b.name.as_str()))
            });
        }
        apps.truncate(pinned_count);
        let rows = (AppCategory::ALL_TABS.len() - 1).div_ceil(category_columns);
        let content_height = 870.0 + rows.saturating_sub(2) as f32 * 192.0;
        let scroll_track = self.home_scroll.viewport(body, content_height, 18.0, input);
        if input.key_up || input.key_down || input.key_left || input.key_right {
            self.keyboard_focus = true;
            self.home_scroll.reset();
        }
        if input.pointer_just_pressed {
            self.keyboard_focus = false;
        }
        let count = apps.len();
        self.selected_idx = self.selected_idx.min(count.saturating_sub(1));
        if input.key_right {
            self.selected_idx = (self.selected_idx + 1).min(count.saturating_sub(1));
        }
        if input.key_left {
            self.selected_idx = self.selected_idx.saturating_sub(1);
        }
        if input.key_down {
            self.selected_idx = (self.selected_idx + columns).min(count.saturating_sub(1));
        }
        if input.key_up {
            self.selected_idx = self.selected_idx.saturating_sub(columns);
        }
        let top = body.y + 16.0 - self.home_scroll.offset();
        let small = Theme {
            font_size: theme.font_size.min(12.5),
            line_height: 17.0,
            ..*theme
        };
        for (label, y) in [
            ("Anclado", top),
            ("Recientes", top + 236.0),
            ("Todo", top + 418.0),
        ] {
            if y >= body.y && y + 28.0 <= body.y + body.h {
                canvas.draw_text_aligned_bold(
                    text,
                    label,
                    UiRect::new(x, y, width, 28.0),
                    theme.text_primary,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
            }
        }
        for (recent, y) in [(false, top), (true, top + 236.0)] {
            let all = UiRect::new(x + width - 130.0, y, 130.0, 28.0);
            if all.y >= body.y && all.y + all.h <= body.y + body.h {
                menu_label(
                    canvas,
                    text,
                    &small,
                    "Mostrar todo  ›",
                    all,
                    TextAlign::Right,
                );
                if all.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.pointer_just_released
                {
                    self.search_recent = recent;
                    self.show_all = !recent;
                    self.active_cat = AppCategory::All;
                    self.redraw_pending = true;
                    self.selected_idx = 0;
                    self.list_scroll.reset();
                }
            }
        }
        if apps.is_empty() {
            menu_label(
                canvas,
                text,
                &small,
                "Identificando aplicaciones…",
                UiRect::new(x, top + 60.0, width, 32.0),
                TextAlign::Left,
            );
        }
        let mut activate = None;
        for (i, entry) in apps.iter().enumerate() {
            let r = UiRect::new(
                x + (i % columns) as f32 * width / columns as f32,
                top + 40.0 + (i / columns) as f32 * 88.0,
                width / columns as f32,
                82.0,
            );
            if r.y < body.y || r.y + r.h > body.y + body.h {
                continue;
            }
            let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hover || (self.selected_idx == i && self.keyboard_focus) {
                RectWidget::rounded_bordered(r, theme.bg_hover, theme.border, 6.0)
                    .draw(canvas, theme);
            }
            self.icon_cache.draw_icon(
                canvas,
                if entry.icon.is_empty() {
                    entry.category.icon()
                } else {
                    entry.icon.as_str()
                },
                UiRect::new(r.x + (r.w - 32.0) * 0.5, r.y + 6.0, 32.0, 32.0),
                theme.text_primary,
            );
            canvas.draw_text_wrapped(
                text,
                entry.name.as_str(),
                UiRect::new(r.x + 3.0, r.y + 44.0, r.w - 6.0, 36.0),
                theme.text_primary,
                small.font_size,
                17.0,
                TextAlign::Center,
                if entry.name.as_str().contains(' ') {
                    2
                } else {
                    1
                },
            );
            if hover && input.pointer_just_pressed && !entry.path.is_empty() {
                self.pressed_drag = Some((DragPayload::app(entry), input.pointer_pos));
            }
            if hover
                && input.pointer_just_released
                && self.pressed_drag.is_some()
                && !self.drag_active
                && !self.home_scroll.pointer_captured()
            {
                activate = Some(entry.exec);
            }
        }
        let mut recent_apps = ArenaVec::new_in(bump);
        for (_, entry) in self.entries.iter().flat_map(FixedSlotArena::iter) {
            if self.usage.iter().any(|(exec, _, _)| *exec == entry.exec) {
                recent_apps.push(entry);
            }
        }
        recent_apps.sort_unstable_by_key(|entry| {
            std::cmp::Reverse(
                self.usage
                    .iter()
                    .find(|(exec, _, _)| *exec == entry.exec)
                    .map(|(_, _, last)| *last)
                    .unwrap_or(0),
            )
        });
        let recent_limit = recent_columns * 2;
        let mut recent_index = 0;
        for entry in recent_apps.iter().take(recent_limit) {
            let r = UiRect::new(
                x + (recent_index % recent_columns) as f32 * width / recent_columns as f32,
                top + 278.0 + (recent_index / recent_columns) as f32 * 56.0,
                width / recent_columns as f32 - 8.0,
                52.0,
            );
            recent_index += 1;
            if r.y < body.y || r.y + r.h > body.y + body.h {
                continue;
            }
            let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hover {
                RectWidget::rounded_bordered(r, theme.bg_hover, theme.border, 6.0)
                    .draw(canvas, theme);
            }
            self.icon_cache.draw_icon(
                canvas,
                if entry.icon.is_empty() {
                    entry.category.icon()
                } else {
                    entry.icon.as_str()
                },
                UiRect::new(r.x + 6.0, r.y + 10.0, 30.0, 30.0),
                theme.text_primary,
            );
            menu_label(
                canvas,
                text,
                &small,
                entry.name.as_str(),
                UiRect::new(r.x + 44.0, r.y + 2.0, r.w - 48.0, 25.0),
                TextAlign::Left,
            );
            canvas.draw_text(
                text,
                "Usada recientemente",
                UiRect::new(r.x + 44.0, r.y + 27.0, r.w - 48.0, 22.0),
                theme.text_secondary,
                11.0,
            );
            if hover && input.pointer_just_pressed && !entry.path.is_empty() {
                self.pressed_drag = Some((DragPayload::app(entry), input.pointer_pos));
            }
            if hover
                && input.pointer_just_released
                && !self.drag_active
                && !self.home_scroll.pointer_captured()
            {
                activate = Some(entry.exec);
            }
        }
        for (_, file) in self
            .files
            .iter()
            .flat_map(FixedSlotArena::iter)
            .filter(|(_, f)| f.kind != search::FileKind::Folder)
            .take(recent_limit.saturating_sub(recent_index))
        {
            let r = UiRect::new(
                x + (recent_index % recent_columns) as f32 * width / recent_columns as f32,
                top + 278.0 + (recent_index / recent_columns) as f32 * 56.0,
                width / recent_columns as f32 - 8.0,
                52.0,
            );
            recent_index += 1;
            if r.y < body.y || r.y + r.h > body.y + body.h {
                continue;
            }
            let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hover {
                RectWidget::rounded_bordered(r, theme.bg_hover, theme.border, 6.0)
                    .draw(canvas, theme);
            }
            self.icon_cache.draw_icon(
                canvas,
                if file.kind == search::FileKind::Photo {
                    "image-x-generic"
                } else {
                    "text-x-generic"
                },
                UiRect::new(r.x + 6.0, r.y + 10.0, 30.0, 30.0),
                theme.text_primary,
            );
            menu_label(
                canvas,
                text,
                &small,
                file.name.as_str(),
                UiRect::new(r.x + 44.0, r.y + 2.0, r.w - 48.0, 25.0),
                TextAlign::Left,
            );
            canvas.draw_text(
                text,
                "Modificado recientemente",
                UiRect::new(r.x + 44.0, r.y + 27.0, r.w - 48.0, 22.0),
                theme.text_secondary,
                11.0,
            );
            if hover && input.pointer_just_pressed && !file.path.is_empty() {
                self.pressed_drag = Some((DragPayload::file(file), input.pointer_pos));
            }
            if hover
                && input.pointer_just_released
                && !self.drag_active
                && !self.home_scroll.pointer_captured()
            {
                *self.chosen_file.borrow_mut() = Some(file.path);
                return false;
            }
        }
        if recent_index == 0 && top + 278.0 >= body.y {
            menu_label(
                canvas,
                text,
                &small,
                "Tus aplicaciones y archivos recientes aparecerán aquí",
                UiRect::new(x, top + 278.0, width, 42.0),
                TextAlign::Left,
            );
        }
        let view = UiRect::new(x + width - 240.0, top + 418.0, 240.0, 28.0);
        if view.y >= body.y && view.y + view.h <= body.y + body.h {
            menu_label(
                canvas,
                text,
                &small,
                "Visualización: Categoría  ▾",
                view,
                TextAlign::Right,
            );
            if view.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_released
            {
                self.show_all = true;
                self.active_cat = AppCategory::All;
                self.redraw_pending = true;
                self.list_scroll.reset();
                self.selected_idx = 0;
            }
        }
        for (i, cat) in AppCategory::ALL_TABS.iter().skip(1).enumerate() {
            let r = UiRect::new(
                x + (i % category_columns) as f32 * width / category_columns as f32,
                top + 464.0 + (i / category_columns) as f32 * 192.0,
                width / category_columns as f32 - 14.0,
                174.0,
            );
            if r.y < body.y || r.y >= body.y + body.h {
                continue;
            }
            let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1)
                && body.contains(input.pointer_pos.0, input.pointer_pos.1);
            let card = UiRect::new(r.x, r.y, r.w, 148.0_f32.min(body.y + body.h - r.y));
            RectWidget::rounded_bordered(
                card,
                if hover {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                },
                theme.border,
                10.0,
            )
            .draw(canvas, theme);
            let mut preview_count = 0;
            for (j, (_, entry)) in self
                .entries
                .iter()
                .flat_map(FixedSlotArena::iter)
                .filter(|(_, e)| e.category == *cat)
                .take(4)
                .enumerate()
            {
                preview_count += 1;
                let ir = UiRect::new(
                    r.x + 24.0 + (j % 2) as f32 * (r.w - 80.0),
                    r.y + 24.0 + (j / 2) as f32 * 56.0,
                    32.0,
                    32.0,
                );
                if ir.y + ir.h <= body.y + body.h {
                    self.icon_cache.draw_icon(
                        canvas,
                        if entry.icon.is_empty() {
                            cat.icon()
                        } else {
                            entry.icon.as_str()
                        },
                        ir,
                        theme.text_primary,
                    );
                }
            }
            if preview_count == 0 {
                if r.y + 80.0 <= body.y + body.h {
                    self.icon_cache.draw_icon(
                        canvas,
                        cat.icon(),
                        UiRect::new(r.x + (r.w - 40.0) * 0.5, r.y + 30.0, 40.0, 40.0),
                        theme.text_secondary,
                    );
                }
                if r.y + 116.0 <= body.y + body.h {
                    canvas.draw_text_aligned(
                        text,
                        "Sin aplicaciones",
                        UiRect::new(r.x + 4.0, r.y + 88.0, r.w - 8.0, 24.0),
                        theme.text_secondary,
                        11.0,
                        16.0,
                        TextAlign::Center,
                    );
                }
            }
            if r.y + r.h <= body.y + body.h {
                menu_label(
                    canvas,
                    text,
                    &small,
                    cat.label(),
                    UiRect::new(r.x, r.y + 148.0, r.w, 26.0),
                    TextAlign::Center,
                );
            }
            if hover && input.pointer_just_released && !self.home_scroll.pointer_captured() {
                self.active_cat = *cat;
                self.show_all = true;
                self.redraw_pending = true;
                self.selected_idx = 0;
                self.list_scroll.reset();
            }
        }
        if let Some(track) = scroll_track {
            self.home_scroll
                .draw_scrollbar(canvas, input, theme, track, body.h, content_height);
        }
        if input.key_enter {
            activate = apps.get(self.selected_idx).map(|e| e.exec);
        }
        if input.pointer_pressed {
            if let Some((payload, (sx, sy))) = self.pressed_drag {
                if !payload.path.is_empty()
                    && (input.pointer_pos.0 - sx).hypot(input.pointer_pos.1 - sy) >= 6.0
                {
                    self.drag_payload = Some(payload);
                    self.pressed_drag = None;
                }
            }
        } else {
            self.pressed_drag = None;
        }
        if let Some(exec) = activate {
            *self.chosen_exec.borrow_mut() = Some(exec);
            return false;
        }
        true
    }
}

impl MenuApp {
    fn menu_bounds(&self, width: u32, height: u32) -> UiRect {
        let panel = self.appearance.panel_height.max(48);
        let w = MENU_WIDTH.min(width.saturating_sub(24).max(1));
        let h = MENU_HEIGHT.min(height.saturating_sub(panel + 24).max(1));
        UiRect::new(
            width.saturating_sub(w) as f32 * 0.5,
            height.saturating_sub(h + panel + 12) as f32,
            w as f32,
            h as f32,
        )
    }
}

impl LayerAppHandler for MenuApp {
    fn uses_window_material(&self) -> bool {
        false
    }
    fn prepare_canvas(&mut self, canvas: &mut SurfaceCanvas) {
        let bounds = self.menu_bounds(canvas.width(), canvas.height());
        if let Some(local) = &mut self.menu_canvas {
            local.resize(bounds.w as u32, bounds.h as u32);
            if self.menu_material_dirty {
                let mut cfg = self.appearance.clone();
                // Acrylic keeps the asynchronous live-capture path. Other materials
                // use the exact cached wallpaper texture shared by native windows.
                if cfg.window_material.kind == core_ui::MaterialKind::Acrylic {
                    cfg.window_material.kind = core_ui::MaterialKind::Solid;
                }
                local.configure_material(&cfg);
                self.menu_material_dirty = false;
            }
        }
    }
    fn prepare_background(&mut self, size: (u32, u32), origin: (i32, i32), native_blur: bool) {
        self.backdrop = None;
        self.backdrop_updates = None;
        if self.appearance.window_material.kind == core_ui::MaterialKind::Acrylic
            && !native_blur
            && self.appearance.menu_blur
            && self.appearance.menu_opacity() < 100
        {
            let mut bounds = self.menu_bounds(size.0, size.1);
            bounds.x += origin.0 as f32;
            bounds.y += origin.1 as f32;
            // Screenshot services can time out. Never hold up mapping or input
            // while preparing this optional decoration.
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            self.backdrop_updates = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(backdrop::Backdrop::capture(bounds));
            });
        }
    }

    fn on_tick(&mut self) -> bool {
        self.close_requested.load(Ordering::Acquire)
    }

    fn accepts_dnd_drop(&self) -> bool {
        false
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        if self.redraw_pending {
            return Some(Duration::ZERO);
        }
        let animation = if self.show_all
            || self.search_recent
            || !self.query.is_empty()
            || self.active_cat != AppCategory::All
        {
            self.list_scroll.next_frame_in()
        } else {
            self.home_scroll.next_frame_in()
        };
        let refresh = self.updates.as_ref().map(|_| {
            self.next_refresh
                .saturating_duration_since(std::time::Instant::now())
        });
        animation.into_iter().chain(refresh).min()
    }

    fn on_timer_ready(&mut self) -> bool {
        let animation = if self.show_all
            || self.search_recent
            || !self.query.is_empty()
            || self.active_cat != AppCategory::All
        {
            self.list_scroll.next_frame_in()
        } else {
            self.home_scroll.next_frame_in()
        };
        let redraw = std::mem::take(&mut self.redraw_pending) || animation.is_some();
        self.next_refresh = std::time::Instant::now() + Duration::from_millis(250);
        let mut changed = redraw | self.icon_cache.poll();
        if let Some(result) = self.backdrop_updates.as_ref().map(|rx| rx.try_recv()) {
            match result {
                Ok(backdrop) => {
                    self.backdrop = backdrop;
                    self.backdrop_updates = None;
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.backdrop_updates = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(entries) = self.updates.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.entries = entries;
            self.scroll_offset = 0;
            self.list_scroll.reset();
            self.selected_idx = 0;
            changed = true;
        }
        if let Some(files) = self.file_updates.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.files = files;
            self.selected_idx = 0;
            self.list_scroll.reset();
            changed = true;
        }
        changed
    }

    fn input_region_rect(&self) -> Option<UiRect> {
        self.drag_active.then(|| UiRect::new(0.0, 0.0, 0.0, 0.0))
    }

    fn take_drag_request(&mut self) -> Option<core_ui::DragRequest> {
        let item = self.drag_payload.take()?;
        self.drag_active = true;
        Some(core_ui::DragRequest {
            uri_list: core_ui::paths_to_uri_list([item.path.as_str()]),
            copy_only: true,
            label: item.label,
            is_dir: item.is_dir,
            application: item.application,
        })
    }

    fn on_drag_end(&mut self) {
        self.drag_active = false;
        self.pressed_drag = None;
        self.drag_payload = None;
        self.redraw_pending = true;
    }

    fn blur_region_rect(&self, width: u32, height: u32) -> Option<UiRect> {
        Some(
            if self.appearance.window_material.kind == core_ui::MaterialKind::Acrylic
                && self.backdrop.is_none()
                && self.appearance.menu_blur
                && self.appearance.menu_opacity() < 100
            {
                self.menu_bounds(width, height)
            } else {
                UiRect::new(0.0, 0.0, 0.0, 0.0)
            },
        )
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.icon_cache.set_theme(cfg.icon_theme.as_str());
        self.appearance = cfg.clone();
        self.menu_material_dirty = true;
        self.gtk_palette = gtk_palette(cfg);
    }
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let width = canvas.width() as usize;
        let height = canvas.height() as usize;
        let rect = self.menu_bounds(canvas.width(), canvas.height());
        let x = rect.x as usize;
        let y = rect.y as usize;
        let local_width = rect.w as u32;
        let local_height = rect.h as u32;
        if !self.drag_active
            && input.pointer_just_pressed
            && !rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            return false;
        }
        let Some(mut local) = self.menu_canvas.take() else {
            return false;
        };
        let mut local_input = input.clone();
        local_input.pointer_pos.0 -= x as f32;
        local_input.pointer_pos.1 -= y as f32;
        let keep = self.draw_menu(&mut local, text, &local_input, theme, bump);
        canvas.clear(core_ui::ColorRgba::rgba(0, 0, 0, 0));
        let backdrop = self.backdrop.as_ref().filter(|_| {
            self.appearance.window_material.kind == core_ui::MaterialKind::Acrylic
                && self.appearance.menu_blur
                && self.appearance.menu_opacity() < 100
        });
        let source = local.pixmap().data();
        let target = canvas.pixmap_mut().data_mut();
        let columns = (local_width as usize).min(width.saturating_sub(x));
        for row in 0..(local_height as usize).min(height.saturating_sub(y)) {
            let offset = ((row + y) * width + x) * 4;
            let source_offset = row * local_width as usize * 4;
            target[offset..offset + columns * 4]
                .copy_from_slice(&source[source_offset..source_offset + columns * 4]);
            if let Some(bg) = backdrop {
                for (column, fg) in target[offset..offset + columns * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    let back = bg.sample(column as u32, row as u32, local_width, local_height);
                    let inverse = 255 - u16::from(fg[3]);
                    for c in 0..4 {
                        fg[c] = (u16::from(fg[c]) + (u16::from(back[c]) * inverse + 127) / 255)
                            .min(255) as u8;
                    }
                }
            }
        }
        self.menu_canvas = Some(local);
        keep
    }
}

impl MenuApp {
    fn draw_menu(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape && self.popup.take().is_some() {
            self.redraw_pending = true;
            return true;
        }
        if input.key_escape
            || (input.focus_lost && !self.drag_active)
            || self.close_requested.load(Ordering::Acquire)
        {
            return false;
        }

        let mut menu_theme = self.gtk_palette.unwrap_or(*theme);
        if let Some(color) = self.appearance.menu_color {
            menu_theme.bg_window = color;
            menu_theme.bg_panel = color;
            menu_theme.bg_widget = color;
        }
        let alpha = (u16::from(self.appearance.menu_opacity()) * 255 / 100) as u8;
        menu_theme.bg_window.a = alpha;
        menu_theme.bg_panel.a = alpha;
        menu_theme.bg_widget.a = alpha;
        let theme = &menu_theme;
        let mut search_input = input.clone();
        let select_all = self.popup.is_none()
            && (matches!(input.captured_shortcut.as_str(), "Control+A" | "Control+E")
                || (input.mod_ctrl && matches!(input.typed_text.as_str(), "a" | "A" | "e" | "E")));
        if select_all {
            self.query_selected = true;
            // Some keyboard layouts report the letter as text even with Control held.
            search_input.typed_text.clear();
        } else if self.query_selected
            && (!input.typed_text.is_empty() || input.key_backspace || input.key_delete)
        {
            self.query.clear();
            self.query_selected = false;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.list_scroll.reset();
        }
        if input.pointer_just_pressed || input.key_left || input.key_right {
            self.query_selected = false;
        }
        let popup_was_open = self.popup.is_some();
        let popup_input = input;
        let blocked_input = InputState::new();
        let input = if self.popup.is_some() {
            &blocked_input
        } else {
            input
        };
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(core_ui::ColorRgba::rgba(0, 0, 0, 0));
        let root = UiRect::new(0.0, 0.0, w, h);
        let mut root_fill = theme.bg_window;
        if self.appearance.window_material.kind != core_ui::MaterialKind::Acrylic {
            root_fill.a = 255;
        }
        RectWidget::rounded_bordered(root, root_fill, theme.border, 12.0)
            .draw_surface(canvas, theme);

        let inner = root.inset(24.0);
        let (search_r, rest) = inner.split_top(34.0);
        RectWidget::rounded_bordered(search_r, theme.bg_panel, theme.border, 17.0)
            .draw(canvas, theme);
        let search_theme = Theme {
            border: theme.bg_panel,
            border_focus: theme.bg_panel,
            border_radius: 17.0,
            ..*theme
        };
        let input_res = TextInputWidget {
            rect: UiRect::new(
                search_r.x + 40.0,
                search_r.y + 2.0,
                search_r.w - 46.0,
                search_r.h - 4.0,
            ),
            placeholder: "Buscar aplicaciones, configuraciones y documentos",
            password_mode: false,
            focused: true,
        }
        .show(
            canvas,
            text,
            if self.popup.is_some() {
                input
            } else {
                &search_input
            },
            &search_theme,
            bump,
            &mut self.query,
        );
        if self.query_selected && !self.query.is_empty() {
            let selection = UiRect::new(
                search_r.x + 48.0,
                search_r.y + 4.0,
                search_r.w - 62.0,
                search_r.h - 8.0,
            );
            RectWidget::new(selection, theme.accent).draw(canvas, theme);
            canvas.draw_text_aligned(
                text,
                self.query.as_str(),
                selection,
                theme.text_on_accent,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }
        if self.query.is_empty() {
            canvas.draw_text_aligned(
                text,
                "Buscar aplicaciones, configuraciones y documentos",
                UiRect::new(search_r.x + 60.0, search_r.y, search_r.w - 72.0, search_r.h),
                theme.text_secondary,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }

        self.fluent(
            canvas,
            "search",
            UiRect::new(search_r.x + 10.0, search_r.y + 5.0, 24.0, 24.0),
            theme,
            bump,
        );
        if input_res.changed {
            self.search_recent = false;
            self.search_options = false;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.list_scroll.reset();
        }

        let (_, rest) = rest.split_top(20.0);
        let footer_h = 42.0;
        let (body_r, footer_r) = rest.split_top((rest.h - footer_h - 8.0).max(120.0));
        if !self.query.is_empty() || self.search_recent {
            if !self.search_view(canvas, text, input, theme, bump, body_r) {
                return false;
            }
        } else if !self.show_all && self.active_cat == AppCategory::All {
            if !self.home(canvas, text, input, theme, bump, body_r) {
                return false;
            }
        } else {
            let back = UiRect::new(body_r.x, body_r.y, 100.0, 28.0);
            menu_label(canvas, text, theme, "‹  Atrás", back, TextAlign::Left);
            if back.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_released
            {
                self.redraw_pending = true;
                self.show_all = false;
                self.active_cat = AppCategory::All;
                self.query.clear();
                self.selected_idx = 0;
            }
            let (_, body_r) = body_r.split_top(36.0);
            let (cat_col, apps_col) = body_r.split_left(148.0);
            let (_, apps_inner) = apps_col.split_left(8.0);
            let (icon_col, list_r) = apps_inner.split_left(28.0);

            let mut cat_y = cat_col.y;
            let cat_btn_h = 30.0;
            for cat in AppCategory::ALL_TABS {
                if cat_y + cat_btn_h > cat_col.y + cat_col.h {
                    break;
                }
                let is_active = self.active_cat == cat;
                let btn_r = UiRect::new(cat_col.x, cat_y, cat_col.w, cat_btn_h);
                let hovered = btn_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let clicked = hovered && input.pointer_just_released;
                let fill = if is_active {
                    theme.accent
                } else if hovered && input.pointer_pressed {
                    theme.bg_active
                } else if hovered {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                };
                let border = if is_active {
                    theme.border_focus
                } else {
                    theme.border
                };
                RectWidget::rounded_bordered(btn_r, fill, border, theme.border_radius)
                    .draw(canvas, theme);
                let ic_fg = if is_active {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                };
                self.icon_cache.draw_icon(
                    canvas,
                    cat.icon(),
                    UiRect::new(btn_r.x + 8.0, btn_r.y + 6.0, 18.0, 18.0),
                    ic_fg,
                );
                let lbl_r =
                    UiRect::new(btn_r.x + 32.0, btn_r.y, (btn_r.w - 36.0).max(1.0), btn_r.h);
                canvas.draw_text_aligned(
                    text,
                    cat.label(),
                    lbl_r,
                    ic_fg,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
                if hovered {
                    match self.hover_cat {
                        Some((prev_cat, since)) if prev_cat == cat => {
                            if !is_active && since.elapsed() >= Duration::from_millis(150) {
                                self.redraw_pending = true;
                                self.active_cat = cat;
                                self.selected_idx = 0;
                                self.scroll_offset = 0;
                                self.list_scroll.reset();
                            }
                        }
                        _ => {
                            self.hover_cat = Some((cat, std::time::Instant::now()));
                        }
                    }
                }
                if clicked {
                    self.redraw_pending = true;
                    self.active_cat = cat;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                    self.list_scroll.reset();
                }
                cat_y += cat_btn_h + 4.0;
            }

            let q = self.query.as_str();
            let mut list_items: ArenaVec<ListItem<'_>> = ArenaVec::new_in(bump);
            let mut slot_ids: ArenaVec<&MenuEntrySlot> = ArenaVec::new_in(bump);

            for (_, entry) in self.entries.iter().flat_map(FixedSlotArena::iter) {
                let cat_ok = !q.is_empty()
                    || self.active_cat == AppCategory::All
                    || entry.category == self.active_cat;
                let text_ok = contains_ascii_ci(entry.name.as_str(), q)
                    || contains_ascii_ci(entry.comment.as_str(), q)
                    || contains_ascii_ci(entry.exec.as_str(), q);
                if cat_ok && text_ok {
                    let primary = CycleArena::alloc_str(bump, entry.name.as_str());
                    let secondary = Some(CycleArena::alloc_str(bump, entry.category.label()));
                    list_items.push(ListItem { primary, secondary });
                    slot_ids.push(entry);
                }
            }

            let list_res = ListWidget {
                rect: list_r,
                items: &list_items,
                row_height: 28.0,
                focused: true,
            }
            .show_scrolled(
                canvas,
                text,
                input,
                theme,
                &mut self.selected_idx,
                &mut self.list_scroll,
            );

            if list_items.is_empty() {
                canvas.draw_text_aligned(
                    text,
                    "No hay aplicaciones en esta categoría",
                    list_r.inset(12.0),
                    theme.text_secondary,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
            }
            self.scroll_offset = (self.list_scroll.offset() / 28.0).floor() as usize;
            let vis_rows = ((icon_col.h - 4.0) / 28.0).ceil().max(1.0) as usize + 1;
            for (vis_idx, sid) in slot_ids
                .iter()
                .skip(self.scroll_offset)
                .take(vis_rows)
                .enumerate()
            {
                {
                    let entry = sid;
                    let ic_name = if entry.icon.is_empty() {
                        entry.category.icon()
                    } else {
                        entry.icon.as_str()
                    };
                    let ic_r = UiRect::new(
                        icon_col.x + 4.0,
                        icon_col.y + 4.0 + vis_idx as f32 * 28.0 - self.list_scroll.offset() % 28.0,
                        20.0,
                        20.0,
                    );
                    if ic_r.y >= icon_col.y + 2.0
                        && ic_r.y + ic_r.h <= icon_col.y + icon_col.h - 2.0
                    {
                        self.icon_cache
                            .draw_icon(canvas, ic_name, ic_r, theme.text_primary);
                    }
                }
            }

            let (x, y) = input.pointer_pos;
            let row_area = UiRect::new(
                icon_col.x,
                list_r.y + 2.0,
                icon_col.w + list_r.w - 2.0,
                (list_r.h - 4.0).max(0.0),
            );
            if input.pointer_just_pressed
                && row_area.contains(x, y)
                && !self.list_scroll.pointer_captured()
            {
                let row = ((y - list_r.y - 2.0 + self.list_scroll.offset()) / 28.0) as usize;
                self.pressed_drag = slot_ids
                    .get(row)
                    .filter(|entry| !entry.path.is_empty())
                    .map(|entry| (DragPayload::app(entry), (x, y)));
            }
            if !input.pointer_pressed {
                self.pressed_drag = None;
            } else if let Some((payload, (start_x, start_y))) = self.pressed_drag {
                if (x - start_x).hypot(y - start_y) >= 6.0 {
                    self.drag_payload = Some(payload);
                    self.pressed_drag = None;
                    return true;
                }
            }

            if let Some(idx) = list_res.activated_index {
                if let Some(slot) = slot_ids.get(idx) {
                    *self.chosen_exec.borrow_mut() = Some(slot.exec);
                    return false;
                }
            } else if input_res.submitted && !self.query.is_empty() && slot_ids.is_empty() {
                *self.chosen_exec.borrow_mut() =
                    Some(InlineStr::from_str_truncate(self.query.as_str()));
                return false;
            }
        }
        let mut footer_input = input.clone();
        if self.home_scroll.pointer_captured() || self.list_scroll.pointer_captured() {
            footer_input.pointer_just_pressed = false;
            footer_input.pointer_just_released = false;
        }
        let input = &footer_input;
        let bar = UiRect::new(1.0, footer_r.y, w - 2.0, h - footer_r.y - 1.0);
        let user = UiRect::new(32.0, bar.y + (bar.h - 40.0) * 0.5, 280.0, 40.0);
        let power = UiRect::new(w - 76.0, user.y, 44.0, user.h);
        RectWidget::rounded_bordered(bar, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);
        self.fluent(
            canvas,
            "person",
            UiRect::new(user.x + 8.0, user.y + (user.h - 24.0) * 0.5, 24.0, 24.0),
            theme,
            bump,
        );
        menu_label(
            canvas,
            text,
            theme,
            self.user_name.as_str(),
            UiRect::new(user.x + 44.0, user.y, user.w - 44.0, user.h),
            TextAlign::Left,
        );
        if power.contains(input.pointer_pos.0, input.pointer_pos.1) {
            RectWidget::rounded_bordered(power, theme.bg_hover, theme.border, 6.0)
                .draw(canvas, theme);
            if input.pointer_just_released {
                self.popup = Some(true);
                self.popup_selected = 0;
            }
        }
        if user.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_released {
            self.popup = Some(false);
            self.popup_selected = 0;
        }
        self.fluent(
            canvas,
            "power",
            UiRect::new(power.x + 10.0, power.y + 8.0, 24.0, 24.0),
            theme,
            bump,
        );

        if let Some(is_power) = self.popup {
            let actions: &[(&str, &str, &str)] = if is_power {
                &[
                    ("Bloquear", "rx-lock", "lock_closed"),
                    ("Suspender", "systemctl suspend", "snooze"),
                    ("Apagar", "systemctl poweroff", "power"),
                    ("Reiniciar", "systemctl reboot", "arrow_clockwise"),
                ]
            } else {
                &[
                    ("Configuración", "rx-settings", "settings"),
                    ("Bloquear", "rx-lock", "lock_closed"),
                    ("Cerrar sesión", "rx-leave --logout", "sign_out"),
                ]
            };
            let popup = UiRect::new(
                if is_power { w - 204.0 } else { 24.0 },
                bar.y - actions.len() as f32 * 38.0 - 16.0,
                180.0,
                actions.len() as f32 * 38.0 + 12.0,
            );
            RectWidget::rounded_bordered(popup, theme.bg_window, theme.border, 8.0)
                .draw(canvas, theme);
            if popup_input.key_down || popup_input.key_tab {
                self.popup_selected = (self.popup_selected + 1) % actions.len();
            }
            if popup_input.key_up {
                self.popup_selected = (self.popup_selected + actions.len() - 1) % actions.len();
            }
            for (i, (label, command, icon)) in actions.iter().enumerate() {
                let row = UiRect::new(
                    popup.x + 6.0,
                    popup.y + 6.0 + i as f32 * 38.0,
                    popup.w - 12.0,
                    38.0,
                );
                let hover = row.contains(popup_input.pointer_pos.0, popup_input.pointer_pos.1);
                if hover || i == self.popup_selected {
                    RectWidget::rounded_bordered(row, theme.bg_hover, theme.bg_hover, 4.0)
                        .draw(canvas, theme);
                }
                self.fluent(
                    canvas,
                    icon,
                    UiRect::new(row.x + 8.0, row.y + 7.0, 24.0, 24.0),
                    theme,
                    bump,
                );
                menu_label(
                    canvas,
                    text,
                    theme,
                    label,
                    UiRect::new(row.x + 40.0, row.y, row.w - 44.0, row.h),
                    TextAlign::Left,
                );
                if (hover && popup_input.pointer_just_released)
                    || (popup_input.key_enter && i == self.popup_selected)
                {
                    *self.chosen_exec.borrow_mut() = Some(InlineStr::from_str_truncate(command));
                    return false;
                }
            }
            let toggle = if is_power { power } else { user };
            if popup_input.pointer_just_released
                && !popup.contains(popup_input.pointer_pos.0, popup_input.pointer_pos.1)
                && (popup_was_open
                    || !toggle.contains(popup_input.pointer_pos.0, popup_input.pointer_pos.1))
            {
                self.popup = None;
                self.redraw_pending = true;
            }
        }

        if input.pointer_just_released
            || (self.home_scroll.pointer_captured() && !input.pointer_pressed)
            || (self.list_scroll.pointer_captured() && !input.pointer_pressed)
        {
            self.home_scroll.finish_pointer_release();
            self.list_scroll.finish_pointer_release();
        }

        true
    }
}

fn gtk_palette(cfg: &ArenaConfig) -> Option<Theme> {
    if !cfg.menu_follow_gtk {
        return None;
    }
    core_ui::theme_loader::load_theme_by_spec(&format!("gtk:{}", cfg.gtk_theme.as_str()))
        .or_else(core_ui::theme_loader::load_active_system_theme)
}
fn usage_path() -> Option<PathBuf> {
    Some(
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?
            .join("arenade/menu-usage"),
    )
}
fn load_usage() -> Vec<(InlineStr<128>, u32, u64)> {
    let Some(path) = usage_path() else {
        return Vec::new();
    };
    let Ok(raw) = core_ui::security::read_text(path, 131072) else {
        return Vec::new();
    };
    raw.lines()
        .take(512)
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let count = fields.next()?.parse().ok()?;
            let last = fields.next()?.parse().ok()?;
            let exec = fields.next()?;
            if exec.len() > 128 {
                return None;
            }
            Some((InlineStr::from_str_truncate(exec), count, last))
        })
        .collect()
}
fn record_usage(exec: &str) {
    if exec.contains(['\n', '\r']) {
        return;
    }
    let Some(path) = usage_path() else {
        return;
    };
    let mut usage = load_usage();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Some((_, count, last)) = usage.iter_mut().find(|(key, _, _)| key.as_str() == exec) {
        *count = count.saturating_add(1);
        *last = now;
    } else {
        if usage.len() >= 512 {
            usage.sort_unstable_by_key(|(_, _, last)| *last);
            usage.remove(0);
        }
        usage.push((InlineStr::from_str_truncate(exec), 1, now));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut raw = String::new();
    use std::fmt::Write as _;
    for (key, count, last) in usage {
        let _ = writeln!(raw, "{count}\t{last}\t{key}");
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Ok(mut file) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
    {
        if file.write_all(raw.as_bytes()).is_ok() {
            let _ = std::fs::rename(&temp, &path);
        }
        let _ = std::fs::remove_file(temp);
    }
}

fn spawn_command(cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed == "rx-lock" || trimmed == "rx-dm" || trimmed == "kruel-dm" {
        let _ = core_ui::config::spawn_screen_locker();
        return;
    }
    let Some(args) = core_ui::security::split_command(trimmed) else {
        return;
    };
    let executable = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(&args[0])))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(&args[0]));
    let _ = Command::new(executable)
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn audit_100_frames_zero_growth() {
    let entries = vec![
        parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Firefox\nCategories=Network;WebBrowser;\nExec=firefox-esr %u\n",
        )
        .unwrap(),
        parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Kitty\nCategories=System;TerminalEmulator;\nExec=kitty\n",
        )
        .unwrap(),
];

    let chosen = Rc::new(RefCell::new(None));
    let mut app = MenuApp::new(
        freeze_index(&entries),
        chosen,
        Arc::new(AtomicBool::new(false)),
    );
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(640, 660).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.draw_menu(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.draw_menu(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    println!("rx-menu self-test ok");
}

type SingleInstanceGuard = std::mem::DropGuard<(File, PathBuf), fn((File, PathBuf))>;

fn cleanup_single_instance((_lock_file, sock_path): (File, PathBuf)) {
    let _ = std::fs::remove_file(&sock_path);
}

/// Acquires `$XDG_RUNTIME_DIR/rx-menu.lock` via `flock`.
/// If another `rx-menu` instance already holds the lock, signals it via
/// `$XDG_RUNTIME_DIR/rx-menu.sock` to close cleanly and returns `None`.
fn acquire_or_toggle_at(dir: &Path) -> Option<(SingleInstanceGuard, Arc<AtomicBool>)> {
    let lock_path = dir.join("rx-menu.lock");
    let sock_path = dir.join("rx-menu.sock");

    let Ok(mut lock_file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
    else {
        return Some((
            std::mem::DropGuard::new(
                (
                    OpenOptions::new().read(true).open("/dev/null").ok()?,
                    sock_path,
                ),
                cleanup_single_instance,
            ),
            Arc::new(AtomicBool::new(false)),
        ));
    };

    match lock_file.try_lock() {
        Ok(()) => {
            let _ = lock_file.set_len(0);
            let _ = writeln!(lock_file, "{}", std::process::id());
            let _ = std::fs::remove_file(&sock_path);
            let close_requested = Arc::new(AtomicBool::new(false));
            if let Ok(listener) = core_ui::security::bind_private_socket(&sock_path) {
                let flag = close_requested.clone();
                let _ = std::thread::Builder::new()
                    .name("rx-menu-ctl".to_string())
                    .spawn(move || {
                        if let Some(mut stream) = listener
                            .incoming()
                            .flatten()
                            .find(core_ui::security::same_user)
                        {
                            let _ = stream.write_all(b"ok\n");
                            flag.store(true, Ordering::Release);
                        }
                    });
            }
            Some((
                std::mem::DropGuard::new((lock_file, sock_path), cleanup_single_instance),
                close_requested,
            ))
        }
        Err(TryLockError::WouldBlock) => {
            for _ in 0..5 {
                if let Ok(mut stream) = core_ui::security::connect_private_socket(&sock_path) {
                    let _ = stream.write_all(b"close\n");
                    let _ = stream.flush();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }
        Err(_) => None,
    }
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let instance = match core_ui::security::runtime_dir() {
        Some(dir) => acquire_or_toggle_at(&dir).map(|(guard, flag)| (Some(guard), flag)),
        None => Some((None, Arc::new(AtomicBool::new(false)))),
    };
    let Some((_instance_guard, close_requested)) = instance else {
        return;
    };

    let roots = core_ui::applications::application_dirs();
    let cache_path = cache::path();
    let entries = cache_path.as_deref().map(cache::load).unwrap_or_default();
    let mut previous = entries.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    std::thread::spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            let entries = scan_applications(&roots);
            if entries != previous {
                match tx.try_send(freeze_index(&entries)) {
                    Ok(()) => {
                        if let Some(path) = cache_path.as_deref() {
                            let _ = cache::save(path, &entries);
                        }
                        previous = entries;
                    }
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                }
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });

    let chosen_exec = Rc::new(RefCell::new(None));
    let mut app = MenuApp::new(freeze_index(&entries), chosen_exec.clone(), close_requested);
    app.updates = Some(rx);
    let (file_tx, file_rx) = std::sync::mpsc::sync_channel(1);
    app.file_updates = Some(file_rx);
    let chosen_file = app.chosen_file.clone();
    std::thread::spawn(move || {
        let files = scan_files(&file_roots());
        let _ = file_tx.send(freeze_files(&files));
    });

    let cfg = LayerSurfaceConfig {
        namespace: "rx-menu",
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        width: MENU_WIDTH,
        height: MENU_HEIGHT,
        // The bottom margin already includes the panel; ignore its reserved zone.
        exclusive_zone: -1,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        margin: (0, 0, 0, 0),
        tick_interval: Duration::from_millis(250),
    };

    let result = run_layer_app(cfg, app);
    stop.store(true, Ordering::Release);
    if let Err(err) = result {
        eprintln!("rx-menu: Wayland error: {err}");
        std::process::exit(1);
    }

    let cmd_opt = chosen_exec.borrow_mut().take();
    if let Some(cmd) = cmd_opt {
        spawn_command(cmd.as_str());
        record_usage(cmd.as_str());
    }
    let file = chosen_file.borrow_mut().take();
    if let Some(path) = file {
        let _ = Command::new("xdg-open")
            .arg(path.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_desktop_categories_accurately() {
        assert_eq!(
            classify_categories("Office;WordProcessor;"),
            AppCategory::Office
        );
        assert_eq!(
            classify_categories("Graphics;Photography;"),
            AppCategory::Creative
        );
        assert_eq!(classify_categories("Game;ActionGame;"), AppCategory::Games);

        assert_eq!(
            classify_categories("Network;WebBrowser;"),
            AppCategory::Internet
        );
        assert_eq!(
            classify_categories("Development;IDE;"),
            AppCategory::Development
        );
        assert_eq!(
            classify_categories("01-info-gathering;Security;"),
            AppCategory::Development
        );
        assert_eq!(
            classify_categories("System;TerminalEmulator;"),
            AppCategory::System
        );
        assert_eq!(
            classify_categories("Settings;DesktopSettings;"),
            AppCategory::Settings
        );
        assert_eq!(
            classify_categories("Utility;TextEditor;"),
            AppCategory::Accessories
        );
    }

    #[test]
    fn filters_by_category_or_search_query() {
        let entries = vec![
            parse_desktop_content(
                "[Desktop Entry]\nType=Application\nName=Firefox\nCategories=Network;\nExec=firefox-esr\n",
            )
            .unwrap(),
            parse_desktop_content(
                "[Desktop Entry]\nType=Application\nName=Geany\nCategories=Development;\nExec=geany\n",
            )
            .unwrap(),
];

        let chosen = Rc::new(RefCell::new(None));
        let mut app = MenuApp::new(
            freeze_index(&entries),
            chosen.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(640, 660).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        app.active_cat = AppCategory::Development;
        let mut enter_input = InputState::new();
        enter_input.key_enter = true;
        let keep =
            arena.scope(|bump| app.draw_menu(&mut canvas, &mut text, &enter_input, &theme, bump));
        assert!(!keep);
        assert_eq!(chosen.borrow().as_ref().unwrap().as_str(), "geany");
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }

    fn empty_menu() -> MenuApp {
        let mut app = MenuApp::new(
            freeze_index(&[]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        // Tests must not inherit the desktop user's live appearance settings.
        app.on_config_reload(&ArenaConfig::default());
        app
    }

    fn draw_menu(app: &mut MenuApp, input: &InputState) -> bool {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(640, 660).unwrap();
        let mut text = TextEngine::new();
        arena.scope(|bump| app.draw_menu(&mut canvas, &mut text, input, &Theme::lxqt_dark(), bump))
    }

    #[test]
    fn power_popup_opens_without_running_an_action_and_escape_dismisses_it() {
        let mut app = empty_menu();
        let mut click = InputState::new();
        click.pointer_pos = (580.0, 610.0);
        click.pointer_just_released = true;
        assert!(draw_menu(&mut app, &click));
        assert_eq!(app.popup, Some(true));
        assert!(app.chosen_exec.borrow().is_none());
        let mut escape = InputState::new();
        escape.key_escape = true;
        assert!(draw_menu(&mut app, &escape));
        assert_eq!(app.popup, None);
        assert!(!draw_menu(&mut app, &escape));
    }

    #[test]
    fn user_popup_accepts_keyboard_navigation_without_activating_apps_beneath() {
        let mut app = empty_menu();
        let mut click = InputState::new();
        click.pointer_pos = (120.0, 610.0);
        click.pointer_just_released = true;
        assert!(draw_menu(&mut app, &click));
        assert_eq!(app.popup, Some(false));
        let mut down = InputState::new();
        down.key_down = true;
        assert!(draw_menu(&mut app, &down));
        let mut enter = InputState::new();
        enter.key_enter = true;
        assert!(!draw_menu(&mut app, &enter));
        assert_eq!(
            app.chosen_exec.borrow().as_ref().unwrap().as_str(),
            "rx-lock"
        );
    }

    #[test]
    fn home_opens_all_apps_and_scrolls_categories_within_bounds() {
        let mut app = empty_menu();
        let mut scroll = InputState::new();
        scroll.pointer_pos = (320.0, 300.0);
        scroll.scroll_delta_y = 100.0;
        scroll.scroll_continuous = true;
        assert!(draw_menu(&mut app, &scroll));
        assert_eq!(app.home_scroll.offset(), 554.0);
        scroll.scroll_delta_y = -100.0;
        assert!(draw_menu(&mut app, &scroll));
        assert_eq!(app.home_scroll.offset(), 0.0);
        let mut click = InputState::new();
        click.pointer_pos = (520.0, 108.0);
        click.pointer_just_released = true;
        assert!(draw_menu(&mut app, &click));
        assert!(app.show_all);
        assert_eq!(app.next_timer_timeout(), Some(Duration::ZERO));
        assert!(app.on_timer_ready());
        assert_eq!(app.next_timer_timeout(), None);
    }

    #[test]
    fn select_all_shortcuts_replace_the_entire_query() {
        for shortcut in ["Control+A", "Control+E"] {
            let mut app = empty_menu();
            app.query = InlineStr::from_str_truncate("old query");
            let mut input = InputState::new();
            input.captured_shortcut = InlineStr::from_str_truncate(shortcut);
            input.mod_ctrl = true;
            input.typed_text =
                InlineStr::from_str_truncate(if shortcut.ends_with('A') { "a" } else { "e" });
            assert!(draw_menu(&mut app, &input));
            assert!(app.query_selected);
            assert_eq!(app.query.as_str(), "old query");
            input = InputState::new();
            input.typed_text = InlineStr::from_str_truncate("new");
            assert!(draw_menu(&mut app, &input));
            assert_eq!(app.query.as_str(), "new");
        }
    }
    #[test]
    fn outside_click_dismisses_the_menu_overlay() {
        let mut app = empty_menu();
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let mut input = InputState::new();
        input.pointer_pos = (1100.0, 300.0);
        input.pointer_just_pressed = true;
        assert!(!arena.scope(|b| app.frame(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            b
        )));
    }
    #[test]
    fn home_scrollbar_drag_reaches_end_and_releasing_over_footer_does_not_open_power() {
        let mut app = empty_menu();
        let mut input = InputState::new();
        input.pointer_pos = (606.0, 100.0);
        input.pointer_just_pressed = true;
        input.pointer_pressed = true;
        assert!(draw_menu(&mut app, &input));
        assert!(app.home_scroll.pointer_captured());
        input.pointer_just_pressed = false;
        input.pointer_pos = (606.0, 570.0);
        assert!(draw_menu(&mut app, &input));
        assert_eq!(app.home_scroll.offset(), 554.0);
        input.pointer_pos = (580.0, 620.0);
        input.pointer_pressed = false;
        input.pointer_just_released = true;
        assert!(draw_menu(&mut app, &input));
        assert!(!app.home_scroll.pointer_captured());
        assert_eq!(app.popup, None);
        assert!(app.chosen_exec.borrow().is_none());
    }

    #[test]
    fn mica_menu_uses_shared_material_without_capture_and_keeps_transparent_corners() {
        let mut app = empty_menu();
        let mut cfg = ArenaConfig::default();
        cfg.wallpaper_png.clear();
        cfg.menu_blur = true;
        cfg.window_material.kind = core_ui::MaterialKind::Mica;
        app.on_config_reload(&cfg);
        app.prepare_background((1280, 720), (0, 0), false);
        assert!(app.backdrop_updates.is_none());
        let mut output = SurfaceCanvas::new(1280, 720).unwrap();
        app.prepare_canvas(&mut output);
        let local = app.menu_canvas.as_ref().unwrap();
        let (w, h) = (local.width(), local.height());
        let storage = local.pixmap().data().as_ptr();
        let mut reference = SurfaceCanvas::new(w, h).unwrap();
        reference.configure_material(&cfg);
        reference.clear_window(cfg.theme.bg_window);
        let mut text = TextEngine::new();
        let input = InputState::new();
        let mut arena = CycleArena::new();
        let mut local = app.menu_canvas.take().unwrap();
        assert!(arena.scope(|b| app.draw_menu(&mut local, &mut text, &input, &cfg.theme, b)));
        let i = (40 * w as usize + 2) * 4;
        assert_eq!(
            &local.pixmap().data()[i..i + 4],
            &reference.pixmap().data()[i..i + 4]
        );
        assert_eq!(local.pixmap().data()[3], 0);
        app.menu_canvas = Some(local);
        for _ in 0..100 {
            app.prepare_canvas(&mut output);
        }
        assert_eq!(
            storage,
            app.menu_canvas.as_ref().unwrap().pixmap().data().as_ptr()
        );
    }

    #[test]
    fn software_backdrop_composes_below_content_and_can_be_disabled_live() {
        let mut app = empty_menu();
        app.appearance.window_material.kind = core_ui::MaterialKind::Acrylic;
        let mut image = tiny_skia::Pixmap::new(128, 72).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        app.backdrop = backdrop::Backdrop::new(&image);
        app.appearance.menu_blur = true;
        app.appearance.set_menu_opacity(80);
        assert_eq!(
            app.blur_region_rect(1280, 720),
            Some(UiRect::new(0.0, 0.0, 0.0, 0.0))
        );
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        app.prepare_canvas(&mut canvas);
        assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        let on = canvas.pixmap().data().to_vec();
        assert_eq!(on[(100 * 1280 + 340) * 4 + 3], 255);
        assert_eq!(on[(100 * 1280 + 1200) * 4 + 3], 0);
        app.appearance.menu_blur = false;
        app.prepare_canvas(&mut canvas);
        assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        let off = canvas.pixmap().data();
        assert!(off[(100 * 1280 + 340) * 4 + 3] < 255);
        for (a, b) in on
            .as_chunks::<4>()
            .0
            .iter()
            .zip(off.as_chunks::<4>().0.iter())
        {
            if b[3] == 255 {
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn pending_backdrop_does_not_block_menu_and_completion_requests_redraw() {
        let mut app = empty_menu();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        app.backdrop_updates = Some(rx);
        assert!(!app.on_timer_ready());
        assert!(!app.on_tick());
        assert!(app.backdrop_updates.is_some());
        let image = tiny_skia::Pixmap::new(8, 8).unwrap();
        tx.send(backdrop::Backdrop::new(&image)).ok().unwrap();
        assert!(app.on_timer_ready());
        assert!(app.backdrop.is_some());
        assert!(app.backdrop_updates.is_none());
    }

    #[test]
    fn native_blur_and_solid_background_skip_cpu_capture() {
        let mut app = empty_menu();
        app.appearance.menu_blur = true;
        app.prepare_background((1280, 720), (0, 0), true);
        assert!(app.backdrop.is_none());
        app.appearance.set_menu_opacity(100);
        app.prepare_background((1280, 720), (0, 0), false);
        assert!(app.backdrop.is_none());
    }

    #[test]
    fn blur_tracks_visible_menu_and_live_appearance_changes() {
        let mut app = empty_menu();
        app.appearance.window_material.kind = core_ui::MaterialKind::Acrylic;
        app.appearance.menu_blur = false;
        app.appearance.menu_blur = false;
        let off = UiRect::new(0.0, 0.0, 0.0, 0.0);
        assert_eq!(app.blur_region_rect(1280, 720), Some(off));
        let mut cfg = app.appearance.clone();
        cfg.menu_blur = true;
        cfg.set_menu_opacity(80);
        app.on_config_reload(&cfg);
        for (w, h) in [(1280, 720), (1920, 1080)] {
            let rect = app.blur_region_rect(w, h).unwrap();
            assert_eq!(rect, app.menu_bounds(w, h));
            assert_eq!(rect.x + rect.w * 0.5, w as f32 * 0.5);
            assert!(rect.x + rect.w < w as f32);
            assert!(rect.y + rect.h < h as f32);
        }
        cfg.set_menu_opacity(100);
        app.on_config_reload(&cfg);
        assert_eq!(app.blur_region_rect(1280, 720), Some(off));
        cfg.set_menu_opacity(80);
        cfg.menu_blur = false;
        app.on_config_reload(&cfg);
        assert_eq!(app.blur_region_rect(1280, 720), Some(off));
    }

    #[test]
    fn overlay_centers_menu_on_different_output_sizes() {
        for (width, height) in [(320, 480), (1280, 720), (1920, 1080), (3440, 1440)] {
            let mut app = empty_menu();
            let mut canvas = SurfaceCanvas::new(width, height).unwrap();
            let mut arena = CycleArena::new();
            let mut text = TextEngine::new();
            assert!(arena.scope(|b| app.frame(
                &mut canvas,
                &mut text,
                &InputState::new(),
                &Theme::lxqt_dark(),
                b
            )));
            let rect = app.menu_bounds(width, height);
            assert_eq!(rect.x + rect.w * 0.5, width as f32 * 0.5);
            let y = rect.y as u32 + 100;
            let alpha = |x: u32| canvas.pixmap().data()[((y * width + x) * 4 + 3) as usize];
            assert_eq!(alpha(2), 0);
            assert!(alpha(rect.x as u32 + 20) > 0);
            assert_eq!(alpha(width - 2), 0);
        }
    }

    #[test]
    fn translucent_footer_has_no_category_cards_bleeding_through_it() {
        let mut app = empty_menu();
        app.appearance.menu_transparency = 80;
        let mut canvas = SurfaceCanvas::new(640, 660).unwrap();
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        assert!(arena.scope(|b| app.draw_menu(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &Theme::lxqt_dark(),
            b
        )));
        let alpha = |x: usize| canvas.pixmap().data()[(590 * 640 + x) * 4 + 3];
        assert_eq!(alpha(120), alpha(620));
    }

    #[test]
    fn opacity_control_matches_rendering_and_preserves_the_saved_setting() {
        let mut cfg = ArenaConfig::default();
        assert_eq!(cfg.menu_opacity(), 80);
        for opacity in [0, 20, 80, 100, 255] {
            cfg.set_menu_opacity(opacity);
            let expected = opacity.min(100);
            assert_eq!(cfg.menu_transparency, 100 - expected);
            assert_eq!(cfg.menu_opacity(), expected);
            let saved = ArenaConfig::parse_toml(&cfg.to_toml_string());
            assert_eq!(saved.menu_opacity(), expected);
        }
    }

    #[test]
    fn menu_appearance_roundtrips() {
        let cfg = ArenaConfig {
            menu_transparency: 80,
            menu_blur: true,
            menu_follow_gtk: true,
            menu_color: Some(core_ui::ColorRgba::rgb(12, 34, 56)),
            ..ArenaConfig::default()
        };
        let loaded = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(loaded.menu_transparency, 80);
        assert!(loaded.menu_follow_gtk);
        assert!(loaded.menu_blur);
        assert_eq!(loaded.menu_color, cfg.menu_color);
    }

    #[test]
    fn single_instance_lock_toggles_previous_instance() {
        let dir = std::env::temp_dir().join(format!("rx-menu-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (guard, close_flag) = acquire_or_toggle_at(&dir).expect("first acquire must succeed");
        assert!(!close_flag.load(Ordering::Acquire));

        let second = acquire_or_toggle_at(&dir);
        assert!(second.is_none(), "second acquire must signal and exit");

        // Give the listener thread a moment to flip the atomic flag.
        for _ in 0..20 {
            if close_flag.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(close_flag.load(Ordering::Acquire));

        drop(guard);
        let (guard2, close_flag2) =
            acquire_or_toggle_at(&dir).expect("acquire after drop must succeed");
        assert!(!close_flag2.load(Ordering::Acquire));
        drop(guard2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dragging_apps_and_files_releases_overlay_input_and_survives_focus_loss() {
        let mut app_entry = parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Calculator\nExec=rx-calc\n",
        )
        .unwrap();
        app_entry.path = InlineStr::from_str_truncate("/usr/share/applications/rx-calc.desktop");

        let mut app = MenuApp::new(
            freeze_index(&[app_entry]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        app.files = freeze_files(&[search::SearchFile {
            path: InlineStr::from_str_truncate("/tmp/notas importantes.txt"),
            name: InlineStr::from_str_truncate("notas importantes.txt"),
            kind: search::FileKind::Document,
            modified: 10,
        }]);

        assert_eq!(app.input_region_rect(), None);

        // 1. Drag pinned app from Home
        let mut press = InputState::new();
        press.pointer_pos = (70.0, 160.0);
        press.pointer_just_pressed = true;
        press.pointer_pressed = true;
        assert!(draw_menu(&mut app, &press));

        let mut move_drag = InputState::new();
        move_drag.pointer_pos = (82.0, 160.0);
        move_drag.pointer_pressed = true;
        assert!(draw_menu(&mut app, &move_drag));

        let req = app.take_drag_request().expect("pinned app drag request");
        assert!(req.application);
        assert!(!req.is_dir);
        assert!(req.copy_only);
        assert_eq!(
            req.uri_list,
            "file:///usr/share/applications/rx-calc.desktop\r\n"
        );
        assert_eq!(
            app.input_region_rect(),
            Some(UiRect::new(0.0, 0.0, 0.0, 0.0))
        );

        // Focus loss during active drag must not close rx-menu.
        let mut focus_lost = InputState::new();
        focus_lost.focus_lost = true;
        assert!(draw_menu(&mut app, &focus_lost));

        app.on_drag_end();
        assert_eq!(app.input_region_rect(), None);

        // 2. Drag recent file from Home
        let mut press_file = InputState::new();
        press_file.pointer_pos = (70.0, 390.0);
        press_file.pointer_just_pressed = true;
        press_file.pointer_pressed = true;
        assert!(draw_menu(&mut app, &press_file));

        let mut move_file = InputState::new();
        move_file.pointer_pos = (82.0, 390.0);
        move_file.pointer_pressed = true;
        assert!(draw_menu(&mut app, &move_file));

        let file_req = app.take_drag_request().expect("recent file drag request");
        assert!(!file_req.application);
        assert!(!file_req.is_dir);
        assert_eq!(file_req.uri_list, "file:///tmp/notas%20importantes.txt\r\n");
        app.on_drag_end();

        // 3. Drag from All Apps including the icon column
        app.show_all = true;
        let mut press_icon = InputState::new();
        press_icon.pointer_pos = (190.0, 125.0);
        press_icon.pointer_just_pressed = true;
        press_icon.pointer_pressed = true;
        assert!(draw_menu(&mut app, &press_icon));

        let mut move_icon = InputState::new();
        move_icon.pointer_pos = (205.0, 125.0);
        move_icon.pointer_pressed = true;
        assert!(draw_menu(&mut app, &move_icon));

        let all_req = app.take_drag_request().expect("all apps icon column drag");
        assert!(all_req.application);
        assert_eq!(
            all_req.uri_list,
            "file:///usr/share/applications/rx-calc.desktop\r\n"
        );
    }

    #[test]
    fn parse_desktop_content_preserves_long_absolute_icon_paths_over_80_bytes() {
        let long_icon = "/home/usuario_muy_largo_ubuntu/.local/share/icons/hicolor/256x256/apps/antigravity.png";
        assert!(long_icon.len() > 80);
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Antigravity\nExec=antigravity\nIcon={long_icon}\n"
        );
        let entry = parse_desktop_content(&desktop).unwrap();
        assert_eq!(entry.icon.as_str(), long_icon);
    }
}
