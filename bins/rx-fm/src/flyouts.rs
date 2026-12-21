#![forbid(unsafe_code)]

//! Windows 11 command-bar flyouts, cascading submenus, context menus,
//! Share/Properties/Options/BulkRename/Symlink modals, and progress toast.

use core::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    draw_fluent_menu_row, ButtonVariant, ButtonWidget, ColorRgba, FluentMenuColors, FluentMenuRow,
    InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect,
};

use crate::fs_ops::{
    add_gtk_bookmark, create_symlink, create_unique_bmp, create_unique_text_file,
    create_unique_zip, empty_trash, extract_archive_here, format_date_win11, format_size_human,
    is_archive_path, load_places_and_bookmarks_for, move_gtk_bookmark, percent_encode_path,
    remove_gtk_bookmark, rename_gtk_bookmark, restore_from_trash, trash_files_dir, trash_info_dir,
    type_label_for_entry,
};
use crate::model::{
    ActiveModal, CommandFlyout, FileTypeFilter, FlyoutState, FolderSubmenu, GroupBy, RightPaneMode,
    SortKey, UndoAction, ViewMode,
};
use crate::theme_win11::{
    draw_fluent_icon, draw_input_box_fluent, draw_usage_bar_win11, FluentIcon, FmPalette,
};
use crate::udisks::{query_udisks2_devices, unmount_udisks2};
use crate::{open_file_path, FmApp};

fn copy_text_wl(text: String) {
    std::thread::spawn(move || {
        let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    });
}

// Resolve the native applet beside ArenaDE: graphical sessions may omit
// ~/.local/bin from PATH. Never substitute an unrelated external terminal.
fn terminal_command_in(dir: &Path) -> Command {
    let mut command = core_ui::applet_command("rx-terminal");
    command.arg("--directory").arg(dir).current_dir(dir);
    command
}

fn spawn_terminal_in(dir: PathBuf) {
    std::thread::spawn(move || {
        match terminal_command_in(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let _ = child.wait();
            }
            Err(error) => eprintln!("rx-fm: no se pudo abrir rx-terminal: {error}"),
        }
    });
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    #[test]
    fn native_terminal_preserves_directory_with_spaces() {
        let dir = Path::new("/tmp/ArenaDE carpeta con espacios");
        let command = terminal_command_in(dir);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(command.get_current_dir(), Some(dir));
        assert_eq!(
            &args[args.len() - 2..],
            [std::ffi::OsStr::new("--directory"), dir.as_os_str()]
        );
        let program = Path::new(command.get_program());
        assert!(program.is_absolute());
        assert!(
            program.file_name() == Some(std::ffi::OsStr::new("rx-terminal"))
                || args.first() == Some(&std::ffi::OsStr::new("rx-terminal"))
        );
    }
}

