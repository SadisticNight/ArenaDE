#![forbid(unsafe_code)]

//! Windows 11 right-hand `Details` and `Preview` panes for `rx-fm`.

use std::path::Path;

use core_arena::{Bump, CycleArena};
use core_ui::{InputState, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect};

use crate::fs_ops::{
    format_date_win11, format_size_human, icon_name_for_entry, type_label_for_entry,
};
use crate::model::{ActiveModal, Location, RightPaneMode};
use crate::theme_win11::{draw_fluent_icon, draw_pixmap_clipped, FluentIcon, FmPalette};
use crate::FmApp;

pub const RIGHT_PANE_W: f32 = 280.0;

#[allow(clippy::too_many_arguments)]
fn draw_pill_action_btn(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    icon: FluentIcon,
    label: &str,
    rect: UiRect,
    input: &InputState,
    theme: &Theme,
    palette: &FmPalette,
    blocked: bool,
) -> bool {
    let hovered = !blocked && rect.contains(input.pointer_pos.0, input.pointer_pos.1);
    let bg = if hovered {
        palette.row_hover_bg
    } else {
        palette.card_bg
    };
    canvas.draw_rounded_box_sdf(rect, 5.0, Some((bg, bg)), 1.0, Some(palette.card_border));
    draw_fluent_icon(
        canvas,
        icon,
        UiRect::new(rect.x + 10.0, rect.y + (rect.h - 14.0) * 0.5, 14.0, 14.0),
        palette.text_primary,
        palette.accent,
    );
    canvas.draw_text_aligned(
        text,
        label,
        UiRect::new(rect.x + 28.0, rect.y, (rect.w - 34.0).max(16.0), rect.h),
        palette.text_primary,
        (theme.font_size - 1.5).clamp(11.0, 13.0),
        theme.line_height,
        TextAlign::Left,
    );
    hovered && input.pointer_just_released
}

impl FmApp {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_right_pane(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        pane_r: UiRect,
        item_count: usize,
        ui_blocked: bool,
    ) {
        canvas.fill_rect(pane_r, palette.details_bg);
        canvas.fill_rect(
            UiRect::new(pane_r.x, pane_r.y, 1.0, pane_r.h),
            palette.divider,
        );

        let selected = if !self.tab().shows_directory_entries() {
            None
        } else if let Some(p) = self.multi_selected.first() {
            self.active_entries()
                .iter()
                .find(|(_, e)| Path::new(e.path.as_str()) == p.as_path())
                .map(|(_, e)| *e)
                .or_else(|| self.selected_entry())
        } else if self.selection_explicit {
            self.selected_entry()
        } else {
            None
        };

        let Some(entry) = selected else {
            if self.tab().location == Location::Home && self.right_pane == RightPaneMode::Details {
                let hero_h = 220.0_f32.min((pane_r.h * 0.42).max(96.0));
                let hero = UiRect::new(pane_r.x + 1.0, pane_r.y, pane_r.w - 1.0, hero_h);
                canvas.fill_rect(hero, palette.card_bg);
                let icon_size = 96.0_f32.min(hero.h - 24.0);
                self.draw_entry_icon(
                    canvas,
                    "go-home",
                    true,
                    UiRect::new(
                        hero.x + (hero.w - icon_size) * 0.5,
                        hero.y + (hero.h - icon_size) * 0.5,
                        icon_size,
                        icon_size,
                    ),
                    theme,
                );
                let inner = pane_r.inset(18.0);
                let title_y = hero.bottom() + 22.0;
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_fmt(bump, format_args!("Inicio ({item_count} elementos)")),
                    UiRect::new(inner.x, title_y, inner.w, 26.0),
                    palette.text_primary,
                    theme.font_size.clamp(13.0, 15.0),
                    theme.line_height,
                    TextAlign::Left,
                );
                let notice = UiRect::new(inner.x, title_y + 42.0, inner.w, 104.0);
                canvas.draw_rounded_box_sdf(
                    notice,
                    5.0,
                    Some((palette.details_bg, palette.details_bg)),
                    1.0,
                    Some(palette.card_border),
                );
                self.draw_entry_icon(
                    canvas,
                    "dialog-information",
                    false,
                    UiRect::new(
                        notice.x + 12.0,
                        notice.y + (notice.h - 16.0) * 0.5,
                        16.0,
                        16.0,
                    ),
                    theme,
                );
                canvas.draw_text_wrapped(
                    text,
                    "Selecciona un único archivo para obtener más información.",
                    UiRect::new(
                        notice.x + 40.0,
                        notice.y + 16.0,
                        (notice.w - 52.0).max(16.0),
                        notice.h - 24.0,
                    ),
                    palette.text_primary,
                    (theme.font_size - 1.0).clamp(12.0, 14.0),
                    theme.line_height,
                    TextAlign::Left,
                    4,
                );
                return;
            }
            let empty_r = pane_r.inset(18.0);
            let msg = match self.tab().location {
                Location::Home => "Inicio\n\nSelecciona un archivo reciente o carpeta anclada.",
                Location::ThisPc => "Este equipo\n\nMuestra tus unidades y carpetas principales.",
                _ => "Selecciona un único archivo para obtener más información.",
            };
            canvas.draw_text_wrapped(
                text,
                msg,
                UiRect::new(empty_r.x, empty_r.y + 24.0, empty_r.w, 80.0),
                palette.text_secondary,
                (theme.font_size - 1.5).clamp(11.0, 13.0),
                theme.line_height,
                TextAlign::Center,
                4,
            );
            return;
        };

