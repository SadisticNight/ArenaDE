#![forbid(unsafe_code)]

//! Windows Terminal-style Settings UI Tab (`Ctrl+,`) and About ContentDialog.
//! Matches `TerminalSettingsEditor/MainPage.xaml` with a left NavigationView,
//! Fluent setting cards, live 16-color scheme swatches, and Save/Discard footer.

use core_arena::{Bump, InlineStr};
use core_ui::{ColorRgba, InputState, Language, SurfaceCanvas, TextAlign, TextEngine, UiRect};

use super::settings::{AppTheme, CursorShape, Profile, TabWidthMode, WtSettings};
use super::theme_wt::{draw_profile_icon, draw_wt_icon, WtIcon, WtPalette};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    Startup,
    Interaction,
    Appearance,
    ColorSchemes,
    Actions,
    ProfileDefaults,
    Profile(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct SettingsUiState {
    pub draft: WtSettings,
    pub fonts: Vec<InlineStr<128>>,
    pub section: SettingsSection,
    pub dirty: bool,
    pub scroll_y: f32,
    dropdown: Option<SettingsDropdown>,
}

impl SettingsUiState {
    pub fn from_settings(settings: &WtSettings, terminal_text: &TextEngine) -> Self {
        Self::from_settings_with_fonts(settings, terminal_text.loaded_font_families())
    }

    pub fn from_settings_with_fonts(settings: &WtSettings, fonts: Vec<InlineStr<128>>) -> Self {
        Self {
            draft: settings.clone(),
            fonts,
            section: SettingsSection::Startup,
            dirty: false,
            scroll_y: 0.0,
            dropdown: None,
        }
    }

    pub fn set_fonts(&mut self, fonts: Vec<InlineStr<128>>) {
        self.fonts = fonts;
        let active_face = self.edited_profile().font_face;
        if let Some(ref mut dropdown) = self.dropdown {
            if matches!(dropdown.kind, DropdownKind::Font) {
                dropdown.rebuild_filter(&self.fonts);
                dropdown.filter_initialized = true;
                dropdown.initialized = true;
                dropdown.selected = dropdown
                    .filtered
                    .iter()
                    .position(|&idx| {
                        self.fonts[idx]
                            .as_str()
                            .eq_ignore_ascii_case(active_face.as_str())
                    })
                    .unwrap_or(0);
            }
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum DropdownKind {
    DefaultProfile,
    Language,
    Theme,
    TabWidth,
    Font,
    Scheme,
    Cursor,
}

#[derive(Clone, Debug)]
struct SettingsDropdown {
    kind: DropdownKind,
    anchor: UiRect,
    selected: usize,
    scroll: core_ui::widgets::ListScrollState,
    initialized: bool,
    area: Option<UiRect>,
    search: InlineStr<64>,
    filtered: Vec<usize>,
    filter_initialized: bool,
}

impl SettingsDropdown {
    fn new(kind: DropdownKind, card: UiRect) -> Self {
        Self {
            kind,
            anchor: UiRect::new(card.right() - 172.0, card.y + 13.0, 156.0, 32.0),
            selected: 0,
            scroll: core_ui::widgets::ListScrollState::default(),
            initialized: false,
            area: None,
            search: InlineStr::new(),
            filtered: Vec::new(),
            filter_initialized: false,
        }
    }

    fn rebuild_filter(&mut self, fonts: &[InlineStr<128>]) {
        if self.filtered.capacity() < fonts.len() {
            self.filtered.reserve(fonts.len() - self.filtered.len());
        }
        self.filtered.clear();
        let query = self.search.as_str();
        for (idx, font) in fonts.iter().enumerate() {
            if matches_font_query(font.as_str(), query) {
                self.filtered.push(idx);
            }
        }
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn matches_font_query(font_name: &str, query: &str) -> bool {
    query
        .split_whitespace()
        .all(|token| contains_ascii_case_insensitive(font_name, token))
}

impl SettingsUiState {
    fn edited_profile(&self) -> &Profile {
        match self.section {
            SettingsSection::Profile(idx) => {
                self.draft.profiles.get(idx).unwrap_or(&self.draft.defaults)
            }
            _ => &self.draft.defaults,
        }
    }

    fn option_count(&self, kind: DropdownKind) -> usize {
        match kind {
            DropdownKind::DefaultProfile => self.draft.profiles.len(),
            DropdownKind::Language => 4,
            DropdownKind::Theme | DropdownKind::TabWidth => 3,
            DropdownKind::Font => self.fonts.len(),
            DropdownKind::Scheme => self.draft.schemes.len(),
            DropdownKind::Cursor => CursorShape::ALL.len(),
        }
    }

    fn option_label(&self, kind: DropdownKind, idx: usize, es: bool) -> &str {
        match kind {
            DropdownKind::DefaultProfile => self.draft.profiles[idx].name.as_str(),
            DropdownKind::Language => ["Español", "English", "Interlingua", "Esperanto"][idx],
            DropdownKind::Theme => {
                if es {
                    ["Oscuro", "Claro", "Sistema"][idx]
                } else {
                    ["Dark", "Light", "System"][idx]
                }
            }
            DropdownKind::TabWidth => {
                if es {
                    ["Igual", "Longitud del título", "Compacto"][idx]
                } else {
                    ["Equal", "Title length", "Compact"][idx]
                }
            }
            DropdownKind::Font => self.fonts[idx].as_str(),
            DropdownKind::Scheme => self.draft.schemes[idx].name.as_str(),
            DropdownKind::Cursor => CursorShape::ALL[idx].as_str(),
        }
    }

    fn selected_option(&self, kind: DropdownKind) -> usize {
        let profile = self.edited_profile();
        match kind {
            DropdownKind::DefaultProfile => self
                .draft
                .profiles
                .iter()
                .position(|p| p.guid == self.draft.default_profile)
                .unwrap_or(0),
            DropdownKind::Language => match self.draft.language {
                Language::Es => 0,
                Language::En => 1,
                Language::Ia => 2,
                Language::Eo => 3,
            },
            DropdownKind::Theme => match self.draft.theme {
                AppTheme::Dark => 0,
                AppTheme::Light => 1,
                AppTheme::System => 2,
            },
            DropdownKind::TabWidth => match self.draft.tab_width_mode {
                TabWidthMode::Equal => 0,
                TabWidthMode::TitleLength => 1,
                TabWidthMode::Compact => 2,
            },
            DropdownKind::Font => self
                .fonts
                .iter()
                .position(|f| f.as_str() == profile.font_face.as_str())
                .unwrap_or(0),
            DropdownKind::Scheme => self
                .draft
                .schemes
                .iter()
                .position(|s| {
                    s.name
                        .as_str()
                        .eq_ignore_ascii_case(profile.color_scheme.as_str())
                })
                .unwrap_or(0),
            DropdownKind::Cursor => CursorShape::ALL
                .iter()
                .position(|c| *c == profile.cursor_shape)
                .unwrap_or(0),
        }
    }

    fn select_option(&mut self, kind: DropdownKind, idx: usize) {
        if idx >= self.option_count(kind) {
            return;
        }
        let unchanged = match kind {
            DropdownKind::Font => {
                self.fonts[idx].as_str() == self.edited_profile().font_face.as_str()
            }
            DropdownKind::Scheme => self.draft.schemes[idx]
                .name
                .as_str()
                .eq_ignore_ascii_case(self.edited_profile().color_scheme.as_str()),
            _ => idx == self.selected_option(kind),
        };
        if unchanged {
            return;
        }
        match kind {
            DropdownKind::DefaultProfile => {
                self.draft.default_profile = self.draft.profiles[idx].guid
            }
            DropdownKind::Language => {
                self.draft.language = [Language::Es, Language::En, Language::Ia, Language::Eo][idx]
            }
            DropdownKind::Theme => {
                self.draft.theme = [AppTheme::Dark, AppTheme::Light, AppTheme::System][idx]
            }
            DropdownKind::TabWidth => {
                self.draft.tab_width_mode = [
                    TabWidthMode::Equal,
                    TabWidthMode::TitleLength,
                    TabWidthMode::Compact,
                ][idx]
            }
            DropdownKind::Font | DropdownKind::Scheme | DropdownKind::Cursor => {
                let previous_font = self.edited_profile().font_face;
                let font = self.fonts.get(idx).copied();
                let scheme = self.draft.schemes.get(idx).map(|s| s.name);
                let profile = match self.section {
                    SettingsSection::Profile(i) => &mut self.draft.profiles[i],
                    _ => &mut self.draft.defaults,
                };
                match kind {
                    DropdownKind::Font => profile.font_face = font.expect("validated font index"),
                    DropdownKind::Scheme => {
                        profile.color_scheme = scheme.expect("validated scheme index")
                    }
                    DropdownKind::Cursor => profile.cursor_shape = CursorShape::ALL[idx],
                    _ => unreachable!(),
                }
                if matches!(kind, DropdownKind::Font)
                    && !matches!(self.section, SettingsSection::Profile(_))
                {
                    for profile in &mut self.draft.profiles {
                        if profile.font_face == previous_font {
                            profile.font_face = self.draft.defaults.font_face;
                        }
                    }
                }
            }
        }
        self.dirty = true;
    }

    pub(crate) fn dropdown_open(&self) -> bool {
        self.dropdown.is_some()
    }

    pub(crate) fn dropdown_next_frame(&self) -> Option<std::time::Duration> {
        self.dropdown
            .as_ref()
            .and_then(|d| d.scroll.next_frame_in())
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_settings_dropdown(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    state: &mut SettingsUiState,
    area: UiRect,
    input: &InputState,
    es: bool,
    was_open: bool,
    bump: &Bump,
) {
    use core_ui::widgets::{ListItem, ListWidget, TextInputWidget};
    let Some(mut dropdown) = state.dropdown.take() else {
        return;
    };
    let is_font = matches!(dropdown.kind, DropdownKind::Font);
    let count = if is_font {
        state.fonts.len()
    } else {
        state.option_count(dropdown.kind)
    };
    if count == 0
        || input.key_escape
        || input.focus_lost
        || dropdown.area.is_some_and(|previous| previous != area)
    {
        return;
    }
    dropdown.area = Some(area);
    let theme = core_ui::Theme {
        bg_panel: palette.control_bg,
        bg_hover: palette.control_hover,
        border: palette.control_border,
        border_focus: palette.accent,
        border_radius: 4.0,
        accent: palette.accent,
        text_primary: palette.text_primary,
        text_secondary: palette.text_secondary,
        text_on_accent: palette.text_on_accent,
        font_size: 12.5,
        line_height: 17.0,
        ..core_ui::Theme::lxqt_dark()
    };
    // Opening release must not also select the row under the newly opened popup.
    let mut popup_input = input.clone();
    if !was_open {
        popup_input.pointer_just_released = false;
    }
    if is_font {
        if !dropdown.filter_initialized {
            dropdown.rebuild_filter(&state.fonts);
            let current = state.selected_option(DropdownKind::Font);
            dropdown.selected = dropdown
                .filtered
                .iter()
                .position(|&idx| idx == current)
                .unwrap_or(0);
            dropdown.filter_initialized = true;
            dropdown.initialized = true;
        }
        const SEARCH_HEADER_H: f32 = 38.0;
        let width = 320.0_f32.min(area.w);
        let list_h = (dropdown.filtered.len().max(1) as f32 * 30.0 + 4.0).min(244.0);
        let height = (SEARCH_HEADER_H + list_h).min(area.h);
        let rect = UiRect::new(
            dropdown.anchor.x.min(area.right() - width).max(area.x),
            dropdown
                .anchor
                .bottom()
                .min(area.bottom() - height)
                .max(area.y),
            width,
            height,
        );
        if was_open
            && input.pointer_just_released
            && !rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            return;
        }
        canvas.fill_rounded_rect(rect, 6.0, palette.control_bg);
        canvas.stroke_rounded_rect(rect, 6.0, 1.0, palette.control_border);

        let search_rect = UiRect::new(rect.x + 6.0, rect.y + 6.0, (rect.w - 12.0).max(0.0), 28.0);
        let mut search_input = TextInputWidget::new(
            search_rect,
            if es {
                "Buscar fuente..."
            } else {
                "Search font..."
            },
        );
        search_input.focused = true;
        let search_resp = search_input.show(
            canvas,
            text,
            &popup_input,
            &theme,
            bump,
            &mut dropdown.search,
        );
        if search_resp.changed {
            dropdown.rebuild_filter(&state.fonts);
            dropdown.selected = 0;
            dropdown.scroll = core_ui::widgets::ListScrollState::default();
        }

        let list_rect = UiRect::new(
            rect.x,
            rect.y + SEARCH_HEADER_H,
            rect.w,
            (rect.h - SEARCH_HEADER_H).max(30.0),
        );
        if dropdown.filtered.is_empty() {
            canvas.draw_text_aligned(
                text,
                if es {
                    "Sin coincidencias"
                } else {
                    "No matching fonts"
                },
                list_rect,
                palette.text_secondary,
                12.0,
                16.0,
                TextAlign::Center,
            );
            state.dropdown = Some(dropdown);
            return;
        }
        dropdown.selected = dropdown.selected.min(dropdown.filtered.len() - 1);
        let mut list = ListWidget::new(list_rect, &[]);
        list.focused = true;
        list.row_height = 30.0;
        let response = list.show_scrolled_with(
            canvas,
            text,
            &popup_input,
            &theme,
            dropdown.filtered.len(),
            |idx| ListItem {
                primary: state.fonts[dropdown.filtered[idx]].as_str(),
                secondary: None,
            },
            &mut dropdown.selected,
            &mut dropdown.scroll,
        );
        if let Some(filtered_idx) = response.activated_index {
            let font_idx = dropdown.filtered[filtered_idx];
            state.select_option(DropdownKind::Font, font_idx);
        } else {
            state.dropdown = Some(dropdown);
        }
        return;
    }

    if !dropdown.initialized {
        dropdown.selected = state.selected_option(dropdown.kind);
        dropdown.initialized = true;
    }
    let height = (count as f32 * 30.0 + 4.0).min(244.0).min(area.h);
    let width = 260.0_f32.min(area.w);
    let rect = UiRect::new(
        dropdown.anchor.x.min(area.right() - width).max(area.x),
        dropdown
            .anchor
            .bottom()
            .min(area.bottom() - height)
            .max(area.y),
        width,
        height,
    );
    if was_open
        && input.pointer_just_released
        && !rect.contains(input.pointer_pos.0, input.pointer_pos.1)
    {
        return;
    }
    let mut list = ListWidget::new(rect, &[]);
    list.focused = true;
    list.row_height = 30.0;
    let response = list.show_scrolled_with(
        canvas,
        text,
        &popup_input,
        &theme,
        count,
        |idx| ListItem {
            primary: state.option_label(dropdown.kind, idx, es),
            secondary: None,
        },
        &mut dropdown.selected,
        &mut dropdown.scroll,
    );
    if let Some(idx) = response.activated_index {
        state.select_option(dropdown.kind, idx);
    } else {
        state.dropdown = Some(dropdown);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SettingsAction {
    None,
    Save,
    Discard,
    OpenJson,
}

const NAV_W: f32 = 236.0;
const FOOTER_H: f32 = 56.0;

#[allow(clippy::too_many_arguments)]
fn draw_clipped(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    value: &str,
    rect: UiRect,
    color: ColorRgba,
    size: f32,
    line_height: f32,
    align: TextAlign,
) {
    canvas.draw_text_aligned_clipped(text, value, rect, rect, color, size, line_height, align);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_settings_tab(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    state: &mut SettingsUiState,
    area: UiRect,
    input: &InputState,
    lang: Language,
    ui_blocked: bool,
    bump: &Bump,
) -> SettingsAction {
    let mut action = SettingsAction::None;
    let es = matches!(lang, Language::Es);
    let (px, py) = input.pointer_pos;
    let dropdown_was_open = state.dropdown.is_some();
    let clicked = !ui_blocked && !dropdown_was_open && input.pointer_just_released;

    // Background
    canvas.fill_rect(area, palette.settings_bg);

    // Left NavigationView
    let nav_r = UiRect::new(area.x, area.y, NAV_W.min(area.w * 0.4), area.h);
    canvas.fill_rect(nav_r, palette.settings_nav_bg);
    canvas.draw_line(
        nav_r.right() - 0.5,
        nav_r.y,
        nav_r.right() - 0.5,
        nav_r.bottom(),
        1.0,
        palette.tab_border,
    );

    let nav_items: &[(SettingsSection, &str, &str)] = &[
        (SettingsSection::Startup, "Inicio", "Startup"),
        (SettingsSection::Interaction, "Interacción", "Interaction"),
        (SettingsSection::Appearance, "Apariencia", "Appearance"),
        (
            SettingsSection::ColorSchemes,
            "Esquemas de color",
            "Color schemes",
        ),
        (SettingsSection::Actions, "Acciones", "Actions"),
    ];

    let mut ny = nav_r.y + 14.0;
    for &(sec, es_lbl, en_lbl) in nav_items {
        let row_r = UiRect::new(nav_r.x + 8.0, ny, nav_r.w - 16.0, 34.0);
        let selected = state.section == sec;
        let hov = !ui_blocked && row_r.contains(px, py);
        if selected {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_selected_bg);
            canvas.fill_rect(
                UiRect::new(row_r.x + 1.0, row_r.y + 8.0, 3.0, row_r.h - 16.0),
                palette.accent,
            );
        } else if hov {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
        }
        draw_clipped(
            canvas,
            text,
            if es { es_lbl } else { en_lbl },
            UiRect::new(row_r.x + 14.0, row_r.y, row_r.w - 20.0, row_r.h),
            palette.text_primary,
            13.0,
            18.0,
            TextAlign::Left,
        );
        if clicked && hov {
            state.section = sec;
            state.scroll_y = 0.0;
        }
        ny += 36.0;
    }

    // Separator + Profiles header
    ny += 6.0;
    canvas.draw_line(
        nav_r.x + 14.0,
        ny,
        nav_r.right() - 14.0,
        ny,
        1.0,
        palette.tab_separator,
    );
    ny += 10.0;
    canvas.draw_text_aligned(
        text,
        if es { "Perfiles" } else { "Profiles" },
        UiRect::new(nav_r.x + 16.0, ny, nav_r.w - 32.0, 22.0),
        palette.text_muted,
        11.5,
        16.0,
        TextAlign::Left,
    );
    ny += 26.0;

    // Defaults item
    {
        let row_r = UiRect::new(nav_r.x + 8.0, ny, nav_r.w - 16.0, 34.0);
        let selected = state.section == SettingsSection::ProfileDefaults;
        let hov = !ui_blocked && row_r.contains(px, py);
        if selected {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_selected_bg);
            canvas.fill_rect(
                UiRect::new(row_r.x + 1.0, row_r.y + 8.0, 3.0, row_r.h - 16.0),
                palette.accent,
            );
        } else if hov {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
        }
        draw_wt_icon(
            canvas,
            WtIcon::SettingsGear,
            UiRect::new(row_r.x + 10.0, row_r.y + 9.0, 16.0, 16.0),
            palette.text_secondary,
        );
        draw_clipped(
            canvas,
            text,
            if es { "Predeterminados" } else { "Defaults" },
            UiRect::new(row_r.x + 34.0, row_r.y, row_r.w - 40.0, row_r.h),
            palette.text_primary,
            13.0,
            18.0,
            TextAlign::Left,
        );
        if clicked && hov {
            state.section = SettingsSection::ProfileDefaults;
            state.scroll_y = 0.0;
        }
        ny += 36.0;
    }

    // Each profile
    for (idx, prof) in state.draft.profiles.iter().enumerate() {
        if ny + 80.0 > nav_r.bottom() {
            break;
        }
        let row_r = UiRect::new(nav_r.x + 8.0, ny, nav_r.w - 16.0, 34.0);
        let selected = state.section == SettingsSection::Profile(idx);
        let hov = !ui_blocked && row_r.contains(px, py);
        if selected {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_selected_bg);
            canvas.fill_rect(
                UiRect::new(row_r.x + 1.0, row_r.y + 8.0, 3.0, row_r.h - 16.0),
                palette.accent,
            );
        } else if hov {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
        }
        draw_profile_icon(
            canvas,
            prof.icon,
            UiRect::new(row_r.x + 10.0, row_r.y + 9.0, 16.0, 16.0),
            palette.text_primary,
        );
        draw_clipped(
            canvas,
            text,
            prof.name.as_str(),
            UiRect::new(row_r.x + 34.0, row_r.y, row_r.w - 40.0, row_r.h),
            palette.text_primary,
            13.0,
            18.0,
            TextAlign::Left,
        );
        if clicked && hov {
            state.section = SettingsSection::Profile(idx);
            state.scroll_y = 0.0;
        }
        ny += 36.0;
    }

    // Pinned footer: Open JSON file
    let json_btn = UiRect::new(nav_r.x + 8.0, nav_r.bottom() - 44.0, nav_r.w - 16.0, 34.0);
    let json_hov = !ui_blocked && json_btn.contains(px, py);
    if json_hov {
        canvas.fill_rounded_rect(json_btn, 4.0, palette.row_hover_bg);
    }
    draw_clipped(
        canvas,
        text,
        if es {
            "Abrir archivo JSON"
        } else {
            "Open JSON file"
        },
        UiRect::new(json_btn.x + 14.0, json_btn.y, json_btn.w - 20.0, json_btn.h),
        palette.accent,
        12.5,
        17.0,
        TextAlign::Left,
    );
    if clicked && json_hov {
        action = SettingsAction::OpenJson;
    }

    // Right Content Pane
    let content_r = UiRect::new(
        nav_r.right(),
        area.y,
        (area.w - nav_r.w).max(200.0),
        (area.h - FOOTER_H).max(120.0),
    );
    let pad_x = 32.0;
    let body_w = (content_r.w - pad_x * 2.0).clamp(220.0, 820.0);
    let bx = content_r.x + pad_x;

    // Header Title (BreadcrumbBar equivalent)
    let title = match state.section {
        SettingsSection::Startup => {
            if es {
                "Inicio"
            } else {
                "Startup"
            }
        }
        SettingsSection::Interaction => {
            if es {
                "Interacción"
            } else {
                "Interaction"
            }
        }
        SettingsSection::Appearance => {
            if es {
                "Apariencia"
            } else {
                "Appearance"
            }
        }
        SettingsSection::ColorSchemes => {
            if es {
                "Esquemas de color"
            } else {
                "Color schemes"
            }
        }
        SettingsSection::Actions => {
            if es {
                "Acciones"
            } else {
                "Actions"
            }
        }
        SettingsSection::ProfileDefaults => {
            if es {
                "Perfiles  ›  Predeterminados"
            } else {
                "Profiles  ›  Defaults"
            }
        }
        SettingsSection::Profile(i) => state
            .draft
            .profiles
            .get(i)
            .map(|p| p.name.as_str())
            .unwrap_or("Profile"),
    };
    draw_clipped(
        canvas,
        text,
        title,
        UiRect::new(bx, content_r.y + 18.0, body_w, 30.0),
        palette.text_primary,
        20.0,
        26.0,
        TextAlign::Left,
    );

    if !ui_blocked
        && !dropdown_was_open
        && content_r.contains(px, py)
        && input.scroll_delta_y.abs() > 0.0
    {
        state.scroll_y = (state.scroll_y - input.scroll_delta_y * 28.0).clamp(0.0, 900.0);
    }

    let mut cy = content_r.y + 62.0 - state.scroll_y;
    let clip_top = content_r.y + 56.0;
    let clip_bot = content_r.bottom() - 8.0;

    match state.section {
        SettingsSection::Startup => {
            let def_name = state.draft.active_default_profile().name;
            if draw_dropdown_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Perfil predeterminado"
                } else {
                    "Default profile"
                },
                if es {
                    "Perfil que se abre al iniciar rx-terminal o pulsar +"
                } else {
                    "Profile opened on launch or when pressing +"
                },
                def_name.as_str(),
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.dropdown = Some(SettingsDropdown::new(
                    DropdownKind::DefaultProfile,
                    UiRect::new(bx, cy, body_w, 58.0),
                ));
            }
            cy += 66.0;

            let shell_lbl = if state.draft.shell_integration {
                if es {
                    "Activado"
                } else {
                    "On"
                }
            } else if es {
                "Desactivado"
            } else {
                "Off"
            };
            if draw_toggle_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Integración con Zsh / Bash"
                } else {
                    "Zsh / Bash shell integration"
                },
                if es {
                    "Reporta directorio actual (OSC 7) y marcas de prompt (OSC 133)"
                } else {
                    "Reports live CWD (OSC 7) and prompt marks (OSC 133)"
                },
                state.draft.shell_integration,
                shell_lbl,
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.draft.shell_integration = !state.draft.shell_integration;
                state.dirty = true;
            }
        }
        SettingsSection::Interaction => {
            if draw_toggle_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Copiar selección automáticamente"
                } else {
                    "Automatically copy selection to clipboard"
                },
                if es {
                    "Copia el texto al soltar el ratón tras seleccionar"
                } else {
                    "Copies text immediately after selecting with mouse"
                },
                state.draft.copy_on_select,
                if state.draft.copy_on_select {
                    "On"
                } else {
                    "Off"
                },
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.draft.copy_on_select = !state.draft.copy_on_select;
                state.dirty = true;
            }
            cy += 66.0;

            if draw_toggle_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Recortar espacios al pegar"
                } else {
                    "Trim trailing spaces on paste"
                },
                if es {
                    "Limpia espacios y saltos de línea finales en pegados multilínea"
                } else {
                    "Removes trailing whitespace from pasted text"
                },
                state.draft.trim_paste,
                if state.draft.trim_paste { "On" } else { "Off" },
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.draft.trim_paste = !state.draft.trim_paste;
                state.dirty = true;
            }
            cy += 66.0;

            if draw_toggle_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Copiar y pegar con Ctrl+C / Ctrl+V"
                } else {
                    "Copy and paste with Ctrl+C / Ctrl+V"
                },
                if es {
                    "Ctrl+C copia si hay selección (si no, envía SIGINT); Ctrl+V pega"
                } else {
                    "Ctrl+C copies when text is selected (else SIGINT); Ctrl+V pastes"
                },
                state.draft.ctrl_copy_paste,
                if state.draft.ctrl_copy_paste {
                    "On"
                } else {
                    "Off"
                },
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.draft.ctrl_copy_paste = !state.draft.ctrl_copy_paste;
                state.dirty = true;
            }
        }
        SettingsSection::Appearance => {
            let lang_lbl = match state.draft.language {
                Language::Es => "Español",
                Language::En => "English",
                Language::Ia => "Interlingua",
                Language::Eo => "Esperanto",
            };
            if draw_dropdown_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es { "Idioma" } else { "Language" },
                if es {
                    "Idioma de la interfaz"
                } else {
                    "UI display language"
                },
                lang_lbl,
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.dropdown = Some(SettingsDropdown::new(
                    DropdownKind::Language,
                    UiRect::new(bx, cy, body_w, 58.0),
                ));
            }
            cy += 66.0;
            let previous = state.draft.defaults.clone();
            draw_font_appearance(
                canvas,
                text,
                palette,
                &mut state.draft.defaults,
                bx,
                &mut cy,
                body_w,
                clip_top,
                clip_bot,
                input,
                clicked,
                es,
                &mut state.dirty,
                &mut state.dropdown,
            );
            for profile in &mut state.draft.profiles {
                if profile.font_face == previous.font_face {
                    profile.font_face = state.draft.defaults.font_face;
                }
                if profile.font_size == previous.font_size {
                    profile.font_size = state.draft.defaults.font_size;
                }
                if profile.opacity == previous.opacity {
                    profile.opacity = state.draft.defaults.opacity;
                }
            }
            let mut step_label = InlineStr::<16>::new();
            {
                use std::fmt::Write as _;
                let _ = write!(step_label, "{} pt", state.draft.font_size_step);
            }
            if let Some(delta) = draw_stepper_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es { "Paso del zoom" } else { "Zoom step" },
                "Ctrl++ / Ctrl+- / Ctrl+KP_Add / Ctrl+KP_Subtract",
                step_label.as_str(),
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.draft.font_size_step =
                    (i16::from(state.draft.font_size_step) + i16::from(delta)).clamp(1, 8) as u8;
                state.dirty = true;
            }
            cy += 66.0;
            // ArenaDE's native terminal always uses Wayland frame callbacks.
            let backend = UiRect::new(bx, cy, body_w, 48.0);
            if backend.y >= clip_top && backend.bottom() <= clip_bot {
                draw_clipped(
                    canvas,
                    text,
                    if es {
                        "Servidor: Wayland (auto) · Sincronización: compositor"
                    } else {
                        "Display: Wayland (auto) · Frame sync: compositor"
                    },
                    backend,
                    palette.text_secondary,
                    12.0,
                    17.0,
                    TextAlign::Left,
                );
            }
            cy += 56.0;
            let theme_lbl = match state.draft.theme {
                AppTheme::Dark => {
                    if es {
                        "Oscuro"
                    } else {
                        "Dark"
                    }
                }
                AppTheme::Light => {
                    if es {
                        "Claro"
                    } else {
                        "Light"
                    }
                }
                AppTheme::System => {
                    if es {
                        "Sistema"
                    } else {
                        "System"
                    }
                }
            };
            if draw_dropdown_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Tema de la aplicación"
                } else {
                    "Application theme"
                },
                if es {
                    "Estilo Fluent de barra de títulos, pestañas y diálogos"
                } else {
                    "Fluent style for titlebar, tabs, and dialogs"
                },
                theme_lbl,
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.dropdown = Some(SettingsDropdown::new(
                    DropdownKind::Theme,
                    UiRect::new(bx, cy, body_w, 58.0),
                ));
            }
            cy += 66.0;

            let tw_lbl = match state.draft.tab_width_mode {
                TabWidthMode::Equal => {
                    if es {
                        "Igual"
                    } else {
                        "Equal"
                    }
                }
                TabWidthMode::TitleLength => {
                    if es {
                        "Longitud del título"
                    } else {
                        "Title length"
                    }
                }
                TabWidthMode::Compact => {
                    if es {
                        "Compacto"
                    } else {
                        "Compact"
                    }
                }
            };
            if draw_dropdown_card(
                canvas,
                text,
                palette,
                UiRect::new(bx, cy, body_w, 58.0),
                if es {
                    "Modo de ancho de pestaña"
                } else {
                    "Tab width mode"
                },
                if es {
                    "Cómo se distribuye el ancho en la barra superior"
                } else {
                    "How tab widths are sized"
                },
                tw_lbl,
                input,
                clicked,
                clip_top,
                clip_bot,
            ) {
                state.dropdown = Some(SettingsDropdown::new(
                    DropdownKind::TabWidth,
                    UiRect::new(bx, cy, body_w, 58.0),
                ));
            }
        }
        SettingsSection::ColorSchemes => {
            let def_guid = state.draft.default_profile;
            let active_scheme = state
                .draft
                .profile_by_guid(def_guid.as_str())
                .map(|p| p.color_scheme)
                .unwrap_or(state.draft.defaults.color_scheme);
            let schemes_len = state.draft.schemes.len();
            for i in 0..schemes_len {
                let sch = &state.draft.schemes[i];
                let card_r = UiRect::new(bx, cy, body_w, 62.0);
                if card_r.bottom() >= clip_top && card_r.y <= clip_bot {
                    let is_cur = sch
                        .name
                        .as_str()
                        .eq_ignore_ascii_case(active_scheme.as_str());
                    canvas.fill_rounded_rect(card_r, 6.0, palette.card_bg);
                    canvas.stroke_rounded_rect(
                        card_r,
                        6.0,
                        1.0,
                        if is_cur {
                            palette.accent
                        } else {
                            palette.card_border
                        },
                    );
                    canvas.draw_text_aligned(
                        text,
                        sch.name.as_str(),
                        UiRect::new(card_r.x + 14.0, card_r.y + 6.0, 220.0, 22.0),
                        palette.text_primary,
                        13.0,
                        18.0,
                        TextAlign::Left,
                    );
                    // Swatches
                    for (c_idx, &[r, g, b]) in sch.ansi.iter().enumerate() {
                        let sx = card_r.x + 14.0 + c_idx as f32 * 16.0;
                        canvas.fill_rounded_rect(
                            UiRect::new(sx, card_r.y + 34.0, 12.0, 14.0),
                            2.0,
                            ColorRgba::rgb(r, g, b),
                        );
                    }
                    let apply_r = UiRect::new(card_r.right() - 140.0, card_r.y + 15.0, 126.0, 32.0);
                    let hov = !ui_blocked && apply_r.contains(px, py);
                    canvas.fill_rounded_rect(
                        apply_r,
                        4.0,
                        if is_cur {
                            palette.accent
                        } else if hov {
                            palette.control_hover
                        } else {
                            palette.control_bg
                        },
                    );
                    canvas.stroke_rounded_rect(apply_r, 4.0, 1.0, palette.control_border);
                    canvas.draw_text_aligned(
                        text,
                        if is_cur {
                            if es {
                                "Activo"
                            } else {
                                "Active"
                            }
                        } else if es {
                            "Usar esquema"
                        } else {
                            "Set active"
                        },
                        apply_r,
                        if is_cur {
                            palette.text_on_accent
                        } else {
                            palette.text_primary
                        },
                        12.0,
                        16.0,
                        TextAlign::Center,
                    );
                    if clicked && hov {
                        let name = sch.name;
                        if let Some(p) = state.draft.profile_by_guid_mut(def_guid.as_str()) {
                            p.color_scheme = name;
                        }
                        state.draft.defaults.color_scheme = name;
                        state.dirty = true;
                    }
                }
                cy += 70.0;
            }
        }
        SettingsSection::Actions => {
            let rows: &[(&str, &str)] = &[
                ("Nueva pestaña (Zsh)", "Ctrl+Shift+T"),
                ("Abrir perfil 1..9", "Ctrl+Shift+1..9"),
                ("Duplicar pestaña", "Ctrl+Shift+D"),
                ("Dividir panel (Auto)", "Alt+Shift+D"),
                ("Dividir panel (Derecha / Abajo)", "Alt+Shift++ / -"),
                (
                    "Mover foco / Redimensionar panel",
                    "Alt+Flechas / Alt+Shift+Flechas",
                ),
                ("Cerrar panel / pestaña", "Ctrl+Shift+W"),
                ("Paleta de comandos", "Ctrl+Shift+P"),
                ("Buscar", "Ctrl+Shift+F"),
                ("Configuración / JSON", "Ctrl+, / Ctrl+Shift+,"),
                ("Copiar / Pegar", "Ctrl+C / V · +Shift"),
                ("Zoom (+/- / 0)", "Ctrl++ / - / 0"),
            ];
            for &(act, sc) in rows {
                let card_r = UiRect::new(bx, cy, body_w, 42.0);
                if card_r.bottom() >= clip_top && card_r.y <= clip_bot {
                    canvas.fill_rounded_rect(card_r, 6.0, palette.card_bg);
                    canvas.stroke_rounded_rect(card_r, 6.0, 1.0, palette.card_border);
                    draw_clipped(
                        canvas,
                        text,
                        act,
                        UiRect::new(card_r.x + 14.0, card_r.y, card_r.w - 190.0, card_r.h),
                        palette.text_primary,
                        12.5,
                        17.0,
                        TextAlign::Left,
                    );
                    let badge_r = UiRect::new(card_r.right() - 172.0, card_r.y + 9.0, 158.0, 24.0);
                    canvas.fill_rounded_rect(badge_r, 4.0, palette.key_badge_bg);
                    canvas.stroke_rounded_rect(badge_r, 4.0, 1.0, palette.key_badge_border);
                    canvas.draw_text_aligned(
                        text,
                        sc,
                        badge_r,
                        palette.text_secondary,
                        11.0,
                        15.0,
                        TextAlign::Center,
                    );
                }
                cy += 48.0;
            }
        }
        SettingsSection::ProfileDefaults => {
            let previous_font = state.draft.defaults.font_face;
            draw_profile_editor(
                canvas,
                text,
                palette,
                &mut state.draft.defaults,
                bx,
                cy,
                body_w,
                clip_top,
                clip_bot,
                input,
                clicked,
                es,
                &mut state.dirty,
                &mut state.dropdown,
            );
            if state.draft.defaults.font_face != previous_font {
                for profile in &mut state.draft.profiles {
                    if profile.font_face == previous_font {
                        profile.font_face = state.draft.defaults.font_face;
                    }
                }
            }
        }
        SettingsSection::Profile(idx) => {
            if let Some(prof) = state.draft.profiles.get_mut(idx) {
                draw_profile_editor(
                    canvas,
                    text,
                    palette,
                    prof,
                    bx,
                    cy,
                    body_w,
                    clip_top,
                    clip_bot,
                    input,
                    clicked,
                    es,
                    &mut state.dirty,
                    &mut state.dropdown,
                );
            }
        }
    }

    // Bottom Save / Discard Bar
    let footer_r = UiRect::new(
        nav_r.right(),
        area.bottom() - FOOTER_H,
        content_r.w,
        FOOTER_H,
    );
    canvas.fill_rect(footer_r, palette.settings_bg);
    canvas.draw_line(
        footer_r.x,
        footer_r.y + 0.5,
        footer_r.right(),
        footer_r.y + 0.5,
        1.0,
        palette.tab_border,
    );

    if state.dirty {
        canvas.draw_text_aligned(
            text,
            if es {
                "Cambios sin guardar"
            } else {
                "Unsaved changes"
            },
            UiRect::new(footer_r.x + 28.0, footer_r.y, 200.0, footer_r.h),
            palette.warning,
            12.0,
            16.0,
            TextAlign::Left,
        );
    }

    let save_r = UiRect::new(footer_r.right() - 124.0, footer_r.y + 12.0, 96.0, 32.0);
    let disc_r = UiRect::new(save_r.x - 122.0, footer_r.y + 12.0, 112.0, 32.0);

    let disc_hov = !ui_blocked && disc_r.contains(px, py);
    canvas.fill_rounded_rect(
        disc_r,
        4.0,
        if disc_hov {
            palette.control_hover
        } else {
            palette.control_bg
        },
    );
    canvas.stroke_rounded_rect(disc_r, 4.0, 1.0, palette.control_border);
    canvas.draw_text_aligned(
        text,
        if es { "Descartar" } else { "Discard" },
        disc_r,
        palette.text_primary,
        12.5,
        17.0,
        TextAlign::Center,
    );
    if clicked && disc_hov {
        action = SettingsAction::Discard;
    }

    let save_hov = !ui_blocked && save_r.contains(px, py);
    canvas.fill_rounded_rect(
        save_r,
        4.0,
        if save_hov {
            ColorRgba::rgb(
                palette.accent.r.saturating_add(15),
                palette.accent.g.saturating_add(15),
                palette.accent.b.saturating_add(15),
            )
        } else {
            palette.accent
        },
    );
    canvas.draw_text_aligned(
        text,
        if es { "Guardar" } else { "Save" },
        save_r,
        palette.text_on_accent,
        12.5,
        17.0,
        TextAlign::Center,
    );
    if clicked && save_hov {
        action = SettingsAction::Save;
    }

    if !ui_blocked {
        draw_settings_dropdown(
            canvas,
            text,
            palette,
            state,
            area,
            input,
            es,
            dropdown_was_open,
            bump,
        );
    }
    action
}

