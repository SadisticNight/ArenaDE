//! The 4 flat LXQt-style widgets: `Rect`, `Button`, `TextInput`, and `List`.

use std::time::{Duration, Instant};

use core_arena::{arena_format, ArenaString, Bump, InlineStr};

use crate::canvas::{SurfaceCanvas, TextAlign, TextEngine};
use crate::fluent_icons::{draw_fluent_icon, FluentIcon};
use crate::input::InputState;
use crate::theme::{ColorRgba, Theme, UiRect};

/// Rectangular container or card (`Rect`) with optional SDF corner radius and vertical gradient.
#[derive(Copy, Clone, Debug)]
pub struct RectWidget {
    pub rect: UiRect,
    pub fill: Option<ColorRgba>,
    pub fill_bottom: Option<ColorRgba>,
    pub border: Option<ColorRgba>,
    pub radius: f32,
}

impl RectWidget {
    /// Creates a filled flat container without a border.
    #[must_use]
    pub const fn new(rect: UiRect, fill: ColorRgba) -> Self {
        Self {
            rect,
            fill: Some(fill),
            fill_bottom: None,
            border: None,
            radius: 0.0,
        }
    }

    /// Creates a flat container with background fill and a 1px border.
    #[must_use]
    pub const fn bordered(rect: UiRect, fill: ColorRgba, border: ColorRgba) -> Self {
        Self {
            rect,
            fill: Some(fill),
            fill_bottom: None,
            border: Some(border),
            radius: 0.0,
        }
    }

    /// Creates a rounded filled container without a border.
    #[must_use]
    pub const fn rounded(rect: UiRect, fill: ColorRgba, radius: f32) -> Self {
        Self {
            rect,
            fill: Some(fill),
            fill_bottom: None,
            border: None,
            radius,
        }
    }

    /// Creates a rounded container with background fill and a 1px anti-aliased border.
    #[must_use]
    pub const fn rounded_bordered(
        rect: UiRect,
        fill: ColorRgba,
        border: ColorRgba,
        radius: f32,
    ) -> Self {
        Self {
            rect,
            fill: Some(fill),
            fill_bottom: None,
            border: Some(border),
            radius,
        }
    }

    /// Creates a rounded container with a vertical gradient (`top` -> `bottom`) and 1px border.
    #[must_use]
    pub const fn gradient_bordered(
        rect: UiRect,
        top: ColorRgba,
        bottom: ColorRgba,
        border: ColorRgba,
        radius: f32,
    ) -> Self {
        Self {
            rect,
            fill: Some(top),
            fill_bottom: Some(bottom),
            border: Some(border),
            radius,
        }
    }

    /// Draw a theme material on window/popup chrome; content cards remain solid.
    pub fn draw_surface(&self, canvas: &mut SurfaceCanvas, theme: &Theme) {
        if let Some(fill) = self.fill {
            canvas.draw_material_surface(self.rect, fill, self.radius);
        }
        if let Some(border) = self.border {
            canvas.draw_rounded_box_sdf(self.rect, self.radius, None, 1.0, Some(border));
        }
        let _ = theme;
    }

    /// Draws the rectangle onto `canvas` using zero-allocation SDF when rounded or gradient-filled.
    pub fn draw(&self, canvas: &mut SurfaceCanvas, _theme: &Theme) {
        if self.radius > 0.5 || self.fill_bottom.is_some() {
            let fill = self.fill.map(|top| (top, self.fill_bottom.unwrap_or(top)));
            canvas.draw_rounded_box_sdf(self.rect, self.radius, fill, 1.0, self.border);
        } else {
            if let Some(fill) = self.fill {
                canvas.fill_rect(self.rect, fill);
            }
            if let Some(border) = self.border {
                canvas.stroke_rect(self.rect, 1.0, border);
            }
        }
    }
}

/// Visual role for [`ButtonWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum ButtonVariant {
    #[default]
    Normal,
    Accent,
    Danger,
}

/// Interaction output produced by [`ButtonWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct ButtonResponse {
    pub hovered: bool,
    pub clicked: bool,
    pub right_clicked: bool,
}

/// Flat clickable button (`Button`).
#[derive(Copy, Clone, Debug)]
pub struct ButtonWidget<'a> {
    pub rect: UiRect,
    pub label: &'a str,
    pub variant: ButtonVariant,
    pub focused: bool,
    pub disabled: bool,
}

impl<'a> ButtonWidget<'a> {
    /// Creates an enabled normal button.
    #[must_use]
    pub const fn new(rect: UiRect, label: &'a str) -> Self {
        Self {
            rect,
            label,
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        }
    }

    /// Renders the button and reports hover / activation state for this frame.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) -> ButtonResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let pointer_clicked = hovered && input.pointer_just_released;
        let right_clicked = hovered && input.secondary_just_released;
        let key_clicked = !self.disabled && self.focused && input.key_enter;
        let clicked = pointer_clicked || key_clicked;

        let base_fill = match self.variant {
            ButtonVariant::Normal => theme.bg_widget,
            ButtonVariant::Accent => theme.accent,
            ButtonVariant::Danger => theme.danger,
        };
        let fill = if self.disabled {
            theme.bg_panel
        } else if hovered && input.pointer_pressed {
            theme.bg_active
        } else if hovered {
            match self.variant {
                ButtonVariant::Normal => theme.bg_hover,
                ButtonVariant::Accent => ColorRgba::rgb(
                    base_fill.r.saturating_add(16),
                    base_fill.g.saturating_add(16),
                    base_fill.b.saturating_add(12),
                ),
                ButtonVariant::Danger => ColorRgba::rgb(
                    base_fill.r.saturating_add(20),
                    base_fill.g.saturating_add(10),
                    base_fill.b.saturating_add(10),
                ),
            }
        } else {
            base_fill
        };

        let border = if self.focused && !self.disabled {
            theme.border_focus
        } else {
            theme.border
        };
        let fg = if self.disabled {
            theme.text_secondary
        } else {
            match self.variant {
                ButtonVariant::Accent | ButtonVariant::Danger => theme.text_on_accent,
                ButtonVariant::Normal => theme.text_primary,
            }
        };

        if !hovered && !self.disabled && self.variant == ButtonVariant::Normal {
            if let Some((top, bot)) = theme.widget_gradient {
                RectWidget::gradient_bordered(self.rect, top, bot, border, theme.border_radius)
                    .draw(canvas, theme);
            } else {
                RectWidget::rounded_bordered(self.rect, fill, border, theme.border_radius)
                    .draw(canvas, theme);
            }
        } else {
            RectWidget::rounded_bordered(self.rect, fill, border, theme.border_radius)
                .draw(canvas, theme);
        }
        let label_r = UiRect::new(
            self.rect.x + 6.0,
            self.rect.y + 1.0,
            (self.rect.w - 12.0).max(0.0),
            (self.rect.h - 2.0).max(0.0),
        );
        canvas.draw_text_aligned(
            text,
            self.label,
            label_r,
            fg,
            theme.font_size,
            theme.line_height,
            TextAlign::Center,
        );

        ButtonResponse {
            hovered,
            clicked,
            right_clicked,
        }
    }
}

/// Interaction output produced by [`TextInputWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct TextInputResponse {
    pub changed: bool,
    pub submitted: bool,
    pub clicked: bool,
}

/// Single-line flat text input (`TextInput`) backed by a caller-owned [`InlineStr`].
#[derive(Copy, Clone, Debug)]
pub struct TextInputWidget<'a> {
    pub rect: UiRect,
    pub placeholder: &'a str,
    pub password_mode: bool,
    pub focused: bool,
}

impl<'a> TextInputWidget<'a> {
    /// Creates a new single-line text input widget.
    #[must_use]
    pub const fn new(rect: UiRect, placeholder: &'a str) -> Self {
        Self {
            rect,
            placeholder,
            password_mode: false,
            focused: false,
        }
    }

    /// Processes keyboard/pointer input, formats any ephemeral mask/cursor in `bump`, and renders.
    pub fn show<const N: usize>(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &'a Bump,
        value: &mut InlineStr<N>,
    ) -> TextInputResponse {
        self.show_with_password_mask::<N, '•'>(canvas, text, input, theme, bump, value)
    }

    pub(crate) fn show_with_password_mask<const N: usize, const MASK: char>(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &'a Bump,
        value: &mut InlineStr<N>,
    ) -> TextInputResponse {
        let hovered = self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let clicked = hovered && input.pointer_just_pressed;

        let mut changed = false;
        let mut submitted = false;
        if self.focused {
            if input.key_backspace && value.pop_char().is_some() {
                changed = true;
            }
            for ch in input.typed_text.as_str().chars() {
                if !ch.is_control() && value.push_char(ch) {
                    changed = true;
                }
            }
            if input.key_enter {
                submitted = true;
            }
        }

        let border = if self.focused {
            theme.border_focus
        } else {
            theme.border
        };
        RectWidget::rounded_bordered(self.rect, theme.bg_panel, border, theme.border_radius)
            .draw(canvas, theme);

        let inner = UiRect::new(
            self.rect.x + 8.0,
            self.rect.y + 2.0,
            (self.rect.w - 16.0).max(0.0),
            (self.rect.h - 4.0).max(0.0),
        );
        let (display_str, text_color): (&str, ColorRgba) = if value.is_empty() && !self.focused {
            (self.placeholder, theme.text_secondary)
        } else if self.password_mode {
            let mut masked = ArenaString::new_in(bump);
            for _ in value.as_str().chars() {
                masked.push(MASK);
            }
            if self.focused {
                masked.push('|');
            }
            (masked.into_bump_str(), theme.text_primary)
        } else if self.focused {
            let s = arena_format!(in bump, "{}|", value.as_str());
            (s.into_bump_str(), theme.text_primary)
        } else {
            (value.as_str(), theme.text_primary)
        };

        canvas.draw_text_aligned(
            text,
            display_str,
            inner,
            text_color,
            theme.font_size,
            theme.line_height,
            TextAlign::Left,
        );

        TextInputResponse {
            changed,
            submitted,
            clicked,
        }
    }
}

