#![forbid(unsafe_code)]

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    ButtonVariant, ButtonWidget, CheckboxWidget, InputState, LayerAppHandler, ListItem, ListWidget,
    RectWidget, SurfaceCanvas, TabBarWidget, TextEngine, TextInputWidget, Theme,
    ToggleSwitchWidget, UiRect,
};
use zbus::blocking::Connection;

use crate::nm::{
    activate_connection, add_and_activate_wifi, add_and_activate_wifi_enterprise,
    bluetooth_connect_pan, create_and_activate_gsm, create_hotspot, deactivate_connection,
    delete_connection, poll_network_manager, request_wifi_scan, set_networking_enabled,
    set_wireless_enabled, set_wwan_enabled, unlock_sim_pin, unlock_sim_puk, EapMethod,
    EnterpriseConfig, NetState, WifiApSlot, WifiSecurity,
};
use crate::vpn_import::import_vpn_file;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum FocusField {
    None,
    WifiPass,
    HiddenSsid,
    EapIdentity,
    EapAnon,
    EapCaCert,
    EapClientCert,
    EapPrivKey,
    VpnImportPath,
    SimPin,
    SimPuk,
    GsmApn,
    GsmUser,
    GsmPass,
    HotspotSsid,
    HotspotPass,
}

pub struct NetPopupApp {
    pub state: NetState,
    pub active_tab: usize,
    live_system: bool,
    arena: CycleArena,
    status_msg: InlineStr<96>,

    // Tab 0: Wi-Fi + 802.1X
    wifi_sel: usize,
    wifi_scroll: usize,
    hidden_mode: bool,
    hidden_ssid: InlineStr<64>,
    wifi_pass: InlineStr<128>,
    show_wifi_pass: bool,
    eap_method: EapMethod,
    eap_identity: InlineStr<64>,
    eap_anon: InlineStr<64>,
    eap_ca_cert: InlineStr<128>,
    eap_client_cert: InlineStr<128>,
    eap_priv_key: InlineStr<128>,

    // Tab 1: Conexiones + Import VPN
    conn_sel: usize,
    conn_scroll: usize,
    vpn_import_path: InlineStr<128>,

    // Tab 2: Móvil / BT
    modem_sel: usize,
    modem_scroll: usize,
    bt_sel: usize,
    bt_scroll: usize,
    sim_pin: InlineStr<16>,
    sim_puk: InlineStr<16>,
    gsm_apn: InlineStr<64>,
    gsm_user: InlineStr<48>,
    gsm_pass: InlineStr<48>,

    // Tab 3: Info
    info_sel: usize,
    info_scroll: usize,

    // Tab 4: Hotspot
    hotspot_ssid: InlineStr<64>,
    hotspot_pass: InlineStr<64>,

    focus: FocusField,
}

impl NetPopupApp {
    pub fn new(live_system: bool, initial_tab: usize) -> Self {
        let mut state = NetState::new();
        if live_system {
            if let Ok(conn) = Connection::system() {
                let mut tmp = CycleArena::new();
                let _ = poll_network_manager(&conn, &mut state, &mut tmp);
            }
        }
        Self {
            state,
            active_tab: initial_tab.min(4),
            live_system,
            arena: CycleArena::new(),
            status_msg: InlineStr::new(),
            wifi_sel: 0,
            wifi_scroll: 0,
            hidden_mode: false,
            hidden_ssid: InlineStr::new(),
            wifi_pass: InlineStr::new(),
            show_wifi_pass: false,
            eap_method: EapMethod::Peap,
            eap_identity: InlineStr::new(),
            eap_anon: InlineStr::new(),
            eap_ca_cert: InlineStr::new(),
            eap_client_cert: InlineStr::new(),
            eap_priv_key: InlineStr::new(),
            conn_sel: 0,
            conn_scroll: 0,
            vpn_import_path: InlineStr::new(),
            modem_sel: 0,
            modem_scroll: 0,
            bt_sel: 0,
            bt_scroll: 0,
            sim_pin: InlineStr::new(),
            sim_puk: InlineStr::new(),
            gsm_apn: InlineStr::new(),
            gsm_user: InlineStr::new(),
            gsm_pass: InlineStr::new(),
            info_sel: 0,
            info_scroll: 0,
            hotspot_ssid: InlineStr::from_str_truncate("Hostpot"),
            hotspot_pass: InlineStr::from_str_truncate("arenade1234"),
            focus: FocusField::None,
        }
    }

    pub fn tab_from_arg(arg: &str) -> usize {
        match arg {
            "wifi" => 0,
            "conn" | "connections" | "vpn" => 1,
            "mobile" | "wwan" | "bt" => 2,
            "info" => 3,
            "hotspot" => 4,
            _ => 0,
        }
    }

    pub fn refresh(&mut self) {
        if self.live_system {
            if let Ok(conn) = Connection::system() {
                let mut latest = NetState::new();
                if poll_network_manager(&conn, &mut latest, &mut self.arena).is_ok() {
                    self.state = latest;
                }
            }
        }
    }

    fn set_status(&mut self, msg: &str) {
        self.status_msg = InlineStr::from_str_truncate(msg);
    }

    fn selected_wifi_ap(&self) -> Option<WifiApSlot> {
        self.state
            .wifi_aps
            .iter()
            .nth(self.wifi_sel)
            .map(|(_, ap)| *ap)
    }

