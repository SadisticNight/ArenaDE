#![forbid(unsafe_code)]
//! Native Kali 1:1 NetworkManager menu inside `rx-panel`.
//! All D-Bus queries run on a sleeping background worker; `draw()` does zero allocations.

use super::{spawn_sibling_args, PopupCommand, PopupGravity, PopupRequest};
use core_arena::{ArenaVec, Bump, InlineStr};
use core_ui::wayland::WakeHandle;
use core_ui::{
    ColorRgba, IconCache, InputState, RectWidget, SurfaceCanvas, TextAlign, TextEngine, Theme,
    UiRect,
};
use std::collections::HashMap;
use std::sync::{mpsc, Arc, OnceLock};
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const NM_SERVICE: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const NM_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_DEV_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIFI_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";

const WIDTH_CONNECTIONS: u32 = 268;
const WIDTH_CONTEXT: u32 = 244;
const PAD_Y: f32 = 8.0;
const ROW_H: f32 = 30.0;
const HEADER_H: f32 = 24.0;
const DIVIDER_H: f32 = 22.0;
const SEP_H: f32 = 9.0;

const FLUENT_ICONS: [&str; 15] = [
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
    "arrow_left",        // 10
    "checkmark",         // 11
    "info",              // 12
    "edit",              // 13
    "share",             // 14
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Connections,
    Vpn,
    Context,
}

#[derive(Clone, Copy, Default)]
struct ActiveEth {
    id: InlineStr<64>,
    active_path: InlineStr<96>,
}

#[derive(Clone, Copy, Default)]
struct SavedConn {
    id: InlineStr<64>,
    conn_path: InlineStr<96>,
    active_path: InlineStr<96>,
    active: bool,
}

#[derive(Clone, Copy, Default)]
struct WifiAp {
    ssid: InlineStr<64>,
    ap_path: InlineStr<96>,
    dev_path: InlineStr<96>,
    saved_path: InlineStr<96>,
    strength: u8,
    needs_pass: bool,
    active: bool,
}