/// Arena-friendly borrowed row entry for [`ListWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ListItem<'a> {
    pub primary: &'a str,
    pub secondary: Option<&'a str>,
}

/// Interaction output produced by [`ListWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct ListResponse {
    pub selection_changed: bool,
    pub activated_index: Option<usize>,
}

/// Persistent pixel offset and thumb grab position for a scrollable viewport.
/// Store this alongside the owning list; it never allocates.
#[derive(Clone, Debug, Default)]
pub struct ListScrollState {
    offset: f32,
    target: f32,
    grab_offset: Option<f32>,
    suppress_release: bool,
    last_frame: Option<Instant>,
    initialized: bool,
}

impl ListScrollState {
    /// Current visible scroll offset, in pixels.
    #[must_use]
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Clears scrolling and any active pointer grab when a page or popup changes.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether a scrollbar press owns the pointer until its matching release.
    #[must_use]
    pub fn pointer_captured(&self) -> bool {
        self.suppress_release
    }

    /// Ends a captured release after the host has prevented sibling widgets from receiving it.
    pub fn finish_pointer_release(&mut self) {
        self.suppress_release = false;
        self.grab_offset = None;
    }

    /// Remaining delay for the next animation frame; idle lists request no timer.
    #[must_use]
    pub fn next_frame_in(&self) -> Option<Duration> {
        if (self.target - self.offset).abs() <= 0.25 {
            return None;
        }
        Some(self.last_frame.map_or(Duration::ZERO, |last| {
            Duration::from_millis(16).saturating_sub(last.elapsed())
        }))
    }

    /// Advances a short wheel animation using elapsed time rather than frame count.
    pub fn advance_animation(&mut self) {
        let now = Instant::now();
        let elapsed = self.last_frame.map_or(0.016, |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        self.last_frame = Some(now);
        self.advance_by(elapsed);
    }

    fn advance_by(&mut self, seconds: f32) {
        self.offset += (self.target - self.offset) * (1.0 - (-28.0 * seconds).exp());
        if (self.target - self.offset).abs() <= 0.25 {
            self.offset = self.target;
        }
    }

    fn jump_to(&mut self, offset: f32) {
        self.offset = offset;
        self.target = offset;
    }

    /// Updates scrolling and pointer capture for a custom content viewport.
    pub fn viewport(
        &mut self,
        rect: UiRect,
        content_height: f32,
        row_height: f32,
        input: &InputState,
    ) -> Option<UiRect> {
        let max = (content_height - rect.h).max(0.0);
        self.offset = self.offset.clamp(0.0, max);
        self.target = self.target.clamp(0.0, max);
        if input.focus_lost || input.pointer_left {
            self.grab_offset = None;
            self.suppress_release = false;
        }
        if max <= 0.0 || rect.w < 30.0 {
            self.jump_to(0.0);
            self.grab_offset = None;
            return None;
        }
        let track = UiRect::new(
            rect.x + rect.w - 18.0,
            rect.y + 3.0,
            16.0,
            (rect.h - 6.0).max(1.0),
        );
        let thumb_height =
            (track.h * rect.h / content_height).clamp(30.0_f32.min(track.h), track.h);
        let travel = (track.h - thumb_height).max(1.0);
        let thumb_y = track.y + travel * self.offset / max;
        let hovered = track.contains(input.pointer_pos.0, input.pointer_pos.1);
        if hovered && input.pointer_just_pressed {
            self.suppress_release = true;
            if input.pointer_pos.1 >= thumb_y && input.pointer_pos.1 < thumb_y + thumb_height {
                self.grab_offset = Some(input.pointer_pos.1 - thumb_y);
                self.jump_to(self.offset);
            } else {
                let direction = if input.pointer_pos.1 < thumb_y {
                    -1.0
                } else {
                    1.0
                };
                self.target = (self.target + direction * rect.h * 0.9).clamp(0.0, max);
            }
        }
        if let Some(grab) = self.grab_offset {
            if input.pointer_pressed || input.pointer_just_released {
                self.jump_to(
                    ((input.pointer_pos.1 - track.y - grab) / travel).clamp(0.0, 1.0) * max,
                );
            }
            if !input.pointer_pressed {
                self.grab_offset = None;
            }
        }
        let delta = if input.scroll_delta_y_precise != 0.0 {
            input.scroll_delta_y_precise
        } else {
            input.scroll_delta_y
        };
        if rect.contains(input.pointer_pos.0, input.pointer_pos.1)
            && delta.is_finite()
            && delta != 0.0
        {
            self.grab_offset = None;
            let distance = if input.scroll_continuous {
                // Wayland continuous axis units were normalized by 15 for legacy widgets.
                delta * 15.0
            } else {
                delta * row_height * 2.0
            };
            self.target = (self.target + distance).clamp(0.0, max);
            if input.scroll_continuous {
                self.jump_to(self.target);
            }
        }
        self.advance_animation();
        Some(track)
    }

    /// Paints the scrollbar corresponding to a custom viewport.
    pub fn draw_scrollbar(
        &self,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        theme: &Theme,
        track: UiRect,
        viewport_height: f32,
        content_height: f32,
    ) {
        canvas.fill_rounded_rect(track, 8.0, theme.scrollbar_track);
        let height =
            (track.h * viewport_height / content_height).clamp(30.0_f32.min(track.h), track.h);
        let max = (content_height - viewport_height).max(1.0);
        let thumb = UiRect::new(
            track.x + 3.0,
            track.y + (track.h - height) * self.offset / max,
            track.w - 6.0,
            height,
        );
        let color = if self.grab_offset.is_some() {
            theme.accent
        } else if track.contains(input.pointer_pos.0, input.pointer_pos.1) {
            theme.scrollbar_thumb_hover
        } else {
            theme.scrollbar_thumb
        };
        canvas.fill_rounded_rect(thumb, 5.0, color);
    }
}

fn intersect_rect(a: UiRect, b: UiRect) -> UiRect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    UiRect::new(
        x,
        y,
        ((a.x + a.w).min(b.x + b.w) - x).max(0.0),
        ((a.y + a.h).min(b.y + b.h) - y).max(0.0),
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_scrolling_list<'a>(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    rect: UiRect,
    row_height: f32,
    focused: bool,
    count: usize,
    mut item: impl FnMut(usize) -> ListItem<'a>,
    selected: &mut usize,
    scroll: &mut ListScrollState,
) -> ListResponse {
    RectWidget::bordered(rect, theme.bg_panel, theme.border).draw(canvas, theme);
    let mut response = ListResponse::default();
    if count == 0 {
        *selected = 0;
        scroll.reset();
        return response;
    }
    *selected = (*selected).min(count - 1);
    let full = rect.inset(2.0);
    let row_h = row_height.max(16.0);
    let content = count as f32 * row_h;
    let max = (content - full.h).max(0.0);
    if !scroll.initialized {
        if (*selected + 1) as f32 * row_h > full.h {
            scroll.jump_to(((*selected + 1) as f32 * row_h - full.h).clamp(0.0, max));
        }
        scroll.initialized = true;
    }
    if focused && (input.key_up || input.key_down) {
        let next = if input.key_down {
            (*selected + 1).min(count - 1)
        } else {
            selected.saturating_sub(1)
        };
        response.selection_changed = next != *selected;
        *selected = next;
        let top = next as f32 * row_h;
        let bottom = top + row_h;
        if top < scroll.offset {
            scroll.jump_to(top);
        } else if bottom > scroll.offset + full.h {
            scroll.jump_to((bottom - full.h).min(max));
        }
    }
    let track = scroll.viewport(full, content, row_h, input);
    let viewport = UiRect::new(
        full.x,
        full.y,
        full.w - if track.is_some() { 22.0 } else { 0.0 },
        full.h,
    );
    let suppress = scroll.suppress_release || scroll.grab_offset.is_some();
    if input.pointer_just_released
        && viewport.contains(input.pointer_pos.0, input.pointer_pos.1)
        && !suppress
    {
        let next = ((input.pointer_pos.1 - viewport.y + scroll.offset) / row_h).floor() as usize;
        if next < count {
            response.selection_changed |= next != *selected;
            *selected = next;
            response.activated_index = Some(next);
        }
    }
    if focused && input.key_enter {
        response.activated_index = Some(*selected);
    }
    let start = (scroll.offset / row_h).floor() as usize;
    let end = ((scroll.offset + viewport.h) / row_h).ceil() as usize;
    for idx in start..end.min(count) {
        let row = UiRect::new(
            viewport.x,
            viewport.y + idx as f32 * row_h - scroll.offset,
            viewport.w,
            row_h,
        );
        let visible = intersect_rect(row, viewport);
        let hovered = visible.contains(input.pointer_pos.0, input.pointer_pos.1);
        let selected_row = idx == *selected;
        if selected_row {
            canvas.fill_rect(visible, theme.accent);
        } else if hovered && !suppress {
            canvas.fill_rect(visible, theme.bg_hover);
        }
        let item = item(idx);
        let text_rect = UiRect::new(
            row.x + 8.0,
            row.y + 1.0,
            (row.w - 16.0).max(1.0),
            row.h - 2.0,
        );
        let fg = if selected_row {
            theme.text_on_accent
        } else {
            theme.text_primary
        };
        if let Some(secondary) = item.secondary {
            let (left, right) = text_rect.split_left((text_rect.w * 0.65).max(40.0));
            canvas.draw_text_aligned_clipped(
                text,
                item.primary,
                left,
                viewport,
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
            canvas.draw_text_aligned_clipped(
                text,
                secondary,
                right,
                viewport,
                if selected_row {
                    theme.text_on_accent
                } else {
                    theme.text_secondary
                },
                (theme.font_size - 1.5).max(10.0),
                theme.line_height,
                TextAlign::Right,
            );
        } else {
            canvas.draw_text_aligned_clipped(
                text,
                item.primary,
                text_rect,
                viewport,
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }
    }
    if let Some(track) = track {
        scroll.draw_scrollbar(canvas, input, theme, track, full.h, content);
    }
    if input.pointer_just_released {
        scroll.suppress_release = false;
    }
    response
}

/// Scrollable, keyboard- and pointer-navigable flat list (`List`).
#[derive(Copy, Clone, Debug)]
pub struct ListWidget<'a> {
    pub rect: UiRect,
    pub items: &'a [ListItem<'a>],
    pub row_height: f32,
    pub focused: bool,
}

impl<'a> ListWidget<'a> {
    /// Creates a flat list widget over an arena-allocated slice of items.
    #[must_use]
    pub const fn new(rect: UiRect, items: &'a [ListItem<'a>]) -> Self {
        Self {
            rect,
            items,
            row_height: 28.0,
            focused: true,
        }
    }

