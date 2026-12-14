#![forbid(unsafe_code)]

//! Native movable Wayland "Opciones de carpeta" window (`rx-fm --folder-options`).

use core_arena::{Bump, InlineStr};
use core_ui::{
    draw_fluent_icon, draw_fluent_popup_surface, run_xdg_app_csd, ButtonVariant, ButtonWidget,
    FluentIcon, InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect,
    WindowCommand, XdgAppHandler, XdgWindowConfig,
};

use crate::model::FmOptions;
use crate::theme_win11::FmPalette;

const OPEN_TARGET_LABELS: [&str; 3] = ["Inicio", "Este equipo", "Carpeta personal"];

const VIEW_OPTION_COUNT: usize = 11;

struct FolderOptionsWindow {
    saved: FmOptions,
    draft: FmOptions,
    tab: u8,
    dropdown_open: bool,
    view_scroll: usize,
    view_selected: usize,
    status_msg: InlineStr<64>,
    pending_cmd: Option<WindowCommand>,
}

impl FolderOptionsWindow {
    fn new() -> Self {
        let loaded = FmOptions::load();
        Self {
            saved: loaded,
            draft: loaded,
            tab: 0,
            dropdown_open: false,
            view_scroll: 0,
            view_selected: 0,
            status_msg: InlineStr::new(),
            pending_cmd: None,
        }
    }

    fn save_draft(&mut self) -> bool {
        self.draft.open_home_on_startup = self.draft.open_target == 0;
        match self.draft.save() {
            Ok(()) => {
                self.saved = self.draft;
                self.status_msg = InlineStr::from_str_truncate("Opciones guardadas");
                true
            }
            Err(err) => {
                self.status_msg = InlineStr::from_str_truncate(&err);
                false
            }
        }
    }

    fn view_row(&self, idx: usize) -> (&'static str, bool) {
        match idx {
            0 => (
                "Mostrar archivos, carpetas y unidades ocultos",
                self.draft.show_hidden,
            ),
            1 => (
                "Mostrar siempre carpetas antes que archivos",
                self.draft.dirs_first,
            ),
            2 => (
                "Ocultar las extensiones de archivo para tipos conocidos",
                !self.draft.show_extensions,
            ),
            3 => (
                "Reducir espacio entre elementos (vista compacta)",
                self.draft.compact_view,
            ),
            4 => (
                "Usar las casillas para seleccionar elementos",
                self.draft.show_checkboxes,
            ),
            5 => ("Mostrar barra de estado", self.draft.show_status_bar),
            6 => (
                "Mostrar la ruta completa en la barra de título",
                self.draft.show_full_path_title,
            ),
            7 => ("Mostrar Panel de navegación", self.draft.show_nav_pane),
            8 => ("Expandir a carpeta abierta", self.draft.sidebar_flags[4]),
            9 => ("Mostrar bibliotecas", self.draft.sidebar_flags[2]),
            _ => ("Mostrar este equipo", self.draft.sidebar_flags[0]),
        }
    }

    fn toggle_view_row(&mut self, idx: usize) {
        match idx {
            0 => self.draft.show_hidden = !self.draft.show_hidden,
            1 => self.draft.dirs_first = !self.draft.dirs_first,
            2 => self.draft.show_extensions = !self.draft.show_extensions,
            3 => self.draft.compact_view = !self.draft.compact_view,
            4 => self.draft.show_checkboxes = !self.draft.show_checkboxes,
            5 => self.draft.show_status_bar = !self.draft.show_status_bar,
            6 => self.draft.show_full_path_title = !self.draft.show_full_path_title,
            7 => self.draft.show_nav_pane = !self.draft.show_nav_pane,
            8 => self.draft.sidebar_flags[4] = !self.draft.sidebar_flags[4],
            9 => self.draft.sidebar_flags[2] = !self.draft.sidebar_flags[2],
            10 => self.draft.sidebar_flags[0] = !self.draft.sidebar_flags[0],
            _ => {}
        }
    }
}

