//! Shared CPU titlebar for native Arena windows; content coordinates stay unchanged.
use std::time::{Duration, Instant};

use crate::{ArenaConfig, ColorRgba, InputState, SurfaceCanvas, TextEngine, Theme, UiRect};
use core_arena::InlineStr;
pub(crate) const HEIGHT: u32 = 36;
const MAXIMIZE_SNAP_HOVER_DELAY: Duration = Duration::from_millis(450);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Close,
    Minimize,
    Maximize,
    Move,
}
pub(crate) struct Caption {
    pub canvas: SurfaceCanvas,
    pub input: InputState,
    pub title: InlineStr<128>,
    pub visible: bool,
    pub maximized: bool,
    pub resizable: bool,
    pressed_action: Option<Action>,
    max_hover_since: Option<Instant>,
    snap_triggered: bool,
}
impl Caption {
    pub fn new(width: u32, title: &str, resizable: bool, cfg: &ArenaConfig) -> Self {
        let mut canvas = SurfaceCanvas::new(width, HEIGHT).expect("caption size");
        canvas.configure_material(cfg);
        Self {
            canvas,
            input: InputState::new(),
            title: InlineStr::from_str_truncate(title),
            visible: true,
            maximized: false,
            resizable,
            pressed_action: None,
            max_hover_since: None,
            snap_triggered: false,
        }
    }
    pub fn height(&self) -> u32 {
        if self.visible {
            HEIGHT
        } else {
            0
        }
    }
    pub fn resize(&mut self, width: u32) {
        self.canvas.resize(width, HEIGHT);
    }
    pub fn resize_edge(&self, x: f64, y: f64, height: u32) -> Option<crate::wayland::ResizeEdge> {
        use crate::wayland::ResizeEdge::*;
        if !self.visible || !self.resizable || self.maximized {
            return None;
        }
        let left = x < 6.0;
        let right = x >= f64::from(self.canvas.width().saturating_sub(6));
        let top = y < 6.0;
        let bottom = y >= f64::from(height.saturating_sub(6));
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(TopLeft),
            (_, true, true, _) => Some(TopRight),
            (true, _, _, true) => Some(BottomLeft),
            (_, true, _, true) => Some(BottomRight),
            (_, _, true, _) => Some(Top),
            (_, _, _, true) => Some(Bottom),
            (true, _, _, _) => Some(Left),
            (_, true, _, _) => Some(Right),
            _ => None,
        }
    }
    pub(crate) fn resize_cursor(edge: crate::wayland::ResizeEdge) -> crate::wayland::CursorIcon {
        use crate::wayland::{CursorIcon, ResizeEdge::*};
        match edge {
            TopLeft => CursorIcon::NwResize,
            TopRight => CursorIcon::NeResize,
            BottomLeft => CursorIcon::SwResize,
            BottomRight => CursorIcon::SeResize,
            Top => CursorIcon::NResize,
            Bottom => CursorIcon::SResize,
            Left => CursorIcon::WResize,
            Right => CursorIcon::EResize,
        }
    }
    pub(crate) fn hit(&self, x: f32, y: f32) -> Option<Action> {
        if !self.visible
            || !(0.0..HEIGHT as f32).contains(&y)
            || !(0.0..self.canvas.width() as f32).contains(&x)
        {
            return None;
        }
        let right = self.canvas.width() as f32;
        if x >= right - 46.0 {
            Some(Action::Close)
        } else if x >= right - 92.0 {
            self.resizable.then_some(Action::Maximize)
        } else if x >= right - 138.0 {
            Some(Action::Minimize)
        } else {
            Some(Action::Move)
        }
    }
    fn take_action(&mut self) -> Option<Action> {
        let press = self
            .input
            .primary_press_pos
            .and_then(|(x, y)| self.hit(x, y));
        if self.input.pointer_just_pressed {
            self.pressed_action = press;
        }
        if self.input.pointer_just_released {
            let release = self
                .input
                .primary_release_pos
                .and_then(|(x, y)| self.hit(x, y));
            let pressed = self.pressed_action.take();
            return release.filter(|action| *action != Action::Move && Some(*action) == pressed);
        }
        if self.input.pointer_left {
            self.pressed_action = None;
        }
        press.filter(|action| *action == Action::Move && self.input.pointer_just_pressed)
    }
    pub fn paint(&mut self, text: &mut TextEngine, theme: &Theme) -> Option<Action> {
        self.canvas.clear_window(theme.bg_window);
        let width = self.canvas.width() as f32;
        self.canvas.draw_text(
            text,
            self.title.as_str(),
            UiRect::new(12.0, 0.0, (width - 158.0).max(0.0), HEIGHT as f32),
            theme.text_primary,
            theme.font_size,
        );
        let hover = if self.input.pointer_left {
            None
        } else {
            self.hit(self.input.pointer_pos.0, self.input.pointer_pos.1)
        };
        if hover == Some(Action::Maximize) && self.resizable {
            if self.input.secondary_just_released {
                self.snap_triggered = true;
                self.max_hover_since = Some(Instant::now());
                let _ = crate::applet_command("rx-snap").spawn();
            } else {
                let since = *self.max_hover_since.get_or_insert_with(Instant::now);
                if !self.snap_triggered && since.elapsed() >= MAXIMIZE_SNAP_HOVER_DELAY {
                    self.snap_triggered = true;
                    let _ = crate::applet_command("rx-snap").spawn();
                }
            }
        } else {
            self.max_hover_since = None;
            self.snap_triggered = false;
        }
        for (index, action) in [Action::Minimize, Action::Maximize, Action::Close]
            .into_iter()
            .enumerate()
        {
            let x = width - 138.0 + index as f32 * 46.0;
            let enabled = action != Action::Maximize || self.resizable;
            if enabled && hover == Some(action) {
                self.canvas.fill_rect(
                    UiRect::new(x, 0.0, 46.0, HEIGHT as f32),
                    if action == Action::Close {
                        ColorRgba::rgb(196, 43, 28)
                    } else {
                        theme.bg_hover
                    },
                );
            }
            let color = if action == Action::Close && hover == Some(action) {
                ColorRgba::rgb(255, 255, 255)
            } else if enabled {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            let icon = match action {
                Action::Minimize => crate::fluent_icons::FluentIcon::WindowMinimize,
                Action::Maximize => {
                    if self.maximized {
                        crate::fluent_icons::FluentIcon::WindowRestore
                    } else {
                        crate::fluent_icons::FluentIcon::WindowMaximize
                    }
                }
                Action::Close => crate::fluent_icons::FluentIcon::CloseX,
                Action::Move => continue,
            };
            crate::fluent_icons::draw_fluent_icon(
                &mut self.canvas,
                icon,
                UiRect::new(x + 15.0, (HEIGHT as f32 - 16.0) * 0.5, 16.0, 16.0),
                color,
                theme.accent,
            );
        }
        let result = self.take_action();
        self.input.end_frame();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caption_buttons_do_not_overlap_content_and_respect_nonresizable_windows() {
        let mut cfg = ArenaConfig::default();
        cfg.window_material.kind = crate::MaterialKind::Solid;
        let mut caption = Caption::new(640, "Arena", true, &cfg);
        assert_eq!(caption.hit(620.0, 18.0), Some(Action::Close));
        assert_eq!(caption.hit(570.0, 18.0), Some(Action::Maximize));
        assert_eq!(caption.hit(520.0, 18.0), Some(Action::Minimize));
        assert_eq!(caption.hit(40.0, 18.0), Some(Action::Move));
        assert_eq!(caption.hit(620.0, 40.0), None);
        caption.resizable = false;
        assert_eq!(caption.hit(570.0, 18.0), None);
        caption.visible = false;
        assert_eq!(caption.height(), 0);
    }

    #[test]
    fn caption_click_requires_matching_press_and_release() {
        let mut cfg = ArenaConfig::default();
        cfg.window_material.kind = crate::MaterialKind::Solid;
        let mut caption = Caption::new(640, "Arena", true, &cfg);
        for (x, action) in [
            (520.0, Action::Minimize),
            (570.0, Action::Maximize),
            (620.0, Action::Close),
        ] {
            caption.input.pointer_left = false;
            caption.input.pointer_just_pressed = true;
            caption.input.primary_press_pos = Some((x, 18.0));
            assert_eq!(caption.take_action(), None);
            caption.input.end_frame();
            caption.input.pointer_just_released = true;
            caption.input.primary_release_pos = Some((x, 18.0));
            // A leave after release must not discard the click coordinates.
            caption.input.pointer_left = true;
            assert_eq!(caption.take_action(), Some(action));
            caption.input.end_frame();
            assert_eq!(caption.take_action(), None);
        }
        caption.input.pointer_just_released = true;
        caption.input.primary_release_pos = Some((620.0, 18.0));
        assert_eq!(caption.take_action(), None);
        caption.input.pointer_just_pressed = true;
        caption.input.primary_press_pos = Some((570.0, 18.0));
        assert_eq!(caption.take_action(), None);
    }

    #[test]
    fn maximize_hover_state_resets_when_pointer_leaves() {
        let mut cfg = ArenaConfig::default();
        cfg.window_material.kind = crate::MaterialKind::Solid;
        let mut caption = Caption::new(640, "Arena", true, &cfg);
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        caption.input.pointer_pos = (570.0, 18.0);
        caption.input.pointer_left = false;
        let _ = caption.paint(&mut text, &theme);
        assert!(caption.max_hover_since.is_some());

        caption.input.pointer_left = true;
        let _ = caption.paint(&mut text, &theme);
        assert!(caption.max_hover_since.is_none());
        assert!(!caption.snap_triggered);
    }
}
