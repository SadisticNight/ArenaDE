#![forbid(unsafe_code)]

//! Windows 11 main content pane renderers (Home, Gallery, This PC, Network, ShellRoot,
//! and Directory views in all 8 Win11 layouts with grouping, checkboxes, and inline rename).

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    ColorRgba, InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect,
};

use crate::directory::EntryId;
use crate::fs_ops::{
    format_bytes_gb, format_date_win11, format_size_human, format_size_win11,
    group_label_for_entry, icon_name_for_entry, trash_files_dir, type_label_for_entry,
};
use crate::model::{
    CommandFlyout, DirEntrySlot, DragState, DropTarget, DropZoneSlot, GroupBy, HomeTab, Location,
    SortKey, ViewMode,
};
use crate::theme_win11::{
    draw_fluent_icon, draw_pixmap_clipped, draw_usage_bar_win11, FluentIcon, FmPalette,
};
use crate::udisks::{mount_udisks2, query_udisks2_devices};
use crate::FmApp;

#[derive(Copy, Clone)]
struct RenderSlot<'a> {
    is_header: bool,
    group_label: &'a str,
    collapsed: bool,
    abs_idx: usize,
    entry_id: Option<EntryId>,
}

impl FmApp {
    pub(crate) fn extend_file_selection(
        &mut self,
        ids: &[EntryId],
        destination: usize,
        additive: bool,
    ) {
        let focused = self.tab().selected_idx;
        let anchor = *self.last_anchor_idx.get_or_insert(focused);
        let anchor = anchor.min(ids.len().saturating_sub(1));
        if additive && !self.selection_explicit {
            self.multi_selected = self.effective_selected_paths();
        } else if !additive {
            self.multi_selected.clear();
        }
        for id in &ids[anchor.min(destination)..=anchor.max(destination)] {
            if let Some(entry) = self.active_entries().get(*id) {
                let path = Path::new(entry.path.as_str());
                if !self.multi_selected.iter().any(|selected| selected == path) {
                    self.multi_selected.push(path.to_path_buf());
                }
            }
        }
        self.selection_explicit = true;
    }

    pub(crate) fn move_file_focus(
        &mut self,
        ids: &[EntryId],
        destination: usize,
        input: &InputState,
    ) {
        if destination == self.tab().selected_idx {
            return;
        }
        if input.mod_shift {
            self.extend_file_selection(ids, destination, input.mod_ctrl);
        } else if input.mod_ctrl {
            // Preserve the selection while moving focus; Ctrl+Space toggles the focused file.
            if !self.selection_explicit {
                self.multi_selected = self.effective_selected_paths();
                self.selection_explicit = true;
            }
            self.last_anchor_idx = Some(destination);
        } else {
            self.multi_selected.clear();
            self.selection_explicit = false;
            self.last_anchor_idx = Some(destination);
        }
        self.tab_mut().selected_idx = destination;
    }

    fn entry_display_name<'a>(&self, entry: &'a DirEntrySlot, bump: &'a Bump) -> &'a str {
        if self.options.show_extensions || entry.is_dir {
            return CycleArena::alloc_str(bump, entry.name.as_str());
        }
        if !entry.display_name.is_empty() {
            return CycleArena::alloc_str(bump, entry.display_name.as_str());
        }
        let s = entry.name.as_str();
        if let Some(dot) = s.rfind('.') {
            if dot > 0 {
                return CycleArena::alloc_str(bump, &s[..dot]);
            }
        }
        CycleArena::alloc_str(bump, s)
    }

    pub(crate) fn is_group_collapsed(&self, label: &str) -> bool {
        self.groups_collapsed_by_default
            ^ self.collapsed_groups[..self.collapsed_groups_len]
                .iter()
                .any(|g| g.as_str() == label)
    }