    fn connect_selected_wifi(&mut self) {
        if !self.live_system {
            self.set_status("Modo offline");
            return;
        }
        let Ok(conn) = Connection::system() else {
            self.set_status("D-Bus no disponible");
            return;
        };

        if self.hidden_mode {
            let ssid = self.hidden_ssid;
            let pass = self.wifi_pass;
            let dev = self.state.wifi_dev_path;
            if ssid.is_empty() {
                self.set_status("Ingrese el SSID de la red oculta");
                return;
            }
            let sec = if pass.is_empty() {
                WifiSecurity::Open
            } else {
                WifiSecurity::Wpa2Psk
            };
            match add_and_activate_wifi(
                &conn,
                ssid.as_str(),
                pass.as_str(),
                "",
                sec,
                true,
                dev.as_str(),
            ) {
                Ok(()) => {
                    self.set_status("Conectando a red oculta...");
                    self.wifi_pass.clear();
                    self.hidden_mode = false;
                    self.refresh();
                }
                Err(_) => self.set_status("Error al conectar a red oculta"),
            }
            return;
        }

        let Some(ap) = self.selected_wifi_ap() else {
            return;
        };
        if !ap.saved_path.is_empty() {
            match activate_connection(
                &conn,
                ap.saved_path.as_str(),
                ap.dev_path.as_str(),
                ap.ap_path.as_str(),
            ) {
                Ok(()) => {
                    self.set_status("Conectando...");
                    self.refresh();
                }
                Err(_) => self.set_status("Error al activar perfil"),
            }
            return;
        }

        if ap.security == WifiSecurity::Enterprise8021x {
            let ent = EnterpriseConfig {
                method: self.eap_method,
                identity: self.eap_identity.as_str(),
                anon_identity: self.eap_anon.as_str(),
                password: self.wifi_pass.as_str(),
                ca_cert_path: self.eap_ca_cert.as_str(),
                client_cert_path: self.eap_client_cert.as_str(),
                private_key_path: self.eap_priv_key.as_str(),
                private_key_pass: self.wifi_pass.as_str(),
            };
            match add_and_activate_wifi_enterprise(
                &conn,
                ap.ssid.as_str(),
                false,
                ap.dev_path.as_str(),
                ent,
            ) {
                Ok(()) => {
                    self.set_status("Conectando a 802.1X...");
                    self.wifi_pass.clear();
                    self.refresh();
                }
                Err(_) => self.set_status("Error 802.1X al conectar"),
            }
            return;
        }

        if ap.security.needs_password() && self.wifi_pass.is_empty() {
            self.focus = FocusField::WifiPass;
            self.set_status("Ingrese la contraseña Wi-Fi");
            return;
        }

        let pass = self.wifi_pass;
        match add_and_activate_wifi(
            &conn,
            ap.ssid.as_str(),
            pass.as_str(),
            "",
            ap.security,
            false,
            ap.dev_path.as_str(),
        ) {
            Ok(()) => {
                self.set_status("Conectando a Wi-Fi...");
                self.wifi_pass.clear();
                self.refresh();
            }
            Err(_) => self.set_status("Error al conectar a Wi-Fi"),
        }
    }

