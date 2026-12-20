#![forbid(unsafe_code)]

//! `rx-net`: NetworkManager daemon, SecretAgent, StatusNotifierItem tray, and Wayland control popup.

mod editor;
mod menu;
mod nm;
mod popup;
mod secret_agent;
mod tray;
mod vpn_import;
mod worker;

use core_arena::{CycleArena, InlineStr};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, InputState, KeyboardInteractivity, Layer, LayerAppHandler,
    LayerSurfaceConfig, SurfaceCanvas, TextEngine, Theme,
};

use crate::menu::{spawn_singleton_listener, try_toggle_existing_popup, MenuMode, NetMenuApp};
use crate::nm::{ActiveConnSlot, NmConnectivityState, NmPortalState, WifiApSlot, WifiSecurity};
use crate::popup::NetPopupApp;
use crate::secret_agent::run_secret_prompt;
use crate::tray::{run_tray_daemon, NetTray};

fn run_self_test() {
    let mut arena = CycleArena::new();
    let mut tray = NetTray::new();
    tray.state.connectivity = NmConnectivityState::ConnectedGlobal;
    tray.state.primary_type = InlineStr::from_str_truncate("802-11-wireless");
    tray.state.primary_wifi_strength = 88;
    let _ = tray.state.conns.insert(ActiveConnSlot {
        id: InlineStr::from_str_truncate("Corp-WiFi"),
        uuid: InlineStr::from_str_truncate("0000-1111"),
        kind: InlineStr::from_str_truncate("802-11-wireless"),
        dev: InlineStr::from_str_truncate("wlan0"),
        path: InlineStr::from_str_truncate("/org/freedesktop/NetworkManager/ActiveConnection/1"),
        is_vpn: false,
        ip4: InlineStr::from_str_truncate("192.168.1.42/24"),
        gateway4: InlineStr::from_str_truncate("192.168.1.1"),
        dns4: InlineStr::from_str_truncate("1.1.1.1"),
        ip6: InlineStr::new(),
        hw_addr: InlineStr::from_str_truncate("AA:BB:CC:DD:EE:FF"),
        driver: InlineStr::from_str_truncate("iwlwifi"),
        speed_mbps: 0,
    });
    tray.refresh_title(&mut arena);
    assert_eq!(
        tray.state.icon_name(),
        "network-wireless-signal-excellent-symbolic"
    );
    assert!(tray.title_cache.as_str().contains("Corp-WiFi"));

    let mut popup = NetPopupApp::new(false, 0);
    popup.state.connectivity = NmConnectivityState::ConnectedGlobal;
    popup.state.portal = NmPortalState::Full;
    let _ = popup.state.wifi_aps.insert(WifiApSlot {
        ssid: InlineStr::from_str_truncate("Corp-WiFi"),
        bssid: InlineStr::from_str_truncate("AA:BB:CC:DD:EE:FF"),
        ap_path: InlineStr::from_str_truncate("/ap/1"),
        dev_path: InlineStr::from_str_truncate("/dev/1"),
        strength: 88,
        freq_mhz: 5180,
        security: WifiSecurity::Wpa2Psk,
        active: true,
        saved_path: InlineStr::from_str_truncate("/conn/1"),
    });
    let mut canvas = SurfaceCanvas::new(480, 540).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();
    for tab in 0..5 {
        popup.active_tab = tab;
        assert!(arena.scope(|bump| popup.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    println!("rx-net self-test ok");
}

pub use crate::tray::{NetDaemon, POLL_INTERVAL as NET_POLL_INTERVAL};

fn connection_editor() -> std::process::Command {
    let mut command = core_ui::applet_command("rx-net");
    command.arg("--connection-editor");
    command
}

pub fn run_main() {
    let args: Vec<String> = core_arena::applet_args().collect();
    if args.iter().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    if args.iter().any(|a| a == "--toggle-networking") {
        if let Ok(conn) = zbus::blocking::Connection::system() {
            if let Ok(proxy) = zbus::blocking::Proxy::new(
                &conn,
                "org.freedesktop.NetworkManager",
                "/org/freedesktop/NetworkManager",
                "org.freedesktop.NetworkManager",
            ) {
                let cur: bool = proxy.get_property("NetworkingEnabled").unwrap_or(true);
                let _ = crate::nm::set_networking_enabled(&conn, !cur);
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--toggle-wifi") {
        if let Ok(conn) = zbus::blocking::Connection::system() {
            if let Ok(proxy) = zbus::blocking::Proxy::new(
                &conn,
                "org.freedesktop.NetworkManager",
                "/org/freedesktop/NetworkManager",
                "org.freedesktop.NetworkManager",
            ) {
                let cur: bool = proxy.get_property("WirelessEnabled").unwrap_or(true);
                let _ = crate::nm::set_wireless_enabled(&conn, !cur);
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--toggle-notifications") {
        let cur = crate::nm::load_notifications_enabled();
        crate::nm::save_notifications_enabled(!cur);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--secret-prompt") {
        let conn_name = args.get(pos + 1).map(String::as_str).unwrap_or("Network");
        let setting = args.get(pos + 2).map(String::as_str).unwrap_or("vpn");
        let hint = args.get(pos + 3).map(String::as_str).unwrap_or("password");
        std::process::exit(run_secret_prompt(conn_name, setting, hint));
    }

    let once = args.iter().any(|a| a == "--once");
    let popup = args.iter().any(|a| a == "--popup");
    let context_menu = args.iter().any(|a| a == "--context-menu");
    let vpn_submenu = args.iter().any(|a| a == "--vpn-submenu");
    let editor = args.iter().any(|a| a == "--editor");
    let tab_arg = args
        .iter()
        .position(|a| a == "--tab")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str);

    if tab_arg == Some("edit") || args.iter().any(|a| a == "--connection-editor") {
        let config = core_ui::XdgWindowConfig {
            title: "Conexiones de red",
            app_id: "rx-net-editor",
            width: 700,
            height: 500,
            resizable: true,
        };
        if let Err(err) = core_ui::run_xdg_app(config, editor::Editor::new()) {
            eprintln!("rx-net: editor Wayland: {err}");
            std::process::exit(1);
        }
        return;
    }

    if editor || tab_arg.is_some() {
        let initial_tab = tab_arg.map(NetPopupApp::tab_from_arg).unwrap_or(0);
        let arena_cfg = ArenaConfig::load_or_default();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-net",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width: 480,
            height: 540,
            // The margin includes the panel, like rx-menu; avoid counting its reserved zone twice.
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (0, 8, arena_cfg.panel_height.max(48) as i32 + 12, 0),
            tick_interval: std::time::Duration::from_millis(500),
        };
        if let Err(err) = run_layer_app(cfg, NetPopupApp::new(true, initial_tab)) {
            eprintln!("rx-net: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let right_margin = args
        .iter()
        .position(|a| a == "--right-margin")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(8)
        .max(8);

    if vpn_submenu {
        if try_toggle_existing_popup("vpn-submenu", true) {
            return;
        }
        let close_flag = spawn_singleton_listener("vpn-submenu", true);
        let arena_cfg = ArenaConfig::load_or_default();
        let menu_app =
            NetMenuApp::new_with_margin(true, MenuMode::VpnSubmenu, close_flag, right_margin);
        let height = menu_app.desired_height();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-net-vpn",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width: 224,
            height,
            // The margin includes the panel, like rx-menu; avoid counting its reserved zone twice.
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::None,
            margin: (
                0,
                right_margin,
                arena_cfg.panel_height.max(48) as i32 + 12,
                0,
            ),
            tick_interval: std::time::Duration::from_millis(250),
        };
        if let Err(err) = run_layer_app(cfg, menu_app) {
            eprintln!("rx-net: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    if popup || context_menu {
        let (mode, tag, width) = if context_menu {
            (MenuMode::Context, "context", 244)
        } else {
            (MenuMode::Connections, "popup", 268)
        };
        if try_toggle_existing_popup(tag, false) {
            return;
        }
        let close_flag = spawn_singleton_listener(tag, false);
        let arena_cfg = ArenaConfig::load_or_default();
        let menu_app = NetMenuApp::new_with_margin(true, mode, close_flag, right_margin);
        let height = menu_app.desired_height();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-net",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width,
            height,
            // The margin includes the panel, like rx-menu; avoid counting its reserved zone twice.
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (
                0,
                right_margin,
                arena_cfg.panel_height.max(48) as i32 + 12,
                0,
            ),
            tick_interval: std::time::Duration::from_millis(250),
        };
        if let Err(err) = run_layer_app(cfg, menu_app) {
            eprintln!("rx-net: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    run_tray_daemon(once);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nm::NetState;

    #[test]
    fn connectivity_mapping_and_icon_selection() {
        let mut net = NetState::new();
        net.connectivity = NmConnectivityState::from_nm_u32(70);
        net.primary_type = InlineStr::from_str_truncate("802-11-wireless");
        net.primary_wifi_strength = 90;
        assert_eq!(
            net.icon_name(),
            "network-wireless-signal-excellent-symbolic"
        );
        net.primary_wifi_strength = 45;
        assert_eq!(net.icon_name(), "network-wireless-signal-ok-symbolic");
        net.primary_wifi_strength = 15;
        assert_eq!(net.icon_name(), "network-wireless-signal-weak-symbolic");

        net.primary_type = InlineStr::from_str_truncate("802-3-ethernet");
        assert_eq!(net.icon_name(), "network-wired-symbolic");

        net.portal = NmPortalState::Limited;
        assert_eq!(net.icon_name(), "network-wired-no-route-symbolic");

        net.primary_type = InlineStr::from_str_truncate("802-11-wireless");
        assert_eq!(net.icon_name(), "network-wireless-no-route-symbolic");

        net.portal = NmPortalState::Unknown;
        net.connectivity = NmConnectivityState::ConnectedLocal;
        assert_eq!(net.icon_name(), "network-wireless-no-route-symbolic");

        net.connectivity = NmConnectivityState::ConnectedGlobal;
        net.has_vpn = true;
        assert_eq!(net.icon_name(), "network-wireless-vpn-symbolic");

        net.primary_type = InlineStr::from_str_truncate("vpn");
        assert_eq!(net.icon_name(), "network-vpn-symbolic");

        net.connectivity = NmConnectivityState::from_nm_u32(40);
        assert_eq!(net.icon_name(), "network-wired-acquiring-symbolic");

        net.connectivity = NmConnectivityState::from_nm_u32(20);
        assert_eq!(net.icon_name(), "network-offline-symbolic");
    }

    #[test]
    fn active_connections_populate_fixed_slot_arena() {
        let mut arena = CycleArena::new();
        let mut tray = NetTray::new();
        tray.state.connectivity = NmConnectivityState::ConnectedGlobal;
        let id = tray
            .state
            .conns
            .insert(ActiveConnSlot {
                id: InlineStr::from_str_truncate("eth0"),
                uuid: InlineStr::from_str_truncate("uuid-1"),
                kind: InlineStr::from_str_truncate("802-3-ethernet"),
                dev: InlineStr::from_str_truncate("enp0s3"),
                path: InlineStr::from_str_truncate("/active/1"),
                is_vpn: false,
                ip4: InlineStr::from_str_truncate("10.0.2.15/24"),
                gateway4: InlineStr::from_str_truncate("10.0.2.2"),
                dns4: InlineStr::from_str_truncate("10.0.2.3"),
                ip6: InlineStr::new(),
                hw_addr: InlineStr::from_str_truncate("52:54:00:12:34:56"),
                driver: InlineStr::from_str_truncate("e1000"),
                speed_mbps: 1000,
            })
            .unwrap();
        tray.refresh_title(&mut arena);
        assert_eq!(tray.state.conns.get(id).unwrap().dev.as_str(), "enp0s3");
        assert_eq!(
            tray.title_cache.as_str(),
            "Connected: eth0 (802-3-ethernet)"
        );
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let mut arena = CycleArena::new();
        let mut popup = NetPopupApp::new(false, 0);
        popup.state.connectivity = NmConnectivityState::ConnectedGlobal;
        let _ = popup.state.wifi_aps.insert(WifiApSlot {
            ssid: InlineStr::from_str_truncate("TestNet"),
            bssid: InlineStr::from_str_truncate("00:11:22:33:44:55"),
            ap_path: InlineStr::from_str_truncate("/ap/1"),
            dev_path: InlineStr::from_str_truncate("/dev/1"),
            strength: 75,
            freq_mhz: 2437,
            security: WifiSecurity::Wpa2Psk,
            active: true,
            saved_path: InlineStr::from_str_truncate("/conn/1"),
        });

        let mut canvas = SurfaceCanvas::new(480, 540).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();

        // Warmup all 6 tabs
        for tab in 0..5 {
            popup.active_tab = tab;
            assert!(arena.scope(|bump| popup.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }

        let baseline = arena.allocated_bytes();
        for i in 0..100 {
            popup.active_tab = i % 5;
            assert!(arena.scope(|bump| popup.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);

        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut menu = NetMenuApp::new(false, MenuMode::Connections, flag);
        let mut m_canvas = SurfaceCanvas::new(260, 280).unwrap();
        assert!(arena.scope(|bump| menu.frame(&mut m_canvas, &mut text, &input, &theme, bump)));
        let m_base = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|bump| menu.frame(&mut m_canvas, &mut text, &input, &theme, bump)));
        }
        assert_eq!(arena.allocated_bytes(), m_base);
    }

    #[test]
    fn idle_network_interfaces_do_not_request_periodic_redraws() {
        let mut popup = NetPopupApp::new(false, 0);
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut menu = NetMenuApp::new(false, MenuMode::Context, flag.clone());
        for _ in 0..100 {
            assert!(!popup.on_tick());
            assert!(!popup.poll_background());
            assert!(!menu.on_tick());
            assert!(!menu.poll_background());
        }
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(menu.on_tick());
    }

    #[test]
    fn network_snapshot_comparison_detects_visual_changes() {
        let mut old = NetState::new();
        let mut new = NetState::new();
        assert!(old.same_content(&new));
        new.primary_wifi_strength = 55;
        assert!(!old.same_content(&new));
        old.primary_wifi_strength = 55;
        assert!(old.same_content(&new));
        new.wifi_dev_path = InlineStr::from_str_truncate("/device/1");
        assert!(!old.same_content(&new));
        old.wifi_dev_path = new.wifi_dev_path;
        new.networking_enabled = false;
        assert!(!old.same_content(&new));
    }

    #[test]
    fn pure_rust_vpn_parsers_handle_wg_and_ovpn() {
        let wg_raw = "[Interface]\nPrivateKey = abc123=\nAddress = 10.0.0.2/24\nDNS = 1.1.1.1\n\n[Peer]\nPublicKey = xyz789=\nEndpoint = vpn.example.com:51820\nAllowedIPs = 0.0.0.0/0\n";
        let wg = crate::vpn_import::parse_wireguard_conf("wg0", wg_raw).unwrap();
        assert_eq!(wg.private_key, "abc123=");
        assert_eq!(wg.peer_endpoint, "vpn.example.com:51820");
        assert_eq!(wg.addresses, vec!["10.0.0.2/24"]);

        let ovpn_raw = "client\ndev tun\nproto tcp\nremote ovpn.example.com 443\ncipher AES-256-GCM\nauth-user-pass\n";
        let ovpn = crate::vpn_import::parse_ovpn_conf(
            "corp",
            ovpn_raw,
            std::path::Path::new("/tmp/rx-net-test-certs"),
        )
        .unwrap();
        assert_eq!(ovpn.remote, "ovpn.example.com");
        assert_eq!(ovpn.port, "443");
        assert!(ovpn.proto_tcp);
        assert!(ovpn.auth_user_pass);
    }
}
