#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    ColorRgba, IconCache, InputState, LayerAppHandler, RectWidget, SurfaceCanvas, TextAlign,
    TextEngine, Theme, UiRect,
};
use zbus::blocking::Connection;

use crate::nm::{
    activate_connection, add_and_activate_wifi, deactivate_connection, load_notifications_enabled,
    poll_network_manager, save_notifications_enabled, set_networking_enabled, set_wireless_enabled,
    set_wwan_enabled, NetState, WifiSecurity,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MenuMode {
    Connections,
    Context,
    VpnSubmenu,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum MenuRowKind {
    Header,
    DividerLabel,
    Separator,
    ActiveWired,
    DisconnectWired,
    SavedWired,
    WifiHeader,
    WifiAp,
    HiddenWifi,
    VpnSubTrigger,
    VpnItem,
    ToggleNetworking,
    ToggleWifi,
    ToggleWwan,
    ToggleNotifications,
    OpenInfo,
    OpenEdit,
    OpenHotspot,
    About,
}

impl MenuRowKind {
    fn is_interactive(self) -> bool {
        !matches!(
            self,
            Self::Header | Self::DividerLabel | Self::Separator | Self::WifiHeader
        )
    }

    fn is_checkable_toggle(self) -> bool {
        matches!(
            self,
            Self::ToggleNetworking
                | Self::ToggleWifi
                | Self::ToggleWwan
                | Self::ToggleNotifications
        )
    }
}

const PAD_Y: f32 = 8.0;
const ROW_H: f32 = 30.0;
const HEADER_H: f32 = 24.0;
const DIVIDER_H: f32 = 22.0;
const SEP_H: f32 = 9.0;

fn row_height(kind: MenuRowKind) -> f32 {
    match kind {
        MenuRowKind::Separator => SEP_H,
        MenuRowKind::DividerLabel => DIVIDER_H,
        MenuRowKind::Header | MenuRowKind::WifiHeader => HEADER_H,
        _ => ROW_H,
    }
}

const FLUENT_ICONS: [&str; 14] = [
    "ethernet",          // 0
    "plug_disconnected", // 1
    "wifi_1",            // 2 (excellent)
    "wifi_2",            // 3 (good)
    "wifi_3",            // 4 (ok)
    "wifi_4",            // 5 (weak/none)
    "lock_closed",       // 6
    "add",               // 7
    "shield_lock",       // 8
    "chevron_right",     // 9
    "checkmark",         // 10
    "info",              // 11
    "edit",              // 12
    "share",             // 13
];

fn resolve_fluent_icons() -> [InlineStr<192>; 14] {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .unwrap_or_default()
        .join("arenade/menu-icons");
    std::array::from_fn(|i| {
        let filename = format!("{}_24_regular.svg", FLUENT_ICONS[i]);
        let installed = base.join(&filename);
        let path = if installed.is_file() {
            installed
        } else {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/icons/fluent-menu")
                .join(filename)
        };
        InlineStr::from_str_truncate(&path.canonicalize().unwrap_or(path).to_string_lossy())
    })
}

#[derive(Copy, Clone)]
struct MenuRow<'a> {
    kind: MenuRowKind,
    label: &'a str,
    right_label: Option<&'a str>,
    icon: Option<usize>,
    right_icon: Option<usize>,
    path: &'a str,
    dev_path: &'a str,
    ap_path: &'a str,
    active: bool,
    needs_pass: bool,
}

pub fn popup_socket_path(is_submenu: bool) -> Option<PathBuf> {
    let dir = core_ui::security::runtime_dir()?;
    Some(dir.join(if is_submenu {
        "rx-net-vpn-submenu.sock"
    } else {
        "rx-net-popup.sock"
    }))
}

/// Returns `true` if an existing popup was signaled to close (toggle-off).
pub fn try_toggle_existing_popup(mode_tag: &str, is_submenu: bool) -> bool {
    let Some(sock) = popup_socket_path(is_submenu) else {
        return false;
    };
    if let Ok(mut stream) = core_ui::security::connect_private_socket(&sock) {
        let _ = stream.write_all(mode_tag.as_bytes());
        return true;
    }
    false
}

pub fn spawn_singleton_listener(mode_tag: &'static str, is_submenu: bool) -> Arc<AtomicBool> {
    let close_flag = Arc::new(AtomicBool::new(false));
    let Some(sock) = popup_socket_path(is_submenu) else {
        return close_flag;
    };
    let _ = std::fs::remove_file(&sock);
    let Ok(listener) = core_ui::security::bind_private_socket(&sock) else {
        return close_flag;
    };
    let flag_clone = close_flag.clone();
    std::thread::spawn(move || {
        for stream in listener
            .incoming()
            .flatten()
            .filter(core_ui::security::same_user)
        {
            let mut buf = [0u8; 32];
            let mut s = stream;
            let n = s.read(&mut buf).unwrap_or(0);
            let msg = std::str::from_utf8(&buf[..n]).unwrap_or("");
            if msg == mode_tag || msg == "close" || !msg.is_empty() {
                flag_clone.store(true, Ordering::Relaxed);
                break;
            }
        }
        let _ = std::fs::remove_file(&sock);
    });
    close_flag
}

pub struct NetMenuApp {
    pub state: NetState,
    mode: MenuMode,
    live_system: bool,
    notifications_enabled: bool,
    show_about: bool,
    selected_idx: Option<usize>,
    close_flag: Arc<AtomicBool>,
    right_margin: i32,
    icon_cache: IconCache,
    fluent_icons: [InlineStr<192>; 14],
}

impl NetMenuApp {
    #[cfg(test)]
    pub fn new(live_system: bool, mode: MenuMode, close_flag: Arc<AtomicBool>) -> Self {
        Self::new_with_margin(live_system, mode, close_flag, 8)
    }

    pub fn new_with_margin(
        live_system: bool,
        mode: MenuMode,
        close_flag: Arc<AtomicBool>,
        right_margin: i32,
    ) -> Self {
        let mut state = NetState::new();
        if live_system {
            if let Ok(conn) = Connection::system() {
                let mut tmp = CycleArena::new();
                let _ = poll_network_manager(&conn, &mut state, &mut tmp);
            }
        }
        Self {
            state,
            mode,
            live_system,
            notifications_enabled: load_notifications_enabled(),
            show_about: false,
            selected_idx: None,
            close_flag,
            right_margin,
            icon_cache: IconCache::new("hicolor"),
            fluent_icons: resolve_fluent_icons(),
        }
    }

    pub fn desired_height(&self) -> u32 {
        let total =
            match self.mode {
                MenuMode::Context => {
                    let mut rows = 5u32; // Net toggle, Notif toggle, Info, Edit, About
                    if !self.state.wifi_dev_path.is_empty() {
                        rows += 1; // Wi-Fi toggle
                    }
                    if !self.state.modems.is_empty() {
                        rows += 1; // WWAN toggle
                    }
                    let seps = 2u32;
                    (PAD_Y * 2.0) as u32 + rows * ROW_H as u32 + seps * SEP_H as u32
                }
                MenuMode::VpnSubmenu => {
                    let vpns = self
                        .state
                        .saved
                        .iter()
                        .filter(|(_, s)| matches!(s.kind.as_str(), "vpn" | "wireguard"))
                        .count() as u32;
                    let seps = u32::from(vpns > 0);
                    (PAD_Y * 2.0) as u32
                        + HEADER_H as u32
                        + (vpns + 1) * ROW_H as u32
                        + seps * SEP_H as u32
                }
                MenuMode::Connections => {
                    let mut h = PAD_Y * 2.0;
                    let eth_devs = self
                        .state
                        .devices
                        .iter()
                        .filter(|(_, d)| d.kind.as_str() == "ethernet")
                        .count();
                    let mut has_any_row = false;
                    if eth_devs > 1 {
                        for (_, dev) in self
                            .state
                            .devices
                            .iter()
                            .filter(|(_, d)| d.kind.as_str() == "ethernet")
                        {
                            h += HEADER_H;
                            has_any_row = true;
                            if self.state.conns.iter().any(|(_, c)| {
                                c.dev == dev.iface && c.kind.as_str() == "802-3-ethernet"
                            }) {
                                h += ROW_H * 2.0;
                            }
                        }
                    } else {
                        let has_eth_active = self
                            .state
                            .conns
                            .iter()
                            .any(|(_, c)| c.kind.as_str() == "802-3-ethernet");
                        let has_eth_saved = self
                            .state
                            .saved
                            .iter()
                            .any(|(_, s)| s.kind.as_str() == "802-3-ethernet");
                        if has_eth_active || has_eth_saved {
                            h += HEADER_H;
                            has_any_row = true;
                            if has_eth_active {
                                h += ROW_H * 2.0;
                            }
                        }
                    }
                    let eth_saved_inactive = self
                        .state
                        .saved
                        .iter()
                        .filter(|(_, s)| s.kind.as_str() == "802-3-ethernet" && !s.active)
                        .count()
                        .min(10);
                    if eth_saved_inactive > 0 {
                        h += DIVIDER_H + eth_saved_inactive as f32 * ROW_H;
                        has_any_row = true;
                    }

                    for (_, wdev) in self
                        .state
                        .devices
                        .iter()
                        .filter(|(_, d)| d.kind.as_str() == "wifi")
                    {
                        if has_any_row {
                            h += SEP_H;
                        }
                        h += HEADER_H;
                        has_any_row = true;
                        if self.state.wireless_enabled {
                            let aps = self
                                .state
                                .wifi_aps
                                .iter()
                                .filter(|(_, ap)| ap.dev_path == wdev.dev_path)
                                .take(8)
                                .count();
                            h += (aps as f32 + 2.0) * ROW_H; // APs + Hidden Wi-Fi + Create Wi-Fi
                        }
                    }

                    h += ROW_H; // VPN Connections trigger
                    h.ceil() as u32
                }
            };

        total.clamp(64, 560)
    }

    fn spawn_editor(tab: &str) {
        let _ = core_ui::applet_command("rx-net")
            .args(["--editor", "--tab", tab])
            .spawn();
    }

    fn spawn_vpn_submenu(&self) {
        let mut margin_buf = InlineStr::<16>::new();
        let _ = std::fmt::write(&mut margin_buf, format_args!("{}", self.right_margin + 272));
        let _ = core_ui::applet_command("rx-net")
            .args(["--vpn-submenu", "--right-margin", margin_buf.as_str()])
            .spawn();
    }

    fn activate_row(&mut self, row: &MenuRow<'_>) -> bool {
        match row.kind {
            MenuRowKind::ActiveWired => return false,
            MenuRowKind::DisconnectWired => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        let _ = deactivate_connection(&conn, row.path);
                    }
                }
                return false;
            }
            MenuRowKind::SavedWired => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        let d = if row.dev_path.is_empty() {
                            "/"
                        } else {
                            row.dev_path
                        };
                        let _ = activate_connection(&conn, row.path, d, "/");
                    }
                }
                return false;
            }
            MenuRowKind::WifiAp => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        if !row.path.is_empty() {
                            let _ = activate_connection(&conn, row.path, row.dev_path, row.ap_path);
                        } else if !row.needs_pass {
                            let _ = add_and_activate_wifi(
                                &conn,
                                row.label,
                                "",
                                "",
                                WifiSecurity::Open,
                                false,
                                row.dev_path,
                            );
                        } else {
                            Self::spawn_editor("wifi");
                        }
                    }
                }
                return false;
            }
            MenuRowKind::HiddenWifi => {
                Self::spawn_editor("wifi");
                return false;
            }
            MenuRowKind::VpnSubTrigger => {
                self.spawn_vpn_submenu();
                return true;
            }
            MenuRowKind::VpnItem => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        if row.active {
                            let _ = deactivate_connection(&conn, row.path);
                        } else {
                            let _ = activate_connection(&conn, row.path, "/", "/");
                        }
                    }
                }
                return false;
            }
            MenuRowKind::ToggleNetworking => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        let next = !self.state.networking_enabled;
                        if set_networking_enabled(&conn, next).is_ok() {
                            self.state.networking_enabled = next;
                        }
                    }
                }
                return false;
            }
            MenuRowKind::ToggleWifi => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        let next = !self.state.wireless_enabled;
                        if set_wireless_enabled(&conn, next).is_ok() {
                            self.state.wireless_enabled = next;
                        }
                    }
                }
                return false;
            }
            MenuRowKind::ToggleWwan => {
                if self.live_system {
                    if let Ok(conn) = Connection::system() {
                        let next = !self.state.wwan_enabled;
                        if set_wwan_enabled(&conn, next).is_ok() {
                            self.state.wwan_enabled = next;
                        }
                    }
                }
                return false;
            }
            MenuRowKind::ToggleNotifications => {
                self.notifications_enabled = !self.notifications_enabled;
                save_notifications_enabled(self.notifications_enabled);
                return true;
            }
            MenuRowKind::OpenInfo => {
                Self::spawn_editor("info");
                return false;
            }
            MenuRowKind::OpenEdit => {
                Self::spawn_editor("edit");
                return false;
            }
            MenuRowKind::OpenHotspot => {
                Self::spawn_editor("hotspot");
                return false;
            }
            MenuRowKind::About => {
                self.show_about = !self.show_about;
                return true;
            }
            MenuRowKind::Header
            | MenuRowKind::DividerLabel
            | MenuRowKind::Separator
            | MenuRowKind::WifiHeader => {}
        }
        true
    }
}

