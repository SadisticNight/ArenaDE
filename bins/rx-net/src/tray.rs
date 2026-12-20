#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use core_arena::{Bump, CycleArena, InlineStr};
use ksni::blocking::TrayMethods;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::MatchRule;

use crate::nm::{
    activate_connection, add_and_activate_wifi, deactivate_connection, poll_network_status,
    set_networking_enabled, set_wireless_enabled, set_wwan_enabled, NetState, NmConnectivityState,
    NmPortalState, WifiSecurity,
};
use crate::secret_agent::register_secret_agent;

pub const POLL_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct NetTray {
    pub state: NetState,
    pub title_cache: InlineStr<96>,
}

impl NetTray {
    pub fn new() -> Self {
        Self {
            state: NetState::new(),
            title_cache: InlineStr::from_str_truncate("Network: Unknown"),
        }
    }

    pub fn refresh_title(&mut self, arena: &mut CycleArena) {
        let state = &self.state;
        let formatted = arena.scope(|bump| InlineStr::from_str_truncate(state.summary_in(bump)));
        self.title_cache = formatted;
    }
}

fn spawn_popup_tab(tab: &str) {
    let _ = core_ui::applet_command("rx-net")
        .args(["--editor", "--tab", tab])
        .spawn();
}

impl ksni::Tray for NetTray {
    fn id(&self) -> String {
        "rx-net".into()
    }

    fn icon_name(&self) -> String {
        self.state.icon_name().into()
    }

