#![forbid(unsafe_code)]

//! Windows 11 top chrome (Tab bar, CSD controls, Address/Breadcrumb bar, Search, Command bar)
//! and bottom status bar for `rx-fm`.

use std::path::{Path, PathBuf};

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    ButtonVariant, ButtonWidget, ColorRgba, CursorIcon, InputState, RectWidget, ResizeEdge,
    SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme, UiRect, WindowCommand,
};

use crate::fs_ops::format_size_human;
use crate::model::{
    ActiveModal, ClipboardOp, CommandFlyout, DropTarget, Location, RightPaneMode, ViewMode,
    MAX_TABS,
};
use crate::theme_win11::{
    draw_fluent_icon, draw_input_box_fluent, draw_top_rounded_tab, FluentIcon, FmPalette,
};
use crate::FmApp;

pub const TAB_BAR_H: f32 = 40.0;
pub const ADDR_BAR_H: f32 = 44.0;
pub const CMD_BAR_H: f32 = 46.0;
pub const TOP_CHROME_H: f32 = TAB_BAR_H + ADDR_BAR_H + CMD_BAR_H;
pub const STATUS_BAR_H: f32 = 26.0;
pub const PICKER_BAR_H: f32 = 38.0;

#[derive(Copy, Clone)]
enum BreadcrumbKind {
    Home,
    Gallery,
    ThisPc,
    Network,
    ShellRoot,
    Trash,
    Dir,
}

#[derive(Copy, Clone)]
struct BreadcrumbSeg<'a> {
    label: &'a str,
    kind: BreadcrumbKind,
    dir_path: Option<&'a str>,
}

impl<'a> BreadcrumbSeg<'a> {
    fn virt(label: &'a str, kind: BreadcrumbKind) -> Self {
        Self {
            label,
            kind,
            dir_path: None,
        }
    }

    fn dir(label: &'a str, path: &'a str) -> Self {
        Self {
            label,
            kind: BreadcrumbKind::Dir,
            dir_path: Some(path),
        }
    }

    fn to_location(self) -> Location {
        match self.kind {
            BreadcrumbKind::Home => Location::Home,
            BreadcrumbKind::Gallery => Location::Gallery,
            BreadcrumbKind::ThisPc => Location::ThisPc,
            BreadcrumbKind::Network => Location::Network,
            BreadcrumbKind::ShellRoot => Location::ShellRoot,
            BreadcrumbKind::Trash => Location::Trash,
            BreadcrumbKind::Dir => Location::Dir(PathBuf::from(self.dir_path.unwrap_or("/"))),
        }
    }
}