impl LayerAppHandler for NetMenuApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape || input.focus_lost || self.close_flag.load(Ordering::Relaxed) {
            if let Some(path) = popup_socket_path(self.mode == MenuMode::VpnSubmenu) {
                let _ = std::fs::remove_file(path);
            }
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        let root = UiRect::new(0.0, 0.0, w, h);
        let radius = theme.border_radius.max(8.0);
        RectWidget::rounded_bordered(root, theme.bg_window, theme.border, radius)
            .draw_surface(canvas, theme);

        let mut rows: ArenaVec<MenuRow<'_>> = ArenaVec::new_in(bump);

        match self.mode {
            MenuMode::Context => {
                rows.push(MenuRow {
                    kind: MenuRowKind::ToggleNetworking,
                    label: "Activar la red",
                    right_label: None,
                    icon: Some(0),
                    right_icon: if self.state.networking_enabled {
                        Some(10)
                    } else {
                        None
                    },
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: self.state.networking_enabled,
                    needs_pass: false,
                });
                if !self.state.wifi_dev_path.is_empty() {
                    rows.push(MenuRow {
                        kind: MenuRowKind::ToggleWifi,
                        label: "Activar el Wi-Fi",
                        right_label: None,
                        icon: Some(2),
                        right_icon: if self.state.wireless_enabled {
                            Some(10)
                        } else {
                            None
                        },
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: self.state.wireless_enabled,
                        needs_pass: false,
                    });
                }
                if !self.state.modems.is_empty() {
                    rows.push(MenuRow {
                        kind: MenuRowKind::ToggleWwan,
                        label: "Activar banda ancha móvil",
                        right_label: None,
                        icon: Some(13),
                        right_icon: if self.state.wwan_enabled {
                            Some(10)
                        } else {
                            None
                        },
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: self.state.wwan_enabled,
                        needs_pass: false,
                    });
                }
                rows.push(MenuRow {
                    kind: MenuRowKind::ToggleNotifications,
                    label: "Activar las notificaciones",
                    right_label: None,
                    icon: Some(11),
                    right_icon: if self.notifications_enabled {
                        Some(10)
                    } else {
                        None
                    },
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: self.notifications_enabled,
                    needs_pass: false,
                });
                rows.push(MenuRow {
                    kind: MenuRowKind::Separator,
                    label: "",
                    right_label: None,
                    icon: None,
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                rows.push(MenuRow {
                    kind: MenuRowKind::OpenInfo,
                    label: "Información de la conexión",
                    right_label: None,
                    icon: Some(11),
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                rows.push(MenuRow {
                    kind: MenuRowKind::OpenEdit,
                    label: "Editar las conexiones...",
                    right_label: None,
                    icon: Some(12),
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                rows.push(MenuRow {
                    kind: MenuRowKind::Separator,
                    label: "",
                    right_label: None,
                    icon: None,
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                rows.push(MenuRow {
                    kind: MenuRowKind::About,
                    label: if self.show_about {
                        "rx-net 0.1 (ArenaDE)"
                    } else {
                        "Acerca de"
                    },
                    right_label: None,
                    icon: Some(11),
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: self.show_about,
                    needs_pass: false,
                });
            }
            MenuMode::VpnSubmenu => {
                rows.push(MenuRow {
                    kind: MenuRowKind::Header,
                    label: "Conexiones VPN",
                    right_label: None,
                    icon: None,
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                let mut any_vpn = false;
                for (_, s) in self
                    .state
                    .saved
                    .iter()
                    .filter(|(_, s)| matches!(s.kind.as_str(), "vpn" | "wireguard"))
                {
                    any_vpn = true;
                    rows.push(MenuRow {
                        kind: MenuRowKind::VpnItem,
                        label: CycleArena::alloc_str(bump, s.id.as_str()),
                        right_label: None,
                        icon: Some(8),
                        right_icon: if s.active { Some(10) } else { None },
                        path: if s.active {
                            CycleArena::alloc_str(bump, s.active_path.as_str())
                        } else {
                            CycleArena::alloc_str(bump, s.path.as_str())
                        },
                        dev_path: "",
                        ap_path: "",
                        active: s.active,
                        needs_pass: false,
                    });
                }
                if any_vpn {
                    rows.push(MenuRow {
                        kind: MenuRowKind::Separator,
                        label: "",
                        right_label: None,
                        icon: None,
                        right_icon: None,
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: false,
                        needs_pass: false,
                    });
                }
                rows.push(MenuRow {
                    kind: MenuRowKind::OpenEdit,
                    label: "Configurar VPN...",
                    right_label: None,
                    icon: Some(12),
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
            }
            MenuMode::Connections => {
                // Multi-device Ethernet blocks
                let eth_count = self
                    .state
                    .devices
                    .iter()
                    .filter(|(_, d)| d.kind.as_str() == "ethernet")
                    .count();
                if eth_count > 1 {
                    for (_, dev) in self
                        .state
                        .devices
                        .iter()
                        .filter(|(_, d)| d.kind.as_str() == "ethernet")
                    {
                        let hdr =
                            CycleArena::alloc_fmt(bump, format_args!("Ethernet ({})", dev.iface));
                        rows.push(MenuRow {
                            kind: MenuRowKind::Header,
                            label: hdr,
                            right_label: None,
                            icon: None,
                            right_icon: None,
                            path: "",
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                        if let Some((_, ac)) = self.state.conns.iter().find(|(_, c)| {
                            c.dev == dev.iface && c.kind.as_str() == "802-3-ethernet"
                        }) {
                            rows.push(MenuRow {
                                kind: MenuRowKind::ActiveWired,
                                label: CycleArena::alloc_str(bump, ac.id.as_str()),
                                right_label: None,
                                icon: Some(0),
                                right_icon: Some(10),
                                path: CycleArena::alloc_str(bump, ac.path.as_str()),
                                dev_path: CycleArena::alloc_str(bump, dev.dev_path.as_str()),
                                ap_path: "",
                                active: true,
                                needs_pass: false,
                            });
                            rows.push(MenuRow {
                                kind: MenuRowKind::DisconnectWired,
                                label: "Desconectar",
                                right_label: None,
                                icon: Some(1),
                                right_icon: None,
                                path: CycleArena::alloc_str(bump, ac.path.as_str()),
                                dev_path: "",
                                ap_path: "",
                                active: false,
                                needs_pass: false,
                            });
                        }
                    }
                } else {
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
                        rows.push(MenuRow {
                            kind: MenuRowKind::Header,
                            label: "Red cableada",
                            right_label: None,
                            icon: None,
                            right_icon: None,
                            path: "",
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                        if let Some(ac) = active_eth {
                            rows.push(MenuRow {
                                kind: MenuRowKind::ActiveWired,
                                label: CycleArena::alloc_str(bump, ac.id.as_str()),
                                right_label: None,
                                icon: Some(0),
                                right_icon: Some(10),
                                path: CycleArena::alloc_str(bump, ac.path.as_str()),
                                dev_path: "",
                                ap_path: "",
                                active: true,
                                needs_pass: false,
                            });
                            rows.push(MenuRow {
                                kind: MenuRowKind::DisconnectWired,
                                label: "Desconectar",
                                right_label: None,
                                icon: Some(1),
                                right_icon: None,
                                path: CycleArena::alloc_str(bump, ac.path.as_str()),
                                dev_path: "",
                                ap_path: "",
                                active: false,
                                needs_pass: false,
                            });
                        }
                    }
                }

                let has_eth_saved = self
                    .state
                    .saved
                    .iter()
                    .any(|(_, s)| s.kind.as_str() == "802-3-ethernet" && !s.active);
                if has_eth_saved {
                    rows.push(MenuRow {
                        kind: MenuRowKind::DividerLabel,
                        label: "Disponibles",
                        right_label: None,
                        icon: None,
                        right_icon: None,
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: false,
                        needs_pass: false,
                    });
                    for (_, s) in self
                        .state
                        .saved
                        .iter()
                        .filter(|(_, s)| s.kind.as_str() == "802-3-ethernet" && !s.active)
                        .take(10)
                    {
                        rows.push(MenuRow {
                            kind: MenuRowKind::SavedWired,
                            label: CycleArena::alloc_str(bump, s.id.as_str()),
                            right_label: None,
                            icon: Some(0),
                            right_icon: None,
                            path: CycleArena::alloc_str(bump, s.path.as_str()),
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                    }
                }

                // Multi-device Wi-Fi blocks
                let wifi_devs: ArenaVec<_> = {
                    let mut v = ArenaVec::new_in(bump);
                    for (_, d) in self
                        .state
                        .devices
                        .iter()
                        .filter(|(_, d)| d.kind.as_str() == "wifi")
                    {
                        v.push(*d);
                    }
                    v
                };
                for wdev in wifi_devs.iter() {
                    if !rows.is_empty() {
                        rows.push(MenuRow {
                            kind: MenuRowKind::Separator,
                            label: "",
                            right_label: None,
                            icon: None,
                            right_icon: None,
                            path: "",
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                    }
                    let whdr = if wifi_devs.len() > 1 {
                        CycleArena::alloc_fmt(bump, format_args!("Wi-Fi ({})", wdev.iface))
                    } else {
                        "Redes Wi-Fi"
                    };
                    rows.push(MenuRow {
                        kind: MenuRowKind::WifiHeader,
                        label: whdr,
                        right_label: None,
                        icon: None,
                        right_icon: None,
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: false,
                        needs_pass: false,
                    });
                    if self.state.wireless_enabled {
                        for (_, ap) in self
                            .state
                            .wifi_aps
                            .iter()
                            .filter(|(_, ap)| ap.dev_path == wdev.dev_path)
                            .take(8)
                        {
                            let wifi_icon = match ap.strength {
                                76..=100 => 2,
                                51..=75 => 3,
                                26..=50 => 4,
                                _ => 5,
                            };
                            let right =
                                CycleArena::alloc_fmt(bump, format_args!("{}%", ap.strength));
                            rows.push(MenuRow {
                                kind: MenuRowKind::WifiAp,
                                label: CycleArena::alloc_str(bump, ap.ssid.as_str()),
                                right_label: Some(right),
                                icon: Some(wifi_icon),
                                right_icon: if ap.active {
                                    Some(10)
                                } else if ap.security.needs_password() {
                                    Some(6)
                                } else {
                                    None
                                },
                                path: CycleArena::alloc_str(bump, ap.saved_path.as_str()),
                                dev_path: CycleArena::alloc_str(bump, ap.dev_path.as_str()),
                                ap_path: CycleArena::alloc_str(bump, ap.ap_path.as_str()),
                                active: ap.active,
                                needs_pass: ap.security.needs_password(),
                            });
                        }
                        rows.push(MenuRow {
                            kind: MenuRowKind::HiddenWifi,
                            label: "Conectarse a una red Wi-Fi oculta...",
                            right_label: None,
                            icon: Some(7),
                            right_icon: None,
                            path: "",
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                        rows.push(MenuRow {
                            kind: MenuRowKind::OpenHotspot,
                            label: "Crear una red Wi-Fi nueva...",
                            right_label: None,
                            icon: Some(13),
                            right_icon: None,
                            path: "",
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                    }
                }

                // Floating VPN Submenu trigger
                rows.push(MenuRow {
                    kind: MenuRowKind::VpnSubTrigger,
                    label: "Conexiones VPN",
                    right_label: None,
                    icon: Some(8),
                    right_icon: Some(9),
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: self.state.has_vpn,
                    needs_pass: false,
                });
            }
        }

        // Keyboard navigation (↑ / ↓ / Enter)
        if input.key_down {
            let start = self.selected_idx.map(|i| i + 1).unwrap_or(0);
            if let Some(next) = (start..rows.len()).find(|&i| rows[i].kind.is_interactive()) {
                self.selected_idx = Some(next);
            }
        } else if input.key_up {
            let end = self.selected_idx.unwrap_or(rows.len());
            if let Some(prev) = (0..end).rev().find(|&i| rows[i].kind.is_interactive()) {
                self.selected_idx = Some(prev);
            }
        } else if input.key_enter {
            if let Some(idx) = self.selected_idx {
                if let Some(row) = rows.get(idx) {
                    if !self.activate_row(row) {
                        if let Some(path) = popup_socket_path(self.mode == MenuMode::VpnSubmenu) {
                            let _ = std::fs::remove_file(path);
                        }
                        return false;
                    }
                    let mut next_input = InputState::new();
                    next_input.pointer_pos = input.pointer_pos;
                    return self.frame(canvas, text, &next_input, theme, bump);
                }
            }
        }

        // Dispatch pointer activation before drawing, then rebuild changed row labels once.
        if input.pointer_just_released {
            let mut y = PAD_Y;
            for row in rows.iter() {
                let row_h = row_height(row.kind);
                if y + row_h > h - 4.0 {
                    break;
                }
                if row.kind.is_interactive()
                    && UiRect::new(8.0, y, w - 16.0, row_h)
                        .contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    if !self.activate_row(row) {
                        if let Some(path) = popup_socket_path(self.mode == MenuMode::VpnSubmenu) {
                            let _ = std::fs::remove_file(path);
                        }
                        return false;
                    }
                    let mut next_input = InputState::new();
                    next_input.pointer_pos = input.pointer_pos;
                    return self.frame(canvas, text, &next_input, theme, bump);
                }
                y += row_h;
            }
        }

        // Render rows
        let mut y = PAD_Y;
        let pad_x = 8.0_f32;
        let row_w = w - pad_x * 2.0;

        for (idx, row) in rows.iter().enumerate() {
            let row_h = row_height(row.kind);
            if y + row_h > h - 4.0 {
                break;
            }
            let r = UiRect::new(pad_x, y, row_w, row_h);
            y += row_h;

            match row.kind {
                MenuRowKind::Separator => {
                    canvas.fill_rect(
                        UiRect::new(pad_x + 4.0, r.y + (r.h - 1.0) * 0.5, row_w - 8.0, 1.0),
                        theme.border,
                    );
                }
                MenuRowKind::Header | MenuRowKind::WifiHeader => {
                    canvas.draw_text_system_sans(
                        text,
                        row.label,
                        UiRect::new(r.x + 8.0, r.y, r.w - 16.0, r.h),
                        theme.text_secondary,
                        theme.font_size - 1.0,
                        theme.line_height,
                        TextAlign::Left,
                    );
                }
                MenuRowKind::DividerLabel => {
                    let mid_y = r.y + r.h * 0.5;
                    let lw = (r.w - 86.0) * 0.5;
                    if lw > 8.0 {
                        canvas.fill_rect(UiRect::new(r.x + 6.0, mid_y, lw, 1.0), theme.border);
                        canvas.fill_rect(
                            UiRect::new(r.x + r.w - 6.0 - lw, mid_y, lw, 1.0),
                            theme.border,
                        );
                    }
                    canvas.draw_text_system_sans(
                        text,
                        row.label,
                        r,
                        theme.text_secondary,
                        theme.font_size - 1.0,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                _ => {
                    let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hovered {
                        self.selected_idx = Some(idx);
                    }
                    if hovered || self.selected_idx == Some(idx) {
                        canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                    }
                    let fg = if row.active && !row.kind.is_checkable_toggle() {
                        theme.accent
                    } else {
                        theme.text_primary
                    };
                    if let Some(icon_idx) = row.icon {
                        let icon_r = UiRect::new(r.x + 8.0, r.y + (r.h - 16.0) * 0.5, 16.0, 16.0);
                        self.icon_cache.draw_monochrome_icon(
                            canvas,
                            self.fluent_icons[icon_idx].as_str(),
                            icon_r,
                            fg,
                        );
                    }
                    let left_pad = if row.icon.is_some() { 30.0 } else { 10.0 };
                    let text_r = UiRect::new(r.x + left_pad, r.y, r.w - left_pad - 10.0, r.h);
                    canvas.draw_text_system_sans(
                        text,
                        row.label,
                        text_r,
                        fg,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    let right_fg = if row.active {
                        theme.accent
                    } else {
                        theme.text_secondary
                    };
                    if let Some(ri) = row.right_icon {
                        let right_r =
                            UiRect::new(r.x + r.w - 22.0, r.y + (r.h - 14.0) * 0.5, 14.0, 14.0);
                        self.icon_cache.draw_monochrome_icon(
                            canvas,
                            self.fluent_icons[ri].as_str(),
                            right_r,
                            right_fg,
                        );
                    }
                    if let Some(right) = row.right_label {
                        let right_text_r = if row.right_icon.is_some() {
                            UiRect::new(text_r.x, text_r.y, (text_r.w - 18.0).max(0.0), text_r.h)
                        } else {
                            text_r
                        };
                        canvas.draw_text_system_sans(
                            text,
                            right,
                            right_text_r,
                            right_fg,
                            theme.font_size - 1.0,
                            theme.line_height,
                            TextAlign::Right,
                        );
                    }
                }
            }
        }

        true
    }
}