    pub(crate) fn toggle_group_collapsed(&mut self, label: &str) {
        if let Some(pos) = self.collapsed_groups[..self.collapsed_groups_len]
            .iter()
            .position(|g| g.as_str() == label)
        {
            for i in pos..self.collapsed_groups_len.saturating_sub(1) {
                self.collapsed_groups[i] = self.collapsed_groups[i + 1];
            }
            self.collapsed_groups_len = self.collapsed_groups_len.saturating_sub(1);
            self.collapsed_groups[self.collapsed_groups_len].clear();
        } else if self.collapsed_groups_len < self.collapsed_groups.len() {
            self.collapsed_groups[self.collapsed_groups_len] = InlineStr::from_str_truncate(label);
            self.collapsed_groups_len += 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_checkbox_indicator(
        canvas: &mut SurfaceCanvas,
        rect: UiRect,
        checked: bool,
        palette: &FmPalette,
    ) {
        let fill = if checked {
            palette.accent
        } else {
            palette.content_bg
        };
        let border = if checked {
            palette.accent
        } else {
            palette.text_secondary
        };
        canvas.draw_rounded_box_sdf(rect, 3.0, Some((fill, fill)), 1.0, Some(border));
        if checked {
            draw_fluent_icon(
                canvas,
                FluentIcon::Checkmark,
                rect.inset(2.0),
                palette.text_on_accent,
                palette.text_on_accent,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_rename_box(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        label_r: UiRect,
        palette: &FmPalette,
        theme: &Theme,
        bump: &Bump,
        align: TextAlign,
    ) {
        let _ = bump;
        let Some(ref ren) = self.inline_rename else {
            return;
        };
        let txt = ren.value.as_str();
        let font_sz = (theme.font_size - 2.0).clamp(11.0, 13.0);
        let cell_w = font_sz * 0.62;
        let char_count = txt.chars().count();
        let needed_w = (char_count as f32 * cell_w + 16.0).max(label_r.w + 8.0);
        let box_w = needed_w.min(220.0);
        let box_x = match align {
            TextAlign::Center => label_r.x + (label_r.w - box_w) * 0.5,
            _ => label_r.x - 2.0,
        };
        let box_r = UiRect::new(box_x, label_r.y, box_w, label_r.h.max(24.0));
        self.inline_rename_rects[usize::from(self.split_view && self.split_focused)] = Some(box_r);
        canvas.draw_rounded_box_sdf(
            box_r,
            4.0,
            Some((palette.rename_bg, palette.rename_bg)),
            1.5,
            Some(palette.accent),
        );
        let text_w = (char_count as f32 * cell_w).min(box_r.w - 12.0);
        let start_x = match align {
            TextAlign::Center => box_r.x + ((box_r.w - text_w) * 0.5).max(6.0),
            _ => box_r.x + 6.0,
        };
        let sel_lo = ren.cursor.min(ren.anchor);
        let sel_hi = ren.cursor.max(ren.anchor);
        if sel_hi > sel_lo {
            let sx0 = start_x + sel_lo as f32 * cell_w;
            let sx1 = (start_x + sel_hi as f32 * cell_w).min(box_r.x + box_r.w - 4.0);
            if sx1 > sx0 {
                canvas.fill_rect(
                    UiRect::new(sx0, box_r.y + 3.0, sx1 - sx0, (box_r.h - 6.0).max(12.0)),
                    palette.rename_sel_bg,
                );
            }
        }
        let max_chars = ((box_r.w - (start_x - box_r.x) - 4.0) / cell_w).max(1.0) as usize;
        for (ci, ch) in txt.chars().take(max_chars).enumerate() {
            let cell_r = UiRect::new(start_x + ci as f32 * cell_w, box_r.y, cell_w, box_r.h);
            let is_sel = ci >= sel_lo && ci < sel_hi;
            let fg = if is_sel {
                palette.text_on_accent
            } else {
                palette.text_primary
            };
            let mut ch_buf = [0u8; 4];
            canvas.draw_text_mono(
                text,
                ch.encode_utf8(&mut ch_buf),
                cell_r,
                fg,
                font_sz,
                theme.line_height,
                TextAlign::Center,
            );
        }
        let caret_x = (start_x + ren.cursor as f32 * cell_w).min(box_r.x + box_r.w - 4.0);
        canvas.fill_rect(
            UiRect::new(caret_x, box_r.y + 4.0, 1.5, (box_r.h - 8.0).max(10.0)),
            palette.text_primary,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_vertical_scrollbar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        palette: &FmPalette,
        track: UiRect,
        total_rows: usize,
        visible_rows: usize,
        scroll_offset: &mut usize,
        scrollbar_id: u8,
        overlay_open: bool,
    ) {
        if total_rows <= visible_rows || track.h < 24.0 || track.w < 4.0 {
            if self
                .scrollbar_drag
                .is_some_and(|(id, _, _)| id == scrollbar_id)
            {
                self.scrollbar_drag = None;
            }
            return;
        }
        let _ = self.motion_regions.insert(track);
        let max_scroll = total_rows.saturating_sub(visible_rows).max(1);
        let current = (*scroll_offset).min(max_scroll);
        let thumb_h = ((visible_rows as f32 / total_rows as f32) * track.h).clamp(28.0, track.h);
        let travel = (track.h - thumb_h).max(1.0);
        let thumb_y = track.y + (current as f32 / max_scroll as f32) * travel;

        let hovered = !overlay_open && track.contains(input.pointer_pos.0, input.pointer_pos.1);
        let mut dragging = false;
        if let Some((id, grab_off, _)) = self.scrollbar_drag {
            if id == scrollbar_id {
                if input.pointer_pressed {
                    dragging = true;
                    let ratio =
                        ((input.pointer_pos.1 - grab_off - track.y) / travel).clamp(0.0, 1.0);
                    *scroll_offset = (ratio * max_scroll as f32).round() as usize;
                } else {
                    self.scrollbar_drag = None;
                }
            }
        } else if hovered && input.pointer_just_pressed {
            if input.pointer_pos.1 >= thumb_y && input.pointer_pos.1 <= thumb_y + thumb_h {
                self.scrollbar_drag =
                    Some((scrollbar_id, input.pointer_pos.1 - thumb_y, max_scroll));
            } else {
                let ratio =
                    ((input.pointer_pos.1 - thumb_h * 0.5 - track.y) / travel).clamp(0.0, 1.0);
                *scroll_offset = (ratio * max_scroll as f32).round() as usize;
                self.scrollbar_drag = Some((scrollbar_id, thumb_h * 0.5, max_scroll));
            }
            dragging = true;
        }

        let updated_current = (*scroll_offset).min(max_scroll);
        let draw_thumb_y = track.y + (updated_current as f32 / max_scroll as f32) * travel;
        let is_dark = palette.content_bg.r < 128;

        if hovered || dragging {
            let track_bg = if is_dark {
                ColorRgba::rgba(255, 255, 255, 16)
            } else {
                ColorRgba::rgba(0, 0, 0, 14)
            };
            canvas.fill_rounded_rect(track, track.w * 0.5, track_bg);
            let thumb_w = 6.0;
            let thumb_r = UiRect::new(
                track.right() - thumb_w - 2.0,
                draw_thumb_y,
                thumb_w,
                thumb_h,
            );
            let thumb_col = if dragging {
                if is_dark {
                    ColorRgba::rgba(255, 255, 255, 195)
                } else {
                    ColorRgba::rgba(0, 0, 0, 185)
                }
            } else if is_dark {
                ColorRgba::rgba(255, 255, 255, 150)
            } else {
                ColorRgba::rgba(0, 0, 0, 140)
            };
            canvas.fill_rounded_rect(thumb_r, thumb_w * 0.5, thumb_col);
        } else {
            let thumb_w = 4.0;
            let thumb_r = UiRect::new(
                track.right() - thumb_w - 2.0,
                draw_thumb_y,
                thumb_w,
                thumb_h,
            );
            let thumb_col = if is_dark {
                ColorRgba::rgba(255, 255, 255, 95)
            } else {
                ColorRgba::rgba(0, 0, 0, 90)
            };
            canvas.fill_rounded_rect(thumb_r, thumb_w * 0.5, thumb_col);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_group_header(
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        rect: UiRect,
        label: &str,
        collapsed: bool,
        palette: &FmPalette,
        theme: &Theme,
        hovered: bool,
    ) {
        if hovered {
            canvas.fill_rounded_rect(rect, 4.0, palette.row_hover_bg);
        }
        draw_fluent_icon(
            canvas,
            if collapsed {
                FluentIcon::ChevronRight
            } else {
                FluentIcon::ChevronDown
            },
            UiRect::new(rect.x + 2.0, rect.y + (rect.h - 14.0) * 0.5, 14.0, 14.0),
            palette.text_secondary,
            palette.accent,
        );
        let lbl_w = (label.chars().count() as f32 * 8.2 + 12.0).clamp(48.0, rect.w - 30.0);
        canvas.draw_text_aligned(
            text,
            label,
            UiRect::new(rect.x + 20.0, rect.y, lbl_w, rect.h),
            palette.group_header_fg,
            (theme.font_size - 0.5).clamp(12.0, 14.0),
            theme.line_height,
            TextAlign::Left,
        );
        let line_x = rect.x + 24.0 + lbl_w;
        if line_x + 12.0 < rect.x + rect.w {
            canvas.fill_rect(
                UiRect::new(
                    line_x,
                    rect.y + rect.h * 0.5,
                    rect.x + rect.w - line_x - 8.0,
                    1.0,
                ),
                palette.divider,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_main_content(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) -> usize {
        canvas.fill_rect(main_r, palette.content_bg);

        let loc = self.tab().location.clone();
        match loc {
            Location::Home if !self.tab().searching_home() => self.draw_home_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                is_dragging,
                dnd_pos,
                drag_copy,
                hovered_drop,
                overlay_open,
            ),
            Location::Gallery => self.draw_gallery_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                overlay_open,
            ),
            Location::ThisPc => self.draw_this_pc_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                is_dragging,
                dnd_pos,
                drag_copy,
                hovered_drop,
                overlay_open,
            ),
            Location::Network => self.draw_network_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                overlay_open,
            ),
            Location::ShellRoot => self.draw_shell_root_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                overlay_open,
            ),
            Location::Home | Location::Dir(_) | Location::Trash => self.draw_directory_view(
                canvas,
                text,
                input,
                theme,
                palette,
                bump,
                main_r,
                is_dragging,
                dnd_pos,
                drag_copy,
                hovered_drop,
                overlay_open,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_home_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) -> usize {
        let pad = 16.0;
        let inner = UiRect::new(
            main_r.x + pad,
            main_r.y + 10.0,
            (main_r.w - pad * 2.0).max(120.0),
            (main_r.h - 16.0).max(80.0),
        );
        let mut y = inner.y;
        let mut pointer_on_item = false;

        // Collapsible "Acceso rápido" header
        let qa_hdr = UiRect::new(inner.x, y, inner.w, 26.0);
        let qa_hov = !overlay_open && qa_hdr.contains(input.pointer_pos.0, input.pointer_pos.1);
        let qa_collapsed = self.is_group_collapsed("__home_qa");
        Self::draw_group_header(
            canvas,
            text,
            qa_hdr,
            "Acceso rápido",
            qa_collapsed,
            palette,
            theme,
            qa_hov,
        );
        if qa_hov && input.secondary_just_released && !is_dragging {
            self.open_flyout_at(
                CommandFlyout::HomeGroupContext { quick_access: true },
                UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                180.0,
                108.0,
            );
        }
        if qa_hov && input.pointer_just_released && !is_dragging {
            self.toggle_group_collapsed("__home_qa");
        }
        y += 32.0;

        let home = self.home_path.clone();
        let trash = self.trash_path.clone();
        let mut nav_target: Option<Location> = None;

        // Quick access pinned folders grid (Desktop + bookmarks)
        let mut qa_cards = ArenaVec::new_in(bump);
        for (_, b) in self.bookmarks.iter() {
            let p = Path::new(b.path.as_str());
            if p == home.join("Desktop").as_path() || b.is_bookmark {
                qa_cards.push(*b);
            }
        }
        if !qa_collapsed {
            let card_w = if self.view_mode == ViewMode::Content {
                inner.w
            } else {
                212.0
            };
            let card_h = 58.0;
            let gap = 10.0;
            let cols = ((inner.w + gap) / (card_w + gap)).floor().max(1.0) as usize;
            let mut col = 0usize;
            let mut cx = inner.x;
            for bm in qa_cards.iter() {
                if y + card_h > inner.y + inner.h - 100.0 {
                    break;
                }
                let card_r = UiRect::new(cx, y, card_w, card_h);
                let _ = self.motion_regions.insert(card_r);
                pointer_on_item |= card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let bm_path = Path::new(bm.path.as_str());
                let hovered =
                    !overlay_open && card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let drop_here = Self::eval_drop_zone(
                    &mut self.drop_zones,
                    self.drag.as_ref(),
                    false,
                    card_r,
                    DropTarget::dir(bm_path, bm.label.as_str()),
                    if is_dragging { dnd_pos } else { None },
                    drag_copy,
                    hovered_drop,
                );
                let context_selected = self.flyout.as_ref().is_some_and(|state| {
                    matches!(&state.kind, CommandFlyout::QuickAccessContext { path, .. } if *path == bm.path)
                });
                if drop_here || context_selected {
                    RectWidget::rounded_bordered(
                        card_r,
                        ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 60),
                        palette.accent,
                        6.0,
                    )
                    .draw(canvas, theme);
                } else if hovered {
                    canvas.fill_rounded_rect(card_r, 6.0, palette.row_hover_bg);
                }

                let ic_r = UiRect::new(card_r.x + 8.0, card_r.y + 8.0, 40.0, 40.0);
                self.draw_entry_icon(canvas, bm.icon, true, ic_r, theme);
                let title_r = UiRect::new(
                    card_r.x + 56.0,
                    card_r.y + 9.0,
                    (card_r.w - 80.0).max(20.0),
                    18.0,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, bm.label.as_str()),
                    title_r,
                    palette.text_primary,
                    (theme.font_size - 1.5).clamp(11.5, 13.0),
                    theme.line_height,
                    TextAlign::Left,
                );
                let sub_r = UiRect::new(
                    card_r.x + 56.0,
                    card_r.y + 28.0,
                    (card_r.w - 64.0).max(20.0),
                    16.0,
                );
                canvas.draw_text_aligned(
                    text,
                    "Almacenado localmente",
                    sub_r,
                    palette.text_secondary,
                    10.5,
                    theme.line_height,
                    TextAlign::Left,
                );
                draw_fluent_icon(
                    canvas,
                    FluentIcon::Pushpin,
                    UiRect::new(card_r.x + card_r.w - 21.0, card_r.y + 10.0, 13.0, 13.0),
                    palette.text_secondary,
                    palette.accent,
                );

                if hovered && input.secondary_just_released && !is_dragging {
                    self.open_flyout_at(
                        CommandFlyout::QuickAccessContext {
                            path: InlineStr::from_str_truncate(bm.path.as_str()),
                            submenu: None,
                        },
                        UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                        374.0,
                        380.0,
                    );
                }
                if hovered && input.pointer_just_released && !is_dragging {
                    let now = Instant::now();
                    if self.last_click.is_some_and(|(t, idx)| {
                        idx == bm_path.as_os_str().len() && now.duration_since(t).as_millis() <= 450
                    }) {
                        nav_target = Some(Location::Dir(bm_path.to_path_buf()));
                        self.last_click = None;
                    } else {
                        self.last_click = Some((now, bm_path.as_os_str().len()));
                    }
                }
                col += 1;
                if col >= cols {
                    col = 0;
                    cx = inner.x;
                    y += card_h + 8.0;
                } else {
                    cx += card_w + gap;
                }
            }
            if col > 0 {
                y += card_h + 12.0;
            }
        }

        // Bottom section pills: Recientes / Favoritos / Papelera
        y += 6.0;
        let pills_r = UiRect::new(inner.x, y, inner.w, 32.0);
        let mut px = pills_r.x + 18.0;
        for (tab_val, lbl, ic) in [
            (HomeTab::Recent, "Recientes", FluentIcon::RecentClock),
            (HomeTab::Favorites, "Favoritos", FluentIcon::StarOutline),
            (HomeTab::Trash, "Papelera", FluentIcon::Delete),
        ] {
            let pw = 104.0;
            let pr = UiRect::new(px, pills_r.y + 2.0, pw, 28.0);
            let active = self.home_tab == tab_val;
            let hov = !overlay_open && pr.contains(input.pointer_pos.0, input.pointer_pos.1);
            let bg = if active {
                palette.accent
            } else if hov {
                palette.row_hover_bg
            } else {
                palette.card_bg
            };
            let brd = if active {
                palette.accent
            } else {
                palette.card_border
            };
            canvas.draw_rounded_box_sdf(pr, 14.0, Some((bg, bg)), 1.0, Some(brd));
            let fg = if active {
                palette.text_on_accent
            } else {
                palette.text_primary
            };
            draw_fluent_icon(
                canvas,
                ic,
                UiRect::new(pr.x + 10.0, pr.y + 7.0, 14.0, 14.0),
                fg,
                fg,
            );
            canvas.draw_text_aligned(
                text,
                lbl,
                UiRect::new(pr.x + 28.0, pr.y, pw - 34.0, pr.h),
                fg,
                (theme.font_size - 1.5).clamp(11.0, 12.5),
                theme.line_height,
                TextAlign::Left,
            );
            if hov && input.secondary_just_released && !is_dragging {
                self.open_flyout_at(
                    CommandFlyout::HomeGroupContext {
                        quick_access: false,
                    },
                    UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                    180.0,
                    108.0,
                );
            }
            if hov && input.pointer_just_released && !is_dragging {
                self.home_tab = tab_val;
                self.tab_mut().selected_idx = 0;
                self.tab_mut().scroll_offset = 0;
            }
            px += pw + 8.0;
        }
        y += 38.0;

        let mut shown_count = qa_cards.len();
        let mut open_file: Option<PathBuf> = None;
        let recent_collapsed = self.is_group_collapsed("__home_recent");
        let recent_toggle = UiRect::new(inner.x, pills_r.y + 6.0, 16.0, 20.0);
        draw_fluent_icon(
            canvas,
            if recent_collapsed {
                FluentIcon::ChevronRight
            } else {
                FluentIcon::ChevronDown
            },
            recent_toggle,
            palette.text_secondary,
            palette.accent,
        );
        if !overlay_open
            && !is_dragging
            && input.pointer_just_released
            && recent_toggle.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.toggle_group_collapsed("__home_recent");
        }
        if !recent_collapsed {
            // Table Header: Nombre | Fecha de acceso | Ubicación del archivo
            let hdr_r = UiRect::new(inner.x + 18.0, y, (inner.w - 24.0).max(120.0), 26.0);
            let col_name_w = (hdr_r.w * 0.44).max(140.0);
            let col_date_w = (hdr_r.w * 0.24).max(110.0);
            let col_loc_w = (hdr_r.w - col_name_w - col_date_w).max(80.0);
            let h_font = 11.5;
            canvas.draw_text_aligned(
                text,
                "Nombre",
                UiRect::new(hdr_r.x + 8.0, hdr_r.y, col_name_w - 8.0, hdr_r.h),
                palette.text_secondary,
                h_font,
                theme.line_height,
                TextAlign::Left,
            );
            canvas.draw_text_aligned(
                text,
                "Fecha de acceso",
                UiRect::new(hdr_r.x + col_name_w, hdr_r.y, col_date_w, hdr_r.h),
                palette.text_secondary,
                h_font,
                theme.line_height,
                TextAlign::Left,
            );
            canvas.draw_text_aligned(
                text,
                "Ubicación del archivo",
                UiRect::new(
                    hdr_r.x + col_name_w + col_date_w,
                    hdr_r.y,
                    col_loc_w,
                    hdr_r.h,
                ),
                palette.text_secondary,
                h_font,
                theme.line_height,
                TextAlign::Left,
            );
            y += 28.0;

            // Table rows based on active HomeTab

            let query = CycleArena::alloc_str(bump, self.tab().query.as_str());
            let row_h = 28.0;

            match self.home_tab {
                HomeTab::Recent => {
                    let mut rows = ArenaVec::new_in(bump);
                    for (i, r) in self.recent_files.iter().enumerate() {
                        if !self.home_filter.matches_path(&r.path) {
                            continue;
                        }
                        if !crate::contains_ascii_ci(r.name.as_str(), query) {
                            continue;
                        }
                        rows.push(i);
                    }
                    shown_count += rows.len();
                    let rows_y = y;
                    let visible_rows =
                        ((inner.bottom() - rows_y) / row_h).floor().max(1.0) as usize;
                    let max_scroll = rows.len().saturating_sub(visible_rows);
                    let mut scroll = self.tab().scroll_offset.min(max_scroll);
                    let track = UiRect::new(
                        inner.right() - 10.0,
                        rows_y,
                        10.0,
                        (inner.bottom() - rows_y).max(0.0),
                    );
                    let on_scrollbar = rows.len() > visible_rows
                        && (track.contains(input.pointer_pos.0, input.pointer_pos.1)
                            || self.scrollbar_drag.is_some());
                    if !overlay_open && !is_dragging {
                        let mut selected =
                            self.tab().selected_idx.min(rows.len().saturating_sub(1));
                        if input.key_up {
                            selected = selected.saturating_sub(1);
                        } else if input.key_down {
                            selected = selected.saturating_add(1).min(rows.len().saturating_sub(1));
                        }
                        if input.key_up || input.key_down {
                            self.last_click = None;
                            if selected < scroll {
                                scroll = selected;
                            } else if selected >= scroll + visible_rows {
                                scroll = selected + 1 - visible_rows;
                            }
                        }
                        if main_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                            if input.scroll_delta_y > 0.0 {
                                scroll = scroll
                                    .saturating_add(input.scroll_delta_y.abs() as usize)
                                    .min(max_scroll);
                            } else if input.scroll_delta_y < 0.0 {
                                scroll = scroll.saturating_sub(input.scroll_delta_y.abs() as usize);
                            }
                        }
                        // Resolve the click before painting, so the same frame shows it.
                        if !on_scrollbar
                            && (input.pointer_just_pressed || input.pointer_just_released)
                            && input.pointer_pos.0 >= hdr_r.x
                            && input.pointer_pos.0 < hdr_r.right()
                            && input.pointer_pos.1 >= rows_y
                            && input.pointer_pos.1 < inner.bottom()
                        {
                            let row = scroll + ((input.pointer_pos.1 - rows_y) / row_h) as usize;
                            if row < rows.len() {
                                selected = row;
                            }
                        }
                        self.tab_mut().selected_idx = selected;
                        if input.key_enter {
                            if let Some(&ri) = rows.get(selected) {
                                let recent = &self.recent_files[ri];
                                if recent.is_dir {
                                    nav_target = Some(Location::Dir(recent.path.clone()));
                                } else {
                                    open_file = Some(recent.path.clone());
                                }
                            }
                        }
                    }
                    self.draw_vertical_scrollbar(
                        canvas,
                        input,
                        palette,
                        track,
                        rows.len(),
                        visible_rows,
                        &mut scroll,
                        4,
                        overlay_open,
                    );
                    self.tab_mut().scroll_offset = scroll;
                    for (vis, &ri) in rows.iter().enumerate().skip(scroll).take(visible_rows) {
                        let rec_name = self.recent_files[ri].name;
                        let rec_parent = self.recent_files[ri].parent_label;
                        let rec_is_dir = self.recent_files[ri].is_dir;
                        let rec_acc = self.recent_files[ri].accessed_secs;
                        let row_r = UiRect::new(hdr_r.x, y, hdr_r.w - 12.0, row_h);
                        let _ = self.motion_regions.insert(row_r);
                        pointer_on_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let hovered = !overlay_open
                            && !on_scrollbar
                            && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let selected = vis == self.tab().selected_idx;
                        if selected {
                            canvas.draw_rounded_box_sdf(
                                row_r,
                                4.0,
                                Some((palette.row_selected_bg, palette.row_selected_bg)),
                                1.0,
                                Some(palette.row_selected_border),
                            );
                        } else if hovered {
                            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
                        }
                        let ic = icon_name_for_entry(rec_name.as_str(), rec_is_dir);
                        self.draw_entry_icon(
                            canvas,
                            ic,
                            rec_is_dir,
                            UiRect::new(row_r.x + 8.0, row_r.y + 5.0, 18.0, 18.0),
                            theme,
                        );
                        canvas.draw_text_aligned(
                            text,
                            CycleArena::alloc_str(bump, rec_name.as_str()),
                            UiRect::new(
                                row_r.x + 32.0,
                                row_r.y,
                                (col_name_w - 36.0).max(40.0),
                                row_h,
                            ),
                            palette.text_primary,
                            12.0,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            format_date_win11(rec_acc, bump),
                            UiRect::new(row_r.x + col_name_w, row_r.y, col_date_w - 6.0, row_h),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            CycleArena::alloc_str(bump, rec_parent.as_str()),
                            UiRect::new(
                                row_r.x + col_name_w + col_date_w,
                                row_r.y,
                                col_loc_w,
                                row_h,
                            ),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        if hovered && input.secondary_just_released && !is_dragging {
                            self.tab_mut().selected_idx = vis;
                            let rec_path = self.recent_files[ri].path.clone();
                            let anchor =
                                UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0);
                            let flyout = if rec_is_dir {
                                CommandFlyout::FolderItemContext {
                                    path: InlineStr::from_str_truncate(&rec_path.to_string_lossy()),
                                    submenu: None,
                                }
                            } else {
                                CommandFlyout::RecentFileContext {
                                    path: InlineStr::from_str_truncate(&rec_path.to_string_lossy()),
                                    submenu: None,
                                }
                            };
                            self.open_flyout_at(flyout, anchor, 374.0, 420.0);
                        }
                        if hovered && input.pointer_just_released && !is_dragging {
                            self.tab_mut().selected_idx = vis;
                            let now = Instant::now();
                            if self.last_click.is_some_and(|(t, idx)| {
                                idx == 10_000 + vis && now.duration_since(t).as_millis() <= 450
                            }) {
                                let rec_path = self.recent_files[ri].path.clone();
                                if rec_is_dir {
                                    nav_target = Some(Location::Dir(rec_path));
                                } else {
                                    open_file = Some(rec_path);
                                }
                                self.last_click = None;
                            } else {
                                self.last_click = Some((now, 10_000 + vis));
                            }
                        }
                        y += row_h;
                    }
                }
                HomeTab::Favorites => {
                    for (vis, bm) in qa_cards.iter().enumerate() {
                        if y + row_h > inner.y + inner.h {
                            break;
                        }
                        if !crate::contains_ascii_ci(bm.label.as_str(), query) {
                            continue;
                        }
                        let row_r = UiRect::new(hdr_r.x, y, hdr_r.w, row_h);
                        pointer_on_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let hovered = !overlay_open
                            && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        if hovered {
                            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
                        }
                        self.draw_entry_icon(
                            canvas,
                            bm.icon,
                            true,
                            UiRect::new(row_r.x + 8.0, row_r.y + 5.0, 18.0, 18.0),
                            theme,
                        );
                        canvas.draw_text_aligned(
                            text,
                            CycleArena::alloc_str(bump, bm.label.as_str()),
                            UiRect::new(
                                row_r.x + 32.0,
                                row_r.y,
                                (col_name_w - 36.0).max(40.0),
                                row_h,
                            ),
                            palette.text_primary,
                            12.0,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            "Anclado",
                            UiRect::new(row_r.x + col_name_w, row_r.y, col_date_w - 6.0, row_h),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            CycleArena::alloc_str(bump, bm.path.as_str()),
                            UiRect::new(
                                row_r.x + col_name_w + col_date_w,
                                row_r.y,
                                col_loc_w,
                                row_h,
                            ),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        if hovered && input.pointer_just_released && !is_dragging {
                            let now = Instant::now();
                            if self.last_click.is_some_and(|(t, idx)| {
                                idx == 20_000 + vis && now.duration_since(t).as_millis() <= 450
                            }) {
                                nav_target = Some(Location::Dir(PathBuf::from(bm.path.as_str())));
                                self.last_click = None;
                            } else {
                                self.last_click = Some((now, 20_000 + vis));
                            }
                        }
                        y += row_h;
                    }
                    let mut open_fav: Option<PathBuf> = None;
                    for fav_i in 0..self.favorite_files.len() {
                        if y + row_h > inner.y + inner.h {
                            break;
                        }
                        let (is_dir, name, parent_str) = {
                            let fav_path = &self.favorite_files[fav_i];
                            let n = fav_path
                                .file_name()
                                .map(|n| n.to_string_lossy())
                                .unwrap_or_else(|| fav_path.to_string_lossy());
                            let p = fav_path
                                .parent()
                                .map(|p| p.to_string_lossy())
                                .unwrap_or_default();
                            (
                                fav_path.is_dir(),
                                CycleArena::alloc_str(bump, &n),
                                CycleArena::alloc_str(bump, &p),
                            )
                        };
                        if !crate::contains_ascii_ci(name, query) {
                            continue;
                        }
                        let row_r = UiRect::new(hdr_r.x, y, hdr_r.w, row_h);
                        pointer_on_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let hovered = !overlay_open
                            && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        if hovered {
                            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
                        }
                        self.draw_entry_icon(
                            canvas,
                            icon_name_for_entry(name, is_dir),
                            is_dir,
                            UiRect::new(row_r.x + 8.0, row_r.y + 5.0, 18.0, 18.0),
                            theme,
                        );
                        canvas.draw_text_aligned(
                            text,
                            name,
                            UiRect::new(
                                row_r.x + 32.0,
                                row_r.y,
                                (col_name_w - 36.0).max(40.0),
                                row_h,
                            ),
                            palette.text_primary,
                            12.0,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            "Favorito",
                            UiRect::new(row_r.x + col_name_w, row_r.y, col_date_w - 6.0, row_h),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        canvas.draw_text_aligned(
                            text,
                            parent_str,
                            UiRect::new(
                                row_r.x + col_name_w + col_date_w,
                                row_r.y,
                                col_loc_w,
                                row_h,
                            ),
                            palette.text_secondary,
                            11.5,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        if hovered && input.pointer_just_released && !is_dragging {
                            let now = Instant::now();
                            if self.last_click.is_some_and(|(t, idx)| {
                                idx == 30_000 + fav_i && now.duration_since(t).as_millis() <= 450
                            }) {
                                let fav_path = self.favorite_files[fav_i].clone();
                                if is_dir {
                                    nav_target = Some(Location::Dir(fav_path));
                                } else {
                                    open_fav = Some(fav_path);
                                }
                                self.last_click = None;
                            } else {
                                self.last_click = Some((now, 30_000 + fav_i));
                            }
                        }
                        y += row_h;
                    }
                    if let Some(fp) = open_fav {
                        crate::open_file_path(&fp);
                    }
                }
                HomeTab::Trash => {
                    canvas.draw_text_aligned(
                    text,
                    "Haz clic en Papelera en el panel izquierdo para ver o restaurar archivos eliminados.",
                    UiRect::new(hdr_r.x + 8.0, y + 6.0, hdr_r.w - 16.0, 26.0),
                    palette.text_secondary,
                    12.0,
                    theme.line_height,
                    TextAlign::Left,
                );
                    let open_tr = UiRect::new(hdr_r.x + 8.0, y + 38.0, 148.0, 28.0);
                    let hov =
                        !overlay_open && open_tr.contains(input.pointer_pos.0, input.pointer_pos.1);
                    canvas.draw_rounded_box_sdf(
                        open_tr,
                        5.0,
                        Some((
                            if hov {
                                palette.row_hover_bg
                            } else {
                                palette.card_bg
                            },
                            if hov {
                                palette.row_hover_bg
                            } else {
                                palette.card_bg
                            },
                        )),
                        1.0,
                        Some(palette.card_border),
                    );
                    canvas.draw_text_aligned(
                        text,
                        "Abrir Papelera",
                        open_tr,
                        palette.text_primary,
                        12.0,
                        theme.line_height,
                        TextAlign::Center,
                    );
                    if hov && input.pointer_just_released {
                        nav_target = Some(Location::Trash);
                    }
                }
            }
        }
        let _ = trash;

        if !overlay_open
            && !is_dragging
            && input.secondary_just_released
            && main_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            && !pointer_on_item
            && !qa_hdr.contains(input.pointer_pos.0, input.pointer_pos.1)
            && !pills_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.open_flyout_at(
                CommandFlyout::FolderContext {
                    expanded: false,
                    submenu: None,
                },
                UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                276.0,
                200.0,
            );
        }

        if let Some(loc) = nav_target {
            self.navigate_location(loc);
        } else if let Some(fp) = open_file {
            crate::open_file_path(&fp);
        }
        shown_count
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_gallery_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        overlay_open: bool,
    ) -> usize {
        let pad = 16.0;
        let inner = UiRect::new(
            main_r.x + pad,
            main_r.y + 12.0,
            (main_r.w - pad * 2.0).max(120.0),
            (main_r.h - 20.0).max(80.0),
        );
        let query = self.tab().query.as_str();
        let mut filtered = ArenaVec::new_in(bump);
        for (idx, item) in self.gallery_items.iter().enumerate() {
            if crate::contains_ascii_ci(item.name.as_str(), query) {
                filtered.push(idx);
            }
        }
        if filtered.is_empty() {
            canvas.draw_text_aligned(
                text,
                "No se encontraron imágenes en Imágenes.",
                UiRect::new(inner.x, inner.y + 32.0, inner.w, 28.0),
                palette.text_secondary,
                13.0,
                theme.line_height,
                TextAlign::Center,
            );
            return 0;
        }

        let tile_w = 126.0;
        let tile_h = 136.0;
        let gap = 10.0;
        let cols = ((inner.w + gap) / (tile_w + gap)).floor().max(1.0) as usize;
        let rows_vis = ((inner.h - 28.0) / (tile_h + gap)).floor().max(1.0) as usize;
        let total_rows = filtered.len().div_ceil(cols);
        let max_scr = total_rows.saturating_sub(rows_vis);
        if !overlay_open
            && main_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            && input.scroll_delta_y != 0.0
        {
            if input.scroll_delta_y > 0.0 {
                let n = self.tab().scroll_offset.saturating_add(1).min(max_scr);
                self.tab_mut().scroll_offset = n;
            } else {
                let n = self.tab().scroll_offset.saturating_sub(1);
                self.tab_mut().scroll_offset = n;
            }
        }

        let mut y = inner.y;
        let mut last_month: &str = "";
        let start = (self.tab().scroll_offset * cols).min(filtered.len());
        let mut col = 0usize;
        let mut cx = inner.x;
        let mut open_path: Option<PathBuf> = None;

        for (rel_i, &gi) in filtered[start..].iter().enumerate() {
            let item_name = self.gallery_items[gi].name;
            let item_path = self.gallery_items[gi].path;
            let item_month = self.gallery_items[gi].month_label;
            let month = CycleArena::alloc_str(bump, item_month.as_str());
            if month != last_month {
                if col > 0 {
                    col = 0;
                    cx = inner.x;
                    y += tile_h + gap;
                }
                if y + 30.0 > inner.y + inner.h {
                    break;
                }
                let hdr_r = UiRect::new(inner.x, y, inner.w, 26.0);
                Self::draw_group_header(canvas, text, hdr_r, month, false, palette, theme, false);
                y += 30.0;
                last_month = month;
            }
            if y + tile_h > inner.y + inner.h {
                break;
            }
            let tr = UiRect::new(cx, y, tile_w, tile_h);
            let gal_sb_track = UiRect::new(
                inner.right() - 12.0,
                inner.y + 2.0,
                12.0,
                (inner.h - 4.0).max(0.0),
            );
            let gal_on_sb = total_rows > rows_vis
                && (self.scrollbar_drag.is_some()
                    || gal_sb_track.contains(input.pointer_pos.0, input.pointer_pos.1));
            let hov = !overlay_open
                && !gal_on_sb
                && tr.contains(input.pointer_pos.0, input.pointer_pos.1);
            let sel = start + rel_i == self.tab().selected_idx;
            if sel {
                canvas.draw_rounded_box_sdf(
                    tr,
                    6.0,
                    Some((palette.row_selected_bg, palette.row_selected_bg)),
                    1.0,
                    Some(palette.row_selected_border),
                );
            } else if hov {
                canvas.fill_rounded_rect(tr, 6.0, palette.row_hover_bg);
            }

            let thumb_r = UiRect::new(tr.x + 9.0, tr.y + 8.0, 108.0, 96.0);
            if let Some(pm) = self.thumbs.get(item_path.as_str()) {
                draw_pixmap_clipped(canvas, pm, thumb_r, main_r);
            } else {
                self.draw_entry_icon(
                    canvas,
                    icon_name_for_entry(item_name.as_str(), false),
                    false,
                    UiRect::new(tr.x + 31.0, tr.y + 20.0, 64.0, 64.0),
                    theme,
                );
            }
            canvas.draw_text_aligned(
                text,
                CycleArena::alloc_str(bump, item_name.as_str()),
                UiRect::new(tr.x + 6.0, tr.y + 108.0, tr.w - 12.0, 22.0),
                palette.text_primary,
                11.0,
                14.0,
                TextAlign::Center,
            );
            if hov && input.pointer_just_released {
                self.tab_mut().selected_idx = start + rel_i;
                let now = Instant::now();
                if self
                    .last_click
                    .is_some_and(|(t, idx)| idx == gi && now.duration_since(t).as_millis() <= 450)
                {
                    open_path = Some(PathBuf::from(item_path.as_str()));
                    self.last_click = None;
                } else {
                    self.last_click = Some((now, gi));
                }
            }
            col += 1;
            if col >= cols {
                col = 0;
                cx = inner.x;
                y += tile_h + gap;
            } else {
                cx += tile_w + gap;
            }
        }
        let mut gal_scr = self.tab().scroll_offset;
        self.draw_vertical_scrollbar(
            canvas,
            input,
            palette,
            UiRect::new(
                inner.right() - 10.0,
                inner.y + 2.0,
                10.0,
                (inner.h - 4.0).max(0.0),
            ),
            total_rows,
            rows_vis,
            &mut gal_scr,
            3,
            overlay_open,
        );
        self.tab_mut().scroll_offset = gal_scr;
        if let Some(p) = open_path {
            crate::open_file_path(&p);
        }
        filtered.len()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_this_pc_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) -> usize {
        let pad = 16.0;
        let inner = UiRect::new(
            main_r.x + pad,
            main_r.y + 10.0,
            (main_r.w - pad * 2.0).max(120.0),
            (main_r.h - 16.0).max(80.0),
        );
        let mut y = inner.y;
        let mut nav_loc: Option<Location> = None;
        let mut mount_req: Option<usize> = None;

        // 1. Carpetas (user folders)
        let mut folders = ArenaVec::new_in(bump);
        let home = self.home_path.clone();
        for (_, b) in self.bookmarks.iter() {
            let p = Path::new(b.path.as_str());
            if p == home.join("Desktop").as_path() || b.is_bookmark {
                folders.push(*b);
            }
        }
        let fold_hdr = UiRect::new(inner.x, y, inner.w, 26.0);
        let fold_hov = !overlay_open && fold_hdr.contains(input.pointer_pos.0, input.pointer_pos.1);
        let fold_col = self.is_group_collapsed("__pc_folders");
        let fold_title = CycleArena::alloc_fmt(bump, format_args!("Carpetas ({})", folders.len()));
        Self::draw_group_header(
            canvas, text, fold_hdr, fold_title, fold_col, palette, theme, fold_hov,
        );
        if fold_hov && input.pointer_just_released && !is_dragging {
            self.toggle_group_collapsed("__pc_folders");
        }
        y += 32.0;

        if !fold_col {
            let card_w = 212.0;
            let card_h = 54.0;
            let gap = 10.0;
            let cols = ((inner.w + gap) / (card_w + gap)).floor().max(1.0) as usize;
            let mut col = 0usize;
            let mut cx = inner.x;
            for (fi, bm) in folders.iter().enumerate() {
                if y + card_h > inner.y + inner.h {
                    break;
                }
                let card_r = UiRect::new(cx, y, card_w, card_h);
                let bm_path = Path::new(bm.path.as_str());
                let hov =
                    !overlay_open && card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let drop_here = Self::eval_drop_zone(
                    &mut self.drop_zones,
                    self.drag.as_ref(),
                    false,
                    card_r,
                    DropTarget::dir(bm_path, bm.label.as_str()),
                    if is_dragging { dnd_pos } else { None },
                    drag_copy,
                    hovered_drop,
                );
                if drop_here {
                    RectWidget::rounded_bordered(
                        card_r,
                        ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 60),
                        palette.accent,
                        6.0,
                    )
                    .draw(canvas, theme);
                } else if hov {
                    canvas.fill_rounded_rect(card_r, 6.0, palette.row_hover_bg);
                }
                self.draw_entry_icon(
                    canvas,
                    bm.icon,
                    true,
                    UiRect::new(card_r.x + 8.0, card_r.y + 7.0, 40.0, 40.0),
                    theme,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, bm.label.as_str()),
                    UiRect::new(card_r.x + 56.0, card_r.y, card_r.w - 64.0, card_r.h),
                    palette.text_primary,
                    (theme.font_size - 1.5).clamp(11.5, 13.0),
                    theme.line_height,
                    TextAlign::Left,
                );
                if hov && input.pointer_just_released && !is_dragging {
                    let now = Instant::now();
                    if self.last_click.is_some_and(|(t, idx)| {
                        idx == 30_000 + fi && now.duration_since(t).as_millis() <= 450
                    }) {
                        nav_loc = Some(Location::Dir(bm_path.to_path_buf()));
                        self.last_click = None;
                    } else {
                        self.last_click = Some((now, 30_000 + fi));
                    }
                }
                col += 1;
                if col >= cols {
                    col = 0;
                    cx = inner.x;
                    y += card_h + 6.0;
                } else {
                    cx += card_w + gap;
                }
            }
            if col > 0 {
                y += card_h + 12.0;
            }
        }

        // 2. Dispositivos y unidades
        let mut local_vols = ArenaVec::new_in(bump);
        for (vi, v) in self.volumes.iter().enumerate() {
            if !v.is_network {
                local_vols.push(vi);
            }
        }
        let dev_hdr = UiRect::new(inner.x, y, inner.w, 26.0);
        let dev_hov = !overlay_open && dev_hdr.contains(input.pointer_pos.0, input.pointer_pos.1);
        let dev_col = self.is_group_collapsed("__pc_drives");
        let dev_title = CycleArena::alloc_fmt(
            bump,
            format_args!("Dispositivos y unidades ({})", local_vols.len()),
        );
        Self::draw_group_header(
            canvas, text, dev_hdr, dev_title, dev_col, palette, theme, dev_hov,
        );
        if dev_hov && input.pointer_just_released && !is_dragging {
            self.toggle_group_collapsed("__pc_drives");
        }
        y += 32.0;

        if !dev_col {
            let card_w = 272.0;
            let card_h = 68.0;
            let gap = 12.0;
            let cols = ((inner.w + gap) / (card_w + gap)).floor().max(1.0) as usize;
            let mut col = 0usize;
            let mut cx = inner.x;
            for &vi in local_vols.iter() {
                if y + card_h > inner.y + inner.h {
                    break;
                }
                let v_label = self.volumes[vi].label;
                let v_mp = self.volumes[vi].mount_point;
                let v_mounted = self.volumes[vi].mounted;
                let v_optical = self.volumes[vi].is_optical;
                let v_removable = self.volumes[vi].is_removable;
                let v_avail = self.volumes[vi].avail_bytes;
                let v_total = self.volumes[vi].total_bytes;
                let v_udisks = self.volumes[vi].udisks_idx;
                let card_r = UiRect::new(cx, y, card_w, card_h);
                let hov =
                    !overlay_open && card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let drop_here = v_mounted
                    && Self::eval_drop_zone(
                        &mut self.drop_zones,
                        self.drag.as_ref(),
                        false,
                        card_r,
                        DropTarget::dir(Path::new(v_mp.as_str()), v_label.as_str()),
                        if is_dragging { dnd_pos } else { None },
                        drag_copy,
                        hovered_drop,
                    );
                if drop_here {
                    RectWidget::rounded_bordered(
                        card_r,
                        ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 60),
                        palette.accent,
                        6.0,
                    )
                    .draw(canvas, theme);
                } else if hov {
                    canvas.fill_rounded_rect(card_r, 6.0, palette.row_hover_bg);
                }

                let icon = if v_optical {
                    "media-optical"
                } else if v_removable {
                    "drive-removable-media"
                } else if v_mp.as_str() == "/" {
                    "drive-harddisk-root"
                } else {
                    "drive-harddisk"
                };
                self.draw_entry_icon(
                    canvas,
                    icon,
                    true,
                    UiRect::new(card_r.x + 8.0, card_r.y + 12.0, 44.0, 44.0),
                    theme,
                );
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, v_label.as_str()),
                    UiRect::new(card_r.x + 60.0, card_r.y + 6.0, card_r.w - 68.0, 20.0),
                    palette.text_primary,
                    (theme.font_size - 1.5).clamp(11.5, 13.0),
                    theme.line_height,
                    TextAlign::Left,
                );
                let bar_r = UiRect::new(
                    card_r.x + 60.0,
                    card_r.y + 28.0,
                    (card_r.w - 72.0).max(60.0),
                    12.0,
                );
                let used_ratio = if v_mounted && v_total > 0 {
                    ((v_total.saturating_sub(v_avail)) as f32) / (v_total as f32)
                } else {
                    0.0
                };
                draw_usage_bar_win11(canvas, bar_r, used_ratio, palette);

                let sub_txt = if v_mounted && v_total > 0 {
                    let av = format_bytes_gb(v_avail, bump);
                    let tot = format_bytes_gb(v_total, bump);
                    CycleArena::alloc_fmt(bump, format_args!("{av} disponibles de {tot}"))
                } else if !v_mounted {
                    "Sin montar (doble clic para montar)"
                } else {
                    CycleArena::alloc_str(bump, v_mp.as_str())
                };
                canvas.draw_text_aligned(
                    text,
                    sub_txt,
                    UiRect::new(card_r.x + 60.0, card_r.y + 44.0, card_r.w - 68.0, 18.0),
                    palette.text_secondary,
                    10.5,
                    theme.line_height,
                    TextAlign::Left,
                );

                if hov && !is_dragging {
                    if input.pointer_just_released {
                        let now = Instant::now();
                        if self.last_click.is_some_and(|(t, idx)| {
                            idx == 40_000 + vi && now.duration_since(t).as_millis() <= 450
                        }) {
                            if v_mounted {
                                nav_loc = Some(Location::Dir(PathBuf::from(v_mp.as_str())));
                            } else {
                                mount_req = Some(vi);
                            }
                            self.last_click = None;
                        } else {
                            self.last_click = Some((now, 40_000 + vi));
                        }
                    } else if input.secondary_just_released {
                        self.open_flyout_at(
                            CommandFlyout::DriveContext {
                                mount_point: PathBuf::from(v_mp.as_str()),
                                dev_idx: v_udisks,
                            },
                            UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                            210.0,
                            154.0,
                        );
                    }
                }

                col += 1;
                if col >= cols {
                    col = 0;
                    cx = inner.x;
                    y += card_h + 10.0;
                } else {
                    cx += card_w + gap;
                }
            }
        }

        if let Some(vi) = mount_req {
            if let Some(dev_idx) = self.volumes.get(vi).and_then(|v| v.udisks_idx) {
                let dev_opt = self.devices.iter().nth(dev_idx).map(|(_, d)| *d);
                if let Some(dev) = dev_opt {
                    match mount_udisks2(&dev) {
                        Ok(mp) => {
                            query_udisks2_devices(&mut self.devices);
                            self.refresh_system_views();
                            nav_loc = Some(Location::Dir(PathBuf::from(mp.as_str())));
                            self.set_status("Dispositivo montado");
                        }
                        Err(e) => self.set_status(&e),
                    }
                }
            }
        }
        if let Some(loc) = nav_loc {
            self.navigate_location(loc);
        }
        folders.len() + local_vols.len()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_network_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        overlay_open: bool,
    ) -> usize {
        let inner = main_r.inset(20.0);
        let mut net_vols = ArenaVec::new_in(bump);
        for (vi, v) in self.volumes.iter().enumerate() {
            if v.is_network {
                net_vols.push(vi);
            }
        }
        let net_cnt = net_vols.len();
        if net_cnt == 0 {
            canvas.draw_text_wrapped(
                text,
                "Red\n\nNo se detectaron recursos compartidos de red montados actualmente (SMB/CIFS, NFS o SSHFS).",
                UiRect::new(inner.x, inner.y + 24.0, inner.w, 80.0),
                palette.text_secondary,
                13.0,
                theme.line_height,
                TextAlign::Center,
                3,
            );
            return 0;
        }
        let mut y = inner.y;
        let mut nav: Option<Location> = None;
        for (i, &vi) in net_vols.iter().enumerate() {
            let v_label = self.volumes[vi].label;
            let v_mp = self.volumes[vi].mount_point;
            let row_r = UiRect::new(inner.x, y, 320.0, 52.0);
            let hov = !overlay_open && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hov {
                canvas.fill_rounded_rect(row_r, 6.0, palette.row_hover_bg);
            }
            self.draw_entry_icon(
                canvas,
                "folder-remote",
                true,
                UiRect::new(row_r.x + 8.0, row_r.y + 8.0, 36.0, 36.0),
                theme,
            );
            canvas.draw_text_aligned(
                text,
                CycleArena::alloc_str(bump, v_label.as_str()),
                UiRect::new(row_r.x + 52.0, row_r.y + 6.0, row_r.w - 60.0, 20.0),
                palette.text_primary,
                12.5,
                theme.line_height,
                TextAlign::Left,
            );
            canvas.draw_text_aligned(
                text,
                CycleArena::alloc_str(bump, v_mp.as_str()),
                UiRect::new(row_r.x + 52.0, row_r.y + 26.0, row_r.w - 60.0, 18.0),
                palette.text_secondary,
                11.0,
                theme.line_height,
                TextAlign::Left,
            );
            if hov && input.pointer_just_released {
                let now = Instant::now();
                if self.last_click.is_some_and(|(t, idx)| {
                    idx == 50_000 + i && now.duration_since(t).as_millis() <= 450
                }) {
                    nav = Some(Location::Dir(PathBuf::from(v_mp.as_str())));
                    self.last_click = None;
                } else {
                    self.last_click = Some((now, 50_000 + i));
                }
            }
            y += 58.0;
        }
        if let Some(loc) = nav {
            self.navigate_location(loc);
        }
        net_cnt
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_shell_root_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        overlay_open: bool,
    ) -> usize {
        let home = self.home_path.clone();
        let user_lbl = home
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Usuario");
        let items: [(&str, &str, Location); 12] = [
            ("Inicio", "go-home", Location::Home),
            ("Galería", "folder-pictures", Location::Gallery),
            (
                "Escritorio",
                "user-desktop",
                Location::Dir(home.join("Desktop")),
            ),
            (
                "Documentos",
                "folder-documents",
                Location::Dir(home.join("Documents")),
            ),
            (
                "Descargas",
                "folder-download",
                Location::Dir(home.join("Downloads")),
            ),
            ("Música", "folder-music", Location::Dir(home.join("Music"))),
            (
                "Imágenes",
                "folder-pictures",
                Location::Dir(home.join("Pictures")),
            ),
            (
                "Vídeos",
                "folder-videos",
                Location::Dir(home.join("Videos")),
            ),
            (user_lbl, "user-home", Location::Dir(home.clone())),
            ("Este equipo", "computer", Location::ThisPc),
            ("Red", "network-workgroup", Location::Network),
            ("Papelera", "user-trash", Location::Trash),
        ];

        let inner = main_r.inset(16.0);
        let tile_w = 210.0;
        let tile_h = 56.0;
        let gap = 12.0;
        let cols = ((inner.w + gap) / (tile_w + gap)).floor().max(1.0) as usize;
        let mut nav: Option<Location> = None;

        for (idx, (lbl, ic, loc)) in items.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let tr = UiRect::new(
                inner.x + c as f32 * (tile_w + gap),
                inner.y + r as f32 * (tile_h + gap),
                tile_w,
                tile_h,
            );
            if tr.y + tr.h > inner.y + inner.h {
                break;
            }
            let hov = !overlay_open && tr.contains(input.pointer_pos.0, input.pointer_pos.1);
            let sel = idx == self.tab().selected_idx;
            if sel {
                canvas.draw_rounded_box_sdf(
                    tr,
                    5.0,
                    Some((palette.row_selected_bg, palette.row_selected_bg)),
                    1.0,
                    Some(palette.row_selected_border),
                );
            } else if hov {
                canvas.fill_rounded_rect(tr, 5.0, palette.row_hover_bg);
            }
            self.draw_entry_icon(
                canvas,
                ic,
                true,
                UiRect::new(tr.x + 8.0, tr.y + 8.0, 40.0, 40.0),
                theme,
            );
            canvas.draw_text_aligned(
                text,
                CycleArena::alloc_str(bump, lbl),
                UiRect::new(tr.x + 56.0, tr.y, tr.w - 64.0, tr.h),
                palette.text_primary,
                12.5,
                theme.line_height,
                TextAlign::Left,
            );
            if hov && input.pointer_just_released {
                self.tab_mut().selected_idx = idx;
                let now = Instant::now();
                if self
                    .last_click
                    .is_some_and(|(t, i)| i == idx && now.duration_since(t).as_millis() <= 450)
                {
                    nav = Some(loc.clone());
                    self.last_click = None;
                } else {
                    self.last_click = Some((now, idx));
                }
            }
        }
        if let Some(loc) = nav {
            self.navigate_location(loc);
        }
        items.len()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_directory_view(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        main_r: UiRect,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) -> usize {
        let in_trash = self.in_trash();
        let renaming = self.inline_rename.is_some();
        let ui_blocked = overlay_open || renaming;

        if !ui_blocked
            && (input.pointer_just_pressed || input.secondary_just_released)
            && main_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.filter_active = false;
            self.location.focused = false;
        }

        let list_r_primary = if self.split_view {
            UiRect::new(main_r.x, main_r.y, (main_r.w - 6.0) * 0.5, main_r.h)
        } else {
            main_r
        };
        let list_r_secondary = if self.split_view {
            Some(UiRect::new(
                list_r_primary.x + list_r_primary.w + 6.0,
                main_r.y,
                (main_r.w - 6.0) * 0.5,
                main_r.h,
            ))
        } else {
            None
        };

        if let Some(sec_r) = list_r_secondary {
            if !ui_blocked && input.pointer_just_pressed {
                let prev_focus = self.split_focused;
                if list_r_primary.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    self.split_focused = false;
                } else if sec_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    self.split_focused = true;
                }
                if self.split_focused != prev_focus {
                    self.thumbs.bump_generation();
                }
            }
            let drag_ref = self.drag.as_ref();
            let drop_zones = &mut self.drop_zones;
            let (sec_tab, sec_entries, sec_rect) = if self.split_focused {
                (
                    &mut self.tabs[self.active_tab],
                    &self.entries,
                    list_r_primary,
                )
            } else {
                (&mut self.split_tab, &self.split_entries, sec_r)
            };
            let sec_target = DropTarget::dir(&sec_tab.cwd, sec_tab.title_text());
            let sec_in_trash = sec_tab.cwd == trash_files_dir();
            if !sec_in_trash {
                let _ = drop_zones.insert(DropZoneSlot {
                    rect: sec_rect,
                    target: sec_target,
                    is_pane_fallback: true,
                });
            }
            let sids = sec_entries.filtered(sec_tab.entry_filter());
            let inner = sec_rect.inset(4.0);
            let rows = (inner.h / 28.0).floor().max(1.0) as usize;
            sec_tab.scroll_offset = sec_tab.scroll_offset.min(sids.len().saturating_sub(rows));
            canvas.fill_rect(sec_rect, palette.content_bg);
            canvas.stroke_rect(sec_rect, 1.0, palette.divider);
            let end = (sec_tab.scroll_offset + rows).min(sids.len());
            let mut sec_hovered_sub = false;
            for (row, id) in sids[sec_tab.scroll_offset..end].iter().enumerate() {
                let Some(entry) = sec_entries.get(*id) else {
                    continue;
                };
                let rect = UiRect::new(inner.x, inner.y + row as f32 * 28.0, inner.w, 28.0);
                let drop_row = entry.is_dir
                    && Self::eval_drop_zone(
                        drop_zones,
                        drag_ref,
                        in_trash,
                        rect,
                        DropTarget::dir(Path::new(entry.path.as_str()), entry.name.as_str()),
                        if is_dragging { dnd_pos } else { None },
                        drag_copy,
                        hovered_drop,
                    );
                if drop_row {
                    sec_hovered_sub = true;
                    RectWidget::rounded_bordered(
                        rect,
                        ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 65),
                        palette.accent,
                        4.0,
                    )
                    .draw(canvas, theme);
                } else if row + sec_tab.scroll_offset == sec_tab.selected_idx {
                    canvas.fill_rounded_rect(rect, 4.0, palette.row_selected_bg);
                }
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, entry.name.as_str()),
                    UiRect::new(rect.x + 8.0, rect.y, (rect.w - 16.0).max(20.0), rect.h),
                    palette.text_primary,
                    12.0,
                    theme.line_height,
                    TextAlign::Left,
                );
            }
            let mut sec_scr = sec_tab.scroll_offset;
            let sec_total = sids.len();
            if is_dragging
                && !sec_in_trash
                && !sec_hovered_sub
                && dnd_pos.is_some_and(|(dx, dy)| sec_rect.contains(dx, dy))
                && Self::target_accepts_drag(drag_ref, in_trash, sec_target, drag_copy)
            {
                RectWidget::bordered(
                    sec_rect,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 30),
                    palette.accent,
                )
                .draw(canvas, theme);
                *hovered_drop = Some(sec_target);
            }
            self.draw_vertical_scrollbar(
                canvas,
                input,
                palette,
                UiRect::new(
                    sec_rect.right() - 12.0,
                    sec_rect.y + 34.0,
                    10.0,
                    (sec_rect.h - 38.0).max(0.0),
                ),
                sec_total,
                rows,
                &mut sec_scr,
                4,
                overlay_open,
            );
            if self.split_focused {
                self.tabs[self.active_tab].scroll_offset = sec_scr;
            } else {
                self.split_tab.scroll_offset = sec_scr;
            }
        }

        let active_rect = if self.split_view && self.split_focused {
            list_r_secondary.unwrap_or(main_r)
        } else {
            list_r_primary
        };
        if self.split_view {
            canvas.stroke_rect(active_rect, 1.0, palette.accent);
        }
        let active_cwd_target = DropTarget::dir(&self.tab().cwd, self.tab().title_text());
        if !in_trash {
            let _ = self.drop_zones.insert(DropZoneSlot {
                rect: active_rect,
                target: active_cwd_target,
                is_pane_fallback: true,
            });
        }
        let entry_dnd = if ui_blocked || !is_dragging {
            None
        } else {
            dnd_pos
        };

        let ids = self.active_entries().filtered(self.tab().entry_filter());
        let empty_message = if self.tab().searching_home() {
            if self.active_entries().pending {
                "Buscando en la carpeta personal…"
            } else {
                "No se encontraron archivos ni carpetas."
            }
        } else if in_trash {
            "La papelera está vacía."
        } else {
            "Esta carpeta está vacía."
        };
        let count = ids.len();
        let item_rects = bump.alloc_slice_fill_copy(count, None::<UiRect>);
        if count > 0 && self.tab().selected_idx >= count {
            self.tab_mut().selected_idx = count - 1;
        } else if count == 0 {
            self.tab_mut().selected_idx = 0;
            self.tab_mut().scroll_offset = 0;
        }

        let reveal_selection = !ui_blocked
            && !self.active_entries().pending
            && std::mem::take(&mut self.tab_mut().reveal_selection);

        let mut activated_idx: Option<usize> = None;
        let mut right_clicked_entry: Option<(usize, DirEntrySlot)> = None;
        let mut pending_drag_start: Option<DirEntrySlot> = None;
        let mut checkbox_toggled_path: Option<(usize, PathBuf)> = None;
        let mut toggle_group_name: Option<InlineStr<48>> = None;

        // Build optional GroupBy render stream (zero global heap allocs)
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let view = self.view_mode;
        let row_h_details = if self.options.compact_view {
            22.0
        } else {
            28.0
        };

        if view == ViewMode::Details {
            let hdr_r = UiRect::new(
                active_rect.x + 8.0,
                active_rect.y + 4.0,
                (active_rect.w - 16.0).max(80.0),
                26.0,
            );
            let inner = UiRect::new(
                active_rect.x + 8.0,
                hdr_r.y + hdr_r.h + 2.0,
                hdr_r.w,
                (active_rect.h - hdr_r.h - 10.0).max(40.0),
            );

            // Column resizing
            if let Some((col_idx, start_x, orig_w)) = self.col_resizing {
                if input.pointer_pressed {
                    if let Some((px, _)) = input.valid_pointer_pos() {
                        self.col_widths[col_idx] = (orig_w + (px - start_x)).clamp(64.0, 560.0);
                    }
                } else {
                    self.col_resizing = None;
                }
            }
            let cb_pad = if self.options.show_checkboxes {
                26.0
            } else {
                0.0
            };
            let avail_w = (hdr_r.w - cb_pad - 14.0).max(120.0);
            let w0 = self.col_widths[0].min((avail_w - 220.0).max(110.0));
            let w1 = self.col_widths[1];
            let w2 = self.col_widths[2];
            let w3 = self.col_widths[3]
                .clamp(84.0, 160.0)
                .min((avail_w - w0 - w1 - w2).max(74.0));
            let cols = [
                ("Nombre", SortKey::Name, w0, 0usize),
                ("Fecha de modificación", SortKey::Modified, w1, 1usize),
                ("Tipo", SortKey::Kind, w2, 2usize),
                ("Tamaño", SortKey::Size, w3, 3usize),
            ];
            let mut cx = hdr_r.x + cb_pad;
            let mut sort_clicked: Option<SortKey> = None;
            let mut any_div_hovered = false;
            for (title, key, cw, ci) in cols {
                let cr = UiRect::new(cx, hdr_r.y, cw, hdr_r.h);
                let div_r = UiRect::new(cx + cw - 4.0, hdr_r.y, 8.0, hdr_r.h);
                let div_hov =
                    !ui_blocked && div_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if ci < 3 && div_hov {
                    any_div_hovered = true;
                    if input.pointer_just_pressed {
                        if let Some((px, _)) = input.valid_pointer_pos() {
                            self.col_resizing = Some((ci, px, self.col_widths[ci]));
                        }
                    }
                } else if !ui_blocked
                    && cr.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.pointer_just_released
                    && self.col_resizing.is_none()
                {
                    sort_clicked = Some(key);
                }
                if !ui_blocked && cr.contains(input.pointer_pos.0, input.pointer_pos.1) && !div_hov
                {
                    canvas.fill_rounded_rect(cr, 3.0, palette.row_hover_bg);
                }
                let sorted = self.sort_key == key;
                if sorted && cw >= 44.0 {
                    let chev_r = UiRect::new(
                        cr.x + cr.w - 20.0,
                        cr.y + (cr.h - 14.0) * 0.5 + 1.0,
                        14.0,
                        14.0,
                    );
                    draw_fluent_icon(
                        canvas,
                        if self.sort_asc {
                            FluentIcon::ChevronUp
                        } else {
                            FluentIcon::ChevronDown
                        },
                        chev_r,
                        palette.text_secondary,
                        palette.accent,
                    );
                }
                let title_pad = if sorted && cw >= 44.0 { 28.0 } else { 14.0 };
                canvas.draw_text_aligned(
                    text,
                    title,
                    UiRect::new(
                        cr.x + 8.0,
                        cr.y + 2.0,
                        (cr.w - title_pad).max(10.0),
                        cr.h - 2.0,
                    ),
                    palette.text_secondary,
                    11.5,
                    theme.line_height,
                    TextAlign::Left,
                );
                if ci < 3 {
                    canvas.fill_rect(
                        UiRect::new(cx + cw, hdr_r.y + 4.0, 1.0, hdr_r.h - 8.0),
                        palette.divider,
                    );
                }
                cx += cw;
            }
            self.col_divider_hovered = any_div_hovered || self.col_resizing.is_some();
            if let Some(sk) = sort_clicked {
                if self.sort_key == sk {
                    self.sort_asc = !self.sort_asc;
                } else {
                    self.sort_key = sk;
                    self.sort_asc = true;
                }
                self.reload_dir();
            }

            if count == 0 {
                canvas.draw_text_aligned(
                    text,
                    empty_message,
                    UiRect::new(inner.x, inner.y + 26.0, inner.w, 26.0),
                    palette.text_secondary,
                    12.0,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                let mut render_rows = ArenaVec::new_in(bump);
                let mut group_entries = ArenaVec::new_in(bump);
                if self.group_by != GroupBy::None {
                    for (index, &id) in ids.iter().enumerate() {
                        if let Some(entry) = self.active_entries().get(id) {
                            group_entries.push((
                                group_label_for_entry(entry, self.group_by, now_secs, bump),
                                index,
                                id,
                            ));
                        }
                    }
                    group_entries.sort_unstable_by(|a, b| {
                        let order = a.0.cmp(b.0);
                        let order = if self.group_asc {
                            order
                        } else {
                            order.reverse()
                        };
                        order.then(a.1.cmp(&b.1))
                    });
                }
                let mut prev_group = None;
                let mut cur_collapsed = false;
                let mut grouped = group_entries.iter().copied();
                let mut ungrouped = ids.iter().copied().enumerate().map(|(i, id)| ("", i, id));
                let entries: &mut dyn Iterator<Item = _> = if self.group_by == GroupBy::None {
                    &mut ungrouped
                } else {
                    &mut grouped
                };
                for (gl, abs_i, eid) in entries {
                    if self.group_by != GroupBy::None && prev_group != Some(gl) {
                        cur_collapsed = self.is_group_collapsed(gl);
                        render_rows.push(RenderSlot {
                            is_header: true,
                            group_label: gl,
                            collapsed: cur_collapsed,
                            abs_idx: 0,
                            entry_id: None,
                        });
                        prev_group = Some(gl);
                    }
                    if cur_collapsed {
                        continue;
                    }
                    render_rows.push(RenderSlot {
                        is_header: false,
                        group_label: "",
                        collapsed: false,
                        abs_idx: abs_i,
                        entry_id: Some(eid),
                    });
                }

                let visible_rows = (inner.h / row_h_details).floor().max(1.0) as usize;
                let max_scroll = render_rows.len().saturating_sub(visible_rows);
                if self.tab().scroll_offset > max_scroll {
                    self.tab_mut().scroll_offset = max_scroll;
                }
                if !ui_blocked {
                    if active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                        && input.scroll_delta_y != 0.0
                    {
                        if input.scroll_delta_y > 0.0 {
                            let next = self
                                .tab()
                                .scroll_offset
                                .saturating_add(input.scroll_delta_y.abs() as usize)
                                .min(max_scroll);
                            self.tab_mut().scroll_offset = next;
                        } else {
                            let next = self
                                .tab()
                                .scroll_offset
                                .saturating_sub(input.scroll_delta_y.abs() as usize);
                            self.tab_mut().scroll_offset = next;
                        }
                    }
                    if input.key_up || input.key_down || input.key_enter || reveal_selection {
                        let selected = self.tab().selected_idx;
                        let current = render_rows
                            .iter()
                            .position(|slot| slot.entry_id.is_some() && slot.abs_idx == selected);
                        let mut destination = current;
                        if input.key_up {
                            let end = current.unwrap_or(render_rows.len());
                            destination = render_rows[..end]
                                .iter()
                                .rposition(|slot| slot.entry_id.is_some())
                                .or(current);
                        } else if input.key_down {
                            let start = current.map_or(0, |i| i + 1);
                            destination = render_rows[start..]
                                .iter()
                                .position(|slot| slot.entry_id.is_some())
                                .map(|i| i + start)
                                .or(current);
                        }
                        if let Some(row) = destination {
                            let index = render_rows[row].abs_idx;
                            self.move_file_focus(&ids, index, input);
                            if input.key_up || input.key_down || reveal_selection {
                                let scr = self.tab().scroll_offset;
                                if row < scr {
                                    self.tab_mut().scroll_offset = row;
                                } else if row >= scr + visible_rows {
                                    self.tab_mut().scroll_offset = row + 1 - visible_rows;
                                }
                            }
                            if input.key_enter {
                                activated_idx = Some(index);
                            }
                        }
                    }
                }

                let start = self.tab().scroll_offset;
                let end = (start + visible_rows).min(render_rows.len());
                let sb_track = UiRect::new(
                    inner.right() - 12.0,
                    inner.y + 2.0,
                    12.0,
                    (inner.h - 4.0).max(0.0),
                );
                let has_sb = render_rows.len() > visible_rows;
                let on_sb = has_sb
                    && (self.scrollbar_drag.is_some()
                        || sb_track.contains(input.pointer_pos.0, input.pointer_pos.1));
                let row_w = if has_sb {
                    (inner.w - 14.0).max(40.0)
                } else {
                    inner.w
                };
                for (vis_i, slot) in render_rows[start..end].iter().enumerate() {
                    let row_r = UiRect::new(
                        inner.x,
                        inner.y + vis_i as f32 * row_h_details,
                        row_w,
                        row_h_details
                            .min(inner.y + inner.h - (inner.y + vis_i as f32 * row_h_details)),
                    );
                    if slot.is_header {
                        let hov = !ui_blocked
                            && !on_sb
                            && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                        Self::draw_group_header(
                            canvas,
                            text,
                            row_r,
                            slot.group_label,
                            slot.collapsed,
                            palette,
                            theme,
                            hov,
                        );
                        if hov && input.pointer_just_released && !is_dragging {
                            toggle_group_name =
                                Some(InlineStr::from_str_truncate(slot.group_label));
                        }
                        continue;
                    }
                    let abs_i = slot.abs_idx;
                    let Some(entry) = slot
                        .entry_id
                        .and_then(|eid| self.active_entries().get(eid))
                        .copied()
                    else {
                        continue;
                    };
                    item_rects[abs_i] = Some(row_r);
                    let _ = self.motion_regions.insert(row_r);

                    let entry_p = Path::new(entry.path.as_str());
                    let is_multi = self.multi_selected.iter().any(|p| p.as_path() == entry_p);
                    let is_sel = !self.selection_explicit && abs_i == self.tab().selected_idx;
                    let hovered = !ui_blocked
                        && !on_sb
                        && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let drop_here = entry.is_dir
                        && Self::eval_drop_zone(
                            &mut self.drop_zones,
                            self.drag.as_ref(),
                            in_trash,
                            row_r,
                            DropTarget::dir(entry_p, entry.name.as_str()),
                            entry_dnd,
                            drag_copy,
                            hovered_drop,
                        );
                    if drop_here {
                        RectWidget::rounded_bordered(
                            row_r,
                            ColorRgba::rgba(
                                palette.accent.r,
                                palette.accent.g,
                                palette.accent.b,
                                65,
                            ),
                            palette.accent,
                            4.0,
                        )
                        .draw(canvas, theme);
                    } else if is_sel || is_multi {
                        canvas.draw_rounded_box_sdf(
                            row_r,
                            4.0,
                            Some((palette.row_selected_bg, palette.row_selected_bg)),
                            1.0,
                            Some(palette.row_selected_border),
                        );
                    } else if hovered {
                        canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
                    }

                    if self.options.show_checkboxes {
                        let cb_r = UiRect::new(
                            row_r.x + 5.0,
                            row_r.y + (row_r.h - 14.0) * 0.5,
                            14.0,
                            14.0,
                        );
                        Self::draw_checkbox_indicator(canvas, cb_r, is_multi || is_sel, palette);
                        if hovered
                            && input.pointer_just_released
                            && cb_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        {
                            checkbox_toggled_path = Some((abs_i, entry_p.to_path_buf()));
                        }
                    }

                    let x_off = row_r.x + cb_pad;
                    let ic_sz = if self.options.compact_view {
                        15.0
                    } else {
                        18.0
                    };
                    let icon_r =
                        UiRect::new(x_off + 6.0, row_r.y + (row_r.h - ic_sz) * 0.5, ic_sz, ic_sz);
                    self.draw_entry_thumb_or_icon(canvas, &entry, icon_r, theme, main_r);

                    let name_r = UiRect::new(
                        x_off + 30.0,
                        row_r.y + 1.0,
                        (w0 - 34.0).max(40.0),
                        row_r.h - 2.0,
                    );
                    let date_r = UiRect::new(
                        x_off + w0 + 8.0,
                        row_r.y + 1.0,
                        (w1 - 12.0).max(20.0),
                        row_r.h - 2.0,
                    );
                    let kind_r = UiRect::new(
                        x_off + w0 + w1 + 8.0,
                        row_r.y + 1.0,
                        (w2 - 12.0).max(20.0),
                        row_r.h - 2.0,
                    );
                    let size_r = UiRect::new(
                        x_off + w0 + w1 + w2 + 4.0,
                        row_r.y + 1.0,
                        (w3 - 12.0).max(20.0),
                        row_r.h - 2.0,
                    );

                    let is_renaming_this = self
                        .inline_rename
                        .as_ref()
                        .is_some_and(|r| r.target.as_path() == entry_p);
                    if is_renaming_this {
                        self.draw_inline_rename_box(
                            canvas,
                            text,
                            name_r,
                            palette,
                            theme,
                            bump,
                            TextAlign::Left,
                        );
                    } else {
                        let disp = self.entry_display_name(&entry, bump);
                        canvas.draw_text_aligned(
                            text,
                            disp,
                            name_r,
                            palette.text_primary,
                            (theme.font_size - 1.5).clamp(11.5, 13.0),
                            theme.line_height,
                            TextAlign::Left,
                        );
                    }
                    let sm_font = 11.5;
                    canvas.draw_text_aligned(
                        text,
                        format_date_win11(entry.modified_secs, bump),
                        date_r,
                        palette.text_secondary,
                        sm_font,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    canvas.draw_text_aligned(
                        text,
                        type_label_for_entry(entry.name.as_str(), entry.is_dir, bump),
                        kind_r,
                        palette.text_secondary,
                        sm_font,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    canvas.draw_text_aligned(
                        text,
                        format_size_win11(entry.size_bytes, entry.is_dir, bump),
                        size_r,
                        palette.text_secondary,
                        sm_font,
                        theme.line_height,
                        TextAlign::Right,
                    );

                    if hovered
                        && input.pointer_just_pressed
                        && !input.mod_shift
                        && !input.mod_ctrl
                        && checkbox_toggled_path.is_none()
                    {
                        pending_drag_start = Some(entry);
                    }
                    if hovered && input.secondary_just_released && !is_dragging {
                        right_clicked_entry = Some((abs_i, entry));
                    }
                }
                let mut det_scr = self.tab().scroll_offset;
                self.draw_vertical_scrollbar(
                    canvas,
                    input,
                    palette,
                    UiRect::new(
                        inner.right() - 10.0,
                        inner.y + 2.0,
                        10.0,
                        (inner.h - 4.0).max(0.0),
                    ),
                    render_rows.len(),
                    visible_rows,
                    &mut det_scr,
                    1,
                    overlay_open,
                );
                self.tab_mut().scroll_offset = det_scr;
            }
        } else if view.is_grid_icons() {
            let (cell_min, tile_h, icon_sz, lbl_h) = match view {
                ViewMode::ExtraLargeIcons => (154.0, 160.0, 102.0, 40.0),
                ViewMode::LargeIcons => (116.0, 126.0, 74.0, 38.0),
                _ => (94.0, 102.0, 48.0, 36.0),
            };
            let pad = 12.0;
            let gap = 8.0;
            let cols = ((active_rect.w - pad * 2.0 + gap) / (cell_min + gap))
                .floor()
                .max(1.0) as usize;
            let tile_w = ((active_rect.w - pad * 2.0 - gap * (cols.saturating_sub(1)) as f32)
                / cols as f32)
                .max(68.0);
            // A complete last row needs no trailing gap. Draw the partial row too,
            // but keep scrolling/reveal based on fully visible rows.
            let max_rows = ((active_rect.h - pad * 2.0 + gap) / (tile_h + gap))
                .floor()
                .max(1.0) as usize;
            let total_rows = count.div_ceil(cols);
            let max_scroll = total_rows.saturating_sub(max_rows);
            if self.tab().scroll_offset > max_scroll {
                self.tab_mut().scroll_offset = max_scroll;
            }

            if !ui_blocked {
                if active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y != 0.0
                {
                    if input.scroll_delta_y > 0.0 {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_add(input.scroll_delta_y.abs() as usize)
                            .min(max_scroll);
                        self.tab_mut().scroll_offset = next;
                    } else {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_sub(input.scroll_delta_y.abs() as usize);
                        self.tab_mut().scroll_offset = next;
                    }
                }
                if count > 0 {
                    let mut sel = self.tab().selected_idx;
                    if input.key_left && sel > 0 {
                        sel -= 1;
                    } else if input.key_right && sel + 1 < count {
                        sel += 1;
                    } else if input.key_up && sel >= cols {
                        sel -= cols;
                    } else if input.key_down && sel + cols < count {
                        sel += cols;
                    }
                    self.move_file_focus(&ids, sel, input);
                    let sel_row = sel / cols;
                    let scr = self.tab().scroll_offset;
                    if (input.key_up
                        || input.key_down
                        || input.key_left
                        || input.key_right
                        || reveal_selection)
                        && sel_row < scr
                    {
                        self.tab_mut().scroll_offset = sel_row;
                    } else if (input.key_up
                        || input.key_down
                        || input.key_left
                        || input.key_right
                        || reveal_selection)
                        && sel_row >= scr + max_rows
                    {
                        self.tab_mut().scroll_offset = sel_row + 1 - max_rows;
                    }
                    if input.key_enter {
                        activated_idx = Some(sel);
                    }
                }
            }

            if count == 0 {
                canvas.draw_text_aligned(
                    text,
                    empty_message,
                    UiRect::new(active_rect.x, active_rect.y + 36.0, active_rect.w, 26.0),
                    palette.text_secondary,
                    12.0,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                let start_row = self.tab().scroll_offset;
                let start_idx = start_row * cols;
                let painted_rows =
                    ((active_rect.h - pad) / (tile_h + gap)).ceil().max(1.0) as usize;
                let visible_count = (painted_rows * cols).min(count.saturating_sub(start_idx));
                let grid_sb_track = UiRect::new(
                    active_rect.right() - 12.0,
                    active_rect.y + 2.0,
                    12.0,
                    (active_rect.h - 4.0).max(0.0),
                );
                let grid_has_sb = total_rows > max_rows;
                let grid_on_sb = grid_has_sb
                    && (self.scrollbar_drag.is_some()
                        || grid_sb_track.contains(input.pointer_pos.0, input.pointer_pos.1));
                for rel_i in 0..visible_count {
                    let abs_i = start_idx + rel_i;
                    let Some(entry) = self.active_entries().get(ids[abs_i]).copied() else {
                        continue;
                    };
                    let entry_p = Path::new(entry.path.as_str());
                    let is_multi = self.multi_selected.iter().any(|p| p.as_path() == entry_p);
                    let r = rel_i / cols;
                    let c = rel_i % cols;
                    let tr = UiRect::new(
                        active_rect.x + pad + c as f32 * (tile_w + gap),
                        active_rect.y + pad + r as f32 * (tile_h + gap),
                        tile_w,
                        tile_h,
                    );
                    let hit_rect = UiRect::new(
                        tr.x,
                        tr.y,
                        tr.w,
                        tr.h.min((active_rect.bottom() - tr.y).max(0.0)),
                    );
                    item_rects[abs_i] = Some(hit_rect);
                    let _ = self.motion_regions.insert(hit_rect);
                    let is_sel = !self.selection_explicit && abs_i == self.tab().selected_idx;
                    let hovered = !ui_blocked
                        && !grid_on_sb
                        && hit_rect.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let drop_here = entry.is_dir
                        && Self::eval_drop_zone(
                            &mut self.drop_zones,
                            self.drag.as_ref(),
                            in_trash,
                            hit_rect,
                            DropTarget::dir(entry_p, entry.name.as_str()),
                            entry_dnd,
                            drag_copy,
                            hovered_drop,
                        );
                    if drop_here {
                        RectWidget::rounded_bordered(
                            tr,
                            ColorRgba::rgba(
                                palette.accent.r,
                                palette.accent.g,
                                palette.accent.b,
                                65,
                            ),
                            palette.accent,
                            5.0,
                        )
                        .draw(canvas, theme);
                    } else if is_sel || is_multi {
                        canvas.draw_rounded_box_sdf(
                            tr,
                            5.0,
                            Some((palette.row_selected_bg, palette.row_selected_bg)),
                            1.0,
                            Some(palette.row_selected_border),
                        );
                    } else if hovered {
                        canvas.fill_rounded_rect(tr, 5.0, palette.row_hover_bg);
                    }

                    if self.options.show_checkboxes && (hovered || is_multi || is_sel) {
                        let cb_r = UiRect::new(tr.x + 6.0, tr.y + 6.0, 14.0, 14.0);
                        Self::draw_checkbox_indicator(canvas, cb_r, is_multi || is_sel, palette);
                        if hovered
                            && input.pointer_just_released
                            && cb_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        {
                            checkbox_toggled_path = Some((abs_i, entry_p.to_path_buf()));
                        }
                    }

                    let icon_r =
                        UiRect::new(tr.x + (tr.w - icon_sz) * 0.5, tr.y + 8.0, icon_sz, icon_sz);
                    self.draw_entry_thumb_or_icon(canvas, &entry, icon_r, theme, active_rect);

                    let lbl_r = UiRect::new(
                        tr.x + 4.0,
                        icon_r.y + icon_sz + 4.0,
                        (tr.w - 8.0).max(16.0),
                        lbl_h,
                    );
                    let is_renaming_this = self
                        .inline_rename
                        .as_ref()
                        .is_some_and(|ren| ren.target.as_path() == entry_p);
                    if is_renaming_this {
                        self.draw_inline_rename_box(
                            canvas,
                            text,
                            UiRect::new(lbl_r.x, lbl_r.y, lbl_r.w, 24.0),
                            palette,
                            theme,
                            bump,
                            TextAlign::Center,
                        );
                    } else {
                        let disp = self.entry_display_name(&entry, bump);
                        canvas.draw_text_wrapped(
                            text,
                            disp,
                            lbl_r,
                            palette.text_primary,
                            11.5,
                            15.5,
                            TextAlign::Center,
                            2,
                        );
                    }

                    if hovered
                        && input.pointer_just_pressed
                        && !input.mod_shift
                        && !input.mod_ctrl
                        && checkbox_toggled_path.is_none()
                    {
                        pending_drag_start = Some(entry);
                    }
                    if hovered && input.secondary_just_released && !is_dragging {
                        right_clicked_entry = Some((abs_i, entry));
                    }
                }
            }
            let mut grid_scr = self.tab().scroll_offset;
            self.draw_vertical_scrollbar(
                canvas,
                input,
                palette,
                UiRect::new(
                    active_rect.right() - 12.0,
                    active_rect.y + 2.0,
                    10.0,
                    (active_rect.h - 4.0).max(0.0),
                ),
                total_rows,
                max_rows,
                &mut grid_scr,
                2,
                overlay_open,
            );
            self.tab_mut().scroll_offset = grid_scr;
        } else if matches!(view, ViewMode::SmallIcons | ViewMode::List) {
            let inner = active_rect.inset(10.0);
            let row_h = if self.options.compact_view {
                22.0
            } else {
                26.0
            };
            let col_w = 210.0;
            let rows_per_col = (inner.h / row_h).floor().max(1.0) as usize;
            let visible_cols = (inner.w / col_w).floor().max(1.0) as usize;
            let max_visible = rows_per_col * visible_cols;
            let max_scroll = count.div_ceil(rows_per_col).saturating_sub(visible_cols);
            if self.tab().scroll_offset > max_scroll {
                self.tab_mut().scroll_offset = max_scroll;
            }
            if !ui_blocked {
                if active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y != 0.0
                {
                    if input.scroll_delta_y > 0.0 {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_add(input.scroll_delta_y.abs() as usize)
                            .min(max_scroll);
                        self.tab_mut().scroll_offset = next;
                    } else {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_sub(input.scroll_delta_y.abs() as usize);
                        self.tab_mut().scroll_offset = next;
                    }
                }
                if count > 0 {
                    let mut sel = self.tab().selected_idx;
                    if input.key_up && sel > 0 {
                        sel -= 1;
                    } else if input.key_down && sel + 1 < count {
                        sel += 1;
                    } else if input.key_left && sel >= rows_per_col {
                        sel -= rows_per_col;
                    } else if input.key_right && sel + rows_per_col < count {
                        sel += rows_per_col;
                    }
                    self.move_file_focus(&ids, sel, input);
                    if reveal_selection {
                        let column = sel / rows_per_col;
                        let scroll = self.tab().scroll_offset;
                        if column < scroll {
                            self.tab_mut().scroll_offset = column;
                        } else if column >= scroll + visible_cols {
                            self.tab_mut().scroll_offset = column + 1 - visible_cols;
                        }
                    }
                    if input.key_enter {
                        activated_idx = Some(sel);
                    }
                }
            }
            if count == 0 {
                canvas.draw_text_aligned(
                    text,
                    empty_message,
                    UiRect::new(inner.x, inner.y + 24.0, inner.w, 26.0),
                    palette.text_secondary,
                    12.0,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                let start = self.tab().scroll_offset * rows_per_col;
                let end = (start + max_visible).min(count);
                for (vis_i, abs_i) in (start..end).enumerate() {
                    let Some(entry) = self.active_entries().get(ids[abs_i]).copied() else {
                        continue;
                    };
                    let entry_p = Path::new(entry.path.as_str());
                    let is_multi = self.multi_selected.iter().any(|p| p.as_path() == entry_p);
                    let c = vis_i / rows_per_col;
                    let r = vis_i % rows_per_col;
                    let row_r = UiRect::new(
                        inner.x + c as f32 * col_w,
                        inner.y + r as f32 * row_h,
                        (col_w - 6.0).min(inner.x + inner.w - (inner.x + c as f32 * col_w)),
                        row_h,
                    );
                    item_rects[abs_i] = Some(row_r);
                    let _ = self.motion_regions.insert(row_r);
                    let is_sel = !self.selection_explicit && abs_i == self.tab().selected_idx;
                    let hovered =
                        !ui_blocked && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let drop_here = entry.is_dir
                        && Self::eval_drop_zone(
                            &mut self.drop_zones,
                            self.drag.as_ref(),
                            in_trash,
                            row_r,
                            DropTarget::dir(entry_p, entry.name.as_str()),
                            entry_dnd,
                            drag_copy,
                            hovered_drop,
                        );
                    if drop_here {
                        RectWidget::rounded_bordered(
                            row_r,
                            ColorRgba::rgba(
                                palette.accent.r,
                                palette.accent.g,
                                palette.accent.b,
                                65,
                            ),
                            palette.accent,
                            4.0,
                        )
                        .draw(canvas, theme);
                    } else if is_sel || is_multi {
                        canvas.draw_rounded_box_sdf(
                            row_r,
                            4.0,
                            Some((palette.row_selected_bg, palette.row_selected_bg)),
                            1.0,
                            Some(palette.row_selected_border),
                        );
                    } else if hovered {
                        canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
                    }
                    let ic_r =
                        UiRect::new(row_r.x + 6.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                    self.draw_entry_thumb_or_icon(canvas, &entry, ic_r, theme, active_rect);
                    let name_r = UiRect::new(
                        row_r.x + 28.0,
                        row_r.y + 1.0,
                        (row_r.w - 32.0).max(20.0),
                        row_r.h - 2.0,
                    );
                    if self
                        .inline_rename
                        .as_ref()
                        .is_some_and(|ren| ren.target.as_path() == entry_p)
                    {
                        self.draw_inline_rename_box(
                            canvas,
                            text,
                            name_r,
                            palette,
                            theme,
                            bump,
                            TextAlign::Left,
                        );
                    } else {
                        canvas.draw_text_aligned(
                            text,
                            self.entry_display_name(&entry, bump),
                            name_r,
                            palette.text_primary,
                            12.0,
                            theme.line_height,
                            TextAlign::Left,
                        );
                    }
                    if hovered && input.pointer_just_pressed && !input.mod_shift && !input.mod_ctrl
                    {
                        pending_drag_start = Some(entry);
                    }
                    if hovered && input.secondary_just_released && !is_dragging {
                        right_clicked_entry = Some((abs_i, entry));
                    }
                }
            }
        } else {
            // ViewMode::Tiles or ViewMode::Content
            let inner = active_rect.inset(12.0);
            let is_content = view == ViewMode::Content;
            let (card_w, card_h, gap) = if is_content {
                (inner.w.max(160.0), 54.0, 4.0)
            } else {
                (252.0, 56.0, 8.0)
            };
            let cols = if is_content {
                1
            } else {
                ((inner.w + gap) / (card_w + gap)).floor().max(1.0) as usize
            };
            let max_rows = ((inner.h) / (card_h + gap)).floor().max(1.0) as usize;
            let total_rows = count.div_ceil(cols);
            let max_scroll = total_rows.saturating_sub(max_rows);
            if self.tab().scroll_offset > max_scroll {
                self.tab_mut().scroll_offset = max_scroll;
            }
            if !ui_blocked {
                if active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y != 0.0
                {
                    if input.scroll_delta_y > 0.0 {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_add(input.scroll_delta_y.abs() as usize)
                            .min(max_scroll);
                        self.tab_mut().scroll_offset = next;
                    } else {
                        let next = self
                            .tab()
                            .scroll_offset
                            .saturating_sub(input.scroll_delta_y.abs() as usize);
                        self.tab_mut().scroll_offset = next;
                    }
                }
                if count > 0 {
                    let mut sel = self.tab().selected_idx;
                    if input.key_up && sel >= cols {
                        sel -= cols;
                    } else if input.key_down && sel + cols < count {
                        sel += cols;
                    } else if input.key_left && sel > 0 {
                        sel -= 1;
                    } else if input.key_right && sel + 1 < count {
                        sel += 1;
                    }
                    self.move_file_focus(&ids, sel, input);
                    if reveal_selection {
                        let row = sel / cols;
                        let scroll = self.tab().scroll_offset;
                        if row < scroll {
                            self.tab_mut().scroll_offset = row;
                        } else if row >= scroll + max_rows {
                            self.tab_mut().scroll_offset = row + 1 - max_rows;
                        }
                    }
                    if input.key_enter {
                        activated_idx = Some(sel);
                    }
                }
            }
            if count == 0 {
                canvas.draw_text_aligned(
                    text,
                    empty_message,
                    UiRect::new(inner.x, inner.y + 24.0, inner.w, 26.0),
                    palette.text_secondary,
                    12.0,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                let start = self.tab().scroll_offset * cols;
                let end = (start + max_rows * cols).min(count);
                for (rel_i, abs_i) in (start..end).enumerate() {
                    let Some(entry) = self.active_entries().get(ids[abs_i]).copied() else {
                        continue;
                    };
                    let entry_p = Path::new(entry.path.as_str());
                    let is_multi = self.multi_selected.iter().any(|p| p.as_path() == entry_p);
                    let r = rel_i / cols;
                    let c = rel_i % cols;
                    let tr = UiRect::new(
                        inner.x + c as f32 * (card_w + gap),
                        inner.y + r as f32 * (card_h + gap),
                        card_w,
                        card_h,
                    );
                    item_rects[abs_i] = Some(tr);
                    let _ = self.motion_regions.insert(tr);
                    let is_sel = !self.selection_explicit && abs_i == self.tab().selected_idx;
                    let hovered =
                        !ui_blocked && tr.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let drop_here = entry.is_dir
                        && Self::eval_drop_zone(
                            &mut self.drop_zones,
                            self.drag.as_ref(),
                            in_trash,
                            tr,
                            DropTarget::dir(entry_p, entry.name.as_str()),
                            entry_dnd,
                            drag_copy,
                            hovered_drop,
                        );
                    if drop_here {
                        RectWidget::rounded_bordered(
                            tr,
                            ColorRgba::rgba(
                                palette.accent.r,
                                palette.accent.g,
                                palette.accent.b,
                                65,
                            ),
                            palette.accent,
                            5.0,
                        )
                        .draw(canvas, theme);
                    } else if is_sel || is_multi {
                        canvas.draw_rounded_box_sdf(
                            tr,
                            5.0,
                            Some((palette.row_selected_bg, palette.row_selected_bg)),
                            1.0,
                            Some(palette.row_selected_border),
                        );
                    } else if hovered {
                        canvas.fill_rounded_rect(tr, 5.0, palette.row_hover_bg);
                    }
                    let ic_r = UiRect::new(tr.x + 8.0, tr.y + 8.0, 38.0, 38.0);
                    self.draw_entry_thumb_or_icon(canvas, &entry, ic_r, theme, active_rect);

                    let title_w = if is_content {
                        (tr.w * 0.45).max(80.0)
                    } else {
                        (tr.w - 60.0).max(40.0)
                    };
                    let title_r = UiRect::new(tr.x + 54.0, tr.y + 6.0, title_w, 22.0);
                    if self
                        .inline_rename
                        .as_ref()
                        .is_some_and(|ren| ren.target.as_path() == entry_p)
                    {
                        self.draw_inline_rename_box(
                            canvas,
                            text,
                            title_r,
                            palette,
                            theme,
                            bump,
                            TextAlign::Left,
                        );
                    } else {
                        canvas.draw_text_aligned(
                            text,
                            self.entry_display_name(&entry, bump),
                            title_r,
                            palette.text_primary,
                            12.0,
                            theme.line_height,
                            TextAlign::Left,
                        );
                    }
                    let kind_lbl = type_label_for_entry(entry.name.as_str(), entry.is_dir, bump);
                    let sub_lbl = if entry.is_dir {
                        kind_lbl
                    } else {
                        let sz = format_size_human(entry.size_bytes, bump);
                        CycleArena::alloc_fmt(bump, format_args!("{kind_lbl}   {sz}"))
                    };
                    canvas.draw_text_aligned(
                        text,
                        sub_lbl,
                        UiRect::new(tr.x + 54.0, tr.y + 28.0, title_w, 18.0),
                        palette.text_secondary,
                        10.5,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    if is_content && tr.w > 400.0 {
                        let date_lbl = format_date_win11(entry.modified_secs, bump);
                        canvas.draw_text_aligned(
                            text,
                            CycleArena::alloc_fmt(bump, format_args!("Modificado: {date_lbl}")),
                            UiRect::new(
                                tr.x + 54.0 + title_w + 12.0,
                                tr.y + 14.0,
                                tr.w - title_w - 76.0,
                                24.0,
                            ),
                            palette.text_secondary,
                            11.0,
                            theme.line_height,
                            TextAlign::Right,
                        );
                    }
                    if is_content {
                        canvas.fill_rect(
                            UiRect::new(tr.x + 8.0, tr.y + tr.h + 1.0, tr.w - 16.0, 1.0),
                            palette.divider,
                        );
                    }
                    if hovered && input.pointer_just_pressed && !input.mod_shift && !input.mod_ctrl
                    {
                        pending_drag_start = Some(entry);
                    }
                    if hovered && input.secondary_just_released && !is_dragging {
                        right_clicked_entry = Some((abs_i, entry));
                    }
                }
            }
        }

        if let Some(grp) = toggle_group_name {
            self.toggle_group_collapsed(grp.as_str());
        }

        let did_toggle_checkbox = checkbox_toggled_path.is_some();
        if let Some((abs_i, path)) = checkbox_toggled_path {
            if !self.selection_explicit {
                self.multi_selected = self.effective_selected_paths();
            }
            if let Some(pos) = self.multi_selected.iter().position(|p| p == &path) {
                self.multi_selected.remove(pos);
            } else {
                self.multi_selected.push(path);
            }
            self.selection_explicit = true;
            self.tab_mut().selected_idx = abs_i;
            pending_drag_start = None;
        }

        if !ui_blocked && input.mod_ctrl && input.key_space && count > 0 {
            let index = self.tab().selected_idx;
            if let Some(entry) = self.active_entries().get(ids[index]).copied() {
                if !self.selection_explicit {
                    self.multi_selected = self.effective_selected_paths();
                }
                let path = Path::new(entry.path.as_str());
                if let Some(pos) = self.multi_selected.iter().position(|p| p == path) {
                    self.multi_selected.remove(pos);
                } else {
                    self.multi_selected.push(path.to_path_buf());
                }
                self.selection_explicit = true;
                self.last_anchor_idx = Some(index);
            }
        }

        // Hit-testing, marquee, click selection, double-click open
        let hit = item_rects
            .iter()
            .position(|r| r.is_some_and(|r| r.contains(input.pointer_pos.0, input.pointer_pos.1)));
        if !ui_blocked && !is_dragging && !did_toggle_checkbox {
            if input.pointer_just_pressed
                && hit.is_none()
                && active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                && self.col_resizing.is_none()
                && self.scrollbar_drag.is_none()
                && toggle_group_name.is_none()
            {
                self.marquee_start = Some(input.pointer_pos);
                self.marquee_base.clear();
                if input.mod_ctrl {
                    self.marquee_base.extend(self.effective_selected_paths());
                }
                self.selection_explicit = true;
                self.multi_selected.clear();
            }
            if let Some((sx, sy)) = self.marquee_start {
                let (px, py) = input.pointer_pos;
                let rect = UiRect::new(sx.min(px), sy.min(py), (px - sx).abs(), (py - sy).abs());
                self.pending_redraw = true;
                self.multi_selected.clone_from(&self.marquee_base);
                for (i, r) in item_rects.iter().enumerate() {
                    if r.is_some_and(|r| {
                        r.x < rect.x + rect.w
                            && r.x + r.w > rect.x
                            && r.y < rect.y + rect.h
                            && r.y + r.h > rect.y
                    }) {
                        let Some(entry) = self.active_entries().get(ids[i]) else {
                            continue;
                        };
                        let path = Path::new(entry.path.as_str());
                        if !self.multi_selected.iter().any(|p| p == path) {
                            self.multi_selected.push(path.to_path_buf());
                        }
                    }
                }
                RectWidget::bordered(
                    rect,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 35),
                    palette.accent,
                )
                .draw(canvas, theme);
                if !input.pointer_pressed {
                    self.marquee_start = None;
                }
            } else if let Some(i) = hit.filter(|_| input.pointer_just_released) {
                let entry = self.active_entries().get(ids[i]).copied();
                if let Some(entry) = entry {
                    if input.mod_shift {
                        self.extend_file_selection(&ids, i, input.mod_ctrl);
                    } else if input.mod_ctrl {
                        if !self.selection_explicit {
                            self.multi_selected = self.effective_selected_paths();
                        }
                        let path = Path::new(entry.path.as_str());
                        if let Some(pos) = self.multi_selected.iter().position(|p| p == path) {
                            self.multi_selected.remove(pos);
                        } else {
                            self.multi_selected.push(path.to_path_buf());
                        }
                        self.last_anchor_idx = Some(i);
                    } else {
                        self.multi_selected.clear();
                        self.multi_selected.push(PathBuf::from(entry.path.as_str()));
                        self.last_anchor_idx = Some(i);
                        let now = Instant::now();
                        if self.options.single_click_open
                            || self.last_click.is_some_and(|(t, idx)| {
                                idx == i && now.duration_since(t).as_millis() <= 450
                            })
                        {
                            activated_idx = Some(i);
                            self.last_click = None;
                        } else {
                            self.last_click = Some((now, i));
                        }
                    }
                    if input.mod_ctrl || input.mod_shift {
                        self.last_click = None;
                    }
                    self.tab_mut().selected_idx = i;
                    self.selection_explicit = true;
                    self.pending_redraw = true;
                }
            }
        }

        if !in_trash
            && !ui_blocked
            && is_dragging
            && hovered_drop.is_none()
            && dnd_pos.is_some_and(|(dx, dy)| active_rect.contains(dx, dy))
            && Self::target_accepts_drag(self.drag.as_ref(), in_trash, active_cwd_target, drag_copy)
        {
            RectWidget::bordered(
                active_rect,
                ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 35),
                palette.accent,
            )
            .draw(canvas, theme);
        }

        if let Some(idx) = activated_idx {
            if let Some(entry) = ids
                .get(idx)
                .and_then(|id| self.active_entries().get(*id))
                .copied()
            {
                let ep = Path::new(entry.path.as_str());
                if entry.is_dir {
                    self.navigate_to(ep);
                } else if self.save_file_name.is_some() {
                    self.save_file_name = Some(InlineStr::from_str_truncate(entry.name.as_str()));
                    self.overwrite_target = None;
                } else if self.pick_image_mode {
                    if crate::is_pickable_wallpaper_image(ep) {
                        if let Some(ref out) = self.picked_output {
                            if let Ok(mut guard) = out.lock() {
                                *guard = Some(ep.to_path_buf());
                            }
                        }
                        self.should_exit = true;
                    } else {
                        self.set_status("Formato no compatible (usa PNG, JPG, WEBP o BMP)");
                    }
                } else {
                    crate::open_file_path(ep);
                }
            }
        }

        if let Some(entry) = pending_drag_start {
            if !ui_blocked {
                if let Some(start_pos) = input.valid_pointer_pos() {
                    let entry_path = PathBuf::from(entry.path.as_str());
                    let sources = if self.multi_selected.iter().any(|p| p == &entry_path) {
                        self.multi_selected.clone()
                    } else {
                        vec![entry_path]
                    };
                    let label = if sources.len() > 1 {
                        InlineStr::from_str_truncate(&format!("{} elementos", sources.len()))
                    } else {
                        InlineStr::from_str_truncate(entry.name.as_str())
                    };
                    let has_dirs = self.active_entries().iter().any(|(_, e)| {
                        e.is_dir
                            && sources
                                .iter()
                                .any(|p| p.as_path() == Path::new(e.path.as_str()))
                    });
                    self.drag = Some(DragState {
                        has_dirs,
                        is_dir_single: sources.len() == 1 && entry.is_dir,
                        sources,
                        label,
                        start_pos,
                        active: false,
                    });
                }
            }
        }

        // Open the context menu for the pointer target.
        if !ui_blocked
            && !is_dragging
            && input.secondary_just_released
            && active_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            let target = if let Some((abs_i, entry)) = right_clicked_entry {
                if !self
                    .multi_selected
                    .iter()
                    .any(|p| p == Path::new(entry.path.as_str()))
                {
                    self.multi_selected.clear();
                    self.multi_selected.push(PathBuf::from(entry.path.as_str()));
                }
                self.selection_explicit = true;
                self.tab_mut().selected_idx = abs_i;
                Some((
                    InlineStr::from_str_truncate(entry.path.as_str()),
                    entry.is_dir,
                ))
            } else {
                None
            };
            let anchor = UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0);
            if in_trash && target.is_some() {
                self.open_flyout_at(
                    CommandFlyout::TrashContext {
                        target,
                        submenu: None,
                    },
                    anchor,
                    260.0,
                    240.0,
                );
            } else if let Some((path, true)) = target {
                self.open_flyout_at(
                    CommandFlyout::FolderItemContext {
                        path,
                        submenu: None,
                    },
                    anchor,
                    374.0,
                    420.0,
                );
            } else if target.is_none() {
                self.open_flyout_at(
                    CommandFlyout::FolderContext {
                        expanded: input.mod_shift,
                        submenu: None,
                    },
                    anchor,
                    280.0,
                    300.0,
                );
            } else {
                self.open_flyout_at(
                    CommandFlyout::FileContext {
                        target,
                        submenu: None,
                    },
                    anchor,
                    374.0,
                    420.0,
                );
            }
        }

        count
    }
}
