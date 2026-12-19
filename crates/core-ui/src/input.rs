//! Per-frame pointer and keyboard input state with zero heap allocations.

use core_arena::InlineStr;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};

/// Transient and held input state sampled by widgets during a frame.
#[derive(Clone, Debug, Default)]
pub struct InputState {
    pub pointer_pos: (f32, f32),
    pub pointer_left: bool,
    pub pointer_pressed: bool,
    pub pointer_just_pressed: bool,
    /// Primary press coordinates, independent of later motion in the same frame.
    pub primary_press_pos: Option<(f32, f32)>,
    pub pointer_just_released: bool,
    /// Primary release coordinates, retained if a surface leave follows in the same frame.
    pub primary_release_pos: Option<(f32, f32)>,
    pub secondary_just_released: bool,
    pub scroll_delta_y: f32,
    /// Unquantized wheel delta for pixel-scrolled widgets, before legacy row rounding.
    pub scroll_delta_y_precise: f32,
    /// True for continuous axis input such as a touchpad rather than wheel detents.
    pub scroll_continuous: bool,
    pub typed_text: InlineStr<64>,
    pub key_backspace: bool,
    pub key_enter: bool,
    pub key_escape: bool,
    pub key_up: bool,
    pub key_down: bool,
    pub key_left: bool,
    pub key_right: bool,
    pub key_tab: bool,
    pub key_space: bool,
    pub key_delete: bool,
    pub key_f2: bool,
    pub mod_ctrl: bool,
    pub mod_alt: bool,
    pub mod_shift: bool,
    pub mod_super: bool,
    pub focus_lost: bool,
    pub captured_shortcut: InlineStr<40>,
    /// Raw Wayland key code associated with the captured shortcut.
    pub captured_key_code: Option<u32>,
}

fn keysym_shortcut_name(keysym: Keysym) -> Option<&'static str> {
    match keysym {
        Keysym::Control_L
        | Keysym::Control_R
        | Keysym::Alt_L
        | Keysym::Alt_R
        | Keysym::Shift_L
        | Keysym::Shift_R
        | Keysym::Super_L
        | Keysym::Super_R
        | Keysym::Meta_L
        | Keysym::Meta_R
        | Keysym::ISO_Level3_Shift
        | Keysym::Caps_Lock
        | Keysym::Num_Lock => None,
        Keysym::F1 => Some("F1"),
        Keysym::F2 => Some("F2"),
        Keysym::F3 => Some("F3"),
        Keysym::F4 => Some("F4"),
        Keysym::F5 => Some("F5"),
        Keysym::F6 => Some("F6"),
        Keysym::F7 => Some("F7"),
        Keysym::F8 => Some("F8"),
        Keysym::F9 => Some("F9"),
        Keysym::F10 => Some("F10"),
        Keysym::F11 => Some("F11"),
        Keysym::F12 => Some("F12"),
        Keysym::Return | Keysym::KP_Enter => Some("Return"),
        Keysym::Escape => Some("Escape"),
        Keysym::Tab | Keysym::ISO_Left_Tab => Some("Tab"),
        Keysym::BackSpace => Some("BackSpace"),
        Keysym::Delete => Some("Delete"),
        Keysym::space => Some("Space"),
        Keysym::Home => Some("Home"),
        Keysym::End => Some("End"),
        Keysym::Prior => Some("Page_Up"),
        Keysym::Next => Some("Page_Down"),
        Keysym::Left => Some("Left"),
        Keysym::Right => Some("Right"),
        Keysym::Up => Some("Up"),
        Keysym::Down => Some("Down"),
        Keysym::Print => Some("Print"),
        Keysym::XF86_AudioRaiseVolume => Some("XF86AudioRaiseVolume"),
        Keysym::XF86_AudioLowerVolume => Some("XF86AudioLowerVolume"),
        Keysym::XF86_AudioMute => Some("XF86AudioMute"),
        Keysym::XF86_AudioMicMute => Some("XF86AudioMicMute"),
        Keysym::XF86_MonBrightnessUp => Some("XF86MonBrightnessUp"),
        Keysym::XF86_MonBrightnessDown => Some("XF86MonBrightnessDown"),
        Keysym::XF86_AudioPlay => Some("XF86AudioPlay"),
        Keysym::XF86_AudioPause => Some("XF86AudioPause"),
        Keysym::XF86_AudioStop => Some("XF86AudioStop"),
        Keysym::XF86_AudioNext => Some("XF86AudioNext"),
        Keysym::XF86_AudioPrev => Some("XF86AudioPrev"),
        Keysym::XF86_KbdBrightnessUp => Some("XF86KbdBrightnessUp"),
        Keysym::XF86_KbdBrightnessDown => Some("XF86KbdBrightnessDown"),
        Keysym::XF86_KbdLightOnOff => Some("XF86KbdLightOnOff"),

        _ => None,
    }
}