    /// Renders a pixel-scrolled list with persistent drag and wheel animation state.
    #[allow(clippy::too_many_arguments)]
    pub fn show_scrolled(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        selected_index: &mut usize,
        scroll: &mut ListScrollState,
    ) -> ListResponse {
        draw_scrolling_list(
            canvas,
            text,
            input,
            theme,
            self.rect,
            self.row_height,
            self.focused,
            self.items.len(),
            |idx| ListItem {
                primary: self.items[idx].primary,
                secondary: self.items[idx].secondary,
            },
            selected_index,
            scroll,
        )
    }

    /// Builds row data lazily for the visible viewport, preserving normal list navigation.
    #[allow(clippy::too_many_arguments)]
    pub fn show_scrolled_with<'row>(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        count: usize,
        item: impl FnMut(usize) -> ListItem<'row>,
        selected_index: &mut usize,
        scroll: &mut ListScrollState,
    ) -> ListResponse {
        draw_scrolling_list(
            canvas,
            text,
            input,
            theme,
            self.rect,
            self.row_height,
            self.focused,
            count,
            item,
            selected_index,
            scroll,
        )
    }

    /// Handles navigation/click events, draws visible rows, and returns selection/activation info.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        selected_index: &mut usize,
        scroll_offset: &mut usize,
    ) -> ListResponse {
        RectWidget::bordered(self.rect, theme.bg_panel, theme.border).draw(canvas, theme);

        let mut response = ListResponse::default();
        if self.items.is_empty() {
            *selected_index = 0;
            *scroll_offset = 0;
            return response;
        }

        let inner_full = self.rect.inset(2.0);
        let row_h = self.row_height.max(16.0);
        let visible_rows = ((inner_full.h / row_h).floor() as usize).max(1);
        let count = self.items.len();
        let has_scrollbar = count > visible_rows && inner_full.w > 24.0;
        let sb_w = 8.0;
        let inner = if has_scrollbar {
            UiRect::new(
                inner_full.x,
                inner_full.y,
                (inner_full.w - sb_w - 2.0).max(1.0),
                inner_full.h,
            )
        } else {
            inner_full
        };

        if *selected_index >= count {
            *selected_index = count - 1;
        }
        let max_scroll = count.saturating_sub(visible_rows);
        if *scroll_offset > max_scroll {
            *scroll_offset = max_scroll;
        }

        if self.rect.contains(input.pointer_pos.0, input.pointer_pos.1)
            && input.scroll_delta_y != 0.0
        {
            if input.scroll_delta_y > 0.0 {
                *scroll_offset = (*scroll_offset + 1).min(max_scroll);
            } else {
                *scroll_offset = scroll_offset.saturating_sub(1);
            }
        }

        if self.focused {
            if input.key_up && *selected_index > 0 {
                *selected_index -= 1;
                response.selection_changed = true;
            }
            if input.key_down && *selected_index + 1 < count {
                *selected_index += 1;
                response.selection_changed = true;
            }
            if *selected_index < *scroll_offset {
                *scroll_offset = *selected_index;
            } else if *selected_index >= *scroll_offset + visible_rows {
                *scroll_offset = *selected_index + 1 - visible_rows;
            }
            if input.key_enter {
                response.activated_index = Some(*selected_index);
            }
        }

        let end = (*scroll_offset + visible_rows).min(count);
        for (vis_idx, idx) in (*scroll_offset..end).enumerate() {
            let row_rect = UiRect::new(
                inner.x,
                inner.y + vis_idx as f32 * row_h,
                inner.w,
                row_h.min(inner.y + inner.h - (inner.y + vis_idx as f32 * row_h)),
            );
            let hovered = row_rect.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered && input.pointer_just_released {
                if *selected_index != idx {
                    *selected_index = idx;
                    response.selection_changed = true;
                }
                response.activated_index = Some(idx);
            }

            let is_selected = idx == *selected_index;
            if is_selected {
                canvas.fill_rect(row_rect, theme.accent);
            } else if hovered {
                canvas.fill_rect(row_rect, theme.bg_hover);
            }

            let item = &self.items[idx];
            let text_pad = UiRect::new(
                row_rect.x + 8.0,
                row_rect.y + 1.0,
                (row_rect.w - 16.0).max(0.0),
                (row_rect.h - 2.0).max(0.0),
            );
            let prim_color = if is_selected {
                theme.text_on_accent
            } else {
                theme.text_primary
            };
            if let Some(sec) = item.secondary {
                let (left_r, right_r) = text_pad.split_left((text_pad.w * 0.65).max(40.0));
                canvas.draw_text_aligned(
                    text,
                    item.primary,
                    left_r,
                    prim_color,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
                let sec_color = if is_selected {
                    theme.text_on_accent
                } else {
                    theme.text_secondary
                };
                canvas.draw_text_aligned(
                    text,
                    sec,
                    right_r,
                    sec_color,
                    (theme.font_size - 1.5).max(10.0),
                    theme.line_height,
                    TextAlign::Right,
                );
            } else {
                canvas.draw_text_aligned(
                    text,
                    item.primary,
                    text_pad,
                    prim_color,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
            }
        }

        if has_scrollbar {
            let sb_rect = UiRect::new(inner.x + inner.w + 2.0, inner_full.y, sb_w, inner_full.h);
            let mut sb_drag = false;
            (ScrollbarWidget {
                rect: sb_rect,
                total_items: count,
                visible_items: visible_rows,
            })
            .show(canvas, input, theme, scroll_offset, &mut sb_drag);
        }

        response
    }
}

/// Layout orientation for [`SeparatorWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Orientation {
    #[default]
    Horizontal,
    Vertical,
}

/// Thin 1px visual divider (`Separator`).
#[derive(Copy, Clone, Debug)]
pub struct SeparatorWidget {
    pub rect: UiRect,
    pub orientation: Orientation,
}

impl SeparatorWidget {
    /// Creates a horizontal separator across `rect`.
    #[must_use]
    pub const fn horizontal(rect: UiRect) -> Self {
        Self {
            rect,
            orientation: Orientation::Horizontal,
        }
    }

    /// Creates a vertical separator inside `rect`.
    #[must_use]
    pub const fn vertical(rect: UiRect) -> Self {
        Self {
            rect,
            orientation: Orientation::Vertical,
        }
    }

    /// Draws the 1px separator centered inside `self.rect`.
    pub fn draw(&self, canvas: &mut SurfaceCanvas, theme: &Theme) {
        match self.orientation {
            Orientation::Horizontal => {
                let y = (self.rect.y + self.rect.h * 0.5).floor();
                canvas.fill_rect(
                    UiRect::new(self.rect.x, y, self.rect.w, 1.0),
                    theme.separator,
                );
            }
            Orientation::Vertical => {
                let x = (self.rect.x + self.rect.w * 0.5).floor();
                canvas.fill_rect(
                    UiRect::new(x, self.rect.y, 1.0, self.rect.h),
                    theme.separator,
                );
            }
        }
    }
}

