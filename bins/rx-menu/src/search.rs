//! Bounded local file discovery and the start menu's search/details view.
use super::*;
use core_ui::ButtonWidget;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    File,
    Document,
    Folder,
    Photo,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct SearchFile {
    pub path: InlineStr<512>,
    pub name: InlineStr<128>,
    pub kind: FileKind,
    pub modified: u64,
}
pub(super) type FileIndex = Box<[FixedSlotArena<SearchFile, 64>]>;
pub(super) fn freeze_files(files: &[SearchFile]) -> FileIndex {
    files
        .chunks(64)
        .map(|items| {
            let mut block = FixedSlotArena::new();
            for item in items {
                let _ = block.insert(*item);
            }
            block
        })
        .collect()
}
impl FileKind {
    fn label(self) -> &'static str {
        match self {
            Self::File => "Archivo",
            Self::Document => "Documento",
            Self::Folder => "Carpeta",
            Self::Photo => "Foto",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Self::File | Self::Document => "text-x-generic",
            Self::Folder => "folder",
            Self::Photo => "image-x-generic",
        }
    }
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SearchFilter {
    All,
    Apps,
    Documents,
    Settings,
    Folders,
    Photos,
}
impl SearchFilter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Apps,
        Self::Documents,
        Self::Settings,
        Self::Folders,
        Self::Photos,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::All => "Todos",
            Self::Apps => "Aplicaciones",
            Self::Documents => "Documentos",
            Self::Settings => "Configuración",
            Self::Folders => "Carpetas",
            Self::Photos => "Fotos",
        }
    }
    fn app_matches(self, app: &MenuEntrySlot) -> bool {
        self == Self::All
            || self == Self::Apps
            || (self == Self::Settings && app.category == AppCategory::Settings)
    }
    fn file_matches(self, file: &SearchFile) -> bool {
        self == Self::All
            || matches!(
                (self, file.kind),
                (Self::Documents, FileKind::Document)
                    | (Self::Folders, FileKind::Folder)
                    | (Self::Photos, FileKind::Photo)
            )
    }
}
#[derive(Copy, Clone)]
enum Hit<'a> {
    App(&'a MenuEntrySlot),
    File(&'a SearchFile),
}
impl<'a> Hit<'a> {
    fn name(self) -> &'a str {
        match self {
            Self::App(app) => app.name.as_str(),
            Self::File(file) => file.name.as_str(),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::App(app) if app.category == AppCategory::Settings => "Configuración",
            Self::App(_) => "Aplicación",
            Self::File(file) => file.kind.label(),
        }
    }
    fn path(self) -> &'a str {
        match self {
            Self::App(app) => app.path.as_str(),
            Self::File(file) => file.path.as_str(),
        }
    }
    fn icon(self) -> &'a str {
        match self {
            Self::App(app) if !app.icon.is_empty() => app.icon.as_str(),
            Self::App(app) => app.category.icon(),
            Self::File(file) => file.kind.icon(),
        }
    }
    fn drag_payload(self) -> Option<DragPayload> {
        let payload = match self {
            Self::App(app) => DragPayload::app(app),
            Self::File(file) => DragPayload::file(file),
        };
        (!payload.path.is_empty()).then_some(payload)
    }
}