impl InputState {
    /// Creates an empty [`InputState`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current surface-local pointer position when the pointer is inside the surface,
    /// or `None` after `wl_pointer::leave`.
    #[must_use]
    pub fn valid_pointer_pos(&self) -> Option<(f32, f32)> {
        if self.pointer_left || !self.pointer_pos.0.is_finite() || !self.pointer_pos.1.is_finite() {
            None
        } else {
            Some(self.pointer_pos)
        }
    }

    /// Updates held keyboard modifier flags from Wayland `wl_keyboard::modifiers`.
    pub fn set_modifiers(&mut self, ctrl: bool, alt: bool, shift: bool, super_key: bool) {
        self.mod_ctrl = ctrl;
        self.mod_alt = alt;
        self.mod_shift = shift;
        self.mod_super = super_key;
    }

    /// Records a Wayland keyboard key press or repeat event into this frame's input buffer.
    pub fn push_key_event(&mut self, event: &KeyEvent) {
        self.record_captured_shortcut(event);
        match event.keysym {
            Keysym::BackSpace => self.key_backspace = true,
            Keysym::Return | Keysym::KP_Enter => self.key_enter = true,
            Keysym::Escape => self.key_escape = true,
            Keysym::Up => self.key_up = true,
            Keysym::Down => self.key_down = true,
            Keysym::Left => self.key_left = true,
            Keysym::Right => self.key_right = true,
            Keysym::Tab | Keysym::ISO_Left_Tab => self.key_tab = true,
            Keysym::Delete => self.key_delete = true,
            Keysym::F2 => self.key_f2 = true,
            Keysym::space => {
                self.key_space = true;
                self.typed_text.push_char(' ');
            }
            _ => {
                if let Some(ref text) = event.utf8 {
                    for ch in text.chars() {
                        if !ch.is_control() {
                            self.typed_text.push_char(ch);
                        }
                    }
                }
            }
        }
    }

    /// Clears single-frame edge triggers and typed text after all widgets have been evaluated.
    pub fn end_frame(&mut self) {
        self.pointer_just_pressed = false;
        self.primary_press_pos = None;
        self.pointer_just_released = false;
        self.primary_release_pos = None;
        self.secondary_just_released = false;
        self.scroll_delta_y = 0.0;
        self.scroll_delta_y_precise = 0.0;
        self.scroll_continuous = false;
        self.typed_text.clear();
        self.key_backspace = false;
        self.key_enter = false;
        self.key_escape = false;
        self.key_up = false;
        self.key_down = false;
        self.key_left = false;
        self.key_right = false;
        self.key_tab = false;
        self.key_space = false;
        self.key_delete = false;
        self.key_f2 = false;
        self.captured_shortcut.clear();
        self.captured_key_code = None;
    }

    fn record_captured_shortcut(&mut self, event: &KeyEvent) {
        let mut key_buf = InlineStr::<40>::new();
        if let Some(named) = keysym_shortcut_name(event.keysym) {
            key_buf.push_str_truncate(named);
        } else if matches!(
            event.keysym,
            Keysym::Control_L
                | Keysym::Control_R
                | Keysym::Alt_L
                | Keysym::Alt_R
                | Keysym::Shift_L
                | Keysym::Shift_R
                | Keysym::Super_L
                | Keysym::Super_R
                | Keysym::Meta_L
                | Keysym::Meta_R
                | Keysym::ISO_Level3_Shift
                | Keysym::Caps_Lock
                | Keysym::Num_Lock
        ) {
            return;
        } else if let Some(ch) = event.keysym.key_char() {
            if !ch.is_control() {
                for up in ch.to_uppercase() {
                    key_buf.push_char(up);
                }
            }
        } else if let Some(ref text) = event.utf8 {
            if let Some(ch) = text.chars().next() {
                if !ch.is_control() {
                    for up in ch.to_uppercase() {
                        key_buf.push_char(up);
                    }
                }
            }
        }
        if key_buf.is_empty() {
            return;
        }
        self.captured_shortcut.clear();
        self.captured_key_code = Some(event.raw_code);
        if self.mod_ctrl {
            self.captured_shortcut.push_str_truncate("Control+");
        }
        if self.mod_alt {
            self.captured_shortcut.push_str_truncate("Alt+");
        }
        if self.mod_shift {
            self.captured_shortcut.push_str_truncate("Shift+");
        }
        if self.mod_super {
            self.captured_shortcut.push_str_truncate("Super+");
        }
        self.captured_shortcut.push_str_truncate(key_buf.as_str());
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn hardware_names_fit_without_truncation() {
        for (key, expected) in [
            (Keysym::XF86_AudioRaiseVolume, "XF86AudioRaiseVolume"),
            (Keysym::XF86_MonBrightnessDown, "XF86MonBrightnessDown"),
            (Keysym::XF86_AudioPlay, "XF86AudioPlay"),
        ] {
            let mut input = InputState::new();
            input.record_captured_shortcut(&KeyEvent {
                time: 0,
                keysym: key,
                raw_code: 1,
                utf8: None,
            });
            assert_eq!(input.captured_shortcut.as_str(), expected);
        }
    }
}