fn draw_popup_surface(canvas: &mut SurfaceCanvas, rect: UiRect, palette: &FmPalette) {
    core_ui::draw_fluent_popup_surface_with_colors(
        canvas,
        rect,
        palette.is_dark,
        palette.flyout_bg,
        palette.flyout_border,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_modal_btn(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    rect: UiRect,
    label: &str,
    variant: ButtonVariant,
) -> bool {
    ButtonWidget {
        rect,
        label,
        variant,
        focused: false,
        disabled: false,
    }
    .show(canvas, text, input, theme)
    .clicked
}

#[allow(clippy::too_many_arguments)]
fn draw_modal_btn_focused(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    palette: &FmPalette,
    rect: UiRect,
    label: &str,
    variant: ButtonVariant,
    focused: bool,
) -> bool {
    let res = ButtonWidget {
        rect,
        label,
        variant,
        focused,
        disabled: false,
    }
    .show(canvas, text, input, theme);
    if focused {
        let ring = UiRect::new(rect.x - 2.5, rect.y - 2.5, rect.w + 5.0, rect.h + 5.0);
        let ring_color = if palette.is_dark {
            ColorRgba::rgba(255, 255, 255, 235)
        } else {
            theme.border_focus
        };
        canvas.stroke_rounded_rect(ring, theme.border_radius + 2.5, 2.0, ring_color);
    }
    res.clicked || (focused && input.key_space)
}

fn draw_colored_wrapped_spans(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    rect: UiRect,
    font_size: f32,
    line_height: f32,
    spans: &[(&str, ColorRgba, bool)],
) {
    let space_w = (text.measure_text_width("a b", font_size, line_height, false)
        - text.measure_text_width("ab", font_size, line_height, false))
    .max(font_size * 0.25);
    let mut cursor_x = rect.x;
    let mut cursor_y = rect.y;
    let mut pending_space = false;

    for &(span_text, color, bold) in spans {
        if span_text.starts_with(' ') && cursor_x > rect.x {
            pending_space = true;
        }
        for word in span_text.split_whitespace() {
            let word_w = text.measure_text_width(word, font_size, line_height, bold);
            let need_space = if pending_space && cursor_x > rect.x {
                space_w
            } else {
                0.0
            };
            if cursor_x > rect.x && cursor_x + need_space + word_w > rect.right() {
                cursor_x = rect.x;
                cursor_y += line_height;
                if cursor_y + line_height > rect.bottom() + 2.0 {
                    return;
                }
            } else {
                cursor_x += need_space;
            }
            let avail_w = (rect.right() - cursor_x).max(1.0);
            let word_rect =
                UiRect::new(cursor_x, cursor_y, (word_w + 2.0).min(avail_w), line_height);
            if bold {
                canvas.draw_text_aligned_bold(
                    text,
                    word,
                    word_rect,
                    color,
                    font_size,
                    line_height,
                    TextAlign::Left,
                );
            } else {
                canvas.draw_text_aligned(
                    text,
                    word,
                    word_rect,
                    color,
                    font_size,
                    line_height,
                    TextAlign::Left,
                );
            }
            cursor_x += word_w;
            pending_space = true;
        }
        if !span_text.is_empty() {
            pending_space = span_text.ends_with(' ');
        }
    }
}

fn palette_menu_colors(palette: &FmPalette) -> FluentMenuColors {
    FluentMenuColors {
        is_dark: palette.is_dark,
        text_primary: palette.text_primary,
        text_secondary: palette.text_secondary,
        text_disabled: palette.text_disabled,
        accent: palette.accent,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_menu_item(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    palette: &FmPalette,
    rect: UiRect,
    left_icon: Option<FluentIcon>,
    radio_selected: bool,
    checked: bool,
    label: &str,
    hint_or_sub: Option<&str>,
    has_submenu: bool,
    enabled: bool,
    force_hover: bool,
) -> (bool, bool) {
    let hovered =
        enabled && (force_hover || rect.contains(input.pointer_pos.0, input.pointer_pos.1));
    draw_fluent_menu_row(
        canvas,
        text,
        rect,
        FluentMenuRow {
            label,
            icon: left_icon,
            icon_tint: None,
            hint: hint_or_sub,
            has_submenu,
            marker_column: true,
            icon_column: left_icon.is_some(),
            radio: radio_selected,
            checked,
            enabled,
            hovered,
            compact: false,
            label_size: 12.0,
            line_height: 17.0,
        },
        palette_menu_colors(palette),
    );
    let clicked = enabled
        && rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        && input.pointer_just_released;
    (hovered, clicked)
}

#[derive(Clone, Copy)]
enum FolderAction {
    Open(FolderSubmenu),
    View(ViewMode),
    Sort(SortKey),
    SortDirection(bool),
    Group(GroupBy),
    GroupDirection(bool),
    CollapseGroups(bool),
    ToggleHomeGroup(bool),
    OpenHomeTab,
    OpenHomeWindow,
    PinCurrentFolder,
    SidebarToggle(usize),
    QuickCopy,
    QuickOpen,
    QuickTab,
    QuickWindow,
    QuickPath,
    QuickPin,
    QuickUnpin,
    QuickProperties,
    QuickTerminal,
    QuickCompress(u8),
    FileOpen,
    RunAsAdmin,
    PrintFile,
    OpenWithApp(usize),
    ChooseOtherApp,
    OpenFileLocation,
    SetAsWallpaper,
    RemoveFromRecent,
    TogglePinToStart,
    ToggleFavorite,
    ExtractArchive,
    RotateImage(bool),
    Create(NewEntry),
    RestoreTrash,
    EmptyTrash,
    Undo,
    Paste,
    Properties,
    Terminal,
    Refresh,
    Options,
    Expand,
    Customize,
    Extension(usize),
    ExtensionPage(bool),
    MainExtensionPage(bool),
    Unavailable,
    Divider,
}

#[derive(Clone, Copy)]
enum NewEntry {
    Folder,
    Link,
    Bitmap,
    Text,
    Zip,
}

#[derive(Clone, Copy)]
struct FolderRow<'a> {
    label: &'a str,
    action: FolderAction,
    icon: Option<FluentIcon>,
    hint: Option<&'static str>,
}

impl<'a> FolderRow<'a> {
    const fn new(label: &'a str, action: FolderAction) -> Self {
        Self {
            label,
            action,
            icon: None,
            hint: None,
        }
    }

    const fn icon(mut self, icon: FluentIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }
}

use FolderAction::*;
use FolderRow as Row;

const DIVIDER: Row = Row::new("", Divider);
const VIEW_ROW: Row = Row::new("Ver", Open(FolderSubmenu::View)).icon(FluentIcon::ViewGrid);
const SORT_ROW: Row = Row::new("Ordenar por", Open(FolderSubmenu::Sort)).icon(FluentIcon::Sort);
const GROUP_ROW: Row =
    Row::new("Agrupar por", Open(FolderSubmenu::Group)).icon(FluentIcon::ViewList);
const NEW_ROW: Row = Row::new("Nuevo", Open(FolderSubmenu::New)).icon(FluentIcon::NewCirclePlus);
const PROPERTIES_ROW: Row = Row::new("Propiedades", Properties)
    .icon(FluentIcon::PropertiesWrench)
    .hint("Alt+Intro");
const TERMINAL_ROW: Row = Row::new("Abrir en terminal", Terminal).icon(FluentIcon::Terminal);
const PASTE_ROW: Row = Row::new("Pegar", Paste)
    .icon(FluentIcon::Paste)
    .hint("Ctrl+V");
const UNDO_ROW: Row = Row::new("Deshacer", Undo)
    .icon(FluentIcon::Undo)
    .hint("Ctrl+Z");

const NEW_ROWS: [Row; 5] = [
    Row::new("Carpeta", Create(NewEntry::Folder)).icon(FluentIcon::Folder),
    Row::new("Acceso directo", Create(NewEntry::Link)).icon(FluentIcon::LinkArrow),
    Row::new("Imagen de mapa de bits", Create(NewEntry::Bitmap)).icon(FluentIcon::Image),
    Row::new("Documento de texto", Create(NewEntry::Text)).icon(FluentIcon::Document),
    Row::new("Carpeta comprimida (ZIP)", Create(NewEntry::Zip)).icon(FluentIcon::FolderZip),
];

const SORT_ROWS: [Row; 9] = [
    Row::new("Nombre", Sort(SortKey::Name)),
    Row::new("Fecha de modificación", Sort(SortKey::Modified)),
    Row::new("Tipo", Sort(SortKey::Kind)),
    Row::new("Tamaño", Sort(SortKey::Size)),
    DIVIDER,
    Row::new("Ascendente", SortDirection(true)),
    Row::new("Descendente", SortDirection(false)),
    DIVIDER,
    Row::new("Fecha de creación", Sort(SortKey::Created)),
];

const GROUP_ROWS: [Row; 8] = [
    Row::new("Nombre", Group(GroupBy::Name)),
    Row::new("Fecha de modificación", Group(GroupBy::Modified)),
    Row::new("Tipo", Group(GroupBy::Kind)),
    Row::new("Tamaño", Group(GroupBy::Size)),
    Row::new("(Ninguno)", Group(GroupBy::None)),
    DIVIDER,
    Row::new("Ascendente", GroupDirection(true)),
    Row::new("Descendente", GroupDirection(false)),
];

const VIEW_ROWS: [Row; 11] = [
    Row::new("Iconos muy grandes", View(ViewMode::ExtraLargeIcons))
        .icon(FluentIcon::ViewGrid)
        .hint(crate::VIEW_SHORTCUTS[0]),
    Row::new("Iconos grandes", View(ViewMode::LargeIcons))
        .icon(FluentIcon::ViewGrid)
        .hint(crate::VIEW_SHORTCUTS[1]),
    Row::new("Iconos medianos", View(ViewMode::MediumIcons))
        .icon(FluentIcon::ViewGrid)
        .hint(crate::VIEW_SHORTCUTS[2]),
    Row::new("Iconos pequeños", View(ViewMode::SmallIcons))
        .icon(FluentIcon::ViewGrid)
        .hint(crate::VIEW_SHORTCUTS[3]),
    Row::new("Lista", View(ViewMode::List))
        .icon(FluentIcon::ViewList)
        .hint(crate::VIEW_SHORTCUTS[4]),
    Row::new("Detalles", View(ViewMode::Details))
        .icon(FluentIcon::ViewDetails)
        .hint(crate::VIEW_SHORTCUTS[5]),
    Row::new("Mosaicos", View(ViewMode::Tiles))
        .icon(FluentIcon::ViewTiles)
        .hint(crate::VIEW_SHORTCUTS[6]),
    Row::new("Contenido", View(ViewMode::Content))
        .icon(FluentIcon::ViewContent)
        .hint(crate::VIEW_SHORTCUTS[7]),
    DIVIDER,
    Row::new("Expandir todos los grupos", CollapseGroups(false)).icon(FluentIcon::Plus),
    Row::new("Contraer todos los grupos", CollapseGroups(true)).icon(FluentIcon::CompactView),
];

const FOLDER_MENU_PAD: f32 = 6.0;
const FOLDER_DIVIDER_H: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderMenuStyle {
    Toolbar,
    Context,
    Expanded,
}

impl FolderMenuStyle {
    fn draw_surface(self, canvas: &mut SurfaceCanvas, rect: UiRect, palette: &FmPalette) {
        if self == Self::Expanded {
            canvas.draw_rounded_box_sdf(
                rect,
                3.0,
                Some((palette.flyout_bg, palette.flyout_bg)),
                1.0,
                Some(palette.flyout_border),
            );
        } else {
            draw_popup_surface(canvas, rect, palette);
        }
    }

    fn context_palette(palette: &FmPalette) -> FmPalette {
        *palette
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_context_row(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &FmPalette,
    rect: UiRect,
    row: Row,
    style: FolderMenuStyle,
    radio: bool,
    enabled: bool,
    hovered: bool,
) {
    let has_submenu = matches!(row.action, Open(_));
    let expanded = style == FolderMenuStyle::Expanded;
    let marker_column = matches!(
        row.action,
        View(_) | Sort(_) | SortDirection(_) | Group(_) | GroupDirection(_)
    );
    let icon_tint = match row.action {
        Create(NewEntry::Folder | NewEntry::Zip) => Some(ColorRgba::rgb(149, 99, 23)),
        QuickOpen => Some(if palette.is_dark {
            ColorRgba::rgb(235, 185, 65)
        } else {
            ColorRgba::rgb(149, 99, 23)
        }),
        Create(NewEntry::Link | NewEntry::Bitmap) | Open(FolderSubmenu::Sort) => {
            Some(palette.accent)
        }
        _ => None,
    };
    draw_fluent_menu_row(
        canvas,
        text,
        rect,
        FluentMenuRow {
            label: row.label,
            icon: row.icon,
            icon_tint,
            hint: row.hint,
            has_submenu,
            marker_column,
            icon_column: true,
            radio,
            checked: false,
            enabled,
            hovered,
            compact: expanded,
            label_size: if expanded { 12.0 } else { 13.0 },
            line_height: 17.0,
        },
        palette_menu_colors(palette),
    );
}

fn folder_row_height(row: Row, row_h: f32) -> f32 {
    if matches!(row.action, Divider) {
        FOLDER_DIVIDER_H
    } else {
        row_h
    }
}

fn folder_menu_height(rows: &[Row], row_h: f32) -> f32 {
    FOLDER_MENU_PAD * 2.0
        + rows
            .iter()
            .map(|&row| folder_row_height(row, row_h))
            .sum::<f32>()
}

fn folder_row_rects<'a>(
    rect: UiRect,
    rows: &'a [Row<'a>],
    row_h: f32,
) -> impl Iterator<Item = (Row<'a>, UiRect)> + 'a {
    rows.iter()
        .copied()
        .scan(rect.y + FOLDER_MENU_PAD, move |y, row| {
            let height = folder_row_height(row, row_h);
            let r = UiRect::new(
                rect.x + FOLDER_MENU_PAD,
                *y,
                rect.w - FOLDER_MENU_PAD * 2.0,
                height,
            );
            *y += height;
            Some((row, r))
        })
}

fn flyout_intrinsic_size(
    kind: &CommandFlyout,
    sibling_count: usize,
    undo_nonempty: bool,
    has_udisks: bool,
    hist_count: usize,
) -> (f32, f32) {
    match kind {
        CommandFlyout::New => (276.0, folder_menu_height(&NEW_ROWS, 32.0)),
        CommandFlyout::Sort { .. } => (232.0, 12.0 + 8.0 * 30.0 + 2.0 * 9.0),
        CommandFlyout::View { .. } => (236.0, 12.0 + 10.0 * 30.0 + 2.0 * 9.0),
        CommandFlyout::Filter => (210.0, 12.0 + 7.0 * 30.0),
        CommandFlyout::More => {
            let undo_extra = if undo_nonempty { 39.0 } else { 0.0 };
            (242.0, 12.0 + undo_extra + 8.0 * 30.0 + 2.0 * 9.0)
        }
        CommandFlyout::History => {
            let rows = hist_count.clamp(1, 10) as f32;
            (238.0, 12.0 + rows * 30.0)
        }
        CommandFlyout::BreadcrumbSiblings { .. } => {
            let rows = sibling_count.clamp(1, 16) as f32;
            (226.0, 12.0 + rows * 28.0)
        }
        CommandFlyout::FolderContext { .. }
        | CommandFlyout::HomeGroupContext { .. }
        | CommandFlyout::SidebarHome
        | CommandFlyout::SidebarBackground
        | CommandFlyout::QuickAccessContext { .. }
        | CommandFlyout::FolderItemContext { .. }
        | CommandFlyout::FileContext { .. }
        | CommandFlyout::RecentFileContext { .. }
        | CommandFlyout::TrashContext { .. } => {
            unreachable!()
        }
        CommandFlyout::SidebarBookmark { .. } => (234.0, 12.0 + 6.0 * 30.0 + 9.0),
        CommandFlyout::DriveContext { .. } => {
            let rows = if has_udisks { 8.0 } else { 7.0 };
            (276.0, 12.0 + 50.0 + 8.0 + rows * 32.0 + 9.0)
        }
        CommandFlyout::AddressBarContext => (236.0, 12.0 + 4.0 * 32.0),
    }
}

fn handle_text_edit(buf: &mut InlineStr<64>, input: &InputState) -> bool {
    let mut changed = false;
    if input.key_backspace {
        let s = buf.as_str();
        if let Some((idx, _)) = s.char_indices().next_back() {
            let next = InlineStr::<64>::from_str_truncate(&s[..idx]);
            *buf = next;
            changed = true;
        }
    }
    if !input.mod_ctrl && !input.mod_alt && !input.typed_text.is_empty() {
        for ch in input.typed_text.as_str().chars() {
            if !ch.is_control() && buf.push_char(ch) {
                changed = true;
            }
        }
    }
    changed
}

fn handle_text_edit_256(buf: &mut InlineStr<256>, input: &InputState) -> bool {
    let mut changed = false;
    if input.key_backspace {
        let s = buf.as_str();
        if let Some((idx, _)) = s.char_indices().next_back() {
            let next = InlineStr::<256>::from_str_truncate(&s[..idx]);
            *buf = next;
            changed = true;
        }
    }
    if !input.mod_ctrl && !input.mod_alt && !input.typed_text.is_empty() {
        for ch in input.typed_text.as_str().chars() {
            if !ch.is_control() && buf.push_char(ch) {
                changed = true;
            }
        }
    }
    changed
}

fn handle_text_edit_128(buf: &mut InlineStr<128>, input: &InputState) -> bool {
    let mut changed = false;
    if input.key_backspace {
        let s = buf.as_str();
        if let Some((idx, _)) = s.char_indices().next_back() {
            let next = InlineStr::<128>::from_str_truncate(&s[..idx]);
            *buf = next;
            changed = true;
        }
    }
    if !input.mod_ctrl && !input.mod_alt && !input.typed_text.is_empty() {
        for ch in input.typed_text.as_str().chars() {
            if !ch.is_control() && buf.push_char(ch) {
                changed = true;
            }
        }
    }
    changed
}

impl FmApp {
    fn refresh_sibling_dirs_for(&mut self, parent_dir: &Path) {
        self.sibling_dirs_len = 0;
        let Ok(rd) = std::fs::read_dir(parent_dir) else {
            return;
        };
        let mut names = [InlineStr::<64>::new(); 16];
        let mut count = 0usize;
        for ent in rd.flatten() {
            if count >= 16 {
                break;
            }
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            let fname = ent.file_name();
            let s = fname.to_string_lossy();
            if !self.show_hidden && s.starts_with('.') {
                continue;
            }
            names[count] = InlineStr::from_str_truncate(&s);
            count += 1;
        }
        names[..count].sort_by(|a, b| a.as_str().cmp(b.as_str()));
        self.sibling_dirs = names;
        self.sibling_dirs_len = count;
    }

    pub(crate) fn toggle_flyout(
        &mut self,
        kind: CommandFlyout,
        anchor: UiRect,
        width: f32,
        height: f32,
    ) {
        if let Some(cur) = &self.flyout {
            let same_variant = std::mem::discriminant(&cur.kind) == std::mem::discriminant(&kind);
            if same_variant && cur.anchor.x == anchor.x && cur.anchor.y == anchor.y {
                self.flyout = None;
                return;
            }
        }
        self.open_flyout_at(kind, anchor, width, height);
    }

    pub(crate) fn open_flyout_at(
        &mut self,
        kind: CommandFlyout,
        anchor: UiRect,
        width: f32,
        height: f32,
    ) {
        if let CommandFlyout::BreadcrumbSiblings { parent_dir } = &kind {
            self.refresh_sibling_dirs_for(parent_dir);
        } else if let CommandFlyout::FileContext {
            target: Some((path, false)),
            ..
        }
        | CommandFlyout::RecentFileContext { path, .. } = &kind
        {
            self.prepare_open_with_for(Path::new(path.as_str()));
        }
        let main_rect = UiRect::new(anchor.x, anchor.bottom() + 4.0, width, height);
        let selection = if matches!(
            kind,
            CommandFlyout::FileContext { .. }
                | CommandFlyout::RecentFileContext { .. }
                | CommandFlyout::FolderItemContext { .. }
                | CommandFlyout::TrashContext { .. }
                | CommandFlyout::More
        ) {
            Some(self.effective_selected_paths().into())
        } else {
            None
        };
        self.flyout = Some(FlyoutState {
            kind,
            anchor,
            main_rect,
            sub_rect: None,
            hover_rect: None,
            selection,
        });
    }

    fn folder_action_enabled(&self, action: FolderAction, has_dir: bool) -> bool {
        match action {
            Open(FolderSubmenu::Sort | FolderSubmenu::Group)
                if self.tab().location == crate::model::Location::Home
                    && !self.tab().searching_home() =>
            {
                false
            }
            PinCurrentFolder => has_dir,
            Unavailable => false,
            PrintFile => self.context_menu.print_available,
            EmptyTrash => !self.active_entries().is_empty(),
            Paste => self.can_paste(),
            Undo => self.file_job_available() && !self.undo_stack.is_empty(),
            Properties => has_dir || self.tab().location == crate::model::Location::Trash,
            Terminal => has_dir,
            Create(NewEntry::Link) => has_dir && self.tab().shows_directory_entries(),
            Create(NewEntry::Folder) => has_dir && self.file_job_available(),
            Create(_) => {
                has_dir && self.file_job_available() && self.tab().shows_directory_entries()
            }
            CollapseGroups(_) => {
                self.tab().location == crate::model::Location::Home
                    || (self.group_by != GroupBy::None && self.view_mode == ViewMode::Details)
            }
            GroupDirection(_) => self.group_by != GroupBy::None,
            _ => true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_folder_rows(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        palette: &FmPalette,
        rect: UiRect,
        rows: &[Row],
        row_h: f32,
        style: FolderMenuStyle,
        submenu: Option<FolderSubmenu>,
        interactive: bool,
    ) -> Option<FolderAction> {
        let mut chosen = None;
        let has_dir = self.file_action_dir().is_some();
        for (row, r) in folder_row_rects(rect, rows, row_h) {
            if matches!(row.action, Divider) {
                canvas.fill_rect(
                    UiRect::new(r.x + 4.0, r.y + r.h * 0.5, r.w - 8.0, 1.0),
                    palette.divider,
                );
                continue;
            }
            let radio = match row.action {
                View(ViewMode::MediumIcons)
                    if self.tab().location == crate::model::Location::Home
                        && !self.tab().searching_home() =>
                {
                    self.view_mode != ViewMode::Content
                }
                View(mode) => self.view_mode == mode,
                Sort(key) => self.sort_key == key,
                SortDirection(asc) => self.sort_asc == asc,
                Group(key) => self.group_by == key,
                GroupDirection(asc) => self.group_by != GroupBy::None && self.group_asc == asc,
                _ => false,
            };
            let enabled = self.folder_action_enabled(row.action, has_dir);
            let active = matches!(row.action, Open(child) if submenu == Some(child));
            let clicked = if style == FolderMenuStyle::Toolbar {
                draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    r,
                    row.icon,
                    radio,
                    false,
                    row.label,
                    row.hint,
                    matches!(row.action, Open(_)),
                    enabled,
                    active,
                )
                .1
            } else {
                let pointer_over =
                    interactive && r.contains(input.pointer_pos.0, input.pointer_pos.1);
                draw_context_row(
                    canvas,
                    text,
                    palette,
                    r,
                    row,
                    style,
                    radio,
                    enabled,
                    active || pointer_over,
                );
                enabled && pointer_over && input.pointer_just_released
            };
            if interactive && clicked {
                chosen = Some(row.action);
            }
        }
        chosen
    }

    fn run_quick_access_action(&mut self, action: FolderAction, path: &Path) {
        match action {
            QuickCopy => {
                self.set_file_clipboard(crate::model::ClipboardOp::Copy(vec![path.to_path_buf()]))
            }
            QuickOpen => self.navigate_to(path),
            QuickTab => self.open_new_tab(path.to_path_buf()),
            QuickWindow => {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(error) = Command::new(exe).arg("rx-fm").arg(path).spawn() {
                        self.set_status(&error.to_string());
                    }
                }
            }
            QuickPath => copy_text_wl(path.to_string_lossy().into_owned()),
            QuickPin => match add_gtk_bookmark(path, usize::MAX) {
                Ok(()) => {
                    load_places_and_bookmarks_for(
                        &self.home_path,
                        &self.trash_path,
                        &mut self.bookmarks,
                    );
                    self.set_status("Anclado a Acceso rápido");
                }
                Err(error) => self.set_status(&error),
            },
            QuickUnpin => {
                let _ = remove_gtk_bookmark(path);
                match crate::fs_ops::set_quick_access_pinned_at(&self.home_path, path, false) {
                    Ok(()) => load_places_and_bookmarks_for(
                        &self.home_path,
                        &self.trash_path,
                        &mut self.bookmarks,
                    ),
                    Err(error) => self.set_status(&error),
                }
            }
            QuickProperties => self.request_properties(path),
            QuickTerminal => spawn_terminal_in(path.to_path_buf()),
            QuickCompress(format) => {
                let path = path.to_path_buf();
                self.run_archive_job(move || {
                    crate::fs_ops::compress_quick_access_folder(&path, format).map(Some)
                });
            }
            FileOpen => open_file_path(path),
            RunAsAdmin => crate::context_menu::run_as_administrator(path),
            PrintFile => crate::context_menu::print_file(path),
            OpenWithApp(index) => {
                if let Some(app) = self.open_with_apps.get(index).cloned() {
                    crate::context_menu::launch_open_with_app(&app, path, None);
                }
            }
            ChooseOtherApp => {
                if self.live_system {
                    let _ = core_ui::applet_command("rx-fm")
                        .arg("--open-with")
                        .arg(path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                } else {
                    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                    self.modal = ActiveModal::OpenWith {
                        path: path.to_path_buf(),
                        ext: InlineStr::from_str_truncate(ext),
                        mime: self.open_with_mime,
                        selected_idx: 0,
                        scroll: 0,
                    };
                }
            }
            OpenFileLocation => {
                if let Some(parent) = path.parent() {
                    let target = path.to_path_buf();
                    self.navigate_to(parent);
                    self.multi_selected = vec![target];
                    self.selection_explicit = true;
                    self.tab_mut().reveal_selection = true;
                }
            }
            SetAsWallpaper => {
                if self.live_system {
                    match crate::context_menu::set_desktop_wallpaper(path) {
                        Ok(()) => self.set_status("Fondo de escritorio actualizado"),
                        Err(err) => self.set_status(&err),
                    }
                }
            }
            RemoveFromRecent => {
                self.recent_files.retain(|entry| entry.path != path);
                if self.live_system {
                    if let Err(err) = crate::fs_ops::remove_recent_file(path) {
                        self.set_status(&err);
                        return;
                    }
                }
                self.set_status("Quitado de Recientes");
            }
            TogglePinToStart => {
                if self.live_system {
                    match crate::context_menu::toggle_pin_to_start(path) {
                        Ok(true) => self.set_status("Anclado a Inicio"),
                        Ok(false) => self.set_status("Desanclado de Inicio"),
                        Err(err) => self.set_status(&err),
                    }
                }
            }
            ToggleFavorite => {
                let added = if self.live_system {
                    let res = crate::fs_ops::toggle_favorite_file_at(&self.home_path, path)
                        .unwrap_or(false);
                    self.favorite_files = crate::fs_ops::load_favorite_files_at(&self.home_path);
                    res
                } else if let Some(pos) = self.favorite_files.iter().position(|p| p == path) {
                    self.favorite_files.remove(pos);
                    false
                } else {
                    self.favorite_files.push(path.to_path_buf());
                    true
                };
                self.set_status(if added {
                    "Agregado a Favoritos"
                } else {
                    "Quitado de Favoritos"
                });
            }
            ExtractArchive => {
                let archive = path.to_path_buf();
                let dest = path.parent().unwrap_or(&self.home_path).to_path_buf();
                self.run_archive_job(move || extract_archive_here(&archive, &dest).map(|()| None));
            }
            RotateImage(clockwise) => {
                let target = path.to_path_buf();
                self.run_archive_job(move || {
                    crate::context_menu::rotate_image(&target, clockwise).map(|()| None)
                });
            }
            Extension(index) => {
                let dir = if path.is_dir() {
                    path.to_path_buf()
                } else {
                    path.parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.home_path.clone())
                };
                self.launch_context_extension_in(index, &dir);
            }
            _ => self.run_folder_action(action, true),
        }
    }

    pub(crate) fn open_terminal_here(&self) {
        if let Some(dir) = self.file_action_dir() {
            spawn_terminal_in(dir.to_path_buf());
        }
    }

    fn run_folder_action(&mut self, action: FolderAction, background: bool) {
        match action {
            SidebarToggle(index) => {
                self.options.sidebar_flags[index] = !self.options.sidebar_flags[index];
                self.sidebar_scroll = 0;
                if self.live_system {
                    let _ = self.options.save();
                    self.options_mtime = crate::model::FmOptions::mtime();
                }
                if index == 4 && self.options.sidebar_flags[4] {
                    self.expand_sidebar_to_current();
                }
            }
            OpenHomeTab => self.open_new_tab_loc(crate::model::Location::Home),
            OpenHomeWindow => {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(err) = Command::new(exe).arg("rx-fm").spawn() {
                        self.set_status(&format!("No se pudo abrir la ventana: {err}"));
                    }
                }
            }
            PinCurrentFolder => {
                if let Some(dir) = self.file_action_dir().map(Path::to_path_buf) {
                    match add_gtk_bookmark(&dir, usize::MAX) {
                        Ok(()) => load_places_and_bookmarks_for(
                            &self.home_path,
                            &self.trash_path,
                            &mut self.bookmarks,
                        ),
                        Err(err) => self.set_status(&format!("No se pudo anclar: {err}")),
                    }
                }
            }
            View(mode) => self.set_view_mode(mode),
            Sort(key) => {
                self.sort_key = key;
                self.apply_sort_settings();
            }
            SortDirection(asc) => {
                self.sort_asc = asc;
                self.apply_sort_settings();
            }
            Group(key) => {
                self.set_group_by(key);
                if key != GroupBy::None {
                    self.apply_view_mode(ViewMode::Details);
                }
            }
            GroupDirection(asc) => {
                self.group_asc = asc;
                self.tab_mut().scroll_offset = 0;
            }
            ToggleHomeGroup(quick_access) => self.toggle_group_collapsed(if quick_access {
                "__home_qa"
            } else {
                "__home_recent"
            }),
            CollapseGroups(collapsed) => {
                self.groups_collapsed_by_default = collapsed;
                self.collapsed_groups_len = 0;
                self.tab_mut().scroll_offset = 0;
            }
            Create(NewEntry::Folder) => self.action_create_folder(),
            Create(NewEntry::Link) => {
                self.modal = ActiveModal::NewSymlink {
                    target_input: InlineStr::new(),
                    name_input: InlineStr::new(),
                    active_field: 0,
                };
            }
            Create(entry) => {
                let cwd = self.tab().cwd.clone();
                match entry {
                    NewEntry::Bitmap => self.create_in_folder(cwd, false, create_unique_bmp),
                    NewEntry::Text => self.create_in_folder(cwd, false, create_unique_text_file),
                    NewEntry::Zip if background => {
                        self.create_in_folder(cwd, false, |dir| create_unique_zip(dir, &[]));
                    }
                    NewEntry::Zip => {
                        let selected = self.effective_selected_paths();
                        self.create_in_folder(cwd, false, move |dir| {
                            create_unique_zip(dir, &selected)
                        });
                    }
                    NewEntry::Folder | NewEntry::Link => unreachable!(),
                }
            }
            EmptyTrash => {
                if self.live_system {
                    match empty_trash() {
                        Ok(()) => {
                            self.multi_selected.clear();
                            self.reload_dir();
                            self.set_status("Papelera vaciada");
                        }
                        Err(e) => self.set_status(&e),
                    }
                }
            }
            Undo => self.undo_last(),
            Paste => self.perform_paste(),
            Properties => {
                if self.tab().location == crate::model::Location::Trash {
                    self.request_properties(&trash_files_dir());
                } else if let Some(dir) = self.file_action_dir().map(Path::to_path_buf) {
                    self.request_properties(&dir);
                }
            }
            Terminal => self.open_terminal_here(),
            Refresh => {
                if self.tab().location == crate::model::Location::Home
                    && !self.tab().searching_home()
                {
                    self.recent_files = crate::fs_ops::load_recent_files(64);
                }
                self.reload_dir();
            }
            Customize => self.open_context_settings(false),
            Extension(index) => self.launch_context_extension(index),
            ExtensionPage(_) | MainExtensionPage(_) => {}
            QuickCopy | QuickOpen | QuickTab | QuickWindow | QuickPath | QuickPin | QuickUnpin
            | QuickProperties | QuickTerminal | QuickCompress(_) | FileOpen | RunAsAdmin
            | PrintFile | OpenWithApp(_) | ChooseOtherApp | OpenFileLocation | SetAsWallpaper
            | RemoveFromRecent | RestoreTrash | TogglePinToStart | ToggleFavorite
            | ExtractArchive | RotateImage(_) | Unavailable => {}
            Options => self.open_folder_options(),
            Open(_) | Expand | Divider => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_folder_context(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        palette: &FmPalette,
        mut state: FlyoutState,
        bump: &Bump,
        width: f32,
        height: f32,
    ) {
        let quick_path = match &state.kind {
            CommandFlyout::QuickAccessContext { path, .. } => Some(*path),
            _ => None,
        };
        let folder_item_path = match &state.kind {
            CommandFlyout::FolderItemContext { path, .. } => Some(*path),
            _ => None,
        };
        let file_item_path = match &state.kind {
            CommandFlyout::FileContext {
                target: Some((path, _)),
                ..
            } => Some(*path),
            _ => None,
        };
        let recent_file_path = match &state.kind {
            CommandFlyout::RecentFileContext { path, .. } => Some(*path),
            _ => None,
        };
        let trash_item_path = match &state.kind {
            CommandFlyout::TrashContext {
                target: Some((path, _)),
                ..
            } => Some(*path),
            _ => None,
        };
        let target_dir_path = file_item_path
            .as_ref()
            .map(InlineStr::as_str)
            .or_else(|| recent_file_path.as_ref().map(InlineStr::as_str))
            .or_else(|| trash_item_path.as_ref().map(InlineStr::as_str))
            .or_else(|| folder_item_path.as_ref().map(InlineStr::as_str))
            .or_else(|| quick_path.as_ref().map(InlineStr::as_str));
        let sidebar_background = matches!(state.kind, CommandFlyout::SidebarBackground);
        let sidebar_home = matches!(state.kind, CommandFlyout::SidebarHome);
        let group_context = matches!(state.kind, CommandFlyout::HomeGroupContext { .. });
        let (mut expanded, mut submenu) = match state.kind {
            CommandFlyout::FolderContext { expanded, submenu } => (expanded, submenu),
            CommandFlyout::QuickAccessContext { submenu, .. }
            | CommandFlyout::FolderItemContext { submenu, .. }
            | CommandFlyout::FileContext { submenu, .. }
            | CommandFlyout::RecentFileContext { submenu, .. }
            | CommandFlyout::TrashContext { submenu, .. } => (false, submenu),
            CommandFlyout::HomeGroupContext { .. }
            | CommandFlyout::SidebarHome
            | CommandFlyout::SidebarBackground => (false, None),
            _ => unreachable!(),
        };
        let undo = match self.undo_stack.last() {
            Some(UndoAction::Copy(_)) => Row {
                label: "Deshacer copia",
                ..UNDO_ROW
            },
            Some(UndoAction::Move(_)) => Row {
                label: "Deshacer movimiento",
                ..UNDO_ROW
            },
            Some(UndoAction::Rename { .. }) => Row {
                label: "Deshacer cambio de nombre",
                ..UNDO_ROW
            },
            Some(UndoAction::Create(_)) => Row {
                label: "Deshacer creación",
                ..UNDO_ROW
            },
            None => UNDO_ROW,
        };
        let edit = if self.undo_stack.is_empty() && self.can_paste() {
            PASTE_ROW
        } else {
            undo
        };
        let compact = [
            VIEW_ROW,
            SORT_ROW,
            GROUP_ROW,
            DIVIDER,
            edit,
            NEW_ROW,
            PROPERTIES_ROW,
            DIVIDER,
            TERMINAL_ROW,
            DIVIDER,
            Row::new("Mostrar más opciones", Expand).icon(FluentIcon::MoreDots),
        ];
        let full = [
            VIEW_ROW,
            SORT_ROW,
            GROUP_ROW,
            Row::new("Actualizar", Refresh)
                .icon(FluentIcon::Refresh)
                .hint("F5"),
            DIVIDER,
            Row::new("Opciones de carpeta", Options).icon(FluentIcon::OptionsGear),
            DIVIDER,
            PASTE_ROW,
            undo,
            TERMINAL_ROW,
            DIVIDER,
            NEW_ROW,
            PROPERTIES_ROW,
        ];
        let home =
            self.tab().location == crate::model::Location::Home && !self.tab().searching_home();
        expanded |= self.context_menu.flags[9] && !home;
        let mut home_rows = core_arena::ArenaVec::new_in(bump);
        home_rows.extend([
            VIEW_ROW,
            SORT_ROW,
            GROUP_ROW,
            Row::new("Actualizar", Refresh)
                .icon(FluentIcon::Refresh)
                .hint("F5"),
            DIVIDER,
        ]);
        let mut promoted_rows = core_arena::ArenaVec::new_in(bump);
        for (index, extension) in self
            .context_menu
            .extensions
            .iter()
            .map(|(_, e)| e)
            .enumerate()
            .filter(|(_, e)| e.promoted)
            .skip(self.context_menu.main_extension_page * 5)
            .take(5)
        {
            promoted_rows.push(Row::new(
                CycleArena::alloc_str(bump, extension.label.as_str()),
                Extension(index),
            ));
        }
        if self.context_menu.main_extension_page > 0 {
            promoted_rows.push(Row::new("‹ Anteriores", MainExtensionPage(false)));
        }
        let promoted_count = self
            .context_menu
            .extensions
            .iter()
            .filter(|(_, e)| e.promoted)
            .count();
        if promoted_count > (self.context_menu.main_extension_page + 1) * 5 {
            promoted_rows.push(Row::new("Más extensiones ›", MainExtensionPage(true)));
        }
        home_rows.extend(promoted_rows.iter().copied());
        if self.context_menu.submenu {
            home_rows.push(
                Row::new(
                    "Extensiones de aplicaciones",
                    Open(FolderSubmenu::Extensions),
                )
                .icon(FluentIcon::ViewGrid),
            );
            home_rows.push(DIVIDER);
        }
        if self.context_menu.flags[8] {
            home_rows.push(Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear));
        }
        let mut folder_rows = core_arena::ArenaVec::new_in(bump);
        let base: &[Row] = if expanded { &full } else { &compact };
        for &row in base {
            if self.context_menu.flags[10] && matches!(row.action, Properties) {
                continue;
            }
            folder_rows.push(row);
        }
        if self.context_menu.flags[10] {
            folder_rows.push(PROPERTIES_ROW);
        }
        folder_rows.extend(promoted_rows.iter().copied());
        if self.context_menu.submenu {
            folder_rows.push(
                Row::new(
                    "Extensiones de aplicaciones",
                    Open(FolderSubmenu::Extensions),
                )
                .icon(FluentIcon::ViewGrid),
            );
        }
        if self.context_menu.flags[8] {
            folder_rows
                .push(Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear));
        }
        let quick_access = matches!(
            state.kind,
            CommandFlyout::HomeGroupContext { quick_access: true }
        );
        let group_rows = [
            Row::new(
                if self.is_group_collapsed(if quick_access {
                    "__home_qa"
                } else {
                    "__home_recent"
                }) {
                    "Expandir"
                } else {
                    "Contraer"
                },
                ToggleHomeGroup(quick_access),
            ),
            Row::new("Expandir todo", CollapseGroups(false)),
            Row::new("Contraer todo", CollapseGroups(true)),
        ];
        let sidebar_rows = [
            Row::new("Abrir en nueva pestaña", OpenHomeTab).icon(FluentIcon::Plus),
            Row::new("Abrir en nueva ventana", OpenHomeWindow).icon(FluentIcon::ChevronRight),
            Row::new("Anclar carpeta actual en Acceso rápido", PinCurrentFolder)
                .icon(FluentIcon::Pushpin),
            Row::new("Anclar a Inicio", Unavailable).icon(FluentIcon::Pushpin),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ];
        let sidebar_background_rows = [
            "Mostrar este equipo",
            "Mostrar Red",
            "Mostrar bibliotecas",
            "Mostrar todas las carpetas",
            "Expandir a carpeta actual",
        ]
        .map(|label| Row::new(label, Unavailable));
        let mut sidebar_background_rows = sidebar_background_rows;
        for (index, row) in sidebar_background_rows.iter_mut().enumerate() {
            row.action = SidebarToggle(index);
            if self.options.sidebar_flags[index] {
                row.icon = Some(FluentIcon::Checkmark);
            }
        }
        let quick_rows = [
            Row::new("Copiar", QuickCopy).icon(FluentIcon::Copy),
            DIVIDER,
            Row::new("Abrir", QuickOpen)
                .icon(FluentIcon::Folder)
                .hint("Intro"),
            Row::new("Abrir en nueva pestaña", QuickTab).icon(FluentIcon::Plus),
            Row::new("Abrir en nueva ventana", QuickWindow).icon(FluentIcon::ChevronRight),
            Row::new("Copiar como ruta de acceso", QuickPath)
                .icon(FluentIcon::LinkArrow)
                .hint("Ctrl+Mayús+C"),
            Row::new("Comprimir en", Open(FolderSubmenu::Compress)).icon(FluentIcon::FolderZip),
            Row::new("Desanclar de Acceso rápido", QuickUnpin).icon(FluentIcon::Pushpin),
            Row::new("Anclar a Inicio", Unavailable).icon(FluentIcon::Pushpin),
            Row::new("Propiedades", QuickProperties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new(
                "Extensiones de aplicaciones",
                Open(FolderSubmenu::Extensions),
            )
            .icon(FluentIcon::ViewGrid),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ];
        let is_pinned = folder_item_path.as_ref().is_some_and(|p| {
            self.bookmarks
                .iter()
                .any(|(_, b)| b.path.as_str() == p.as_str())
        });
        let folder_item_rows = [
            Row::new("Abrir", QuickOpen)
                .icon(FluentIcon::Folder)
                .hint("Intro"),
            Row::new("Abrir en nueva pestaña", QuickTab).icon(FluentIcon::Plus),
            Row::new("Abrir en nueva ventana", QuickWindow).icon(FluentIcon::ChevronRight),
            Row::new("Copiar como ruta de acceso", QuickPath)
                .icon(FluentIcon::LinkArrow)
                .hint("Ctrl+Mayúsculas+C"),
            Row::new("Comprimir en", Open(FolderSubmenu::Compress)).icon(FluentIcon::FolderZip),
            if is_pinned {
                Row::new("Desanclar de Acceso rápido", QuickUnpin).icon(FluentIcon::Pushpin)
            } else {
                Row::new("Anclar a Acceso rápido", QuickPin).icon(FluentIcon::Pushpin)
            },
            Row::new("Anclar a Inicio", Unavailable).icon(FluentIcon::Pushpin),
            Row::new("Propiedades", QuickProperties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new(
                "Extensiones de aplicaciones",
                Open(FolderSubmenu::Extensions),
            )
            .icon(FluentIcon::ViewGrid),
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ];
        let is_fav = file_item_path.as_ref().is_some_and(|p| {
            self.favorite_files
                .iter()
                .any(|f| f.as_os_str() == p.as_str())
        });
        let is_desktop = file_item_path
            .as_ref()
            .is_some_and(|p| crate::context_menu::is_desktop_file(Path::new(p.as_str())));
        let is_exec = file_item_path
            .as_ref()
            .is_some_and(|p| crate::context_menu::is_executable_file(Path::new(p.as_str())));
        let is_pinned = self.live_system
            && is_exec
            && file_item_path
                .as_ref()
                .is_some_and(|p| crate::context_menu::is_pinned_to_start(Path::new(p.as_str())));
        let mut file_item_rows = core_arena::ArenaVec::new_in(bump);
        file_item_rows.push(
            Row::new("Abrir", FileOpen)
                .icon(FluentIcon::Document)
                .hint("Intro"),
        );
        if is_desktop {
            file_item_rows.push(
                Row::new("Ejecutar como administrador", RunAsAdmin).icon(FluentIcon::OptionsGear),
            );
            file_item_rows.push(Row::new("Imprimir", PrintFile).icon(FluentIcon::Document));
            file_item_rows.push(DIVIDER);
        } else if is_exec {
            file_item_rows.push(
                Row::new("Ejecutar como administrador", RunAsAdmin).icon(FluentIcon::OptionsGear),
            );
        } else {
            file_item_rows.push(
                Row::new("Abrir con", Open(FolderSubmenu::OpenWith)).icon(FluentIcon::Extensions),
            );
            if self.context_menu.flags[1] {
                file_item_rows.push(Row::new("Imprimir", PrintFile).icon(FluentIcon::Document));
            }
        }
        if !is_desktop && file_item_path.is_some_and(|p| is_archive_path(Path::new(p.as_str()))) {
            file_item_rows
                .push(Row::new("Extraer todo aquí", ExtractArchive).icon(FluentIcon::FolderZip));
        }
        if !is_desktop
            && self.context_menu.flags[4]
            && file_item_path
                .is_some_and(|p| crate::context_menu::can_rotate(Path::new(p.as_str())))
        {
            file_item_rows
                .push(Row::new("Girar a la izquierda", RotateImage(false)).icon(FluentIcon::Image));
            file_item_rows
                .push(Row::new("Girar a la derecha", RotateImage(true)).icon(FluentIcon::Image));
        }
        file_item_rows.extend([
            Row::new("Copiar como ruta de acceso", QuickPath)
                .icon(FluentIcon::LinkArrow)
                .hint("Ctrl+Mayúsculas+C"),
            Row::new("Comprimir en", Open(FolderSubmenu::Compress)).icon(FluentIcon::FolderZip),
        ]);
        if is_exec {
            file_item_rows.push(
                Row::new(
                    if is_pinned {
                        "Desanclar de Inicio"
                    } else {
                        "Anclar a Inicio"
                    },
                    TogglePinToStart,
                )
                .icon(FluentIcon::Pushpin),
            );
        }
        if !is_desktop {
            file_item_rows.push(
                Row::new(
                    if is_fav {
                        "Quitar de Favoritos"
                    } else {
                        "Agregar a Favoritos"
                    },
                    ToggleFavorite,
                )
                .icon(FluentIcon::StarOutline),
            );
        }
        file_item_rows.extend([
            Row::new("Propiedades", QuickProperties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new(
                "Extensiones de aplicaciones",
                Open(FolderSubmenu::Extensions),
            )
            .icon(FluentIcon::ViewGrid),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ]);
        let is_recent_fav = recent_file_path.as_ref().is_some_and(|p| {
            self.favorite_files
                .iter()
                .any(|f| f.as_os_str() == p.as_str())
        });
        let is_recent_exec = recent_file_path
            .as_ref()
            .is_some_and(|p| crate::context_menu::is_executable_file(Path::new(p.as_str())));
        let is_recent_pinned = self.live_system
            && is_recent_exec
            && recent_file_path
                .as_ref()
                .is_some_and(|p| crate::context_menu::is_pinned_to_start(Path::new(p.as_str())));
        let mut recent_item_rows = core_arena::ArenaVec::new_in(bump);
        recent_item_rows.push(
            Row::new("Abrir", FileOpen)
                .icon(FluentIcon::Document)
                .hint("Intro"),
        );
        if is_recent_exec {
            recent_item_rows.push(
                Row::new("Ejecutar como administrador", RunAsAdmin).icon(FluentIcon::OptionsGear),
            );
        } else {
            recent_item_rows.push(
                Row::new("Abrir con", Open(FolderSubmenu::OpenWith)).icon(FluentIcon::Extensions),
            );
        }
        recent_item_rows.push(
            Row::new("Abrir la ubicación del archivo", OpenFileLocation).icon(FluentIcon::Folder),
        );
        recent_item_rows.push(
            Row::new("Copiar como ruta de acceso", QuickPath)
                .icon(FluentIcon::LinkArrow)
                .hint("Ctrl+Mayúsculas+C"),
        );
        recent_item_rows.push(
            Row::new("Comprimir en", Open(FolderSubmenu::Compress)).icon(FluentIcon::FolderZip),
        );
        if recent_file_path
            .as_ref()
            .is_some_and(|p| crate::context_menu::is_wallpaper_image(Path::new(p.as_str())))
        {
            recent_item_rows.push(
                Row::new("Establecer como fondo de escritorio", SetAsWallpaper)
                    .icon(FluentIcon::Image),
            );
        }
        if is_recent_exec {
            recent_item_rows.push(
                Row::new(
                    if is_recent_pinned {
                        "Desanclar de Inicio"
                    } else {
                        "Anclar a Inicio"
                    },
                    TogglePinToStart,
                )
                .icon(FluentIcon::Pushpin),
            );
        }
        recent_item_rows.extend([
            Row::new("Quitar de la lista", RemoveFromRecent).icon(FluentIcon::CloseX),
            Row::new(
                if is_recent_fav {
                    "Quitar de Favoritos"
                } else {
                    "Agregar a Favoritos"
                },
                ToggleFavorite,
            )
            .icon(FluentIcon::StarOutline),
            Row::new("Propiedades", QuickProperties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new(
                "Extensiones de aplicaciones",
                Open(FolderSubmenu::Extensions),
            )
            .icon(FluentIcon::ViewGrid),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ]);
        let trash_item_rows = [
            Row::new("Restaurar", RestoreTrash).icon(FluentIcon::Undo),
            Row::new("Comprimir en", Open(FolderSubmenu::Compress)).icon(FluentIcon::FolderZip),
            Row::new("Propiedades", QuickProperties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ];
        let in_trash = self.tab().location == crate::model::Location::Trash;
        let trash_bg_rows = [
            Row::new("Ver", Open(FolderSubmenu::View)).icon(FluentIcon::ViewGrid),
            Row::new("Ordenar por", Open(FolderSubmenu::Sort)).icon(FluentIcon::Sort),
            Row::new("Agrupar por", Open(FolderSubmenu::Group)).icon(FluentIcon::ViewList),
            Row::new("Actualizar", Refresh).icon(FluentIcon::Refresh),
            DIVIDER,
            Row::new("Vaciar Papelera de reciclaje", EmptyTrash).icon(FluentIcon::Delete),
            undo,
            Row::new("Propiedades", Properties)
                .icon(FluentIcon::PropertiesWrench)
                .hint("Alt+Intro"),
            DIVIDER,
            Row::new(
                "Extensiones de aplicaciones",
                Open(FolderSubmenu::Extensions),
            )
            .icon(FluentIcon::ViewGrid),
            DIVIDER,
            Row::new("Personalizar menú", Customize).icon(FluentIcon::OptionsGear),
        ];
        let rows: &[Row] = if file_item_path.is_some() {
            &file_item_rows
        } else if recent_file_path.is_some() {
            &recent_item_rows
        } else if trash_item_path.is_some() {
            &trash_item_rows
        } else if folder_item_path.is_some() {
            &folder_item_rows
        } else if quick_path.is_some() {
            &quick_rows
        } else if sidebar_background {
            &sidebar_background_rows
        } else if sidebar_home {
            &sidebar_rows
        } else if group_context {
            &group_rows
        } else if in_trash {
            &trash_bg_rows
        } else if home {
            &home_rows
        } else {
            &folder_rows
        };
        let (style, menu_width, row_h) = if expanded {
            (FolderMenuStyle::Expanded, 286.0_f32, 25.0)
        } else {
            (FolderMenuStyle::Context, 276.0_f32, 32.0)
        };
        let context_palette = FolderMenuStyle::context_palette(palette);
        let palette = &context_palette;
        let margin = 6.0;
        let menu_width = if file_item_path.is_some()
            || recent_file_path.is_some()
            || folder_item_path.is_some()
            || quick_path.is_some()
        {
            374.0
        } else if trash_item_path.is_some() {
            260.0
        } else if sidebar_background {
            252.0
        } else if sidebar_home {
            340.0
        } else if group_context {
            180.0
        } else {
            menu_width
        };
        const FOLDER_TOP_BAR_H: f32 = 50.0;
        let has_top_bar = folder_item_path.is_some()
            || file_item_path.is_some()
            || recent_file_path.is_some()
            || trash_item_path.is_some();
        let top_bar_offset = if has_top_bar {
            FOLDER_TOP_BAR_H + FOLDER_DIVIDER_H
        } else {
            0.0
        };
        let fw = menu_width.min(width - 2.0 * margin);
        let fh = folder_menu_height(rows, row_h) + top_bar_offset;
        let mx = state
            .anchor
            .x
            .clamp(margin, (width - fw - margin).max(margin));
        let max_y = (height - fh - margin).max(margin);
        let below = state.anchor.bottom();
        let my = if below <= max_y {
            below
        } else {
            state.anchor.y - fh
        }
        .clamp(margin, max_y);
        let main = UiRect::new(mx, my, fw, fh);
        let rows_rect = UiRect::new(
            main.x,
            main.y + top_bar_offset,
            main.w,
            main.h - top_bar_offset,
        );
        let (px, py) = input.pointer_pos;
        let inside_main = main.contains(px, py);
        // Keep the parent highlighted while the pointer crosses into its submenu.
        // The submenu takes precedence within the small shared edge.
        let inside_old_child = state.sub_rect.is_some_and(|rect| rect.contains(px, py));
        if inside_main && !inside_old_child {
            // Preserve the cascade across padding and diagonal pointer movement.
            // Another parent submenu replaces it; outside clicks dismiss the menu below.
            if let Some(child) = folder_row_rects(rows_rect, rows, row_h)
                .find(|(_, rect)| rect.contains(px, py))
                .and_then(|(row, _)| match row.action {
                    Open(child)
                        if self.folder_action_enabled(
                            row.action,
                            self.file_action_dir().is_some(),
                        ) =>
                    {
                        Some(child)
                    }
                    _ => None,
                })
            {
                submenu = Some(child);
            }
        }
        let home_views = [
            Row::new("Iconos", View(ViewMode::MediumIcons))
                .icon(FluentIcon::ViewGrid)
                .hint("Ctrl+Mayús+7"),
            Row::new("Contenido", View(ViewMode::Content))
                .icon(FluentIcon::ViewContent)
                .hint("Ctrl+Mayús+8"),
            DIVIDER,
            Row::new("Expandir todos los grupos", CollapseGroups(false)).icon(FluentIcon::Plus),
            Row::new("Contraer todos los grupos", CollapseGroups(true))
                .icon(FluentIcon::CompactView),
        ];
        let mut extension_rows = core_arena::ArenaVec::new_in(bump);
        if folder_item_path.is_some() || quick_path.is_some() {
            extension_rows
                .push(Row::new("Abrir en Terminal", QuickTerminal).icon(FluentIcon::Terminal));
        }
        for (index, extension) in self
            .context_menu
            .extensions
            .iter()
            .map(|(_, e)| e)
            .enumerate()
            .filter(|(_, e)| !e.promoted)
            .skip(self.context_menu.extension_page * 8)
            .take(8)
        {
            extension_rows.push(Row::new(
                CycleArena::alloc_str(bump, extension.label.as_str()),
                Extension(index),
            ));
        }
        if self.context_menu.extension_page > 0 {
            extension_rows.push(Row::new("‹ Anteriores", ExtensionPage(false)));
        }
        let extension_count = self
            .context_menu
            .extensions
            .iter()
            .map(|(_, e)| e)
            .filter(|e| !e.promoted)
            .count();
        if extension_count > (self.context_menu.extension_page + 1) * 8 {
            extension_rows.push(Row::new("Más extensiones ›", ExtensionPage(true)));
        }
        if extension_rows.is_empty() {
            extension_rows.push(Row::new("Sin extensiones compatibles", Unavailable));
        }
        extension_rows.push(DIVIDER);
        extension_rows.push(Row::new("Administrar extensiones", Customize));
        let compress_rows = [
            Row::new("Archivo ZIP", QuickCompress(0)),
            Row::new("Archivo 7z", QuickCompress(1)),
            Row::new("Archivo TAR", QuickCompress(2)),
            Row::new("Opciones adicionales", Unavailable),
        ];
        let mut open_with_rows = core_arena::ArenaVec::new_in(bump);
        let mut added_apps = 0usize;
        for (idx, app) in self.open_with_apps.iter().enumerate() {
            if app.is_default || app.is_suggested {
                open_with_rows.push(Row::new(
                    CycleArena::alloc_str(bump, app.name.as_str()),
                    OpenWithApp(idx),
                ));
                added_apps += 1;
                if added_apps >= 6 {
                    break;
                }
            }
        }
        if added_apps == 0 {
            for (idx, app) in self.open_with_apps.iter().enumerate().take(4) {
                open_with_rows.push(Row::new(
                    CycleArena::alloc_str(bump, app.name.as_str()),
                    OpenWithApp(idx),
                ));
            }
        }
        if !open_with_rows.is_empty() {
            open_with_rows.push(DIVIDER);
        }
        open_with_rows.push(Row::new("Elegir otra aplicación", ChooseOtherApp));
        let child = submenu.and_then(|kind| {
            let (_, anchor) = folder_row_rects(rows_rect, rows, row_h)
                .find(|(row, _)| matches!(row.action, Open(item) if item == kind))?;
            let (items, desired_w): (&[Row], f32) = match kind {
                FolderSubmenu::View if home => (&home_views, 300.0),
                FolderSubmenu::View => (&VIEW_ROWS, 296.0),
                FolderSubmenu::Sort => (&SORT_ROWS, 193.0),
                FolderSubmenu::Group => (&GROUP_ROWS, 193.0),
                FolderSubmenu::New => (&NEW_ROWS, 244.0),
                FolderSubmenu::Extensions => (&extension_rows, 320.0),
                FolderSubmenu::Compress => (&compress_rows, 210.0),
                FolderSubmenu::OpenWith => (&open_with_rows, 250.0),
            };
            let sw = desired_w.min(width - 2.0 * margin);
            let sh = folder_menu_height(items, row_h);
            let right_room = width - margin - main.right();
            let left_room = main.x - margin;
            let sx = if right_room >= sw - 2.0 || right_room >= left_room {
                main.right() - 2.0
            } else {
                main.x - sw + 2.0
            }
            .clamp(margin, (width - sw - margin).max(margin));
            let sy = (anchor.y - FOLDER_MENU_PAD).clamp(margin, (height - sh - margin).max(margin));
            Some((items, UiRect::new(sx, sy, sw, sh)))
        });
        let inside_child = child.is_some_and(|(_, rect)| rect.contains(px, py));
        if input.pointer_just_pressed && !inside_main && !inside_child {
            self.flyout = None;
            return;
        }

        let bar_x = main.x + FOLDER_MENU_PAD;
        let bar_y = main.y + FOLDER_MENU_PAD;
        let bar_w = main.w - FOLDER_MENU_PAD * 2.0;
        let bar_h = FOLDER_TOP_BAR_H;
        let is_file_bar = file_item_path.is_some();
        let is_recent_bar = recent_file_path.is_some();
        let is_trash_bar = trash_item_path.is_some();
        let n_top = if is_recent_bar || is_trash_bar {
            2usize
        } else if is_file_bar {
            5usize
        } else {
            4usize
        };
        let top_actions = if is_trash_bar {
            [
                (FluentIcon::Cut, "Cortar", 0u8, 0.50_f32),
                (FluentIcon::Delete, "Eliminar", 4, 0.50),
                (FluentIcon::Delete, "", 255, 0.0),
                (FluentIcon::Delete, "", 255, 0.0),
                (FluentIcon::Delete, "", 255, 0.0),
            ]
        } else if is_recent_bar {
            [
                (FluentIcon::Copy, "Copiar", 1u8, 0.50_f32),
                (FluentIcon::Share, "Compartir", 3, 0.50),
                (FluentIcon::Delete, "", 255, 0.0),
                (FluentIcon::Delete, "", 255, 0.0),
                (FluentIcon::Delete, "", 255, 0.0),
            ]
        } else if is_file_bar {
            [
                (FluentIcon::Cut, "Cortar", 0u8, 0.18_f32),
                (FluentIcon::Copy, "Copiar", 1, 0.18),
                (FluentIcon::Rename, "Cambiar nombre", 2, 0.28),
                (FluentIcon::Share, "Compartir", 3, 0.18),
                (FluentIcon::Delete, "Eliminar", 4, 0.18),
            ]
        } else {
            [
                (FluentIcon::Cut, "Cortar", 0u8, 0.22_f32),
                (FluentIcon::Copy, "Copiar", 1, 0.22),
                (FluentIcon::Rename, "Cambiar nombre", 2, 0.34),
                (FluentIcon::Delete, "Eliminar", 4, 0.22),
                (FluentIcon::Delete, "", 255, 0.0),
            ]
        };
        let mut top_rects = [UiRect::new(0.0, 0.0, 0.0, 0.0); 5];
        let mut cur_x = bar_x;
        for (i, (_, _, _, frac)) in top_actions[..n_top].iter().enumerate() {
            let w = if i + 1 == n_top {
                bar_x + bar_w - cur_x
            } else {
                (bar_w * frac).round()
            };
            top_rects[i] = UiRect::new(cur_x, bar_y, w, bar_h);
            cur_x += w;
        }
        let top_target = file_item_path
            .or(recent_file_path)
            .or(trash_item_path)
            .or(folder_item_path);
        if let Some(item_path) = top_target {
            if !inside_child && input.pointer_just_released {
                if let Some((_, _, id, _)) = top_actions[..n_top]
                    .iter()
                    .enumerate()
                    .find(|(i, _)| top_rects[*i].contains(px, py))
                    .map(|(_, action)| *action)
                {
                    self.flyout = None;
                    self.pending_redraw = true;
                    match id {
                        0 => self.action_cut_selected(),
                        1 => {
                            if is_recent_bar {
                                self.set_file_clipboard(crate::model::ClipboardOp::Copy(vec![
                                    PathBuf::from(item_path.as_str()),
                                ]));
                                self.set_status("Elementos copiados al portapapeles");
                            } else {
                                self.action_copy_selected();
                            }
                        }
                        2 => self.begin_inline_rename_selected(),
                        3 => {
                            let paths = state
                                .selection
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_vec())
                                .unwrap_or_else(|| vec![PathBuf::from(item_path.as_str())]);
                            self.modal = ActiveModal::Share(paths);
                        }
                        4 => {
                            let paths = state
                                .selection
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_vec())
                                .unwrap_or_else(|| vec![PathBuf::from(item_path.as_str())]);
                            if is_trash_bar {
                                self.modal = ActiveModal::confirm_perm_delete(paths);
                            } else {
                                self.perform_trash_or_delete(paths, false);
                            }
                        }
                        _ => {}
                    }
                    return;
                }
            }
        }

        let (hit_rows, hit_rect) = child.filter(|_| inside_child).unwrap_or((rows, rows_rect));
        let hit =
            folder_row_rects(hit_rect, hit_rows, row_h).find(|(_, rect)| rect.contains(px, py));
        let action = if input.pointer_just_released {
            hit.map(|(row, _)| row.action)
                .filter(|action| !matches!(action, Divider))
                .filter(|&action| {
                    self.folder_action_enabled(action, self.file_action_dir().is_some())
                })
        } else {
            None
        };
        let shortcut = match input.captured_shortcut.as_str() {
            "Control+C" if target_dir_path.is_some() => Some(QuickCopy),
            "Control+Shift+C" if target_dir_path.is_some() => Some(QuickPath),
            "Alt+Return" if target_dir_path.is_some() => Some(QuickProperties),
            "Return" if file_item_path.is_some() || recent_file_path.is_some() => Some(FileOpen),
            "Return" if target_dir_path.is_some() => Some(QuickOpen),
            "Alt+Return" if self.file_action_dir().is_some() => Some(Properties),
            "Control+Z" if !self.undo_stack.is_empty() => Some(Undo),
            "Control+V" if self.can_paste() => Some(Paste),
            "F5" => Some(Refresh),
            "Control+Shift+7" if home => Some(View(ViewMode::MediumIcons)),
            "Control+Shift+8" if home => Some(View(ViewMode::Content)),
            _ => {
                crate::view_shortcut_index(input).map(|index| View(self.shortcut_view_mode(index)))
            }
        };
        match action.or(shortcut) {
            Some(RestoreTrash) => {
                let paths = state
                    .selection
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_vec())
                    .unwrap_or_else(|| {
                        trash_item_path
                            .map(|p| vec![PathBuf::from(p.as_str())])
                            .unwrap_or_default()
                    });
                for p in &paths {
                    let _ = restore_from_trash(p);
                }
                self.multi_selected.clear();
                self.reload_dir();
                self.set_status("Elemento restaurado");
                self.flyout = None;
                self.pending_redraw = true;
                return;
            }
            Some(Expand) => {
                expanded = true;
                submenu = None;
                self.pending_redraw = true;
                self.flyout = Some(FlyoutState {
                    kind: CommandFlyout::FolderContext { expanded, submenu },
                    sub_rect: None,
                    ..state
                });
                return;
            }
            Some(MainExtensionPage(next)) => {
                self.context_menu.main_extension_page = if next {
                    self.context_menu.main_extension_page + 1
                } else {
                    self.context_menu.main_extension_page.saturating_sub(1)
                };
                submenu = None;
                self.pending_redraw = true;
            }
            Some(ExtensionPage(next)) => {
                self.context_menu.extension_page = if next {
                    self.context_menu.extension_page + 1
                } else {
                    self.context_menu.extension_page.saturating_sub(1)
                };
                self.pending_redraw = true;
            }
            Some(Open(_)) | None => {}
            Some(action) => {
                let managing_extensions = matches!(submenu, Some(FolderSubmenu::Extensions))
                    && matches!(action, Customize);
                self.flyout = None;
                if let Some(path) = target_dir_path {
                    self.run_quick_access_action(action, Path::new(path));
                } else {
                    self.run_folder_action(action, true);
                }
                if managing_extensions {
                    self.open_context_settings(true);
                }
                self.pending_redraw = true;
                return;
            }
        }
        style.draw_surface(canvas, main, palette);
        if has_top_bar {
            for (i, &(icon, label, id, _)) in top_actions[..n_top].iter().enumerate() {
                let br = top_rects[i];
                let hov = !inside_child && br.contains(px, py);
                if hov {
                    canvas.fill_rounded_rect(
                        br,
                        4.0,
                        if palette.is_dark {
                            ColorRgba::rgba(255, 255, 255, 22)
                        } else {
                            ColorRgba::rgba(0, 0, 0, 14)
                        },
                    );
                }
                if i + 1 < n_top {
                    canvas.fill_rect(
                        UiRect::new(br.right(), bar_y + 6.0, 1.0, bar_h - 12.0),
                        palette.divider,
                    );
                }
                let fg = if id == 4 && hov {
                    palette.danger
                } else {
                    palette.text_primary
                };
                let ir = UiRect::new(br.x + (br.w - 16.0) * 0.5, bar_y + 7.0, 16.0, 16.0);
                draw_fluent_icon(canvas, icon, ir, fg, palette.accent);
                let lbl_r = UiRect::new(br.x + 2.0, bar_y + 27.0, br.w - 4.0, 16.0);
                canvas.draw_text_system_sans(text, label, lbl_r, fg, 11.0, 15.0, TextAlign::Center);
            }
            canvas.fill_rect(
                UiRect::new(
                    main.x + FOLDER_MENU_PAD + 4.0,
                    bar_y + bar_h + FOLDER_DIVIDER_H * 0.5,
                    main.w - (FOLDER_MENU_PAD + 4.0) * 2.0,
                    1.0,
                ),
                palette.divider,
            );
        }
        self.draw_folder_rows(
            canvas,
            text,
            input,
            palette,
            rows_rect,
            rows,
            row_h,
            style,
            submenu,
            !inside_child,
        );
        if let Some((items, rect)) = child {
            style.draw_surface(canvas, rect, palette);
            self.draw_folder_rows(
                canvas, text, input, palette, rect, items, row_h, style, None, true,
            );
        }
        // When a cascade overlaps this row, crossing its edge must still repaint.
        state.hover_rect = hit.map(|(_, rect)| rect);
        state.kind = if let Some(path) = file_item_path {
            CommandFlyout::FileContext {
                target: Some((path, false)),
                submenu,
            }
        } else if let Some(path) = recent_file_path {
            CommandFlyout::RecentFileContext { path, submenu }
        } else if let Some(path) = trash_item_path {
            CommandFlyout::TrashContext {
                target: Some((path, false)),
                submenu,
            }
        } else if let Some(path) = folder_item_path {
            CommandFlyout::FolderItemContext { path, submenu }
        } else if let Some(path) = quick_path {
            CommandFlyout::QuickAccessContext { path, submenu }
        } else if sidebar_background {
            CommandFlyout::SidebarBackground
        } else if sidebar_home {
            CommandFlyout::SidebarHome
        } else if group_context {
            CommandFlyout::HomeGroupContext { quick_access }
        } else {
            CommandFlyout::FolderContext { expanded, submenu }
        };
        state.main_rect = main;
        state.sub_rect = child.map(|(_, rect)| rect);
        self.flyout = Some(state);
    }

    fn delete_permanently(&mut self, paths: &[PathBuf]) {
        let mut removed = 0usize;
        for p in paths {
            let is_trash_item = p.parent() == Some(self.trash_path.as_path());
            let res = if p.is_dir() && !p.is_symlink() {
                std::fs::remove_dir_all(p)
            } else {
                std::fs::remove_file(p)
            };
            if res.is_ok() {
                removed += 1;
                if is_trash_item {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        let _ = std::fs::remove_file(
                            trash_info_dir().join(format!("{name}.trashinfo")),
                        );
                    }
                }
            }
        }
        if removed > 0 {
            self.set_status("Eliminado permanentemente");
        }
        self.multi_selected.clear();
        self.selection_explicit = false;
        self.reload_dir();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_flyout_overlay(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        win_w: f32,
        win_h: f32,
    ) {
        let Some(mut fstate) = self.flyout.clone() else {
            return;
        };

        if input.key_escape {
            self.flyout = None;
            return;
        }

        if matches!(
            fstate.kind,
            CommandFlyout::FolderContext { .. }
                | CommandFlyout::HomeGroupContext { .. }
                | CommandFlyout::SidebarHome
                | CommandFlyout::SidebarBackground
                | CommandFlyout::QuickAccessContext { .. }
                | CommandFlyout::FolderItemContext { .. }
                | CommandFlyout::FileContext { .. }
                | CommandFlyout::RecentFileContext { .. }
                | CommandFlyout::TrashContext { .. }
        ) {
            self.draw_folder_context(canvas, text, input, palette, fstate, bump, win_w, win_h);
            return;
        }

        let sel_paths = fstate.selection.as_deref().unwrap_or_default();
        let has_udisks = matches!(
            &fstate.kind,
            CommandFlyout::DriveContext {
                dev_idx: Some(_),
                ..
            }
        );
        let (fw, fh) = flyout_intrinsic_size(
            &fstate.kind,
            self.sibling_dirs_len,
            !self.undo_stack.is_empty(),
            has_udisks,
            self.tab().history.len(),
        );
        let mx = fstate.anchor.x.clamp(8.0, (win_w - fw - 8.0).max(8.0));
        let mut my = fstate.anchor.bottom() + 4.0;
        if my + fh > win_h - 8.0 {
            my = (fstate.anchor.y - fh - 4.0).clamp(8.0, (win_h - fh - 8.0).max(8.0));
        }
        let main_r = UiRect::new(mx, my, fw, fh);
        fstate.main_rect = main_r;

        // Compute optional submenu rect before dismissing check
        let sub_r = match &fstate.kind {
            CommandFlyout::Sort { sub_more: true, .. } => {
                let sw = 210.0;
                let sh = 42.0;
                let sx = if main_r.right() + sw + 8.0 <= win_w {
                    main_r.right() - 2.0
                } else {
                    (main_r.x - sw + 2.0).max(8.0)
                };
                let sy = (main_r.y + 126.0).clamp(8.0, (win_h - sh - 8.0).max(8.0));
                Some(UiRect::new(sx, sy, sw, sh))
            }
            CommandFlyout::Sort {
                sub_group: true, ..
            } => {
                let sw = 248.0;
                let sh = 12.0 + 5.0 * 30.0;
                let sx = if main_r.right() + sw + 8.0 <= win_w {
                    main_r.right() - 2.0
                } else {
                    (main_r.x - sw + 2.0).max(8.0)
                };
                let sy = (main_r.y + 236.0).clamp(8.0, (win_h - sh - 8.0).max(8.0));
                Some(UiRect::new(sx, sy, sw, sh))
            }
            CommandFlyout::View { sub_show: true } => {
                let sw = 296.0;
                let sh = 12.0 + 6.0 * 30.0 + 9.0;
                let sx = if main_r.right() + sw + 8.0 <= win_w {
                    main_r.right() - 2.0
                } else {
                    (main_r.x - sw + 2.0).max(8.0)
                };
                let sy = (main_r.y + 286.0).clamp(8.0, (win_h - sh - 8.0).max(8.0));
                Some(UiRect::new(sx, sy, sw, sh))
            }
            _ => None,
        };
        fstate.sub_rect = sub_r;

        // Close on click outside main_rect / sub_rect / anchor
        let px = input.pointer_pos.0;
        let py = input.pointer_pos.1;
        let inside_popup = main_r.contains(px, py)
            || sub_r.is_some_and(|sr| sr.contains(px, py))
            || fstate.anchor.contains(px, py);
        if input.pointer_just_pressed && !inside_popup {
            self.flyout = None;
            return;
        }

        // Suppress unused param warning while letting theme control colors cleanly
        let _ = theme;
        draw_popup_surface(canvas, main_r, palette);

        let mut close_flyout = false;
        let mut next_kind = fstate.kind.clone();
        let pad_x = 6.0;
        let item_w = main_r.w - pad_x * 2.0;
        let mut ry = main_r.y + 6.0;

        match &fstate.kind {
            CommandFlyout::New => {
                if let Some(action) = self.draw_folder_rows(
                    canvas,
                    text,
                    input,
                    palette,
                    main_r,
                    &NEW_ROWS,
                    32.0,
                    FolderMenuStyle::Toolbar,
                    None,
                    true,
                ) {
                    self.run_folder_action(action, false);
                    close_flyout = true;
                }
            }

            CommandFlyout::Sort {
                sub_more,
                sub_group,
            } => {
                let keys = [
                    (SortKey::Name, "Nombre"),
                    (SortKey::Modified, "Fecha de modificación"),
                    (SortKey::Kind, "Tipo"),
                    (SortKey::Size, "Tamaño"),
                ];
                for (k, lbl) in keys {
                    let (hov, clk) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                        None,
                        self.sort_key == k,
                        false,
                        lbl,
                        None,
                        false,
                        true,
                        false,
                    );
                    if hov {
                        next_kind = CommandFlyout::Sort {
                            sub_more: false,
                            sub_group: false,
                        };
                    }
                    if clk {
                        self.sort_key = k;
                        self.apply_sort_settings();
                        close_flyout = true;
                    }
                    ry += 30.0;
                }

                let (hov_more, clk_more) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    None,
                    self.sort_key == SortKey::Created,
                    false,
                    "Más",
                    None,
                    true,
                    true,
                    *sub_more,
                );
                if hov_more || clk_more {
                    next_kind = CommandFlyout::Sort {
                        sub_more: true,
                        sub_group: false,
                    };
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (hov_asc, clk_asc) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    None,
                    self.sort_asc,
                    false,
                    "Ascendente",
                    None,
                    false,
                    true,
                    false,
                );
                if hov_asc {
                    next_kind = CommandFlyout::Sort {
                        sub_more: false,
                        sub_group: false,
                    };
                }
                if clk_asc {
                    self.sort_asc = true;
                    self.apply_sort_settings();
                    close_flyout = true;
                }
                ry += 30.0;

                let (hov_desc, clk_desc) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    None,
                    !self.sort_asc,
                    false,
                    "Descendente",
                    None,
                    false,
                    true,
                    false,
                );
                if hov_desc {
                    next_kind = CommandFlyout::Sort {
                        sub_more: false,
                        sub_group: false,
                    };
                }
                if clk_desc {
                    self.sort_asc = false;
                    self.apply_sort_settings();
                    close_flyout = true;
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (hov_grp, clk_grp) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    None,
                    false,
                    false,
                    "Agrupar por",
                    None,
                    true,
                    true,
                    *sub_group,
                );
                if hov_grp || clk_grp {
                    next_kind = CommandFlyout::Sort {
                        sub_more: false,
                        sub_group: true,
                    };
                }

                // Render active cascading submenu
                if let Some(sr) = sub_r {
                    draw_popup_surface(canvas, sr, palette);
                    let mut sy = sr.y + 6.0;
                    let sw = sr.w - 12.0;
                    if *sub_more {
                        let (_, clk) = draw_menu_item(
                            canvas,
                            text,
                            input,
                            palette,
                            UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                            None,
                            self.sort_key == SortKey::Created,
                            false,
                            "Fecha de creación",
                            None,
                            false,
                            true,
                            false,
                        );
                        if clk {
                            self.sort_key = SortKey::Created;
                            self.apply_sort_settings();
                            close_flyout = true;
                        }
                    } else if *sub_group {
                        let groups = [
                            (GroupBy::None, "(Ninguno)"),
                            (GroupBy::Name, "Nombre"),
                            (GroupBy::Modified, "Fecha de modificación"),
                            (GroupBy::Kind, "Tipo"),
                            (GroupBy::Size, "Tamaño"),
                        ];
                        for (g, lbl) in groups {
                            let (_, clk) = draw_menu_item(
                                canvas,
                                text,
                                input,
                                palette,
                                UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                                None,
                                self.group_by == g,
                                false,
                                lbl,
                                None,
                                false,
                                true,
                                false,
                            );
                            if clk {
                                self.set_group_by(g);
                                close_flyout = true;
                            }
                            sy += 30.0;
                        }
                    }
                }
            }

            CommandFlyout::View { sub_show } => {
                let modes = [
                    (
                        ViewMode::ExtraLargeIcons,
                        FluentIcon::ViewGrid,
                        "Iconos muy grandes",
                    ),
                    (ViewMode::LargeIcons, FluentIcon::ViewGrid, "Iconos grandes"),
                    (
                        ViewMode::MediumIcons,
                        FluentIcon::ViewGrid,
                        "Iconos medianos",
                    ),
                    (
                        ViewMode::SmallIcons,
                        FluentIcon::ViewGrid,
                        "Iconos pequeños",
                    ),
                    (ViewMode::List, FluentIcon::ViewList, "Lista"),
                    (ViewMode::Details, FluentIcon::ViewDetails, "Detalles"),
                    (ViewMode::Tiles, FluentIcon::ViewTiles, "Mosaicos"),
                    (ViewMode::Content, FluentIcon::ViewContent, "Contenido"),
                ];
                for (vm, ic, lbl) in modes {
                    let (hov, clk) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                        Some(ic),
                        self.view_mode == vm,
                        false,
                        lbl,
                        None,
                        false,
                        true,
                        false,
                    );
                    if hov {
                        next_kind = CommandFlyout::View { sub_show: false };
                    }
                    if clk {
                        self.set_view_mode(vm);
                        close_flyout = true;
                    }
                    ry += 30.0;
                }

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (hov_c, clk_c) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::CompactView),
                    false,
                    self.options.compact_view,
                    "Vista compacta",
                    None,
                    false,
                    true,
                    false,
                );
                if hov_c {
                    next_kind = CommandFlyout::View { sub_show: false };
                }
                if clk_c {
                    self.options.compact_view = !self.options.compact_view;
                    close_flyout = true;
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (hov_sh, clk_sh) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    None,
                    false,
                    false,
                    "Mostrar",
                    None,
                    true,
                    true,
                    *sub_show,
                );
                if hov_sh || clk_sh {
                    next_kind = CommandFlyout::View { sub_show: true };
                }

                if let Some(sr) = sub_r {
                    draw_popup_surface(canvas, sr, palette);
                    let mut sy = sr.y + 6.0;
                    let sw = sr.w - 12.0;

                    let (_, c_nav) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::ShowNavPane),
                        false,
                        self.options.show_nav_pane,
                        "Panel de navegación",
                        None,
                        false,
                        true,
                        false,
                    );
                    if c_nav {
                        self.options.show_nav_pane = !self.options.show_nav_pane;
                        close_flyout = true;
                    }
                    sy += 30.0;

                    let (_, c_det) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::DetailsPane),
                        false,
                        self.right_pane == RightPaneMode::Details,
                        "Panel de detalles",
                        Some("Alt+Mayús+P"),
                        false,
                        true,
                        false,
                    );
                    if c_det {
                        self.right_pane = if self.right_pane == RightPaneMode::Details {
                            RightPaneMode::None
                        } else {
                            RightPaneMode::Details
                        };
                        close_flyout = true;
                    }
                    sy += 30.0;

                    let (_, c_prev) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::PreviewPane),
                        false,
                        self.right_pane == RightPaneMode::Preview,
                        "Panel de vista previa",
                        Some("Alt+P"),
                        false,
                        true,
                        false,
                    );
                    if c_prev {
                        self.right_pane = if self.right_pane == RightPaneMode::Preview {
                            RightPaneMode::None
                        } else {
                            RightPaneMode::Preview
                        };
                        close_flyout = true;
                    }
                    sy += 30.0;

                    canvas.fill_rect(
                        UiRect::new(sr.x + 12.0, sy + 4.0, sr.w - 24.0, 1.0),
                        palette.divider,
                    );
                    sy += 9.0;

                    let (_, c_chk) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::CheckBoxes),
                        false,
                        self.options.show_checkboxes,
                        "Casillas de elementos",
                        None,
                        false,
                        true,
                        false,
                    );
                    if c_chk {
                        self.options.show_checkboxes = !self.options.show_checkboxes;
                        close_flyout = true;
                    }
                    sy += 30.0;

                    let (_, c_ext) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::Extensions),
                        false,
                        self.options.show_extensions,
                        "Extensiones de archivo",
                        None,
                        false,
                        true,
                        false,
                    );
                    if c_ext {
                        self.options.show_extensions = !self.options.show_extensions;
                        close_flyout = true;
                    }
                    sy += 30.0;
                    let (_, hidden) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(sr.x + 6.0, sy, sw, 30.0),
                        Some(FluentIcon::HiddenItems),
                        false,
                        self.show_hidden,
                        "Elementos ocultos",
                        None,
                        false,
                        true,
                        false,
                    );
                    if hidden {
                        self.toggle_hidden_files();
                        close_flyout = true;
                    }
                }
            }

            CommandFlyout::Filter => {
                for filter in FileTypeFilter::ALL {
                    let (_, clicked) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                        None,
                        self.home_filter == filter,
                        false,
                        filter.label(),
                        None,
                        false,
                        true,
                        false,
                    );
                    if clicked {
                        self.home_filter = filter;
                        self.tab_mut().scroll_offset = 0;
                        close_flyout = true;
                    }
                    ry += 30.0;
                }
            }

            CommandFlyout::More => {
                if !self.undo_stack.is_empty() {
                    let (_, cu) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                        Some(FluentIcon::Undo),
                        false,
                        false,
                        "Deshacer",
                        Some("Ctrl+Z"),
                        false,
                        true,
                        false,
                    );
                    if cu {
                        self.undo_last();
                        close_flyout = true;
                    }
                    ry += 30.0;
                    canvas.fill_rect(
                        UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                        palette.divider,
                    );
                    ry += 9.0;
                }

                let (_, c_all) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::SelectAll),
                    false,
                    false,
                    "Seleccionar todo",
                    Some("Ctrl+A"),
                    false,
                    true,
                    false,
                );
                if c_all {
                    self.select_all_visible();
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c_none) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::SelectNone),
                    false,
                    false,
                    "No seleccionar nada",
                    None,
                    false,
                    true,
                    false,
                );
                if c_none {
                    self.multi_selected.clear();
                    self.selection_explicit = false;
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c_inv) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::InvertSelection),
                    false,
                    false,
                    "Invertir selección",
                    None,
                    false,
                    true,
                    false,
                );
                if c_inv {
                    self.invert_selection_visible();
                    close_flyout = true;
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (_, c_split) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::ShowNavPane),
                    false,
                    self.split_view,
                    "Vista dividida",
                    Some("F3"),
                    false,
                    true,
                    false,
                );
                if c_split {
                    self.toggle_split_view();
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c_term) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::Terminal),
                    false,
                    false,
                    "Abrir terminal aquí",
                    None,
                    false,
                    true,
                    false,
                );
                if c_term {
                    let cwd = self.tab().cwd.clone();
                    spawn_terminal_in(cwd);
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c_bulk) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::Rename),
                    false,
                    false,
                    "Renombrado masivo...",
                    None,
                    false,
                    sel_paths.len() >= 2 && !self.in_trash(),
                    false,
                );
                if c_bulk {
                    self.modal = ActiveModal::BulkRename(crate::extras::BulkRenameModal {
                        targets: sel_paths.to_vec(),
                        find_text: InlineStr::new(),
                        replace_text: InlineStr::new(),
                        active_field: 0,
                    });
                    close_flyout = true;
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let prop_path = sel_paths
                    .first()
                    .cloned()
                    .or_else(|| self.tab().location.as_dir_path().map(Path::to_path_buf));
                let (_, c_prop) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::PropertiesWrench),
                    false,
                    false,
                    "Propiedades",
                    Some("Alt+Intro"),
                    false,
                    prop_path.is_some(),
                    false,
                );
                if c_prop {
                    if let Some(p) = prop_path {
                        self.request_properties(&p);
                    }
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c_opt) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::OptionsGear),
                    false,
                    false,
                    "Opciones",
                    None,
                    false,
                    true,
                    false,
                );
                if c_opt {
                    self.open_folder_options();
                    close_flyout = true;
                }
            }

            CommandFlyout::History => {
                let hist_len = self.tab().history.len();
                let start = hist_len.saturating_sub(10);
                let cur_idx = self.tab().history_idx;
                let mut jump_to = None;
                for i in (start..hist_len).rev() {
                    let lbl = CycleArena::alloc_str(bump, self.tab().history[i].title());
                    let (_, clk) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                        Some(FluentIcon::RecentClock),
                        false,
                        i == cur_idx,
                        lbl,
                        None,
                        false,
                        true,
                        false,
                    );
                    if clk {
                        jump_to = Some(i);
                        close_flyout = true;
                    }
                    ry += 30.0;
                }
                if let Some(idx) = jump_to {
                    if let Some(loc) = self.tab().history.get(idx).cloned() {
                        self.tab_mut().history_idx = idx;
                        self.tab_mut().apply_location_direct(loc);
                        self.multi_selected.clear();
                        self.selection_explicit = false;
                        self.reload_dir();
                    }
                }
            }

            CommandFlyout::BreadcrumbSiblings { parent_dir } => {
                if self.sibling_dirs_len == 0 {
                    draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 28.0),
                        None,
                        false,
                        false,
                        "(Sin subcarpetas)",
                        None,
                        false,
                        false,
                        false,
                    );
                } else {
                    let parent_owned = parent_dir.clone();
                    let mut chosen: Option<PathBuf> = None;
                    for sibling in &self.sibling_dirs[..self.sibling_dirs_len] {
                        let name = CycleArena::alloc_str(bump, sibling.as_str());
                        let (_, clk) = draw_menu_item(
                            canvas,
                            text,
                            input,
                            palette,
                            UiRect::new(main_r.x + pad_x, ry, item_w, 28.0),
                            None,
                            false,
                            false,
                            name,
                            None,
                            false,
                            true,
                            false,
                        );
                        if clk {
                            chosen = Some(parent_owned.join(sibling.as_str()));
                            close_flyout = true;
                        }
                        ry += 28.0;
                    }
                    if let Some(target) = chosen {
                        self.navigate_to(&target);
                    }
                }
            }

            CommandFlyout::FolderContext { .. }
            | CommandFlyout::HomeGroupContext { .. }
            | CommandFlyout::SidebarHome
            | CommandFlyout::SidebarBackground
            | CommandFlyout::QuickAccessContext { .. }
            | CommandFlyout::FolderItemContext { .. }
            | CommandFlyout::FileContext { .. }
            | CommandFlyout::RecentFileContext { .. }
            | CommandFlyout::TrashContext { .. } => {
                unreachable!()
            }

            CommandFlyout::SidebarBookmark { path, label } => {
                let bm_path = path.clone();
                let bm_label = *label;

                let (_, c1) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::ChevronRight),
                    false,
                    false,
                    "Abrir",
                    None,
                    false,
                    true,
                    false,
                );
                if c1 {
                    self.navigate_to(&bm_path);
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c2) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::Plus),
                    false,
                    false,
                    "Abrir en nueva pestaña",
                    None,
                    false,
                    true,
                    false,
                );
                if c2 {
                    self.open_new_tab(bm_path.clone());
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c3) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::Rename),
                    false,
                    false,
                    "Renombrar marcador...",
                    None,
                    false,
                    true,
                    false,
                );
                if c3 {
                    self.modal = ActiveModal::RenameBookmark {
                        path: bm_path.clone(),
                        input: bm_label,
                    };
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c4) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::ChevronUp),
                    false,
                    false,
                    "Subir en Acceso rápido",
                    None,
                    false,
                    true,
                    false,
                );
                if c4 {
                    if move_gtk_bookmark(&self.bookmarks, &bm_path, -1).is_ok() {
                        load_places_and_bookmarks_for(
                            &self.home_path,
                            &self.trash_path,
                            &mut self.bookmarks,
                        );
                    }
                    close_flyout = true;
                }
                ry += 30.0;

                let (_, c5) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::ChevronDown),
                    false,
                    false,
                    "Bajar en Acceso rápido",
                    None,
                    false,
                    true,
                    false,
                );
                if c5 {
                    if move_gtk_bookmark(&self.bookmarks, &bm_path, 1).is_ok() {
                        load_places_and_bookmarks_for(
                            &self.home_path,
                            &self.trash_path,
                            &mut self.bookmarks,
                        );
                    }
                    close_flyout = true;
                }
                ry += 30.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (_, c6) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 30.0),
                    Some(FluentIcon::CloseX),
                    false,
                    false,
                    "Desanclar de Acceso rápido",
                    None,
                    false,
                    true,
                    false,
                );
                if c6 {
                    if remove_gtk_bookmark(&bm_path).is_ok() {
                        load_places_and_bookmarks_for(
                            &self.home_path,
                            &self.trash_path,
                            &mut self.bookmarks,
                        );
                        self.set_status("Marcador quitado");
                    }
                    close_flyout = true;
                }
            }

            CommandFlyout::DriveContext {
                mount_point,
                dev_idx,
            } => {
                let mp = mount_point.clone();
                let ud_idx = *dev_idx;
                let has_mp = !mp.as_os_str().is_empty();

                let bar_w = item_w;
                let bar_h = 50.0;
                let half_w = (bar_w * 0.5).round();
                let top_btns = [
                    (
                        UiRect::new(main_r.x + pad_x, ry, half_w, bar_h),
                        FluentIcon::Copy,
                        "Copiar",
                        has_mp,
                        0u8,
                    ),
                    (
                        UiRect::new(main_r.x + pad_x + half_w, ry, bar_w - half_w, bar_h),
                        FluentIcon::Rename,
                        "Cambiar nombre",
                        false,
                        1u8,
                    ),
                ];
                for (i, &(br, icon, label, enabled, id)) in top_btns.iter().enumerate() {
                    let hov = enabled && br.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hov {
                        canvas.fill_rounded_rect(br, 4.0, palette.row_hover_bg);
                    }
                    if i == 0 {
                        canvas.fill_rect(
                            UiRect::new(br.right(), ry + 6.0, 1.0, bar_h - 12.0),
                            palette.divider,
                        );
                    }
                    let fg = if enabled {
                        palette.text_primary
                    } else {
                        palette.text_disabled
                    };
                    draw_fluent_icon(
                        canvas,
                        icon,
                        UiRect::new(br.x + (br.w - 16.0) * 0.5, ry + 7.0, 16.0, 16.0),
                        fg,
                        palette.accent,
                    );
                    canvas.draw_text_system_sans(
                        text,
                        label,
                        UiRect::new(br.x + 2.0, ry + 27.0, br.w - 4.0, 16.0),
                        fg,
                        11.0,
                        15.0,
                        TextAlign::Center,
                    );
                    if hov && input.pointer_just_released && id == 0 {
                        self.set_file_clipboard(crate::model::ClipboardOp::Copy(vec![mp.clone()]));
                        self.set_status("Elementos copiados al portapapeles");
                        close_flyout = true;
                    }
                }
                ry += bar_h;
                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 8.0;

                let (_, c1) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::Folder),
                    false,
                    false,
                    "Abrir",
                    Some("Intro"),
                    false,
                    has_mp,
                    false,
                );
                if c1 {
                    self.navigate_to(&mp);
                    close_flyout = true;
                }
                ry += 32.0;

                let (_, c2) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::Plus),
                    false,
                    false,
                    "Abrir en nueva pestaña",
                    None,
                    false,
                    has_mp,
                    false,
                );
                if c2 {
                    self.open_new_tab(mp.clone());
                    close_flyout = true;
                }
                ry += 32.0;

                let (_, c_win) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::WindowRestore),
                    false,
                    false,
                    "Abrir en nueva ventana",
                    None,
                    false,
                    has_mp,
                    false,
                );
                if c_win {
                    let _ = core_ui::applet_command("rx-fm")
                        .arg(&mp)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                    close_flyout = true;
                }
                ry += 32.0;

                if let Some(didx) = ud_idx {
                    let (_, c3) = draw_menu_item(
                        canvas,
                        text,
                        input,
                        palette,
                        UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                        Some(FluentIcon::Up),
                        false,
                        false,
                        "Expulsar / Desmontar",
                        None,
                        false,
                        true,
                        false,
                    );
                    if c3 {
                        let dev_opt = self.devices.iter().nth(didx).map(|(_, d)| *d);
                        if let Some(dev) = dev_opt {
                            match unmount_udisks2(&dev) {
                                Ok(()) => {
                                    if self.live_system {
                                        query_udisks2_devices(&mut self.devices);
                                    }
                                    self.refresh_system_views();
                                    self.set_status("Unidad desmontada");
                                }
                                Err(e) => self.set_status(&e),
                            }
                        }
                        close_flyout = true;
                    }
                    ry += 32.0;
                }

                let (_, c_qa) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::Pushpin),
                    false,
                    false,
                    "Anclar a Acceso rápido",
                    None,
                    false,
                    has_mp,
                    false,
                );
                if c_qa {
                    if self.live_system {
                        if let Err(err) = add_gtk_bookmark(&mp, usize::MAX) {
                            self.set_status(&err);
                        } else {
                            load_places_and_bookmarks_for(
                                &self.home_path,
                                &self.trash_path,
                                &mut self.bookmarks,
                            );
                            self.set_status("Anclado a Acceso rápido");
                        }
                    }
                    close_flyout = true;
                }
                ry += 32.0;

                let is_pinned =
                    self.live_system && has_mp && crate::context_menu::is_pinned_to_start(&mp);
                let (_, c_start) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::Pushpin),
                    false,
                    false,
                    if is_pinned {
                        "Desanclar de Inicio"
                    } else {
                        "Anclar a Inicio"
                    },
                    None,
                    false,
                    has_mp,
                    false,
                );
                if c_start {
                    if self.live_system {
                        match crate::context_menu::toggle_pin_to_start(&mp) {
                            Ok(true) => self.set_status("Anclado a Inicio"),
                            Ok(false) => self.set_status("Desanclado de Inicio"),
                            Err(err) => self.set_status(&err),
                        }
                    }
                    close_flyout = true;
                }
                ry += 32.0;

                let (_, c4) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::PropertiesWrench),
                    false,
                    false,
                    "Propiedades",
                    Some("Alt+Intro"),
                    false,
                    has_mp,
                    false,
                );
                if c4 {
                    self.request_properties(&mp);
                    close_flyout = true;
                }
                ry += 32.0;

                canvas.fill_rect(
                    UiRect::new(main_r.x + 12.0, ry + 4.0, main_r.w - 24.0, 1.0),
                    palette.divider,
                );
                ry += 9.0;

                let (_, c_cust) = draw_menu_item(
                    canvas,
                    text,
                    input,
                    palette,
                    UiRect::new(main_r.x + pad_x, ry, item_w, 32.0),
                    Some(FluentIcon::OptionsGear),
                    false,
                    false,
                    "Personalizar menú",
                    None,
                    false,
                    true,
                    false,
                );
                if c_cust {
                    self.open_context_settings(false);
                    close_flyout = true;
                }
            }

            CommandFlyout::AddressBarContext => {
                let has_history = self.tab().history.len() > 1;
                let labels = [
                    ("Copiar dirección", true),
                    ("Copiar dirección como texto", true),
                    ("Editar dirección", true),
                    ("Eliminar historial", has_history),
                ];
                let colors = palette_menu_colors(palette);
                for (idx, &(label, enabled)) in labels.iter().enumerate() {
                    let row_r = UiRect::new(main_r.x + pad_x, ry, item_w, 32.0);
                    let hovered =
                        enabled && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    draw_fluent_menu_row(
                        canvas,
                        text,
                        row_r,
                        FluentMenuRow {
                            label,
                            icon: None,
                            icon_tint: None,
                            hint: None,
                            has_submenu: false,
                            marker_column: false,
                            icon_column: false,
                            radio: false,
                            checked: false,
                            enabled,
                            hovered,
                            compact: false,
                            label_size: 13.0,
                            line_height: 17.0,
                        },
                        colors,
                    );
                    if hovered && input.pointer_just_released {
                        match idx {
                            0 | 1 => {
                                // Allocate the clipboard payload only on activation, never while
                                // repainting the open menu.
                                let address = self
                                    .tab()
                                    .location
                                    .as_dir_path()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| self.tab().location.title().to_string());
                                copy_text_wl(address);
                                self.set_status(if idx == 0 {
                                    "Dirección copiada"
                                } else {
                                    "Dirección copiada como texto"
                                });
                            }
                            2 => {
                                let cwd_alloc = core_arena::CycleArena::alloc_str(
                                    bump,
                                    &self.tab().cwd.to_string_lossy(),
                                );
                                self.location.activate_with_cwd(cwd_alloc);
                            }
                            3 => {
                                let cur = self.tab().location.clone();
                                let tab = self.tab_mut();
                                tab.history.clear();
                                tab.history.push(cur);
                                tab.history_idx = 0;
                                self.set_status("Historial borrado");
                            }
                            _ => {}
                        }
                        close_flyout = true;
                    }
                    ry += 32.0;
                }
            }
        }

        if close_flyout {
            self.flyout = None;
            self.schedule_redraw();
        } else if let Some(ref mut cur) = self.flyout {
            cur.kind = next_kind;
            cur.main_rect = fstate.main_rect;
            cur.sub_rect = fstate.sub_rect;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_modal_overlay(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        win_w: f32,
        win_h: f32,
    ) {
        // Always render background operation toast if active
        self.draw_bg_op_toast(canvas, text, input, palette, bump, win_w, win_h);

        if matches!(self.modal, ActiveModal::None) {
            return;
        }

        // Scrim backdrop
        canvas.fill_rect(
            UiRect::new(0.0, 0.0, win_w, win_h),
            ColorRgba::rgba(0, 0, 0, if palette.is_dark { 145 } else { 96 }),
        );

        let mut next_modal: Option<ActiveModal> = None;
        let mut close_modal = false;

        match self.modal.clone() {
            ActiveModal::None => {}

            ActiveModal::Share(paths) => {
                let mw = 440.0_f32.min(win_w - 32.0);
                let mh = 340.0_f32.min(win_h - 32.0);
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);

                canvas.draw_text_aligned(
                    text,
                    "Compartir",
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 72.0, 24.0),
                    palette.text_primary,
                    16.0,
                    22.0,
                    TextAlign::Left,
                );
                let x_r = UiRect::new(mr.right() - 40.0, mr.y + 12.0, 28.0, 28.0);
                let x_hov = x_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if x_hov {
                    canvas.fill_rounded_rect(x_r, 5.0, palette.row_hover_bg);
                }
                draw_fluent_icon(
                    canvas,
                    FluentIcon::CloseX,
                    UiRect::new(x_r.x + 7.0, x_r.y + 7.0, 14.0, 14.0),
                    palette.text_primary,
                    palette.accent,
                );
                if x_hov && input.pointer_just_released || input.key_escape {
                    close_modal = true;
                }

                // Target summary card
                let card_r = UiRect::new(mr.x + 20.0, mr.y + 54.0, mw - 40.0, 68.0);
                RectWidget::rounded_bordered(card_r, palette.card_bg, palette.card_border, 8.0)
                    .draw(canvas, theme);

                if let Some(first) = paths.first() {
                    let is_dir = first.is_dir();
                    let fname = first
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Elemento");
                    let icon_name = crate::fs_ops::icon_name_for_entry(fname, is_dir);
                    self.draw_entry_icon(
                        canvas,
                        icon_name,
                        is_dir,
                        UiRect::new(card_r.x + 14.0, card_r.y + 14.0, 40.0, 40.0),
                        theme,
                    );
                    let title = if paths.len() == 1 {
                        CycleArena::alloc_str(bump, fname)
                    } else {
                        CycleArena::alloc_str(
                            bump,
                            InlineStr::<48>::from_str_truncate(&format!(
                                "{} elementos seleccionados",
                                paths.len()
                            ))
                            .as_str(),
                        )
                    };
                    canvas.draw_text_aligned(
                        text,
                        title,
                        UiRect::new(card_r.x + 66.0, card_r.y + 14.0, card_r.w - 80.0, 20.0),
                        palette.text_primary,
                        13.5,
                        18.0,
                        TextAlign::Left,
                    );
                    let sz_txt = if paths.len() == 1 {
                        let meta_sz = std::fs::metadata(first).map(|m| m.len()).unwrap_or(0);
                        format_size_human(meta_sz, bump)
                    } else {
                        "Varios archivos"
                    };
                    canvas.draw_text_aligned(
                        text,
                        sz_txt,
                        UiRect::new(card_r.x + 66.0, card_r.y + 36.0, card_r.w - 80.0, 18.0),
                        palette.text_secondary,
                        12.0,
                        16.0,
                        TextAlign::Left,
                    );
                }

                // Action tiles
                canvas.draw_text_aligned(
                    text,
                    "Compartir con",
                    UiRect::new(mr.x + 20.0, mr.y + 136.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );

                let actions = [
                    (FluentIcon::LinkArrow, "Copiar vínculo file://", 0u8),
                    (FluentIcon::Copy, "Copiar ruta completa", 1),
                    (FluentIcon::Share, "Enviar por correo", 2),
                    (FluentIcon::NewCirclePlus, "Comprimir en ZIP aquí", 3),
                ];
                let mut ay = mr.y + 162.0;
                for (ic, lbl, act_id) in actions {
                    let ar = UiRect::new(mr.x + 20.0, ay, mw - 40.0, 36.0);
                    let hov = ar.contains(input.pointer_pos.0, input.pointer_pos.1);
                    RectWidget::rounded_bordered(
                        ar,
                        if hov {
                            palette.row_hover_bg
                        } else {
                            palette.card_bg
                        },
                        if hov {
                            palette.accent
                        } else {
                            palette.border_subtle
                        },
                        6.0,
                    )
                    .draw(canvas, theme);
                    draw_fluent_icon(
                        canvas,
                        ic,
                        UiRect::new(ar.x + 12.0, ar.y + 10.0, 16.0, 16.0),
                        palette.accent,
                        palette.accent,
                    );
                    canvas.draw_text_aligned(
                        text,
                        lbl,
                        UiRect::new(ar.x + 38.0, ar.y + 8.0, ar.w - 50.0, 20.0),
                        palette.text_primary,
                        12.5,
                        18.0,
                        TextAlign::Left,
                    );
                    if hov && input.pointer_just_released {
                        match act_id {
                            0 => {
                                if let Some(first) = paths.first() {
                                    let uri = format!(
                                        "file://{}",
                                        percent_encode_path(&first.to_string_lossy())
                                    );
                                    copy_text_wl(uri);
                                    self.set_status("Vínculo copiado al portapapeles");
                                }
                            }
                            1 => {
                                if let Some(first) = paths.first() {
                                    copy_text_wl(first.to_string_lossy().into_owned());
                                    self.set_status("Ruta copiada al portapapeles");
                                }
                            }
                            2 => {
                                if let Some(first) = paths.first() {
                                    let fname = first
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("archivo");
                                    let mailto = format!(
                                        "mailto:?subject={}&body={}",
                                        percent_encode_path(fname),
                                        percent_encode_path(&first.to_string_lossy())
                                    );
                                    let _ = Command::new("xdg-open")
                                        .arg(mailto)
                                        .stdin(Stdio::null())
                                        .stdout(Stdio::null())
                                        .stderr(Stdio::null())
                                        .spawn();
                                }
                            }
                            3 => {
                                let cwd = self.tab().cwd.clone();
                                if let Ok(zip_p) = create_unique_zip(&cwd, &paths) {
                                    self.undo_stack.push(UndoAction::Create(zip_p));
                                    self.reload_dir();
                                    self.set_status("Paquete ZIP listo");
                                }
                            }
                            _ => {}
                        }
                        close_modal = true;
                    }
                    ay += 41.0;
                }
            }

            ActiveModal::Properties(props) => {
                let mw = 460.0_f32.min(win_w - 32.0);
                let mh = 390.0_f32.min(win_h - 32.0);
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);

                let icon_name =
                    crate::fs_ops::icon_name_for_entry(props.name.as_str(), props.is_dir);
                self.draw_entry_icon(
                    canvas,
                    icon_name,
                    props.is_dir,
                    UiRect::new(mr.x + 20.0, mr.y + 18.0, 36.0, 36.0),
                    theme,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, props.name.as_str()),
                    UiRect::new(mr.x + 68.0, mr.y + 18.0, mw - 92.0, 22.0),
                    palette.text_primary,
                    15.0,
                    20.0,
                    TextAlign::Left,
                );
                let kind_lbl = CycleArena::alloc_str(
                    bump,
                    type_label_for_entry(props.name.as_str(), props.is_dir, bump),
                );
                canvas.draw_text_aligned(
                    text,
                    kind_lbl,
                    UiRect::new(mr.x + 68.0, mr.y + 40.0, mw - 92.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                canvas.fill_rect(
                    UiRect::new(mr.x + 20.0, mr.y + 68.0, mw - 40.0, 1.0),
                    palette.divider,
                );

                let sz_str = format_size_human(props.size_bytes, bump);
                let mod_str = format_date_win11(props.modified_secs, bump);
                let cre_str = format_date_win11(props.created_secs, bump);
                let perm_str = CycleArena::alloc_str(
                    bump,
                    InlineStr::<32>::from_str_truncate(&format!(
                        "{} ({:04o})",
                        props.perms_str.as_str(),
                        props.octal_mode
                    ))
                    .as_str(),
                );
                let cnt_str = props.child_count.map(|c| {
                    CycleArena::alloc_str(
                        bump,
                        InlineStr::<32>::from_str_truncate(&format!("{c} elementos")).as_str(),
                    )
                });

                let mut rows: [(&str, &str); 7] = [
                    (
                        "Ubicación:",
                        CycleArena::alloc_str(bump, props.path.as_str()),
                    ),
                    ("Tipo:", kind_lbl),
                    ("Tamaño:", sz_str),
                    ("Modificado:", mod_str),
                    ("Creado:", cre_str),
                    ("Permisos:", perm_str),
                    ("Contenido:", cnt_str.unwrap_or("—")),
                ];
                if cnt_str.is_none() {
                    rows[6] = ("", "");
                }

                let mut py = mr.y + 84.0;
                for (k, v) in rows {
                    if k.is_empty() {
                        continue;
                    }
                    canvas.draw_text_aligned(
                        text,
                        k,
                        UiRect::new(mr.x + 20.0, py, 108.0, 20.0),
                        palette.text_secondary,
                        12.0,
                        16.0,
                        TextAlign::Left,
                    );
                    canvas.draw_text_aligned(
                        text,
                        v,
                        UiRect::new(mr.x + 132.0, py, mw - 152.0, 20.0),
                        palette.text_primary,
                        12.0,
                        16.0,
                        TextAlign::Left,
                    );
                    py += 30.0;
                }

                let btn_r = UiRect::new(mr.right() - 108.0, mr.bottom() - 46.0, 88.0, 30.0);
                if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    btn_r,
                    "Aceptar",
                    ButtonVariant::Accent,
                ) || input.key_escape
                    || input.key_enter
                {
                    close_modal = true;
                }
            }

            ActiveModal::Options => {
                let mw = 420.0_f32.min(win_w - 32.0);
                let mh = 368.0_f32.min(win_h - 32.0);
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);
                canvas.draw_text_aligned(
                    text,
                    "Opciones de carpeta",
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 40.0, 24.0),
                    palette.text_primary,
                    15.5,
                    20.0,
                    TextAlign::Left,
                );

                let items = [
                    (
                        0u8,
                        "Abrir Explorador en Inicio",
                        self.options.open_home_on_startup,
                    ),
                    (
                        1,
                        "Mostrar siempre carpetas antes que archivos",
                        self.options.dirs_first,
                    ),
                    (
                        2,
                        "Un solo clic para abrir elementos",
                        self.options.single_click_open,
                    ),
                    (
                        3,
                        "Mostrar extensiones de nombre de archivo",
                        self.options.show_extensions,
                    ),
                    (4, "Usar vista compacta", self.options.compact_view),
                    (
                        5,
                        "Usar casillas de verificación para seleccionar",
                        self.options.show_checkboxes,
                    ),
                    (6, "Mostrar archivos y carpetas ocultos", self.show_hidden),
                    (7, "Mostrar Panel de navegación", self.options.show_nav_pane),
                ];

                let mut oy = mr.y + 54.0;
                for (id, lbl, checked) in items {
                    let row_r = UiRect::new(mr.x + 16.0, oy, mw - 32.0, 30.0);
                    let hov = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hov {
                        canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                    }
                    let box_r = UiRect::new(row_r.x + 8.0, row_r.y + 7.0, 16.0, 16.0);
                    RectWidget::rounded_bordered(
                        box_r,
                        if checked {
                            palette.accent
                        } else {
                            palette.card_bg
                        },
                        if checked {
                            palette.accent
                        } else {
                            palette.border_subtle
                        },
                        3.5,
                    )
                    .draw(canvas, theme);
                    if checked {
                        draw_fluent_icon(
                            canvas,
                            FluentIcon::Checkmark,
                            UiRect::new(box_r.x + 2.0, box_r.y + 2.0, 12.0, 12.0),
                            palette.text_on_accent,
                            palette.text_on_accent,
                        );
                    }
                    canvas.draw_text_aligned(
                        text,
                        lbl,
                        UiRect::new(box_r.right() + 10.0, row_r.y + 5.0, row_r.w - 42.0, 20.0),
                        palette.text_primary,
                        12.5,
                        17.0,
                        TextAlign::Left,
                    );
                    if hov && input.pointer_just_released {
                        match id {
                            0 => {
                                self.options.open_home_on_startup =
                                    !self.options.open_home_on_startup
                            }
                            1 => {
                                self.options.dirs_first = !self.options.dirs_first;
                                self.apply_sort_settings();
                            }
                            2 => self.options.single_click_open = !self.options.single_click_open,
                            3 => self.options.show_extensions = !self.options.show_extensions,
                            4 => self.options.compact_view = !self.options.compact_view,
                            5 => self.options.show_checkboxes = !self.options.show_checkboxes,
                            6 => self.toggle_hidden_files(),
                            7 => self.options.show_nav_pane = !self.options.show_nav_pane,
                            _ => {}
                        }
                    }
                    oy += 31.0;
                }

                let customize = UiRect::new(mr.x + 16.0, mr.bottom() - 44.0, 190.0, 30.0);
                if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    customize,
                    "Personalizar menú",
                    ButtonVariant::Normal,
                ) {
                    self.open_context_settings(false);
                    close_modal = true;
                }
                let btn_r = UiRect::new(mr.right() - 108.0, mr.bottom() - 44.0, 88.0, 30.0);
                if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    btn_r,
                    "Cerrar",
                    ButtonVariant::Accent,
                ) || input.key_escape
                    || input.key_enter
                {
                    close_modal = true;
                }
            }

            ActiveModal::ConfirmPermDelete {
                paths,
                mut focused_btn,
                single_is_dir,
                single_size_bytes,
            } => {
                if input.key_left {
                    focused_btn = 0;
                }
                if input.key_right {
                    focused_btn = 1;
                }
                if input.key_tab {
                    focused_btn = 1 - (focused_btn % 2);
                }

                let mw = 460.0_f32.min(win_w - 32.0);
                let mh = 216.0;
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);

                let title = if paths.len() == 1 {
                    if single_is_dir {
                        "Eliminar carpeta"
                    } else {
                        "Eliminar archivo"
                    }
                } else {
                    "Eliminar varios elementos"
                };
                canvas.draw_text_aligned(
                    text,
                    title,
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 72.0, 24.0),
                    palette.text_primary,
                    15.5,
                    20.0,
                    TextAlign::Left,
                );

                let x_r = UiRect::new(mr.right() - 40.0, mr.y + 12.0, 28.0, 28.0);
                let x_hov = x_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if x_hov {
                    canvas.fill_rounded_rect(x_r, 5.0, palette.row_hover_bg);
                }
                draw_fluent_icon(
                    canvas,
                    FluentIcon::CloseX,
                    UiRect::new(x_r.x + 7.0, x_r.y + 7.0, 14.0, 14.0),
                    palette.text_primary,
                    palette.accent,
                );
                let x_clicked = x_hov && input.pointer_just_released;

                let danger_text = if palette.is_dark {
                    ColorRgba::rgb(0xFF, 0x6B, 0x6B)
                } else {
                    palette.danger
                };
                let mut multi_target = InlineStr::<48>::new();
                let target_phrase = if paths.len() == 1 {
                    if single_is_dir {
                        " esta carpeta "
                    } else {
                        " este archivo "
                    }
                } else {
                    let _ = write!(&mut multi_target, " estos {} elementos ", paths.len());
                    CycleArena::alloc_str(bump, multi_target.as_str())
                };
                let spans = [
                    ("¿Está seguro de que desea ", palette.text_primary, false),
                    ("eliminar", danger_text, true),
                    (target_phrase, palette.text_primary, false),
                    ("de forma permanente", danger_text, true),
                    ("?", palette.text_primary, false),
                ];
                draw_colored_wrapped_spans(
                    canvas,
                    text,
                    UiRect::new(mr.x + 20.0, mr.y + 52.0, mw - 40.0, 44.0),
                    13.0,
                    19.0,
                    &spans,
                );

                let card_r = UiRect::new(mr.x + 20.0, mr.y + 102.0, mw - 40.0, 48.0);
                RectWidget::rounded_bordered(card_r, palette.card_bg, palette.card_border, 6.0)
                    .draw(canvas, theme);
                if paths.len() == 1 {
                    let first = &paths[0];
                    let fname = first
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Elemento");
                    let icon_name = crate::fs_ops::icon_name_for_entry(fname, single_is_dir);
                    self.draw_entry_icon(
                        canvas,
                        icon_name,
                        single_is_dir,
                        UiRect::new(card_r.x + 10.0, card_r.y + 10.0, 28.0, 28.0),
                        theme,
                    );
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, fname),
                        UiRect::new(card_r.x + 48.0, card_r.y + 7.0, card_r.w - 60.0, 18.0),
                        palette.text_primary,
                        12.5,
                        17.0,
                        TextAlign::Left,
                    );
                    let subtitle = if single_is_dir {
                        "Carpeta"
                    } else if let Some(sz) = single_size_bytes {
                        let sz_str = format_size_human(sz, bump);
                        let mut sub = InlineStr::<64>::new();
                        let _ = write!(&mut sub, "Archivo · {sz_str}");
                        CycleArena::alloc_str(bump, sub.as_str())
                    } else {
                        "Archivo"
                    };
                    canvas.draw_text_aligned(
                        text,
                        subtitle,
                        UiRect::new(card_r.x + 48.0, card_r.y + 25.0, card_r.w - 60.0, 16.0),
                        palette.text_secondary,
                        11.5,
                        15.0,
                        TextAlign::Left,
                    );
                } else {
                    draw_fluent_icon(
                        canvas,
                        FluentIcon::Delete,
                        UiRect::new(card_r.x + 12.0, card_r.y + 14.0, 20.0, 20.0),
                        danger_text,
                        danger_text,
                    );
                    let mut count_buf = InlineStr::<48>::new();
                    let _ = write!(&mut count_buf, "{} elementos seleccionados", paths.len());
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, count_buf.as_str()),
                        UiRect::new(card_r.x + 44.0, card_r.y + 7.0, card_r.w - 56.0, 18.0),
                        palette.text_primary,
                        12.5,
                        17.0,
                        TextAlign::Left,
                    );
                    let preview_name = paths
                        .first()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, preview_name),
                        UiRect::new(card_r.x + 44.0, card_r.y + 25.0, card_r.w - 56.0, 16.0),
                        palette.text_secondary,
                        11.5,
                        15.0,
                        TextAlign::Left,
                    );
                }

                let del_r = UiRect::new(mr.right() - 216.0, mr.bottom() - 46.0, 96.0, 30.0);
                let can_r = UiRect::new(mr.right() - 112.0, mr.bottom() - 46.0, 92.0, 30.0);
                let del_clicked = draw_modal_btn_focused(
                    canvas,
                    text,
                    input,
                    theme,
                    palette,
                    del_r,
                    "Eliminar",
                    ButtonVariant::Danger,
                    focused_btn == 0,
                );
                let can_clicked = draw_modal_btn_focused(
                    canvas,
                    text,
                    input,
                    theme,
                    palette,
                    can_r,
                    "Cancelar",
                    ButtonVariant::Normal,
                    focused_btn == 1,
                );

                if del_clicked {
                    self.delete_permanently(&paths);
                    close_modal = true;
                } else if can_clicked || x_clicked || input.key_escape {
                    close_modal = true;
                } else {
                    next_modal = Some(ActiveModal::ConfirmPermDelete {
                        paths,
                        focused_btn,
                        single_is_dir,
                        single_size_bytes,
                    });
                }
            }

            ActiveModal::BulkRename(mut modal) => {
                let mw = 480.0_f32.min(win_w - 32.0);
                let mh = 340.0_f32.min(win_h - 32.0);
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);
                canvas.draw_text_aligned(
                    text,
                    "Renombrado masivo",
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 40.0, 24.0),
                    palette.text_primary,
                    15.5,
                    20.0,
                    TextAlign::Left,
                );

                if input.key_tab {
                    modal.active_field = 1 - (modal.active_field % 2);
                }

                let f_r = UiRect::new(mr.x + 20.0, mr.y + 72.0, mw - 40.0, 32.0);
                let r_r = UiRect::new(mr.x + 20.0, mr.y + 132.0, mw - 40.0, 32.0);
                if input.pointer_just_pressed {
                    if f_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        modal.active_field = 0;
                    } else if r_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        modal.active_field = 1;
                    }
                }
                if modal.active_field == 0 {
                    let _ = handle_text_edit(&mut modal.find_text, input);
                } else {
                    let _ = handle_text_edit(&mut modal.replace_text, input);
                }

                canvas.draw_text_aligned(
                    text,
                    "Buscar texto:",
                    UiRect::new(mr.x + 20.0, mr.y + 52.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                draw_input_box_fluent(
                    canvas,
                    f_r,
                    6.0,
                    if modal.active_field == 0 {
                        palette.input_bg_focused
                    } else {
                        palette.input_bg
                    },
                    palette.border_subtle,
                    modal.active_field == 0,
                    palette.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, modal.find_text.as_str()),
                    UiRect::new(f_r.x + 10.0, f_r.y + 6.0, f_r.w - 20.0, 20.0),
                    palette.text_primary,
                    12.5,
                    18.0,
                    TextAlign::Left,
                );

                canvas.draw_text_aligned(
                    text,
                    "Reemplazar con:",
                    UiRect::new(mr.x + 20.0, mr.y + 112.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                draw_input_box_fluent(
                    canvas,
                    r_r,
                    6.0,
                    if modal.active_field == 1 {
                        palette.input_bg_focused
                    } else {
                        palette.input_bg
                    },
                    palette.border_subtle,
                    modal.active_field == 1,
                    palette.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, modal.replace_text.as_str()),
                    UiRect::new(r_r.x + 10.0, r_r.y + 6.0, r_r.w - 20.0, 20.0),
                    palette.text_primary,
                    12.5,
                    18.0,
                    TextAlign::Left,
                );

                canvas.draw_text_aligned(
                    text,
                    "Vista previa:",
                    UiRect::new(mr.x + 20.0, mr.y + 174.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                let mut py = mr.y + 196.0;
                for p in modal.targets.iter().take(4) {
                    let old_n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    let new_n = if modal.find_text.is_empty() {
                        old_n.to_string()
                    } else {
                        old_n.replace(modal.find_text.as_str(), modal.replace_text.as_str())
                    };
                    let line = CycleArena::alloc_str(
                        bump,
                        InlineStr::<96>::from_str_truncate(&format!("{old_n}  ->  {new_n}"))
                            .as_str(),
                    );
                    canvas.draw_text_aligned(
                        text,
                        line,
                        UiRect::new(mr.x + 20.0, py, mw - 40.0, 20.0),
                        palette.text_primary,
                        11.5,
                        16.0,
                        TextAlign::Left,
                    );
                    py += 20.0;
                }

                let ok_r = UiRect::new(mr.right() - 208.0, mr.bottom() - 46.0, 92.0, 30.0);
                let can_r = UiRect::new(mr.right() - 108.0, mr.bottom() - 46.0, 88.0, 30.0);
                if (draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    ok_r,
                    "Aplicar",
                    ButtonVariant::Accent,
                ) || input.key_enter)
                    && !modal.find_text.is_empty()
                {
                    let mut count = 0usize;
                    for src in &modal.targets {
                        let Some(parent) = src.parent() else { continue };
                        let Some(old_n) = src.file_name().and_then(|n| n.to_str()) else {
                            continue;
                        };
                        let new_n =
                            old_n.replace(modal.find_text.as_str(), modal.replace_text.as_str());
                        if new_n == old_n || new_n.trim().is_empty() {
                            continue;
                        }
                        let dst = parent.join(&new_n);
                        if !dst.exists() && std::fs::rename(src, &dst).is_ok() {
                            self.undo_stack.push(UndoAction::Rename {
                                from: src.clone(),
                                to: dst,
                            });
                            count += 1;
                        }
                    }
                    if count > 0 {
                        self.reload_dir();
                        self.set_status("Renombrado masivo completado");
                    }
                    close_modal = true;
                } else if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    can_r,
                    "Cancelar",
                    ButtonVariant::Normal,
                ) || input.key_escape
                {
                    close_modal = true;
                } else {
                    next_modal = Some(ActiveModal::BulkRename(modal));
                }
            }

            ActiveModal::NewSymlink {
                mut target_input,
                mut name_input,
                mut active_field,
            } => {
                let mw = 460.0_f32.min(win_w - 32.0);
                let mh = 248.0;
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);
                canvas.draw_text_aligned(
                    text,
                    "Nuevo acceso directo (enlace simbólico)",
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 40.0, 24.0),
                    palette.text_primary,
                    15.0,
                    20.0,
                    TextAlign::Left,
                );
                if input.key_tab {
                    active_field = 1 - (active_field % 2);
                }
                let t_r = UiRect::new(mr.x + 20.0, mr.y + 72.0, mw - 40.0, 32.0);
                let n_r = UiRect::new(mr.x + 20.0, mr.y + 136.0, mw - 40.0, 32.0);
                if input.pointer_just_pressed {
                    if t_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        active_field = 0;
                    } else if n_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        active_field = 1;
                    }
                }
                if active_field == 0 {
                    let _ = handle_text_edit_256(&mut target_input, input);
                } else {
                    let _ = handle_text_edit_128(&mut name_input, input);
                }

                canvas.draw_text_aligned(
                    text,
                    "Ruta de destino:",
                    UiRect::new(mr.x + 20.0, mr.y + 52.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                draw_input_box_fluent(
                    canvas,
                    t_r,
                    6.0,
                    if active_field == 0 {
                        palette.input_bg_focused
                    } else {
                        palette.input_bg
                    },
                    palette.border_subtle,
                    active_field == 0,
                    palette.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, target_input.as_str()),
                    UiRect::new(t_r.x + 10.0, t_r.y + 6.0, t_r.w - 20.0, 20.0),
                    palette.text_primary,
                    12.5,
                    18.0,
                    TextAlign::Left,
                );

                canvas.draw_text_aligned(
                    text,
                    "Nombre del enlace:",
                    UiRect::new(mr.x + 20.0, mr.y + 116.0, mw - 40.0, 18.0),
                    palette.text_secondary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                draw_input_box_fluent(
                    canvas,
                    n_r,
                    6.0,
                    if active_field == 1 {
                        palette.input_bg_focused
                    } else {
                        palette.input_bg
                    },
                    palette.border_subtle,
                    active_field == 1,
                    palette.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, name_input.as_str()),
                    UiRect::new(n_r.x + 10.0, n_r.y + 6.0, n_r.w - 20.0, 20.0),
                    palette.text_primary,
                    12.5,
                    18.0,
                    TextAlign::Left,
                );

                let ok_r = UiRect::new(mr.right() - 208.0, mr.bottom() - 46.0, 92.0, 30.0);
                let can_r = UiRect::new(mr.right() - 108.0, mr.bottom() - 46.0, 88.0, 30.0);
                if (draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    ok_r,
                    "Crear",
                    ButtonVariant::Accent,
                ) || input.key_enter)
                    && !target_input.is_empty()
                    && !name_input.is_empty()
                {
                    let cwd = self.tab().cwd.clone();
                    match create_symlink(
                        Path::new(target_input.as_str()),
                        &cwd,
                        name_input.as_str(),
                    ) {
                        Ok(created) => {
                            self.undo_stack.push(UndoAction::Create(created));
                            self.reload_dir();
                            self.set_status("Acceso directo creado");
                        }
                        Err(e) => self.set_status(&e),
                    }
                    close_modal = true;
                } else if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    can_r,
                    "Cancelar",
                    ButtonVariant::Normal,
                ) || input.key_escape
                {
                    close_modal = true;
                } else {
                    next_modal = Some(ActiveModal::NewSymlink {
                        target_input,
                        name_input,
                        active_field,
                    });
                }
            }

            ActiveModal::RenameBookmark {
                path,
                input: mut bm_inp,
            } => {
                let mw = 400.0_f32.min(win_w - 32.0);
                let mh = 172.0;
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                draw_popup_surface(canvas, mr, palette);
                canvas.draw_text_aligned(
                    text,
                    "Renombrar en Acceso rápido",
                    UiRect::new(mr.x + 20.0, mr.y + 16.0, mw - 40.0, 24.0),
                    palette.text_primary,
                    15.0,
                    20.0,
                    TextAlign::Left,
                );
                let _ = handle_text_edit(&mut bm_inp, input);
                let b_r = UiRect::new(mr.x + 20.0, mr.y + 56.0, mw - 40.0, 32.0);
                draw_input_box_fluent(
                    canvas,
                    b_r,
                    6.0,
                    palette.input_bg_focused,
                    palette.border_subtle,
                    true,
                    palette.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, bm_inp.as_str()),
                    UiRect::new(b_r.x + 10.0, b_r.y + 6.0, b_r.w - 20.0, 20.0),
                    palette.text_primary,
                    12.5,
                    18.0,
                    TextAlign::Left,
                );

                let ok_r = UiRect::new(mr.right() - 208.0, mr.bottom() - 46.0, 92.0, 30.0);
                let can_r = UiRect::new(mr.right() - 108.0, mr.bottom() - 46.0, 88.0, 30.0);
                if (draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    ok_r,
                    "Guardar",
                    ButtonVariant::Accent,
                ) || input.key_enter)
                    && !bm_inp.is_empty()
                {
                    match rename_gtk_bookmark(&path, bm_inp.as_str()) {
                        Ok(()) => {
                            load_places_and_bookmarks_for(
                                &self.home_path,
                                &self.trash_path,
                                &mut self.bookmarks,
                            );
                            self.set_status("Marcador renombrado");
                        }
                        Err(e) => self.set_status(&e),
                    }
                    close_modal = true;
                } else if draw_modal_btn(
                    canvas,
                    text,
                    input,
                    theme,
                    can_r,
                    "Cancelar",
                    ButtonVariant::Normal,
                ) || input.key_escape
                {
                    close_modal = true;
                } else {
                    next_modal = Some(ActiveModal::RenameBookmark {
                        path,
                        input: bm_inp,
                    });
                }
            }

            ActiveModal::OpenWith {
                path,
                ext,
                mime,
                mut selected_idx,
                mut scroll,
            } => {
                let mw = 420.0_f32.min(win_w - 32.0);
                let mh = 500.0_f32.min(win_h - 32.0);
                let mr = UiRect::new(
                    ((win_w - mw) * 0.5).floor(),
                    ((win_h - mh) * 0.5).floor(),
                    mw,
                    mh,
                );
                if input.key_escape
                    || (input.pointer_just_pressed
                        && !mr.contains(input.pointer_pos.0, input.pointer_pos.1))
                {
                    close_modal = true;
                } else {
                    draw_popup_surface(canvas, mr, palette);
                    let title = if ext.is_empty() {
                        "Selecciona una aplicación para abrir este archivo"
                    } else {
                        CycleArena::alloc_str(
                            bump,
                            &format!(
                                "Selecciona una aplicación para abrir este archivo .{}",
                                ext.as_str()
                            ),
                        )
                    };
                    canvas.draw_text_system_sans(
                        text,
                        title,
                        UiRect::new(mr.x + 20.0, mr.y + 18.0, mr.w - 40.0, 40.0),
                        palette.text_primary,
                        15.0,
                        20.0,
                        TextAlign::Left,
                    );

                    let mut items = Vec::with_capacity(self.open_with_apps.len() + 3);
                    crate::context_menu::build_open_with_rows(&self.open_with_apps, &mut items);

                    let list_r = UiRect::new(mr.x + 16.0, mr.y + 68.0, mr.w - 32.0, mr.h - 134.0);
                    let row_h = 34.0;
                    let visible_rows = (list_r.h / row_h).floor().max(1.0) as usize;
                    let max_scroll = items.len().saturating_sub(visible_rows);
                    (selected_idx, scroll) = crate::context_menu::step_open_with_selection(
                        selected_idx,
                        scroll,
                        self.open_with_apps.len(),
                        &items,
                        visible_rows,
                        input,
                    );
                    if list_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        && input.scroll_delta_y.abs() > 0.1
                    {
                        if input.scroll_delta_y < 0.0 {
                            scroll = (scroll + 2).min(max_scroll);
                        } else {
                            scroll = scroll.saturating_sub(2);
                        }
                    }
                    scroll = scroll.min(max_scroll);

                    if items.is_empty() {
                        canvas.draw_text_system_sans(
                            text,
                            "No se encontraron aplicaciones instaladas",
                            list_r,
                            palette.text_secondary,
                            12.5,
                            18.0,
                            TextAlign::Center,
                        );
                    } else {
                        let end = (scroll + visible_rows).min(items.len());
                        for (vis_i, item) in items[scroll..end].iter().enumerate() {
                            let rr = UiRect::new(
                                list_r.x,
                                list_r.y + vis_i as f32 * row_h,
                                list_r.w,
                                row_h - 2.0,
                            );
                            match *item {
                                crate::context_menu::OpenWithRow::Header(hdr) => {
                                    canvas.draw_text_system_sans(
                                        text,
                                        hdr,
                                        UiRect::new(
                                            rr.x + 8.0,
                                            rr.y + 4.0,
                                            rr.w - 16.0,
                                            rr.h - 4.0,
                                        ),
                                        palette.text_secondary,
                                        11.5,
                                        16.0,
                                        TextAlign::Left,
                                    );
                                }
                                crate::context_menu::OpenWithRow::App(app_idx) => {
                                    let is_sel = selected_idx == app_idx;
                                    let hov = rr.contains(input.pointer_pos.0, input.pointer_pos.1);
                                    if is_sel {
                                        canvas.fill_rounded_rect(rr, 5.0, palette.row_selected_bg);
                                        canvas.fill_rounded_rect(
                                            UiRect::new(
                                                rr.x + 2.0,
                                                rr.y + (rr.h - 18.0) * 0.5,
                                                3.0,
                                                18.0,
                                            ),
                                            1.5,
                                            palette.accent,
                                        );
                                    } else if hov {
                                        canvas.fill_rounded_rect(rr, 5.0, palette.row_hover_bg);
                                    }
                                    if hov && input.pointer_just_released {
                                        selected_idx = app_idx;
                                    }
                                    if let Some(app) = self.open_with_apps.get(app_idx) {
                                        let ic_r = UiRect::new(
                                            rr.x + 10.0,
                                            rr.y + (rr.h - 16.0) * 0.5,
                                            16.0,
                                            16.0,
                                        );
                                        draw_fluent_icon(
                                            canvas,
                                            FluentIcon::Extensions,
                                            ic_r,
                                            palette.text_primary,
                                            palette.accent,
                                        );
                                        canvas.draw_text_system_sans(
                                            text,
                                            CycleArena::alloc_str(bump, app.name.as_str()),
                                            UiRect::new(rr.x + 36.0, rr.y, rr.w - 46.0, rr.h),
                                            palette.text_primary,
                                            13.0,
                                            18.0,
                                            TextAlign::Left,
                                        );
                                    }
                                }
                                crate::context_menu::OpenWithRow::ChooseOnPc => {}
                            }
                        }
                    }

                    let btn_y = mr.bottom() - 48.0;
                    let btn_w = ((mr.w - 44.0) * 0.5).floor();
                    let always_r = UiRect::new(mr.x + 16.0, btn_y, btn_w, 32.0);
                    let once_r = UiRect::new(always_r.right() + 12.0, btn_y, btn_w, 32.0);
                    let has_sel = self.open_with_apps.get(selected_idx).is_some();

                    if draw_modal_btn(
                        canvas,
                        text,
                        input,
                        theme,
                        always_r,
                        "Siempre",
                        ButtonVariant::Accent,
                    ) && has_sel
                    {
                        if let Some(app) = self.open_with_apps.get(selected_idx).cloned() {
                            crate::context_menu::launch_open_with_app(
                                &app,
                                &path,
                                Some(mime.as_str()),
                            );
                        }
                        close_modal = true;
                    } else if (input.key_enter
                        || draw_modal_btn(
                            canvas,
                            text,
                            input,
                            theme,
                            once_r,
                            "Solo una vez",
                            ButtonVariant::Normal,
                        ))
                        && has_sel
                    {
                        if let Some(app) = self.open_with_apps.get(selected_idx).cloned() {
                            crate::context_menu::launch_open_with_app(&app, &path, None);
                        }
                        close_modal = true;
                    } else {
                        next_modal = Some(ActiveModal::OpenWith {
                            path,
                            ext,
                            mime,
                            selected_idx,
                            scroll,
                        });
                    }
                }
            }
        }

        if close_modal {
            self.modal = ActiveModal::None;
        } else if let Some(nm) = next_modal {
            self.modal = nm;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bg_op_toast(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        palette: &FmPalette,
        bump: &Bump,
        win_w: f32,
        win_h: f32,
    ) {
        let Some(op) = &self.bg_op else {
            return;
        };
        let snap = op.state.lock().ok().map(|g| g.clone());
        let Some(st) = snap else {
            return;
        };
        let tw = 300.0;
        let th = 72.0;
        let tr = UiRect::new(win_w - tw - 16.0, win_h - th - 38.0, tw, th);
        draw_popup_surface(canvas, tr, palette);
        canvas.draw_text_aligned(
            text,
            CycleArena::alloc_str(bump, st.title.as_str()),
            UiRect::new(tr.x + 12.0, tr.y + 8.0, tw - 96.0, 18.0),
            palette.text_primary,
            12.0,
            16.0,
            TextAlign::Left,
        );
        canvas.draw_text_aligned(
            text,
            CycleArena::alloc_str(bump, st.current.as_str()),
            UiRect::new(tr.x + 12.0, tr.y + 28.0, tw - 24.0, 16.0),
            palette.text_secondary,
            11.0,
            15.0,
            TextAlign::Left,
        );
        let pct = if st.total > 0 {
            st.done as f32 / st.total as f32
        } else {
            0.0
        };
        draw_usage_bar_win11(
            canvas,
            UiRect::new(tr.x + 12.0, tr.y + 52.0, tw - 24.0, 8.0),
            pct,
            palette,
        );
        let can_r = UiRect::new(tr.right() - 78.0, tr.y + 6.0, 68.0, 20.0);
        if can_r.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_released {
            op.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        canvas.draw_text_aligned(
            text,
            "Cancelar",
            can_r,
            palette.accent,
            11.0,
            15.0,
            TextAlign::Right,
        );
    }
}