fn file_kind(path: &Path, directory: bool) -> FileKind {
    if directory {
        return FileKind::Folder;
    }
    let photo = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            [
                "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "svg", "heic", "avif",
            ]
            .iter()
            .any(|item| ext.eq_ignore_ascii_case(item))
        });
    if photo {
        return FileKind::Photo;
    }
    let document = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            [
                "txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods",
                "odp", "csv", "rtf", "epub", "html", "json",
            ]
            .iter()
            .any(|item| ext.eq_ignore_ascii_case(item))
        });
    if document {
        FileKind::Document
    } else {
        FileKind::File
    }
}
pub(super) fn file_roots() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let mut roots = Vec::new();
    if let Ok(raw) = core_ui::security::read_text(config.join("user-dirs.dirs"), 65536) {
        for line in raw.lines() {
            let Some((key, value)) = line.trim().split_once('=') else {
                continue;
            };
            if !matches!(
                key,
                "XDG_DESKTOP_DIR" | "XDG_DOCUMENTS_DIR" | "XDG_DOWNLOAD_DIR" | "XDG_PICTURES_DIR"
            ) {
                continue;
            }
            let value = value.trim().trim_matches('"');
            let path = if let Some(tail) = value.strip_prefix("$HOME/") {
                home.join(tail)
            } else {
                PathBuf::from(value)
            };
            if path.is_absolute() && path != home && path.is_dir() && !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    for name in [
        "Desktop",
        "Escritorio",
        "Documents",
        "Documentos",
        "Downloads",
        "Descargas",
        "Pictures",
        "Imágenes",
    ] {
        let path = home.join(name);
        if path.is_dir() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}
/// Indexes names and metadata only, without following symlinks or reading document contents.
pub(super) fn scan_files(roots: &[PathBuf]) -> Vec<SearchFile> {
    let mut files = Vec::new();
    let mut pending: std::collections::VecDeque<_> =
        roots.iter().cloned().map(|p| (p, 0)).collect();
    let mut directories = 0;
    while let Some((dir, depth)) = pending.pop_front() {
        if files.len() >= 1024 || directories >= 48 {
            break;
        }
        directories += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten().take(256) {
            if files.len() >= 1024 {
                break;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|n| !n.starts_with('.')) else {
                continue;
            };
            let Ok(ty) = entry.file_type() else {
                continue;
            };
            if ty.is_symlink() || !(ty.is_dir() || ty.is_file()) {
                continue;
            }
            let path = entry.path();
            let Some(raw_path) = path.to_str().filter(|p| p.len() <= 512) else {
                continue;
            };
            if files
                .iter()
                .any(|item: &SearchFile| item.path.as_str() == raw_path)
            {
                continue;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|v| v.as_secs())
                .unwrap_or(0);
            files.push(SearchFile {
                path: InlineStr::from_str_truncate(raw_path),
                name: InlineStr::from_str_truncate(name),
                kind: file_kind(&path, ty.is_dir()),
                modified,
            });
            if ty.is_dir() && depth < 2 && pending.len() < 48 {
                pending.push_back((path, depth + 1));
            }
        }
    }
    files.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.as_str().cmp(b.path.as_str()))
    });
    files
}