        let entry_path = Path::new(entry.path.as_str());
        let icon_name = icon_name_for_entry(entry.name.as_str(), entry.is_dir);

        if self.right_pane == RightPaneMode::Preview {
            let preview_r = UiRect::new(
                pane_r.x + 12.0,
                pane_r.y + 14.0,
                (pane_r.w - 24.0).max(40.0),
                (pane_r.h - 28.0).max(60.0),
            );
            let (pm_opt, snap_opt, pending) = self.preview_cache.get(entry.path.as_str());
            let mut body_y = preview_r.y;
            if let Some(pm) = pm_opt {
                let stage_h = (preview_r.h * 0.58).clamp(120.0, 260.0);
                let stage_r = UiRect::new(preview_r.x, body_y, preview_r.w, stage_h);
                canvas.fill_rounded_rect(stage_r, 6.0, palette.card_bg);
                draw_pixmap_clipped(canvas, pm, stage_r.inset(8.0), stage_r);
                body_y += stage_h + 12.0;
            } else if let Some(snap) = snap_opt.filter(|s| s.text_lines_len > 0) {
                let box_h = (preview_r.h - 54.0).max(80.0);
                let box_r = UiRect::new(preview_r.x, body_y, preview_r.w, box_h);
                canvas.draw_rounded_box_sdf(
                    box_r,
                    6.0,
                    Some((palette.card_bg, palette.card_bg)),
                    1.0,
                    Some(palette.card_border),
                );
                let mut ly = box_r.y + 8.0;
                for text_line in &snap.text_lines[..snap.text_lines_len] {
                    if ly + 16.0 > box_r.y + box_r.h - 6.0 {
                        break;
                    }
                    let line_r = UiRect::new(box_r.x + 8.0, ly, (box_r.w - 16.0).max(20.0), 16.0);
                    let line = CycleArena::alloc_str(bump, text_line.as_str());
                    canvas.draw_text_mono(
                        text,
                        line,
                        line_r,
                        palette.text_primary,
                        10.5,
                        14.0,
                        TextAlign::Left,
                    );
                    ly += 16.0;
                }
                body_y += box_h + 10.0;
            } else {
                let stage_r = UiRect::new(preview_r.x, body_y, preview_r.w, 170.0);
                canvas.fill_rounded_rect(stage_r, 6.0, palette.card_bg);
                let ic_r = UiRect::new(
                    stage_r.x + (stage_r.w - 88.0) * 0.5,
                    stage_r.y + (stage_r.h - 88.0) * 0.5,
                    88.0,
                    88.0,
                );
                self.draw_entry_icon(canvas, icon_name, entry.is_dir, ic_r, theme);
                body_y += 182.0;
                let note = if pending {
                    "Cargando vista previa..."
                } else {
                    "No hay vista previa disponible."
                };
                canvas.draw_text_aligned(
                    text,
                    note,
                    UiRect::new(preview_r.x, body_y, preview_r.w, 22.0),
                    palette.text_secondary,
                    11.5,
                    theme.line_height,
                    TextAlign::Center,
                );
                body_y += 26.0;
            }
            if body_y + 24.0 < pane_r.y + pane_r.h {
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, entry.name.as_str()),
                    UiRect::new(preview_r.x, body_y, preview_r.w, 22.0),
                    palette.text_primary,
                    (theme.font_size - 1.0).clamp(11.5, 13.5),
                    theme.line_height,
                    TextAlign::Left,
                );
            }
            return;
        }

        // RightPaneMode::Details (matching 2026-11-25-13-07-19.png)
        let stage_r = UiRect::new(pane_r.x + 1.0, pane_r.y, (pane_r.w - 1.0).max(20.0), 174.0);
        canvas.fill_rect(stage_r, palette.card_bg);

        if !entry.is_dir {
            if let Some(pm) = self.thumbs.get(entry.path.as_str()) {
                draw_pixmap_clipped(
                    canvas,
                    pm,
                    UiRect::new(
                        stage_r.x + (stage_r.w - 112.0) * 0.5,
                        stage_r.y + (stage_r.h - 112.0) * 0.5,
                        112.0,
                        112.0,
                    ),
                    stage_r,
                );
            } else {
                let ic_r = UiRect::new(
                    stage_r.x + (stage_r.w - 92.0) * 0.5,
                    stage_r.y + (stage_r.h - 92.0) * 0.5,
                    92.0,
                    92.0,
                );
                self.draw_entry_icon(canvas, icon_name, entry.is_dir, ic_r, theme);
            }
        } else {
            let ic_r = UiRect::new(
                stage_r.x + (stage_r.w - 92.0) * 0.5,
                stage_r.y + (stage_r.h - 92.0) * 0.5,
                92.0,
                92.0,
            );
            self.draw_entry_icon(canvas, icon_name, true, ic_r, theme);
        }

        let inner_x = pane_r.x + 16.0;
        let inner_w = (pane_r.w - 32.0).max(40.0);
        let mut y = stage_r.y + stage_r.h + 14.0;

        // Small icon + bold name
        self.draw_entry_icon(
            canvas,
            icon_name,
            entry.is_dir,
            UiRect::new(inner_x, y + 2.0, 20.0, 20.0),
            theme,
        );
        let name_r = UiRect::new(inner_x + 28.0, y, (inner_w - 28.0).max(20.0), 24.0);
        canvas.draw_text_aligned_bold(
            text,
            CycleArena::alloc_str(bump, entry.name.as_str()),
            name_r,
            palette.text_primary,
            (theme.font_size).clamp(12.5, 15.0),
            theme.line_height,
            TextAlign::Left,
        );
        y += 32.0;

        // Share pill button
        let share_r = UiRect::new(inner_x, y, 108.0, 30.0);
        if draw_pill_action_btn(
            canvas,
            text,
            FluentIcon::Share,
            "Compartir",
            share_r,
            input,
            theme,
            palette,
            ui_blocked,
        ) {
            self.modal = ActiveModal::Share(vec![entry_path.to_path_buf()]);
        }
        y += 42.0;

        // Divider
        canvas.fill_rect(UiRect::new(inner_x, y, inner_w, 1.0), palette.divider);
        y += 14.0;

        // Details section heading
        canvas.draw_text_aligned_bold(
            text,
            "Detalles",
            UiRect::new(inner_x, y, inner_w, 22.0),
            palette.text_primary,
            (theme.font_size - 0.5).clamp(12.0, 14.0),
            theme.line_height,
            TextAlign::Left,
        );
        y += 28.0;

        let kind_lbl = type_label_for_entry(entry.name.as_str(), entry.is_dir, bump);
        let size_lbl = if entry.is_dir {
            "Carpeta"
        } else {
            format_size_human(entry.size_bytes, bump)
        };
        let parent_lbl = match entry.path.as_str().rfind('/') {
            Some(0) | None => "/",
            Some(pos) => CycleArena::alloc_str(bump, &entry.path.as_str()[..pos]),
        };
        let date_lbl = format_date_win11(entry.modified_secs, bump);

        let rows = [
            ("Tipo", kind_lbl),
            ("Tamaño", size_lbl),
            ("Ubicación", parent_lbl),
            ("Modificado", date_lbl),
        ];
        let lbl_col_w = 88.0;
        let val_col_w = (inner_w - lbl_col_w - 6.0).max(40.0);
        let row_font = (theme.font_size - 2.0).clamp(10.5, 12.0);
        for (k, v) in rows {
            if y + 22.0 > pane_r.y + pane_r.h - 46.0 {
                break;
            }
            canvas.draw_text_aligned(
                text,
                k,
                UiRect::new(inner_x, y, lbl_col_w, 20.0),
                palette.text_secondary,
                row_font,
                theme.line_height,
                TextAlign::Left,
            );
            canvas.draw_text_aligned(
                text,
                v,
                UiRect::new(inner_x + lbl_col_w + 6.0, y, val_col_w, 20.0),
                palette.text_primary,
                row_font,
                theme.line_height,
                TextAlign::Left,
            );
            y += 22.0;
        }

        y += 10.0;
        if y + 32.0 <= pane_r.y + pane_r.h - 8.0 {
            let props_r = UiRect::new(inner_x, y, 122.0, 30.0);
            if draw_pill_action_btn(
                canvas,
                text,
                FluentIcon::PropertiesWrench,
                "Propiedades",
                props_r,
                input,
                theme,
                palette,
                ui_blocked,
            ) {
                self.request_properties(entry_path);
            }
        }
    }
}