/// Interaction output produced by [`CheckboxWidget`], [`RadioWidget`], and [`ToggleSwitchWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct ToggleResponse {
    pub hovered: bool,
    pub toggled: bool,
}

/// Flat LXQt-style checkbox (`Checkbox`).
#[derive(Copy, Clone, Debug)]
pub struct CheckboxWidget<'a> {
    pub rect: UiRect,
    pub label: &'a str,
    pub focused: bool,
    pub disabled: bool,
}

impl<'a> CheckboxWidget<'a> {
    /// Creates an enabled checkbox widget.
    #[must_use]
    pub const fn new(rect: UiRect, label: &'a str) -> Self {
        Self {
            rect,
            label,
            focused: false,
            disabled: false,
        }
    }

    /// Evaluates pointer/keyboard input, toggles `checked` when activated, and renders.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        checked: &mut bool,
    ) -> ToggleResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let key_act = !self.disabled && self.focused && (input.key_enter || input.key_space);
        let toggled = (hovered && input.pointer_just_released) || key_act;
        if toggled {
            *checked = !*checked;
        }

        let box_sz = 16.0_f32.min(self.rect.h.max(12.0));
        let box_y = self.rect.y + ((self.rect.h - box_sz) * 0.5).max(0.0);
        let box_r = UiRect::new(self.rect.x, box_y, box_sz, box_sz);

        let fill = if self.disabled {
            theme.bg_panel
        } else if *checked {
            theme.accent
        } else if hovered {
            theme.bg_hover
        } else {
            theme.bg_panel
        };
        let border = if self.focused && !self.disabled {
            theme.border_focus
        } else if *checked && !self.disabled {
            theme.accent
        } else {
            theme.border
        };
        RectWidget::rounded_bordered(box_r, fill, border, (theme.border_radius * 0.6).min(3.0))
            .draw(canvas, theme);

        if *checked {
            let x0 = box_r.x + box_sz * 0.22;
            let y0 = box_r.y + box_sz * 0.52;
            let x1 = box_r.x + box_sz * 0.42;
            let y1 = box_r.y + box_sz * 0.74;
            let x2 = box_r.x + box_sz * 0.78;
            let y2 = box_r.y + box_sz * 0.28;
            let fg = if self.disabled {
                theme.text_secondary
            } else {
                theme.text_on_accent
            };
            canvas.draw_line(x0, y0, x1, y1, 2.0, fg);
            canvas.draw_line(x1, y1, x2, y2, 2.0, fg);
        }

        if !self.label.is_empty() {
            let label_r = UiRect::new(
                self.rect.x + box_sz + 8.0,
                self.rect.y,
                (self.rect.w - box_sz - 8.0).max(0.0),
                self.rect.h,
            );
            let fg = if self.disabled {
                theme.text_secondary
            } else {
                theme.text_primary
            };
            canvas.draw_text_aligned(
                text,
                self.label,
                label_r,
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }

        ToggleResponse { hovered, toggled }
    }
}

/// Flat LXQt-style radio button (`Radio`).
#[derive(Copy, Clone, Debug)]
pub struct RadioWidget<'a> {
    pub rect: UiRect,
    pub label: &'a str,
    pub selected: bool,
    pub focused: bool,
    pub disabled: bool,
}

impl<'a> RadioWidget<'a> {
    /// Creates an enabled radio button.
    #[must_use]
    pub const fn new(rect: UiRect, label: &'a str, selected: bool) -> Self {
        Self {
            rect,
            label,
            selected,
            focused: false,
            disabled: false,
        }
    }

    /// Evaluates pointer/keyboard input and renders the radio indicator + label.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) -> ToggleResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let key_act = !self.disabled && self.focused && (input.key_enter || input.key_space);
        let toggled = (hovered && input.pointer_just_released) || key_act;

        let radius = 8.0_f32.min((self.rect.h * 0.5).max(6.0));
        let cx = self.rect.x + radius;
        let cy = self.rect.y + self.rect.h * 0.5;
        let bg = if self.disabled {
            theme.bg_panel
        } else if hovered {
            theme.bg_hover
        } else {
            theme.bg_panel
        };
        let border = if self.focused && !self.disabled {
            theme.border_focus
        } else if self.selected && !self.disabled {
            theme.accent
        } else {
            theme.border
        };
        canvas.fill_circle(cx, cy, radius, bg);
        canvas.stroke_circle(cx, cy, radius, 1.5, border);
        if self.selected {
            let dot = if self.disabled {
                theme.text_secondary
            } else {
                theme.accent
            };
            canvas.fill_circle(cx, cy, (radius * 0.5).max(3.0), dot);
        }

        if !self.label.is_empty() {
            let label_r = UiRect::new(
                self.rect.x + radius * 2.0 + 8.0,
                self.rect.y,
                (self.rect.w - radius * 2.0 - 8.0).max(0.0),
                self.rect.h,
            );
            let fg = if self.disabled {
                theme.text_secondary
            } else {
                theme.text_primary
            };
            canvas.draw_text_aligned(
                text,
                self.label,
                label_r,
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }

        ToggleResponse { hovered, toggled }
    }
}

/// Modern flat toggle switch (`Toggle`).
#[derive(Copy, Clone, Debug)]
pub struct ToggleSwitchWidget<'a> {
    pub rect: UiRect,
    pub label: &'a str,
    pub focused: bool,
    pub disabled: bool,
}

impl<'a> ToggleSwitchWidget<'a> {
    /// Creates an enabled toggle switch.
    #[must_use]
    pub const fn new(rect: UiRect, label: &'a str) -> Self {
        Self {
            rect,
            label,
            focused: false,
            disabled: false,
        }
    }

    /// Evaluates pointer/keyboard input, flips `checked` on activation, and renders.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        checked: &mut bool,
    ) -> ToggleResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let key_act = !self.disabled && self.focused && (input.key_enter || input.key_space);
        let toggled = (hovered && input.pointer_just_released) || key_act;
        if toggled {
            *checked = !*checked;
        }

        let track_w = 34.0;
        let track_h = 18.0_f32.min(self.rect.h.max(14.0));
        let track_x = self.rect.x;
        let track_y = self.rect.y + ((self.rect.h - track_h) * 0.5).max(0.0);
        let track_r = UiRect::new(track_x, track_y, track_w, track_h);

        let track_fill = if self.disabled {
            theme.bg_panel
        } else if *checked {
            theme.accent
        } else if hovered {
            theme.bg_hover
        } else {
            theme.bg_widget
        };
        let border = if self.focused && !self.disabled {
            theme.border_focus
        } else {
            theme.border
        };
        RectWidget::rounded_bordered(track_r, track_fill, border, track_h * 0.5)
            .draw(canvas, theme);

        let knob_r = (track_h - 6.0) * 0.5;
        let knob_cx = if *checked {
            track_x + track_w - knob_r - 3.0
        } else {
            track_x + knob_r + 3.0
        };
        let knob_cy = track_y + track_h * 0.5;
        let knob_color = if *checked && !self.disabled {
            theme.text_on_accent
        } else {
            theme.text_primary
        };
        canvas.fill_circle(knob_cx, knob_cy, knob_r.max(4.0), knob_color);

        if !self.label.is_empty() {
            let label_r = UiRect::new(
                track_x + track_w + 8.0,
                self.rect.y,
                (self.rect.w - track_w - 8.0).max(0.0),
                self.rect.h,
            );
            let fg = if self.disabled {
                theme.text_secondary
            } else {
                theme.text_primary
            };
            canvas.draw_text_aligned(
                text,
                self.label,
                label_r,
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );
        }

        ToggleResponse { hovered, toggled }
    }
}

/// Interaction output produced by [`SliderWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct SliderResponse {
    pub hovered: bool,
    pub changed: bool,
    pub dragging: bool,
}

/// Horizontal range slider (`Slider`) with pointer drag and keyboard stepping.
#[derive(Copy, Clone, Debug)]
pub struct SliderWidget {
    pub rect: UiRect,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub focused: bool,
    pub disabled: bool,
}

impl SliderWidget {
    /// Creates an enabled slider over `[min, max]`.
    #[must_use]
    pub const fn new(rect: UiRect, min: f32, max: f32) -> Self {
        Self {
            rect,
            min,
            max,
            step: 0.0,
            focused: false,
            disabled: false,
        }
    }

