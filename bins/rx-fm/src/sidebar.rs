#![forbid(unsafe_code)]

//! Windows 11 left navigation pane (`Inicio`, `Galería`, pinned Quick access,
//! expandable `Este equipo` volume/folder tree, `Red`, and `Papelera`).

use std::path::{Path, PathBuf};

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    ColorRgba, InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect,
};

use crate::extras::rebuild_tree_this_pc;
use crate::fs_ops::{load_places_and_bookmarks, reorder_gtk_bookmark, BookmarkSlot};
use crate::model::{BookmarkDragState, CommandFlyout, DragBadge, DropTarget, Location};
use crate::theme_win11::{draw_fluent_icon, draw_sidebar_accent_pill, FluentIcon, FmPalette};
use crate::udisks::{mount_udisks2, query_udisks2_devices};
use crate::FmApp;

impl FmApp {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_sidebar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        sidebar_r: UiRect,
        win_size: (f32, f32),
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) {
        let row_h = if self.options.compact_view {
            24.0
        } else {
            30.0
        };
        let font_sz = (theme.font_size - 1.5).clamp(11.0, 13.0);
        let in_trash = self.in_trash();
        let home = self.home_path.clone();
        let trash = self.trash_path.clone();

        let mut desktop_bm: Option<BookmarkSlot> = None;
        let mut extra_bookmarks = ArenaVec::new_in(bump);
        for (_, b) in self.bookmarks.iter() {
            if b.is_bookmark
                || (self.options.sidebar_flags[3] && matches!(b.icon, "user-home" | "computer"))
            {
                extra_bookmarks.push(*b);
            } else if Path::new(b.path.as_str()) == home.join("Desktop").as_path() {
                desktop_bm = Some(*b);
            }
        }

        let total_rows = 2
            + usize::from(desktop_bm.is_some())
            + extra_bookmarks.len()
            + 1
            + usize::from(self.options.sidebar_flags[0])
            + usize::from(self.options.sidebar_flags[1])
            + if self.options.sidebar_flags[0] && self.this_pc_expanded {
                self.tree_nodes.len() + self.volumes.iter().filter(|v| !v.mounted).count()
            } else {
                0
            }
            + if self.options.sidebar_flags[1] && self.network_expanded {
                self.volumes.iter().filter(|v| v.is_network).count()
            } else {
                0
            }
            + if self.options.sidebar_flags[2] {
                self.bookmarks
                    .iter()
                    .filter(|(_, b)| {
                        matches!(
                            b.icon,
                            "folder-documents"
                                | "folder-pictures"
                                | "folder-music"
                                | "folder-videos"
                        )
                    })
                    .count()
            } else {
                0
            };
        let visible_rows = ((sidebar_r.h - 16.0) / (row_h + 2.0)).floor().max(1.0) as usize;
        let sb_track = UiRect::new(
            sidebar_r.right() - 12.0,
            sidebar_r.y + 6.0,
            11.0,
            (sidebar_r.h - 12.0).max(0.0),
        );
        let has_sb = total_rows > visible_rows;
        let sb_busy = has_sb
            && (self.scrollbar_drag.is_some()
                || sb_track.contains(input.pointer_pos.0, input.pointer_pos.1));
        let ui_blocked = overlay_open || self.inline_rename.is_some() || sb_busy;

        canvas.fill_rect(sidebar_r, palette.sidebar_bg);
        canvas.fill_rect(
            UiRect::new(
                sidebar_r.x + sidebar_r.w - 1.0,
                sidebar_r.y,
                1.0,
                sidebar_r.h,
            ),
            palette.divider,
        );

        if !overlay_open
            && self.inline_rename.is_none()
            && sidebar_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            && input.scroll_delta_y != 0.0
        {
            if input.scroll_delta_y > 0.0 {
                self.sidebar_scroll = self
                    .sidebar_scroll
                    .saturating_add(input.scroll_delta_y.abs() as usize);
            } else {
                self.sidebar_scroll = self
                    .sidebar_scroll
                    .saturating_sub(input.scroll_delta_y.abs() as usize);
            }
        }

        let sb_gutter = if has_sb { 10.0 } else { 0.0 };
        let mut sb_rest = UiRect::new(
            sidebar_r.x + 6.0,
            sidebar_r.y + 8.0,
            (sidebar_r.w - 13.0 - sb_gutter).max(60.0),
            (sidebar_r.h - 16.0).max(40.0),
        );
        let sidebar_pos = self.dnd_hover_pos.unwrap_or(input.pointer_pos);
        let mut pointer_on_sidebar_item = false;

        let mut nav_loc: Option<Location> = None;
        let mut toggle_tree_path: Option<PathBuf> = None;
        let mut bm_drop_target: Option<usize> = None;

        // Scrollable virtual item counter for clamping sidebar_scroll
        let max_scroll = total_rows.saturating_sub(visible_rows);
        if self.sidebar_scroll > max_scroll {
            self.sidebar_scroll = max_scroll;
        }
        let mut skip_left = self.sidebar_scroll;

        // Helper closure-style macro/block via local functions
        // 1. Inicio & Galería
        for (label, icon, loc) in [
            ("Inicio", "go-home", Location::Home),
            ("Galería", "folder-pictures", Location::Gallery),
        ] {
            if skip_left > 0 {
                skip_left -= 1;
                continue;
            }
            if sb_rest.h < row_h {
                break;
            }
            let (row_r, next_rest) = sb_rest.split_top(row_h);
            pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let (_, next_rest) = next_rest.split_top(1.0);
            sb_rest = next_rest;

            let active = self.tab().location == loc;
            let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
            if active {
                canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                draw_sidebar_accent_pill(canvas, row_r, palette.accent);
            } else if hovered {
                canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
            }
            let ic_r = UiRect::new(row_r.x + 14.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
            self.draw_entry_icon(canvas, icon, true, ic_r, theme);
            let txt_r = UiRect::new(row_r.x + 38.0, row_r.y, (row_r.w - 46.0).max(16.0), row_r.h);
            canvas.draw_text_aligned(
                text,
                label,
                txt_r,
                palette.text_primary,
                font_sz,
                theme.line_height,
                TextAlign::Left,
            );
            if hovered && input.secondary_just_released && !is_dragging && loc == Location::Home {
                self.open_flyout_at(
                    CommandFlyout::SidebarHome,
                    UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                    340.0,
                    181.0,
                );
            }
            if hovered && input.pointer_just_released && !is_dragging {
                nav_loc = Some(loc);
            }
        }

        // Divider + PinBookmark index 0 header zone (preserves 3-zone DnD pinning at index 0)
        if sb_rest.h >= 16.0 {
            let (div_zone, next_rest) = sb_rest.split_top(16.0);
            sb_rest = next_rest;
            let pin_hdr_hover = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                div_zone,
                DropTarget::PinBookmark { index: 0 },
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            );
            if pin_hdr_hover {
                RectWidget::rounded_bordered(
                    div_zone,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 65),
                    palette.accent,
                    4.0,
                )
                .draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    "+ Anclar al inicio",
                    div_zone,
                    palette.accent,
                    10.5,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                canvas.fill_rect(
                    UiRect::new(div_zone.x + 8.0, div_zone.y + 7.5, div_zone.w - 16.0, 1.0),
                    palette.divider,
                );
            }
        }

        // 2. Desktop (pinned)
        if let Some(desk) = desktop_bm {
            if skip_left > 0 {
                skip_left -= 1;
            } else if sb_rest.h >= row_h {
                let (row_r, next_rest) = sb_rest.split_top(row_h);
                pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let (_, next_rest) = next_rest.split_top(1.0);
                sb_rest = next_rest;
                let desk_path = Path::new(desk.path.as_str());
                let active = self.tab().location.as_dir_path() == Some(desk_path);
                let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                let drop_here = Self::eval_drop_zone(
                    &mut self.drop_zones,
                    self.drag.as_ref(),
                    in_trash,
                    row_r,
                    DropTarget::dir(desk_path, desk.label.as_str()),
                    if is_dragging { dnd_pos } else { None },
                    drag_copy,
                    hovered_drop,
                );
                if drop_here {
                    RectWidget::rounded_bordered(
                        row_r,
                        ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 65),
                        palette.accent,
                        5.0,
                    )
                    .draw(canvas, theme);
                } else if active {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                    draw_sidebar_accent_pill(canvas, row_r, palette.accent);
                } else if hovered {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                }
                let ic_r =
                    UiRect::new(row_r.x + 14.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                self.draw_entry_icon(canvas, desk.icon, true, ic_r, theme);
                let txt_r =
                    UiRect::new(row_r.x + 38.0, row_r.y, (row_r.w - 62.0).max(16.0), row_r.h);
                canvas.draw_text_aligned(
                    text,
                    CycleArena::alloc_str(bump, desk.label.as_str()),
                    txt_r,
                    palette.text_primary,
                    font_sz,
                    theme.line_height,
                    TextAlign::Left,
                );
                draw_fluent_icon(
                    canvas,
                    FluentIcon::Pushpin,
                    UiRect::new(
                        row_r.x + row_r.w - 20.0,
                        row_r.y + (row_r.h - 13.0) * 0.5,
                        13.0,
                        13.0,
                    ),
                    palette.text_secondary,
                    palette.accent,
                );
                if hovered && input.pointer_just_released && !is_dragging {
                    nav_loc = Some(Location::Dir(desk_path.to_path_buf()));
                }
            }
        }

        // 3. Pinned Quick Access bookmarks (preserves 3-zone DnD + reorder)
        if let Some(ref mut bm_drag) = self.bookmark_drag {
            if input.pointer_pressed {
                if let Some((_, py)) = input.valid_pointer_pos() {
                    if (py - bm_drag.start_y).abs() >= 6.0 {
                        bm_drag.active = true;
                    }
                }
            }
        }
        let bm_reordering = self.bookmark_drag.as_ref().is_some_and(|b| b.active);
        let mut bm_start_drag: Option<(PathBuf, InlineStr<32>, &'static str, f32)> = None;

        for (abs_bm_idx, bm) in extra_bookmarks.iter().enumerate() {
            if skip_left > 0 {
                skip_left -= 1;
                continue;
            }
            if sb_rest.h < row_h {
                break;
            }
            let (row_r, next_rest) = sb_rest.split_top(row_h);
            pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let (_, next_rest) = next_rest.split_top(1.0);
            sb_rest = next_rest;

            let bm_path = Path::new(bm.path.as_str());
            let active = self.tab().location.as_dir_path() == Some(bm_path);
            let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);

            let edge_h = 6.0_f32.min(row_r.h * 0.3);
            let top_r = UiRect::new(row_r.x, row_r.y, row_r.w, edge_h);
            let bot_y = (row_r.y + row_r.h - edge_h).max(row_r.y);
            let bot_r = UiRect::new(
                row_r.x,
                bot_y,
                row_r.w,
                (row_r.y + row_r.h - bot_y).max(0.0),
            );
            let pin_top = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                top_r,
                DropTarget::PinBookmark { index: abs_bm_idx },
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            );
            let pin_bot = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                bot_r,
                DropTarget::PinBookmark {
                    index: abs_bm_idx + 1,
                },
                if is_dragging && !pin_top {
                    dnd_pos
                } else {
                    None
                },
                drag_copy,
                hovered_drop,
            );
            let drop_here = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                row_r,
                DropTarget::dir(bm_path, bm.label.as_str()),
                if is_dragging && !pin_top && !pin_bot {
                    dnd_pos
                } else {
                    None
                },
                drag_copy,
                hovered_drop,
            );

            if drop_here {
                RectWidget::rounded_bordered(
                    row_r,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 65),
                    palette.accent,
                    5.0,
                )
                .draw(canvas, theme);
            } else if active {
                canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                draw_sidebar_accent_pill(canvas, row_r, palette.accent);
            } else if hovered {
                canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
            }

            let insert_line_y = if pin_top {
                Some(row_r.y)
            } else if pin_bot {
                Some(row_r.y + row_r.h)
            } else if !is_dragging && bm_reordering && hovered {
                let insert_after = sidebar_pos.1 > row_r.y + row_r.h * 0.5;
                bm_drop_target = Some(if insert_after {
                    abs_bm_idx + 1
                } else {
                    abs_bm_idx
                });
                Some(if insert_after {
                    row_r.y + row_r.h
                } else {
                    row_r.y
                })
            } else {
                None
            };

            if hovered && !ui_blocked && input.pointer_just_pressed && !is_dragging {
                if let Some((_, py)) = input.valid_pointer_pos() {
                    bm_start_drag = Some((bm_path.to_path_buf(), bm.label, bm.icon, py));
                }
            }
            if hovered
                && !ui_blocked
                && input.pointer_just_released
                && !is_dragging
                && !bm_reordering
            {
                nav_loc = Some(Location::Dir(bm_path.to_path_buf()));
            }
            if hovered && !ui_blocked && input.secondary_just_released && !is_dragging {
                self.open_flyout_at(
                    CommandFlyout::SidebarBookmark {
                        path: bm_path.to_path_buf(),
                        label: InlineStr::from_str_truncate(bm.label.as_str()),
                    },
                    UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                    208.0,
                    214.0,
                );
            }

            let ic_r = UiRect::new(row_r.x + 14.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
            self.draw_entry_icon(canvas, bm.icon, true, ic_r, theme);
            let txt_r = UiRect::new(row_r.x + 38.0, row_r.y, (row_r.w - 62.0).max(16.0), row_r.h);
            canvas.draw_text_aligned(
                text,
                CycleArena::alloc_str(bump, bm.label.as_str()),
                txt_r,
                palette.text_primary,
                font_sz,
                theme.line_height,
                TextAlign::Left,
            );
            draw_fluent_icon(
                canvas,
                FluentIcon::Pushpin,
                UiRect::new(
                    row_r.x + row_r.w - 20.0,
                    row_r.y + (row_r.h - 13.0) * 0.5,
                    13.0,
                    13.0,
                ),
                palette.text_secondary,
                palette.accent,
            );
            if let Some(line_y) = insert_line_y {
                canvas.fill_rect(
                    UiRect::new(row_r.x + 4.0, line_y - 1.0, row_r.w - 8.0, 2.0),
                    palette.accent,
                );
            }
        }

        if let Some((path, label, icon, start_y)) = bm_start_drag {
            self.bookmark_drag = Some(BookmarkDragState {
                path,
                label,
                icon,
                start_y,
                active: false,
            });
        }
        if !input.pointer_pressed {
            if let Some(bm_drag) = self.bookmark_drag.take() {
                if bm_drag.active {
                    if let Some(dst_idx) = bm_drop_target {
                        if reorder_gtk_bookmark(&self.bookmarks, &bm_drag.path, dst_idx).is_ok() {
                            load_places_and_bookmarks(&mut self.bookmarks);
                            self.set_status("Marcadores reordenados");
                        }
                    }
                    self.schedule_redraw();
                }
            }
        }

        // Divider + PinBookmark append zone below Quick Access
        if sb_rest.h >= 16.0 {
            let (div_zone, next_rest) = sb_rest.split_top(16.0);
            sb_rest = next_rest;
            let pin_end_hover = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                div_zone,
                DropTarget::PinBookmark {
                    index: extra_bookmarks.len(),
                },
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            );
            if pin_end_hover {
                RectWidget::rounded_bordered(
                    div_zone,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 65),
                    palette.accent,
                    4.0,
                )
                .draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    "+ Anclar aquí",
                    div_zone,
                    palette.accent,
                    10.5,
                    theme.line_height,
                    TextAlign::Center,
                );
            } else {
                canvas.fill_rect(
                    UiRect::new(div_zone.x + 8.0, div_zone.y + 7.5, div_zone.w - 16.0, 1.0),
                    palette.divider,
                );
            }
        }

        // Optional libraries use the existing native places and their icons.
        if self.options.sidebar_flags[2] {
            let mut libraries = ArenaVec::new_in(bump);
            for (_, bookmark) in self.bookmarks.iter().filter(|(_, b)| {
                matches!(
                    b.icon,
                    "folder-documents" | "folder-pictures" | "folder-music" | "folder-videos"
                )
            }) {
                libraries.push(*bookmark);
            }
            for bookmark in libraries.iter() {
                if skip_left > 0 {
                    skip_left -= 1;
                    continue;
                }
                if sb_rest.h < row_h {
                    break;
                }
                let (row_r, next) = sb_rest.split_top(row_h);
                pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let (_, next) = next.split_top(1.0);
                sb_rest = next;
                let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                }
                self.draw_entry_icon(
                    canvas,
                    bookmark.icon,
                    true,
                    UiRect::new(row_r.x + 14.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0),
                    theme,
                );
                canvas.draw_text_aligned(
                    text,
                    bookmark.label.as_str(),
                    UiRect::new(row_r.x + 38.0, row_r.y, (row_r.w - 46.0).max(16.0), row_r.h),
                    palette.text_primary,
                    font_sz,
                    theme.line_height,
                    TextAlign::Left,
                );
                if hovered && input.pointer_just_released && !is_dragging {
                    nav_loc = Some(Location::Dir(PathBuf::from(bookmark.path.as_str())));
                }
            }
        }

        // 4. Expandable Este equipo
        if self.options.sidebar_flags[0] {
            if skip_left == 0 && sb_rest.h >= row_h {
                let (row_r, next_rest) = sb_rest.split_top(row_h);
                pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let (_, next_rest) = next_rest.split_top(1.0);
                sb_rest = next_rest;
                let active = self.tab().location == Location::ThisPc;
                let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                if active {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                    draw_sidebar_accent_pill(canvas, row_r, palette.accent);
                } else if hovered {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                }
                let chev_r = UiRect::new(row_r.x + 2.0, row_r.y, 16.0, row_r.h);
                draw_fluent_icon(
                    canvas,
                    if self.this_pc_expanded {
                        FluentIcon::ChevronDown
                    } else {
                        FluentIcon::ChevronRight
                    },
                    UiRect::new(
                        chev_r.x + 1.0,
                        chev_r.y + (row_r.h - 14.0) * 0.5,
                        14.0,
                        14.0,
                    ),
                    palette.text_secondary,
                    palette.accent,
                );
                let ic_r =
                    UiRect::new(row_r.x + 20.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                self.draw_entry_icon(canvas, "computer", true, ic_r, theme);
                let txt_r =
                    UiRect::new(row_r.x + 42.0, row_r.y, (row_r.w - 46.0).max(16.0), row_r.h);
                canvas.draw_text_aligned(
                    text,
                    "Este equipo",
                    txt_r,
                    palette.text_primary,
                    font_sz,
                    theme.line_height,
                    TextAlign::Left,
                );
                if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                    if chev_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        self.this_pc_expanded = !self.this_pc_expanded;
                        self.schedule_redraw();
                        if self.this_pc_expanded {
                            rebuild_tree_this_pc(
                                &mut self.tree_nodes,
                                &self.volumes,
                                &self.tree_expanded,
                                self.show_hidden,
                            );
                        }
                    } else {
                        nav_loc = Some(Location::ThisPc);
                    }
                }
            } else if skip_left > 0 {
                skip_left = skip_left.saturating_sub(1);
            }

            // Expanded Este equipo volumes & recursive directories
            if self.this_pc_expanded {
                let mut tree_list = ArenaVec::new_in(bump);
                for (_, node) in self.tree_nodes.iter() {
                    tree_list.push(*node);
                }
                for node in tree_list.iter() {
                    if skip_left > 0 {
                        skip_left -= 1;
                        continue;
                    }
                    if sb_rest.h < row_h {
                        break;
                    }
                    let (row_r, next_rest) = sb_rest.split_top(row_h);
                    pointer_on_sidebar_item |=
                        row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let (_, next_rest) = next_rest.split_top(1.0);
                    sb_rest = next_rest;

                    let indent = (f32::from(node.depth) * 12.0).min(64.0);
                    let node_path = Path::new(node.path.as_str());
                    let active = self.tab().location.as_dir_path() == Some(node_path);
                    let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);

                    let drop_here = Self::eval_drop_zone(
                        &mut self.drop_zones,
                        self.drag.as_ref(),
                        in_trash,
                        row_r,
                        DropTarget::dir(node_path, node.name.as_str()),
                        if is_dragging { dnd_pos } else { None },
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
                            5.0,
                        )
                        .draw(canvas, theme);
                    } else if active {
                        canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                        draw_sidebar_accent_pill(canvas, row_r, palette.accent);
                    } else if hovered {
                        canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                    }

                    let chev_r = UiRect::new(row_r.x + indent, row_r.y, 16.0, row_r.h);
                    if node.has_children {
                        draw_fluent_icon(
                            canvas,
                            if node.expanded {
                                FluentIcon::ChevronDown
                            } else {
                                FluentIcon::ChevronRight
                            },
                            UiRect::new(
                                chev_r.x + 1.0,
                                chev_r.y + (row_r.h - 14.0) * 0.5,
                                14.0,
                                14.0,
                            ),
                            palette.text_secondary,
                            palette.accent,
                        );
                    }
                    let ic_r = UiRect::new(
                        chev_r.x + 17.0,
                        row_r.y + (row_r.h - 16.0) * 0.5,
                        16.0,
                        16.0,
                    );
                    self.draw_entry_icon(canvas, node.icon, true, ic_r, theme);
                    let txt_r = UiRect::new(
                        ic_r.x + 21.0,
                        row_r.y,
                        (row_r.x + row_r.w - ic_r.x - 24.0).max(16.0),
                        row_r.h,
                    );
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, node.name.as_str()),
                        txt_r,
                        palette.text_primary,
                        font_sz,
                        theme.line_height,
                        TextAlign::Left,
                    );

                    if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                        if node.has_children
                            && chev_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        {
                            toggle_tree_path = Some(node_path.to_path_buf());
                        } else {
                            nav_loc = Some(Location::Dir(node_path.to_path_buf()));
                        }
                    }
                }

                // Unmounted removable UDisks drives under Este equipo
                let mut mount_req: Option<usize> = None;
                let mut unmounted = ArenaVec::new_in(bump);
                for (vi, v) in self.volumes.iter().enumerate() {
                    if !v.mounted {
                        unmounted.push((vi, v.label));
                    }
                }
                for &(vi, lbl) in unmounted.iter() {
                    if sb_rest.h < row_h {
                        break;
                    }
                    let (row_r, next_rest) = sb_rest.split_top(row_h);
                    pointer_on_sidebar_item |=
                        row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let (_, next_rest) = next_rest.split_top(1.0);
                    sb_rest = next_rest;
                    let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                    if hovered {
                        canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                    }
                    let ic_r =
                        UiRect::new(row_r.x + 28.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                    self.draw_entry_icon(canvas, "drive-removable-media", true, ic_r, theme);
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, lbl.as_str()),
                        UiRect::new(
                            ic_r.x + 21.0,
                            row_r.y,
                            (row_r.x + row_r.w - ic_r.x - 24.0).max(16.0),
                            row_r.h,
                        ),
                        palette.text_secondary,
                        font_sz,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                        mount_req = Some(vi);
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
            }
        }
        // 5. Red
        if self.options.sidebar_flags[1] {
            if skip_left == 0 && sb_rest.h >= row_h {
                let (row_r, next_rest) = sb_rest.split_top(row_h);
                pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let (_, next_rest) = next_rest.split_top(1.0);
                sb_rest = next_rest;
                let active = self.tab().location == Location::Network;
                let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                if active {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                    draw_sidebar_accent_pill(canvas, row_r, palette.accent);
                } else if hovered {
                    canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                }
                let chev_r = UiRect::new(row_r.x + 2.0, row_r.y, 16.0, row_r.h);
                draw_fluent_icon(
                    canvas,
                    if self.network_expanded {
                        FluentIcon::ChevronDown
                    } else {
                        FluentIcon::ChevronRight
                    },
                    UiRect::new(
                        chev_r.x + 1.0,
                        chev_r.y + (row_r.h - 14.0) * 0.5,
                        14.0,
                        14.0,
                    ),
                    palette.text_secondary,
                    palette.accent,
                );
                let ic_r =
                    UiRect::new(row_r.x + 20.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                self.draw_entry_icon(canvas, "network-workgroup", true, ic_r, theme);
                canvas.draw_text_aligned(
                    text,
                    "Red",
                    UiRect::new(row_r.x + 42.0, row_r.y, (row_r.w - 46.0).max(16.0), row_r.h),
                    palette.text_primary,
                    font_sz,
                    theme.line_height,
                    TextAlign::Left,
                );
                if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                    if chev_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        self.network_expanded = !self.network_expanded;
                        self.schedule_redraw();
                    } else {
                        nav_loc = Some(Location::Network);
                    }
                }
            } else if skip_left > 0 {
                skip_left = skip_left.saturating_sub(1);
            }
            if self.network_expanded {
                let mut net_vols = ArenaVec::new_in(bump);
                for v in &self.volumes {
                    if v.is_network {
                        net_vols.push((v.label, v.mount_point));
                    }
                }
                for &(lbl, mp) in net_vols.iter() {
                    if sb_rest.h < row_h {
                        break;
                    }
                    let (row_r, next_rest) = sb_rest.split_top(row_h);
                    pointer_on_sidebar_item |=
                        row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    sb_rest = next_rest;
                    let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
                    if hovered {
                        canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
                    }
                    let ic_r =
                        UiRect::new(row_r.x + 28.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
                    self.draw_entry_icon(canvas, "folder-remote", true, ic_r, theme);
                    canvas.draw_text_aligned(
                        text,
                        CycleArena::alloc_str(bump, lbl.as_str()),
                        UiRect::new(
                            ic_r.x + 21.0,
                            row_r.y,
                            (row_r.x + row_r.w - ic_r.x - 24.0).max(16.0),
                            row_r.h,
                        ),
                        palette.text_primary,
                        font_sz,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                        nav_loc = Some(Location::Dir(PathBuf::from(mp.as_str())));
                    }
                }
            }
        }
        // 6. Papelera
        if skip_left == 0 && sb_rest.h >= row_h {
            let (row_r, next_rest) = sb_rest.split_top(row_h);
            pointer_on_sidebar_item |= row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            sb_rest = next_rest;
            let active = self.tab().location == Location::Trash
                || self.tab().location.as_dir_path() == Some(trash.as_path());
            let hovered = !ui_blocked && row_r.contains(sidebar_pos.0, sidebar_pos.1);
            let drop_here = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                row_r,
                DropTarget::Trash,
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            );
            if drop_here {
                RectWidget::rounded_bordered(
                    row_r,
                    ColorRgba::rgba(palette.danger.r, palette.danger.g, palette.danger.b, 65),
                    palette.danger,
                    5.0,
                )
                .draw(canvas, theme);
            } else if active {
                canvas.fill_rounded_rect(row_r, 5.0, palette.sidebar_selected_bg);
                draw_sidebar_accent_pill(canvas, row_r, palette.accent);
            } else if hovered {
                canvas.fill_rounded_rect(row_r, 5.0, palette.row_hover_bg);
            }
            let ic_r = UiRect::new(row_r.x + 20.0, row_r.y + (row_r.h - 16.0) * 0.5, 16.0, 16.0);
            self.draw_entry_icon(canvas, "user-trash", true, ic_r, theme);
            canvas.draw_text_aligned(
                text,
                "Papelera",
                UiRect::new(row_r.x + 42.0, row_r.y, (row_r.w - 46.0).max(16.0), row_r.h),
                palette.text_primary,
                font_sz,
                theme.line_height,
                TextAlign::Left,
            );
            if hovered && !ui_blocked && input.pointer_just_released && !is_dragging {
                nav_loc = Some(Location::Trash);
            }
        }

        // Fallback drop target on remaining empty sidebar space for pinning bookmarks (preserves existing test)
        if sb_rest.h >= 16.0 {
            let _ = Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                sb_rest,
                DropTarget::PinBookmark {
                    index: extra_bookmarks.len(),
                },
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            );
        }

        if !ui_blocked
            && !is_dragging
            && input.secondary_just_released
            && !pointer_on_sidebar_item
            && sidebar_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.open_flyout_at(
                CommandFlyout::SidebarBackground,
                UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                252.0,
                172.0,
            );
        }

        // Bookmark drag floating badge (only while pointer_pressed)
        if let Some((bm_label, bm_icon)) = self
            .bookmark_drag
            .as_ref()
            .filter(|b| b.active && input.pointer_pressed)
            .map(|b| (b.label, b.icon))
        {
            if let Some(pos) = input.valid_pointer_pos() {
                let border_col = if bm_drop_target.is_some() {
                    palette.accent
                } else {
                    palette.flyout_border
                };
                let label_text = CycleArena::alloc_str(bump, bm_label.as_str());
                self.draw_drag_preview_badge(
                    canvas,
                    text,
                    theme,
                    win_size,
                    DragBadge {
                        pos,
                        border_col,
                        icon_name: bm_icon,
                        is_dir: true,
                        label: label_text,
                    },
                );
            }
        }
        if !input.pointer_pressed && self.bookmark_drag.take().is_some_and(|b| b.active) {
            self.schedule_redraw();
        }

        if let Some(tp) = toggle_tree_path {
            self.schedule_redraw();
            if let Some(pos) = self.tree_expanded.iter().position(|p| p == &tp) {
                self.tree_expanded.remove(pos);
            } else {
                self.tree_expanded.push(tp);
            }
            rebuild_tree_this_pc(
                &mut self.tree_nodes,
                &self.volumes,
                &self.tree_expanded,
                self.show_hidden,
            );
        }
        if let Some(loc) = nav_loc {
            self.navigate_location(loc);
        }

        let mut sb_scr = self.sidebar_scroll;
        self.draw_vertical_scrollbar(
            canvas,
            input,
            palette,
            sb_track,
            total_rows,
            visible_rows,
            &mut sb_scr,
            5,
            overlay_open,
        );
        self.sidebar_scroll = sb_scr;
    }

    pub(crate) fn expand_sidebar_to_current(&mut self) {
        let Location::Dir(path) = &self.tab().location else {
            return;
        };
        let path = path.clone();
        for ancestor in path.ancestors() {
            if !self.tree_expanded.iter().any(|p| p == ancestor) {
                self.tree_expanded.push(ancestor.to_path_buf());
            }
        }
        self.this_pc_expanded = true;
        rebuild_tree_this_pc(
            &mut self.tree_nodes,
            &self.volumes,
            &self.tree_expanded,
            self.show_hidden,
        );
    }

    pub(crate) fn refresh_system_views(&mut self) {
        self.volumes = crate::fs_ops::discover_mounted_volumes(&self.devices);
        self.recent_files = crate::fs_ops::load_recent_files(64);
        self.gallery_items = crate::fs_ops::load_gallery_images(400);
        rebuild_tree_this_pc(
            &mut self.tree_nodes,
            &self.volumes,
            &self.tree_expanded,
            self.show_hidden,
        );
    }
}
