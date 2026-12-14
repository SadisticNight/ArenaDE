#![forbid(unsafe_code)]

//! `rx-leave`: ephemeral Wayland session power dialog (`xdg-shell` + `core-ui` + `systemd-logind`).

use core_arena::{Bump, CycleArena};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, RectWidget, SurfaceCanvas, TextEngine,
    Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};
use zbus::blocking::{Connection, Proxy};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum LeaveAction {
    Lock,
    Logout,
    Suspend,
    Reboot,
    PowerOff,
    Cancel,
}

impl LeaveAction {
    const ALL: [Self; 6] = [
        Self::Lock,
        Self::Logout,
        Self::Suspend,
        Self::Reboot,
        Self::PowerOff,
        Self::Cancel,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Lock => "Bloquear",
            Self::Logout => "Cerrar sesión",
            Self::Suspend => "Suspender",
            Self::Reboot => "Reiniciar",
            Self::PowerOff => "Apagar",
            Self::Cancel => "Cancelar",
        }
    }

    fn variant(self) -> ButtonVariant {
        match self {
            Self::PowerOff => ButtonVariant::Danger,
            Self::Lock => ButtonVariant::Accent,
            _ => ButtonVariant::Normal,
        }
    }

    fn logind_method(self) -> Option<(&'static str, bool)> {
        match self {
            Self::Lock => Some(("LockSessions", false)),
            Self::Logout => None,
            Self::Suspend => Some(("Suspend", true)),
            Self::Reboot => Some(("Reboot", true)),
            Self::PowerOff => Some(("PowerOff", true)),
            Self::Cancel => None,
        }
    }
}

struct LeaveApp {
    focus_idx: usize,
    chosen: Option<LeaveAction>,
}

impl LeaveApp {
    fn new() -> Self {
        Self {
            focus_idx: 0,
            chosen: None,
        }
    }

    fn move_focus(&mut self, input: &InputState) {
        let count = LeaveAction::ALL.len();
        if input.key_up {
            self.focus_idx = if self.focus_idx == 0 {
                count - 1
            } else {
                self.focus_idx - 1
            };
        }
        if input.key_down || input.key_tab {
            self.focus_idx = (self.focus_idx + 1) % count;
        }
    }
}

impl XdgAppHandler for LeaveApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        if input.key_escape {
            self.chosen = Some(LeaveAction::Cancel);
            return false;
        }
        self.move_focus(input);

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let panel = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(panel, theme.bg_window, theme.border).draw(canvas, theme);

        let inner = panel.inset(14.0);
        let (header, body) = inner.split_top(28.0);
        canvas.draw_text(
            text,
            "Finalizar sesión",
            header,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let btn_gap = 6.0;
        let btn_h = 32.0;
        let mut y = body.y + 6.0;

        for (idx, action) in LeaveAction::ALL.iter().copied().enumerate() {
            let btn_rect = UiRect::new(body.x, y, body.w, btn_h);
            let res = ButtonWidget {
                rect: btn_rect,
                label: action.label(),
                variant: action.variant(),
                focused: idx == self.focus_idx,
                disabled: false,
            }
            .show(canvas, text, input, theme);

            if res.hovered {
                self.focus_idx = idx;
            }
            if res.clicked {
                self.chosen = Some(action);
                return false;
            }
            y += btn_h + btn_gap;
        }

        true
    }
}

fn spawn_sibling_bin(bin: &str) -> bool {
    let resolved = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin)))
        .filter(|path| path.is_file());
    let mut cmd = match resolved {
        Some(path) => std::process::Command::new(path),
        None => std::process::Command::new(bin),
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

fn stop_flag_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
            std::path::PathBuf::from(home).join(".cache")
        });
    let _ = std::fs::create_dir_all(&base);
    base.join("arenade-session.stop")
}

/// Resolves the LightDM D-Bus seat object path from `XDG_SEAT_PATH`, defaulting to `Seat0`.
fn resolve_lightdm_seat_path(env_val: Option<&str>) -> &str {
    match env_val {
        Some(path) if !path.trim().is_empty() => path.trim(),
        _ => "/org/freedesktop/DisplayManager/Seat0",
    }
}

/// Locks the active LightDM seat via `org.freedesktop.DisplayManager.Seat.Lock()` over system D-Bus.
fn lock_via_lightdm_dbus() -> bool {
    let Ok(conn) = Connection::system() else {
        return false;
    };
    let env_path = std::env::var("XDG_SEAT_PATH").ok();
    let seat_path = resolve_lightdm_seat_path(env_path.as_deref());
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.DisplayManager",
        seat_path,
        "org.freedesktop.DisplayManager.Seat",
    ) else {
        return false;
    };
    proxy.call::<_, _, ()>("Lock", &()).is_ok()
}