    /// Updates `value` from pointer press/drag or Left/Right keys and renders the slider.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        theme: &Theme,
        value: &mut f32,
        dragging: &mut bool,
    ) -> SliderResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        if self.disabled {
            *dragging = false;
        } else {
            if hovered && input.pointer_just_pressed {
                *dragging = true;
            }
            if !input.pointer_pressed {
                *dragging = false;
            }
        }

        let span = (self.max - self.min).max(f32::EPSILON);
        let mut changed = false;
        let pad_x = 7.0;
        let track_w = (self.rect.w - pad_x * 2.0).max(1.0);
        let track_x = self.rect.x + pad_x;

        if *dragging && !self.disabled {
            let t = ((input.pointer_pos.0 - track_x) / track_w).clamp(0.0, 1.0);
            let mut next = self.min + t * span;
            if self.step > 0.0 {
                next = (next / self.step).round() * self.step;
            }
            next = next.clamp(self.min, self.max);
            if (next - *value).abs() > 1e-4 {
                *value = next;
                changed = true;
            }
        } else if self.focused && !self.disabled {
            let delta = if self.step > 0.0 {
                self.step
            } else {
                span * 0.05
            };
            if input.key_left {
                let next = (*value - delta).clamp(self.min, self.max);
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
            if input.key_right {
                let next = (*value + delta).clamp(self.min, self.max);
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
        }

        let norm = ((*value - self.min) / span).clamp(0.0, 1.0);
        let track_h = 6.0;
        let track_y = self.rect.y + (self.rect.h - track_h) * 0.5;
        let track_r = UiRect::new(track_x, track_y, track_w, track_h);
        RectWidget::bordered(track_r, theme.bg_panel, theme.border).draw(canvas, theme);

        let fill_w = (track_w * norm).max(0.0);
        if fill_w > 0.0 {
            let fill_color = if self.disabled {
                theme.text_secondary
            } else {
                theme.accent
            };
            canvas.fill_rect(UiRect::new(track_x, track_y, fill_w, track_h), fill_color);
        }

        let thumb_cx = track_x + fill_w;
        let thumb_cy = self.rect.y + self.rect.h * 0.5;
        let thumb_r = 7.0;
        let thumb_fill = if self.disabled {
            theme.bg_panel
        } else if *dragging || hovered {
            theme.accent
        } else {
            theme.bg_widget
        };
        let thumb_border = if self.focused && !self.disabled {
            theme.border_focus
        } else {
            theme.border
        };
        canvas.fill_circle(thumb_cx, thumb_cy, thumb_r, thumb_fill);
        canvas.stroke_circle(thumb_cx, thumb_cy, thumb_r, 1.5, thumb_border);

        SliderResponse {
            hovered,
            changed,
            dragging: *dragging,
        }
    }
}

/// Interaction output produced by [`ScrollbarWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct ScrollbarResponse {
    pub hovered: bool,
    pub changed: bool,
}

/// Visible vertical scrollbar (`Scrollbar`) with proportional thumb and click/drag support.
#[derive(Copy, Clone, Debug)]
pub struct ScrollbarWidget {
    pub rect: UiRect,
    pub total_items: usize,
    pub visible_items: usize,
}

impl ScrollbarWidget {
    /// Draws the scrollbar and updates `offset` when clicked or dragged.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        theme: &Theme,
        offset: &mut usize,
        dragging: &mut bool,
    ) -> ScrollbarResponse {
        canvas.fill_rect(self.rect, theme.scrollbar_track);

        if self.total_items <= self.visible_items || self.visible_items == 0 || self.rect.h <= 4.0 {
            *dragging = false;
            return ScrollbarResponse::default();
        }

        let max_offset = self.total_items - self.visible_items;
        let ratio = (self.visible_items as f32 / self.total_items as f32).clamp(0.1, 1.0);
        let thumb_h = (self.rect.h * ratio).max(16.0).min(self.rect.h);
        let travel = (self.rect.h - thumb_h).max(1.0);
        let cur_norm = (*offset).min(max_offset) as f32 / max_offset as f32;
        let thumb_y = self.rect.y + travel * cur_norm;
        let thumb_r = UiRect::new(
            self.rect.x + 1.0,
            thumb_y,
            (self.rect.w - 2.0).max(2.0),
            thumb_h,
        );

        let hovered = self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        if hovered && input.pointer_just_pressed {
            *dragging = true;
        }
        if !input.pointer_pressed {
            *dragging = false;
        }

        let mut changed = false;
        if (*dragging || (hovered && input.pointer_just_released)) && travel > 0.0 {
            let rel =
                ((input.pointer_pos.1 - self.rect.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
            let next = (rel * max_offset as f32).round() as usize;
            if next != *offset {
                *offset = next;
                changed = true;
            }
        }

        let thumb_color = if hovered || *dragging {
            theme.scrollbar_thumb_hover
        } else {
            theme.scrollbar_thumb
        };
        canvas.fill_rect(thumb_r, thumb_color);

        ScrollbarResponse { hovered, changed }
    }
}

/// Interaction output produced by [`TabBarWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct TabBarResponse {
    pub changed: bool,
    pub hovered_tab: Option<usize>,
}

/// Unified horizontal LXQt-style tab bar (`TabBar`).
#[derive(Copy, Clone, Debug)]
pub struct TabBarWidget<'a> {
    pub rect: UiRect,
    pub tabs: &'a [&'a str],
    pub focused: bool,
}

impl<'a> TabBarWidget<'a> {
    /// Creates a tab bar over `tabs`.
    #[must_use]
    pub const fn new(rect: UiRect, tabs: &'a [&'a str]) -> Self {
        Self {
            rect,
            tabs,
            focused: false,
        }
    }

    /// Renders tabs, handles click / Left-Right navigation, and updates `active_tab`.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        active_tab: &mut usize,
    ) -> TabBarResponse {
        let mut response = TabBarResponse::default();
        if self.tabs.is_empty() {
            *active_tab = 0;
            return response;
        }
        if *active_tab >= self.tabs.len() {
            *active_tab = self.tabs.len() - 1;
        }

        if self.focused {
            if input.key_left && *active_tab > 0 {
                *active_tab -= 1;
                response.changed = true;
            }
            if input.key_right && *active_tab + 1 < self.tabs.len() {
                *active_tab += 1;
                response.changed = true;
            }
        }

        canvas.fill_rect(self.rect, theme.bg_panel);
        canvas.fill_rect(
            UiRect::new(
                self.rect.x,
                self.rect.y + self.rect.h - 1.0,
                self.rect.w,
                1.0,
            ),
            theme.border,
        );

        let gap = 4.0;
        let count = self.tabs.len() as f32;
        let tab_w = ((self.rect.w - gap * (count - 1.0)) / count).max(40.0);
        for (idx, &label) in self.tabs.iter().enumerate() {
            let tx = self.rect.x + idx as f32 * (tab_w + gap);
            let tab_r = UiRect::new(
                tx,
                self.rect.y,
                tab_w.min(self.rect.x + self.rect.w - tx),
                self.rect.h,
            );
            let hovered = tab_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered {
                response.hovered_tab = Some(idx);
                if input.pointer_just_released && *active_tab != idx {
                    *active_tab = idx;
                    response.changed = true;
                }
            }

            let is_active = idx == *active_tab;
            let fill = if is_active {
                theme.bg_window
            } else if hovered {
                theme.bg_hover
            } else {
                theme.bg_widget
            };
            let border = if is_active && self.focused {
                theme.border_focus
            } else {
                theme.border
            };
            RectWidget::bordered(tab_r, fill, border).draw(canvas, theme);
            if is_active {
                canvas.fill_rect(UiRect::new(tab_r.x, tab_r.y, tab_r.w, 2.0), theme.accent);
                canvas.fill_rect(
                    UiRect::new(
                        tab_r.x + 1.0,
                        tab_r.y + tab_r.h - 1.0,
                        (tab_r.w - 2.0).max(0.0),
                        1.0,
                    ),
                    theme.bg_window,
                );
            }
            let fg = if is_active {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            canvas.draw_text_aligned(
                text,
                label,
                tab_r.inset(4.0),
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Center,
            );
        }

        response
    }
}

/// Floating hover tooltip (`Tooltip`) clamped inside `surface_size`.
#[derive(Copy, Clone, Debug)]
pub struct TooltipWidget<'a> {
    pub anchor_rect: UiRect,
    pub text: &'a str,
    pub surface_size: (f32, f32),
}

impl<'a> TooltipWidget<'a> {
    /// Creates a tooltip anchored near `anchor_rect`.
    #[must_use]
    pub const fn new(anchor_rect: UiRect, text: &'a str, surface_size: (f32, f32)) -> Self {
        Self {
            anchor_rect,
            text,
            surface_size,
        }
    }

    /// Renders the tooltip box above or below `anchor_rect` within `surface_size`.
    pub fn draw(&self, canvas: &mut SurfaceCanvas, text_engine: &mut TextEngine, theme: &Theme) {
        if self.text.is_empty() {
            return;
        }
        let est_w = (self.text.chars().count() as f32 * (theme.font_size * 0.56) + 16.0)
            .clamp(48.0, (self.surface_size.0 - 8.0).max(48.0));
        let h = (theme.line_height + 6.0).max(24.0);
        let mut x = self.anchor_rect.x;
        if x + est_w > self.surface_size.0 - 4.0 {
            x = (self.surface_size.0 - est_w - 4.0).max(4.0);
        }
        let mut y = self.anchor_rect.y + self.anchor_rect.h + 4.0;
        if y + h > self.surface_size.1 - 4.0 {
            y = (self.anchor_rect.y - h - 4.0).max(4.0);
        }
        let r = UiRect::new(x, y, est_w, h);
        RectWidget::rounded_bordered(r, theme.bg_tooltip, theme.border, theme.border_radius)
            .draw(canvas, theme);
        canvas.draw_text_aligned(
            text_engine,
            self.text,
            r.inset(4.0),
            theme.text_tooltip,
            (theme.font_size - 1.0).max(10.0),
            theme.line_height,
            TextAlign::Center,
        );
    }
}

