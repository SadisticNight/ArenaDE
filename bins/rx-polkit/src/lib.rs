#![forbid(unsafe_code)]

//! `rx-polkit`: PolicyKit1 authentication agent (`zbus` + `xdg-shell` + `core-ui` + `core-arena`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, RectWidget, SurfaceCanvas, TextEngine,
    TextInputWidget, Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};
use zbus::blocking::{connection::Builder as ConnBuilder, Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

const AGENT_PATH: &str = "/org/arenade/PolicyKit1/AuthenticationAgent";
const HELPER_PATH: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

#[derive(Clone, Debug)]
pub struct PolkitRequest {
    action_id: InlineStr<96>,
    message: InlineStr<160>,
    cookie: InlineStr<64>,
    user: InlineStr<32>,
}

pub enum AgentCommand {
    Begin(Box<PolkitRequest>),
    Cancel(InlineStr<64>),
}

struct PolkitAgentIface {
    tx: mpsc::Sender<AgentCommand>,
    wake_tx: Option<mpsc::Sender<()>>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl PolkitAgentIface {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        _icon_name: String,
        _details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedValue>)>,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.PolicyKit1").await?;
        let user_env = std::env::var("USER").unwrap_or_else(|_| "root".into());
        let picked_user = identities
            .iter()
            .find(|(kind, _)| kind == "unix-user")
            .and_then(|(_, props)| props.get("uid"))
            .and_then(|v| u32::try_from(v).ok())
            .map(|uid| {
                if uid == 0 {
                    "root".to_string()
                } else {
                    user_env.clone()
                }
            })
            .unwrap_or(user_env);

        let req = PolkitRequest {
            action_id: InlineStr::from_str_truncate(&action_id),
            message: InlineStr::from_str_truncate(&message),
            cookie: InlineStr::from_str_truncate(&cookie),
            user: InlineStr::from_str_truncate(&picked_user),
        };
        let _ = self.tx.send(AgentCommand::Begin(Box::new(req)));
        if let Some(ref w) = self.wake_tx {
            let _ = w.send(());
        }
        Ok(())
    }

    async fn cancel_authentication(
        &self,
        cookie: String,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.PolicyKit1").await?;
        let _ = self
            .tx
            .send(AgentCommand::Cancel(InlineStr::from_str_truncate(&cookie)));
        if let Some(ref w) = self.wake_tx {
            let _ = w.send(());
        }
        Ok(())
    }
}

fn wipe_inline_secret<const N: usize>(buf: &mut InlineStr<N>) {
    buf.clear();
    while buf.push_char('\0') {}
    buf.clear();
}

struct PolkitDialogApp {
    req: PolkitRequest,
    password: InlineStr<128>,
    focus_idx: usize,
    submitted: Rc<RefCell<Option<InlineStr<128>>>>,
}

impl PolkitDialogApp {
    fn new(req: PolkitRequest, submitted: Rc<RefCell<Option<InlineStr<128>>>>) -> Self {
        Self {
            req,
            password: InlineStr::new(),
            focus_idx: 0,
            submitted,
        }
    }

    fn cancel_and_wipe(&mut self) {
        wipe_inline_secret(&mut self.password);
        *self.submitted.borrow_mut() = None;
    }

    fn accept_and_wipe(&mut self) {
        *self.submitted.borrow_mut() = Some(self.password);
        wipe_inline_secret(&mut self.password);
    }
}

