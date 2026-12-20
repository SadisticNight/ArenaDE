#![forbid(unsafe_code)]

use std::collections::HashMap;

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    run_layer_app, Anchor, ButtonVariant, ButtonWidget, CheckboxWidget, InputState,
    KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig, RectWidget, SurfaceCanvas,
    TextEngine, TextInputWidget, Theme, UiRect,
};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

pub struct SecretAgentService;

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl SecretAgentService {
    #[allow(clippy::too_many_arguments)]
    async fn get_secrets(
        &self,
        connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: OwnedObjectPath,
        setting_name: String,
        hints: Vec<String>,
        flags: u32,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<HashMap<String, HashMap<String, OwnedValue>>> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.NetworkManager").await?;
        let allow_interaction = (flags & 0x1) != 0 || (flags & 0x2) != 0;
        if !allow_interaction {
            return Err(zbus::fdo::Error::Failed(
                "No stored secrets and interaction not allowed".into(),
            ));
        }

        let conn_id = connection
            .get("connection")
            .and_then(|c| c.get("id"))
            .and_then(|v| v.downcast_ref::<&str>().ok())
            .unwrap_or("Network");

        let hint = hints.first().map(String::as_str).unwrap_or("password");

        let out = core_ui::applet_command("rx-net")
            .args(["--secret-prompt", conn_id, &setting_name, hint])
            .output()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        if !out.status.success() {
            return Err(zbus::fdo::Error::Failed("User canceled".into()));
        }

        let secret = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if secret.is_empty() {
            return Err(zbus::fdo::Error::Failed("Empty secret".into()));
        }

        let mut inner: HashMap<String, OwnedValue> = HashMap::new();
        if setting_name == "vpn" {
            let mut vpn_secrets: HashMap<String, String> = HashMap::new();
            let key = if hint.is_empty() { "password" } else { hint };
            vpn_secrets.insert(key.to_string(), secret);
            if let Ok(val) = OwnedValue::try_from(Value::from(vpn_secrets)) {
                inner.insert("secrets".into(), val);
            }
        } else {
            let key = match setting_name.as_str() {
                "802-11-wireless-security" => {
                    let is_wep = connection
                        .get("802-11-wireless-security")
                        .and_then(|s| s.get("key-mgmt"))
                        .and_then(|v| v.downcast_ref::<&str>().ok())
                        == Some("none");
                    if is_wep {
                        "wep-key0"
                    } else {
                        "psk"
                    }
                }
                "802-1x" => "password",
                "gsm" => {
                    if hint.contains("pin") {
                        "pin"
                    } else {
                        "password"
                    }
                }
                _ => hint,
            };
            if let Ok(val) = OwnedValue::try_from(Value::from(secret)) {
                inner.insert(key.to_string(), val);
            }
        }

        let mut resp: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
        resp.insert(setting_name, inner);
        Ok(resp)
    }

    async fn cancel_get_secrets(
        &self,
        _connection_path: OwnedObjectPath,
        _setting_name: String,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.NetworkManager").await?;
        Ok(())
    }

    async fn save_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: OwnedObjectPath,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.NetworkManager").await?;
        Ok(())
    }

    async fn delete_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: OwnedObjectPath,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_service(bus, &header, "org.freedesktop.NetworkManager").await?;
        Ok(())
    }
}

pub fn register_secret_agent(conn: &Connection) -> zbus::Result<()> {
    conn.object_server().at(
        "/org/freedesktop/NetworkManager/SecretAgent",
        SecretAgentService,
    )?;
    let agent_mgr = Proxy::new(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager/AgentManager",
        "org.freedesktop.NetworkManager.AgentManager",
    )?;
    // 0x1 = NM_SECRET_AGENT_CAPABILITY_VPN_HINTS
    agent_mgr.call::<_, _, ()>("RegisterWithCapabilities", &("org.arenade.rx-net", 0x1u32))
}

pub struct SecretPromptApp {
    conn_name: InlineStr<64>,
    setting_name: InlineStr<40>,
    hint: InlineStr<40>,
    secret: InlineStr<128>,
    show_secret: bool,
    submitted_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SecretPromptApp {
    pub fn new(
        conn_name: &str,
        setting_name: &str,
        hint: &str,
        submitted_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            conn_name: InlineStr::from_str_truncate(conn_name),
            setting_name: InlineStr::from_str_truncate(setting_name),
            hint: InlineStr::from_str_truncate(hint),
            secret: InlineStr::new(),
            show_secret: false,
            submitted_flag,
        }
    }

    fn accept(&self) {
        println!("{}", self.secret.as_str());
        self.submitted_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl LayerAppHandler for SecretPromptApp {
    fn on_tick(&mut self) -> bool {
        false
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(14.0);
        let (title_r, rest) = inner.split_top(24.0);
        let title = CycleArena::alloc_fmt(
            bump,
            format_args!("Autenticación requerida: {}", self.conn_name.as_str()),
        );
        canvas.draw_text(
            text,
            title,
            title_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (_, rest) = rest.split_top(4.0);
        let (sub_r, rest) = rest.split_top(20.0);
        let sub = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Ingrese {} ({})",
                self.hint.as_str(),
                self.setting_name.as_str()
            ),
        );
        canvas.draw_text(
            text,
            sub,
            sub_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let (_, rest) = rest.split_top(8.0);
        let (input_r, rest) = rest.split_top(34.0);
        let ti = TextInputWidget {
            rect: input_r,
            placeholder: "Contraseña / secreto...",
            password_mode: !self.show_secret,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.secret);

        if ti.submitted && !self.secret.is_empty() {
            self.accept();
            return false;
        }

        let (_, rest) = rest.split_top(8.0);
        let (chk_r, rest) = rest.split_top(24.0);
        let _ = CheckboxWidget {
            rect: chk_r,
            label: "Mostrar contraseña",
            focused: false,
            disabled: false,
        }
        .show(canvas, text, input, theme, &mut self.show_secret);

        let (_, footer_r) = rest.split_top((rest.h - 36.0).max(4.0));
        let btn_w = ((inner.w - 8.0) * 0.5).max(80.0);
        if (ButtonWidget {
            rect: UiRect::new(inner.x, footer_r.y, btn_w, 32.0),
            label: "Conectar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.secret.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.accept();
            return false;
        }
        !(ButtonWidget {
            rect: UiRect::new(inner.x + btn_w + 8.0, footer_r.y, btn_w, 32.0),
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

pub fn run_secret_prompt(conn_name: &str, setting_name: &str, hint: &str) -> i32 {
    let cfg = LayerSurfaceConfig {
        namespace: "rx-net-auth",
        layer: Layer::Overlay,
        anchor: Anchor::empty(),
        width: 380,
        height: 196,
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        margin: (0, 0, 0, 0),
        tick_interval: std::time::Duration::from_millis(250),
    };
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let app = SecretPromptApp::new(conn_name, setting_name, hint, flag.clone());
    if let Err(err) = run_layer_app(cfg, app) {
        eprintln!("rx-net: secret prompt Wayland error: {err}");
        return 1;
    }
    if flag.load(std::sync::atomic::Ordering::Relaxed) {
        0
    } else {
        1
    }
}
