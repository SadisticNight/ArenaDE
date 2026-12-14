#![forbid(unsafe_code)]

//! Windows 11 Fluent Titlebar + TabRowControl, SplitButton, Caption Buttons,
//! Floating SearchBoxControl, Scrollbar with Marks, and Tab Color Picker for `rx-terminal`.

use core_arena::{Bump, InlineStr};
use core_ui::{
    ColorRgba, InputState, Language, SurfaceCanvas, TextAlign, TextEngine, UiRect, WindowCommand,
};

use super::layout_tree::MoveDir;
use super::search::{PromptMark, SearchState};
use super::settings::{ProfileIcon, TabWidthMode};
use super::theme_wt::{
    contrasting_text, draw_profile_icon, draw_top_rounded_tab, draw_wt_icon, WtIcon, WtPalette,
    WT_TAB_COLORS,
};

pub(crate) const TAB_BAR_H: f32 = 40.0;
pub(crate) const CAPTION_BTN_W: f32 = 46.0;
pub(crate) const CAPTION_TOTAL_W: f32 = CAPTION_BTN_W * 3.0;
pub(crate) const SCROLLBAR_W: f32 = 12.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProgressState {
    Hidden,
    Normal(u8),
    Error(u8),
    Indeterminate,
    Paused(u8),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    NewTab,
    NewTabProfile(usize),
    NewWindow,
    DuplicateTab,
    CloseTab,
    CloseTabAt(usize),
    CloseOtherTabs(usize),
    CloseTabsToRight(usize),
    RenameTab(usize),
    ExportText(usize),
    OpenTabColorPicker(usize),
    ReloadConfig,
    OpenSettings,
    OpenSettingsJson,
    ToggleCommandPalette,
    Quit,
    SplitAuto,
    SplitHorizontal,
    SplitVertical,
    CollapsePane,
    ResetDividers,
    NextPane,
    PrevPane,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    ResizePane(MoveDir),
    NextTab,
    PrevTab,
    SelectTab(usize),
    ScrollUp,
    ScrollDown,
    ScrollUpPage,
    ScrollDownPage,
    ScrollToTop,
    ScrollToBottom,
    ClearTerminal,
    Copy,
    Paste,
    SelectAll,
    Find,
    PrevPrompt,
    NextPrompt,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    SwitchTheme,
    ToggleAcrylic,
    ToggleFullscreen,
    SwitchLanguage,
    ShowShortcuts,
    ShowAbout,
}

#[derive(Clone, Debug)]
pub(crate) struct TabDrawItem<'a> {
    pub title: &'a str,
    pub icon: Option<ProfileIcon>,
    pub is_settings: bool,
    pub active: bool,
    pub tab_color: Option<ColorRgba>,
    pub progress: ProgressState,
    pub renaming: bool,
    pub rename_text: &'a str,
    pub rename_selected: bool,
    pub rename_cursor: usize,
    pub rename_caret_on: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TitlebarLayout {
    pub tab_rects: [UiRect; 16],
    pub tab_close_rects: [UiRect; 16],
    pub tab_count: usize,
    pub plus_rect: UiRect,
    pub chevron_rect: UiRect,
    pub drag_rect: UiRect,
    pub min_rect: UiRect,
    pub max_rect: UiRect,
    pub close_rect: UiRect,
}

