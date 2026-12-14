#![forbid(unsafe_code)]

//! Mapeo de teclas evdev y controlador compartido de sesión de bloqueo en Rust puro.

use std::fs;
use std::process::Command;

use crate::auth::{current_username, greetd_login, session_command, verify_password};
use crate::core::{make_screensaver, Framebuffer, LockState, PowerAction, Screensaver};
use crate::ui::{GreeterUi, UiClickAction};

const AUTH_FAILURE_MESSAGE: &str = "No se pudo autenticar. Inténtalo de nuevo.";

/// Acción resultante de procesar una tecla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    None,
    Redraw,
    Unlocked,
}

/// Controlador común para Wayland y X11.
pub struct LockSession {
    pub state: LockState,
    pub saver: Box<dyn Screensaver>,
    pub ui: GreeterUi,
    pub shift_held: bool,
    left_ctrl_held: bool,
    right_ctrl_held: bool,
    pub caps_lock: bool,
    pub greeter_mode: bool,
}

impl LockSession {
    pub fn new(width: u32, height: u32, greeter_mode: bool) -> Self {
        let config = core_ui::lock_appearance::load_lock_config(greeter_mode);
        let saver = make_screensaver(&config, width, height);
        let username = if greeter_mode {
            first_human_user().unwrap_or_else(current_username)
        } else {
            current_username()
        };
        let ui = GreeterUi::new(config, &username);
        let mut state = LockState::new(username);
        state.show_prompt = greeter_mode || ui.show_prompt_on_start();
        Self {
            state,
            saver,
            ui,
            shift_held: false,
            left_ctrl_held: false,
            right_ctrl_held: false,
            caps_lock: false,
            greeter_mode,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.saver.resize(width.max(1), height.max(1));
    }

    pub fn wake_prompt(&mut self) {
        self.state.show_prompt = true;
    }

    pub fn handle_click(&mut self, width: u32, height: u32, x: f32, y: f32) -> KeyAction {
        match self.ui.handle_click(width, height, x, y, &mut self.state) {
            UiClickAction::None => KeyAction::None,
            UiClickAction::Redraw => KeyAction::Redraw,
            UiClickAction::SubmitPassword => self.submit_password(),
            UiClickAction::Power(action) => {
                execute_power_action(action);
                KeyAction::Redraw
            }
        }
    }

    pub fn render(&mut self, width: u32, height: u32, pixels: &mut [u32], dt_secs: f32) {
        let mut fb = Framebuffer::new(width, height, pixels);
        self.saver.render(&mut fb, dt_secs);
        self.ui.draw_overlay(&mut fb, &self.state);
    }

    pub fn reset_held_keys(&mut self) {
        self.shift_held = false;
        self.left_ctrl_held = false;
        self.right_ctrl_held = false;
    }

    /// Procesa un keycode Linux evdev (`KEY_*`).
    pub fn handle_evdev_key(&mut self, keycode: u32, pressed: bool) -> KeyAction {
        self.handle_key(
            keycode,
            pressed,
            self.left_ctrl_held || self.right_ctrl_held,
        )
    }

    pub fn handle_key(&mut self, keycode: u32, pressed: bool, ctrl_held: bool) -> KeyAction {
        match keycode {
            42 | 54 => {
                self.shift_held = pressed;
                return KeyAction::None;
            }
            29 | 97 => {
                if keycode == 29 {
                    self.left_ctrl_held = pressed;
                } else {
                    self.right_ctrl_held = pressed;
                }
                return KeyAction::None;
            }
            58 if pressed => {
                self.caps_lock = !self.caps_lock;
                return KeyAction::None;
            }
            _ => {}
        }

        if !pressed {
            return KeyAction::None;
        }

        self.state.show_prompt = true;
        if ctrl_held {
            // Ctrl+A and Ctrl+E select all across language conventions.
            if matches!(keycode, 30 | 18) {
                self.state.password_selected = !self.state.password.is_empty();
                return KeyAction::Redraw;
            }
            return KeyAction::None;
        }

        match keycode {
            // ESC: ocultar prompt y limpiar contraseña
            1 => {
                self.state.wipe_password();
                self.state.show_prompt = false;
                self.state.error_msg = None;
                KeyAction::Redraw
            }
            // Backspace, or Delete when the entire field is selected
            14 | 111 if keycode == 14 || self.state.password_selected => {
                self.state.pop_char();
                self.state.error_msg = None;
                KeyAction::Redraw
            }
            // Enter / KP_Enter
            28 | 96 => self.submit_password(),
            _ => {
                if let Some(ch) = evdev_to_char(keycode, self.shift_held, self.caps_lock) {
                    self.state.push_char(ch);
                    self.state.error_msg = None;
                    KeyAction::Redraw
                } else {
                    KeyAction::None
                }
            }
        }
    }

    fn submit_password(&mut self) -> KeyAction {
        self.state.error_msg = None;
        if self.greeter_mode {
            let cmd = self
                .state
                .sessions
                .get(self.state.selected_session)
                .map(session_command)
                .unwrap_or_else(|| vec!["/bin/sh".to_string(), "-l".to_string()]);
            let res = greetd_login(&self.state.username, self.state.password.as_str(), &cmd);
            self.state.wipe_password();
            return match res {
                Ok(()) => {
                    self.state.unlocked = true;
                    KeyAction::Unlocked
                }
                Err(err) => {
                    eprintln!("rx-dm: {err}");
                    self.state.error_msg = Some(AUTH_FAILURE_MESSAGE);
                    KeyAction::Redraw
                }
            };
        }

        let ok = match verify_password(&self.state.username, self.state.password.as_str()) {
            Ok(valid) => valid,
            Err(err) => {
                self.state.wipe_password();
                eprintln!("rx-dm: {err}");
                self.state.error_msg = Some(AUTH_FAILURE_MESSAGE);
                return KeyAction::Redraw;
            }
        };

        self.state.wipe_password();
        if ok {
            self.state.unlocked = true;
            KeyAction::Unlocked
        } else {
            self.state.error_msg = Some(AUTH_FAILURE_MESSAGE);
            KeyAction::Redraw
        }
    }
}

fn first_human_user() -> Option<String> {
    let content = fs::read_to_string("/etc/passwd").ok()?;
    for line in content.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _pw = parts.next()?;
        let uid: u32 = parts.next()?.parse().ok()?;
        if (1000..65534).contains(&uid) {
            return Some(name.to_string());
        }
    }
    None
}