#[allow(clippy::too_many_arguments)]
fn draw_font_appearance(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    prof: &mut Profile,
    bx: f32,
    cy: &mut f32,
    body_w: f32,
    clip_top: f32,
    clip_bot: f32,
    input: &InputState,
    clicked: bool,
    es: bool,
    dirty: &mut bool,
    dropdown: &mut Option<SettingsDropdown>,
) {
    let mut y = *cy;
    if draw_dropdown_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, y, body_w, 58.0),
        if es {
            "Familia de fuente"
        } else {
            "Font family"
        },
        if es {
            "Pulsa para buscar y elegir una fuente del sistema"
        } else {
            "Click to search and choose a system font"
        },
        prof.font_face.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        *dropdown = Some(SettingsDropdown::new(
            DropdownKind::Font,
            UiRect::new(bx, y, body_w, 58.0),
        ));
    }
    y += 66.0;

    let mut sz_lbl = InlineStr::<16>::new();
    {
        use std::fmt::Write as _;
        let _ = write!(sz_lbl, "{} pt", prof.font_size);
    }
    if let Some(delta) = draw_stepper_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, y, body_w, 58.0),
        if es { "Tamaño de fuente" } else { "Font size" },
        prof.font_face.as_str(),
        sz_lbl.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        prof.font_size = (i16::from(prof.font_size) + i16::from(delta)).clamp(8, 32) as u8;
        *dirty = true;
    }
    y += 66.0;

    let mut opacity = InlineStr::<16>::new();
    {
        use std::fmt::Write as _;
        let _ = write!(opacity, "{}%", prof.opacity);
    }
    if let Some(delta) = draw_stepper_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, y, body_w, 58.0),
        if es {
            "Transparencia del fondo"
        } else {
            "Background opacity"
        },
        if es {
            "Opacidad (20%..100%)"
        } else {
            "Opacity (20%..100%)"
        },
        opacity.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        prof.opacity = (i16::from(prof.opacity) + i16::from(delta) * 5).clamp(20, 100) as u8;
        *dirty = true;
    }
    *cy = y + 66.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_profile_editor(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    prof: &mut Profile,
    bx: f32,
    mut cy: f32,
    body_w: f32,
    clip_top: f32,
    clip_bot: f32,
    input: &InputState,
    clicked: bool,
    es: bool,
    dirty: &mut bool,
    dropdown: &mut Option<SettingsDropdown>,
) {
    // Commandline info card
    let info_r = UiRect::new(bx, cy, body_w, 58.0);
    if info_r.bottom() >= clip_top && info_r.y <= clip_bot {
        canvas.fill_rounded_rect(info_r, 6.0, palette.card_bg);
        canvas.stroke_rounded_rect(info_r, 6.0, 1.0, palette.card_border);
        canvas.draw_text_aligned(
            text,
            if es {
                "Línea de comandos"
            } else {
                "Command line"
            },
            UiRect::new(info_r.x + 16.0, info_r.y + 8.0, 220.0, 20.0),
            palette.text_primary,
            13.0,
            18.0,
            TextAlign::Left,
        );
        draw_clipped(
            canvas,
            text,
            prof.commandline.as_str(),
            UiRect::new(info_r.x + 16.0, info_r.y + 30.0, info_r.w - 32.0, 20.0),
            palette.text_secondary,
            12.0,
            16.0,
            TextAlign::Left,
        );
    }
    cy += 66.0;

    if draw_dropdown_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es {
            "Combinación de colores"
        } else {
            "Color scheme"
        },
        if es {
            "Paleta ANSI y fondo del panel"
        } else {
            "ANSI palette and background"
        },
        prof.color_scheme.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        *dropdown = Some(SettingsDropdown::new(
            DropdownKind::Scheme,
            UiRect::new(bx, cy, body_w, 58.0),
        ));
    }
    cy += 66.0;

    if draw_dropdown_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es {
            "Familia de fuente"
        } else {
            "Font family"
        },
        if es {
            "Pulsa para buscar y elegir una fuente del sistema"
        } else {
            "Click to search and choose a system font"
        },
        prof.font_face.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        *dropdown = Some(SettingsDropdown::new(
            DropdownKind::Font,
            UiRect::new(bx, cy, body_w, 58.0),
        ));
    }
    cy += 66.0;

    let mut sz_lbl = InlineStr::<16>::new();
    {
        use std::fmt::Write as _;
        let _ = write!(sz_lbl, "{} pt", prof.font_size);
    }
    if let Some(delta) = draw_stepper_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es { "Tamaño de fuente" } else { "Font size" },
        prof.font_face.as_str(),
        sz_lbl.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        prof.font_size = (i16::from(prof.font_size) + i16::from(delta)).clamp(8, 32) as u8;
        *dirty = true;
    }
    cy += 66.0;

    if draw_dropdown_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es {
            "Forma del cursor"
        } else {
            "Cursor shape"
        },
        if es {
            "Estilo de cursor en el terminal"
        } else {
            "Terminal cursor appearance"
        },
        prof.cursor_shape.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        *dropdown = Some(SettingsDropdown::new(
            DropdownKind::Cursor,
            UiRect::new(bx, cy, body_w, 58.0),
        ));
    }
    cy += 66.0;

    let mut op_lbl = InlineStr::<16>::new();
    {
        use std::fmt::Write as _;
        let _ = write!(op_lbl, "{}%", prof.opacity);
    }
    if let Some(delta) = draw_stepper_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es {
            "Opacidad de fondo"
        } else {
            "Background opacity"
        },
        if es {
            "Transparencia del fondo (20%..100%)"
        } else {
            "Window transparency (20%..100%)"
        },
        op_lbl.as_str(),
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        prof.opacity = (i16::from(prof.opacity) + i16::from(delta) * 5).clamp(20, 100) as u8;
        *dirty = true;
    }
    cy += 66.0;

    if draw_toggle_card(
        canvas,
        text,
        palette,
        UiRect::new(bx, cy, body_w, 58.0),
        if es {
            "Habilitar Acrylic"
        } else {
            "Enable Acrylic material"
        },
        if es {
            "Desenfoque de fondo del compositor Wayland"
        } else {
            "Wayland compositor backdrop blur"
        },
        prof.use_acrylic,
        if prof.use_acrylic { "On" } else { "Off" },
        input,
        clicked,
        clip_top,
        clip_bot,
    ) {
        prof.use_acrylic = !prof.use_acrylic;
        *dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_card(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    rect: UiRect,
    title: &str,
    desc: &str,
    on: bool,
    state_lbl: &str,
    input: &InputState,
    clicked: bool,
    clip_top: f32,
    clip_bot: f32,
) -> bool {
    if rect.bottom() < clip_top || rect.y > clip_bot {
        return false;
    }
    canvas.fill_rounded_rect(rect, 6.0, palette.card_bg);
    canvas.stroke_rounded_rect(rect, 6.0, 1.0, palette.card_border);
    draw_clipped(
        canvas,
        text,
        title,
        UiRect::new(rect.x + 16.0, rect.y + 8.0, rect.w - 140.0, 22.0),
        palette.text_primary,
        13.0,
        18.0,
        TextAlign::Left,
    );
    draw_clipped(
        canvas,
        text,
        desc,
        UiRect::new(rect.x + 16.0, rect.y + 30.0, rect.w - 140.0, 18.0),
        palette.text_secondary,
        11.5,
        16.0,
        TextAlign::Left,
    );

    let pill_r = UiRect::new(rect.right() - 62.0, rect.y + 18.0, 44.0, 22.0);
    let hit_r = UiRect::new(rect.right() - 120.0, rect.y + 10.0, 108.0, 38.0);
    let hov = hit_r.contains(input.pointer_pos.0, input.pointer_pos.1);
    canvas.draw_text_aligned(
        text,
        state_lbl,
        UiRect::new(rect.right() - 120.0, rect.y + 18.0, 50.0, 22.0),
        palette.text_secondary,
        12.0,
        16.0,
        TextAlign::Right,
    );
    canvas.fill_rounded_rect(
        pill_r,
        11.0,
        if on {
            palette.accent
        } else {
            palette.control_bg
        },
    );
    if !on {
        canvas.stroke_rounded_rect(pill_r, 11.0, 1.0, palette.control_border);
    }
    let knob_x = if on {
        pill_r.right() - 11.0
    } else {
        pill_r.x + 11.0
    };
    canvas.fill_circle(
        knob_x,
        pill_r.y + 11.0,
        7.0,
        if on {
            palette.text_on_accent
        } else {
            palette.text_secondary
        },
    );
    clicked && hov
}

#[allow(clippy::too_many_arguments)]
fn draw_dropdown_card(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    rect: UiRect,
    title: &str,
    desc: &str,
    value: &str,
    input: &InputState,
    clicked: bool,
    clip_top: f32,
    clip_bot: f32,
) -> bool {
    if rect.bottom() < clip_top || rect.y > clip_bot {
        return false;
    }
    canvas.fill_rounded_rect(rect, 6.0, palette.card_bg);
    canvas.stroke_rounded_rect(rect, 6.0, 1.0, palette.card_border);
    draw_clipped(
        canvas,
        text,
        title,
        UiRect::new(rect.x + 16.0, rect.y + 8.0, rect.w - 200.0, 22.0),
        palette.text_primary,
        13.0,
        18.0,
        TextAlign::Left,
    );
    draw_clipped(
        canvas,
        text,
        desc,
        UiRect::new(rect.x + 16.0, rect.y + 30.0, rect.w - 200.0, 18.0),
        palette.text_secondary,
        11.5,
        16.0,
        TextAlign::Left,
    );

    let btn_r = UiRect::new(rect.right() - 172.0, rect.y + 13.0, 156.0, 32.0);
    let hov = btn_r.contains(input.pointer_pos.0, input.pointer_pos.1);
    canvas.fill_rounded_rect(
        btn_r,
        4.0,
        if hov {
            palette.control_hover
        } else {
            palette.control_bg
        },
    );
    canvas.stroke_rounded_rect(btn_r, 4.0, 1.0, palette.control_border);
    draw_clipped(
        canvas,
        text,
        value,
        UiRect::new(btn_r.x + 10.0, btn_r.y, btn_r.w - 30.0, btn_r.h),
        palette.text_primary,
        12.5,
        17.0,
        TextAlign::Left,
    );
    draw_wt_icon(
        canvas,
        WtIcon::ChevronDown,
        UiRect::new(btn_r.right() - 24.0, btn_r.y + 8.0, 16.0, 16.0),
        palette.text_secondary,
    );
    clicked && hov && input.pointer_pos.1 >= clip_top && input.pointer_pos.1 <= clip_bot
}

#[allow(clippy::too_many_arguments)]
fn draw_stepper_card(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    rect: UiRect,
    title: &str,
    desc: &str,
    value: &str,
    input: &InputState,
    clicked: bool,
    clip_top: f32,
    clip_bot: f32,
) -> Option<i8> {
    if rect.bottom() < clip_top || rect.y > clip_bot {
        return None;
    }
    canvas.fill_rounded_rect(rect, 6.0, palette.card_bg);
    canvas.stroke_rounded_rect(rect, 6.0, 1.0, palette.card_border);
    draw_clipped(
        canvas,
        text,
        title,
        UiRect::new(rect.x + 16.0, rect.y + 8.0, rect.w - 180.0, 22.0),
        palette.text_primary,
        13.0,
        18.0,
        TextAlign::Left,
    );
    draw_clipped(
        canvas,
        text,
        desc,
        UiRect::new(rect.x + 16.0, rect.y + 30.0, rect.w - 180.0, 18.0),
        palette.text_secondary,
        11.5,
        16.0,
        TextAlign::Left,
    );

    let minus_r = UiRect::new(rect.right() - 140.0, rect.y + 13.0, 32.0, 32.0);
    let val_r = UiRect::new(minus_r.right() + 4.0, rect.y + 13.0, 56.0, 32.0);
    let plus_r = UiRect::new(val_r.right() + 4.0, rect.y + 13.0, 32.0, 32.0);

    for (r, lbl) in [(minus_r, "-"), (plus_r, "+")] {
        let hov = r.contains(input.pointer_pos.0, input.pointer_pos.1);
        canvas.fill_rounded_rect(
            r,
            4.0,
            if hov {
                palette.control_hover
            } else {
                palette.control_bg
            },
        );
        canvas.stroke_rounded_rect(r, 4.0, 1.0, palette.control_border);
        canvas.draw_text_aligned(
            text,
            lbl,
            r,
            palette.text_primary,
            14.0,
            18.0,
            TextAlign::Center,
        );
    }
    canvas.draw_text_aligned(
        text,
        value,
        val_r,
        palette.text_primary,
        12.5,
        17.0,
        TextAlign::Center,
    );

    if clicked {
        if minus_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
            return Some(-1);
        }
        if plus_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
            return Some(1);
        }
    }
    None
}