pub fn hit_test_resize_edge(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    maximized: bool,
    csd: bool,
) -> Option<(ResizeEdge, CursorIcon)> {
    if maximized || !csd || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let m = 6.0;
    let left = x < m;
    let right = x >= w - m;
    let top = y < m;
    let bottom = y >= h - m;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some((ResizeEdge::TopLeft, CursorIcon::NwResize)),
        (_, true, true, _) => Some((ResizeEdge::TopRight, CursorIcon::NeResize)),
        (true, _, _, true) => Some((ResizeEdge::BottomLeft, CursorIcon::SwResize)),
        (_, true, _, true) => Some((ResizeEdge::BottomRight, CursorIcon::SeResize)),
        (true, _, _, _) => Some((ResizeEdge::Left, CursorIcon::WResize)),
        (_, true, _, _) => Some((ResizeEdge::Right, CursorIcon::EResize)),
        (_, _, true, _) => Some((ResizeEdge::Top, CursorIcon::NResize)),
        (_, _, _, true) => Some((ResizeEdge::Bottom, CursorIcon::SResize)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toolbar_icon_btn(
    canvas: &mut SurfaceCanvas,
    motion_regions: &mut core_arena::FixedSlotArena<UiRect, 384>,
    icon: FluentIcon,
    rect: UiRect,
    enabled: bool,
    active: bool,
    input: &InputState,
    palette: &FmPalette,
) -> bool {
    let _ = motion_regions.insert(rect);
    let hovered = enabled && rect.contains(input.pointer_pos.0, input.pointer_pos.1);
    if active {
        canvas.draw_rounded_box_sdf(
            rect,
            5.0,
            Some((palette.row_selected_bg, palette.row_selected_bg)),
            1.0,
            Some(palette.row_selected_border),
        );
    } else if hovered {
        let fill = if input.pointer_pressed {
            palette.sidebar_selected_bg
        } else {
            palette.row_hover_bg
        };
        canvas.fill_rounded_rect(rect, 5.0, fill);
    }
    let fg = if !enabled {
        palette.text_disabled
    } else {
        palette.text_primary
    };
    let acc = if !enabled {
        palette.text_disabled
    } else {
        palette.accent
    };
    let ic = UiRect::new(
        rect.x + (rect.w - 16.0) * 0.5,
        rect.y + (rect.h - 16.0) * 0.5,
        16.0,
        16.0,
    );
    draw_fluent_icon(canvas, icon, ic, fg, acc);
    hovered && input.pointer_just_released
}

#[allow(clippy::too_many_arguments)]
fn draw_cmd_button(
    canvas: &mut SurfaceCanvas,
    motion_regions: &mut core_arena::FixedSlotArena<UiRect, 384>,
    text: &mut TextEngine,
    icon: FluentIcon,
    label: &str,
    rect: UiRect,
    enabled: bool,
    dropdown: Option<bool>,
    input: &InputState,
    theme: &Theme,
    palette: &FmPalette,
) -> bool {
    let _ = motion_regions.insert(rect);
    let hovered = enabled && rect.contains(input.pointer_pos.0, input.pointer_pos.1);
    if dropdown == Some(true) {
        canvas.draw_rounded_box_sdf(
            rect,
            5.0,
            Some((palette.row_hover_bg, palette.row_hover_bg)),
            1.0,
            Some(palette.border_subtle),
        );
    } else if hovered {
        let fill = if dropdown.is_none() && input.pointer_pressed {
            palette.sidebar_selected_bg
        } else {
            palette.row_hover_bg
        };
        canvas.fill_rounded_rect(rect, 5.0, fill);
    }
    let fg = if !enabled {
        palette.text_disabled
    } else {
        palette.text_primary
    };
    let acc = if !enabled {
        palette.text_disabled
    } else {
        palette.accent
    };
    let ic = UiRect::new(rect.x + 8.0, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0);
    draw_fluent_icon(canvas, icon, ic, fg, acc);
    let label_inset = if dropdown.is_some() { 48.0 } else { 34.0 };
    let txt_r = UiRect::new(
        rect.x + 28.0,
        rect.y,
        (rect.w - label_inset).max(16.0),
        rect.h,
    );
    canvas.draw_text_aligned(
        text,
        label,
        txt_r,
        fg,
        (theme.font_size - 1.5).clamp(11.0, 13.5),
        theme.line_height,
        TextAlign::Left,
    );
    if dropdown.is_some() {
        let ch_r = UiRect::new(
            rect.right() - 20.0,
            rect.y + (rect.h - 14.0) * 0.5,
            14.0,
            14.0,
        );
        draw_fluent_icon(canvas, FluentIcon::ChevronDown, ch_r, fg, acc);
    }
    hovered && input.pointer_just_released
}

impl FmApp {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_top_chrome(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        w: f32,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        overlay_open: bool,
    ) {
        let home = self.home_path.clone();
        let trash = self.trash_path.clone();
        let ui_input_blocked = overlay_open || self.inline_rename.is_some();

        // ------------------------------------------------------------------
        // ROW 1: Tab Bar + Window Controls (CSD)
        // ------------------------------------------------------------------
        let tab_strip_r = UiRect::new(0.0, 0.0, w, TAB_BAR_H);
        canvas.draw_material_surface(tab_strip_r, palette.tab_strip_bg, 0.0);

        let win_ctrl_total_w = if self.client_decorations { 138.0 } else { 0.0 };
        let tab_area_w = (w - win_ctrl_total_w - 16.0).max(160.0);
        let tab_count = self.tabs.len();
        let tab_w = ((tab_area_w - 34.0) / tab_count.max(1) as f32).clamp(115.0, 232.0);

        let mut tab_x = 8.0;
        let mut switch_to: Option<usize> = None;
        let mut close_idx: Option<usize> = None;
        let in_trash = self.in_trash();

        for idx in 0..tab_count {
            let is_active = idx == self.active_tab;
            let tr = UiRect::new(tab_x, 6.0, tab_w - 2.0, TAB_BAR_H - 6.0);
            let close_w = if tab_count > 1 { 24.0 } else { 22.0 };
            let close_r = UiRect::new(tr.x + tr.w - close_w - 4.0, tr.y + 6.0, 22.0, 22.0);
            let _ = self.motion_regions.insert(close_r);
            let _ = self.motion_regions.insert(tr);
            let main_tr = UiRect::new(tr.x, tr.y, tr.w - close_w - 4.0, tr.h);
            if idx < MAX_TABS {
                self.tab_rects[idx] = main_tr;
            }
            let hovered_tab =
                !ui_input_blocked && tr.contains(input.pointer_pos.0, input.pointer_pos.1);
            let hovered_close =
                !ui_input_blocked && close_r.contains(input.pointer_pos.0, input.pointer_pos.1);

            let tab_drop_hover = !is_active
                && self.tabs[idx].location.as_dir_path().is_some()
                && Self::eval_drop_zone(
                    &mut self.drop_zones,
                    self.drag.as_ref(),
                    in_trash,
                    main_tr,
                    DropTarget::dir(
                        self.tabs[idx]
                            .location
                            .as_dir_path()
                            .unwrap_or(&self.tabs[idx].cwd),
                        self.tabs[idx].title_text(),
                    ),
                    if is_dragging { dnd_pos } else { None },
                    drag_copy,
                    hovered_drop,
                );
            let tab_spring_hover = !is_active
                && is_dragging
                && dnd_pos.is_some_and(|(dx, dy)| main_tr.contains(dx, dy));

            if is_active {
                draw_top_rounded_tab(
                    canvas,
                    tr,
                    8.0,
                    palette.active_tab_bg,
                    Some(palette.border_subtle),
                );
            } else if tab_drop_hover || tab_spring_hover {
                draw_top_rounded_tab(
                    canvas,
                    tr,
                    8.0,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 55),
                    Some(palette.accent),
                );
            } else if hovered_tab {
                draw_top_rounded_tab(canvas, tr, 8.0, palette.inactive_tab_hover, None);
            } else if idx + 1 < tab_count && idx + 1 != self.active_tab {
                canvas.fill_rect(
                    UiRect::new(tr.x + tr.w - 1.0, tr.y + 8.0, 1.0, tr.h - 16.0),
                    palette.divider,
                );
            }

            let icon_name = self.tabs[idx].location.icon_name(&home, &trash);
            let ic_r = UiRect::new(tr.x + 10.0, tr.y + 8.0, 16.0, 16.0);
            self.draw_entry_icon(canvas, icon_name, true, ic_r, theme);

            let title = CycleArena::alloc_str(bump, self.tabs[idx].title_text());
            let title_r = UiRect::new(tr.x + 32.0, tr.y + 1.0, (tr.w - 62.0).max(20.0), tr.h - 2.0);
            let title_fg = if is_active {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            canvas.draw_text_aligned(
                text,
                title,
                title_r,
                title_fg,
                (theme.font_size - 1.5).clamp(11.0, 13.0),
                theme.line_height,
                TextAlign::Left,
            );

            if tab_count > 1 || is_active {
                if hovered_close {
                    canvas.fill_rounded_rect(close_r, 4.0, palette.row_hover_bg);
                }
                let x_r = UiRect::new(close_r.x + 4.0, close_r.y + 4.0, 14.0, 14.0);
                draw_fluent_icon(
                    canvas,
                    FluentIcon::CloseX,
                    x_r,
                    if tab_count > 1 {
                        palette.text_secondary
                    } else {
                        palette.text_disabled
                    },
                    palette.accent,
                );
            }

            if !ui_input_blocked && !is_dragging {
                if hovered_close && input.pointer_just_released && tab_count > 1 {
                    close_idx = Some(idx);
                } else if hovered_tab && input.pointer_just_released && !hovered_close {
                    switch_to = Some(idx);
                }
            }
            tab_x += tab_w;
        }

        self.tab_rects_len = tab_count.min(MAX_TABS);
        self.update_tab_drag_hover(if is_dragging { dnd_pos } else { None });

        let plus_r = UiRect::new(tab_x + 2.0, 9.0, 28.0, 26.0);
        if tab_count < MAX_TABS {
            let _ = self.motion_regions.insert(plus_r);
            let plus_hov =
                !ui_input_blocked && plus_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if plus_hov {
                canvas.fill_rounded_rect(plus_r, 5.0, palette.row_hover_bg);
            }
            let ic = UiRect::new(plus_r.x + 6.0, plus_r.y + 5.0, 16.0, 16.0);
            draw_fluent_icon(
                canvas,
                FluentIcon::Plus,
                ic,
                palette.text_primary,
                palette.accent,
            );
            if plus_hov && input.pointer_just_released && !is_dragging {
                let loc = self.tab().location.clone();
                self.open_new_tab_loc(loc);
            }
        }

        // Empty titlebar drag zone (between + and CSD controls)
        let drag_x0 = (plus_r.x + plus_r.w + 4.0).min(w - win_ctrl_total_w);
        let drag_strip_r = UiRect::new(
            drag_x0,
            0.0,
            (w - win_ctrl_total_w - drag_x0).max(0.0),
            TAB_BAR_H,
        );
        if self.client_decorations
            && !ui_input_blocked
            && drag_strip_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            if input.pointer_just_pressed && self.resize_edge_hovered.is_none() {
                let now = std::time::Instant::now();
                if self
                    .last_titlebar_click
                    .is_some_and(|t| now.duration_since(t).as_millis() <= 350)
                {
                    self.last_titlebar_click = None;
                    self.pending_window_cmd = Some(WindowCommand::ToggleMaximize);
                } else {
                    self.last_titlebar_click = Some(now);
                    self.pending_window_cmd = Some(WindowCommand::StartMove);
                }
            }
            if input.secondary_just_released {
                self.pending_window_cmd = Some(WindowCommand::ShowWindowMenu(
                    input.pointer_pos.0.round() as i32,
                    input.pointer_pos.1.round() as i32,
                ));
            }
        }

        // CSD Minimize / Maximize / Close buttons (matching Windows 11 top-right controls)
        if self.client_decorations {
            let btn_w = 46.0;
            let btn_h = TAB_BAR_H;
            let min_r = UiRect::new(w - btn_w * 3.0, 0.0, btn_w, btn_h);
            let max_r = UiRect::new(w - btn_w * 2.0, 0.0, btn_w, btn_h);
            let cls_r = UiRect::new(w - btn_w, 0.0, btn_w, btn_h);

            for (r, is_close, ic, action) in [
                (min_r, false, FluentIcon::WindowMinimize, 0u8),
                (
                    max_r,
                    false,
                    if self.is_maximized {
                        FluentIcon::WindowRestore
                    } else {
                        FluentIcon::WindowMaximize
                    },
                    1u8,
                ),
                (cls_r, true, FluentIcon::CloseX, 2u8),
            ] {
                let _ = self.motion_regions.insert(r);
                let hov = !ui_input_blocked
                    && self.resize_edge_hovered.is_none()
                    && r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hov {
                    let bg = if is_close {
                        palette.close_hover_bg
                    } else {
                        palette.row_hover_bg
                    };
                    canvas.fill_rect(r, bg);
                }
                let fg = if hov && is_close {
                    ColorRgba::rgb(255, 255, 255)
                } else {
                    palette.text_primary
                };
                draw_fluent_icon(
                    canvas,
                    ic,
                    UiRect::new(
                        r.x + (r.w - 16.0) * 0.5,
                        r.y + (r.h - 16.0) * 0.5,
                        16.0,
                        16.0,
                    ),
                    fg,
                    palette.accent,
                );
                if hov && input.pointer_just_released && !is_dragging {
                    match action {
                        0 => self.pending_window_cmd = Some(WindowCommand::Minimize),
                        1 => self.pending_window_cmd = Some(WindowCommand::ToggleMaximize),
                        _ => {
                            self.should_exit = true;
                        }
                    }
                }
            }
        }

        if let Some(idx) = switch_to {
            self.active_tab = idx;
            self.split_focused = false;
            self.reload_dir();
        }
        if let Some(idx) = close_idx {
            self.close_tab(idx);
        }

        // ------------------------------------------------------------------
        // ROW 2: Navigation Buttons + Address Breadcrumb Bar + Search Box
        // ------------------------------------------------------------------
        let addr_row = UiRect::new(0.0, TAB_BAR_H, w, ADDR_BAR_H);
        canvas.draw_material_surface(addr_row, palette.toolbar_bg, 0.0);

        let nav_y = addr_row.y + 7.0;
        let nav_h = 30.0;
        let mut nx = 8.0;

        let back_r = UiRect::new(nx, nav_y, 30.0, nav_h);
        nx += 32.0;
        let can_back = self.tab().can_back();
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Back,
            back_r,
            can_back,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.navigate_back();
        }

        let fwd_r = UiRect::new(nx, nav_y, 30.0, nav_h);
        nx += 30.0;
        let can_fwd = self.tab().can_forward();
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Forward,
            fwd_r,
            can_fwd,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.navigate_forward();
        }

        let hist_r = UiRect::new(nx, nav_y, 20.0, nav_h);
        nx += 24.0;
        let hist_open = matches!(
            self.flyout.as_ref().map(|f| &f.kind),
            Some(CommandFlyout::History)
        );
        let has_hist = self.tab().history.len() > 1;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::ChevronDown,
            hist_r,
            has_hist,
            hist_open,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.toggle_flyout(CommandFlyout::History, hist_r, 230.0, 220.0);
        }

        let up_r = UiRect::new(nx, nav_y, 30.0, nav_h);
        nx += 32.0;
        let can_up = self.can_navigate_up();
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Up,
            up_r,
            can_up,
            false,
            input,
            palette,
        ) && !ui_input_blocked
            && !is_dragging
        {
            self.navigate_up();
        }
        if let Some(parent) = self.tab().location.as_dir_path().and_then(|p| p.parent()) {
            let parent_pb = parent.to_path_buf();
            let lbl = parent_pb
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("..");
            if Self::eval_drop_zone(
                &mut self.drop_zones,
                self.drag.as_ref(),
                in_trash,
                up_r,
                DropTarget::dir(&parent_pb, lbl),
                if is_dragging { dnd_pos } else { None },
                drag_copy,
                hovered_drop,
            ) {
                RectWidget::rounded_bordered(
                    up_r,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 60),
                    palette.accent,
                    5.0,
                )
                .draw(canvas, theme);
            }
        }

        let ref_r = UiRect::new(nx, nav_y, 30.0, nav_h);
        nx += 36.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Refresh,
            ref_r,
            true,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            if self.live_system {
                crate::udisks::query_udisks2_devices(&mut self.devices);
            }
            self.refresh_system_views();
            self.reload_dir();
            self.set_status("Actualizado");
        }

        // Right Search Box
        let search_w = (w * 0.23).clamp(170.0, 290.0);
        let search_r = UiRect::new(w - search_w - 12.0, nav_y, search_w, nav_h);

        // Address Breadcrumb Pill
        let addr_r = UiRect::new(nx, nav_y, (search_r.x - nx - 10.0).max(120.0), nav_h);
        self.draw_address_breadcrumb(
            canvas,
            text,
            input,
            theme,
            palette,
            bump,
            addr_r,
            &home,
            &trash,
            is_dragging,
            dnd_pos,
            drag_copy,
            hovered_drop,
            ui_input_blocked,
        );

        // Search input box
        self.search_rect = search_r;
        if !ui_input_blocked
            && input.pointer_just_pressed
            && search_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            let clear_r = UiRect::new(search_r.x + search_r.w - 28.0, search_r.y, 26.0, search_r.h);
            if !self.tab().query.is_empty()
                && clear_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                self.clear_search();
            } else {
                self.filter_active = true;
                self.location.focused = false;
            }
        }
        draw_input_box_fluent(
            canvas,
            search_r,
            6.0,
            if self.filter_active {
                palette.input_bg_focused
            } else {
                palette.input_bg
            },
            palette.border_subtle,
            self.filter_active,
            palette.accent,
        );
        let search_txt_r = UiRect::new(
            search_r.x + 12.0,
            search_r.y,
            (search_r.w - 40.0).max(20.0),
            search_r.h,
        );
        let query_str = self.tab().query.as_str();
        if query_str.is_empty() && !self.filter_active {
            let ph = CycleArena::alloc_fmt(
                bump,
                format_args!("Buscar en {}", self.tab().location.title()),
            );
            canvas.draw_text_aligned(
                text,
                ph,
                search_txt_r,
                palette.text_secondary,
                (theme.font_size - 1.5).clamp(11.0, 13.0),
                theme.line_height,
                TextAlign::Left,
            );
        } else {
            let disp = if self.filter_active {
                CycleArena::alloc_fmt(bump, format_args!("{}|", query_str))
            } else {
                CycleArena::alloc_str(bump, query_str)
            };
            canvas.draw_text_aligned(
                text,
                disp,
                search_txt_r,
                palette.text_primary,
                (theme.font_size - 1.5).clamp(11.0, 13.0),
                theme.line_height,
                TextAlign::Left,
            );
        }
        let s_ic_r = UiRect::new(
            search_r.x + search_r.w - 24.0,
            search_r.y + (search_r.h - 16.0) * 0.5,
            16.0,
            16.0,
        );
        draw_fluent_icon(
            canvas,
            if !query_str.is_empty() {
                FluentIcon::CloseX
            } else {
                FluentIcon::Search
            },
            s_ic_r,
            palette.text_secondary,
            palette.accent,
        );

        canvas.fill_rect(
            UiRect::new(0.0, TAB_BAR_H + ADDR_BAR_H - 1.0, w, 1.0),
            palette.divider,
        );

        // ------------------------------------------------------------------
        // ROW 3: Command Bar
        // ------------------------------------------------------------------
        let cmd_row = UiRect::new(0.0, TAB_BAR_H + ADDR_BAR_H, w, CMD_BAR_H);
        canvas.draw_material_surface(cmd_row, palette.command_bar_bg, 0.0);

        let cy = cmd_row.y + 8.0;
        let ch = 30.0;
        let mut cx = 10.0;
        let is_home_loc = self.tab().location == Location::Home && !self.tab().searching_home();
        let is_trash_loc = matches!(self.tab().location, Location::Trash);
        let sel_paths = self.effective_selected_paths();
        let has_sel = !sel_paths.is_empty() && self.tab().shows_directory_entries();
        let can_paste = self.can_paste();

        // + Nuevo
        let new_r = UiRect::new(cx, cy, 94.0, ch);
        cx += 98.0;
        let new_open = matches!(
            self.flyout.as_ref().map(|f| &f.kind),
            Some(CommandFlyout::New)
        );
        let can_new = self.file_action_dir().is_some();
        if draw_cmd_button(
            canvas,
            &mut self.motion_regions,
            text,
            FluentIcon::NewCirclePlus,
            "Nuevo",
            new_r,
            can_new,
            Some(new_open),
            input,
            theme,
            palette,
        ) && !ui_input_blocked
        {
            self.toggle_flyout(CommandFlyout::New, new_r, 240.0, 186.0);
        }

        // Divider
        canvas.fill_rect(UiRect::new(cx + 2.0, cy + 5.0, 1.0, 20.0), palette.divider);
        cx += 8.0;

        // Cut, Copy, Paste, Rename, Share, Delete
        let action_width = if is_home_loc && w < 790.0 { 28.0 } else { 34.0 };
        let cut_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 2.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Cut,
            cut_r,
            has_sel,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.action_cut_selected();
        }

        let copy_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 2.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Copy,
            copy_r,
            has_sel,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.action_copy_selected();
        }

        let paste_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 2.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Paste,
            paste_r,
            can_paste,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.perform_paste();
        }

        let ren_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 2.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Rename,
            ren_r,
            has_sel && sel_paths.len() == 1,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.begin_inline_rename_selected();
        }

        let share_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 2.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Share,
            share_r,
            has_sel,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.modal = ActiveModal::Share(sel_paths.clone());
        }

        let del_r = UiRect::new(cx, cy, action_width, ch);
        cx += action_width + 4.0;
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::Delete,
            del_r,
            has_sel,
            false,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.perform_trash_or_delete(sel_paths, false);
        }

        // Divider
        canvas.fill_rect(UiRect::new(cx + 2.0, cy + 5.0, 1.0, 20.0), palette.divider);
        cx += 8.0;

        // Sort
        let sort_r = UiRect::new(cx, cy, 106.0, ch);
        cx += 110.0;
        let sort_open = matches!(
            self.flyout.as_ref().map(|f| &f.kind),
            Some(CommandFlyout::Sort { .. })
        );
        let sort_enabled = matches!(self.tab().location, Location::Dir(_) | Location::Trash);
        if draw_cmd_button(
            canvas,
            &mut self.motion_regions,
            text,
            FluentIcon::Sort,
            "Ordenar",
            sort_r,
            sort_enabled,
            Some(sort_open),
            input,
            theme,
            palette,
        ) && !ui_input_blocked
        {
            self.toggle_flyout(
                CommandFlyout::Sort {
                    sub_more: false,
                    sub_group: false,
                },
                sort_r,
                210.0,
                244.0,
            );
        }

        // View
        let view_r = UiRect::new(cx, cy, 82.0, ch);
        cx += 86.0;
        let view_open = matches!(
            self.flyout.as_ref().map(|f| &f.kind),
            Some(CommandFlyout::View { .. })
        );
        let view_ic = match self.view_mode {
            ViewMode::ExtraLargeIcons
            | ViewMode::LargeIcons
            | ViewMode::MediumIcons
            | ViewMode::SmallIcons => FluentIcon::ViewGrid,
            ViewMode::Tiles | ViewMode::Content => FluentIcon::ViewTiles,
            ViewMode::Details | ViewMode::List => FluentIcon::ViewDetails,
        };
        if draw_cmd_button(
            canvas,
            &mut self.motion_regions,
            text,
            view_ic,
            "Ver",
            view_r,
            true,
            Some(view_open),
            input,
            theme,
            palette,
        ) && !ui_input_blocked
        {
            self.toggle_flyout(
                CommandFlyout::View { sub_show: false },
                view_r,
                220.0,
                348.0,
            );
        }

        // Filter (visible in Home, matching screenshot 2026-11-25-13-02-30.png)
        if is_home_loc {
            let filter_r = UiRect::new(cx, cy, 108.0, ch);
            cx += 112.0;
            let f_open = matches!(
                self.flyout.as_ref().map(|f| &f.kind),
                Some(CommandFlyout::Filter)
            );
            if draw_cmd_button(
                canvas,
                &mut self.motion_regions,
                text,
                FluentIcon::Filter,
                "Filtrar",
                filter_r,
                true,
                Some(f_open),
                input,
                theme,
                palette,
            ) && !ui_input_blocked
            {
                self.toggle_flyout(CommandFlyout::Filter, filter_r, 200.0, 218.0);
            }
        }

        // Leave enough room for both full labels and the overflow button.
        let restore_width = 112.0;
        let empty_width = 162.0;
        if is_trash_loc && cx + restore_width + empty_width + 8.0 + 34.0 + 12.0 <= w {
            let restore_r = UiRect::new(cx, cy, restore_width, ch);
            cx += restore_width + 4.0;
            let selected = self.selected_entry();
            let _ = self.motion_regions.insert(restore_r);
            if draw_cmd_button(
                canvas,
                &mut self.motion_regions,
                text,
                FluentIcon::Undo,
                "Restaurar",
                restore_r,
                selected.is_some() && !ui_input_blocked,
                None,
                input,
                theme,
                palette,
            ) {
                if let Some(entry) = selected {
                    if let Err(e) =
                        crate::fs_ops::restore_from_trash(Path::new(entry.path.as_str()))
                    {
                        self.set_status(&e);
                    } else {
                        self.set_status("Elemento restaurado");
                        self.reload_dir();
                    }
                }
            }

            let empty_r = UiRect::new(cx, cy, empty_width, ch);
            cx += empty_width + 4.0;
            let _ = self.motion_regions.insert(empty_r);
            if draw_cmd_button(
                canvas,
                &mut self.motion_regions,
                text,
                FluentIcon::Delete,
                "Vaciar papelera",
                empty_r,
                !self.entries.is_empty() && !ui_input_blocked,
                None,
                input,
                theme,
                palette,
            ) {
                let _ = crate::fs_ops::empty_trash();
                self.set_status("Papelera vaciada");
                self.reload_dir();
            }
        }

        // More (...)
        let more_r = UiRect::new(cx, cy, 34.0, ch);
        let more_open = matches!(
            self.flyout.as_ref().map(|f| &f.kind),
            Some(CommandFlyout::More)
        );
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::MoreDots,
            more_r,
            true,
            more_open,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.toggle_flyout(CommandFlyout::More, more_r, 232.0, 304.0);
        }

        let mut commands_end = more_r.right() + 4.0;
        if self.file_action_dir().is_some() {
            let terminal_r = UiRect::new(commands_end, cy, 102.0, ch);
            let _ = self.motion_regions.insert(terminal_r);
            if draw_cmd_button(
                canvas,
                &mut self.motion_regions,
                text,
                FluentIcon::Terminal,
                "Terminal",
                terminal_r,
                !ui_input_blocked,
                None,
                input,
                theme,
                palette,
            ) {
                self.open_terminal_here();
            }
            commands_end = terminal_r.right() + 4.0;
        }

        let details_active = self.right_pane == RightPaneMode::Details;
        let details_clicked = if w - commands_end >= 116.0 {
            let det_r = UiRect::new(w - 116.0, cy, 104.0, ch);
            let _ = self.motion_regions.insert(det_r);
            let det_hov =
                !ui_input_blocked && det_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if details_active {
                canvas.draw_rounded_box_sdf(
                    det_r,
                    5.0,
                    Some((palette.row_selected_bg, palette.row_selected_bg)),
                    1.0,
                    Some(palette.row_selected_border),
                );
            } else if det_hov {
                canvas.fill_rounded_rect(det_r, 5.0, palette.row_hover_bg);
            }
            draw_fluent_icon(
                canvas,
                FluentIcon::DetailsPane,
                UiRect::new(det_r.x + 10.0, det_r.y + 7.0, 16.0, 16.0),
                palette.text_primary,
                palette.accent,
            );
            canvas.draw_text_aligned(
                text,
                "Detalles",
                UiRect::new(det_r.x + 32.0, det_r.y, det_r.w - 38.0, det_r.h),
                palette.text_primary,
                (theme.font_size - 1.5).clamp(11.0, 13.0),
                theme.line_height,
                TextAlign::Left,
            );
            det_hov && input.pointer_just_released
        } else if w - commands_end >= 34.0 {
            let rect = UiRect::new((w - 46.0).max(commands_end), cy, 34.0, ch);
            draw_toolbar_icon_btn(
                canvas,
                &mut self.motion_regions,
                FluentIcon::DetailsPane,
                rect,
                !ui_input_blocked,
                details_active,
                input,
                palette,
            )
        } else {
            false
        };
        if details_clicked {
            self.right_pane = if details_active {
                RightPaneMode::None
            } else {
                RightPaneMode::Details
            };
        }

        canvas.fill_rect(
            UiRect::new(0.0, TOP_CHROME_H - 1.0, w, 1.0),
            palette.divider,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_address_breadcrumb(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        addr_r: UiRect,
        home: &Path,
        trash: &Path,
        is_dragging: bool,
        dnd_pos: Option<(f32, f32)>,
        drag_copy: bool,
        hovered_drop: &mut Option<DropTarget>,
        ui_input_blocked: bool,
    ) {
        if !ui_input_blocked
            && !is_dragging
            && input.secondary_just_released
            && addr_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.open_flyout_at(
                CommandFlyout::AddressBarContext,
                UiRect::new(input.pointer_pos.0, input.pointer_pos.1, 1.0, 1.0),
                236.0,
                140.0,
            );
        }

        if self.location.focused {
            let cwd_str = InlineStr::<4096>::from_str_truncate(&self.tab().cwd.to_string_lossy());
            self.location
                .draw_fluent(canvas, text, theme, palette, addr_r, cwd_str.as_str());
            return;
        }

        self.location.set_rect_for_hit(addr_r);
        draw_input_box_fluent(
            canvas,
            addr_r,
            6.0,
            palette.input_bg,
            palette.border_subtle,
            false,
            palette.accent,
        );

        let icon_name = self.tab().location.icon_name(home, trash);
        let ic_r = UiRect::new(addr_r.x + 10.0, addr_r.y + 8.0, 16.0, 16.0);
        self.draw_entry_icon(canvas, icon_name, true, ic_r, theme);

        let mut bx = addr_r.x + 32.0;
        let max_bx = addr_r.x + addr_r.w - 10.0;
        let font_sz = (theme.font_size - 1.5).clamp(11.0, 13.0);

        let mut nav_loc: Option<Location> = None;
        let mut open_sibs: Option<(PathBuf, UiRect)> = None;
        let mut clicked_seg = false;

        let segs = self.breadcrumb_segments(home, bump);
        for (idx, seg) in segs.iter().enumerate() {
            let label = seg.label;
            let chev_r = UiRect::new(bx, addr_r.y + 3.0, 16.0, addr_r.h - 6.0);
            if chev_r.x + chev_r.w > max_bx {
                break;
            }
            let _ = self.motion_regions.insert(chev_r);
            let chev_hov =
                !ui_input_blocked && chev_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if chev_hov {
                canvas.fill_rounded_rect(chev_r, 4.0, palette.row_hover_bg);
            }
            draw_fluent_icon(
                canvas,
                FluentIcon::ChevronRight,
                UiRect::new(
                    chev_r.x + 1.0,
                    chev_r.y + (chev_r.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                palette.text_secondary,
                palette.accent,
            );
            if chev_hov && input.pointer_just_released && !is_dragging {
                clicked_seg = true;
                if let Some(dir) = seg.dir_path {
                    open_sibs = Some((PathBuf::from(dir), chev_r));
                }
            }
            bx += 18.0;

            let est_w = (label.chars().count() as f32 * 7.8 + 14.0).clamp(32.0, 180.0);
            let seg_w = est_w.min((max_bx - bx).max(0.0));
            if seg_w < 16.0 {
                break;
            }
            let seg_r = UiRect::new(bx, addr_r.y + 3.0, seg_w, addr_r.h - 6.0);
            let _ = self.motion_regions.insert(seg_r);
            let seg_hov =
                !ui_input_blocked && seg_r.contains(input.pointer_pos.0, input.pointer_pos.1);

            let in_trash_now = self.in_trash();
            let drop_here = seg.dir_path.is_some_and(|dir| {
                Self::eval_drop_zone(
                    &mut self.drop_zones,
                    self.drag.as_ref(),
                    in_trash_now,
                    seg_r,
                    DropTarget::dir(Path::new(dir), label),
                    if is_dragging { dnd_pos } else { None },
                    drag_copy,
                    hovered_drop,
                )
            });

            if drop_here {
                RectWidget::rounded_bordered(
                    seg_r,
                    ColorRgba::rgba(palette.accent.r, palette.accent.g, palette.accent.b, 55),
                    palette.accent,
                    4.0,
                )
                .draw(canvas, theme);
            } else if seg_hov {
                canvas.fill_rounded_rect(seg_r, 4.0, palette.row_hover_bg);
            }

            let fg = if idx + 1 == segs.len() {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            canvas.draw_text_aligned(
                text,
                label,
                UiRect::new(seg_r.x + 6.0, seg_r.y, (seg_r.w - 12.0).max(8.0), seg_r.h),
                fg,
                font_sz,
                theme.line_height,
                TextAlign::Left,
            );

            if seg_hov && input.pointer_just_released && !is_dragging {
                clicked_seg = true;
                nav_loc = Some(seg.to_location());
            }
            bx += seg_w + 2.0;
        }

        // Trailing chevron on virtual/dir root matching Win11 address bar
        if bx + 18.0 <= max_bx {
            let chev_r = UiRect::new(bx, addr_r.y + 3.0, 16.0, addr_r.h - 6.0);
            let _ = self.motion_regions.insert(chev_r);
            let chev_hov =
                !ui_input_blocked && chev_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if chev_hov {
                canvas.fill_rounded_rect(chev_r, 4.0, palette.row_hover_bg);
            }
            draw_fluent_icon(
                canvas,
                FluentIcon::ChevronRight,
                UiRect::new(
                    chev_r.x + 1.0,
                    chev_r.y + (chev_r.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                palette.text_secondary,
                palette.accent,
            );
            if chev_hov && input.pointer_just_released && !is_dragging {
                clicked_seg = true;
                if let Some(dir) = self.tab().location.as_dir_path() {
                    open_sibs = Some((dir.to_path_buf(), chev_r));
                }
            }
        }

        if !ui_input_blocked
            && !clicked_seg
            && !is_dragging
            && input.pointer_just_released
            && addr_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            let cwd_alloc = CycleArena::alloc_str(bump, &self.tab().cwd.to_string_lossy());
            self.location.activate_with_cwd(cwd_alloc);
        }

        if let Some(loc) = nav_loc {
            self.navigate_location(loc);
        } else if let Some((dir, anchor)) = open_sibs {
            self.toggle_flyout(
                CommandFlyout::BreadcrumbSiblings { parent_dir: dir },
                anchor,
                220.0,
                260.0,
            );
        }
    }

    fn breadcrumb_segments<'a>(
        &self,
        home: &Path,
        bump: &'a Bump,
    ) -> ArenaVec<'a, BreadcrumbSeg<'a>> {
        let mut segs = ArenaVec::new_in(bump);
        match &self.tab().location {
            Location::Home => segs.push(BreadcrumbSeg::virt("Inicio", BreadcrumbKind::Home)),
            Location::Gallery => segs.push(BreadcrumbSeg::virt("Galería", BreadcrumbKind::Gallery)),
            Location::ThisPc => {
                segs.push(BreadcrumbSeg::virt("Este equipo", BreadcrumbKind::ThisPc))
            }
            Location::Network => segs.push(BreadcrumbSeg::virt("Red", BreadcrumbKind::Network)),
            Location::ShellRoot => {
                segs.push(BreadcrumbSeg::virt("Escritorio", BreadcrumbKind::ShellRoot))
            }
            Location::Trash => segs.push(BreadcrumbSeg::virt("Papelera", BreadcrumbKind::Trash)),
            Location::Dir(p) => {
                if p.starts_with(home) {
                    let user_lbl = home
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Usuario");
                    let rel = p.strip_prefix(home).unwrap_or(Path::new(""));
                    if rel.as_os_str().is_empty() {
                        let path_s = CycleArena::alloc_str(bump, &home.to_string_lossy());
                        segs.push(BreadcrumbSeg::dir(
                            CycleArena::alloc_str(bump, user_lbl),
                            path_s,
                        ));
                    } else {
                        let mut acc = InlineStr::<512>::from_str_truncate(&home.to_string_lossy());
                        let mut first = true;
                        for comp in rel.components() {
                            let s = comp.as_os_str().to_string_lossy();
                            if !acc.as_str().ends_with('/') {
                                let _ = acc.push_char('/');
                            }
                            acc.push_str_truncate(&s);
                            let disp = if first && s == "Desktop" {
                                "Escritorio"
                            } else if first && s == "Downloads" {
                                "Descargas"
                            } else if first && s == "Documents" {
                                "Documentos"
                            } else if first && s == "Pictures" {
                                "Imágenes"
                            } else if first && s == "Music" {
                                "Música"
                            } else if first && s == "Videos" {
                                "Vídeos"
                            } else {
                                CycleArena::alloc_str(bump, &s)
                            };
                            first = false;
                            segs.push(BreadcrumbSeg::dir(
                                disp,
                                CycleArena::alloc_str(bump, acc.as_str()),
                            ));
                        }
                    }
                } else {
                    segs.push(BreadcrumbSeg::virt("Este equipo", BreadcrumbKind::ThisPc));
                    segs.push(BreadcrumbSeg::dir("Sistema (/)", "/"));
                    let mut chain: [(&str, &str); 16] = [("", ""); 16];
                    let mut chain_len = 0usize;
                    let mut acc = InlineStr::<512>::from_str_truncate("/");
                    for comp in p.components().skip(1) {
                        let s = comp.as_os_str().to_string_lossy();
                        if !acc.as_str().ends_with('/') {
                            let _ = acc.push_char('/');
                        }
                        acc.push_str_truncate(&s);
                        if chain_len < chain.len() {
                            chain[chain_len] = (
                                CycleArena::alloc_str(bump, &s),
                                CycleArena::alloc_str(bump, acc.as_str()),
                            );
                            chain_len += 1;
                        }
                    }
                    let start = chain_len.saturating_sub(4);
                    for &(lbl, cp) in &chain[start..chain_len] {
                        segs.push(BreadcrumbSeg::dir(lbl, cp));
                    }
                }
            }
        }
        segs
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_status_bar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        palette: &FmPalette,
        bump: &Bump,
        bottom_r: UiRect,
        item_count: usize,
        ui_input_blocked: bool,
    ) -> bool {
        canvas.draw_material_surface(bottom_r, palette.status_bg, 0.0);
        canvas.fill_rect(
            UiRect::new(bottom_r.x, bottom_r.y, bottom_r.w, 1.0),
            palette.divider,
        );

        if self.save_file_name.is_some() {
            let cancel_r = UiRect::new(
                bottom_r.right() - 92.0,
                bottom_r.y + 5.0,
                84.0,
                bottom_r.h - 10.0,
            );
            let save_r = UiRect::new(cancel_r.x - 142.0, cancel_r.y, 134.0, cancel_r.h);
            let name_r = UiRect::new(
                bottom_r.x + 12.0,
                cancel_r.y,
                (save_r.x - bottom_r.x - 24.0).max(40.0),
                cancel_r.h,
            );
            if input.pointer_just_pressed {
                self.save_name_focused = name_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            }
            if ui_input_blocked {
                return true;
            }
            let name = self.save_file_name.as_mut().expect("save filename exists");
            let previous = *name;
            let response = TextInputWidget {
                rect: name_r,
                placeholder: "Nombre de archivo",
                password_mode: false,
                focused: self.save_name_focused,
            }
            .show(canvas, text, input, theme, bump, name);
            if name.as_str() != previous.as_str() {
                self.overwrite_target = None;
            }
            let name = *name;
            let valid = !name.as_str().trim().is_empty()
                && Path::new(name.as_str())
                    .file_name()
                    .is_some_and(|file| file == name.as_str())
                && !matches!(name.as_str(), "." | "..");
            let confirmed = self.overwrite_target.as_ref().is_some_and(|target| {
                target.parent() == Some(self.tab().cwd.as_path())
                    && target.file_name().is_some_and(|file| file == name.as_str())
            });
            if (ButtonWidget {
                rect: save_r,
                label: if confirmed { "Sobrescribir" } else { "Guardar" },
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: !valid || self.tab().location.is_virtual(),
            })
            .show(canvas, text, input, theme)
            .clicked
                || (response.submitted && valid && !self.tab().location.is_virtual())
            {
                let target = self.tab().cwd.join(name.as_str());
                if target.is_dir() {
                    self.set_status("El nombre corresponde a una carpeta");
                } else if target.exists() && !confirmed {
                    self.overwrite_target = Some(target);
                    self.set_status("El archivo ya existe. Pulsa Sobrescribir para reemplazarlo");
                } else if let Some(ref out) = self.picked_output {
                    if let Ok(mut guard) = out.lock() {
                        *guard = Some(target);
                        return false;
                    }
                }
            }
            if ButtonWidget::new(cancel_r, "Cancelar")
                .show(canvas, text, input, theme)
                .clicked
                || input.key_escape
            {
                return false;
            }
            return true;
        }

        if self.pick_image_mode {
            let sel_entry = self.selected_entry();
            let cancel_r = UiRect::new(
                bottom_r.x + bottom_r.w - 92.0,
                bottom_r.y + 5.0,
                84.0,
                bottom_r.h - 10.0,
            );
            let select_r = UiRect::new(
                cancel_r.x - 106.0,
                bottom_r.y + 5.0,
                98.0,
                bottom_r.h - 10.0,
            );
            let info_r = UiRect::new(
                bottom_r.x + 12.0,
                bottom_r.y + 4.0,
                (select_r.x - bottom_r.x - 18.0).max(40.0),
                bottom_r.h - 8.0,
            );
            let info_txt = match sel_entry {
                Some(e) => {
                    CycleArena::alloc_fmt(bump, format_args!("Selección: {}", e.path.as_str()))
                }
                None => "Elige una imagen (PNG, JPG, WEBP, BMP)",
            };
            canvas.draw_text_aligned(
                text,
                info_txt,
                info_r,
                palette.text_secondary,
                11.5,
                theme.line_height,
                TextAlign::Left,
            );
            let can_select = sel_entry.is_some_and(|e| {
                e.is_dir || crate::is_pickable_wallpaper_image(Path::new(e.path.as_str()))
            });
            let sel_lbl = if sel_entry.is_some_and(|e| e.is_dir) {
                "Abrir"
            } else {
                "Seleccionar"
            };
            if (ButtonWidget {
                rect: select_r,
                label: sel_lbl,
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: !can_select,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if let Some(e) = sel_entry {
                    let ep = Path::new(e.path.as_str());
                    if e.is_dir {
                        self.navigate_to(ep);
                    } else if crate::is_pickable_wallpaper_image(ep) {
                        if let Some(ref out) = self.picked_output {
                            if let Ok(mut guard) = out.lock() {
                                *guard = Some(ep.to_path_buf());
                            }
                        }
                        return false;
                    }
                }
            }
            if ButtonWidget::new(cancel_r, "Cancelar")
                .show(canvas, text, input, theme)
                .clicked
            {
                return false;
            }
            return true;
        }

        // Normal Windows 11 Status Bar
        let sel_paths = self.effective_selected_paths();
        let sel_count = if !self.tab().shows_directory_entries() {
            0
        } else if self.selection_explicit {
            self.multi_selected.len()
        } else if self.selected_entry().is_some() {
            1
        } else {
            0
        };
        let mut sel_bytes = 0u64;
        if sel_count > 0 {
            for p in &sel_paths {
                for (_, e) in self.active_entries().iter() {
                    if Path::new(e.path.as_str()) == p.as_path() && !e.is_dir {
                        sel_bytes = sel_bytes.saturating_add(e.size_bytes);
                        break;
                    }
                }
            }
        }
        let clip_str = match &self.clipboard {
            Some(ClipboardOp::Copy(_)) => "   |   Portapapeles: Copiar",
            Some(ClipboardOp::Cut(_)) => "   |   Portapapeles: Cortar",
            None => "",
        };
        let status_extra = if self.status_msg.is_empty() {
            ""
        } else {
            "   |   "
        };
        let txt = if sel_count > 0 && sel_bytes > 0 {
            let sz_str = format_size_human(sel_bytes, bump);
            CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{item_count} elementos   |   {sel_count} seleccionado{} ({sz_str}){clip_str}{status_extra}{}",
                    if sel_count == 1 { "" } else { "s" },
                    self.status_msg.as_str()
                ),
            )
        } else if sel_count > 0 {
            CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{item_count} elementos   |   {sel_count} seleccionado{}{clip_str}{status_extra}{}",
                    if sel_count == 1 { "" } else { "s" },
                    self.status_msg.as_str()
                ),
            )
        } else {
            CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{item_count} elementos{clip_str}{status_extra}{}",
                    self.status_msg.as_str()
                ),
            )
        };
        canvas.draw_text_aligned(
            text,
            txt,
            UiRect::new(
                bottom_r.x + 12.0,
                bottom_r.y + 1.0,
                (bottom_r.w - 82.0).max(40.0),
                bottom_r.h - 2.0,
            ),
            palette.text_secondary,
            11.5,
            theme.line_height,
            TextAlign::Left,
        );

        // Quick view toggles on bottom-right (Details & Large Icons, matching screenshot 2026-11-25-13-03-41.png)
        let det_btn = UiRect::new(bottom_r.x + bottom_r.w - 60.0, bottom_r.y + 3.0, 24.0, 20.0);
        let thm_btn = UiRect::new(bottom_r.x + bottom_r.w - 32.0, bottom_r.y + 3.0, 24.0, 20.0);
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::ViewDetails,
            det_btn,
            true,
            self.view_mode == ViewMode::Details,
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.set_view_mode(ViewMode::Details);
        }
        if draw_toolbar_icon_btn(
            canvas,
            &mut self.motion_regions,
            FluentIcon::ViewGrid,
            thm_btn,
            true,
            self.view_mode.is_grid_icons(),
            input,
            palette,
        ) && !ui_input_blocked
        {
            self.set_view_mode(ViewMode::LargeIcons);
        }

        true
    }
}