impl XdgAppHandler for PolkitDialogApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            self.cancel_and_wipe();
            return false;
        }
        if input.key_tab {
            self.focus_idx = (self.focus_idx + 1) % 3;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let panel = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(panel, theme.bg_window, theme.border).draw(canvas, theme);

        let inner = panel.inset(14.0);
        let (title_r, rest) = inner.split_top(24.0);
        canvas.draw_text(
            text,
            "Autenticación requerida",
            title_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (msg_r, rest) = rest.split_top(24.0);
        canvas.draw_text(
            text,
            self.req.message.as_str(),
            msg_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let (user_r, rest) = rest.split_top(22.0);
        let user_line = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Usuario: {}  ({})",
                self.req.user.as_str(),
                self.req.action_id.as_str()
            ),
        );
        canvas.draw_text(
            text,
            user_line,
            user_r,
            theme.text_secondary,
            theme.font_size - 1.5,
        );

        let (_, rest) = rest.split_top(8.0);
        let (input_r, rest) = rest.split_top(34.0);
        let pw_res = TextInputWidget {
            rect: input_r,
            placeholder: "Contraseña",
            password_mode: true,
            focused: self.focus_idx == 0,
        }
        .show(canvas, text, input, theme, bump, &mut self.password);
        if pw_res.clicked {
            self.focus_idx = 0;
        }
        if pw_res.submitted {
            self.accept_and_wipe();
            return false;
        }

        let (_, btn_row) = rest.split_top(16.0);
        let btn_w = 116.0;
        let btn_h = 34.0;
        let cancel_r = UiRect::new(
            btn_row.x + btn_row.w - btn_w * 2.0 - 8.0,
            btn_row.y,
            btn_w,
            btn_h,
        );
        let auth_r = UiRect::new(btn_row.x + btn_row.w - btn_w, btn_row.y, btn_w, btn_h);

        let cancel_res = ButtonWidget {
            rect: cancel_r,
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: self.focus_idx == 2,
            disabled: false,
        }
        .show(canvas, text, input, theme);
        if cancel_res.clicked {
            self.cancel_and_wipe();
            return false;
        }

        let auth_res = ButtonWidget {
            rect: auth_r,
            label: "Autenticar",
            variant: ButtonVariant::Accent,
            focused: self.focus_idx == 1,
            disabled: false,
        }
        .show(canvas, text, input, theme);
        if auth_res.clicked {
            self.accept_and_wipe();
            return false;
        }

        true
    }
}

fn submit_to_polkit_helper(req: &PolkitRequest, mut password: InlineStr<128>) -> bool {
    let Ok(mut child) = Command::new(HELPER_PATH)
        .env_clear()
        .arg(req.user.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    else {
        wipe_inline_secret(&mut password);
        return false;
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "{}", req.cookie.as_str());
        let _ = writeln!(stdin, "{}", password.as_str());
    }
    wipe_inline_secret(&mut password);
    child.wait().map(|s| s.success()).unwrap_or(false)
}

fn register_polkit_agent(conn: &Connection) -> zbus::Result<()> {
    let authority = Proxy::new(
        conn,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )?;
    let mut details: HashMap<&str, Value<'_>> = HashMap::new();
    let session_id = std::env::var("XDG_SESSION_ID").unwrap_or_default();
    let kind = if !session_id.is_empty() {
        details.insert("session-id", Value::from(session_id));
        "unix-session"
    } else {
        details.insert("pid", Value::from(std::process::id()));
        details.insert("start-time", Value::from(0u64));
        "unix-process"
    };
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
    authority.call::<_, _, ()>(
        "RegisterAuthenticationAgent",
        &((kind, details), locale.as_str(), AGENT_PATH),
    )
}