pub(crate) fn draw_about_dialog(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    win_w: f32,
    win_h: f32,
    input: &InputState,
    lang: Language,
) -> bool {
    let es = matches!(lang, Language::Es);
    canvas.fill_rect(
        UiRect::new(0.0, 0.0, win_w, win_h),
        ColorRgba::rgba(0, 0, 0, 120),
    );
    let dlg_w = 420.0_f32.min(win_w - 32.0);
    let dlg_h = 210.0;
    let dlg = UiRect::new(
        ((win_w - dlg_w) * 0.5).round(),
        ((win_h - dlg_h) * 0.5).round(),
        dlg_w,
        dlg_h,
    );
    canvas.draw_drop_shadow(dlg, 8.0, 16.0, 130);
    canvas.fill_rounded_rect(dlg, 8.0, palette.flyout_bg);
    canvas.stroke_rounded_rect(dlg, 8.0, 1.0, palette.flyout_border);

    canvas.draw_text_aligned(
        text,
        "rx-terminal",
        UiRect::new(dlg.x + 24.0, dlg.y + 20.0, dlg.w - 48.0, 26.0),
        palette.text_primary,
        18.0,
        24.0,
        TextAlign::Left,
    );
    let body = if es {
        "ArenaDE Terminal (Windows 11 Fluent Edition)\nSafe Rust • Wayland CSD + Acrylic • Zsh / Bash / PowerShell\nConfiguración: ~/.config/arenade/terminal/settings.json"
    } else {
        "ArenaDE Terminal (Windows 11 Fluent Edition)\nSafe Rust • Wayland CSD + Acrylic • Zsh / Bash / PowerShell\nSettings: ~/.config/arenade/terminal/settings.json"
    };
    canvas.draw_text_wrapped(
        text,
        body,
        UiRect::new(dlg.x + 24.0, dlg.y + 58.0, dlg.w - 48.0, 84.0),
        palette.text_secondary,
        12.5,
        19.0,
        TextAlign::Left,
        4,
    );

    let ok_r = UiRect::new(dlg.right() - 116.0, dlg.bottom() - 52.0, 92.0, 32.0);
    let ok_hov = ok_r.contains(input.pointer_pos.0, input.pointer_pos.1);
    canvas.fill_rounded_rect(
        ok_r,
        4.0,
        if ok_hov {
            palette.accent
        } else {
            palette.control_bg
        },
    );
    canvas.stroke_rounded_rect(ok_r, 4.0, 1.0, palette.control_border);
    canvas.draw_text_aligned(
        text,
        if es { "Cerrar" } else { "Close" },
        ok_r,
        if ok_hov {
            palette.text_on_accent
        } else {
            palette.text_primary
        },
        12.5,
        17.0,
        TextAlign::Center,
    );
    input.pointer_just_released
        && (ok_hov || !dlg.contains(input.pointer_pos.0, input.pointer_pos.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_keyboard_confirmation_and_cancellation_do_not_click_through() {
        let mut text = TextEngine::new();
        let mut state = SettingsUiState::from_settings(&WtSettings::default(), &text);
        let mut canvas = SurfaceCanvas::new(1100, 800).unwrap();
        let palette = WtPalette::new(true);
        let area = UiRect::new(0.0, 0.0, 1100.0, 800.0);
        let card = UiRect::new(268.0, 62.0, 768.0, 58.0);
        let bump = Bump::new();
        state.dropdown = Some(SettingsDropdown::new(DropdownKind::Language, card));
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &InputState::new(),
            true,
            false,
            &bump,
        );
        let original = state.draft.language;
        let down = InputState {
            key_down: true,
            ..InputState::new()
        };
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &down,
            true,
            true,
            &bump,
        );
        assert_eq!(state.draft.language, original);
        assert!(!state.dirty);
        let escape = InputState {
            key_escape: true,
            ..InputState::new()
        };
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &escape,
            true,
            true,
            &bump,
        );
        assert!(!state.dropdown_open());
        assert_eq!(state.draft.language, original);

        state.dropdown = Some(SettingsDropdown::new(DropdownKind::Language, card));
        let target = if original == Language::Es { 1 } else { 0 };
        state.dropdown.as_mut().unwrap().selected = target;
        state.dropdown.as_mut().unwrap().initialized = true;
        let enter = InputState {
            key_enter: true,
            ..InputState::new()
        };
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &enter,
            true,
            true,
            &bump,
        );
        assert!(!state.dropdown_open());
        assert!(state.dirty);
        assert_eq!(
            state.draft.language,
            if target == 1 {
                Language::En
            } else {
                Language::Es
            }
        );

        state.dirty = false;
        state.dropdown = Some(SettingsDropdown::new(DropdownKind::Theme, card));
        let outside = InputState {
            pointer_pos: (10.0, 10.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        let section = state.section;
        draw_settings_tab(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &outside,
            Language::Es,
            false,
            &bump,
        );
        assert!(!state.dropdown_open());
        assert_eq!(state.section, section);
        assert!(!state.dirty);
    }

    #[test]
    fn font_selector_updates_inherited_profiles_and_roundtrips() {
        let mut text = TextEngine::new();
        let settings = WtSettings::default();
        let mut state = SettingsUiState::from_settings(&settings, &text);
        state.section = SettingsSection::ProfileDefaults;
        state.fonts = vec![InlineStr::from_str_truncate("DejaVu Sans Mono")];
        state.draft.profiles[0].font_face = InlineStr::from_str_truncate("Custom Mono");
        let bump = Bump::new();
        let input = InputState {
            pointer_pos: (900.0, 220.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        let mut canvas = SurfaceCanvas::new(1100, 800).unwrap();
        let palette = WtPalette::new(true);
        draw_settings_tab(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            UiRect::new(0.0, 0.0, 1100.0, 800.0),
            &input,
            Language::Es,
            false,
            &bump,
        );
        assert!(state.dropdown_open());
        assert!(!state.dirty);
        let popup_input = InputState {
            pointer_pos: (900.0, 290.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        draw_settings_tab(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            UiRect::new(0.0, 0.0, 1100.0, 800.0),
            &popup_input,
            Language::Es,
            false,
            &bump,
        );
        assert!(!state.dropdown_open());
        assert!(state.dirty);
        assert_eq!(state.draft.defaults.font_face.as_str(), "DejaVu Sans Mono");
        assert_eq!(state.draft.profiles[0].font_face.as_str(), "Custom Mono");
        for profile in state.draft.profiles.iter().skip(1) {
            assert_eq!(profile.font_face.as_str(), "DejaVu Sans Mono");
        }
        let restored = WtSettings::from_json_str(&state.draft.to_json_string()).unwrap();
        assert_eq!(restored.defaults.font_face, state.draft.defaults.font_face);
        assert_eq!(restored.profiles, state.draft.profiles);
    }

    #[test]
    fn font_selector_search_filters_and_selects_with_keyboard() {
        let mut text = TextEngine::new();
        let settings = WtSettings::default();
        let mut state = SettingsUiState::from_settings_with_fonts(
            &settings,
            vec![
                InlineStr::from_str_truncate("Arial"),
                InlineStr::from_str_truncate("Hack Nerd Font"),
                InlineStr::from_str_truncate("JetBrainsMono Nerd Font"),
                InlineStr::from_str_truncate("Noto Sans"),
            ],
        );
        let mut canvas = SurfaceCanvas::new(1100, 800).unwrap();
        let palette = WtPalette::new(true);
        let area = UiRect::new(0.0, 0.0, 1100.0, 800.0);
        let card = UiRect::new(268.0, 128.0, 768.0, 58.0);
        let bump = Bump::new();
        state.dropdown = Some(SettingsDropdown::new(DropdownKind::Font, card));

        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &InputState::new(),
            true,
            false,
            &bump,
        );
        assert!(state.dropdown_open());

        let mut no_match = InputState::new();
        no_match.typed_text = InlineStr::from_str_truncate("zzz");
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &no_match,
            true,
            true,
            &bump,
        );
        assert!(state.dropdown_open());
        assert!(state.dropdown.as_ref().unwrap().filtered.is_empty());

        for _ in 0..3 {
            let bs = InputState {
                key_backspace: true,
                ..InputState::new()
            };
            draw_settings_dropdown(
                &mut canvas,
                &mut text,
                &palette,
                &mut state,
                area,
                &bs,
                true,
                true,
                &bump,
            );
        }

        let mut type_mono = InputState::new();
        type_mono.typed_text = InlineStr::from_str_truncate("mono");
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &type_mono,
            true,
            true,
            &bump,
        );
        let filtered = &state.dropdown.as_ref().unwrap().filtered;
        assert_eq!(filtered, &[2]);

        let enter = InputState {
            key_enter: true,
            ..InputState::new()
        };
        draw_settings_dropdown(
            &mut canvas,
            &mut text,
            &palette,
            &mut state,
            area,
            &enter,
            true,
            true,
            &bump,
        );
        assert!(!state.dropdown_open());
        assert!(state.dirty);
        assert_eq!(
            state.draft.defaults.font_face.as_str(),
            "JetBrainsMono Nerd Font"
        );
    }
}