/// Draws a Windows 11 Fluent popup/flyout surface with soft multi-ring drop shadow,
/// backdrop material blur (when available), and a 1 px rounded border.
pub fn draw_fluent_popup_surface_with_colors(
    canvas: &mut SurfaceCanvas,
    rect: UiRect,
    is_dark: bool,
    bg: ColorRgba,
    border: ColorRgba,
) {
    let shadow1 = ColorRgba::rgba(0, 0, 0, if is_dark { 72 } else { 28 });
    let shadow2 = ColorRgba::rgba(0, 0, 0, if is_dark { 38 } else { 14 });
    canvas.fill_rounded_rect(
        UiRect::new(rect.x - 1.0, rect.y + 3.0, rect.w + 2.0, rect.h + 5.0),
        10.0,
        shadow2,
    );
    canvas.fill_rounded_rect(
        UiRect::new(rect.x, rect.y + 2.0, rect.w, rect.h + 2.0),
        9.0,
        shadow1,
    );
    canvas.draw_material_surface(rect, bg, 8.0);
    canvas.draw_rounded_box_sdf(rect, 8.0, None, 1.0, Some(border));
}

/// Draws a Windows 11 Fluent popup/flyout surface using colors derived from `theme`.
pub fn draw_fluent_popup_surface(canvas: &mut SurfaceCanvas, rect: UiRect, theme: &Theme) {
    let shift = |c: ColorRgba, delta: i16| -> ColorRgba {
        let clamp = |v: u8| -> u8 { (i16::from(v) + delta).clamp(0, 255) as u8 };
        ColorRgba::rgba(clamp(c.r), clamp(c.g), clamp(c.b), c.a)
    };
    let (bg, border) = if theme.is_dark {
        (shift(theme.bg_widget, 4), shift(theme.border, 8))
    } else {
        (
            ColorRgba::rgb(0xFC, 0xFC, 0xFD),
            ColorRgba::rgb(0xD8, 0xDD, 0xE3),
        )
    };
    draw_fluent_popup_surface_with_colors(canvas, rect, theme.is_dark, bg, border);
}

/// Palette colors needed to render a Fluent menu row.
#[derive(Copy, Clone, Debug)]
pub struct FluentMenuColors {
    pub is_dark: bool,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub text_disabled: ColorRgba,
    pub accent: ColorRgba,
}

impl FluentMenuColors {
    /// Derives [`FluentMenuColors`] from a [`Theme`].
    #[must_use]
    pub const fn from_theme(theme: &Theme) -> Self {
        Self {
            is_dark: theme.is_dark,
            text_primary: theme.text_primary,
            text_secondary: theme.text_secondary,
            text_disabled: theme.text_secondary,
            accent: theme.accent,
        }
    }
}

/// Parameters for rendering a single Fluent menu row via [`draw_fluent_menu_row`].
#[derive(Copy, Clone, Debug)]
pub struct FluentMenuRow<'a> {
    pub label: &'a str,
    pub icon: Option<FluentIcon>,
    pub icon_tint: Option<ColorRgba>,
    pub hint: Option<&'a str>,
    pub has_submenu: bool,
    pub marker_column: bool,
    pub icon_column: bool,
    pub radio: bool,
    pub checked: bool,
    pub enabled: bool,
    pub hovered: bool,
    pub compact: bool,
    pub label_size: f32,
    pub line_height: f32,
}

/// Renders one Fluent menu row (hover pill, radio/check marker, icon, label, submenu chevron/hint).
pub fn draw_fluent_menu_row(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    rect: UiRect,
    row: FluentMenuRow<'_>,
    colors: FluentMenuColors,
) {
    if row.enabled && row.hovered {
        let radius = if row.compact { 2.0 } else { 4.0 };
        let hover_bg = if colors.is_dark {
            ColorRgba::rgba(255, 255, 255, 20)
        } else {
            ColorRgba::rgba(0, 0, 0, 14)
        };
        canvas.fill_rounded_rect(rect, radius, hover_bg);
    }

    let fg = if row.enabled {
        colors.text_primary
    } else {
        colors.text_disabled
    };

    if row.marker_column && (row.radio || row.checked) {
        let marker_r = UiRect::new(rect.x + 8.0, rect.y + (rect.h - 14.0) * 0.5, 14.0, 14.0);
        let (marker_icon, marker_fg) = if row.radio {
            (FluentIcon::RadioDot, colors.accent)
        } else {
            (FluentIcon::Checkmark, fg)
        };
        draw_fluent_icon(canvas, marker_icon, marker_r, marker_fg, colors.accent);
    }

    if let Some(ic) = row.icon {
        let icon_x = rect.x + if row.marker_column { 26.0 } else { 9.0 };
        let icon_r = UiRect::new(icon_x, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0);
        let tint = if row.enabled {
            row.icon_tint.unwrap_or(fg)
        } else {
            fg
        };
        draw_fluent_icon(canvas, ic, icon_r, tint, colors.accent);
    }

    let text_offset = match (row.marker_column, row.icon_column) {
        (true, true) => 48.0,
        (true, false) => 28.0,
        (false, true) => 34.0,
        (false, false) => 10.0,
    };
    let hint_size = if row.compact { 10.0 } else { 10.5 };
    let hint_width = row.hint.map_or(0.0, |h| {
        (h.chars().count() as f32 * 6.4 + 12.0).clamp(40.0, 128.0)
    });
    let right_reserve = if row.has_submenu {
        24.0
    } else if row.hint.is_some() {
        hint_width + 12.0
    } else {
        10.0
    };
    let text_r = UiRect::new(
        rect.x + text_offset,
        rect.y,
        (rect.w - text_offset - right_reserve).max(0.0),
        rect.h,
    );
    canvas.draw_text_aligned(
        text,
        row.label,
        text_r,
        fg,
        row.label_size,
        row.line_height,
        TextAlign::Left,
    );

    if row.has_submenu {
        let chev_r = UiRect::new(
            rect.right() - 20.0,
            rect.y + (rect.h - 12.0) * 0.5,
            12.0,
            12.0,
        );
        draw_fluent_icon(
            canvas,
            FluentIcon::ChevronRight,
            chev_r,
            colors.text_secondary,
            colors.accent,
        );
    } else if let Some(hint) = row.hint {
        let hint_r = UiRect::new(rect.right() - hint_width - 10.0, rect.y, hint_width, rect.h);
        canvas.draw_text_aligned(
            text,
            hint,
            hint_r,
            colors.text_secondary,
            hint_size,
            15.0,
            TextAlign::Right,
        );
    }
}

/// Borrowed item descriptor for [`PopupMenuWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ContextMenuItem<'a> {
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub fluent_icon: Option<FluentIcon>,
    pub icon_tint: Option<ColorRgba>,
    pub hint: Option<&'a str>,
    pub has_submenu: bool,
    pub radio: bool,
    pub enabled: bool,
    pub is_separator: bool,
    pub checked: Option<bool>,
}

impl<'a> ContextMenuItem<'a> {
    /// Standard enabled menu item.
    #[must_use]
    pub const fn item(label: &'a str) -> Self {
        Self {
            label,
            icon: None,
            fluent_icon: None,
            icon_tint: None,
            hint: None,
            has_submenu: false,
            radio: false,
            enabled: true,
            is_separator: false,
            checked: None,
        }
    }

    /// Horizontal separator row.
    #[must_use]
    pub const fn separator() -> Self {
        Self {
            label: "",
            icon: None,
            fluent_icon: None,
            icon_tint: None,
            hint: None,
            has_submenu: false,
            radio: false,
            enabled: false,
            is_separator: true,
            checked: None,
        }
    }

    #[must_use]
    pub const fn with_icon(mut self, icon: FluentIcon) -> Self {
        self.fluent_icon = Some(icon);
        self
    }

    #[must_use]
    pub const fn with_icon_tint(mut self, tint: ColorRgba) -> Self {
        self.icon_tint = Some(tint);
        self
    }

    #[must_use]
    pub const fn with_submenu(mut self) -> Self {
        self.has_submenu = true;
        self
    }

    #[must_use]
    pub const fn with_hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    #[must_use]
    pub const fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    #[must_use]
    pub const fn with_radio(mut self, selected: bool) -> Self {
        self.radio = true;
        self.checked = Some(selected);
        self
    }

    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Interaction output produced by [`PopupMenuWidget::show`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PopupMenuResponse {
    pub hovered_index: Option<usize>,
    pub activated_index: Option<usize>,
}

/// Reusable Fluent-style popup menu widget for `xdg_popup` surfaces.
#[derive(Copy, Clone, Debug)]
pub struct PopupMenuWidget<'a> {
    pub rect: UiRect,
    pub items: &'a [ContextMenuItem<'a>],
    pub row_height: f32,
    pub active_index: Option<usize>,
}