fn execute_power_action(action: PowerAction) {
    let arg = match action {
        PowerAction::Suspend => "suspend",
        PowerAction::Reboot => "reboot",
        PowerAction::PowerOff => "poweroff",
    };
    let _ = Command::new("systemctl").arg(arg).spawn();
}

/// Convierte un keycode estándar de Linux evdev a carácter ASCII imprimible.
pub fn evdev_to_char(code: u32, shift: bool, caps: bool) -> Option<char> {
    let upper = shift ^ caps;
    let letter = match code {
        16 => Some('q'),
        17 => Some('w'),
        18 => Some('e'),
        19 => Some('r'),
        20 => Some('t'),
        21 => Some('y'),
        22 => Some('u'),
        23 => Some('i'),
        24 => Some('o'),
        25 => Some('p'),
        30 => Some('a'),
        31 => Some('s'),
        32 => Some('d'),
        33 => Some('f'),
        34 => Some('g'),
        35 => Some('h'),
        36 => Some('j'),
        37 => Some('k'),
        38 => Some('l'),
        44 => Some('z'),
        45 => Some('x'),
        46 => Some('c'),
        47 => Some('v'),
        48 => Some('b'),
        49 => Some('n'),
        50 => Some('m'),
        _ => None,
    };

    if let Some(c) = letter {
        return Some(if upper { c.to_ascii_uppercase() } else { c });
    }

    let sym = match code {
        2 => {
            if shift {
                '!'
            } else {
                '1'
            }
        }
        3 => {
            if shift {
                '@'
            } else {
                '2'
            }
        }
        4 => {
            if shift {
                '#'
            } else {
                '3'
            }
        }
        5 => {
            if shift {
                '$'
            } else {
                '4'
            }
        }
        6 => {
            if shift {
                '%'
            } else {
                '5'
            }
        }
        7 => {
            if shift {
                '^'
            } else {
                '6'
            }
        }
        8 => {
            if shift {
                '&'
            } else {
                '7'
            }
        }
        9 => {
            if shift {
                '*'
            } else {
                '8'
            }
        }
        10 => {
            if shift {
                '('
            } else {
                '9'
            }
        }
        11 => {
            if shift {
                ')'
            } else {
                '0'
            }
        }
        12 => {
            if shift {
                '_'
            } else {
                '-'
            }
        }
        13 => {
            if shift {
                '+'
            } else {
                '='
            }
        }
        26 => {
            if shift {
                '{'
            } else {
                '['
            }
        }
        27 => {
            if shift {
                '}'
            } else {
                ']'
            }
        }
        39 => {
            if shift {
                ':'
            } else {
                ';'
            }
        }
        40 => {
            if shift {
                '"'
            } else {
                '\''
            }
        }
        41 => {
            if shift {
                '~'
            } else {
                '`'
            }
        }
        43 => {
            if shift {
                '|'
            } else {
                '\\'
            }
        }
        51 => {
            if shift {
                '<'
            } else {
                ','
            }
        }
        52 => {
            if shift {
                '>'
            } else {
                '.'
            }
        }
        53 => {
            if shift {
                '?'
            } else {
                '/'
            }
        }
        57 => ' ',
        _ => return None,
    };

    Some(sym)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_all_shortcuts_allow_password_replacement_and_deletion() {
        let mut session = LockSession::new(800, 600, false);
        session.state.push_char('x');
        for (ctrl, letter) in [(29, 30), (97, 18)] {
            session.handle_evdev_key(ctrl, true);
            assert_eq!(session.handle_evdev_key(letter, true), KeyAction::Redraw);
            session.handle_evdev_key(ctrl, false);
            assert!(session.state.password_selected);
            assert!(!session.state.password.is_empty());
            if ctrl == 29 {
                session.handle_evdev_key(48, true);
                assert_eq!(session.state.password.as_str(), "b");
            } else {
                session.handle_evdev_key(111, true);
                assert!(session.state.password.is_empty());
            }
            assert!(!session.state.password_selected);
        }
    }

    #[test]
    fn evdev_maps_letters_and_shift() {
        assert_eq!(evdev_to_char(30, false, false), Some('a'));
        assert_eq!(evdev_to_char(30, true, false), Some('A'));
        assert_eq!(evdev_to_char(2, true, false), Some('!'));
        assert_eq!(evdev_to_char(57, false, false), Some(' '));
    }
}