fn run_dialog(req: PolkitRequest) {
    let submitted = Rc::new(RefCell::new(None));
    let app = PolkitDialogApp::new(req.clone(), submitted.clone());
    let cfg = XdgWindowConfig {
        title: "Autenticación — ArenaDE",
        app_id: "rx-polkit",
        width: 420,
        height: 210,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(cfg, app) {
        eprintln!("rx-polkit: Wayland error: {err}");
        return;
    }
    let pw_opt = submitted.borrow_mut().take();
    if let Some(pw) = pw_opt {
        let _ = submit_to_polkit_helper(&req, pw);
    }
}

fn run_self_test() {
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(420, 210).unwrap();
    let mut text = TextEngine::new();
    let theme = Theme::lxqt_dark();
    let submitted = Rc::new(RefCell::new(None));
    let req = PolkitRequest {
        action_id: InlineStr::from_str_truncate("org.freedesktop.policykit.exec"),
        message: InlineStr::from_str_truncate("Se requiere autenticación para ejecutar"),
        cookie: InlineStr::from_str_truncate("cookie-123"),
        user: InlineStr::from_str_truncate("demo"),
    };
    let mut app = PolkitDialogApp::new(req, submitted.clone());

    let mut input = InputState::new();
    input.typed_text.push_str_truncate("hunter2");
    input.key_enter = true;
    let keep = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
    assert!(!keep);
    assert!(app.password.is_empty());
    let captured = submitted.borrow_mut().take().unwrap();
    assert_eq!(captured.as_str(), "hunter2");
    println!("rx-polkit self-test ok");
}

pub fn init_on_connection(
    conn: &Connection,
    wake_tx: mpsc::Sender<()>,
) -> Option<mpsc::Receiver<AgentCommand>> {
    let (tx, rx) = mpsc::channel::<AgentCommand>();
    let iface = PolkitAgentIface {
        tx,
        wake_tx: Some(wake_tx),
    };
    if let Err(err) = conn.object_server().at(AGENT_PATH, iface) {
        eprintln!("rx-polkit: failed to export agent object: {err}");
        return None;
    }
    if let Err(err) = register_polkit_agent(conn) {
        eprintln!("rx-polkit: host PolicyKit agent already active ({err}), skipping");
        return None;
    }
    Some(rx)
}

pub fn handle_command(cmd: AgentCommand) {
    match cmd {
        AgentCommand::Begin(req) => run_dialog(*req),
        AgentCommand::Cancel(cookie) => {
            eprintln!("rx-polkit: cancelled auth request {}", cookie.as_str());
        }
    }
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let (tx, rx) = mpsc::channel::<AgentCommand>();
    let iface = PolkitAgentIface { tx, wake_tx: None };
    let conn = match ConnBuilder::system()
        .and_then(|b| b.serve_at(AGENT_PATH, iface))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-polkit: failed to connect system bus: {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = register_polkit_agent(&conn) {
        eprintln!("rx-polkit: host PolicyKit agent already active ({err}), exiting cleanly");
        std::process::exit(0);
    }

    while let Ok(cmd) = rx.recv() {
        handle_command(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_mode_submit_captures_and_wipes_internal_buffer() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(420, 210).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let submitted = Rc::new(RefCell::new(None));
        let req = PolkitRequest {
            action_id: InlineStr::from_str_truncate("org.arenade.test"),
            message: InlineStr::from_str_truncate("Auth required"),
            cookie: InlineStr::from_str_truncate("ck-1"),
            user: InlineStr::from_str_truncate("root"),
        };
        let mut app = PolkitDialogApp::new(req, submitted.clone());

        let mut input = InputState::new();
        input.typed_text.push_str_truncate("s3cr3t");
        let cont = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(cont);
        assert_eq!(app.password.as_str(), "s3cr3t");

        let mut submit_input = InputState::new();
        submit_input.key_enter = true;
        let cont2 =
            arena.scope(|bump| app.frame(&mut canvas, &mut text, &submit_input, &theme, bump));
        assert!(!cont2);
        assert!(app.password.is_empty());
        assert_eq!(submitted.borrow().as_ref().unwrap().as_str(), "s3cr3t");
    }

    #[test]
    fn escape_cancels_without_returning_password() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(420, 210).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let submitted = Rc::new(RefCell::new(None));
        let req = PolkitRequest {
            action_id: InlineStr::from_str_truncate("org.arenade.test"),
            message: InlineStr::from_str_truncate("Auth required"),
            cookie: InlineStr::from_str_truncate("ck-2"),
            user: InlineStr::from_str_truncate("user"),
        };
        let mut app = PolkitDialogApp::new(req, submitted.clone());
        app.password.push_str_truncate("partial");

        let mut input = InputState::new();
        input.key_escape = true;
        let cont = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(!cont);
        assert!(app.password.is_empty());
        assert!(submitted.borrow().is_none());
    }
}