impl<'a> PopupMenuWidget<'a> {
    /// Creates a popup menu filling `rect`.
    #[must_use]
    pub const fn new(rect: UiRect, items: &'a [ContextMenuItem<'a>]) -> Self {
        Self {
            rect,
            items,
            row_height: 28.0,
            active_index: None,
        }
    }

    /// Marks `active` as highlighted (e.g. parent row of an open cascading submenu).
    #[must_use]
    pub const fn with_active(mut self, active: Option<usize>) -> Self {
        self.active_index = active;
        self
    }

    /// Computes total height needed for `items`.
    #[must_use]
    pub fn preferred_height(items: &[ContextMenuItem<'_>], row_height: f32) -> f32 {
        let mut h = 22.0;
        for item in items {
            h += if item.is_separator { 8.0 } else { row_height };
        }
        h.max(34.0)
    }

    /// Renders the popup menu and returns any clicked/activated item index.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) -> PopupMenuResponse {
        let card_r = if self.rect.w > 40.0 && self.rect.h > 40.0 {
            self.rect.inset(5.0)
        } else {
            self.rect
        };
        draw_fluent_popup_surface(canvas, card_r, theme);
        let mut response = PopupMenuResponse::default();
        let inner = card_r.inset(6.0);
        let has_marker_col = self
            .items
            .iter()
            .any(|item| item.radio || item.checked.is_some());
        let has_icon_col = self.items.iter().any(|item| item.fluent_icon.is_some());
        let colors = FluentMenuColors::from_theme(theme);
        let mut y = inner.y;

        for (idx, item) in self.items.iter().enumerate() {
            if item.is_separator {
                canvas.fill_rect(
                    UiRect::new(inner.x + 6.0, y + 4.0, (inner.w - 12.0).max(0.0), 1.0),
                    theme.separator,
                );
                y += 8.0;
                continue;
            }
            if y >= inner.y + inner.h {
                break;
            }
            let h = self.row_height.min(inner.y + inner.h - y);
            let row_r = UiRect::new(inner.x, y, inner.w, h);
            let hovered = item.enabled && row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered {
                response.hovered_index = Some(idx);
                if input.pointer_just_released {
                    response.activated_index = Some(idx);
                }
            }
            let label_size = if !item.enabled {
                (theme.font_size - 1.0).max(10.0)
            } else {
                theme.font_size
            };
            draw_fluent_menu_row(
                canvas,
                text,
                row_r,
                FluentMenuRow {
                    label: item.label,
                    icon: item.fluent_icon,
                    icon_tint: item.icon_tint,
                    hint: item.hint,
                    has_submenu: item.has_submenu,
                    marker_column: has_marker_col,
                    icon_column: has_icon_col,
                    radio: item.radio,
                    checked: item.checked == Some(true),
                    enabled: item.enabled,
                    hovered: hovered || self.active_index == Some(idx),
                    compact: false,
                    label_size,
                    line_height: theme.line_height,
                },
                colors,
            );
            y += self.row_height;
        }

        response
    }
}

/// Interaction output produced by [`DropdownWidget`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct DropdownResponse {
    pub hovered: bool,
    pub changed: bool,
}

/// Flat LXQt-style dropdown / combo box (`Dropdown`) with zero heap allocations.
#[derive(Copy, Clone, Debug)]
pub struct DropdownWidget<'a> {
    pub rect: UiRect,
    pub options: &'a [&'a str],
    pub focused: bool,
    pub disabled: bool,
    pub row_height: f32,
}

impl<'a> DropdownWidget<'a> {
    /// Creates an enabled dropdown widget.
    #[must_use]
    pub const fn new(rect: UiRect, options: &'a [&'a str]) -> Self {
        Self {
            rect,
            options,
            focused: false,
            disabled: false,
            row_height: 26.0,
        }
    }

    /// Computes the popup rectangle for the dropdown list.
    #[must_use]
    pub fn popup_rect(&self, canvas_height: f32) -> UiRect {
        let count = self.options.len().max(1) as f32;
        let pop_h = (count * self.row_height + 4.0).min(240.0);
        let below_y = self.rect.y + self.rect.h + 2.0;
        let y = if below_y + pop_h > canvas_height && self.rect.y - pop_h - 2.0 >= 0.0 {
            self.rect.y - pop_h - 2.0
        } else {
            below_y
        };
        UiRect::new(self.rect.x, y, self.rect.w, pop_h)
    }

    /// Renders the closed/header button and toggles `open` when clicked or activated.
    pub fn show(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        selected: usize,
        open: &mut bool,
    ) -> DropdownResponse {
        let hovered =
            !self.disabled && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let key_act = !self.disabled && self.focused && (input.key_enter || input.key_space);
        if (hovered && input.pointer_just_released) || key_act {
            *open = !*open;
        }

        let fill = if self.disabled {
            theme.bg_panel
        } else if *open || hovered {
            theme.bg_hover
        } else {
            theme.bg_panel
        };
        let border = if self.focused || *open {
            theme.border_focus
        } else {
            theme.border
        };
        if !hovered && !self.disabled {
            if let Some((top, bot)) = theme.widget_gradient {
                RectWidget::gradient_bordered(self.rect, top, bot, border, theme.border_radius)
                    .draw(canvas, theme);
            } else {
                RectWidget::rounded_bordered(self.rect, fill, border, theme.border_radius)
                    .draw(canvas, theme);
            }
        } else {
            RectWidget::rounded_bordered(self.rect, fill, border, theme.border_radius)
                .draw(canvas, theme);
        }

        let label = self.options.get(selected).copied().unwrap_or("-");
        let inset_r = self.rect.inset(6.0);
        let (label_r, arrow_r) = inset_r.split_left((inset_r.w - 16.0).max(1.0));
        let fg = if self.disabled {
            theme.text_secondary
        } else {
            theme.text_primary
        };
        canvas.draw_text_aligned(
            text,
            label,
            label_r,
            fg,
            theme.font_size,
            theme.line_height,
            TextAlign::Left,
        );
        canvas.draw_text_aligned(
            text,
            if *open { "▴" } else { "▾" },
            arrow_r,
            theme.text_secondary,
            theme.font_size,
            theme.line_height,
            TextAlign::Center,
        );

        DropdownResponse {
            hovered,
            changed: false,
        }
    }

    /// Renders an overflow popup with the same pixel scrolling and thumb behavior as lists.
    #[allow(clippy::too_many_arguments)]
    pub fn show_popup_scrolled(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        selected: &mut usize,
        open: &mut bool,
        scroll: &mut ListScrollState,
    ) -> DropdownResponse {
        if !*open || self.options.is_empty() {
            return DropdownResponse::default();
        }
        if input.key_escape {
            *open = false;
            return DropdownResponse::default();
        }
        let rect = self.popup_rect(canvas.height() as f32);
        let response = draw_scrolling_list(
            canvas,
            text,
            input,
            theme,
            rect,
            self.row_height,
            true,
            self.options.len(),
            |idx| ListItem {
                primary: self.options[idx],
                secondary: None,
            },
            selected,
            scroll,
        );
        if response.activated_index.is_some()
            || (input.pointer_just_released
                && !rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                && !self.rect.contains(input.pointer_pos.0, input.pointer_pos.1))
        {
            *open = false;
        }
        DropdownResponse {
            hovered: rect.contains(input.pointer_pos.0, input.pointer_pos.1),
            changed: response.selection_changed,
        }
    }

    /// Renders the open popup list on top of other widgets and updates `selected` on click.
    /// Call this at the end of the frame when `*open` is `true`.
    pub fn show_popup(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        selected: &mut usize,
        open: &mut bool,
    ) -> DropdownResponse {
        if !*open || self.options.is_empty() {
            return DropdownResponse::default();
        }
        if input.key_escape {
            *open = false;
            return DropdownResponse::default();
        }

        let pop_r = self.popup_rect(canvas.height() as f32);
        RectWidget::bordered(pop_r, theme.bg_panel, theme.border_focus).draw(canvas, theme);

        let mut changed = false;
        let mut y = pop_r.y + 2.0;
        let max_y = pop_r.y + pop_r.h - 2.0;

        for (idx, opt) in self.options.iter().enumerate() {
            if y + self.row_height > max_y + 1.0 {
                break;
            }
            let row_r = UiRect::new(pop_r.x + 2.0, y, pop_r.w - 4.0, self.row_height);
            let hovered = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let is_sel = idx == *selected;

            if hovered {
                RectWidget::new(row_r, theme.accent).draw(canvas, theme);
            } else if is_sel {
                RectWidget::new(row_r, theme.bg_hover).draw(canvas, theme);
            }

            let fg = if hovered {
                theme.text_on_accent
            } else {
                theme.text_primary
            };
            canvas.draw_text_aligned(
                text,
                opt,
                row_r.inset(6.0),
                fg,
                theme.font_size,
                theme.line_height,
                TextAlign::Left,
            );

            if hovered && input.pointer_just_released {
                if *selected != idx {
                    *selected = idx;
                    changed = true;
                }
                *open = false;
            }
            y += self.row_height;
        }

        if input.pointer_just_released
            && !pop_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            && !self.rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            *open = false;
        }

        DropdownResponse {
            hovered: pop_r.contains(input.pointer_pos.0, input.pointer_pos.1),
            changed,
        }
    }
}

/// Interactive widget descriptor recorded into [`AutoRegistry`] during a frame.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AutoElement<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub rect: UiRect,
    pub enabled: bool,
}

/// Per-frame UI automation registry backed by [`core_arena::CycleArena`] (`&Bump`).
///
/// Tracks interactive widget bounds with zero global heap allocations per frame.
pub struct AutoRegistry<'a> {
    elements: core_arena::ArenaVec<'a, AutoElement<'a>>,
}

