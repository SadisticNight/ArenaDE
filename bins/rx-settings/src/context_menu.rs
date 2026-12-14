#![forbid(unsafe_code)]

use super::*;
use core_ui::context_menu::{DESCRIPTIONS, LABELS};

#[derive(Default)]
pub(super) struct ContextMenuPage {
    pub expanded: bool,
    pub scroll: usize,
}

impl SettingsApp {
    pub(super) fn draw_context_menu_page(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let mut rows = ArenaVec::new_in(bump);
        rows.push((usize::MAX,"Acciones de archivo","Las opciones disponibles en el menú contextual dependen del tipo de archivo seleccionado. Solo se mostrarán los elementos relevantes.",false,false));
        for i in 0..11 {
            if i == 6 {
                rows.push((usize::MAX, "Opciones adicionales", "", false, false));
            }
            rows.push((
                i,
                LABELS[i],
                DESCRIPTIONS[i],
                self.context_menu.flags[i],
                i != 7 && (i != 1 || self.context_menu.print_available),
            ));
            if i == 5 && self.context_page.expanded {
                rows.push((11,"Mostrar submenú de extensiones de aplicación","Cuando esta opción está activada, las extensiones que no están en el menú principal aparecen en un submenú. Cuando está desactivada, no aparecen en el menú contextual.",self.context_menu.submenu,true));
                if self.context_menu.extensions.is_empty() {
                    rows.push((
                        usize::MAX,
                        "No hay extensiones compatibles instaladas",
                        "",
                        false,
                        false,
                    ));
                }
                for (index, (_, extension)) in self.context_menu.extensions.iter().enumerate() {
                    rows.push((
                        12 + index,
                        CycleArena::alloc_str(bump, extension.label.as_str()),
                        "",
                        extension.promoted,
                        true,
                    ));
                }
            }
        }
        let usable_height = (area.h - 20.0).max(80.0);
        let row_height = |id: usize| if id == 7 { 112.0 } else { 80.0 };
        let mut tail_height = 0.0;
        let mut max_scroll = rows.len().saturating_sub(1);
        for (index, row) in rows.iter().enumerate().rev() {
            if tail_height + row_height(row.0) > usable_height {
                break;
            }
            tail_height += row_height(row.0);
            max_scroll = index;
        }
        if area.contains(input.pointer_pos.0, input.pointer_pos.1) && input.scroll_delta_y != 0.0 {
            self.context_page.scroll = if input.scroll_delta_y > 0.0 {
                self.context_page.scroll.saturating_add(1)
            } else {
                self.context_page.scroll.saturating_sub(1)
            };
        }
        if input.key_down {
            self.context_page.scroll = self.context_page.scroll.saturating_add(1);
        }
        if input.key_up {
            self.context_page.scroll = self.context_page.scroll.saturating_sub(1);
        }
        self.context_page.scroll = self.context_page.scroll.min(max_scroll);
        let mut chosen = None;
        let mut row_y = area.y;
        for &(id, label, description, checked, enabled) in
            rows.iter().skip(self.context_page.scroll)
        {
            let height = row_height(id);
            if row_y + height > area.y + usable_height {
                break;
            }
            let row = UiRect::new(area.x, row_y, area.w, height - 4.0);
            row_y += height;
            RectWidget::rounded_bordered(row, theme.bg_widget, theme.border, 7.0)
                .draw(canvas, theme);
            let fg = if enabled || id == usize::MAX {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            canvas.draw_text_wrapped(
                text,
                label,
                UiRect::new(row.x + 12.0, row.y + 7.0, (row.w - 150.0).max(60.0), 30.0),
                fg,
                12.5,
                14.0,
                TextAlign::Left,
                2,
            );
            if !description.is_empty() {
                canvas.draw_text_wrapped(
                    text,
                    description,
                    UiRect::new(
                        row.x + 12.0,
                        row.y + 39.0,
                        row.w - 24.0,
                        if id == 7 { 62.0 } else { 30.0 },
                    ),
                    theme.text_secondary,
                    10.0,
                    13.0,
                    TextAlign::Left,
                    if id == 7 { 4 } else { 2 },
                );
            }
            if id != usize::MAX {
                if id == 5 {
                    canvas.draw_text(
                        text,
                        if self.context_page.expanded {
                            "⌃"
                        } else {
                            "⌄"
                        },
                        UiRect::new(row.right() - 38.0, row.y + 10.0, 24.0, 24.0),
                        fg,
                        16.0,
                    );
                } else {
                    canvas.draw_text_aligned(
                        text,
                        if checked { "Activado" } else { "Desactivado" },
                        UiRect::new(row.right() - 142.0, row.y + 8.0, 90.0, 24.0),
                        fg,
                        11.0,
                        16.0,
                        TextAlign::Right,
                    );
                    let switch = UiRect::new(row.right() - 44.0, row.y + 11.0, 32.0, 18.0);
                    canvas.fill_rounded_rect(
                        switch,
                        9.0,
                        if checked { theme.accent } else { theme.border },
                    );
                    canvas.fill_rounded_rect(
                        UiRect::new(
                            switch.x + if checked { 16.0 } else { 2.0 },
                            switch.y + 2.0,
                            14.0,
                            14.0,
                        ),
                        7.0,
                        if checked { theme.text_on_accent } else { fg },
                    );
                }
                if enabled
                    && input.pointer_just_released
                    && row.contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    chosen = Some(id);
                }
            }
        }
        if max_scroll > 0 {
            canvas.draw_text(
                text,
                "Rueda o ↑/↓ para ver todas las opciones",
                UiRect::new(area.x, area.bottom() - 16.0, area.w, 16.0),
                theme.text_secondary,
                10.0,
            );
        }
        if let Some(id) = chosen {
            self.repaint_pending = true;
            self.context_menu.extension_page = 0;
            self.context_menu.main_extension_page = 0;
            match id {
                5 => self.context_page.expanded = !self.context_page.expanded,
                11 => self.context_menu.submenu = !self.context_menu.submenu,
                0..=10 => self.context_menu.flags[id] = !self.context_menu.flags[id],
                _ => {
                    if let Some((_, extension)) =
                        self.context_menu.extensions.iter_mut().nth(id - 12)
                    {
                        extension.promoted = !extension.promoted;
                    }
                }
            }
            if let Err(error) = self.context_menu.save() {
                self.status =
                    InlineStr::from_str_truncate(&format!("No se pudo guardar el menú: {error}"));
            }
        }
    }
}