fn draw_radio(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    palette: &FmPalette,
    rect: UiRect,
    label: &str,
    selected: bool,
) -> bool {
    let hov = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
    if hov {
        canvas.fill_rounded_rect(rect, 5.0, palette.row_hover_bg);
    }
    let outer = UiRect::new(rect.x + 6.0, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0);
    canvas.draw_rounded_box_sdf(
        outer,
        8.0,
        Some((
            if selected {
                palette.accent
            } else {
                palette.card_bg
            },
            if selected {
                palette.accent
            } else {
                palette.card_bg
            },
        )),
        1.0,
        Some(if selected {
            palette.accent
        } else {
            palette.border_subtle
        }),
    );
    if selected {
        let inner = UiRect::new(outer.x + 5.0, outer.y + 5.0, 6.0, 6.0);
        canvas.fill_rounded_rect(inner, 3.0, palette.text_on_accent);
    }
    canvas.draw_text_system_sans(
        text,
        label,
        UiRect::new(outer.right() + 10.0, rect.y, rect.w - 36.0, rect.h),
        palette.text_primary,
        12.5,
        17.0,
        TextAlign::Left,
    );
    hov && input.pointer_just_released
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    palette: &FmPalette,
    theme: &Theme,
    rect: UiRect,
    label: &str,
    checked: bool,
) -> bool {
    let hov = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
    if hov {
        canvas.fill_rounded_rect(rect, 5.0, palette.row_hover_bg);
    }
    let box_r = UiRect::new(rect.x + 6.0, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0);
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
    canvas.draw_text_system_sans(
        text,
        label,
        UiRect::new(box_r.right() + 10.0, rect.y, rect.w - 36.0, rect.h),
        palette.text_primary,
        12.5,
        17.0,
        TextAlign::Left,
    );
    hov && input.pointer_just_released
}

fn draw_section_card(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &FmPalette,
    rect: UiRect,
    title: &str,
) {
    canvas.draw_rounded_box_sdf(
        rect,
        6.0,
        Some((palette.card_bg, palette.card_bg)),
        1.0,
        Some(palette.border_subtle),
    );
    canvas.draw_text_system_sans(
        text,
        title,
        UiRect::new(rect.x + 12.0, rect.y + 8.0, rect.w - 24.0, 18.0),
        palette.text_secondary,
        11.5,
        16.0,
        TextAlign::Left,
    );
}

fn clear_recent_history() {
    if let Some(home) = std::env::var_os("HOME") {
        let xbel = std::path::PathBuf::from(home).join(".local/share/recently-used.xbel");
        let _ = std::fs::write(
            xbel,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"/>\n",
        );
    }
}

impl XdgAppHandler for FolderOptionsWindow {
    fn take_window_command(&mut self) -> Option<WindowCommand> {
        self.pending_cmd.take()
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.dropdown_open {
                self.dropdown_open = false;
                return true;
            }
            return false;
        }
        if input.key_tab {
            self.dropdown_open = false;
            self.tab = (self.tab + 1) % 3;
        }

        let palette = FmPalette::from_theme(theme);
        canvas.clear_window(palette.flyout_bg);

        let win_w = canvas.width() as f32;
        let win_h = canvas.height() as f32;
        let close_r = UiRect::new(win_w - 40.0, 10.0, 28.0, 28.0);
        let close_hov = close_r.contains(input.pointer_pos.0, input.pointer_pos.1);

