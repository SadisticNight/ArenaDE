#![forbid(unsafe_code)]

//! `rx-lock`: native Wayland screen locker (`ext-session-lock-v1` + `Layer::Overlay` fallback + PAM via `unix_chkpwd`).

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    run_session_lock_app, ButtonVariant, ButtonWidget, InputState, LocalTimezone, RectWidget,
    SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme, UiRect, XdgAppHandler,
};

fn wipe_inline_secret<const N: usize>(buf: &mut InlineStr<N>) {
    buf.clear();
    while buf.push_char('\0') {}
    buf.clear();
}

fn current_username() -> InlineStr<32> {
    let name = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".into());
    InlineStr::from_str_truncate(&name)
}

fn find_chkpwd_helper() -> Option<&'static str> {
    ["/usr/sbin/unix_chkpwd", "/sbin/unix_chkpwd"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
}

fn verify_password_pam(user: &str, password: &str) -> Result<bool, String> {
    let helper =
        find_chkpwd_helper().ok_or_else(|| "unix_chkpwd helper no encontrado".to_string())?;
    let mut child = Command::new(helper)
        .args([user, "nullok"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("no se pudo ejecutar {helper}: {err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
        let _ = stdin.write_all(&[0u8]);
        let _ = stdin.flush();
    }

    let status = child
        .wait()
        .map_err(|err| format!("error esperando {helper}: {err}"))?;
    Ok(status.success())
}

fn format_local_clock<'a>(bump: &'a Bump, tz: &LocalTimezone) -> &'a str {
    let (hour, min, sec) = tz.now_local_hms();
    CycleArena::alloc_fmt(bump, format_args!("{hour:02}:{min:02}:{sec:02}"))
}

struct LockApp {
    user: InlineStr<32>,
    password: InlineStr<128>,
    error_msg: InlineStr<64>,
    live_pam: bool,
    unlocked: bool,
    tz: LocalTimezone,
}

impl LockApp {
    fn new(user: InlineStr<32>, live_pam: bool) -> Self {
        Self {
            user,
            password: InlineStr::new(),
            error_msg: InlineStr::new(),
            live_pam,
            unlocked: false,
            tz: LocalTimezone::load_system(),
        }
    }

    fn attempt_unlock(&mut self) -> bool {
        let ok = if self.live_pam {
            match verify_password_pam(self.user.as_str(), self.password.as_str()) {
                Ok(v) => v,
                Err(msg) => {
                    self.error_msg = InlineStr::from_str_truncate(&msg);
                    wipe_inline_secret(&mut self.password);
                    return false;
                }
            }
        } else {
            self.password.as_str() == "testpass"
        };

        wipe_inline_secret(&mut self.password);
        if ok {
            self.error_msg.clear();
            self.unlocked = true;
            true
        } else {
            self.error_msg = InlineStr::from_str_truncate("Contraseña incorrecta");
            false
        }
    }
}

impl XdgAppHandler for LockApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(theme.bg_window);

        let card_w = 380.0_f32.min((w - 32.0).max(240.0));
        let card_h = 220.0_f32.min((h - 32.0).max(180.0));
        let card_r = UiRect::new((w - card_w) * 0.5, (h - card_h) * 0.5, card_w, card_h);
        RectWidget::bordered(card_r, theme.bg_panel, theme.border).draw(canvas, theme);

        let inner = card_r.inset(18.0);
        let (clock_r, rest) = inner.split_top(30.0);
        let clock_str = format_local_clock(bump, &self.tz);
        canvas.draw_text_aligned(
            text,
            clock_str,
            clock_r,
            theme.text_primary,
            theme.font_size + 4.0,
            theme.line_height + 4.0,
            TextAlign::Center,
        );

        let (_, rest) = rest.split_top(6.0);
        let (title_r, rest) = rest.split_top(24.0);
        let user_line = CycleArena::alloc_fmt(
            bump,
            format_args!("Sesión bloqueada — {}", self.user.as_str()),
        );
        canvas.draw_text_aligned(
            text,
            user_line,
            title_r,
            theme.text_secondary,
            theme.font_size,
            theme.line_height,
            TextAlign::Center,
        );

        let (_, rest) = rest.split_top(12.0);
        let (input_r, rest) = rest.split_top(34.0);
        let input_res = TextInputWidget {
            rect: input_r,
            placeholder: "Contraseña...",
            password_mode: true,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.password);

        let (_, rest) = rest.split_top(12.0);
        let (btn_r, rest) = rest.split_top(34.0);
        let btn_res = ButtonWidget {
            rect: btn_r,
            label: "Desbloquear",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        }
        .show(canvas, text, input, theme);

        if input_res.submitted || btn_res.clicked {
            if self.attempt_unlock() {
                return false;
            }
        } else if input_res.changed && !self.error_msg.is_empty() {
            self.error_msg.clear();
        }

        if !self.error_msg.is_empty() {
            let (_, err_r) = rest.split_top(8.0);
            canvas.draw_text_aligned(
                text,
                self.error_msg.as_str(),
                err_r,
                theme.danger,
                theme.font_size - 1.0,
                theme.line_height,
                TextAlign::Center,
            );
        }

        true
    }
}

fn audit_100_frames_zero_growth() {
    let mut app = LockApp::new(InlineStr::from_str_truncate("demo"), false);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();

    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    let mut app = LockApp::new(InlineStr::from_str_truncate("demo"), false);
    app.password = InlineStr::from_str_truncate("wrong");
    assert!(!app.attempt_unlock());
    assert!(app.password.is_empty());
    assert_eq!(app.error_msg.as_str(), "Contraseña incorrecta");

    app.password = InlineStr::from_str_truncate("testpass");
    assert!(app.attempt_unlock());
    assert!(app.unlocked);
    assert!(app.password.is_empty());
    println!("rx-lock self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }
    if !core_arena::applet_args().any(|a| a == "--native") {
        let cfg = core_ui::ArenaConfig::load_or_default();
        let resolved = core_ui::config::resolve_screen_locker_cmd(cfg.screen_locker.as_str());
        let is_self = std::path::Path::new(&resolved)
            .file_name()
            .and_then(|n| n.to_str())
            == Some("rx-lock");
        if !is_self
            && std::process::Command::new(&resolved)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .is_ok()
        {
            return;
        }
    }

    let app = LockApp::new(current_username(), true);
    if let Err(err) = run_session_lock_app(app) {
        eprintln!("rx-lock: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_password_sets_error_and_wipes_secret() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut app = LockApp::new(InlineStr::from_str_truncate("kali"), false);

        let mut input = InputState::new();
        input.typed_text.push_str_truncate("bad");
        input.key_enter = true;

        let keep = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(keep);
        assert!(!app.unlocked);
        assert!(app.password.is_empty());
        assert_eq!(app.error_msg.as_str(), "Contraseña incorrecta");
    }

    #[test]
    fn valid_password_unlocks_and_wipes_secret() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(800, 600).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut app = LockApp::new(InlineStr::from_str_truncate("kali"), false);

        let mut input = InputState::new();
        input.typed_text.push_str_truncate("testpass");
        input.key_enter = true;

        let keep = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(!keep);
        assert!(app.unlocked);
        assert!(app.password.is_empty());
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }
}