    fn title(&self) -> String {
        self.title_cache.as_str().into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut items: Vec<ksni::MenuItem<Self>> = Vec::new();

        // 1. Ethernet Networks (1:1 nm-applet)
        let active_eth = self
            .state
            .conns
            .iter()
            .find(|(_, c)| c.kind.as_str() == "802-3-ethernet")
            .map(|(_, c)| *c);
        let has_eth_saved = self
            .state
            .saved
            .iter()
            .any(|(_, s)| s.kind.as_str() == "802-3-ethernet");

        if active_eth.is_some() || has_eth_saved {
            items.push(
                StandardItem {
                    label: "Ethernet Networks".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
            if let Some(ac) = active_eth {
                let active_path = ac.path.as_str().to_string();
                items.push(
                    CheckmarkItem {
                        label: ac.id.as_str().into(),
                        checked: true,
                        ..Default::default()
                    }
                    .into(),
                );
                items.push(
                    StandardItem {
                        label: "Disconnect".into(),
                        activate: Box::new(move |_| {
                            if let Ok(conn) = Connection::system() {
                                let _ = deactivate_connection(&conn, &active_path);
                            }
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            if has_eth_saved {
                items.push(
                    StandardItem {
                        label: "Available".into(),
                        enabled: false,
                        ..Default::default()
                    }
                    .into(),
                );
                for (_, s) in self
                    .state
                    .saved
                    .iter()
                    .filter(|(_, s)| s.kind.as_str() == "802-3-ethernet" && !s.active)
                    .take(10)
                {
                    let cpath = s.path.as_str().to_string();
                    items.push(
                        StandardItem {
                            label: s.id.as_str().into(),
                            activate: Box::new(move |_| {
                                if let Ok(conn) = Connection::system() {
                                    let _ = activate_connection(&conn, &cpath, "/", "/");
                                }
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                }
            }
        }

        // 2. Wi-Fi Networks (only when adapter present)
        if !self.state.wifi_dev_path.is_empty() {
            items.push(MenuItem::Separator);
            items.push(
                StandardItem {
                    label: "Wi-Fi Networks".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
            if self.state.wireless_enabled {
                items.push(
                    StandardItem {
                        label: "Available Wi-Fi Networks...".into(),
                        activate: Box::new(|_| spawn_popup_tab("wifi")),
                        ..Default::default()
                    }
                    .into(),
                );
                for (_, ap) in self.state.wifi_aps.iter().take(8) {
                    let saved_path = ap.saved_path.as_str().to_string();
                    let dev_path = ap.dev_path.as_str().to_string();
                    let ap_path = ap.ap_path.as_str().to_string();
                    let ssid = ap.ssid.as_str().to_string();
                    let sec = ap.security;
                    let label = format!("{} ({}%)", ap.ssid, ap.strength);
                    items.push(
                        CheckmarkItem {
                            label,
                            checked: ap.active,
                            icon_name: crate::nm::wifi_signal_icon(ap.strength).into(),
                            activate: Box::new(move |_| {
                                if let Ok(conn) = Connection::system() {
                                    if !saved_path.is_empty() {
                                        let _ = activate_connection(
                                            &conn,
                                            &saved_path,
                                            &dev_path,
                                            &ap_path,
                                        );
                                    } else if sec == WifiSecurity::Open {
                                        let _ = add_and_activate_wifi(
                                            &conn, &ssid, "", "", sec, false, &dev_path,
                                        );
                                    } else {
                                        spawn_popup_tab("wifi");
                                    }
                                }
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                }
                items.push(
                    StandardItem {
                        label: "Connect to Hidden Wi-Fi...".into(),
                        activate: Box::new(|_| spawn_popup_tab("wifi")),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }

        // 3. VPN Connections
        let has_vpn_profiles = self
            .state
            .saved
            .iter()
            .any(|(_, s)| matches!(s.kind.as_str(), "vpn" | "wireguard"));
        if has_vpn_profiles {
            items.push(MenuItem::Separator);
            for (_, saved) in self
                .state
                .saved
                .iter()
                .filter(|(_, s)| matches!(s.kind.as_str(), "vpn" | "wireguard"))
                .take(6)
            {
                let active = saved.active;
                let conn_path = saved.path.as_str().to_string();
                let active_path = saved.active_path.as_str().to_string();
                items.push(
                    CheckmarkItem {
                        label: format!("VPN: {}", saved.id),
                        checked: active,
                        activate: Box::new(move |_| {
                            if let Ok(conn) = Connection::system() {
                                if active && !active_path.is_empty() {
                                    let _ = deactivate_connection(&conn, &active_path);
                                } else {
                                    let _ = activate_connection(&conn, &conn_path, "/", "/");
                                }
                            }
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        } else {
            items.push(
                StandardItem {
                    label: "VPN Connections...".into(),
                    activate: Box::new(|_| spawn_popup_tab("conn")),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);

        let net_enabled = self.state.networking_enabled;
        items.push(
            CheckmarkItem {
                label: "Enable Networking".into(),
                checked: net_enabled,
                activate: Box::new(move |_| {
                    if let Ok(conn) = Connection::system() {
                        let _ = set_networking_enabled(&conn, !net_enabled);
                    }
                }),
                ..Default::default()
            }
            .into(),
        );

        if !self.state.wifi_dev_path.is_empty() {
            let wifi_enabled = self.state.wireless_enabled;
            items.push(
                CheckmarkItem {
                    label: "Enable Wi-Fi".into(),
                    checked: wifi_enabled,
                    activate: Box::new(move |_| {
                        if let Ok(conn) = Connection::system() {
                            let _ = set_wireless_enabled(&conn, !wifi_enabled);
                        }
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        if !self.state.modems.is_empty() {
            let wwan_enabled = self.state.wwan_enabled;
            items.push(
                CheckmarkItem {
                    label: "Enable Mobile Broadband".into(),
                    checked: wwan_enabled,
                    activate: Box::new(move |_| {
                        if let Ok(conn) = Connection::system() {
                            let _ = set_wwan_enabled(&conn, !wwan_enabled);
                        }
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Connection Information".into(),
                icon_name: "dialog-information-symbolic".into(),
                activate: Box::new(|_| spawn_popup_tab("info")),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Edit Connections...".into(),
                icon_name: "preferences-system-network-symbolic".into(),
                activate: Box::new(|_| spawn_popup_tab("edit")),
                ..Default::default()
            }
            .into(),
        );
        if !self.state.wifi_dev_path.is_empty() {
            items.push(
                StandardItem {
                    label: "Create Wi-Fi Hotspot...".into(),
                    icon_name: "network-wireless-hotspot-symbolic".into(),
                    activate: Box::new(|_| spawn_popup_tab("hotspot")),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
    }
}

pub fn send_notification(bump: &Bump, summary: &str, body: &str, icon: &str) {
    if !crate::nm::load_notifications_enabled() {
        return;
    }
    let Ok(session) = Connection::session() else {
        return;
    };
    let Ok(proxy) = Proxy::new(
        &session,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    ) else {
        return;
    };
    let body_ref = CycleArena::alloc_str(bump, body);
    let actions: [&str; 0] = [];
    let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    let _ = proxy.call::<_, _, u32>(
        "Notify",
        &(
            "rx-net",
            0u32,
            icon,
            summary,
            body_ref,
            &actions[..],
            hints,
            4000i32,
        ),
    );
}

// Include row contents as well as the title: equal row counts do not imply an unchanged menu.
type NetTrayKey = (u64, InlineStr<96>);

fn compute_net_tray_key(state: &NetState, title_cache: InlineStr<96>) -> NetTrayKey {
    (state.content_key(), title_cache)
}

// Match the PropertiesChanged interface and its arg0 on the bus itself: AP
// Strength/LastSeen and profile/scan inventory never enter these queues.
fn relevant_status_property(interface: &str, property: &str) -> bool {
    match interface {
        "org.freedesktop.NetworkManager" => matches!(
            property,
            "State"
                | "Connectivity"
                | "ActiveConnections"
                | "PrimaryConnection"
                | "PrimaryConnectionType"
                | "Devices"
                | "NetworkingEnabled"
                | "WirelessEnabled"
                | "WwanEnabled"
        ),
        "org.freedesktop.NetworkManager.Device" => {
            matches!(property, "State" | "ActiveConnection" | "Managed")
        }
        "org.freedesktop.NetworkManager.Device.Wireless" => property == "ActiveAccessPoint",
        "org.freedesktop.NetworkManager.Connection.Active" => {
            matches!(property, "State" | "Default" | "Default6" | "Vpn")
        }
        _ => false,
    }
}

fn spawn_dbus_signal_watcher_on(conn: Connection, tx: mpsc::Sender<()>, dirty: Arc<AtomicBool>) {
    for interface in [
        "org.freedesktop.NetworkManager",
        "org.freedesktop.NetworkManager.Device",
        "org.freedesktop.NetworkManager.Device.Wireless",
        "org.freedesktop.NetworkManager.Connection.Active",
    ] {
        let conn = conn.clone();
        let tx = tx.clone();
        let dirty = Arc::clone(&dirty);
        std::thread::spawn(move || {
            let rule = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.NetworkManager")
                .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
                .and_then(|b| b.member("PropertiesChanged"))
                .and_then(|b| b.arg(0, interface))
                .map(|b| b.build());
            let Ok(rule) = rule else {
                return;
            };
            let Ok(iter) = MessageIterator::for_match_rule(rule, &conn, Some(32)) else {
                return;
            };
            for msg in iter.flatten() {
                let Ok((iface, changed, invalidated)) = msg.body().deserialize::<(
                    String,
                    HashMap<String, zbus::zvariant::OwnedValue>,
                    Vec<String>,
                )>() else {
                    continue;
                };
                if !changed
                    .keys()
                    .chain(invalidated.iter())
                    .any(|key| relevant_status_property(&iface, key))
                {
                    continue;
                }
                if !dirty.swap(true, Ordering::AcqRel) {
                    // Consumers debounce before clearing dirty, while this
                    // reader keeps draining the bounded signal queue.
                    if tx.send(()).is_err() {
                        break;
                    }
                }
            }
        });
    }
}

fn spawn_dbus_signal_watcher(tx: mpsc::Sender<()>, dirty: Arc<AtomicBool>) {
    if let Ok(conn) = Connection::system() {
        spawn_dbus_signal_watcher_on(conn, tx, dirty);
    }
}

pub struct NetDaemon {
    tray_handle: Option<ksni::blocking::Handle<NetTray>>,
    prev_conn_state: NmConnectivityState,
    prev_portal: NmPortalState,
    prev_primary: InlineStr<64>,
    dirty: Arc<AtomicBool>,
    last_tray_key: Option<NetTrayKey>,
}

impl NetDaemon {
    pub fn init(conn: &Connection, arena: &mut CycleArena, wake_tx: mpsc::Sender<()>) -> Self {
        let mut initial = NetTray::new();
        if let Err(err) = poll_network_status(conn, &mut initial.state) {
            eprintln!("rx-net: initial NetworkManager query failed: {err}");
        }
        initial.refresh_title(arena);

        if let Err(err) = register_secret_agent(conn) {
            eprintln!("rx-net: secret agent registration skipped ({err})");
        }

        let prev_conn_state = initial.state.connectivity;
        let prev_portal = initial.state.portal;
        let prev_primary = initial.state.primary_ssid;
        let last_tray_key = Some(compute_net_tray_key(&initial.state, initial.title_cache));

        let tray_handle = match initial.assume_sni_available(true).spawn() {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("rx-net: failed to spawn SNI tray service: {err}");
                None
            }
        };

        let dirty = Arc::new(AtomicBool::new(false));
        spawn_dbus_signal_watcher_on(conn.clone(), wake_tx, Arc::clone(&dirty));

        Self {
            tray_handle,
            prev_conn_state,
            prev_portal,
            prev_primary,
            dirty,
            last_tray_key,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn step(&mut self, conn: &Connection, arena: &mut CycleArena) {
        let mut latest = NetState::new();
        if poll_network_status(conn, &mut latest).is_ok() {
            let new_state = latest.connectivity;
            let new_portal = latest.portal;
            let new_primary = latest.primary_ssid;
            let icon = latest.icon_name();

            let is_connected = matches!(
                new_state,
                NmConnectivityState::ConnectedGlobal
                    | NmConnectivityState::ConnectedSite
                    | NmConnectivityState::ConnectedLocal
            );
            let was_connected = matches!(
                self.prev_conn_state,
                NmConnectivityState::ConnectedGlobal
                    | NmConnectivityState::ConnectedSite
                    | NmConnectivityState::ConnectedLocal
            );

            if is_connected && (!was_connected || new_primary != self.prev_primary) {
                let first_id = latest
                    .conns
                    .iter()
                    .next()
                    .map(|(_, c)| c.id)
                    .unwrap_or_default();
                if !first_id.is_empty() {
                    arena.scope(|bump| {
                        let body =
                            CycleArena::alloc_fmt(bump, format_args!("Conectado a {first_id}"));
                        send_notification(bump, "Red conectada", body, icon);
                    });
                }
            } else if !is_connected && was_connected {
                arena.scope(|bump| {
                    send_notification(
                        bump,
                        "Red desconectada",
                        "Se perdió la conexión de red.",
                        "network-offline-symbolic",
                    );
                });
            }

            if new_portal == NmPortalState::Portal && self.prev_portal != NmPortalState::Portal {
                arena.scope(|bump| {
                    send_notification(
                        bump,
                        "Portal cautivo detectado",
                        "La red requiere iniciar sesión en un navegador.",
                        "network-wireless-acquiring-symbolic",
                    );
                });
            }

            self.prev_conn_state = new_state;
            self.prev_portal = new_portal;
            self.prev_primary = new_primary;

            let title_cache =
                arena.scope(|bump| InlineStr::from_str_truncate(latest.summary_in(bump)));
            let key = compute_net_tray_key(&latest, title_cache);
            if self.last_tray_key.as_ref() != Some(&key) {
                self.last_tray_key = Some(key);
                if let Some(ref handle) = self.tray_handle {
                    handle.update(|tray: &mut NetTray| {
                        tray.state = latest;
                        tray.title_cache = title_cache;
                    });
                }
            }
        }
    }
}

pub fn run_tray_daemon(once: bool) {
    let conn = match Connection::system() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-net: system D-Bus unavailable: {err}");
            std::process::exit(1);
        }
    };

    let mut arena = CycleArena::new();
    let mut initial = NetTray::new();
    if let Err(err) = poll_network_status(&conn, &mut initial.state) {
        eprintln!("rx-net: initial NetworkManager query failed: {err}");
    }
    initial.refresh_title(&mut arena);

    if once {
        println!("{} [{}]", initial.title_cache, initial.state.icon_name());
        return;
    }

    if let Err(err) = register_secret_agent(&conn) {
        eprintln!("rx-net: secret agent registration skipped ({err})");
    }

    let mut prev_conn_state = initial.state.connectivity;
    let mut prev_portal = initial.state.portal;
    let mut prev_primary = initial.state.primary_ssid;
    let mut last_tray_key = Some(compute_net_tray_key(&initial.state, initial.title_cache));

    let handle = match initial.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(err) => {
            eprintln!("rx-net: failed to spawn SNI tray service: {err}");
            std::process::exit(1);
        }
    };

    let (sig_tx, sig_rx) = mpsc::channel::<()>();
    let sig_dirty = Arc::new(AtomicBool::new(false));
    spawn_dbus_signal_watcher(sig_tx, Arc::clone(&sig_dirty));

    loop {
        if sig_rx.recv_timeout(POLL_INTERVAL).is_ok() {
            // Same bounded debounce used by the combined rx-daemon loop.
            std::thread::sleep(Duration::from_millis(80));
        }
        // Drain any burst of signals
        while sig_rx.try_recv().is_ok() {}
        sig_dirty.store(false, Ordering::Release);

        let mut latest = NetState::new();
        if poll_network_status(&conn, &mut latest).is_ok() {
            let new_state = latest.connectivity;
            let new_portal = latest.portal;
            let new_primary = latest.primary_ssid;
            let icon = latest.icon_name();

            let is_connected = matches!(
                new_state,
                NmConnectivityState::ConnectedGlobal
                    | NmConnectivityState::ConnectedSite
                    | NmConnectivityState::ConnectedLocal
            );
            let was_connected = matches!(
                prev_conn_state,
                NmConnectivityState::ConnectedGlobal
                    | NmConnectivityState::ConnectedSite
                    | NmConnectivityState::ConnectedLocal
            );

            if is_connected && (!was_connected || new_primary != prev_primary) {
                let first_id = latest
                    .conns
                    .iter()
                    .next()
                    .map(|(_, c)| c.id)
                    .unwrap_or_default();
                if !first_id.is_empty() {
                    arena.scope(|bump| {
                        let body =
                            CycleArena::alloc_fmt(bump, format_args!("Conectado a {first_id}"));
                        send_notification(bump, "Red conectada", body, icon);
                    });
                }
            } else if !is_connected && was_connected {
                arena.scope(|bump| {
                    send_notification(
                        bump,
                        "Red desconectada",
                        "Se perdió la conexión de red.",
                        "network-offline-symbolic",
                    );
                });
            }

            if new_portal == NmPortalState::Portal && prev_portal != NmPortalState::Portal {
                arena.scope(|bump| {
                    send_notification(
                        bump,
                        "Portal cautivo detectado",
                        "La red requiere iniciar sesión en un navegador.",
                        "network-wireless-acquiring-symbolic",
                    );
                });
            }

            prev_conn_state = new_state;
            prev_portal = new_portal;
            prev_primary = new_primary;

            let title_cache =
                arena.scope(|bump| InlineStr::from_str_truncate(latest.summary_in(bump)));
            let key = compute_net_tray_key(&latest, title_cache);
            if last_tray_key.as_ref() != Some(&key) {
                last_tray_key = Some(key);
                handle.update(|tray: &mut NetTray| {
                    tray.state = latest;
                    tray.title_cache = title_cache;
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nm::{WifiApSlot, WifiSecurity};

    #[test]
    fn status_signals_ignore_scan_and_inactive_access_point_noise() {
        assert!(relevant_status_property(
            "org.freedesktop.NetworkManager",
            "Connectivity"
        ));
        assert!(relevant_status_property(
            "org.freedesktop.NetworkManager.Device.Wireless",
            "ActiveAccessPoint"
        ));
        assert!(relevant_status_property(
            "org.freedesktop.NetworkManager.Device",
            "State"
        ));
        assert!(!relevant_status_property(
            "org.freedesktop.NetworkManager.AccessPoint",
            "Strength"
        ));
        assert!(!relevant_status_property(
            "org.freedesktop.NetworkManager.Device.Wireless",
            "LastScan"
        ));
        assert!(!relevant_status_property(
            "org.freedesktop.NetworkManager.Device.Wireless",
            "AccessPoints"
        ));
        assert!(!relevant_status_property(
            "org.freedesktop.NetworkManager.Settings.Connection",
            "Updated"
        ));
        assert_eq!(POLL_INTERVAL, Duration::from_secs(60));
    }

    #[test]
    fn tray_key_changes_when_rows_change_without_changing_their_count() {
        let mut state = NetState::new();
        let slot = state
            .wifi_aps
            .insert(WifiApSlot {
                ssid: InlineStr::from_str_truncate("old network"),
                bssid: InlineStr::new(),
                ap_path: InlineStr::new(),
                dev_path: InlineStr::new(),
                strength: 60,
                freq_mhz: 2437,
                security: WifiSecurity::Open,
                active: false,
                saved_path: InlineStr::new(),
            })
            .unwrap();
        let original = compute_net_tray_key(&state, InlineStr::new());
        assert_eq!(original, compute_net_tray_key(&state, InlineStr::new()));
        state.wifi_aps.get_mut(slot).unwrap().ssid = InlineStr::from_str_truncate("new network");
        assert_ne!(original, compute_net_tray_key(&state, InlineStr::new()));
    }
}