    fn draw_wifi_tab(
        &mut self,
        area: UiRect,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let (bar_r, rest) = area.split_top(30.0);
        let mut net_en = self.state.networking_enabled;
        let mut wifi_en = self.state.wireless_enabled;

        let t1 = UiRect::new(bar_r.x, bar_r.y + 2.0, 96.0, 26.0);
        if ToggleSwitchWidget::new(t1, "Red")
            .show(canvas, text, input, theme, &mut net_en)
            .toggled
            && self.live_system
        {
            if let Ok(c) = Connection::system() {
                let _ = set_networking_enabled(&c, net_en);
                self.refresh();
            }
        }

        let t2 = UiRect::new(bar_r.x + 102.0, bar_r.y + 2.0, 106.0, 26.0);
        if (ToggleSwitchWidget {
            rect: t2,
            label: "Wi-Fi",
            focused: false,
            disabled: self.state.wifi_dev_path.is_empty(),
        })
        .show(canvas, text, input, theme, &mut wifi_en)
        .toggled
            && self.live_system
        {
            if let Ok(c) = Connection::system() {
                let _ = set_wireless_enabled(&c, wifi_en);
                self.refresh();
            }
        }

        let scan_r = UiRect::new(bar_r.x + bar_r.w - 172.0, bar_r.y, 82.0, 28.0);
        if (ButtonWidget {
            rect: scan_r,
            label: "Escanear",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !self.state.wireless_enabled || self.state.wifi_dev_path.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Ok(c) = Connection::system() {
                let _ = request_wifi_scan(&c, self.state.wifi_dev_path.as_str());
                self.set_status("Escaneando redes Wi-Fi...");
                self.refresh();
            }
        }

        let hid_r = UiRect::new(bar_r.x + bar_r.w - 84.0, bar_r.y, 84.0, 28.0);
        if (ButtonWidget {
            rect: hid_r,
            label: if self.hidden_mode { "Lista" } else { "Oculta" },
            variant: if self.hidden_mode {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: !self.state.wireless_enabled,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.hidden_mode = !self.hidden_mode;
            self.focus = if self.hidden_mode {
                FocusField::HiddenSsid
            } else {
                FocusField::None
            };
        }

        let (_, rest) = rest.split_top(6.0);

        if self.hidden_mode {
            let (ssid_r, rest) = rest.split_top(30.0);
            let r1 = TextInputWidget {
                rect: ssid_r,
                placeholder: "SSID de la red oculta...",
                password_mode: false,
                focused: self.focus == FocusField::HiddenSsid,
            }
            .show(canvas, text, input, theme, bump, &mut self.hidden_ssid);
            if r1.clicked {
                self.focus = FocusField::HiddenSsid;
            }

            let (_, rest) = rest.split_top(6.0);
            let (pass_r, rest) = rest.split_top(30.0);
            let r2 = TextInputWidget {
                rect: pass_r,
                placeholder: "Contraseña (vacío si es abierta)...",
                password_mode: !self.show_wifi_pass,
                focused: self.focus == FocusField::WifiPass,
            }
            .show(canvas, text, input, theme, bump, &mut self.wifi_pass);
            if r2.clicked {
                self.focus = FocusField::WifiPass;
            }
            if r2.submitted {
                self.connect_selected_wifi();
            }

            let (_, rest) = rest.split_top(6.0);
            let (chk_r, rest) = rest.split_top(22.0);
            let _ = CheckboxWidget {
                rect: chk_r,
                label: "Mostrar contraseña",
                focused: false,
                disabled: false,
            }
            .show(canvas, text, input, theme, &mut self.show_wifi_pass);

            let (_, btn_r) = rest.split_top(8.0);
            if (ButtonWidget {
                rect: UiRect::new(btn_r.x, btn_r.y, 140.0, 28.0),
                label: "Conectar",
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: self.hidden_ssid.is_empty(),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.connect_selected_wifi();
            }
            return;
        }

        let selected_ap = self.selected_wifi_ap();
        let is_enterprise = selected_ap.is_some_and(|ap| {
            !ap.active && ap.saved_path.is_empty() && ap.security == WifiSecurity::Enterprise8021x
        });
        let needs_inline_pass = selected_ap.is_some_and(|ap| {
            !ap.active
                && ap.saved_path.is_empty()
                && ap.security.needs_password()
                && ap.security != WifiSecurity::Enterprise8021x
        });
        let bottom_reserve = if is_enterprise {
            210.0
        } else if needs_inline_pass {
            94.0
        } else {
            34.0
        };
        let (list_r, act_r) = rest.split_top((rest.h - bottom_reserve).max(80.0));

        let mut items = ArenaVec::new_in(bump);
        if !self.state.wireless_enabled {
            items.push(ListItem {
                primary: "Wi-Fi desactivado",
                secondary: Some("Active el interruptor Wi-Fi para ver redes"),
            });
        } else if self.state.wifi_aps.is_empty() {
            items.push(ListItem {
                primary: "Sin redes Wi-Fi detectadas",
                secondary: Some("Presione Escanear para buscar"),
            });
        } else {
            for (_, ap) in self.state.wifi_aps.iter() {
                let tag = if ap.active {
                    " [Conectada]"
                } else if !ap.saved_path.is_empty() {
                    " [Guardada]"
                } else {
                    ""
                };
                let band = if ap.freq_mhz >= 5900 {
                    "6G"
                } else if ap.freq_mhz >= 4900 {
                    "5G"
                } else {
                    "2.4G"
                };
                let bars = signal_bars(ap.strength);
                let prim = CycleArena::alloc_fmt(bump, format_args!("{}{}", ap.ssid, tag));
                let sec = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{} {}%  {}  {}",
                        bars,
                        ap.strength,
                        ap.security.label(),
                        band
                    ),
                );
                items.push(ListItem {
                    primary: prim,
                    secondary: Some(sec),
                });
            }
        }

        let list_resp = ListWidget::new(list_r, &items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.wifi_sel,
            &mut self.wifi_scroll,
        );
        if list_resp.activated_index.is_some() {
            self.connect_selected_wifi();
        }

        let (_, mut cur) = act_r.split_top(6.0);
        if is_enterprise {
            let (eap_r, next_r) = cur.split_top(26.0);
            let mw = ((eap_r.w - 12.0) / 3.0).max(60.0);
            for (idx, m) in [EapMethod::Peap, EapMethod::Ttls, EapMethod::Tls]
                .iter()
                .enumerate()
            {
                if (ButtonWidget {
                    rect: UiRect::new(eap_r.x + idx as f32 * (mw + 6.0), eap_r.y, mw, 24.0),
                    label: m.label(),
                    variant: if self.eap_method == *m {
                        ButtonVariant::Accent
                    } else {
                        ButtonVariant::Normal
                    },
                    focused: false,
                    disabled: false,
                })
                .show(canvas, text, input, theme)
                .clicked
                {
                    self.eap_method = *m;
                }
            }

            let (_, next_r) = next_r.split_top(4.0);
            let (id_r, next_r) = next_r.split_top(28.0);
            let r_id = TextInputWidget {
                rect: id_r,
                placeholder: "Identidad 802.1X (usuario@dominio)",
                password_mode: false,
                focused: self.focus == FocusField::EapIdentity,
            }
            .show(canvas, text, input, theme, bump, &mut self.eap_identity);
            if r_id.clicked {
                self.focus = FocusField::EapIdentity;
            }

            let (_, next_r) = next_r.split_top(4.0);
            let (anon_r, next_r) = next_r.split_top(28.0);
            let r_an = TextInputWidget {
                rect: anon_r,
                placeholder: "Identidad anónima (opcional)",
                password_mode: false,
                focused: self.focus == FocusField::EapAnon,
            }
            .show(canvas, text, input, theme, bump, &mut self.eap_anon);
            if r_an.clicked {
                self.focus = FocusField::EapAnon;
            }

            let (_, next_r) = next_r.split_top(4.0);
            let (ca_r, next_r) = next_r.split_top(28.0);
            let r_ca = TextInputWidget {
                rect: ca_r,
                placeholder: "Ruta Certificado CA (opcional, .pem/.crt)",
                password_mode: false,
                focused: self.focus == FocusField::EapCaCert,
            }
            .show(canvas, text, input, theme, bump, &mut self.eap_ca_cert);
            if r_ca.clicked {
                self.focus = FocusField::EapCaCert;
            }

            if self.eap_method == EapMethod::Tls {
                let (_, next_r) = next_r.split_top(4.0);
                let (cc_r, next_r) = next_r.split_top(28.0);
                let hw = (cc_r.w - 6.0) * 0.5;
                let r_cc = TextInputWidget {
                    rect: UiRect::new(cc_r.x, cc_r.y, hw, cc_r.h),
                    placeholder: "Cert. Cliente",
                    password_mode: false,
                    focused: self.focus == FocusField::EapClientCert,
                }
                .show(canvas, text, input, theme, bump, &mut self.eap_client_cert);
                if r_cc.clicked {
                    self.focus = FocusField::EapClientCert;
                }
                let r_pk = TextInputWidget {
                    rect: UiRect::new(cc_r.x + hw + 6.0, cc_r.y, hw, cc_r.h),
                    placeholder: "Clave Privada",
                    password_mode: false,
                    focused: self.focus == FocusField::EapPrivKey,
                }
                .show(canvas, text, input, theme, bump, &mut self.eap_priv_key);
                if r_pk.clicked {
                    self.focus = FocusField::EapPrivKey;
                }
                let (_, next_r) = next_r.split_top(4.0);
                let (pw_r, next_r) = next_r.split_top(28.0);
                let r_pw = TextInputWidget {
                    rect: pw_r,
                    placeholder: "Contraseña clave privada",
                    password_mode: !self.show_wifi_pass,
                    focused: self.focus == FocusField::WifiPass,
                }
                .show(canvas, text, input, theme, bump, &mut self.wifi_pass);
                if r_pw.clicked {
                    self.focus = FocusField::WifiPass;
                }
                let (_, next_r) = next_r.split_top(4.0);
                cur = next_r;
            } else {
                let (_, next_r) = next_r.split_top(4.0);
                let (pw_r, next_r) = next_r.split_top(28.0);
                let r_pw = TextInputWidget {
                    rect: pw_r,
                    placeholder: "Contraseña 802.1X",
                    password_mode: !self.show_wifi_pass,
                    focused: self.focus == FocusField::WifiPass,
                }
                .show(canvas, text, input, theme, bump, &mut self.wifi_pass);
                if r_pw.clicked {
                    self.focus = FocusField::WifiPass;
                }
                let (_, next_r) = next_r.split_top(4.0);
                cur = next_r;
            }
        } else if needs_inline_pass {
            let (pass_r, next_r) = cur.split_top(28.0);
            let ti = TextInputWidget {
                rect: pass_r,
                placeholder: "Contraseña Wi-Fi...",
                password_mode: !self.show_wifi_pass,
                focused: self.focus == FocusField::WifiPass,
            }
            .show(canvas, text, input, theme, bump, &mut self.wifi_pass);
            if ti.clicked {
                self.focus = FocusField::WifiPass;
            }
            if ti.submitted {
                self.connect_selected_wifi();
            }
            let (_, next_r) = next_r.split_top(4.0);
            let (chk_r, next_r) = next_r.split_top(22.0);
            let _ = CheckboxWidget {
                rect: chk_r,
                label: "Mostrar contraseña",
                focused: false,
                disabled: false,
            }
            .show(canvas, text, input, theme, &mut self.show_wifi_pass);
            let (_, next_r) = next_r.split_top(4.0);
            cur = next_r;
        }

        let is_active = selected_ap.is_some_and(|a| a.active);
        let has_saved = selected_ap.is_some_and(|a| !a.saved_path.is_empty());
        let btn_w = ((cur.w - 12.0) / 3.0).max(70.0);

        if (ButtonWidget {
            rect: UiRect::new(cur.x, cur.y, btn_w, 28.0),
            label: "Conectar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: selected_ap.is_none() || is_active,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.connect_selected_wifi();
        }

        if (ButtonWidget {
            rect: UiRect::new(cur.x + btn_w + 6.0, cur.y, btn_w, 28.0),
            label: "Desconectar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !is_active,
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(ap) = selected_ap {
                let ac_path = self
                    .state
                    .conns
                    .iter()
                    .find(|(_, c)| c.id == ap.ssid)
                    .map(|(_, ac)| ac.path);
                if let Some(path) = ac_path {
                    if let Ok(conn) = Connection::system() {
                        let _ = deactivate_connection(&conn, path.as_str());
                        self.set_status("Desconectado");
                        self.refresh();
                    }
                }
            }
        }

        if (ButtonWidget {
            rect: UiRect::new(cur.x + (btn_w + 6.0) * 2.0, cur.y, btn_w, 28.0),
            label: "Olvidar",
            variant: ButtonVariant::Danger,
            focused: false,
            disabled: !has_saved,
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(ap) = selected_ap {
                if let Ok(conn) = Connection::system() {
                    let _ = delete_connection(&conn, ap.saved_path.as_str());
                    self.set_status("Red olvidada");
                    self.refresh();
                }
            }
        }
    }

    fn draw_connections_tab(
        &mut self,
        area: UiRect,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let (list_r, rest) = area.split_top((area.h - 106.0).max(80.0));
        let mut items = ArenaVec::new_in(bump);

        let mut count = 0usize;
        for (_, s) in self.state.saved.iter() {
            if s.kind.as_str() == "802-11-wireless" {
                continue;
            }
            count += 1;
            let status = if s.active { "Activa" } else { "Inactiva" };
            let prim = CycleArena::alloc_fmt(bump, format_args!("{} [{}]", s.id, s.kind));
            let sec = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{}  •  Autoconnect: {}",
                    status,
                    if s.autoconnect { "Sí" } else { "No" }
                ),
            );
            items.push(ListItem {
                primary: prim,
                secondary: Some(sec),
            });
        }

        if count == 0 {
            items.push(ListItem {
                primary: "Sin perfiles Ethernet / VPN / Virtual",
                secondary: Some("Importe un .ovpn / .conf abajo o cree un perfil"),
            });
        }

        let _ = ListWidget::new(list_r, &items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.conn_sel,
            &mut self.conn_scroll,
        );

        let selected_conn = self
            .state
            .saved
            .iter()
            .filter(|(_, s)| s.kind.as_str() != "802-11-wireless")
            .nth(self.conn_sel)
            .map(|(_, s)| *s);

        let (_, act_r) = rest.split_top(6.0);
        let (btn_row, rest) = act_r.split_top(30.0);
        let btn_w = ((btn_row.w - 12.0) / 3.0).max(70.0);
        let is_active = selected_conn.is_some_and(|c| c.active);

        if (ButtonWidget {
            rect: UiRect::new(btn_row.x, btn_row.y, btn_w, 28.0),
            label: "Conectar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: selected_conn.is_none() || is_active,
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(s) = selected_conn {
                if let Ok(conn) = Connection::system() {
                    let _ = activate_connection(&conn, s.path.as_str(), "/", "/");
                    self.set_status("Activando conexión...");
                    self.refresh();
                }
            }
        }

        if (ButtonWidget {
            rect: UiRect::new(btn_row.x + btn_w + 6.0, btn_row.y, btn_w, 28.0),
            label: "Desconectar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !is_active,
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(s) = selected_conn {
                if let Ok(conn) = Connection::system() {
                    let _ = deactivate_connection(&conn, s.active_path.as_str());
                    self.set_status("Conexión desactivada");
                    self.refresh();
                }
            }
        }

        if (ButtonWidget {
            rect: UiRect::new(btn_row.x + (btn_w + 6.0) * 2.0, btn_row.y, btn_w, 28.0),
            label: "Eliminar",
            variant: ButtonVariant::Danger,
            focused: false,
            disabled: selected_conn.is_none(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(s) = selected_conn {
                if let Ok(conn) = Connection::system() {
                    let _ = delete_connection(&conn, s.path.as_str());
                    self.set_status("Perfil eliminado");
                    self.refresh();
                }
            }
        }

        let (_, rest) = rest.split_top(8.0);
        let (lbl_r, rest) = rest.split_top(18.0);
        canvas.draw_text(
            text,
            "Importar VPN (.ovpn / WireGuard .conf)",
            lbl_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );
        let (_, imp_r) = rest.split_top(4.0);
        let in_w = (imp_r.w - 116.0).max(120.0);
        let r_imp = TextInputWidget {
            rect: UiRect::new(imp_r.x, imp_r.y, in_w, 28.0),
            placeholder: "/ruta/al/archivo.ovpn o wg0.conf",
            password_mode: false,
            focused: self.focus == FocusField::VpnImportPath,
        }
        .show(canvas, text, input, theme, bump, &mut self.vpn_import_path);
        if r_imp.clicked {
            self.focus = FocusField::VpnImportPath;
        }
        if (ButtonWidget {
            rect: UiRect::new(imp_r.x + in_w + 6.0, imp_r.y, 110.0, 28.0),
            label: "Importar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.vpn_import_path.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Ok(conn) = Connection::system() {
                match import_vpn_file(&conn, self.vpn_import_path.as_str()) {
                    Ok(msg) => {
                        self.set_status(&msg);
                        self.vpn_import_path.clear();
                        self.refresh();
                    }
                    Err(e) => self.set_status(&e),
                }
            }
        }
    }

    fn draw_mobile_bt_tab(
        &mut self,
        area: UiRect,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let (top_r, rest) = area.split_top(26.0);
        let mut wwan_en = self.state.wwan_enabled;
        if (ToggleSwitchWidget {
            rect: UiRect::new(top_r.x, top_r.y, 190.0, 24.0),
            label: "Banda ancha móvil",
            focused: false,
            disabled: self.state.modems.is_empty(),
        })
        .show(canvas, text, input, theme, &mut wwan_en)
        .toggled
            && self.live_system
        {
            if let Ok(c) = Connection::system() {
                let _ = set_wwan_enabled(&c, wwan_en);
                self.refresh();
            }
        }

        let (_, rest) = rest.split_top(4.0);
        let (modem_list_r, rest) = rest.split_top(86.0);
        let mut m_items = ArenaVec::new_in(bump);
        if self.state.modems.is_empty() {
            m_items.push(ListItem {
                primary: "Sin módems WWAN detectados",
                secondary: Some("ModemManager no reporta dispositivos"),
            });
        } else {
            for (_, m) in self.state.modems.iter() {
                let prim = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{} ({})",
                        if m.model.is_empty() {
                            "Módem"
                        } else {
                            m.model.as_str()
                        },
                        m.state_label
                    ),
                );
                let sec = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "Op: {}  Señal: {}%  SIM: {}",
                        if m.operator.is_empty() {
                            "-"
                        } else {
                            m.operator.as_str()
                        },
                        m.signal,
                        m.unlock_required
                    ),
                );
                m_items.push(ListItem {
                    primary: prim,
                    secondary: Some(sec),
                });
            }
        }
        let _ = ListWidget::new(modem_list_r, &m_items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.modem_sel,
            &mut self.modem_scroll,
        );

        let selected_modem = self
            .state
            .modems
            .iter()
            .nth(self.modem_sel)
            .map(|(_, m)| *m);
        let (_, mut cur) = rest.split_top(6.0);

        if let Some(m) = selected_modem {
            if m.unlock_required.as_str() != "none" && !m.sim_path.is_empty() {
                let (sim_r, next_r) = cur.split_top(28.0);
                let is_puk = m.unlock_required.as_str().contains("puk");
                let pin_w = if is_puk {
                    (sim_r.w - 116.0) * 0.5
                } else {
                    sim_r.w - 110.0
                };
                let r_pin = TextInputWidget {
                    rect: UiRect::new(sim_r.x, sim_r.y, pin_w, 28.0),
                    placeholder: "PIN SIM",
                    password_mode: true,
                    focused: self.focus == FocusField::SimPin,
                }
                .show(canvas, text, input, theme, bump, &mut self.sim_pin);
                if r_pin.clicked {
                    self.focus = FocusField::SimPin;
                }
                if is_puk {
                    let r_puk = TextInputWidget {
                        rect: UiRect::new(sim_r.x + pin_w + 4.0, sim_r.y, pin_w, 28.0),
                        placeholder: "PUK",
                        password_mode: true,
                        focused: self.focus == FocusField::SimPuk,
                    }
                    .show(canvas, text, input, theme, bump, &mut self.sim_puk);
                    if r_puk.clicked {
                        self.focus = FocusField::SimPuk;
                    }
                }
                if (ButtonWidget {
                    rect: UiRect::new(sim_r.x + sim_r.w - 104.0, sim_r.y, 104.0, 28.0),
                    label: "Desbloquear",
                    variant: ButtonVariant::Accent,
                    focused: false,
                    disabled: self.sim_pin.is_empty(),
                })
                .show(canvas, text, input, theme)
                .clicked
                    && self.live_system
                {
                    if let Ok(conn) = Connection::system() {
                        let res = if is_puk {
                            unlock_sim_puk(
                                &conn,
                                m.sim_path.as_str(),
                                self.sim_puk.as_str(),
                                self.sim_pin.as_str(),
                            )
                        } else {
                            unlock_sim_pin(&conn, m.sim_path.as_str(), self.sim_pin.as_str())
                        };
                        match res {
                            Ok(()) => {
                                self.set_status("SIM desbloqueada");
                                self.sim_pin.clear();
                                self.sim_puk.clear();
                                self.refresh();
                            }
                            Err(_) => self.set_status("PIN/PUK incorrecto"),
                        }
                    }
                }
                let (_, next_r) = next_r.split_top(6.0);
                cur = next_r;
            }
        }

        // APN creation row
        let (apn_r, rest) = cur.split_top(28.0);
        let third = ((apn_r.w - 12.0) / 3.0).max(70.0);
        let r_apn = TextInputWidget {
            rect: UiRect::new(apn_r.x, apn_r.y, third, 28.0),
            placeholder: "APN (ej. internet)",
            password_mode: false,
            focused: self.focus == FocusField::GsmApn,
        }
        .show(canvas, text, input, theme, bump, &mut self.gsm_apn);
        if r_apn.clicked {
            self.focus = FocusField::GsmApn;
        }
        let r_usr = TextInputWidget {
            rect: UiRect::new(apn_r.x + third + 6.0, apn_r.y, third, 28.0),
            placeholder: "Usuario GSM",
            password_mode: false,
            focused: self.focus == FocusField::GsmUser,
        }
        .show(canvas, text, input, theme, bump, &mut self.gsm_user);
        if r_usr.clicked {
            self.focus = FocusField::GsmUser;
        }
        let r_pwd = TextInputWidget {
            rect: UiRect::new(apn_r.x + (third + 6.0) * 2.0, apn_r.y, third, 28.0),
            placeholder: "Clave GSM",
            password_mode: true,
            focused: self.focus == FocusField::GsmPass,
        }
        .show(canvas, text, input, theme, bump, &mut self.gsm_pass);
        if r_pwd.clicked {
            self.focus = FocusField::GsmPass;
        }

        let (_, rest) = rest.split_top(4.0);
        let (gsm_btn_r, rest) = rest.split_top(28.0);
        if (ButtonWidget {
            rect: UiRect::new(gsm_btn_r.x, gsm_btn_r.y, 140.0, 26.0),
            label: "Conectar APN",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.gsm_apn.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Ok(conn) = Connection::system() {
                match create_and_activate_gsm(
                    &conn,
                    self.gsm_apn.as_str(),
                    self.gsm_apn.as_str(),
                    self.gsm_user.as_str(),
                    self.gsm_pass.as_str(),
                    self.sim_pin.as_str(),
                ) {
                    Ok(()) => {
                        self.set_status("Conectando GSM...");
                        self.refresh();
                    }
                    Err(_) => self.set_status("Error al activar GSM"),
                }
            }
        }

        // Bluetooth PAN
        let (_, rest) = rest.split_top(8.0);
        let (bt_lbl, rest) = rest.split_top(18.0);
        canvas.draw_text(
            text,
            "Bluetooth PAN (BlueZ)",
            bt_lbl,
            theme.text_secondary,
            theme.font_size - 1.0,
        );
        let (_, rest) = rest.split_top(4.0);
        let (bt_list_r, bt_act_r) = rest.split_top((rest.h - 32.0).max(60.0));
        let mut bt_items = ArenaVec::new_in(bump);
        if self.state.bt_devices.is_empty() {
            bt_items.push(ListItem {
                primary: "Sin dispositivos Bluetooth PAN",
                secondary: Some("Empareje un teléfono con compartir red"),
            });
        } else {
            for (_, b) in self.state.bt_devices.iter() {
                let prim = CycleArena::alloc_fmt(bump, format_args!("{} ({})", b.name, b.address));
                let sec = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "Emparejado: {}  •  Conectado: {}",
                        if b.paired { "Sí" } else { "No" },
                        if b.connected { "Sí" } else { "No" }
                    ),
                );
                bt_items.push(ListItem {
                    primary: prim,
                    secondary: Some(sec),
                });
            }
        }
        let _ = ListWidget::new(bt_list_r, &bt_items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.bt_sel,
            &mut self.bt_scroll,
        );

        let selected_bt = self
            .state
            .bt_devices
            .iter()
            .nth(self.bt_sel)
            .map(|(_, b)| *b);
        let (_, bt_btn_r) = bt_act_r.split_top(4.0);
        if (ButtonWidget {
            rect: UiRect::new(bt_btn_r.x, bt_btn_r.y, 160.0, 26.0),
            label: "Conectar PAN",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: selected_bt.is_none(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Some(b) = selected_bt {
                if let Ok(conn) = Connection::system() {
                    match bluetooth_connect_pan(
                        &conn,
                        b.dev_path.as_str(),
                        b.address.as_str(),
                        b.name.as_str(),
                        b.paired,
                    ) {
                        Ok(()) => {
                            self.set_status("Bluetooth PAN conectado");
                            self.refresh();
                        }
                        Err(_) => self.set_status("Error al conectar Bluetooth PAN"),
                    }
                }
            }
        }
    }

    fn draw_info_tab(
        &mut self,
        area: UiRect,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let mut items = ArenaVec::new_in(bump);

        let global_sec = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Estado: {}  •  Internet: {}",
                self.state.connectivity.label(),
                self.state.portal.label()
            ),
        );
        items.push(ListItem {
            primary: "Resumen de Red",
            secondary: Some(global_sec),
        });

        for (_, ac) in self.state.conns.iter() {
            let hdr =
                CycleArena::alloc_fmt(bump, format_args!("{} ({} - {})", ac.id, ac.dev, ac.kind));
            let ip_line = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "IPv4: {}  GW: {}",
                    if ac.ip4.is_empty() {
                        "-"
                    } else {
                        ac.ip4.as_str()
                    },
                    if ac.gateway4.is_empty() {
                        "-"
                    } else {
                        ac.gateway4.as_str()
                    }
                ),
            );
            items.push(ListItem {
                primary: hdr,
                secondary: Some(ip_line),
            });

            let dns_line = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "DNS: {}  •  IPv6: {}",
                    if ac.dns4.is_empty() {
                        "-"
                    } else {
                        ac.dns4.as_str()
                    },
                    if ac.ip6.is_empty() {
                        "-"
                    } else {
                        ac.ip6.as_str()
                    }
                ),
            );
            let hw_line = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "MAC: {}  Driver: {}  {} Mbps",
                    if ac.hw_addr.is_empty() {
                        "-"
                    } else {
                        ac.hw_addr.as_str()
                    },
                    if ac.driver.is_empty() {
                        "-"
                    } else {
                        ac.driver.as_str()
                    },
                    ac.speed_mbps
                ),
            );
            items.push(ListItem {
                primary: dns_line,
                secondary: Some(hw_line),
            });
        }

        for (_, dev) in self.state.devices.iter() {
            let prim = CycleArena::alloc_fmt(
                bump,
                format_args!("Dispositivo: {} [{}]", dev.iface, dev.kind),
            );
            let sec = CycleArena::alloc_fmt(
                bump,
                format_args!("Estado: {}  MAC: {}", dev.state_label, dev.hw_addr),
            );
            items.push(ListItem {
                primary: prim,
                secondary: Some(sec),
            });
        }

        let _ = ListWidget::new(area, &items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.info_sel,
            &mut self.info_scroll,
        );
    }

    fn draw_hotspot_tab(
        &mut self,
        area: UiRect,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let (lbl1, rest) = area.split_top(20.0);
        canvas.draw_text(
            text,
            "Crear Punto de Acceso Wi-Fi (Hotspot)",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );

        let (_, rest) = rest.split_top(8.0);
        let (ssid_r, rest) = rest.split_top(32.0);
        let r1 = TextInputWidget {
            rect: ssid_r,
            placeholder: "Nombre de red (SSID)",
            password_mode: false,
            focused: self.focus == FocusField::HotspotSsid,
        }
        .show(canvas, text, input, theme, bump, &mut self.hotspot_ssid);
        if r1.clicked {
            self.focus = FocusField::HotspotSsid;
        }

        let (_, rest) = rest.split_top(8.0);
        let (pass_r, rest) = rest.split_top(32.0);
        let r2 = TextInputWidget {
            rect: pass_r,
            placeholder: "Contraseña WPA2 (mín. 8 caracteres)",
            password_mode: false,
            focused: self.focus == FocusField::HotspotPass,
        }
        .show(canvas, text, input, theme, bump, &mut self.hotspot_pass);
        if r2.clicked {
            self.focus = FocusField::HotspotPass;
        }

        let (_, rest) = rest.split_top(12.0);
        let (btn_r, _) = rest.split_top(32.0);
        let valid = !self.hotspot_ssid.is_empty() && self.hotspot_pass.len() >= 8;

        if (ButtonWidget {
            rect: UiRect::new(btn_r.x, btn_r.y, 160.0, 30.0),
            label: "Iniciar Hotspot",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: !valid || self.state.wifi_dev_path.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.live_system
        {
            if let Ok(conn) = Connection::system() {
                match create_hotspot(
                    &conn,
                    self.hotspot_ssid.as_str(),
                    self.hotspot_pass.as_str(),
                    self.state.wifi_dev_path.as_str(),
                ) {
                    Ok(()) => {
                        self.set_status("Hotspot iniciado");
                        self.refresh();
                    }
                    Err(_) => self.set_status("Error al iniciar Hotspot"),
                }
            }
        }
    }
}

impl LayerAppHandler for NetPopupApp {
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

        let inner = root.inset(12.0);
        let (hdr, rest) = inner.split_top(24.0);
        let title_str = self.state.summary_in(bump);
        canvas.draw_text(
            text,
            title_str,
            hdr,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (_, rest) = rest.split_top(4.0);
        let (tabs_r, rest) = rest.split_top(28.0);
        let (tabs_r, edit_r) = tabs_r.split_left(tabs_r.w - 80.0);
        let tabs = ["Wi-Fi", "VPN/Eth", "Móvil/BT", "Info", "Hotspot"];
        let prev_tab = self.active_tab;
        let _ =
            TabBarWidget::new(tabs_r, &tabs).show(canvas, text, input, theme, &mut self.active_tab);
        if self.active_tab != prev_tab {
            self.focus = FocusField::None;
            self.status_msg.clear();
        }

        if (ButtonWidget {
            rect: edit_r.inset(2.0),
            label: "Editar…",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !self.live_system,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            match crate::connection_editor().spawn() {
                Ok(_) => return false,
                Err(err) => {
                    eprintln!("rx-net: editor nativo: {err}");
                    self.set_status("No se pudo abrir el editor nativo");
                }
            }
        }

        let (_, rest) = rest.split_top(8.0);
        let (body_r, footer_r) = rest.split_top((rest.h - 56.0).max(120.0));

        match self.active_tab {
            0 => self.draw_wifi_tab(body_r, canvas, text, input, theme, bump),
            1 => self.draw_connections_tab(body_r, canvas, text, input, theme, bump),
            2 => self.draw_mobile_bt_tab(body_r, canvas, text, input, theme, bump),
            3 => self.draw_info_tab(body_r, canvas, text, input, theme, bump),
            _ => self.draw_hotspot_tab(body_r, canvas, text, input, theme, bump),
        }

        let (status_r, btn_row) = footer_r.split_top(18.0);
        if !self.status_msg.is_empty() {
            canvas.draw_text(
                text,
                self.status_msg.as_str(),
                status_r,
                theme.text_secondary,
                theme.font_size - 1.0,
            );
        }

        let btn_y = btn_row.y + 6.0;
        let btn_h = 30.0;
        let btn_w = ((inner.w - 8.0) * 0.5).max(80.0);
        if (ButtonWidget {
            rect: UiRect::new(inner.x, btn_y, btn_w, btn_h),
            label: "Actualizar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.refresh();
            self.set_status("Actualizado");
        }
        !(ButtonWidget {
            rect: UiRect::new(inner.x + btn_w + 8.0, btn_y, btn_w, btn_h),
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

fn signal_bars(strength: u8) -> &'static str {
    match strength {
        0..=20 => "▂",
        21..=45 => "▂▄",
        46..=75 => "▂▄▆",
        _ => "▂▄▆█",
    }
}