impl Default for TitlebarLayout {
    fn default() -> Self {
        let z = UiRect::new(0.0, 0.0, 0.0, 0.0);
        Self {
            tab_rects: [z; 16],
            tab_close_rects: [z; 16],
            tab_count: 0,
            plus_rect: z,
            chevron_rect: z,
            drag_rect: z,
            min_rect: z,
            max_rect: z,
            close_rect: z,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TitlebarHit {
    Tab(usize),
    TabClose(usize),
    NewTabPlus,
    NewTabDropdown,
    DragArea,
    Minimize,
    Maximize,
    CloseWindow,
}

pub(crate) fn compute_titlebar_layout(
    w: f32,
    tab_count: usize,
    csd: bool,
    tab_width_mode: TabWidthMode,
    titles: &[&str],
) -> TitlebarLayout {
    let mut layout = TitlebarLayout {
        tab_count: tab_count.min(16),
        ..Default::default()
    };
    let cap_w = if csd { CAPTION_TOTAL_W } else { 0.0 };
    if csd {
        layout.min_rect = UiRect::new(w - cap_w, 0.0, CAPTION_BTN_W, TAB_BAR_H);
        layout.max_rect = UiRect::new(w - cap_w + CAPTION_BTN_W, 0.0, CAPTION_BTN_W, TAB_BAR_H);
        layout.close_rect = UiRect::new(w - CAPTION_BTN_W, 0.0, CAPTION_BTN_W, TAB_BAR_H);
    }

    let split_btn_w = 31.0 + 24.0 + 8.0;
    let avail = (w - cap_w - 16.0 - split_btn_w).max(120.0);
    let count = layout.tab_count.max(1);
    let equal_w = (avail / count as f32).clamp(108.0, 240.0);

    let mut x = 8.0;
    for i in 0..layout.tab_count {
        let tw = match tab_width_mode {
            TabWidthMode::Equal => equal_w,
            TabWidthMode::Compact => 124.0_f32.min(equal_w),
            TabWidthMode::TitleLength => {
                let title_len = titles.get(i).map(|s| s.chars().count()).unwrap_or(8);
                ((title_len as f32 * 7.5) + 64.0).clamp(110.0, equal_w.max(240.0))
            }
        };
        let tr = UiRect::new(x, 6.0, (tw - 2.0).max(48.0), TAB_BAR_H - 6.0);
        let cr = UiRect::new(tr.right() - 26.0, tr.y + 6.0, 22.0, 22.0);
        layout.tab_rects[i] = tr;
        layout.tab_close_rects[i] = cr;
        x += tw;
    }

    let btn_y = 8.0;
    let btn_h = 26.0;
    layout.plus_rect = UiRect::new(x + 4.0, btn_y, 31.0, btn_h);
    layout.chevron_rect = UiRect::new(x + 36.0, btn_y, 24.0, btn_h);
    let drag_start = layout.chevron_rect.right() + 4.0;
    let drag_end = (w - cap_w).max(drag_start);
    layout.drag_rect = UiRect::new(drag_start, 0.0, (drag_end - drag_start).max(0.0), TAB_BAR_H);

    layout
}

pub(crate) fn hit_test_titlebar(layout: &TitlebarLayout, x: f32, y: f32) -> Option<TitlebarHit> {
    if layout.close_rect.w > 0.0 && layout.close_rect.contains(x, y) {
        return Some(TitlebarHit::CloseWindow);
    }
    if layout.max_rect.w > 0.0 && layout.max_rect.contains(x, y) {
        return Some(TitlebarHit::Maximize);
    }
    if layout.min_rect.w > 0.0 && layout.min_rect.contains(x, y) {
        return Some(TitlebarHit::Minimize);
    }
    if layout.plus_rect.contains(x, y) {
        return Some(TitlebarHit::NewTabPlus);
    }
    if layout.chevron_rect.contains(x, y) {
        return Some(TitlebarHit::NewTabDropdown);
    }
    for i in 0..layout.tab_count {
        if layout.tab_close_rects[i].contains(x, y) {
            return Some(TitlebarHit::TabClose(i));
        }
        if layout.tab_rects[i].contains(x, y) {
            return Some(TitlebarHit::Tab(i));
        }
    }
    if layout.drag_rect.contains(x, y) || ((0.0..TAB_BAR_H).contains(&y) && x < layout.min_rect.x) {
        return Some(TitlebarHit::DragArea);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_titlebar(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    layout: &TitlebarLayout,
    tabs: &[TabDrawItem<'_>],
    active_content_bg: ColorRgba,
    input: &InputState,
    w: f32,
    maximized: bool,
    csd: bool,
    dropdown_open: bool,
    ui_blocked: bool,
) -> Option<WindowCommand> {
    canvas.draw_material_surface(
        UiRect::new(0.0, 0.0, w, TAB_BAR_H),
        palette.titlebar_bg,
        0.0,
    );
    canvas.draw_line(
        0.0,
        TAB_BAR_H - 0.5,
        w,
        TAB_BAR_H - 0.5,
        1.0,
        palette.tab_border,
    );

    let (px, py) = input.pointer_pos;

    for (i, tab) in tabs.iter().enumerate().take(layout.tab_count) {
        let tr = layout.tab_rects[i];
        let cr = layout.tab_close_rects[i];
        let hovered = !ui_blocked && tr.contains(px, py);
        let close_hovered = !ui_blocked && cr.contains(px, py);

        let fill = if tab.active {
            tab.tab_color.unwrap_or(active_content_bg)
        } else if let Some(tc) = tab.tab_color {
            if hovered {
                ColorRgba::rgba(tc.r, tc.g, tc.b, 140)
            } else {
                ColorRgba::rgba(tc.r, tc.g, tc.b, 80)
            }
        } else if hovered {
            palette.inactive_tab_hover
        } else {
            ColorRgba::rgba(0, 0, 0, 0)
        };

        if tab.active {
            draw_top_rounded_tab(canvas, tr, 8.0, fill, Some(palette.tab_border));
            // Cover the bottom 1px separator line under the active tab so it merges seamlessly.
            canvas.fill_rect(
                UiRect::new(tr.x + 1.0, TAB_BAR_H - 1.0, (tr.w - 2.0).max(0.0), 1.0),
                fill,
            );
        } else if fill.a > 0 {
            draw_top_rounded_tab(canvas, tr, 7.0, fill, None);
        } else if i + 1 < layout.tab_count && !tabs[i + 1].active {
            canvas.draw_line(
                tr.right() + 0.5,
                tr.y + 7.0,
                tr.right() + 0.5,
                tr.bottom() - 7.0,
                1.0,
                palette.tab_separator,
            );
        }

        let fg = if let Some(tc) = tab.tab_color {
            if tab.active {
                contrasting_text(tc)
            } else {
                palette.text_primary
            }
        } else if tab.active {
            palette.text_primary
        } else {
            palette.text_secondary
        };

        let icon_rect = UiRect::new(tr.x + 10.0, tr.y + 9.0, 16.0, 16.0);
        if tab.is_settings {
            draw_wt_icon(canvas, WtIcon::SettingsGear, icon_rect, fg);
        } else {
            draw_profile_icon(canvas, tab.icon.unwrap_or(ProfileIcon::Zsh), icon_rect, fg);
        }

        let text_r = UiRect::new(tr.x + 32.0, tr.y + 2.0, (tr.w - 60.0).max(20.0), tr.h - 4.0);
        if tab.renaming {
            canvas.fill_rounded_rect(text_r, 4.0, palette.control_bg);
            canvas.stroke_rounded_rect(text_r, 4.0, 1.0, palette.accent);
            const CHAR_W: f32 = 7.22;
            let tx = text_r.x + 5.0;
            let n = tab.rename_text.chars().count();
            if tab.rename_selected {
                let sel_w = (n as f32 * CHAR_W).min((text_r.w - 10.0).max(4.0));
                canvas.fill_rect(
                    UiRect::new(tx, text_r.y + 4.0, sel_w, text_r.h - 8.0),
                    palette.accent,
                );
            }
            canvas.draw_text_mono(
                text,
                tab.rename_text,
                UiRect::new(tx, text_r.y, (text_r.w - 10.0).max(8.0), text_r.h),
                if tab.rename_selected {
                    palette.text_on_accent
                } else {
                    palette.text_primary
                },
                12.0,
                16.0,
                TextAlign::Left,
            );
            if tab.rename_caret_on && !tab.rename_selected {
                let cx = (tx + tab.rename_cursor.min(n) as f32 * CHAR_W)
                    .min(text_r.right() - 2.0)
                    .round();
                canvas.fill_rect(
                    UiRect::new(cx, text_r.y + 4.0, 1.5, text_r.h - 8.0),
                    palette.text_primary,
                );
            }
        } else {
            canvas.draw_text_aligned_clipped(
                text,
                tab.title,
                text_r,
                text_r,
                fg,
                12.0,
                16.0,
                TextAlign::Left,
            );
        }

        // OSC 9;4 progress bar along bottom edge of tab.
        match tab.progress {
            ProgressState::Hidden => {}
            ProgressState::Normal(pct) => {
                let pw = (tr.w - 8.0) * (f32::from(pct.min(100)) / 100.0);
                canvas.fill_rect(
                    UiRect::new(tr.x + 4.0, tr.bottom() - 3.0, pw, 2.0),
                    palette.accent,
                );
            }
            ProgressState::Error(pct) => {
                let p = if pct == 0 { 100 } else { pct.min(100) };
                let pw = (tr.w - 8.0) * (f32::from(p) / 100.0);
                canvas.fill_rect(
                    UiRect::new(tr.x + 4.0, tr.bottom() - 3.0, pw, 2.0),
                    palette.danger,
                );
            }
            ProgressState::Paused(pct) => {
                let p = if pct == 0 { 100 } else { pct.min(100) };
                let pw = (tr.w - 8.0) * (f32::from(p) / 100.0);
                canvas.fill_rect(
                    UiRect::new(tr.x + 4.0, tr.bottom() - 3.0, pw, 2.0),
                    palette.warning,
                );
            }
            ProgressState::Indeterminate => {
                let pw = (tr.w - 8.0) * 0.4;
                canvas.fill_rect(
                    UiRect::new(tr.x + 4.0 + (tr.w - 8.0) * 0.3, tr.bottom() - 3.0, pw, 2.0),
                    palette.accent,
                );
            }
        }

        // Close button inside tab.
        if tab.active || hovered || close_hovered {
            if close_hovered {
                canvas.fill_rounded_rect(cr, 4.0, palette.row_hover_bg);
            }
            let x_r = UiRect::new(cr.x + 5.0, cr.y + 5.0, 12.0, 12.0);
            draw_wt_icon(canvas, WtIcon::Close, x_r, fg);
        }
    }

    // SplitButton (+ and chevron) from TabRowControl.xaml
    let plus_hover = !ui_blocked && layout.plus_rect.contains(px, py);
    let chev_hover = !ui_blocked && layout.chevron_rect.contains(px, py);
    let split_bg = UiRect::new(
        layout.plus_rect.x,
        layout.plus_rect.y,
        layout.chevron_rect.right() - layout.plus_rect.x,
        layout.plus_rect.h,
    );
    if plus_hover || chev_hover || dropdown_open {
        canvas.fill_rounded_rect(split_bg, 4.0, palette.row_hover_bg);
        canvas.draw_line(
            layout.plus_rect.right() + 0.5,
            layout.plus_rect.y + 5.0,
            layout.plus_rect.right() + 0.5,
            layout.plus_rect.bottom() - 5.0,
            1.0,
            palette.tab_separator,
        );
    }
    if plus_hover {
        canvas.fill_rounded_rect(layout.plus_rect, 4.0, palette.row_selected_bg);
    }
    if chev_hover || dropdown_open {
        canvas.fill_rounded_rect(layout.chevron_rect, 4.0, palette.row_selected_bg);
    }
    draw_wt_icon(canvas, WtIcon::Plus, layout.plus_rect, palette.text_primary);
    draw_wt_icon(
        canvas,
        WtIcon::ChevronDown,
        layout.chevron_rect,
        palette.text_secondary,
    );

    // CSD Caption Buttons (Minimize, Maximize/Restore, Close)
    if csd {
        for (rect, icon, is_close) in [
            (layout.min_rect, WtIcon::Minimize, false),
            (
                layout.max_rect,
                if maximized {
                    WtIcon::Restore
                } else {
                    WtIcon::Maximize
                },
                false,
            ),
            (layout.close_rect, WtIcon::Close, true),
        ] {
            let hov = !ui_blocked && rect.contains(px, py);
            if hov {
                let bg = if is_close {
                    palette.close_hover_bg
                } else {
                    palette.row_hover_bg
                };
                canvas.fill_rect(rect, bg);
            }
            let fg = if is_close && hov {
                ColorRgba::rgb(255, 255, 255)
            } else {
                palette.text_primary
            };
            draw_wt_icon(canvas, icon, rect, fg);
        }
    }

    None
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_scrollbar_with_marks(
    canvas: &mut SurfaceCanvas,
    palette: &WtPalette,
    pane_rect: UiRect,
    scrollback_len: usize,
    scrollback_offset: usize,
    rows: u16,
    prompt_marks: &[PromptMark],
    search: &SearchState,
    hovered: bool,
) -> Option<UiRect> {
    if scrollback_len == 0 && search.matches.is_empty() && prompt_marks.is_empty() {
        return None;
    }
    let track = UiRect::new(
        pane_rect.right() - SCROLLBAR_W,
        pane_rect.y + 2.0,
        SCROLLBAR_W - 2.0,
        (pane_rect.h - 4.0).max(16.0),
    );
    if hovered {
        canvas.fill_rounded_rect(track, 4.0, palette.scrollbar_track);
    }

    let total_lines = scrollback_len + usize::from(rows);
    if total_lines == 0 {
        return Some(track);
    }

    // Draw OSC 133 prompt/exit marks along the scrollbar track.
    for mark in prompt_marks {
        let frac = (mark.abs_row as f32 / total_lines as f32).clamp(0.0, 1.0);
        let my = track.y + frac * (track.h - 2.0);
        let color = match mark.exit_code {
            Some(0) => {
                ColorRgba::rgba(palette.success.r, palette.success.g, palette.success.b, 180)
            }
            Some(_) => ColorRgba::rgba(palette.danger.r, palette.danger.g, palette.danger.b, 200),
            None => ColorRgba::rgba(
                palette.text_muted.r,
                palette.text_muted.g,
                palette.text_muted.b,
                130,
            ),
        };
        canvas.fill_rect(UiRect::new(track.x + 1.0, my, 4.0, 2.0), color);
    }

    // Draw search match marks.
    for (idx, m) in search.matches.iter().enumerate() {
        let frac = (m.start_abs_row as f32 / total_lines as f32).clamp(0.0, 1.0);
        let my = track.y + frac * (track.h - 2.0);
        let color = if search.current == Some(idx) {
            palette.accent
        } else {
            palette.warning
        };
        canvas.fill_rect(UiRect::new(track.x + 5.0, my, 5.0, 2.0), color);
    }

    if scrollback_len > 0 {
        let thumb_frac = (f32::from(rows) / total_lines as f32).clamp(0.06, 1.0);
        let thumb_h = (track.h * thumb_frac).max(20.0);
        let top_row = scrollback_len.saturating_sub(scrollback_offset);
        let pos_frac = (top_row as f32 / scrollback_len as f32).clamp(0.0, 1.0);
        let thumb_y = track.y + pos_frac * (track.h - thumb_h);
        let thumb_w = if hovered { 6.0 } else { 3.0 };
        let thumb_x = track.right() - thumb_w - 1.0;
        canvas.fill_rounded_rect(
            UiRect::new(thumb_x, thumb_y, thumb_w, thumb_h),
            thumb_w * 0.5,
            palette.scrollbar_thumb,
        );
    }

    Some(track)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SearchHit {
    Input,
    Prev,
    Next,
    Case,
    Regex,
    Close,
    Box,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct SearchBoxLayout {
    pub container: UiRect,
    pub input: UiRect,
    pub prev: UiRect,
    pub next: UiRect,
    pub case_btn: UiRect,
    pub regex_btn: UiRect,
    pub close_btn: UiRect,
}

pub(crate) fn compute_search_box_layout(pane_rect: UiRect) -> SearchBoxLayout {
    let box_w = 392.0_f32.min((pane_rect.w - 20.0).max(260.0));
    let box_h = 46.0;
    let x = (pane_rect.right() - box_w - 14.0).max(pane_rect.x + 8.0);
    let y = pane_rect.y + 8.0;
    let container = UiRect::new(x, y, box_w, box_h);
    let input_w = (box_w - 224.0).max(96.0);
    let input = UiRect::new(x + 8.0, y + 7.0, input_w, 32.0);
    let mut bx = input.right() + 56.0;
    let btn_y = y + 7.0;
    let prev = UiRect::new(bx, btn_y, 30.0, 32.0);
    bx += 32.0;
    let next = UiRect::new(bx, btn_y, 30.0, 32.0);
    bx += 32.0;
    let case_btn = UiRect::new(bx, btn_y, 30.0, 32.0);
    bx += 32.0;
    let regex_btn = UiRect::new(bx, btn_y, 30.0, 32.0);
    bx += 32.0;
    let close_btn = UiRect::new(bx, btn_y, 30.0, 32.0);
    SearchBoxLayout {
        container,
        input,
        prev,
        next,
        case_btn,
        regex_btn,
        close_btn,
    }
}

pub(crate) fn hit_test_search_box(layout: &SearchBoxLayout, x: f32, y: f32) -> Option<SearchHit> {
    if !layout.container.contains(x, y) {
        return None;
    }
    if layout.input.contains(x, y) {
        Some(SearchHit::Input)
    } else if layout.prev.contains(x, y) {
        Some(SearchHit::Prev)
    } else if layout.next.contains(x, y) {
        Some(SearchHit::Next)
    } else if layout.case_btn.contains(x, y) {
        Some(SearchHit::Case)
    } else if layout.regex_btn.contains(x, y) {
        Some(SearchHit::Regex)
    } else if layout.close_btn.contains(x, y) {
        Some(SearchHit::Close)
    } else {
        Some(SearchHit::Box)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_search_box(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    layout: &SearchBoxLayout,
    search: &SearchState,
    input: &InputState,
    lang: Language,
    bump: &Bump,
) {
    canvas.draw_drop_shadow(layout.container, 8.0, 10.0, 90);
    canvas.fill_rounded_rect(layout.container, 8.0, palette.flyout_bg);
    canvas.stroke_rounded_rect(layout.container, 8.0, 1.0, palette.flyout_border);

    // Search text input with bottom Fluent accent bar.
    canvas.fill_rounded_rect(layout.input, 4.0, palette.control_bg);
    canvas.stroke_rounded_rect(layout.input, 4.0, 1.0, palette.control_border);
    canvas.fill_rect(
        UiRect::new(
            layout.input.x + 2.0,
            layout.input.bottom() - 2.0,
            layout.input.w - 4.0,
            2.0,
        ),
        palette.accent,
    );

    let placeholder = match lang {
        Language::Es => "Buscar",
        Language::En => "Find",
        Language::Ia => "Cercar",
        Language::Eo => "Serĉi",
    };
    let (label, color) = if search.query.is_empty() {
        (placeholder, palette.text_muted)
    } else {
        (search.query.as_str(), palette.text_primary)
    };
    let in_txt_r = UiRect::new(
        layout.input.x + 8.0,
        layout.input.y,
        (layout.input.w - 16.0).max(12.0),
        layout.input.h,
    );
    canvas.draw_text_aligned_clipped(
        text,
        label,
        in_txt_r,
        in_txt_r,
        color,
        12.5,
        17.0,
        TextAlign::Left,
    );

    // Match counter ("3/12")
    let mut status = InlineStr::<24>::new();
    if !search.query.is_empty() {
        use std::fmt::Write as _;
        let cur = search.current.map(|i| i + 1).unwrap_or(0);
        let _ = write!(status, "{cur}/{}", search.matches.len());
    } else {
        let _ = bump;
    }
    let status_r = UiRect::new(layout.input.right() + 4.0, layout.input.y, 48.0, 32.0);
    canvas.draw_text_aligned(
        text,
        status.as_str(),
        status_r,
        palette.text_secondary,
        11.5,
        16.0,
        TextAlign::Center,
    );

    let (px, py) = input.pointer_pos;
    for (rect, active, kind) in [
        (layout.prev, false, 0u8),
        (layout.next, false, 1u8),
        (layout.case_btn, search.case_sensitive, 2u8),
        (layout.regex_btn, search.regex_mode, 3u8),
        (layout.close_btn, false, 4u8),
    ] {
        let hov = rect.contains(px, py);
        if active {
            canvas.fill_rounded_rect(rect, 4.0, palette.control_hover);
            canvas.stroke_rounded_rect(rect, 4.0, 1.0, palette.accent);
        } else if hov {
            canvas.fill_rounded_rect(rect, 4.0, palette.row_hover_bg);
        }
        match kind {
            0 => draw_wt_icon(canvas, WtIcon::ChevronUp, rect, palette.text_primary),
            1 => draw_wt_icon(canvas, WtIcon::ChevronDown, rect, palette.text_primary),
            2 => canvas.draw_text_aligned(
                text,
                "Aa",
                rect,
                if active {
                    palette.accent
                } else {
                    palette.text_primary
                },
                12.0,
                16.0,
                TextAlign::Center,
            ),
            3 => canvas.draw_text_aligned(
                text,
                ".*",
                rect,
                if active {
                    palette.accent
                } else {
                    palette.text_primary
                },
                12.0,
                16.0,
                TextAlign::Center,
            ),
            _ => draw_wt_icon(canvas, WtIcon::Close, rect, palette.text_primary),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FlyoutItem {
    pub label: InlineStr<64>,
    pub shortcut: InlineStr<24>,
    pub icon: Option<ProfileIcon>,
    pub wt_icon: Option<WtIcon>,
    pub action: Option<MenuAction>,
    pub separator: bool,
}

impl FlyoutItem {
    pub fn action(label: &str, shortcut: &str, action: MenuAction) -> Self {
        Self {
            label: InlineStr::from_str_truncate(label),
            shortcut: InlineStr::from_str_truncate(shortcut),
            icon: None,
            wt_icon: None,
            action: Some(action),
            separator: false,
        }
    }

    pub fn profile(label: &str, shortcut: &str, icon: ProfileIcon, action: MenuAction) -> Self {
        Self {
            label: InlineStr::from_str_truncate(label),
            shortcut: InlineStr::from_str_truncate(shortcut),
            icon: Some(icon),
            wt_icon: None,
            action: Some(action),
            separator: false,
        }
    }

    pub fn with_wt_icon(mut self, icon: WtIcon) -> Self {
        self.wt_icon = Some(icon);
        self
    }

    pub fn sep() -> Self {
        Self {
            label: InlineStr::new(),
            shortcut: InlineStr::new(),
            icon: None,
            wt_icon: None,
            action: None,
            separator: true,
        }
    }
}

pub(crate) fn flyout_rect(
    anchor_x: f32,
    anchor_y: f32,
    items: &[FlyoutItem],
    win_w: f32,
    win_h: f32,
) -> UiRect {
    let w = 248.0;
    let mut h = 8.0;
    for item in items {
        h += if item.separator { 9.0 } else { 30.0 };
    }
    let x = anchor_x.clamp(4.0, (win_w - w - 4.0).max(4.0));
    let y = anchor_y.clamp(4.0, (win_h - h - 4.0).max(4.0));
    UiRect::new(x, y, w, h)
}

pub(crate) fn hit_test_flyout(
    rect: UiRect,
    items: &[FlyoutItem],
    x: f32,
    y: f32,
) -> Option<MenuAction> {
    if !rect.contains(x, y) {
        return None;
    }
    let mut iy = rect.y + 4.0;
    for item in items {
        let rh = if item.separator { 9.0 } else { 30.0 };
        if !item.separator && y >= iy && y < iy + rh {
            return item.action;
        }
        iy += rh;
    }
    None
}

pub(crate) fn draw_flyout_menu(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    rect: UiRect,
    items: &[FlyoutItem],
    input: &InputState,
) {
    canvas.draw_drop_shadow(rect, 8.0, 12.0, 100);
    canvas.fill_rounded_rect(rect, 8.0, palette.flyout_bg);
    canvas.stroke_rounded_rect(rect, 8.0, 1.0, palette.flyout_border);

    let (px, py) = input.pointer_pos;
    let mut iy = rect.y + 4.0;
    for item in items {
        if item.separator {
            canvas.draw_line(
                rect.x + 8.0,
                iy + 4.5,
                rect.right() - 8.0,
                iy + 4.5,
                1.0,
                palette.tab_separator,
            );
            iy += 9.0;
            continue;
        }
        let row_r = UiRect::new(rect.x + 4.0, iy + 1.0, rect.w - 8.0, 28.0);
        if row_r.contains(px, py) {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
        }
        let icon_r = UiRect::new(row_r.x + 8.0, row_r.y + 6.0, 16.0, 16.0);
        if let Some(p_icon) = item.icon {
            draw_profile_icon(canvas, p_icon, icon_r, palette.text_primary);
        } else if let Some(w_icon) = item.wt_icon {
            draw_wt_icon(canvas, w_icon, icon_r, palette.text_primary);
        }
        let label_r = UiRect::new(row_r.x + 30.0, row_r.y, row_r.w - 92.0, row_r.h);
        canvas.draw_text_aligned_clipped(
            text,
            item.label.as_str(),
            label_r,
            label_r,
            palette.text_primary,
            12.5,
            17.0,
            TextAlign::Left,
        );
        if !item.shortcut.is_empty() {
            let sc_r = UiRect::new(row_r.right() - 88.0, row_r.y, 80.0, row_r.h);
            canvas.draw_text_aligned(
                text,
                item.shortcut.as_str(),
                sc_r,
                palette.text_muted,
                11.0,
                15.0,
                TextAlign::Right,
            );
        }
        iy += 30.0;
    }
}

pub(crate) fn color_picker_rect(anchor_x: f32, anchor_y: f32, win_w: f32, win_h: f32) -> UiRect {
    let w = 176.0;
    let h = 212.0;
    let x = anchor_x.clamp(4.0, (win_w - w - 4.0).max(4.0));
    let y = anchor_y.clamp(4.0, (win_h - h - 4.0).max(4.0));
    UiRect::new(x, y, w, h)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ColorPickerHit {
    Color(ColorRgba),
    Clear,
    Inside,
}

pub(crate) fn hit_test_color_picker(rect: UiRect, x: f32, y: f32) -> Option<ColorPickerHit> {
    if !rect.contains(x, y) {
        return None;
    }
    let start_x = rect.x + 12.0;
    let start_y = rect.y + 12.0;
    for (idx, (_, color)) in WT_TAB_COLORS.iter().enumerate() {
        let col = (idx % 4) as f32;
        let row = (idx / 4) as f32;
        let sr = UiRect::new(start_x + col * 39.0, start_y + row * 39.0, 34.0, 34.0);
        if sr.contains(x, y) {
            return Some(ColorPickerHit::Color(*color));
        }
    }
    let clear_r = UiRect::new(rect.x + 12.0, rect.bottom() - 38.0, rect.w - 24.0, 26.0);
    if clear_r.contains(x, y) {
        return Some(ColorPickerHit::Clear);
    }
    Some(ColorPickerHit::Inside)
}

pub(crate) fn draw_color_picker(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    rect: UiRect,
    current: Option<ColorRgba>,
    input: &InputState,
    lang: Language,
) {
    canvas.draw_drop_shadow(rect, 8.0, 12.0, 100);
    canvas.fill_rounded_rect(rect, 8.0, palette.flyout_bg);
    canvas.stroke_rounded_rect(rect, 8.0, 1.0, palette.flyout_border);

    let (px, py) = input.pointer_pos;
    let start_x = rect.x + 12.0;
    let start_y = rect.y + 12.0;
    for (idx, (_, color)) in WT_TAB_COLORS.iter().enumerate() {
        let col = (idx % 4) as f32;
        let row = (idx / 4) as f32;
        let sr = UiRect::new(start_x + col * 39.0, start_y + row * 39.0, 34.0, 34.0);
        canvas.fill_rounded_rect(sr, 4.0, *color);
        if current == Some(*color) {
            canvas.stroke_rounded_rect(sr, 4.0, 2.0, palette.text_primary);
        } else if sr.contains(px, py) {
            canvas.stroke_rounded_rect(sr, 4.0, 1.5, palette.text_primary);
        }
    }

    let clear_r = UiRect::new(rect.x + 12.0, rect.bottom() - 38.0, rect.w - 24.0, 26.0);
    let clear_hov = clear_r.contains(px, py);
    canvas.fill_rounded_rect(
        clear_r,
        4.0,
        if clear_hov {
            palette.control_hover
        } else {
            palette.control_bg
        },
    );
    canvas.stroke_rounded_rect(clear_r, 4.0, 1.0, palette.control_border);
    let clear_lbl = match lang {
        Language::Es => "Borrar color",
        Language::En => "Clear color",
        Language::Ia => "Rader color",
        Language::Eo => "Forigi koloron",
    };
    canvas.draw_text_aligned(
        text,
        clear_lbl,
        clear_r,
        palette.text_primary,
        12.0,
        16.0,
        TextAlign::Center,
    );
}
