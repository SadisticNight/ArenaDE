#![forbid(unsafe_code)]

//! Mapeo de teclas evdev y controlador compartido de sesión de bloqueo en Rust puro.

use std::fs;
use std::os::fd::BorrowedFd;
use std::process::Command;
use std::time::Duration;

use core_arena::CycleArena;

use crate::auth::{current_username, session_command, AuthOutcome, AuthWorker};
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

/// Distribución de teclado soportada para el mapeo de keycodes evdev.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardLayout {
    Us,
    Latam,
    Es,
}

impl KeyboardLayout {
    pub fn from_code(code: &str) -> Self {
        let primary = code.split(',').next().unwrap_or("").trim();
        if primary.eq_ignore_ascii_case("latam") || primary.eq_ignore_ascii_case("la") {
            Self::Latam
        } else if primary.eq_ignore_ascii_case("es") {
            Self::Es
        } else {
            Self::Us
        }
    }
}

/// Controlador común para Wayland y X11.
pub struct LockSession {
    pub state: LockState,
    pub saver: Box<dyn Screensaver>,
    pub ui: GreeterUi,
    left_shift_held: bool,
    right_shift_held: bool,
    left_ctrl_held: bool,
    right_ctrl_held: bool,
    right_alt_held: bool,
    pub caps_lock: bool,
    compositor_modifiers: bool,
    shift_mod: bool,
    ctrl_mod: bool,
    altgr_mod: bool,
    layout: KeyboardLayout,
    pub greeter_mode: bool,
    arena: CycleArena,
    auth_worker: AuthWorker,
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
        let layout = KeyboardLayout::from_code(ui.keyboard_layout());
        let mut state = LockState::new(username);
        state.show_prompt = greeter_mode || ui.show_prompt_on_start();
        let auth_worker = AuthWorker::new().expect("No se pudo crear el canal de autenticación");
        Self {
            state,
            saver,
            ui,
            left_shift_held: false,
            right_shift_held: false,
            left_ctrl_held: false,
            right_ctrl_held: false,
            right_alt_held: false,
            caps_lock: false,
            compositor_modifiers: false,
            shift_mod: false,
            ctrl_mod: false,
            altgr_mod: false,
            layout,
            greeter_mode,
            arena: CycleArena::new(),
            auth_worker,
        }
    }

    pub fn wake_prompt(&mut self) -> bool {
        if self.state.show_prompt {
            false
        } else {
            self.state.show_prompt = true;
            true
        }
    }

    pub fn auth_wake_fd(&self) -> BorrowedFd<'_> {
        self.auth_worker.wake_fd()
    }

    pub fn poll_auth(&mut self) -> KeyAction {
        self.auth_worker.drain_wake();
        match self.auth_worker.try_recv() {
            Some(AuthOutcome::Unlocked) => {
                self.state.authenticating = false;
                self.state.unlocked = true;
                KeyAction::Unlocked
            }
            Some(AuthOutcome::Failed) => {
                self.state.authenticating = false;
                self.state.error_msg = Some(AUTH_FAILURE_MESSAGE);
                KeyAction::Redraw
            }
            None => KeyAction::None,
        }
    }

    pub fn advance_timers(&mut self, dt_secs: f32) -> bool {
        let mut changed = self.saver.advance(dt_secs);
        if self.state.show_prompt {
            changed |= self.ui.refresh_clock();
        }
        changed
    }

    pub fn next_wake_timeout(&self) -> Option<Duration> {
        let saver_delay = self.saver.next_frame_delay();
        let clock_delay = self
            .state
            .show_prompt
            .then(|| self.ui.next_clock_update_delay());
        match (saver_delay, clock_delay) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    pub fn draw_frame(&mut self, width: u32, height: u32, pixels: &mut [u32]) {
        self.saver.resize(width.max(1), height.max(1));
        let state = &self.state;
        let saver = &mut self.saver;
        let ui = &mut self.ui;
        self.arena.scope(|bump| {
            let mut fb = Framebuffer::new(width, height, pixels);
            saver.draw(&mut fb);
            ui.draw_overlay(&mut fb, state, bump);
        });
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

    /// Sincroniza el estado real de modificadores desde `wl_keyboard::Event::Modifiers`.
    pub fn sync_wayland_modifiers(&mut self, mods_depressed: u32, mods_locked: u32) {
        self.compositor_modifiers = true;
        self.shift_mod = (mods_depressed & 0x01) != 0;
        self.caps_lock = (mods_locked & 0x02) != 0;
        self.ctrl_mod = (mods_depressed & 0x04) != 0;
        self.altgr_mod = (mods_depressed & 0x80) != 0;
    }

    /// Sincroniza el estado real de modificadores desde eventos X11 (`KeyButMask`).
    pub fn sync_x11_modifiers(&mut self, shift: bool, ctrl: bool, caps_lock: bool, altgr: bool) {
        self.compositor_modifiers = true;
        self.shift_mod = shift;
        self.ctrl_mod = ctrl;
        self.caps_lock = caps_lock;
        self.altgr_mod = altgr;
    }

    pub fn reset_held_keys(&mut self) {
        self.left_shift_held = false;
        self.right_shift_held = false;
        self.left_ctrl_held = false;
        self.right_ctrl_held = false;
        self.right_alt_held = false;
        self.shift_mod = false;
        self.ctrl_mod = false;
        self.altgr_mod = false;
    }

    /// Procesa un keycode Linux evdev (`KEY_*`).
    pub fn handle_evdev_key(&mut self, keycode: u32, pressed: bool) -> KeyAction {
        let ctrl_held = if self.compositor_modifiers {
            self.ctrl_mod
        } else {
            self.left_ctrl_held || self.right_ctrl_held
        };
        self.handle_key(keycode, pressed, ctrl_held)
    }

    pub fn handle_key(&mut self, keycode: u32, pressed: bool, ctrl_held: bool) -> KeyAction {
        match keycode {
            42 => {
                self.left_shift_held = pressed;
                if !self.compositor_modifiers {
                    self.shift_mod = self.left_shift_held || self.right_shift_held;
                }
                return KeyAction::None;
            }
            54 => {
                self.right_shift_held = pressed;
                if !self.compositor_modifiers {
                    self.shift_mod = self.left_shift_held || self.right_shift_held;
                }
                return KeyAction::None;
            }
            29 => {
                self.left_ctrl_held = pressed;
                if !self.compositor_modifiers {
                    self.ctrl_mod = self.left_ctrl_held || self.right_ctrl_held;
                }
                return KeyAction::None;
            }
            97 => {
                self.right_ctrl_held = pressed;
                if !self.compositor_modifiers {
                    self.ctrl_mod = self.left_ctrl_held || self.right_ctrl_held;
                }
                return KeyAction::None;
            }
            100 => {
                self.right_alt_held = pressed;
                if !self.compositor_modifiers {
                    self.altgr_mod = self.right_alt_held;
                }
                return KeyAction::None;
            }
            58 if pressed => {
                if !self.compositor_modifiers {
                    self.caps_lock = !self.caps_lock;
                }
                return KeyAction::None;
            }
            _ => {}
        }

        if !pressed {
            return KeyAction::None;
        }

        let was_hidden = !self.state.show_prompt;
        self.state.show_prompt = true;
        if self.state.authenticating {
            return if was_hidden {
                KeyAction::Redraw
            } else {
                KeyAction::None
            };
        }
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
                let shift = if self.compositor_modifiers {
                    self.shift_mod
                } else {
                    self.left_shift_held || self.right_shift_held
                };
                let altgr = if self.compositor_modifiers {
                    self.altgr_mod
                } else {
                    self.right_alt_held
                };
                if let Some(ch) =
                    evdev_to_char_for_layout(keycode, shift, self.caps_lock, altgr, self.layout)
                {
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
        if self.state.authenticating {
            return KeyAction::None;
        }
        self.state.error_msg = None;
        let send_res = if self.greeter_mode {
            let cmd = self
                .state
                .sessions
                .get(self.state.selected_session)
                .map(session_command)
                .unwrap_or_else(|| vec!["/bin/sh".to_string(), "-l".to_string()]);
            self.auth_worker.submit_greetd(
                &self.state.username,
                self.state.password.as_str(),
                cmd,
            )
        } else {
            self.auth_worker
                .submit_pam(&self.state.username, self.state.password.as_str())
        };
        self.state.wipe_password();

        match send_res {
            Ok(()) => {
                self.state.authenticating = true;
                KeyAction::Redraw
            }
            Err(err) => {
                eprintln!("rx-dm: {err}");
                self.state.authenticating = false;
                self.state.error_msg = Some(AUTH_FAILURE_MESSAGE);
                KeyAction::Redraw
            }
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

/// Convierte un keycode Linux evdev a carácter Unicode según layout, Shift, Caps Lock y AltGr.
pub fn evdev_to_char_for_layout(
    code: u32,
    shift: bool,
    caps: bool,
    altgr: bool,
    layout: KeyboardLayout,
) -> Option<char> {
    if let Some(kp) = match code {
        55 => Some('*'),
        71 => Some('7'),
        72 => Some('8'),
        73 => Some('9'),
        74 => Some('-'),
        75 => Some('4'),
        76 => Some('5'),
        77 => Some('6'),
        78 => Some('+'),
        79 => Some('1'),
        80 => Some('2'),
        81 => Some('3'),
        82 => Some('0'),
        83 => Some('.'),
        98 => Some('/'),
        _ => None,
    } {
        return Some(kp);
    }

    let upper = shift ^ caps;
    if layout == KeyboardLayout::Latam && altgr && code == 16 {
        return Some('@');
    }
    if matches!(layout, KeyboardLayout::Latam | KeyboardLayout::Es) && code == 39 {
        return Some(if upper { 'Ñ' } else { 'ñ' });
    }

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

    let sym = match layout {
        KeyboardLayout::Us => match code {
            2 => if shift { '!' } else { '1' },
            3 => if shift { '@' } else { '2' },
            4 => if shift { '#' } else { '3' },
            5 => if shift { '$' } else { '4' },
            6 => if shift { '%' } else { '5' },
            7 => if shift { '^' } else { '6' },
            8 => if shift { '&' } else { '7' },
            9 => if shift { '*' } else { '8' },
            10 => if shift { '(' } else { '9' },
            11 => if shift { ')' } else { '0' },
            12 => if shift { '_' } else { '-' },
            13 => if shift { '+' } else { '=' },
            26 => if shift { '{' } else { '[' },
            27 => if shift { '}' } else { ']' },
            39 => if shift { ':' } else { ';' },
            40 => if shift { '"' } else { '\'' },
            41 => if shift { '~' } else { '`' },
            43 => if shift { '|' } else { '\\' },
            51 => if shift { '<' } else { ',' },
            52 => if shift { '>' } else { '.' },
            53 => if shift { '?' } else { '/' },
            57 => ' ',
            86 => if shift { '>' } else { '<' },
            _ => return None,
        },
        KeyboardLayout::Latam => match code {
            2 => if shift { '!' } else { '1' },
            3 => if shift { '"' } else { '2' },
            4 => if shift { '#' } else { '3' },
            5 => if shift { '$' } else { '4' },
            6 => if shift { '%' } else { '5' },
            7 => if shift { '&' } else { '6' },
            8 => if shift { '/' } else { '7' },
            9 => if shift { '(' } else { '8' },
            10 => if shift { ')' } else { '9' },
            11 => if shift { '=' } else { '0' },
            12 => {
                if altgr {
                    '\\'
                } else if shift {
                    '?'
                } else {
                    '\''
                }
            }
            13 => if shift { '¡' } else { '¿' },
            26 => if shift { '¨' } else { '´' },
            27 => {
                if altgr {
                    '~'
                } else if shift {
                    '*'
                } else {
                    '+'
                }
            }
            40 => {
                if altgr {
                    '^'
                } else if shift {
                    '['
                } else {
                    '{'
                }
            }
            41 => {
                if altgr {
                    '¬'
                } else if shift {
                    '°'
                } else {
                    '|'
                }
            }
            43 => {
                if altgr {
                    '`'
                } else if shift {
                    ']'
                } else {
                    '}'
                }
            }
            51 => if shift { ';' } else { ',' },
            52 => if shift { ':' } else { '.' },
            53 => if shift { '_' } else { '-' },
            57 => ' ',
            86 => if shift { '>' } else { '<' },
            _ => return None,
        },
        KeyboardLayout::Es => match code {
            2 => {
                if altgr {
                    '|'
                } else if shift {
                    '!'
                } else {
                    '1'
                }
            }
            3 => {
                if altgr {
                    '@'
                } else if shift {
                    '"'
                } else {
                    '2'
                }
            }
            4 => {
                if altgr {
                    '#'
                } else if shift {
                    '·'
                } else {
                    '3'
                }
            }
            5 => {
                if altgr {
                    '~'
                } else if shift {
                    '$'
                } else {
                    '4'
                }
            }
            6 => if shift { '%' } else { '5' },
            7 => if shift { '&' } else { '6' },
            8 => if shift { '/' } else { '7' },
            9 => if shift { '(' } else { '8' },
            10 => if shift { ')' } else { '9' },
            11 => if shift { '=' } else { '0' },
            12 => if shift { '?' } else { '\'' },
            13 => if shift { '¿' } else { '¡' },
            26 => {
                if altgr {
                    '['
                } else if shift {
                    '^'
                } else {
                    '`'
                }
            }
            27 => {
                if altgr {
                    ']'
                } else if shift {
                    '*'
                } else {
                    '+'
                }
            }
            40 => {
                if altgr {
                    '{'
                } else if shift {
                    '¨'
                } else {
                    '´'
                }
            }
            41 => {
                if altgr {
                    '\\'
                } else if shift {
                    'ª'
                } else {
                    'º'
                }
            }
            43 => {
                if altgr {
                    '}'
                } else if upper {
                    'Ç'
                } else {
                    'ç'
                }
            }
            51 => if shift { ';' } else { ',' },
            52 => if shift { ':' } else { '.' },
            53 => if shift { '_' } else { '-' },
            57 => ' ',
            86 => if shift { '>' } else { '<' },
            _ => return None,
        },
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
        assert_eq!(
            evdev_to_char_for_layout(30, false, false, false, KeyboardLayout::Us),
            Some('a')
        );
        assert_eq!(
            evdev_to_char_for_layout(30, true, false, false, KeyboardLayout::Us),
            Some('A')
        );
        assert_eq!(
            evdev_to_char_for_layout(2, true, false, false, KeyboardLayout::Us),
            Some('!')
        );
        assert_eq!(
            evdev_to_char_for_layout(57, false, false, false, KeyboardLayout::Us),
            Some(' ')
        );
    }

    #[test]
    fn wayland_modifiers_sync_caps_lock_and_shift_without_double_toggle() {
        let mut session = LockSession::new(800, 600, false);
        session.layout = KeyboardLayout::Us;
        // Caps Lock already active in compositor before greeter starts.
        session.sync_wayland_modifiers(0, 0x02);
        assert_eq!(session.handle_evdev_key(30, true), KeyAction::Redraw);
        // Pressing Caps Lock key itself must not double-toggle while compositor modifiers are active.
        assert_eq!(session.handle_evdev_key(58, true), KeyAction::None);
        assert_eq!(session.state.password.as_str(), "A");
        // Compositor clears Caps Lock and presses Shift.
        session.sync_wayland_modifiers(0x01, 0);
        assert_eq!(session.handle_evdev_key(48, true), KeyAction::Redraw);
        assert_eq!(session.state.password.as_str(), "AB");
        // Compositor releases Shift.
        session.sync_wayland_modifiers(0, 0);
        assert_eq!(session.handle_evdev_key(46, true), KeyAction::Redraw);
        assert_eq!(session.state.password.as_str(), "ABc");
    }

    #[test]
    fn latam_layout_maps_symbols_altgr_and_numpad() {
        assert_eq!(
            evdev_to_char_for_layout(16, false, false, true, KeyboardLayout::Latam),
            Some('@')
        );
        assert_eq!(
            evdev_to_char_for_layout(39, false, false, false, KeyboardLayout::Latam),
            Some('ñ')
        );
        assert_eq!(
            evdev_to_char_for_layout(39, true, false, false, KeyboardLayout::Latam),
            Some('Ñ')
        );
        assert_eq!(
            evdev_to_char_for_layout(53, false, false, false, KeyboardLayout::Latam),
            Some('-')
        );
        assert_eq!(
            evdev_to_char_for_layout(53, true, false, false, KeyboardLayout::Latam),
            Some('_')
        );
        assert_eq!(
            evdev_to_char_for_layout(8, true, false, false, KeyboardLayout::Latam),
            Some('/')
        );
        assert_eq!(
            evdev_to_char_for_layout(11, true, false, false, KeyboardLayout::Latam),
            Some('=')
        );
        assert_eq!(
            evdev_to_char_for_layout(27, false, false, false, KeyboardLayout::Latam),
            Some('+')
        );
        assert_eq!(
            evdev_to_char_for_layout(27, true, false, false, KeyboardLayout::Latam),
            Some('*')
        );
        assert_eq!(
            evdev_to_char_for_layout(86, false, false, false, KeyboardLayout::Latam),
            Some('<')
        );
        assert_eq!(
            evdev_to_char_for_layout(86, true, false, false, KeyboardLayout::Latam),
            Some('>')
        );
        assert_eq!(
            evdev_to_char_for_layout(79, false, false, false, KeyboardLayout::Latam),
            Some('1')
        );
    }

    #[test]
    fn es_layout_maps_at_and_enie() {
        assert_eq!(
            evdev_to_char_for_layout(3, false, false, true, KeyboardLayout::Es),
            Some('@')
        );
        assert_eq!(
            evdev_to_char_for_layout(39, false, false, false, KeyboardLayout::Es),
            Some('ñ')
        );
    }

    #[test]
    fn wake_prompt_is_idempotent_on_repeated_pointer_motion() {
        let mut session = LockSession::new(800, 600, false);
        session.state.show_prompt = false;
        assert!(session.wake_prompt());
        assert!(!session.wake_prompt());
        assert!(!session.wake_prompt());
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let mut session = LockSession::new(800, 600, false);
        session.state.show_prompt = true;
        session.state.active_menu = crate::core::ActiveMenu::Power;
        let mut pixels = vec![0u32; 800 * 600];

        // Warmup frames
        for _ in 0..3 {
            session.draw_frame(800, 600, &mut pixels);
        }
        let baseline = session.arena.allocated_bytes();
        for _ in 0..100 {
            session.draw_frame(800, 600, &mut pixels);
            assert_eq!(session.arena.allocated_bytes(), baseline);
        }
    }
}