impl<'a> AutoRegistry<'a> {
    /// Creates an empty registry inside the current frame's bump arena.
    #[must_use]
    pub fn new_in(bump: &'a Bump) -> Self {
        Self {
            elements: core_arena::ArenaVec::new_in(bump),
        }
    }

    /// Records a drawn interactive widget for inspection or synthetic hit-testing.
    pub fn register(&mut self, id: &'a str, label: &'a str, rect: UiRect, enabled: bool) {
        self.elements.push(AutoElement {
            id,
            label,
            rect,
            enabled,
        });
    }

    /// Returns all registered elements in draw order.
    #[must_use]
    pub fn elements(&self) -> &[AutoElement<'a>] {
        &self.elements
    }

    /// Looks up an element by exact `id`.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&AutoElement<'a>> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// Iterates over elements whose `id` starts with `prefix`.
    pub fn query_prefix<'b>(
        &'b self,
        prefix: &'b str,
    ) -> impl Iterator<Item = &'b AutoElement<'a>> {
        self.elements
            .iter()
            .filter(move |e| e.id.starts_with(prefix))
    }

    /// Returns the topmost enabled element containing `(x, y)` in reverse draw order.
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&AutoElement<'a>> {
        self.elements
            .iter()
            .rev()
            .find(|e| e.enabled && e.rect.contains(x, y))
    }

    /// Returns the center `(x, y)` of the element with `id`, useful for synthetic clicks.
    #[must_use]
    pub fn center_of(&self, id: &str) -> Option<(f32, f32)> {
        let e = self.find(id)?;
        Some((e.rect.x + e.rect.w * 0.5, e.rect.y + e.rect.h * 0.5))
    }
}

#[cfg(test)]
mod pixel_scroll_tests {
    use super::*;

    #[test]
    fn lazy_list_prepares_only_visible_rows_at_every_scroll_position() {
        let rect = UiRect::new(0.0, 0.0, 300.0, 150.0);
        let mut canvas = SurfaceCanvas::new(320, 180).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        for position in [0, 10_000, 19_999] {
            let mut selected = position;
            let mut scroll = ListScrollState::default();
            let mut prepared = 0;
            ListWidget::new(rect, &[]).show_scrolled_with(
                &mut canvas,
                &mut text,
                &InputState::new(),
                &theme,
                20_000,
                |index| {
                    assert!(index < 20_000);
                    prepared += 1;
                    ListItem {
                        primary: "Atajo",
                        secondary: None,
                    }
                },
                &mut selected,
                &mut scroll,
            );
            assert!((1..=7).contains(&prepared));
            assert_eq!(selected, position);
            assert!(scroll.next_frame_in().is_none());
        }
    }

    #[test]
    fn overflow_only_and_fractional_touchpad_motion() {
        let rect = UiRect::new(0.0, 0.0, 220.0, 160.0);
        let mut scroll = ListScrollState::default();
        let mut input = InputState::new();
        assert!(scroll.viewport(rect, 160.0, 40.0, &input).is_none());
        input.pointer_pos = (40.0, 40.0);
        input.scroll_delta_y_precise = 0.025;
        input.scroll_continuous = true;
        assert!(scroll.viewport(rect, 1600.0, 40.0, &input).is_some());
        assert!((scroll.offset() - 0.375).abs() < 0.001);
        assert!(scroll.next_frame_in().is_none());
        input.scroll_delta_y_precise = 1000.0;
        scroll.viewport(rect, 1600.0, 40.0, &input);
        assert_eq!(scroll.offset(), 1440.0);
        scroll.viewport(rect, 80.0, 40.0, &InputState::new());
        assert_eq!(scroll.offset(), 0.0);
    }

    #[test]
    fn thumb_keeps_grab_point_and_continues_outside_track() {
        let rect = UiRect::new(0.0, 0.0, 220.0, 160.0);
        let mut scroll = ListScrollState::default();
        scroll.jump_to(300.0);
        let thumb_top = 3.0 + 124.0 * 300.0 / 1440.0;
        let mut input = InputState::new();
        input.pointer_pos = (210.0, thumb_top + 9.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        scroll.viewport(rect, 1600.0, 40.0, &input);
        assert!((scroll.offset() - 300.0).abs() < 0.001);
        assert!(scroll.grab_offset.is_some());
        input.pointer_just_pressed = false;
        input.pointer_pos = (30.0, thumb_top + 69.0);
        scroll.viewport(rect, 1600.0, 40.0, &input);
        assert!(scroll.offset() > 990.0);
        input.focus_lost = true;
        scroll.viewport(rect, 1600.0, 40.0, &input);
        assert!(scroll.grab_offset.is_none());
    }

    #[test]
    fn wheel_animation_converges_without_overshooting_or_idle_timers() {
        let mut slow = ListScrollState {
            target: 500.0,
            ..ListScrollState::default()
        };
        let mut fast = slow.clone();
        for _ in 0..6 {
            slow.advance_by(1.0 / 30.0);
        }
        for _ in 0..24 {
            fast.advance_by(1.0 / 120.0);
        }
        assert!((slow.offset() - fast.offset()).abs() < 0.01);
        for _ in 0..120 {
            let previous = fast.offset();
            fast.advance_by(1.0 / 60.0);
            assert!(fast.offset() >= previous && fast.offset() <= 500.0);
        }
        assert_eq!(fast.offset(), 500.0);
        assert!(fast.next_frame_in().is_none());
    }

    #[test]
    fn idle_does_not_reveal_selection_and_drag_release_does_not_select_a_row() {
        let mut canvas = SurfaceCanvas::new(240, 200).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let items = [ListItem {
            primary: "Option",
            secondary: None,
        }; 20];
        let list = ListWidget::new(UiRect::new(0.0, 0.0, 220.0, 160.0), &items);
        let mut scroll = ListScrollState::default();
        let mut selected = 0;
        let mut input = InputState::new();
        input.pointer_pos = (40.0, 40.0);
        input.scroll_delta_y_precise = 1.25;
        input.scroll_continuous = true;
        list.show_scrolled(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            &mut selected,
            &mut scroll,
        );
        let offset = scroll.offset();
        assert!(offset > 0.0);
        list.show_scrolled(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &theme,
            &mut selected,
            &mut scroll,
        );
        assert_eq!(scroll.offset(), offset);
        scroll.suppress_release = true;
        input = InputState::new();
        input.pointer_pos = (30.0, 90.0);
        input.pointer_just_released = true;
        let response = list.show_scrolled(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            &mut selected,
            &mut scroll,
        );
        assert_eq!(selected, 0);
        assert_eq!(response.activated_index, None);
    }

    #[test]
    fn overflow_dropdown_can_reach_and_activate_the_final_option() {
        let mut canvas = SurfaceCanvas::new(300, 400).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let options = ["Option"; 30];
        let dropdown = DropdownWidget::new(UiRect::new(10.0, 10.0, 240.0, 28.0), &options);
        let mut scroll = ListScrollState::default();
        let mut selected = 0;
        let mut open = true;
        let popup = dropdown.popup_rect(400.0);
        let mut input = InputState::new();
        input.pointer_pos = (30.0, popup.y + 40.0);
        input.scroll_continuous = true;
        input.scroll_delta_y_precise = 100.0;
        dropdown.show_popup_scrolled(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            &mut selected,
            &mut open,
            &mut scroll,
        );
        assert!(open);
        input = InputState::new();
        input.pointer_pos = (30.0, popup.y + popup.h - 10.0);
        input.pointer_just_released = true;
        let response = dropdown.show_popup_scrolled(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            &mut selected,
            &mut open,
            &mut scroll,
        );
        assert!(response.changed);
        assert_eq!(selected, 29);
        assert!(!open);
    }

    #[test]
    fn auto_registry_in_cycle_arena_supports_lookup_hit_test_and_zero_growth() {
        let mut arena = core_arena::CycleArena::new();
        for _ in 0..5 {
            arena.scope(|bump| {
                let mut reg = AutoRegistry::new_in(bump);
                reg.register(
                    "panel.menu",
                    "Menu",
                    UiRect::new(0.0, 0.0, 80.0, 32.0),
                    true,
                );
                reg.register(
                    "panel.clock",
                    "Clock",
                    UiRect::new(60.0, 0.0, 80.0, 32.0),
                    true,
                );
                reg.register(
                    "panel.disabled",
                    "Disabled",
                    UiRect::new(60.0, 0.0, 80.0, 32.0),
                    false,
                );
                assert_eq!(reg.elements().len(), 3);
                assert_eq!(reg.center_of("panel.menu"), Some((40.0, 16.0)));
                assert_eq!(reg.query_prefix("panel.").count(), 3);
                // Topmost enabled at x=70 is panel.clock (panel.disabled is ignored).
                assert_eq!(reg.hit_test(70.0, 10.0).map(|e| e.id), Some("panel.clock"));
            });
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                let mut reg = AutoRegistry::new_in(bump);
                reg.register(
                    "panel.menu",
                    "Menu",
                    UiRect::new(0.0, 0.0, 80.0, 32.0),
                    true,
                );
                reg.register(
                    "panel.clock",
                    "Clock",
                    UiRect::new(60.0, 0.0, 80.0, 32.0),
                    true,
                );
                assert!(reg.find("panel.menu").is_some());
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }
}