        if input.pointer_just_pressed
            && input.pointer_pos.1 < 44.0
            && !close_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.pending_cmd = Some(WindowCommand::StartMove);
        }

        if close_hov {
            canvas.fill_rounded_rect(close_r, 5.0, palette.row_hover_bg);
            if input.pointer_just_released {
                return false;
            }
        }
        draw_fluent_icon(
            canvas,
            FluentIcon::CloseX,
            UiRect::new(close_r.x + 6.0, close_r.y + 6.0, 16.0, 16.0),
            palette.text_secondary,
            palette.accent,
        );
        canvas.draw_text_system_sans(
            text,
            "Opciones de carpeta",
            UiRect::new(18.0, 12.0, (win_w - 64.0).max(40.0), 24.0),
            palette.text_primary,
            15.0,
            20.0,
            TextAlign::Left,
        );

        let tab_y = 48.0;
        let tab_h = 30.0;
        let tab_labels = ["General", "Ver", "Buscar"];
        let tab_w = 88.0;
        for (i, label) in tab_labels.iter().enumerate() {
            let tr = UiRect::new(16.0 + i as f32 * (tab_w + 4.0), tab_y, tab_w, tab_h);
            let active = self.tab as usize == i;
            let hov = tr.contains(input.pointer_pos.0, input.pointer_pos.1);
            if active {
                canvas.fill_rounded_rect(tr, 5.0, palette.card_bg);
            } else if hov {
                canvas.fill_rounded_rect(tr, 5.0, palette.row_hover_bg);
            }
            canvas.draw_text_system_sans(
                text,
                label,
                tr,
                if active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                },
                12.5,
                17.0,
                TextAlign::Center,
            );
            if active {
                canvas.fill_rect(
                    UiRect::new(tr.x + 18.0, tr.bottom() - 2.0, tr.w - 36.0, 2.0),
                    palette.accent,
                );
            }
            if hov && input.pointer_just_released {
                self.tab = i as u8;
                self.dropdown_open = false;
            }
        }
        canvas.fill_rect(
            UiRect::new(16.0, tab_y + tab_h + 2.0, win_w - 32.0, 1.0),
            palette.divider,
        );

        let content_x = 16.0;
        let content_w = win_w - 32.0;
        let mut cy = tab_y + tab_h + 12.0;
        let drop_r = UiRect::new(content_x + 190.0, cy, content_w - 190.0, 30.0);

        match self.tab {
            0 => {
                canvas.draw_text_system_sans(
                    text,
                    "Abrir el Explorador de archivos en:",
                    UiRect::new(content_x, cy, 184.0, 30.0),
                    palette.text_primary,
                    12.0,
                    16.0,
                    TextAlign::Left,
                );
                let drop_hov = drop_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                canvas.draw_rounded_box_sdf(
                    drop_r,
                    5.0,
                    Some((palette.input_bg, palette.input_bg)),
                    1.0,
                    Some(if self.dropdown_open || drop_hov {
                        palette.accent
                    } else {
                        palette.border_subtle
                    }),
                );
                let target_label = OPEN_TARGET_LABELS[self.draft.open_target.min(2) as usize];
                canvas.draw_text_system_sans(
                    text,
                    target_label,
                    UiRect::new(drop_r.x + 10.0, drop_r.y, drop_r.w - 32.0, drop_r.h),
                    palette.text_primary,
                    12.5,
                    17.0,
                    TextAlign::Left,
                );
                draw_fluent_icon(
                    canvas,
                    FluentIcon::ChevronDown,
                    UiRect::new(drop_r.right() - 22.0, drop_r.y + 8.0, 14.0, 14.0),
                    palette.text_secondary,
                    palette.accent,
                );
                if drop_hov && input.pointer_just_released {
                    self.dropdown_open = !self.dropdown_open;
                }
                cy += 40.0;

                let sec1 = UiRect::new(content_x, cy, content_w, 92.0);
                draw_section_card(canvas, text, &palette, sec1, "Examinar carpetas");
                if !self.dropdown_open {
                    if draw_radio(
                        canvas,
                        text,
                        input,
                        &palette,
                        UiRect::new(sec1.x + 12.0, sec1.y + 30.0, sec1.w - 24.0, 26.0),
                        "Abrir todas las carpetas en la misma ventana",
                        !self.draft.open_each_folder_new_window,
                    ) {
                        self.draft.open_each_folder_new_window = false;
                    }
                    if draw_radio(
                        canvas,
                        text,
                        input,
                        &palette,
                        UiRect::new(sec1.x + 12.0, sec1.y + 58.0, sec1.w - 24.0, 26.0),
                        "Abrir cada carpeta en ventanas diferentes",
                        self.draft.open_each_folder_new_window,
                    ) {
                        self.draft.open_each_folder_new_window = true;
                    }
                }
                cy += 100.0;

                let sec2 = UiRect::new(content_x, cy, content_w, 92.0);
                draw_section_card(
                    canvas,
                    text,
                    &palette,
                    sec2,
                    "Acciones al hacer clic en un elemento",
                );
                if !self.dropdown_open {
                    if draw_radio(
                        canvas,
                        text,
                        input,
                        &palette,
                        UiRect::new(sec2.x + 12.0, sec2.y + 30.0, sec2.w - 24.0, 26.0),
                        "Un solo clic para abrirlo (señalar para seleccionarlo)",
                        self.draft.single_click_open,
                    ) {
                        self.draft.single_click_open = true;
                    }
                    if draw_radio(
                        canvas,
                        text,
                        input,
                        &palette,
                        UiRect::new(sec2.x + 12.0, sec2.y + 58.0, sec2.w - 24.0, 26.0),
                        "Doble clic para abrirlo (un clic para seleccionarlo)",
                        !self.draft.single_click_open,
                    ) {
                        self.draft.single_click_open = false;
                    }
                }
                cy += 100.0;

                let sec3 = UiRect::new(content_x, cy, content_w, 128.0);
                draw_section_card(canvas, text, &palette, sec3, "Privacidad");
                if !self.dropdown_open {
                    if draw_checkbox(
                        canvas,
                        text,
                        input,
                        &palette,
                        theme,
                        UiRect::new(sec3.x + 12.0, sec3.y + 30.0, sec3.w - 24.0, 26.0),
                        "Mostrar archivos usados recientemente",
                        self.draft.show_recent_files,
                    ) {
                        self.draft.show_recent_files = !self.draft.show_recent_files;
                    }
                    if draw_checkbox(
                        canvas,
                        text,
                        input,
                        &palette,
                        theme,
                        UiRect::new(sec3.x + 12.0, sec3.y + 58.0, sec3.w - 24.0, 26.0),
                        "Mostrar carpetas usadas frecuentemente",
                        self.draft.show_frequent_folders,
                    ) {
                        self.draft.show_frequent_folders = !self.draft.show_frequent_folders;
                    }
                    canvas.draw_text_system_sans(
                        text,
                        "Borrar el historial del Explorador de archivos",
                        UiRect::new(sec3.x + 16.0, sec3.y + 92.0, sec3.w - 116.0, 26.0),
                        palette.text_secondary,
                        12.0,
                        16.0,
                        TextAlign::Left,
                    );
                    if (ButtonWidget {
                        rect: UiRect::new(sec3.right() - 94.0, sec3.y + 90.0, 82.0, 28.0),
                        label: "Borrar",
                        variant: ButtonVariant::Normal,
                        focused: false,
                        disabled: false,
                    })
                    .show(canvas, text, input, theme)
                    .clicked
                    {
                        clear_recent_history();
                        self.status_msg = InlineStr::from_str_truncate("Historial borrado");
                    }
                }
                cy += 136.0;
            }
            1 => {
                canvas.draw_text_system_sans(
                    text,
                    "Configuración avanzada:",
                    UiRect::new(content_x, cy, content_w, 20.0),
                    palette.text_primary,
                    12.5,
                    17.0,
                    TextAlign::Left,
                );
                cy += 24.0;
                let list_r = UiRect::new(content_x, cy, content_w, 336.0);
                canvas.draw_rounded_box_sdf(
                    list_r,
                    6.0,
                    Some((palette.card_bg, palette.card_bg)),
                    1.0,
                    Some(palette.border_subtle),
                );
                let row_h = 30.0;
                let visible = ((list_r.h - 12.0) / row_h).floor().max(1.0) as usize;
                let max_scroll = VIEW_OPTION_COUNT.saturating_sub(visible);

                if input.key_down {
                    self.view_selected = (self.view_selected + 1).min(VIEW_OPTION_COUNT - 1);
                    if self.view_selected >= self.view_scroll + visible {
                        self.view_scroll = self.view_selected + 1 - visible;
                    }
                } else if input.key_up {
                    self.view_selected = self.view_selected.saturating_sub(1);
                    if self.view_selected < self.view_scroll {
                        self.view_scroll = self.view_selected;
                    }
                } else if input.key_space {
                    self.toggle_view_row(self.view_selected);
                }

                if list_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y.abs() > 0.1
                {
                    if input.scroll_delta_y < 0.0 {
                        self.view_scroll = (self.view_scroll + 1).min(max_scroll);
                    } else {
                        self.view_scroll = self.view_scroll.saturating_sub(1);
                    }
                }
                self.view_scroll = self.view_scroll.min(max_scroll);

                let end = (self.view_scroll + visible).min(VIEW_OPTION_COUNT);
                for (vis_i, idx) in (self.view_scroll..end).enumerate() {
                    let rr = UiRect::new(
                        list_r.x + 8.0,
                        list_r.y + 6.0 + vis_i as f32 * row_h,
                        list_r.w - 16.0,
                        row_h - 2.0,
                    );
                    if self.view_selected == idx {
                        canvas.fill_rounded_rect(rr, 4.0, palette.row_selected_bg);
                    }
                    let (label, checked) = self.view_row(idx);
                    if draw_checkbox(canvas, text, input, &palette, theme, rr, label, checked) {
                        self.view_selected = idx;
                        self.toggle_view_row(idx);
                    }
                }
                cy += 346.0;
            }
            _ => {
                let sec1 = UiRect::new(
                    content_x,
                    cy,
                    content_w,
                    126.0,
                );
                draw_section_card(
                    canvas,
                    text,
                    &palette,
                    sec1,
                    "Al buscar en ubicaciones no indizadas",
                );
                if draw_checkbox(
                    canvas,
                    text,
                    input,
                    &palette,
                    theme,
                    UiRect::new(sec1.x + 12.0, sec1.y + 30.0, sec1.w - 24.0, 28.0),
                    "Incluir directorios del sistema",
                    self.draft.search_include_system,
                ) {
                    self.draft.search_include_system = !self.draft.search_include_system;
                }
                if draw_checkbox(
                    canvas,
                    text,
                    input,
                    &palette,
                    theme,
                    UiRect::new(sec1.x + 12.0, sec1.y + 60.0, sec1.w - 24.0, 28.0),
                    "Incluir archivos comprimidos (ZIP, TAR...)",
                    self.draft.search_include_archives,
                ) {
                    self.draft.search_include_archives = !self.draft.search_include_archives;
                }
                if draw_checkbox(
                    canvas,
                    text,
                    input,
                    &palette,
                    theme,
                    UiRect::new(sec1.x + 12.0, sec1.y + 90.0, sec1.w - 24.0, 28.0),
                    "Buscar en nombres y contenido de archivo",
                    self.draft.search_file_contents,
                ) {
                    self.draft.search_file_contents = !self.draft.search_file_contents;
                }
                cy += 136.0;
            }
        }

        let restore_r = UiRect::new(win_w - 244.0, (win_h - 86.0).max(cy), 228.0, 28.0);
        if !self.dropdown_open
            && (ButtonWidget {
                rect: restore_r,
                label: "Restaurar valores predeterminados",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
        {
            self.draft = FmOptions::default();
            self.status_msg = InlineStr::from_str_truncate("Valores predeterminados restaurados");
        }

        if !self.status_msg.is_empty() {
            canvas.draw_text_system_sans(
                text,
                self.status_msg.as_str(),
                UiRect::new(16.0, win_h - 84.0, win_w - 270.0, 24.0),
                palette.text_secondary,
                11.5,
                16.0,
                TextAlign::Left,
            );
        }

        let btn_y = win_h - 46.0;
        let btn_w = 104.0;
        let ok_r = UiRect::new(win_w - 16.0 - btn_w * 3.0 - 16.0, btn_y, btn_w, 32.0);
        let cancel_r = UiRect::new(win_w - 16.0 - btn_w * 2.0 - 8.0, btn_y, btn_w, 32.0);
        let apply_r = UiRect::new(win_w - 16.0 - btn_w, btn_y, btn_w, 32.0);

        if (ButtonWidget {
            rect: ok_r,
            label: "Aceptar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.save_draft()
        {
            return false;
        }
        if (ButtonWidget {
            rect: cancel_r,
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            return false;
        }
        if (ButtonWidget {
            rect: apply_r,
            label: "Aplicar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: self.draft == self.saved,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.save_draft();
        }

        if self.dropdown_open {
            let pop_r = UiRect::new(drop_r.x - 4.0, drop_r.bottom() + 2.0, drop_r.w + 8.0, 102.0);
            draw_fluent_popup_surface(canvas, pop_r, theme);
            for (i, label) in OPEN_TARGET_LABELS.iter().enumerate() {
                let item_r = UiRect::new(
                    pop_r.x + 6.0,
                    pop_r.y + 6.0 + i as f32 * 30.0,
                    pop_r.w - 12.0,
                    28.0,
                );
                let hov = item_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if self.draft.open_target as usize == i {
                    canvas.fill_rounded_rect(item_r, 4.0, palette.row_selected_bg);
                } else if hov {
                    canvas.fill_rounded_rect(item_r, 4.0, palette.row_hover_bg);
                }
                canvas.draw_text_system_sans(
                    text,
                    label,
                    UiRect::new(item_r.x + 10.0, item_r.y, item_r.w - 20.0, item_r.h),
                    palette.text_primary,
                    12.5,
                    17.0,
                    TextAlign::Left,
                );
                if hov && input.pointer_just_released {
                    self.draft.open_target = i as u8;
                    self.draft.open_home_on_startup = i == 0;
                    self.dropdown_open = false;
                }
            }
            if input.pointer_just_pressed
                && !pop_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                && !drop_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                self.dropdown_open = false;
            }
        }

        core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, palette.flyout_border);
        true
    }
}

pub(crate) fn run_folder_options_window() {
    let cfg = XdgWindowConfig {
        title: "Opciones de carpeta",
        app_id: "rx-fm-options",
        width: 460,
        height: 540,
        resizable: false,
    };
    if let Err(err) = run_xdg_app_csd(cfg, FolderOptionsWindow::new()) {
        eprintln!("[rx-fm] folder-options window error: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::FolderOptionsWindow;

    #[test]
    fn folder_options_sidebar_rows_map_to_expected_flags() {
        let mut win = FolderOptionsWindow::new();
        win.draft.sidebar_flags = [true, false, false, false, false];

        assert_eq!(win.view_row(8), ("Expandir a carpeta abierta", false));
        assert_eq!(win.view_row(9), ("Mostrar bibliotecas", false));
        assert_eq!(win.view_row(10), ("Mostrar este equipo", true));

        win.toggle_view_row(8);
        assert!(win.draft.sidebar_flags[4]);
        assert!(win.draft.sidebar_flags[0]);

        win.toggle_view_row(9);
        assert!(win.draft.sidebar_flags[2]);

        win.toggle_view_row(10);
        assert!(!win.draft.sidebar_flags[0]);
    }
}