fn execute_leave_action(action: LeaveAction) -> Result<(), zbus::Error> {
    if action == LeaveAction::Logout {
        let _ = std::fs::write(stop_flag_path(), b"1\n");
        let _ = std::process::Command::new("pkill")
            .args(["-x", "rx-panel"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        return Ok(());
    }
    if action == LeaveAction::Lock {
        if core_ui::config::spawn_screen_locker() {
            return Ok(());
        }
        if lock_via_lightdm_dbus() {
            return Ok(());
        }
        if spawn_sibling_bin("rx-lock") {
            return Ok(());
        }
    }
    let Some((method, interactive)) = action.logind_method() else {
        return Ok(());
    };
    let conn = Connection::system()?;
    let login = Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    if interactive {
        login.call::<_, _, ()>(method, &(true,))
    } else {
        login.call::<_, _, ()>(method, &())
    }
}

fn run_self_test() {
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(360, 300).unwrap();
    let mut text = TextEngine::new();
    let mut input = InputState::new();
    let theme = Theme::lxqt_dark();
    let mut app = LeaveApp::new();

    input.key_down = true;
    input.key_enter = true;
    let keep = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
    assert!(!keep);
    assert_eq!(app.chosen, Some(LeaveAction::Logout));
    assert_eq!(
        LeaveAction::PowerOff.logind_method(),
        Some(("PowerOff", true))
    );
    println!("rx-leave self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }
    if core_arena::applet_args().any(|a| a == "--logout") {
        if let Err(err) = execute_leave_action(LeaveAction::Logout) {
            eprintln!("rx-leave: logout error: {err}");
            std::process::exit(1);
        }
        return;
    }
    if core_arena::applet_args().any(|a| a == "--lock") {
        if let Err(err) = execute_leave_action(LeaveAction::Lock) {
            eprintln!("rx-leave: lock error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let cfg = XdgWindowConfig {
        title: "Salir — ArenaDE",
        app_id: "rx-leave",
        width: 360,
        height: 300,
        resizable: false,
    };

    let chosen_cell = std::rc::Rc::new(std::cell::Cell::new(None));
    struct RcLeaveApp {
        inner: LeaveApp,
        out: std::rc::Rc<std::cell::Cell<Option<LeaveAction>>>,
    }
    impl XdgAppHandler for RcLeaveApp {
        fn frame(
            &mut self,
            canvas: &mut SurfaceCanvas,
            text: &mut TextEngine,
            input: &InputState,
            theme: &Theme,
            bump: &Bump,
        ) -> bool {
            let cont = self.inner.frame(canvas, text, input, theme, bump);
            if !cont {
                self.out.set(self.inner.chosen);
            }
            cont
        }
    }

    let wrapped = RcLeaveApp {
        inner: LeaveApp::new(),
        out: chosen_cell.clone(),
    };
    if let Err(err) = run_xdg_app(cfg, wrapped) {
        eprintln!("rx-leave: Wayland error: {err}");
        std::process::exit(1);
    }

    if let Some(action) = chosen_cell.get() {
        if let Err(err) = execute_leave_action(action) {
            eprintln!("rx-leave: logind error for {:?}: {err}", action);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_navigation_and_escape_cancel() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(360, 300).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut app = LeaveApp::new();
        let mut input = InputState::new();
        input.key_down = true;
        input.key_down = true;
        let cont = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(cont);
        assert_eq!(app.focus_idx, 1);

        let mut esc_input = InputState::new();
        esc_input.key_escape = true;
        let cont2 = arena.scope(|bump| app.frame(&mut canvas, &mut text, &esc_input, &theme, bump));
        assert!(!cont2);
        assert_eq!(app.chosen, Some(LeaveAction::Cancel));
    }

    #[test]
    fn logind_methods_match_systemd_interface() {
        assert_eq!(
            LeaveAction::Lock.logind_method(),
            Some(("LockSessions", false))
        );
        assert_eq!(LeaveAction::Logout.logind_method(), None);
        assert_eq!(
            LeaveAction::Suspend.logind_method(),
            Some(("Suspend", true))
        );
        assert_eq!(LeaveAction::Reboot.logind_method(), Some(("Reboot", true)));
        assert_eq!(
            LeaveAction::PowerOff.logind_method(),
            Some(("PowerOff", true))
        );
        assert_eq!(LeaveAction::Cancel.logind_method(), None);
    }

    #[test]
    fn lightdm_seat_path_falls_back_to_seat0() {
        assert_eq!(
            resolve_lightdm_seat_path(None),
            "/org/freedesktop/DisplayManager/Seat0"
        );
        assert_eq!(
            resolve_lightdm_seat_path(Some("   ")),
            "/org/freedesktop/DisplayManager/Seat0"
        );
        assert_eq!(
            resolve_lightdm_seat_path(Some("/org/freedesktop/DisplayManager/Seat1")),
            "/org/freedesktop/DisplayManager/Seat1"
        );
    }
}