#[derive(Clone, Copy)]
struct Snapshot {
    networking_enabled: bool,
    wireless_enabled: bool,
    wwan_enabled: bool,
    notifications_enabled: bool,
    has_wifi_dev: bool,
    has_modem: bool,
    has_vpn: bool,
    eth_active: [ActiveEth; 4],
    eth_active_len: usize,
    eth_saved: [SavedConn; 8],
    eth_saved_len: usize,
    wifi_aps: [WifiAp; 10],
    wifi_aps_len: usize,
    vpns: [SavedConn; 10],
    vpns_len: usize,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            networking_enabled: true,
            wireless_enabled: true,
            wwan_enabled: false,
            notifications_enabled: true,
            has_wifi_dev: false,
            has_modem: false,
            has_vpn: false,
            eth_active: [ActiveEth::default(); 4],
            eth_active_len: 0,
            eth_saved: [SavedConn::default(); 8],
            eth_saved_len: 0,
            wifi_aps: [WifiAp::default(); 10],
            wifi_aps_len: 0,
            vpns: [SavedConn::default(); 10],
            vpns_len: 0,
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Refresh,
    Activate {
        conn_path: InlineStr<96>,
        dev_path: InlineStr<96>,
        ap_path: InlineStr<96>,
    },
    Deactivate(InlineStr<96>),
    ToggleNetworking(bool),
    ToggleWifi(bool),
    ToggleWwan(bool),
    ToggleNotifications(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    Header,
    DividerLabel,
    Separator,
    ActiveWired,
    DisconnectWired,
    SavedWired,
    WifiAp,
    HiddenWifi,
    NewHotspot,
    VpnSubTrigger,
    VpnBack,
    VpnItem,
    ConfigureVpn,
    ToggleNetworking,
    ToggleWifi,
    ToggleWwan,
    ToggleNotifications,
    OpenInfo,
    OpenEdit,
    About,
}

impl RowKind {
    fn is_interactive(self) -> bool {
        !matches!(self, Self::Header | Self::DividerLabel | Self::Separator)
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

    fn height(self) -> f32 {
        match self {
            Self::Separator => SEP_H,
            Self::DividerLabel => DIVIDER_H,
            Self::Header => HEADER_H,
            _ => ROW_H,
        }
    }
}

#[derive(Clone, Copy)]
struct MenuRow<'a> {
    kind: RowKind,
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

pub struct NetMenu {
    mode: Mode,
    snapshot: Snapshot,
    show_about: bool,
    selected_idx: Option<usize>,
    tx: Option<mpsc::SyncSender<Action>>,
    rx: Option<mpsc::Receiver<Snapshot>>,
    waker: Arc<OnceLock<WakeHandle>>,
    icons: [InlineStr<192>; 15],
}

impl NetMenu {
    pub fn new(live: bool) -> Self {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".local/share"))
            })
            .unwrap_or_default()
            .join("arenade/menu-icons");
        let icons = std::array::from_fn(|i| {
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
        });
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let worker_waker = waker.clone();
        let (tx, rx) = if live {
            let (tx, actions) = mpsc::sync_channel(8);
            let (updates, rx) = mpsc::sync_channel(1);
            std::thread::spawn(move || worker(actions, updates, worker_waker));
            let _ = tx.try_send(Action::Refresh);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        Self {
            mode: Mode::Connections,
            snapshot: Snapshot {
                notifications_enabled: load_notifications_enabled(),
                ..Snapshot::default()
            },
            show_about: false,
            selected_idx: None,
            tx,
            rx,
            waker,
            icons,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn open(&mut self, mode: Mode) {
        self.mode = mode;
        self.show_about = false;
        self.selected_idx = None;
        self.send(Action::Refresh);
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            while let Ok(s) = rx.try_recv() {
                self.snapshot = s;
                changed = true;
            }
        }
        changed
    }

    fn send(&self, action: Action) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(action);
        }
    }

    pub fn desired_height(&self) -> u32 {
        let total = match self.mode {
            Mode::Context => {
                let mut rows = 5u32; // Net, Notif, Info, Edit, About
                if self.snapshot.has_wifi_dev {
                    rows += 1;
                }
                if self.snapshot.has_modem {
                    rows += 1;
                }
                (PAD_Y * 2.0) as u32 + rows * ROW_H as u32 + 2 * SEP_H as u32
            }
            Mode::Vpn => {
                let seps = u32::from(self.snapshot.vpns_len > 0);
                (PAD_Y * 2.0) as u32
                    + (1 + self.snapshot.vpns_len as u32 + 1) * ROW_H as u32
                    + seps * SEP_H as u32
            }
            Mode::Connections => {
                let mut h = PAD_Y * 2.0;
                let mut has_above = false;
                if self.snapshot.eth_active_len > 0 || self.snapshot.eth_saved_len > 0 {
                    h += HEADER_H;
                    has_above = true;
                    if self.snapshot.eth_active_len > 0 {
                        h += self.snapshot.eth_active_len as f32 * (ROW_H * 2.0);
                    }
                    if self.snapshot.eth_saved_len > 0 {
                        h += DIVIDER_H + self.snapshot.eth_saved_len as f32 * ROW_H;
                    }
                }
                if self.snapshot.has_wifi_dev {
                    if has_above {
                        h += SEP_H;
                    }
                    h += HEADER_H;
                    if self.snapshot.wireless_enabled {
                        h += (self.snapshot.wifi_aps_len as f32 + 2.0) * ROW_H;
                    }
                }
                h += ROW_H; // VPN Connections trigger
                h.ceil() as u32
            }
        };
        total.clamp(64, 560)
    }

    pub fn request(&self, anchor: UiRect, gravity: PopupGravity) -> PopupCommand {
        let width = match self.mode {
            Mode::Context => WIDTH_CONTEXT,
            Mode::Connections | Mode::Vpn => WIDTH_CONNECTIONS,
        };
        PopupCommand::Open(PopupRequest {
            anchor_rect: anchor,
            width,
            height: self.desired_height(),
            gravity,
            grab: true,
        })
    }

    fn activate(
        &mut self,
        kind: RowKind,
        path: &str,
        dev_path: &str,
        ap_path: &str,
        active: bool,
        needs_pass: bool,
    ) -> bool {
        match kind {
            RowKind::ActiveWired => false,
            RowKind::DisconnectWired => {
                self.send(Action::Deactivate(InlineStr::from_str_truncate(path)));
                false
            }
            RowKind::SavedWired => {
                self.send(Action::Activate {
                    conn_path: InlineStr::from_str_truncate(path),
                    dev_path: InlineStr::from_str_truncate("/"),
                    ap_path: InlineStr::from_str_truncate("/"),
                });
                false
            }
            RowKind::WifiAp => {
                if !path.is_empty() || !needs_pass {
                    self.send(Action::Activate {
                        conn_path: InlineStr::from_str_truncate(path),
                        dev_path: InlineStr::from_str_truncate(dev_path),
                        ap_path: InlineStr::from_str_truncate(ap_path),
                    });
                } else {
                    spawn_sibling_args("rx-net", &["--editor", "--tab", "wifi"]);
                }
                false
            }
            RowKind::HiddenWifi => {
                spawn_sibling_args("rx-net", &["--editor", "--tab", "wifi"]);
                false
            }
            RowKind::NewHotspot => {
                spawn_sibling_args("rx-net", &["--editor", "--tab", "hotspot"]);
                false
            }
            RowKind::VpnSubTrigger => {
                self.mode = Mode::Vpn;
                self.selected_idx = None;
                true
            }
            RowKind::VpnBack => {
                self.mode = Mode::Connections;
                self.selected_idx = None;
                true
            }
            RowKind::VpnItem => {
                if active {
                    self.send(Action::Deactivate(InlineStr::from_str_truncate(path)));
                } else {
                    self.send(Action::Activate {
                        conn_path: InlineStr::from_str_truncate(path),
                        dev_path: InlineStr::from_str_truncate("/"),
                        ap_path: InlineStr::from_str_truncate("/"),
                    });
                }
                false
            }
            RowKind::ConfigureVpn | RowKind::OpenEdit => {
                spawn_sibling_args("rx-net", &["--connection-editor"]);
                false
            }
            RowKind::OpenInfo => {
                spawn_sibling_args("rx-net", &["--editor", "--tab", "info"]);
                false
            }
            RowKind::ToggleNetworking => {
                let next = !self.snapshot.networking_enabled;
                self.snapshot.networking_enabled = next;
                self.send(Action::ToggleNetworking(next));
                false
            }
            RowKind::ToggleWifi => {
                let next = !self.snapshot.wireless_enabled;
                self.snapshot.wireless_enabled = next;
                self.send(Action::ToggleWifi(next));
                false
            }
            RowKind::ToggleWwan => {
                let next = !self.snapshot.wwan_enabled;
                self.snapshot.wwan_enabled = next;
                self.send(Action::ToggleWwan(next));
                false
            }
            RowKind::ToggleNotifications => {
                let next = !self.snapshot.notifications_enabled;
                self.snapshot.notifications_enabled = next;
                self.send(Action::ToggleNotifications(next));
                true
            }
            RowKind::About => {
                self.show_about = !self.show_about;
                true
            }
            RowKind::Header | RowKind::DividerLabel | RowKind::Separator => true,
        }
    }

    pub fn draw(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        let root = UiRect::new(0.0, 0.0, w, h);
        let radius = theme.border_radius.max(8.0);
        RectWidget::rounded_bordered(root, theme.bg_window, theme.border, radius)
            .draw_surface(canvas, theme);

        let mut next_selected = self.selected_idx;
        let activated = {
            let rows = build_rows(self.mode, &self.snapshot, self.show_about, bump);
            if input.key_down {
                let start = next_selected.map(|i| i + 1).unwrap_or(0);
                if let Some(next) = (start..rows.len()).find(|&i| rows[i].kind.is_interactive()) {
                    next_selected = Some(next);
                }
            } else if input.key_up {
                let end = next_selected.unwrap_or(rows.len());
                if let Some(prev) = (0..end).rev().find(|&i| rows[i].kind.is_interactive()) {
                    next_selected = Some(prev);
                }
            }

            let mut clicked_row = None;
            if input.key_enter {
                if let Some(idx) = next_selected {
                    if let Some(row) = rows.get(idx).copied() {
                        clicked_row = Some(row);
                    }
                }
            } else if input.pointer_just_released {
                let mut y = PAD_Y;
                for row in rows.iter() {
                    let row_h = row.kind.height();
                    if y + row_h > h - 2.0 {
                        break;
                    }
                    if row.kind.is_interactive()
                        && UiRect::new(8.0, y, w - 16.0, row_h)
                            .contains(input.pointer_pos.0, input.pointer_pos.1)
                    {
                        clicked_row = Some(*row);
                        break;
                    }
                    y += row_h;
                }
            }
            clicked_row.map(|r| {
                (
                    r.kind,
                    InlineStr::<96>::from_str_truncate(r.path),
                    InlineStr::<96>::from_str_truncate(r.dev_path),
                    InlineStr::<96>::from_str_truncate(r.ap_path),
                    r.active,
                    r.needs_pass,
                )
            })
        };
        self.selected_idx = next_selected;

        if let Some((kind, path, dev_path, ap_path, active, needs_pass)) = activated {
            if !self.activate(
                kind,
                path.as_str(),
                dev_path.as_str(),
                ap_path.as_str(),
                active,
                needs_pass,
            ) {
                return false;
            }
        }

        let mut hovered_idx = self.selected_idx;
        {
            let rows = build_rows(self.mode, &self.snapshot, self.show_about, bump);
            let mut y = PAD_Y;
            let pad_x = 8.0_f32;
            let row_w = w - pad_x * 2.0;

            for (idx, row) in rows.iter().enumerate() {
                let row_h = row.kind.height();
                if y + row_h > h - 2.0 {
                    break;
                }
                let r = UiRect::new(pad_x, y, row_w, row_h);
                y += row_h;

                match row.kind {
                    RowKind::Separator => {
                        canvas.fill_rect(
                            UiRect::new(pad_x + 4.0, r.y + (r.h - 1.0) * 0.5, row_w - 8.0, 1.0),
                            theme.border,
                        );
                    }
                    RowKind::Header => {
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
                    RowKind::DividerLabel => {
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
                            hovered_idx = Some(idx);
                        }
                        if hovered || hovered_idx == Some(idx) {
                            canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                        }
                        let fg = if row.active && !row.kind.is_checkable_toggle() {
                            theme.accent
                        } else {
                            theme.text_primary
                        };
                        if let Some(icon_idx) = row.icon {
                            let icon_r =
                                UiRect::new(r.x + 8.0, r.y + (r.h - 16.0) * 0.5, 16.0, 16.0);
                            cache.draw_monochrome_icon(
                                canvas,
                                self.icons[icon_idx].as_str(),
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
                            cache.draw_monochrome_icon(
                                canvas,
                                self.icons[ri].as_str(),
                                right_r,
                                right_fg,
                            );
                        }
                        if let Some(right) = row.right_label {
                            let right_text_r = if row.right_icon.is_some() {
                                UiRect::new(
                                    text_r.x,
                                    text_r.y,
                                    (text_r.w - 18.0).max(0.0),
                                    text_r.h,
                                )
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
        }
        self.selected_idx = hovered_idx;

        true
    }
}

fn build_rows<'a>(
    mode: Mode,
    snapshot: &'a Snapshot,
    show_about: bool,
    bump: &'a Bump,
) -> ArenaVec<'a, MenuRow<'a>> {
    let mut rows = ArenaVec::new_in(bump);
    match mode {
        Mode::Context => {
            rows.push(MenuRow {
                kind: RowKind::ToggleNetworking,
                label: "Activar la red",
                right_label: None,
                icon: Some(0),
                right_icon: if snapshot.networking_enabled {
                    Some(11)
                } else {
                    None
                },
                path: "",
                dev_path: "",
                ap_path: "",
                active: snapshot.networking_enabled,
                needs_pass: false,
            });
            if snapshot.has_wifi_dev {
                rows.push(MenuRow {
                    kind: RowKind::ToggleWifi,
                    label: "Activar el Wi-Fi",
                    right_label: None,
                    icon: Some(2),
                    right_icon: if snapshot.wireless_enabled {
                        Some(11)
                    } else {
                        None
                    },
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: snapshot.wireless_enabled,
                    needs_pass: false,
                });
            }
            if snapshot.has_modem {
                rows.push(MenuRow {
                    kind: RowKind::ToggleWwan,
                    label: "Activar banda ancha móvil",
                    right_label: None,
                    icon: Some(14),
                    right_icon: if snapshot.wwan_enabled {
                        Some(11)
                    } else {
                        None
                    },
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: snapshot.wwan_enabled,
                    needs_pass: false,
                });
            }
            rows.push(MenuRow {
                kind: RowKind::ToggleNotifications,
                label: "Activar las notificaciones",
                right_label: None,
                icon: Some(12),
                right_icon: if snapshot.notifications_enabled {
                    Some(11)
                } else {
                    None
                },
                path: "",
                dev_path: "",
                ap_path: "",
                active: snapshot.notifications_enabled,
                needs_pass: false,
            });
            rows.push(MenuRow {
                kind: RowKind::Separator,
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
                kind: RowKind::OpenInfo,
                label: "Información de la conexión",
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
                kind: RowKind::OpenEdit,
                label: "Editar las conexiones...",
                right_label: None,
                icon: Some(13),
                right_icon: None,
                path: "",
                dev_path: "",
                ap_path: "",
                active: false,
                needs_pass: false,
            });
            rows.push(MenuRow {
                kind: RowKind::Separator,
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
                kind: RowKind::About,
                label: if show_about {
                    "rx-net 0.1 (ArenaDE)"
                } else {
                    "Acerca de"
                },
                right_label: None,
                icon: Some(12),
                right_icon: None,
                path: "",
                dev_path: "",
                ap_path: "",
                active: show_about,
                needs_pass: false,
            });
        }
        Mode::Vpn => {
            rows.push(MenuRow {
                kind: RowKind::VpnBack,
                label: "Conexiones VPN",
                right_label: None,
                icon: Some(10),
                right_icon: None,
                path: "",
                dev_path: "",
                ap_path: "",
                active: false,
                needs_pass: false,
            });
            for vpn in &snapshot.vpns[..snapshot.vpns_len] {
                rows.push(MenuRow {
                    kind: RowKind::VpnItem,
                    label: vpn.id.as_str(),
                    right_label: None,
                    icon: Some(8),
                    right_icon: if vpn.active { Some(11) } else { None },
                    path: if vpn.active {
                        vpn.active_path.as_str()
                    } else {
                        vpn.conn_path.as_str()
                    },
                    dev_path: "",
                    ap_path: "",
                    active: vpn.active,
                    needs_pass: false,
                });
            }
            if snapshot.vpns_len > 0 {
                rows.push(MenuRow {
                    kind: RowKind::Separator,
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
                kind: RowKind::ConfigureVpn,
                label: "Configurar VPN...",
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
        Mode::Connections => {
            let has_eth = snapshot.eth_active_len > 0 || snapshot.eth_saved_len > 0;
            if has_eth {
                rows.push(MenuRow {
                    kind: RowKind::Header,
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
                for eth in &snapshot.eth_active[..snapshot.eth_active_len] {
                    rows.push(MenuRow {
                        kind: RowKind::ActiveWired,
                        label: eth.id.as_str(),
                        right_label: None,
                        icon: Some(0),
                        right_icon: Some(11),
                        path: eth.active_path.as_str(),
                        dev_path: "",
                        ap_path: "",
                        active: true,
                        needs_pass: false,
                    });
                    rows.push(MenuRow {
                        kind: RowKind::DisconnectWired,
                        label: "Desconectar",
                        right_label: None,
                        icon: Some(1),
                        right_icon: None,
                        path: eth.active_path.as_str(),
                        dev_path: "",
                        ap_path: "",
                        active: false,
                        needs_pass: false,
                    });
                }
                if snapshot.eth_saved_len > 0 {
                    rows.push(MenuRow {
                        kind: RowKind::DividerLabel,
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
                    for saved in &snapshot.eth_saved[..snapshot.eth_saved_len] {
                        rows.push(MenuRow {
                            kind: RowKind::SavedWired,
                            label: saved.id.as_str(),
                            right_label: None,
                            icon: Some(0),
                            right_icon: None,
                            path: saved.conn_path.as_str(),
                            dev_path: "",
                            ap_path: "",
                            active: false,
                            needs_pass: false,
                        });
                    }
                }
            }

            if snapshot.has_wifi_dev {
                if has_eth {
                    rows.push(MenuRow {
                        kind: RowKind::Separator,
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
                    kind: RowKind::Header,
                    label: "Redes Wi-Fi",
                    right_label: None,
                    icon: None,
                    right_icon: None,
                    path: "",
                    dev_path: "",
                    ap_path: "",
                    active: false,
                    needs_pass: false,
                });
                if snapshot.wireless_enabled {
                    for ap in &snapshot.wifi_aps[..snapshot.wifi_aps_len] {
                        let wifi_icon = match ap.strength {
                            76..=100 => 2,
                            51..=75 => 3,
                            26..=50 => 4,
                            _ => 5,
                        };
                        let right = core_arena::CycleArena::alloc_fmt(
                            bump,
                            format_args!("{}%", ap.strength),
                        );
                        rows.push(MenuRow {
                            kind: RowKind::WifiAp,
                            label: ap.ssid.as_str(),
                            right_label: Some(right),
                            icon: Some(wifi_icon),
                            right_icon: if ap.active {
                                Some(11)
                            } else if ap.needs_pass {
                                Some(6)
                            } else {
                                None
                            },
                            path: ap.saved_path.as_str(),
                            dev_path: ap.dev_path.as_str(),
                            ap_path: ap.ap_path.as_str(),
                            active: ap.active,
                            needs_pass: ap.needs_pass,
                        });
                    }
                    rows.push(MenuRow {
                        kind: RowKind::HiddenWifi,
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
                        kind: RowKind::NewHotspot,
                        label: "Crear una red Wi-Fi nueva...",
                        right_label: None,
                        icon: Some(14),
                        right_icon: None,
                        path: "",
                        dev_path: "",
                        ap_path: "",
                        active: false,
                        needs_pass: false,
                    });
                }
            }

            rows.push(MenuRow {
                kind: RowKind::VpnSubTrigger,
                label: "Conexiones VPN",
                right_label: None,
                icon: Some(8),
                right_icon: Some(9),
                path: "",
                dev_path: "",
                ap_path: "",
                active: snapshot.has_vpn,
                needs_pass: false,
            });
        }
    }
    rows
}

fn notif_config_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("arenade").join("rx-net.conf")
}

fn load_notifications_enabled() -> bool {
    std::fs::read_to_string(notif_config_path())
        .map(|raw| !raw.contains("notifications=0"))
        .unwrap_or(true)
}

fn save_notifications_enabled(enabled: bool) {
    let path = notif_config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        path,
        if enabled {
            "notifications=1\n"
        } else {
            "notifications=0\n"
        },
    );
}

macro_rules! dbus_call {
    ($conn:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some(NM_SERVICE), $path, Some($iface), $method, $body)
            .and_then(|msg| msg.body().deserialize())
    }};
}

macro_rules! dbus_call_void {
    ($conn:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some(NM_SERVICE), $path, Some($iface), $method, $body)
            .map(|_| ())
    }};
}

fn dbus_get_all(
    conn: &Connection,
    path: &str,
    iface: &str,
) -> zbus::Result<HashMap<String, OwnedValue>> {
    dbus_call!(
        conn,
        path,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        &(iface,)
    )
}

fn dbus_get_prop<T>(conn: &Connection, path: &str, iface: &str, prop: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    let val: OwnedValue = dbus_call!(
        conn,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(iface, prop)
    )
    .ok()?;
    T::try_from(val).ok()
}

fn dbus_set_prop(conn: &Connection, path: &str, iface: &str, prop: &str, value: Value<'_>) {
    let _ = dbus_call_void!(
        conn,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        &(iface, prop, value)
    );
}

fn map_str(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.downcast_ref::<&str>().ok().map(str::to_string))
        .unwrap_or_default()
}

fn map_bool(map: &HashMap<String, OwnedValue>, key: &str, default: bool) -> bool {
    map.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(default)
}

fn map_u32(map: &HashMap<String, OwnedValue>, key: &str, default: u32) -> u32 {
    map.get(key)
        .and_then(|v| v.downcast_ref::<u32>().ok())
        .unwrap_or(default)
}

fn worker(
    actions: mpsc::Receiver<Action>,
    updates: mpsc::SyncSender<Snapshot>,
    waker: Arc<OnceLock<WakeHandle>>,
) {
    let Ok(conn) = Connection::system() else {
        return;
    };
    while let Ok(action) = actions.recv() {
        match action {
            Action::Refresh => {}
            Action::Activate {
                conn_path,
                dev_path,
                ap_path,
            } => {
                if let (Ok(c), Ok(d), Ok(a)) = (
                    OwnedObjectPath::try_from(if conn_path.is_empty() {
                        "/"
                    } else {
                        conn_path.as_str()
                    }),
                    OwnedObjectPath::try_from(if dev_path.is_empty() {
                        "/"
                    } else {
                        dev_path.as_str()
                    }),
                    OwnedObjectPath::try_from(if ap_path.is_empty() {
                        "/"
                    } else {
                        ap_path.as_str()
                    }),
                ) {
                    if conn_path.is_empty() {
                        let settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
                        let _: Result<(OwnedObjectPath, OwnedObjectPath), _> = dbus_call!(
                            &conn,
                            NM_PATH,
                            NM_IFACE,
                            "AddAndActivateConnection",
                            &(settings, d, a)
                        );
                    } else {
                        let _: Result<OwnedObjectPath, _> =
                            dbus_call!(&conn, NM_PATH, NM_IFACE, "ActivateConnection", &(c, d, a));
                    }
                }
            }
            Action::Deactivate(active_path) => {
                if let Ok(a) = OwnedObjectPath::try_from(active_path.as_str()) {
                    let _ =
                        dbus_call_void!(&conn, NM_PATH, NM_IFACE, "DeactivateConnection", &(a,));
                }
            }
            Action::ToggleNetworking(enabled) => {
                let _ = dbus_call_void!(&conn, NM_PATH, NM_IFACE, "Enable", &(enabled,));
            }
            Action::ToggleWifi(enabled) => {
                dbus_set_prop(
                    &conn,
                    NM_PATH,
                    NM_IFACE,
                    "WirelessEnabled",
                    Value::from(enabled),
                );
            }
            Action::ToggleWwan(enabled) => {
                dbus_set_prop(
                    &conn,
                    NM_PATH,
                    NM_IFACE,
                    "WwanEnabled",
                    Value::from(enabled),
                );
            }
            Action::ToggleNotifications(enabled) => {
                save_notifications_enabled(enabled);
            }
        }
        let snap = read_snapshot(&conn);
        let _ = updates.try_send(snap);
        if let Some(w) = waker.get() {
            w.wake();
        }
    }
}

fn read_snapshot(conn: &Connection) -> Snapshot {
    let mut snap = Snapshot {
        notifications_enabled: load_notifications_enabled(),
        ..Snapshot::default()
    };
    let Ok(nm_props) = dbus_get_all(conn, NM_PATH, NM_IFACE) else {
        return snap;
    };
    snap.networking_enabled = map_bool(&nm_props, "NetworkingEnabled", true);
    snap.wireless_enabled = map_bool(&nm_props, "WirelessEnabled", true);
    snap.wwan_enabled = map_bool(&nm_props, "WwanEnabled", false);

    let active_paths: Vec<OwnedObjectPath> = nm_props
        .get("ActiveConnections")
        .and_then(|v| <Vec<OwnedObjectPath>>::try_from(v.clone()).ok())
        .unwrap_or_default();
    let mut active_by_conn: Vec<(String, String, String)> = Vec::new();
    for apath in active_paths {
        let Ok(ap_props) = dbus_get_all(conn, apath.as_str(), NM_ACTIVE_IFACE) else {
            continue;
        };
        let id = map_str(&ap_props, "Id");
        let kind = map_str(&ap_props, "Type");
        let is_vpn =
            map_bool(&ap_props, "Vpn", false) || matches!(kind.as_str(), "vpn" | "wireguard");
        if is_vpn {
            snap.has_vpn = true;
        }
        if kind == "802-3-ethernet" && snap.eth_active_len < snap.eth_active.len() {
            snap.eth_active[snap.eth_active_len] = ActiveEth {
                id: InlineStr::from_str_truncate(&id),
                active_path: InlineStr::from_str_truncate(apath.as_str()),
            };
            snap.eth_active_len += 1;
        }
        let conn_obj = ap_props
            .get("Connection")
            .and_then(|v| <OwnedObjectPath>::try_from(v.clone()).ok())
            .map(|p| p.to_string())
            .unwrap_or_default();
        active_by_conn.push((conn_obj, apath.to_string(), id));
    }

    let mut saved_wifi: Vec<(String, String)> = Vec::new();
    let conns_res: zbus::Result<Vec<OwnedObjectPath>> = dbus_call!(
        conn,
        NM_SETTINGS_PATH,
        NM_SETTINGS_IFACE,
        "ListConnections",
        &()
    );
    if let Ok(conns) = conns_res {
        for cpath in conns {
            let map_res: zbus::Result<HashMap<String, HashMap<String, OwnedValue>>> =
                dbus_call!(conn, cpath.as_str(), NM_CONN_IFACE, "GetSettings", &());
            let Ok(map) = map_res else {
                continue;
            };
            let Some(csec) = map.get("connection") else {
                continue;
            };
            let id = csec
                .get("id")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .unwrap_or("");
            let kind = csec
                .get("type")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .unwrap_or("");
            let active_match = active_by_conn
                .iter()
                .find(|(cp_str, _, _)| cp_str == cpath.as_str());
            if kind == "802-3-ethernet"
                && active_match.is_none()
                && snap.eth_saved_len < snap.eth_saved.len()
            {
                snap.eth_saved[snap.eth_saved_len] = SavedConn {
                    id: InlineStr::from_str_truncate(id),
                    conn_path: InlineStr::from_str_truncate(cpath.as_str()),
                    active_path: InlineStr::new(),
                    active: false,
                };
                snap.eth_saved_len += 1;
            } else if matches!(kind, "vpn" | "wireguard") && snap.vpns_len < snap.vpns.len() {
                snap.vpns[snap.vpns_len] = SavedConn {
                    id: InlineStr::from_str_truncate(id),
                    conn_path: InlineStr::from_str_truncate(cpath.as_str()),
                    active_path: InlineStr::from_str_truncate(
                        active_match.map(|(_, a, _)| a.as_str()).unwrap_or(""),
                    ),
                    active: active_match.is_some(),
                };
                snap.vpns_len += 1;
            } else if kind == "802-11-wireless" {
                let ssid = map
                    .get("802-11-wireless")
                    .and_then(|w| w.get("ssid"))
                    .and_then(|v| Vec::<u8>::try_from(v.try_clone().ok()?).ok())
                    .and_then(|b| String::from_utf8(b).ok())
                    .unwrap_or_else(|| id.to_owned());
                saved_wifi.push((ssid, cpath.to_string()));
            }
        }
    }

    let mut aps: Vec<WifiAp> = Vec::new();
    let devices: Vec<OwnedObjectPath> = nm_props
        .get("Devices")
        .and_then(|v| <Vec<OwnedObjectPath>>::try_from(v.clone()).ok())
        .unwrap_or_default();
    for dpath in devices {
        let Some(dtype) = dbus_get_prop::<u32>(conn, dpath.as_str(), NM_DEV_IFACE, "DeviceType")
        else {
            continue;
        };
        if dtype == 8 {
            snap.has_modem = true;
            continue;
        }
        if dtype != 2 {
            continue;
        }
        snap.has_wifi_dev = true;
        if !snap.wireless_enabled {
            continue;
        }
        let active_ap = dbus_get_prop::<OwnedObjectPath>(
            conn,
            dpath.as_str(),
            NM_WIFI_IFACE,
            "ActiveAccessPoint",
        )
        .map(|p| p.to_string())
        .unwrap_or_default();
        let ap_paths_res: zbus::Result<Vec<OwnedObjectPath>> = dbus_call!(
            conn,
            dpath.as_str(),
            NM_WIFI_IFACE,
            "GetAllAccessPoints",
            &()
        );
        let Ok(ap_paths) = ap_paths_res else {
            continue;
        };
        for ap_path in ap_paths {
            let Ok(ap_props) = dbus_get_all(conn, ap_path.as_str(), NM_AP_IFACE) else {
                continue;
            };
            let ssid_bytes: Vec<u8> = ap_props
                .get("Ssid")
                .and_then(|v| <Vec<u8>>::try_from(v.clone()).ok())
                .unwrap_or_default();
            let Ok(ssid) = String::from_utf8(ssid_bytes) else {
                continue;
            };
            if ssid.is_empty() {
                continue;
            }
            let strength = ap_props
                .get("Strength")
                .and_then(|v| v.downcast_ref::<u8>().ok())
                .unwrap_or(0);
            let flags = map_u32(&ap_props, "Flags", 0);
            let wpa_flags = map_u32(&ap_props, "WpaFlags", 0);
            let rsn_flags = map_u32(&ap_props, "RsnFlags", 0);
            let needs_pass = (flags & 0x1) != 0 || (wpa_flags | rsn_flags) != 0;
            let active = ap_path.as_str() == active_ap;
            let saved_path = saved_wifi
                .iter()
                .find(|(s, _)| s == &ssid)
                .map(|(_, p)| p.as_str())
                .unwrap_or("");
            if let Some(existing) = aps.iter_mut().find(|x| x.ssid.as_str() == ssid) {
                if active || (!existing.active && strength > existing.strength) {
                    *existing = WifiAp {
                        ssid: InlineStr::from_str_truncate(&ssid),
                        ap_path: InlineStr::from_str_truncate(ap_path.as_str()),
                        dev_path: InlineStr::from_str_truncate(dpath.as_str()),
                        saved_path: InlineStr::from_str_truncate(saved_path),
                        strength,
                        needs_pass,
                        active,
                    };
                }
            } else {
                aps.push(WifiAp {
                    ssid: InlineStr::from_str_truncate(&ssid),
                    ap_path: InlineStr::from_str_truncate(ap_path.as_str()),
                    dev_path: InlineStr::from_str_truncate(dpath.as_str()),
                    saved_path: InlineStr::from_str_truncate(saved_path),
                    strength,
                    needs_pass,
                    active,
                });
            }
        }
    }
    aps.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.strength.cmp(&a.strength))
    });
    for ap in aps.into_iter().take(snap.wifi_aps.len()) {
        snap.wifi_aps[snap.wifi_aps_len] = ap;
        snap.wifi_aps_len += 1;
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_arena::CycleArena;

    fn populated_menu() -> NetMenu {
        let mut menu = NetMenu::new(false);
        menu.snapshot.has_wifi_dev = true;
        menu.snapshot.has_vpn = true;
        menu.snapshot.eth_active[0] = ActiveEth {
            id: InlineStr::from_str_truncate("Conexión cableada 1"),
            active_path: InlineStr::from_str_truncate("/active/1"),
        };
        menu.snapshot.eth_active_len = 1;
        menu.snapshot.wifi_aps[0] = WifiAp {
            ssid: InlineStr::from_str_truncate("Corp-WiFi"),
            ap_path: InlineStr::from_str_truncate("/ap/1"),
            dev_path: InlineStr::from_str_truncate("/dev/1"),
            saved_path: InlineStr::from_str_truncate("/conn/1"),
            strength: 85,
            needs_pass: true,
            active: true,
        };
        menu.snapshot.wifi_aps_len = 1;
        menu.snapshot.vpns[0] = SavedConn {
            id: InlineStr::from_str_truncate("HTB-Lab"),
            conn_path: InlineStr::from_str_truncate("/vpn/1"),
            active_path: InlineStr::new(),
            active: false,
        };
        menu.snapshot.vpns_len = 1;
        menu
    }

    #[test]
    fn net_menu_zero_arena_growth_over_100_frames_after_warmup() {
        let mut menu = populated_menu();
        let mut arena = CycleArena::new();
        let mut cache = IconCache::new("hicolor");
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();

        for mode in [Mode::Connections, Mode::Vpn, Mode::Context] {
            menu.open(mode);
            let h = menu.desired_height();
            let w = if mode == Mode::Context {
                WIDTH_CONTEXT
            } else {
                WIDTH_CONNECTIONS
            };
            let mut canvas = SurfaceCanvas::new(w, h).unwrap();
            assert!(arena.scope(|b| menu.draw(
                &mut canvas,
                &mut text,
                &mut cache,
                &input,
                &theme,
                b
            )));
            let baseline = arena.allocated_bytes();
            for _ in 0..100 {
                assert!(arena.scope(|b| menu.draw(
                    &mut canvas,
                    &mut text,
                    &mut cache,
                    &input,
                    &theme,
                    b
                )));
            }
            assert_eq!(arena.allocated_bytes(), baseline);
        }
    }

    #[test]
    fn net_menu_desired_height_matches_rows() {
        let mut menu = populated_menu();
        let mut arena = CycleArena::new();
        for mode in [Mode::Connections, Mode::Vpn, Mode::Context] {
            menu.open(mode);
            arena.scope(|b| {
                let rows = build_rows(menu.mode, &menu.snapshot, menu.show_about, b);
                let expected: f32 = PAD_Y * 2.0 + rows.iter().map(|r| r.kind.height()).sum::<f32>();
                assert_eq!(menu.desired_height(), expected.ceil() as u32);
            });
        }
    }
}