impl MenuApp {
    pub(super) fn search_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) -> bool {
        let (filters, rest) = area.split_top(36.0);
        let width = (filters.w - 5.0 * 5.0) / 6.0;
        let small = Theme {
            font_size: theme.font_size.min(12.0),
            ..*theme
        };
        for (i, filter) in SearchFilter::ALL.into_iter().enumerate() {
            let rect = UiRect::new(filters.x + i as f32 * (width + 5.0), filters.y, width, 30.0);
            let selected = self.search_filter == filter;
            let hover = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
            RectWidget::rounded_bordered(
                rect,
                if selected {
                    theme.accent
                } else if hover {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                },
                if selected {
                    theme.border_focus
                } else {
                    theme.border
                },
                15.0,
            )
            .draw(canvas, theme);
            canvas.draw_text_aligned(
                text,
                filter.label(),
                rect,
                if selected {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                },
                small.font_size,
                small.line_height,
                TextAlign::Center,
            );
            if hover && input.pointer_just_released {
                self.search_filter = filter;
                self.redraw_pending = true;
                self.selected_idx = 0;
                self.list_scroll.reset();
                self.search_options = false;
            }
        }
        let mut hits = ArenaVec::new_in(bump);
        let query = self.query.as_str();
        for (_, app) in self.entries.iter().flat_map(FixedSlotArena::iter) {
            let recent =
                !self.search_recent || self.usage.iter().any(|(exec, _, _)| *exec == app.exec);
            if recent
                && self.search_filter.app_matches(app)
                && (contains_ascii_ci(app.name.as_str(), query)
                    || contains_ascii_ci(app.comment.as_str(), query)
                    || contains_ascii_ci(app.exec.as_str(), query))
            {
                hits.push(Hit::App(app));
            }
        }
        for (_, file) in self
            .files
            .iter()
            .flat_map(FixedSlotArena::iter)
            .take(if self.search_recent { 50 } else { 1024 })
        {
            if self.search_filter.file_matches(file) && contains_ascii_ci(file.name.as_str(), query)
            {
                hits.push(Hit::File(file));
            }
        }
        if self.search_recent {
            let recent_key = |hit: &Hit<'_>| match hit {
                Hit::App(app) => self
                    .usage
                    .iter()
                    .find(|(exec, _, _)| *exec == app.exec)
                    .map(|(_, _, last)| *last)
                    .unwrap_or(0),
                Hit::File(file) => file.modified,
            };
            hits.sort_unstable_by_key(|hit| std::cmp::Reverse(recent_key(hit)));
        } else {
            hits.sort_unstable_by_key(|hit| {
                !hit.name()
                    .get(..query.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(query))
            });
        }
        let (_, rest) = rest.split_top(12.0);
        let (left, right) = rest.split_left(rest.w * 0.43);
        let (_, right) = right.split_left(12.0);
        if self.search_recent {
            let back = UiRect::new(left.x, left.y, left.w, 26.0);
            menu_label(canvas, text, &small, "‹  Recientes", back, TextAlign::Left);
            if back.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_released
            {
                self.search_recent = false;
                self.redraw_pending = true;
            }
        } else {
            menu_label(
                canvas,
                text,
                &small,
                "Mejor coincidencia",
                UiRect::new(left.x, left.y, left.w, 26.0),
                TextAlign::Left,
            );
        }
        let (_, list_area) = left.split_top(30.0);
        let (icons, list) = list_area.split_left(30.0);
        let mut rows = ArenaVec::new_in(bump);
        for hit in &hits {
            rows.push(ListItem {
                primary: hit.name(),
                secondary: None,
            });
        }
        let response = ListWidget {
            rect: list,
            items: &rows,
            row_height: 42.0,
            focused: true,
        }
        .show_scrolled(
            canvas,
            text,
            input,
            &small,
            &mut self.selected_idx,
            &mut self.list_scroll,
        );
        self.scroll_offset = (self.list_scroll.offset() / 42.0).floor() as usize;
        for (i, hit) in hits
            .iter()
            .enumerate()
            .skip(self.scroll_offset)
            .take((icons.h / 42.0).ceil() as usize + 1)
        {
            let icon = UiRect::new(
                icons.x + 2.0,
                icons.y + 9.0 + i as f32 * 42.0 - self.list_scroll.offset(),
                22.0,
                22.0,
            );
            if icon.y >= icons.y && icon.y + icon.h <= icons.y + icons.h {
                self.icon_cache
                    .draw_icon(canvas, hit.icon(), icon, theme.text_primary);
            }
        }
        let (x, y) = input.pointer_pos;
        let row_area = UiRect::new(
            icons.x,
            list.y + 2.0,
            icons.w + list.w - 2.0,
            (list.h - 4.0).max(0.0),
        );
        if input.pointer_just_pressed
            && row_area.contains(x, y)
            && !self.list_scroll.pointer_captured()
        {
            let row = ((y - list.y - 2.0 + self.list_scroll.offset()) / 42.0) as usize;
            self.pressed_drag = hits
                .get(row)
                .copied()
                .and_then(Hit::drag_payload)
                .map(|payload| (payload, (x, y)));
        }
        let Some(hit) = hits.get(self.selected_idx).copied() else {
            if !input.pointer_pressed {
                self.pressed_drag = None;
            }
            menu_label(
                canvas,
                text,
                theme,
                "No se encontraron coincidencias",
                right.inset(16.0),
                TextAlign::Left,
            );
            return true;
        };
        if response.selection_changed {
            self.search_options = false;
        }
        RectWidget::rounded_bordered(right, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);
        let detail = right.inset(18.0);
        canvas.draw_text_wrapped(
            text,
            hit.name(),
            UiRect::new(detail.x, detail.y, detail.w, 54.0),
            theme.text_primary,
            theme.font_size + 2.0,
            22.0,
            TextAlign::Left,
            2,
        );
        canvas.draw_text(
            text,
            hit.label(),
            UiRect::new(detail.x, detail.y + 60.0, detail.w, 24.0),
            theme.text_secondary,
            small.font_size,
        );
        let preview_height = (detail.h * 0.32).clamp(90.0, 180.0);
        let preview = UiRect::new(detail.x, detail.y + 94.0, detail.w, preview_height);
        RectWidget::rounded_bordered(preview, theme.bg_widget, theme.border, 8.0)
            .draw(canvas, theme);
        self.icon_cache.draw_icon(
            canvas,
            hit.icon(),
            UiRect::new(
                preview.x + (preview.w - 64.0) * 0.5,
                preview.y + (preview.h - 64.0) * 0.5,
                64.0,
                64.0,
            ),
            theme.text_primary,
        );
        if input.pointer_just_pressed && preview.contains(x, y) {
            self.pressed_drag = hit.drag_payload().map(|payload| (payload, (x, y)));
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
        let buttons = UiRect::new(detail.x, preview.y + preview.h + 16.0, detail.w, 34.0);
        let (open, options) = buttons.split_left(buttons.w * 0.5);
        let launch = ButtonWidget::new(open.inset(2.0), "Abrir")
            .show(canvas, text, input, theme)
            .clicked
            || (input.key_enter && response.activated_index.is_some());
        if ButtonWidget::new(options.inset(2.0), "Opciones  ▾")
            .show(canvas, text, input, &small)
            .clicked
        {
            self.search_options = !self.search_options;
        }
        if launch {
            match hit {
                Hit::App(app) => *self.chosen_exec.borrow_mut() = Some(app.exec),
                Hit::File(file) => *self.chosen_file.borrow_mut() = Some(file.path),
            }
            return false;
        }
        if self.search_options {
            let rect = UiRect::new(detail.x, buttons.y + 44.0, detail.w, 36.0);
            let label = if matches!(hit, Hit::App(_)) {
                "Ubicación del acceso directo"
            } else {
                "Abrir carpeta contenedora"
            };
            if ButtonWidget::new(rect, label)
                .show(canvas, text, input, &small)
                .clicked
            {
                if let Some(parent) = Path::new(hit.path()).parent().and_then(Path::to_str) {
                    *self.chosen_file.borrow_mut() = Some(InlineStr::from_str_truncate(parent));
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_file_index_is_bounded_and_never_follows_symlinks() {
        let root = std::env::temp_dir().join(format!("arenade-search-{}", std::process::id()));
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("notes.txt"), "test").unwrap();
        std::fs::write(root.join("picture.PNG"), []).unwrap();
        std::fs::write(root.join(".hidden"), []).unwrap();
        let _ = std::os::unix::fs::symlink("/", root.join("outside"));
        let files = scan_files(std::slice::from_ref(&root));
        assert!(files.len() <= 1024);
        assert!(files
            .iter()
            .any(|f| f.name.as_str() == "picture.PNG" && f.kind == FileKind::Photo));
        assert!(files
            .iter()
            .any(|f| f.name.as_str() == "folder" && f.kind == FileKind::Folder));
        assert!(!files
            .iter()
            .any(|f| matches!(f.name.as_str(), ".hidden" | "outside")));
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn selecting_a_result_updates_details_and_open_button_launches_it() {
        let entry = parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Calculator\nExec=rx-calc\n",
        )
        .unwrap();
        let chosen = Rc::new(RefCell::new(None));
        let mut app = MenuApp::new(
            freeze_index(&[entry]),
            chosen.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        app.query = InlineStr::from_str_truncate("calc");
        let mut canvas = SurfaceCanvas::new(840, 860).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let body = UiRect::new(24.0, 78.0, 792.0, 708.0);
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (130.0, 170.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|b| app.search_view(&mut canvas, &mut text, &input, &theme, b, body)));
        assert!(chosen.borrow().is_none());
        input.pointer_pos = (450.0, 450.0);
        assert!(!arena.scope(|b| app.search_view(&mut canvas, &mut text, &input, &theme, b, body)));
        assert_eq!(chosen.borrow().as_ref().unwrap().as_str(), "rx-calc");
    }
    #[test]
    fn photo_filter_opens_a_real_file_without_executing_its_name() {
        let mut app = MenuApp::new(
            freeze_index(&[]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        app.query = InlineStr::from_str_truncate("photo");
        app.search_filter = SearchFilter::Photos;
        let file = SearchFile {
            path: InlineStr::from_str_truncate("/tmp/photo name.png"),
            name: InlineStr::from_str_truncate("photo name.png"),
            kind: FileKind::Photo,
            modified: 1,
        };
        app.files = freeze_files(&[file]);
        let mut canvas = SurfaceCanvas::new(840, 860).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let mut input = InputState::new();
        input.key_enter = true;
        assert!(!arena.scope(|b| app.search_view(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            b,
            UiRect::new(24.0, 78.0, 792.0, 708.0)
        )));
        assert_eq!(
            app.chosen_file.borrow().as_ref().unwrap().as_str(),
            "/tmp/photo name.png"
        );
        assert!(app.chosen_exec.borrow().is_none());
    }
    #[test]
    fn search_details_do_not_grow_cycle_arena_after_warmup() {
        let entry = parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Calculator\nExec=rx-calc\n",
        )
        .unwrap();
        let mut app = MenuApp::new(
            freeze_index(&[entry]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        app.query = InlineStr::from_str_truncate("calc");
        app.files = freeze_files(&[SearchFile {
            path: InlineStr::from_str_truncate("/tmp/calculator.png"),
            name: InlineStr::from_str_truncate("calculator.png"),
            kind: FileKind::Photo,
            modified: 1,
        }]);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(840, 860).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        for filter in [SearchFilter::All, SearchFilter::Apps, SearchFilter::Photos] {
            app.search_filter = filter;
            for _ in 0..3 {
                assert!(arena.scope(|b| app.search_view(
                    &mut canvas,
                    &mut text,
                    &input,
                    &theme,
                    b,
                    UiRect::new(24.0, 78.0, 792.0, 708.0)
                )));
            }
            let baseline = arena.allocated_bytes();
            for _ in 0..100 {
                assert!(arena.scope(|b| app.search_view(
                    &mut canvas,
                    &mut text,
                    &input,
                    &theme,
                    b,
                    UiRect::new(24.0, 78.0, 792.0, 708.0)
                )));
            }
            assert_eq!(arena.allocated_bytes(), baseline);
        }
    }
    #[test]
    fn changing_search_filter_schedules_its_selected_pill_to_repaint() {
        let mut app = MenuApp::new(
            freeze_index(&[]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        app.query = InlineStr::from_str_truncate("notes");
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(840, 860).unwrap();
        let mut text = TextEngine::new();
        let mut input = InputState::new();
        input.pointer_pos = (350.0, 90.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|b| app.search_view(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            b,
            UiRect::new(24.0, 78.0, 792.0, 708.0)
        )));
        assert_eq!(app.search_filter, SearchFilter::Documents);
        assert_eq!(app.next_timer_timeout(), Some(Duration::ZERO));
        assert!(app.on_timer_ready());
        assert!(!app.redraw_pending);
    }
    #[test]
    fn file_filters_match_only_their_real_types() {
        let file = SearchFile {
            path: InlineStr::from_str_truncate("/tmp/photo.png"),
            name: InlineStr::from_str_truncate("photo.png"),
            kind: FileKind::Photo,
            modified: 1,
        };
        assert!(SearchFilter::All.file_matches(&file));
        assert!(SearchFilter::Photos.file_matches(&file));
        assert!(!SearchFilter::Documents.file_matches(&file));
        assert!(!SearchFilter::Folders.file_matches(&file));
    }

    #[test]
    fn search_view_drags_apps_from_list_and_folders_from_preview() {
        let mut entry = parse_desktop_content(
            "[Desktop Entry]\nType=Application\nName=Calculator\nExec=rx-calc\n",
        )
        .unwrap();
        entry.path = InlineStr::from_str_truncate("/usr/share/applications/rx-calc.desktop");

        let mut app = MenuApp::new(
            freeze_index(&[entry]),
            Rc::new(RefCell::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        app.files = freeze_files(&[SearchFile {
            path: InlineStr::from_str_truncate("/tmp/Proyecto"),
            name: InlineStr::from_str_truncate("Proyecto"),
            kind: FileKind::Folder,
            modified: 5,
        }]);

        let mut canvas = SurfaceCanvas::new(840, 860).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let body = UiRect::new(24.0, 78.0, 792.0, 708.0);
        let theme = Theme::lxqt_dark();

        // Drag app from search results row
        app.query = InlineStr::from_str_truncate("calc");
        let mut press = InputState::new();
        press.pointer_pos = (40.0, 170.0);
        press.pointer_just_pressed = true;
        press.pointer_pressed = true;
        assert!(arena.scope(|b| app.search_view(&mut canvas, &mut text, &press, &theme, b, body)));

        let mut move_drag = InputState::new();
        move_drag.pointer_pos = (55.0, 170.0);
        move_drag.pointer_pressed = true;
        assert!(arena.scope(|b| app.search_view(
            &mut canvas,
            &mut text,
            &move_drag,
            &theme,
            b,
            body
        )));

        let app_req = app.take_drag_request().expect("search app drag request");
        assert!(app_req.application);
        assert!(!app_req.is_dir);
        assert_eq!(
            app_req.uri_list,
            "file:///usr/share/applications/rx-calc.desktop\r\n"
        );
        app.on_drag_end();

        // Drag folder from search preview card
        app.query = InlineStr::from_str_truncate("Proyecto");
        app.selected_idx = 0;
        let mut press_preview = InputState::new();
        press_preview.pointer_pos = (500.0, 300.0);
        press_preview.pointer_just_pressed = true;
        press_preview.pointer_pressed = true;
        assert!(arena.scope(|b| {
            app.search_view(&mut canvas, &mut text, &press_preview, &theme, b, body)
        }));

        let mut move_preview = InputState::new();
        move_preview.pointer_pos = (515.0, 300.0);
        move_preview.pointer_pressed = true;
        assert!(arena.scope(|b| {
            app.search_view(&mut canvas, &mut text, &move_preview, &theme, b, body)
        }));

        let folder_req = app
            .take_drag_request()
            .expect("search preview folder drag request");
        assert!(!folder_req.application);
        assert!(folder_req.is_dir);
        assert_eq!(folder_req.uri_list, "file:///tmp/Proyecto\r\n");
    }
}
