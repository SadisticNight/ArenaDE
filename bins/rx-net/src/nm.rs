#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::net::{Ipv4Addr, Ipv6Addr};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr};
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum NmConnectivityState {
    Unknown,
    Disconnected,
    Connecting,
    ConnectedLocal,
    ConnectedSite,
    ConnectedGlobal,
}

impl NmConnectivityState {
    pub fn from_nm_u32(val: u32) -> Self {
        match val {
            20 | 30 => Self::Disconnected,
            40 => Self::Connecting,
            50 => Self::ConnectedLocal,
            60 => Self::ConnectedSite,
            70 => Self::ConnectedGlobal,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Disconnected => "Disconnected",
            Self::Connecting => "Connecting",
            Self::ConnectedLocal => "Local only",
            Self::ConnectedSite => "Site connected",
            Self::ConnectedGlobal => "Connected",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum NmPortalState {
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}

impl NmPortalState {
    pub fn from_nm_u32(val: u32) -> Self {
        match val {
            1 => Self::None,
            2 => Self::Portal,
            3 => Self::Limited,
            4 => Self::Full,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::None => "No internet",
            Self::Portal => "Captive portal",
            Self::Limited => "Limited",
            Self::Full => "Full internet",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum WifiSecurity {
    Open,
    Wep,
    WpaPsk,
    Wpa2Psk,
    Wpa3Sae,
    Enterprise8021x,
}

impl WifiSecurity {
    pub fn from_ap_flags(flags: u32, wpa_flags: u32, rsn_flags: u32) -> Self {
        const NM_802_11_AP_FLAGS_PRIVACY: u32 = 0x1;
        const NM_802_11_AP_SEC_KEY_MGMT_PSK: u32 = 0x100;
        const NM_802_11_AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;
        const NM_802_11_AP_SEC_KEY_MGMT_SAE: u32 = 0x400;

        let all_sec = wpa_flags | rsn_flags;
        if (all_sec & NM_802_11_AP_SEC_KEY_MGMT_802_1X) != 0 {
            Self::Enterprise8021x
        } else if (rsn_flags & NM_802_11_AP_SEC_KEY_MGMT_SAE) != 0 {
            Self::Wpa3Sae
        } else if (rsn_flags & NM_802_11_AP_SEC_KEY_MGMT_PSK) != 0 {
            Self::Wpa2Psk
        } else if (wpa_flags & NM_802_11_AP_SEC_KEY_MGMT_PSK) != 0 {
            Self::WpaPsk
        } else if (flags & NM_802_11_AP_FLAGS_PRIVACY) != 0 || all_sec != 0 {
            Self::Wep
        } else {
            Self::Open
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Wep => "WEP",
            Self::WpaPsk => "WPA",
            Self::Wpa2Psk => "WPA2",
            Self::Wpa3Sae => "WPA3",
            Self::Enterprise8021x => "802.1X",
        }
    }

    pub fn needs_password(self) -> bool {
        !matches!(self, Self::Open)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ActiveConnSlot {
    pub id: InlineStr<64>,
    pub uuid: InlineStr<40>,
    pub kind: InlineStr<24>,
    pub dev: InlineStr<32>,
    pub path: InlineStr<96>,
    pub is_vpn: bool,
    pub ip4: InlineStr<32>,
    pub gateway4: InlineStr<32>,
    pub dns4: InlineStr<64>,
    pub ip6: InlineStr<48>,
    pub hw_addr: InlineStr<24>,
    pub driver: InlineStr<32>,
    pub speed_mbps: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct WifiApSlot {
    pub ssid: InlineStr<64>,
    pub bssid: InlineStr<20>,
    pub ap_path: InlineStr<96>,
    pub dev_path: InlineStr<96>,
    pub strength: u8,
    pub freq_mhz: u32,
    pub security: WifiSecurity,
    pub active: bool,
    pub saved_path: InlineStr<96>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EapMethod {
    Peap,
    Ttls,
    Tls,
}

impl EapMethod {
    pub fn as_nm_str(self) -> &'static str {
        match self {
            Self::Peap => "peap",
            Self::Ttls => "ttls",
            Self::Tls => "tls",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Peap => "PEAP",
            Self::Ttls => "TTLS",
            Self::Tls => "TLS",
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct EnterpriseConfig<'a> {
    pub method: EapMethod,
    pub identity: &'a str,
    pub anon_identity: &'a str,
    pub password: &'a str,
    pub ca_cert_path: &'a str,
    pub client_cert_path: &'a str,
    pub private_key_path: &'a str,
    pub private_key_pass: &'a str,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModemSlot {
    pub path: InlineStr<96>,
    pub sim_path: InlineStr<96>,
    pub model: InlineStr<48>,
    pub operator: InlineStr<48>,
    pub state_label: InlineStr<24>,
    pub unlock_required: InlineStr<24>,
    pub signal: u8,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BluetoothSlot {
    pub name: InlineStr<48>,
    pub address: InlineStr<24>,
    pub dev_path: InlineStr<96>,
    pub paired: bool,
    pub connected: bool,
    pub has_pan: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SavedConnSlot {
    pub id: InlineStr<64>,
    pub uuid: InlineStr<40>,
    pub kind: InlineStr<24>,
    pub ssid: InlineStr<64>,
    pub path: InlineStr<96>,
    pub autoconnect: bool,
    pub autoconnect_prio: i32,
    pub ipv4_manual: bool,
    pub ipv4_addr: InlineStr<32>,
    pub ipv4_prefix: u8,
    pub ipv4_gateway: InlineStr<32>,
    pub ipv4_dns: InlineStr<64>,
    pub ipv4_route: InlineStr<48>,
    pub ipv6_method: InlineStr<16>,
    pub ipv6_addr: InlineStr<48>,
    pub ipv6_prefix: u8,
    pub ipv6_gateway: InlineStr<48>,
    pub ipv6_dns: InlineStr<64>,
    pub mtu: u32,
    pub cloned_mac: InlineStr<24>,
    pub proxy_pac: InlineStr<96>,
    pub active: bool,
    pub active_path: InlineStr<96>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceSlot {
    pub iface: InlineStr<32>,
    pub kind: InlineStr<20>,
    pub dev_path: InlineStr<96>,
    pub state_label: InlineStr<24>,
    pub hw_addr: InlineStr<24>,
    pub driver: InlineStr<32>,
    pub managed: bool,
    pub connected: bool,
    pub speed_mbps: u32,
}

#[derive(Debug)]
pub struct NetState {
    pub connectivity: NmConnectivityState,
    pub portal: NmPortalState,
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub wwan_enabled: bool,
    pub primary_type: InlineStr<24>,
    pub primary_wifi_strength: u8,
    pub primary_ssid: InlineStr<64>,
    pub has_vpn: bool,
    pub wifi_dev_path: InlineStr<96>,
    pub conns: FixedSlotArena<ActiveConnSlot, 16>,
    pub wifi_aps: FixedSlotArena<WifiApSlot, 48>,
    pub saved: FixedSlotArena<SavedConnSlot, 48>,
    pub devices: FixedSlotArena<DeviceSlot, 16>,
    pub modems: FixedSlotArena<ModemSlot, 8>,
    pub bt_devices: FixedSlotArena<BluetoothSlot, 16>,
}

impl NetState {
    pub fn new() -> Self {
        Self {
            connectivity: NmConnectivityState::Unknown,
            portal: NmPortalState::Unknown,
            networking_enabled: true,
            wireless_enabled: true,
            wwan_enabled: true,
            primary_type: InlineStr::new(),
            primary_wifi_strength: 0,
            primary_ssid: InlineStr::new(),
            has_vpn: false,
            wifi_dev_path: InlineStr::new(),
            conns: FixedSlotArena::new(),
            wifi_aps: FixedSlotArena::new(),
            saved: FixedSlotArena::new(),
            devices: FixedSlotArena::new(),
            modems: FixedSlotArena::new(),
            bt_devices: FixedSlotArena::new(),
        }
    }

    pub(crate) fn content_key(&self) -> u64 {
        let mut key = std::collections::hash_map::DefaultHasher::new();
        self.connectivity.hash(&mut key);
        self.portal.hash(&mut key);
        self.networking_enabled.hash(&mut key);
        self.wireless_enabled.hash(&mut key);
        self.wwan_enabled.hash(&mut key);
        self.primary_type.hash(&mut key);
        self.primary_wifi_strength.hash(&mut key);
        self.primary_ssid.hash(&mut key);
        self.has_vpn.hash(&mut key);
        self.wifi_dev_path.hash(&mut key);
        self.conns.len().hash(&mut key);
        for (_, value) in self.conns.iter() {
            value.hash(&mut key);
        }
        self.wifi_aps.len().hash(&mut key);
        for (_, value) in self.wifi_aps.iter() {
            value.hash(&mut key);
        }
        self.saved.len().hash(&mut key);
        for (_, value) in self.saved.iter() {
            value.hash(&mut key);
        }
        self.devices.len().hash(&mut key);
        for (_, value) in self.devices.iter() {
            value.hash(&mut key);
        }
        self.modems.len().hash(&mut key);
        for (_, value) in self.modems.iter() {
            value.hash(&mut key);
        }
        self.bt_devices.len().hash(&mut key);
        for (_, value) in self.bt_devices.iter() {
            value.hash(&mut key);
        }
        key.finish()
    }

    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.connectivity == other.connectivity
            && self.portal == other.portal
            && self.networking_enabled == other.networking_enabled
            && self.wireless_enabled == other.wireless_enabled
            && self.wwan_enabled == other.wwan_enabled
            && self.primary_type == other.primary_type
            && self.primary_wifi_strength == other.primary_wifi_strength
            && self.primary_ssid == other.primary_ssid
            && self.has_vpn == other.has_vpn
            && self.wifi_dev_path == other.wifi_dev_path
            && self
                .conns
                .iter()
                .map(|(_, value)| value)
                .eq(other.conns.iter().map(|(_, value)| value))
            && self
                .wifi_aps
                .iter()
                .map(|(_, value)| value)
                .eq(other.wifi_aps.iter().map(|(_, value)| value))
            && self
                .saved
                .iter()
                .map(|(_, value)| value)
                .eq(other.saved.iter().map(|(_, value)| value))
            && self
                .devices
                .iter()
                .map(|(_, value)| value)
                .eq(other.devices.iter().map(|(_, value)| value))
            && self
                .modems
                .iter()
                .map(|(_, value)| value)
                .eq(other.modems.iter().map(|(_, value)| value))
            && self
                .bt_devices
                .iter()
                .map(|(_, value)| value)
                .eq(other.bt_devices.iter().map(|(_, value)| value))
    }

    fn has_limited_internet(&self) -> bool {
        match self.portal {
            NmPortalState::None | NmPortalState::Portal | NmPortalState::Limited => true,
            NmPortalState::Full => false,
            NmPortalState::Unknown => matches!(
                self.connectivity,
                NmConnectivityState::ConnectedSite | NmConnectivityState::ConnectedLocal
            ),
        }
    }

    pub fn icon_name(&self) -> &'static str {
        if !self.networking_enabled {
            return "network-offline-symbolic";
        }
        let is_wifi = self.primary_type.as_str().contains("wireless");
        let is_vpn_primary =
            self.primary_type.as_str() == "vpn" || self.primary_type.as_str() == "wireguard";
        match self.connectivity {
            NmConnectivityState::Connecting => {
                if is_wifi {
                    "network-wireless-acquiring-symbolic"
                } else {
                    "network-wired-acquiring-symbolic"
                }
            }
            NmConnectivityState::ConnectedGlobal
            | NmConnectivityState::ConnectedSite
            | NmConnectivityState::ConnectedLocal => {
                if self.has_limited_internet() {
                    if is_wifi {
                        "network-wireless-no-route-symbolic"
                    } else {
                        "network-wired-no-route-symbolic"
                    }
                } else if is_wifi && self.has_vpn {
                    "network-wireless-vpn-symbolic"
                } else if is_vpn_primary {
                    "network-vpn-symbolic"
                } else if is_wifi {
                    wifi_signal_icon(self.primary_wifi_strength)
                } else {
                    "network-wired-symbolic"
                }
            }
            NmConnectivityState::Disconnected | NmConnectivityState::Unknown => {
                "network-offline-symbolic"
            }
        }
    }

    pub fn summary_in<'a>(&self, bump: &'a Bump) -> &'a str {
        if !self.networking_enabled {
            return "Network: Disabled";
        }
        let status = match self.connectivity {
            NmConnectivityState::ConnectedGlobal
            | NmConnectivityState::ConnectedSite
            | NmConnectivityState::ConnectedLocal
                if self.has_limited_internet() =>
            {
                if self.portal == NmPortalState::Portal {
                    "Captive portal"
                } else {
                    "No internet"
                }
            }
            state => state.label(),
        };
        if let Some((_, first)) = self.conns.iter().next() {
            let vpn_tag = if self.has_vpn { " [VPN]" } else { "" };
            if first.kind.as_str().contains("wireless") && self.primary_wifi_strength > 0 {
                CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{}: {} ({}% {}{})",
                        status, first.id, self.primary_wifi_strength, first.kind, vpn_tag
                    ),
                )
            } else {
                CycleArena::alloc_fmt(
                    bump,
                    format_args!("{}: {} ({}{})", status, first.id, first.kind, vpn_tag),
                )
            }
        } else {
            CycleArena::alloc_fmt(bump, format_args!("Network: {}", status))
        }
    }
}

pub fn wifi_signal_icon(strength: u8) -> &'static str {
    match strength {
        0 => "network-wireless-signal-none-symbolic",
        1..=25 => "network-wireless-signal-weak-symbolic",
        26..=50 => "network-wireless-signal-ok-symbolic",
        51..=75 => "network-wireless-signal-good-symbolic",
        _ => "network-wireless-signal-excellent-symbolic",
    }
}

fn device_type_label(dtype: u32) -> &'static str {
    match dtype {
        1 => "ethernet",
        2 => "wifi",
        5 => "bluetooth",
        8 => "modem",
        14 => "generic",
        16 => "tun",
        29 => "wireguard",
        _ => "other",
    }
}

fn device_state_label(state: u32) -> &'static str {
    match state {
        10 => "unmanaged",
        20 => "unavailable",
        30 => "disconnected",
        40 => "prepare",
        50 => "config",
        60 => "need-auth",
        70 => "ip-config",
        80 => "ip-check",
        90 => "secondaries",
        100 => "activated",
        110 => "deactivating",
        120 => "failed",
        _ => "unknown",
    }
}

fn extract_str(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.downcast_ref::<&str>().ok().map(str::to_string))
        .unwrap_or_default()
}

fn extract_bool(map: &HashMap<String, OwnedValue>, key: &str, default: bool) -> bool {
    map.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(default)
}

fn extract_ssid(map: &HashMap<String, OwnedValue>) -> String {
    let Some(val) = map.get("ssid") else {
        return String::new();
    };
    if let Ok(bytes) = <Vec<u8>>::try_from(val.clone()) {
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    String::new()
}

fn extract_u32(map: &HashMap<String, OwnedValue>, key: &str, default: u32) -> u32 {
    map.get(key)
        .and_then(|v| v.downcast_ref::<u32>().ok())
        .unwrap_or(default)
}

fn extract_obj_path(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    map.get(key)
        .and_then(|v| <OwnedObjectPath>::try_from(v.clone()).ok())
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

fn extract_obj_paths(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<OwnedObjectPath> {
    map.get(key)
        .and_then(|v| <Vec<OwnedObjectPath>>::try_from(v.clone()).ok())
        .unwrap_or_default()
}

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

macro_rules! dbus_call {
    ($conn:expr, $service:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some($service), $path, Some($iface), $method, $body)
            .and_then(|msg| msg.body().deserialize())
    }};
}

macro_rules! dbus_call_void {
    ($conn:expr, $service:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some($service), $path, Some($iface), $method, $body)
            .map(|_| ())
    }};
}

fn dbus_get_all(
    conn: &Connection,
    service: &str,
    path: &str,
    iface: &str,
) -> zbus::Result<HashMap<String, OwnedValue>> {
    dbus_call!(
        conn,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        &(iface,)
    )
}

fn dbus_get_prop<T>(
    conn: &Connection,
    service: &str,
    path: &str,
    iface: &str,
    prop: &str,
) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    let val: OwnedValue = dbus_call!(
        conn,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(iface, prop)
    )
    .ok()?;
    T::try_from(val).ok()
}

fn dbus_set_prop(
    conn: &Connection,
    service: &str,
    path: &str,
    iface: &str,
    prop: &str,
    value: Value<'_>,
) -> zbus::Result<()> {
    dbus_call_void!(
        conn,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        &(iface, prop, value)
    )
}

fn read_ip4_config(
    conn: &Connection,
    path_str: &str,
) -> (InlineStr<32>, InlineStr<32>, InlineStr<64>) {
    if path_str.is_empty() || path_str == "/" {
        return (InlineStr::new(), InlineStr::new(), InlineStr::new());
    }
    let Ok(props) = dbus_get_all(
        conn,
        "org.freedesktop.NetworkManager",
        path_str,
        "org.freedesktop.NetworkManager.IP4Config",
    ) else {
        return (InlineStr::new(), InlineStr::new(), InlineStr::new());
    };
    let mut ip4 = InlineStr::new();
    if let Some(Ok(addrs)) = props
        .get("AddressData")
        .map(|v| <Vec<HashMap<String, OwnedValue>>>::try_from(v.clone()))
    {
        if let Some(first) = addrs.first() {
            let addr = extract_str(first, "address");
            let prefix = first
                .get("prefix")
                .and_then(|v| v.downcast_ref::<u32>().ok())
                .unwrap_or(24);
            if !addr.is_empty() {
                let s = format!("{addr}/{prefix}");
                ip4 = InlineStr::from_str_truncate(&s);
            }
        }
    }
    let gw = extract_str(&props, "Gateway");
    let gateway4 = InlineStr::from_str_truncate(&gw);

    let mut dns_buf = InlineStr::<64>::new();
    if let Some(Ok(nameservers)) = props
        .get("NameserverData")
        .map(|v| <Vec<HashMap<String, OwnedValue>>>::try_from(v.clone()))
    {
        for ns in nameservers.iter().take(2) {
            let addr = extract_str(ns, "address");
            if !addr.is_empty() {
                if !dns_buf.is_empty() {
                    dns_buf.push_str_truncate(", ");
                }
                dns_buf.push_str_truncate(&addr);
            }
        }
    }
    (ip4, gateway4, dns_buf)
}

fn read_ip6_config(conn: &Connection, path_str: &str) -> InlineStr<48> {
    if path_str.is_empty() || path_str == "/" {
        return InlineStr::new();
    }
    let Ok(addrs) = dbus_get_prop::<Vec<HashMap<String, OwnedValue>>>(
        conn,
        "org.freedesktop.NetworkManager",
        path_str,
        "org.freedesktop.NetworkManager.IP6Config",
        "AddressData",
    )
    .ok_or(()) else {
        return InlineStr::new();
    };
    if let Some(first) = addrs.first() {
        let addr = extract_str(first, "address");
        let prefix = first
            .get("prefix")
            .and_then(|v| v.downcast_ref::<u32>().ok())
            .unwrap_or(64);
        if !addr.is_empty() {
            let s = format!("{addr}/{prefix}");
            return InlineStr::from_str_truncate(&s);
        }
    }
    InlineStr::new()
}

fn dbus_name_has_owner(conn: &Connection, name: &str) -> bool {
    let res: zbus::Result<bool> = dbus_call!(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        &(name,)
    );
    res.unwrap_or(false)
}

/// Bounded status query for the always-running tray. Inventory, saved profiles,
/// IP configuration, BlueZ and ModemManager belong to the on-demand editor.
/// Signal-strength changes are sampled only for the active AP by the fallback.
pub fn poll_network_status(conn: &Connection, net: &mut NetState) -> zbus::Result<()> {
    const SERVICE: &str = "org.freedesktop.NetworkManager";
    let props = dbus_get_all(conn, SERVICE, "/org/freedesktop/NetworkManager", SERVICE)?;
    *net = NetState::new();
    net.connectivity = NmConnectivityState::from_nm_u32(extract_u32(&props, "State", 0));
    net.portal = NmPortalState::from_nm_u32(extract_u32(&props, "Connectivity", 0));
    net.networking_enabled = extract_bool(&props, "NetworkingEnabled", true);
    net.wireless_enabled = extract_bool(&props, "WirelessEnabled", true);
    net.wwan_enabled = extract_bool(&props, "WwanEnabled", true);
    net.primary_type = InlineStr::from_str_truncate(&extract_str(&props, "PrimaryConnectionType"));
    let primary = extract_obj_path(&props, "PrimaryConnection");
    for path in extract_obj_paths(&props, "ActiveConnections") {
        let Ok(active) = dbus_get_all(
            conn,
            SERVICE,
            path.as_str(),
            "org.freedesktop.NetworkManager.Connection.Active",
        ) else {
            continue;
        };
        let kind = extract_str(&active, "Type");
        let is_vpn =
            extract_bool(&active, "Vpn", false) || matches!(kind.as_str(), "vpn" | "wireguard");
        net.has_vpn |= is_vpn;
        let slot = ActiveConnSlot {
            id: InlineStr::from_str_truncate(&extract_str(&active, "Id")),
            uuid: InlineStr::from_str_truncate(&extract_str(&active, "Uuid")),
            kind: InlineStr::from_str_truncate(&kind),
            path: InlineStr::from_str_truncate(path.as_str()),
            is_vpn,
            ..Default::default()
        };
        let _ = net.conns.insert(slot);
    }
    for path in extract_obj_paths(&props, "Devices") {
        let Ok(device) = dbus_get_all(
            conn,
            SERVICE,
            path.as_str(),
            "org.freedesktop.NetworkManager.Device",
        ) else {
            continue;
        };
        if extract_u32(&device, "DeviceType", 0) != 2 {
            continue;
        }
        if net.wifi_dev_path.is_empty() {
            net.wifi_dev_path = InlineStr::from_str_truncate(path.as_str());
        }
        // Only read signal strength for the primary Wi-Fi connection.
        if extract_obj_path(&device, "ActiveConnection") != primary {
            continue;
        }
        let Some(ap) = dbus_get_prop::<OwnedObjectPath>(
            conn,
            SERVICE,
            path.as_str(),
            "org.freedesktop.NetworkManager.Device.Wireless",
            "ActiveAccessPoint",
        ) else {
            continue;
        };
        if ap.as_str() == "/" {
            continue;
        }
        let Ok(ap_props) = dbus_get_all(
            conn,
            SERVICE,
            ap.as_str(),
            "org.freedesktop.NetworkManager.AccessPoint",
        ) else {
            continue;
        };
        let ssid = ap_props
            .get("Ssid")
            .and_then(|v| <Vec<u8>>::try_from(v.clone()).ok())
            .unwrap_or_default();
        net.primary_ssid = InlineStr::from_str_truncate(&String::from_utf8_lossy(&ssid));
        net.primary_wifi_strength = ap_props
            .get("Strength")
            .and_then(|v| v.downcast_ref::<u8>().ok())
            .unwrap_or(0);
    }
    Ok(())
}

pub fn poll_network_manager(
    conn: &Connection,
    net: &mut NetState,
    arena: &mut CycleArena,
) -> zbus::Result<()> {
    let nm_props = dbus_get_all(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )?;

    let raw_state = extract_u32(&nm_props, "State", 0);
    let raw_conn = extract_u32(&nm_props, "Connectivity", 0);
    let net_enabled = extract_bool(&nm_props, "NetworkingEnabled", true);
    let wifi_enabled = extract_bool(&nm_props, "WirelessEnabled", true);
    let wwan_enabled = extract_bool(&nm_props, "WwanEnabled", true);
    let primary = extract_str(&nm_props, "PrimaryConnectionType");
    let active_paths = extract_obj_paths(&nm_props, "ActiveConnections");
    let device_paths = extract_obj_paths(&nm_props, "Devices");

    net.connectivity = NmConnectivityState::from_nm_u32(raw_state);
    net.portal = NmPortalState::from_nm_u32(raw_conn);
    net.networking_enabled = net_enabled;
    net.wireless_enabled = wifi_enabled;
    net.wwan_enabled = wwan_enabled;
    net.primary_type = InlineStr::from_str_truncate(&primary);
    net.primary_wifi_strength = 0;
    net.primary_ssid.clear();
    net.has_vpn = false;
    net.wifi_dev_path.clear();
    net.conns.clear();
    net.wifi_aps.clear();
    net.saved.clear();
    net.devices.clear();
    net.modems.clear();
    net.bt_devices.clear();

    let mut active_uuid_to_path: Vec<(String, String)> = Vec::new();
    let mut active_ap_paths: Vec<String> = Vec::new();
    let mut active_list: Vec<ActiveConnSlot> = Vec::new();

    arena.scope(|_bump| {
        for path in &active_paths {
            let Ok(ap_props) = dbus_get_all(
                conn,
                "org.freedesktop.NetworkManager",
                path.as_str(),
                "org.freedesktop.NetworkManager.Connection.Active",
            ) else {
                continue;
            };
            let id = extract_str(&ap_props, "Id");
            let uuid = extract_str(&ap_props, "Uuid");
            let kind = extract_str(&ap_props, "Type");
            let is_vpn =
                extract_bool(&ap_props, "Vpn", false) || kind == "vpn" || kind == "wireguard";
            if is_vpn {
                net.has_vpn = true;
            }
            if !uuid.is_empty() {
                active_uuid_to_path.push((uuid.clone(), path.as_str().to_string()));
            }

            let devices = extract_obj_paths(&ap_props, "Devices");
            let ip4_str = extract_obj_path(&ap_props, "Ip4Config");
            let ip6_str = extract_obj_path(&ap_props, "Ip6Config");

            let (ip4, gateway4, dns4) = read_ip4_config(conn, &ip4_str);
            let ip6 = read_ip6_config(conn, &ip6_str);

            let mut iface_name = InlineStr::<32>::new();
            let mut hw_addr = InlineStr::<24>::new();
            let mut driver = InlineStr::<32>::new();
            let mut speed_mbps = 0u32;

            if let Some(dev_path) = devices.first() {
                if let Ok(dev_props) = dbus_get_all(
                    conn,
                    "org.freedesktop.NetworkManager",
                    dev_path.as_str(),
                    "org.freedesktop.NetworkManager.Device",
                ) {
                    let iface = extract_str(&dev_props, "Interface");
                    if !iface.is_empty() {
                        iface_name = InlineStr::from_str_truncate(&iface);
                    }
                    let hw = extract_str(&dev_props, "HwAddress");
                    if !hw.is_empty() {
                        hw_addr = InlineStr::from_str_truncate(&hw);
                    }
                    let drv = extract_str(&dev_props, "Driver");
                    if !drv.is_empty() {
                        driver = InlineStr::from_str_truncate(&drv);
                    }
                    if extract_u32(&dev_props, "DeviceType", 0) == 1 {
                        speed_mbps = dbus_get_prop::<u32>(
                            conn,
                            "org.freedesktop.NetworkManager",
                            dev_path.as_str(),
                            "org.freedesktop.NetworkManager.Device.Wired",
                            "Speed",
                        )
                        .unwrap_or(0);
                    }
                }
            }

            active_list.push(ActiveConnSlot {
                id: InlineStr::from_str_truncate(&id),
                uuid: InlineStr::from_str_truncate(&uuid),
                kind: InlineStr::from_str_truncate(&kind),
                dev: iface_name,
                path: InlineStr::from_str_truncate(path.as_str()),
                is_vpn,
                ip4,
                gateway4,
                dns4,
                ip6,
                hw_addr,
                driver,
                speed_mbps,
            });
        }

        active_list.sort_by_key(|c| {
            let k = c.kind.as_str();
            let id = c.id.as_str();
            if k == "bridge"
                || k == "tun"
                || id.starts_with("docker")
                || id.starts_with("br-")
                || id.starts_with("veth")
            {
                2u8
            } else if c.is_vpn {
                1u8
            } else {
                0u8
            }
        });
        for ac in active_list {
            let _ = net.conns.insert(ac);
        }

        // Saved connections from Settings
        let conn_paths_res: zbus::Result<Vec<OwnedObjectPath>> = dbus_call!(
            conn,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager/Settings",
            "org.freedesktop.NetworkManager.Settings",
            "ListConnections",
            &()
        );
        if let Ok(conn_paths) = conn_paths_res {
            for cpath in conn_paths {
                let settings_res: zbus::Result<HashMap<String, HashMap<String, OwnedValue>>> =
                    dbus_call!(
                        conn,
                        "org.freedesktop.NetworkManager",
                        cpath.as_str(),
                        "org.freedesktop.NetworkManager.Settings.Connection",
                        "GetSettings",
                        &()
                    );
                let Ok(settings) = settings_res else {
                    continue;
                };
                    let Some(conn_sec) = settings.get("connection") else {
                        continue;
                    };
                    let id = extract_str(conn_sec, "id");
                    let uuid = extract_str(conn_sec, "uuid");
                    let kind = extract_str(conn_sec, "type");
                    let autoconnect = extract_bool(conn_sec, "autoconnect", true);
                    let autoconnect_prio = conn_sec
                        .get("autoconnect-priority")
                        .and_then(|v| v.downcast_ref::<i32>().ok())
                        .unwrap_or(0);
                    let ssid = settings
                        .get("802-11-wireless")
                        .map(extract_ssid)
                        .unwrap_or_default();

                    let mut ipv4_manual = false;
                    let mut ipv4_addr = InlineStr::<32>::new();
                    let mut ipv4_prefix = 24u8;
                    let mut ipv4_gateway = InlineStr::<32>::new();
                    let mut ipv4_dns = InlineStr::<64>::new();
                    let mut ipv4_route = InlineStr::<48>::new();

                    if let Some(ip4_sec) = settings.get("ipv4") {
                        let method = extract_str(ip4_sec, "method");
                        ipv4_manual = method == "manual";
                        if let Some(addr_val) = ip4_sec.get("address-data") {
                            if let Ok(list) =
                                <Vec<HashMap<String, OwnedValue>>>::try_from(addr_val.clone())
                            {
                                if let Some(first) = list.first() {
                                    let a = extract_str(first, "address");
                                    ipv4_addr = InlineStr::from_str_truncate(&a);
                                    ipv4_prefix = first
                                        .get("prefix")
                                        .and_then(|v| v.downcast_ref::<u32>().ok())
                                        .unwrap_or(24)
                                        as u8;
                                }
                            }
                        }
                        let gw = extract_str(ip4_sec, "gateway");
                        ipv4_gateway = InlineStr::from_str_truncate(&gw);
                        if let Some(dns_val) = ip4_sec.get("dns") {
                            if let Ok(list) = <Vec<u32>>::try_from(dns_val.clone()) {
                                for raw_ip in list.iter().take(2) {
                                    let ip = Ipv4Addr::from(raw_ip.to_ne_bytes());
                                    if !ipv4_dns.is_empty() {
                                        ipv4_dns.push_str_truncate(", ");
                                    }
                                    ipv4_dns.push_str_truncate(&ip.to_string());
                                }
                            }
                        }
                        if let Some(rt_val) = ip4_sec.get("route-data") {
                            if let Ok(list) =
                                <Vec<HashMap<String, OwnedValue>>>::try_from(rt_val.clone())
                            {
                                if let Some(first) = list.first() {
                                    let dest = extract_str(first, "dest");
                                    let pref = first
                                        .get("prefix")
                                        .and_then(|v| v.downcast_ref::<u32>().ok())
                                        .unwrap_or(24);
                                    let nh = extract_str(first, "next-hop");
                                    if !dest.is_empty() {
                                        let r = if nh.is_empty() {
                                            format!("{dest}/{pref}")
                                        } else {
                                            format!("{dest}/{pref} {nh}")
                                        };
                                        ipv4_route = InlineStr::from_str_truncate(&r);
                                    }
                                }
                            }
                        }
                    }

                    let mut ipv6_method = InlineStr::<16>::from_str_truncate("auto");
                    let mut ipv6_addr = InlineStr::<48>::new();
                    let mut ipv6_prefix = 64u8;
                    let mut ipv6_gateway = InlineStr::<48>::new();
                    let mut ipv6_dns = InlineStr::<64>::new();
                    if let Some(ip6_sec) = settings.get("ipv6") {
                        let m = extract_str(ip6_sec, "method");
                        if !m.is_empty() {
                            ipv6_method = InlineStr::from_str_truncate(&m);
                        }
                        if let Some(addr_val) = ip6_sec.get("address-data") {
                            if let Ok(list) =
                                <Vec<HashMap<String, OwnedValue>>>::try_from(addr_val.clone())
                            {
                                if let Some(first) = list.first() {
                                    let a = extract_str(first, "address");
                                    ipv6_addr = InlineStr::from_str_truncate(&a);
                                    ipv6_prefix = first
                                        .get("prefix")
                                        .and_then(|v| v.downcast_ref::<u32>().ok())
                                        .unwrap_or(64)
                                        as u8;
                                }
                            }
                        }
                        let gw = extract_str(ip6_sec, "gateway");
                        ipv6_gateway = InlineStr::from_str_truncate(&gw);
                        if let Some(dns_val) = ip6_sec.get("dns") {
                            if let Ok(list) = <Vec<Vec<u8>>>::try_from(dns_val.clone()) {
                                for raw_ip in list.iter().take(2) {
                                    if raw_ip.len() == 16 {
                                        let mut arr = [0u8; 16];
                                        arr.copy_from_slice(raw_ip);
                                        let ip = Ipv6Addr::from(arr);
                                        if !ipv6_dns.is_empty() {
                                            ipv6_dns.push_str_truncate(", ");
                                        }
                                        ipv6_dns.push_str_truncate(&ip.to_string());
                                    }
                                }
                            }
                        }
                    }

                    let link_sec = settings
                        .get("802-3-ethernet")
                        .or_else(|| settings.get("802-11-wireless"));
                    let mtu = link_sec
                        .and_then(|s| s.get("mtu"))
                        .and_then(|v| v.downcast_ref::<u32>().ok())
                        .unwrap_or(0);
                    let mut cloned_mac = InlineStr::<24>::new();
                    if let Some(mac_val) = link_sec.and_then(|s| s.get("cloned-mac-address")) {
                        if let Ok(bytes) = <Vec<u8>>::try_from(mac_val.clone()) {
                            if bytes.len() == 6 {
                                let mac_s = format!(
                                    "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
                                );
                                cloned_mac = InlineStr::from_str_truncate(&mac_s);
                            }
                        } else if let Ok(s) = mac_val.downcast_ref::<&str>() {
                            cloned_mac = InlineStr::from_str_truncate(s);
                        }
                    }

                    let proxy_pac = settings
                        .get("proxy")
                        .map(|p| InlineStr::from_str_truncate(&extract_str(p, "pac-url")))
                        .unwrap_or_default();

                    let active_match = active_uuid_to_path
                        .iter()
                        .find(|(u, _)| *u == uuid)
                        .map(|(_, p)| p.as_str());

                    let _ = net.saved.insert(SavedConnSlot {
                        id: InlineStr::from_str_truncate(&id),
                        uuid: InlineStr::from_str_truncate(&uuid),
                        kind: InlineStr::from_str_truncate(&kind),
                        ssid: InlineStr::from_str_truncate(&ssid),
                        path: InlineStr::from_str_truncate(cpath.as_str()),
                        autoconnect,
                        autoconnect_prio,
                        ipv4_manual,
                        ipv4_addr,
                        ipv4_prefix,
                        ipv4_gateway,
                        ipv4_dns,
                        ipv4_route,
                        ipv6_method,
                        ipv6_addr,
                        ipv6_prefix,
                        ipv6_gateway,
                        ipv6_dns,
                        mtu,
                        cloned_mac,
                        proxy_pac,
                        active: active_match.is_some(),
                        active_path: InlineStr::from_str_truncate(active_match.unwrap_or("")),
                    });
            }
        }

        // Devices + Wi-Fi APs
        let mut ap_list: Vec<WifiApSlot> = Vec::new();
        for dpath in &device_paths {
            let Ok(dev_props) = dbus_get_all(
                conn,
                "org.freedesktop.NetworkManager",
                dpath.as_str(),
                "org.freedesktop.NetworkManager.Device",
            ) else {
                continue;
            };
            let iface = extract_str(&dev_props, "Interface");
            let dtype = extract_u32(&dev_props, "DeviceType", 0);
            let dstate = extract_u32(&dev_props, "State", 0);
            let hw_addr = extract_str(&dev_props, "HwAddress");
            let driver = extract_str(&dev_props, "Driver");
            let managed = extract_bool(&dev_props, "Managed", true);

            let mut speed_mbps = 0u32;
            if dtype == 1 {
                speed_mbps = dbus_get_prop::<u32>(
                    conn,
                    "org.freedesktop.NetworkManager",
                    dpath.as_str(),
                    "org.freedesktop.NetworkManager.Device.Wired",
                    "Speed",
                )
                .unwrap_or(0);
            }

            let _ = net.devices.insert(DeviceSlot {
                iface: InlineStr::from_str_truncate(&iface),
                kind: InlineStr::from_str_truncate(device_type_label(dtype)),
                dev_path: InlineStr::from_str_truncate(dpath.as_str()),
                state_label: InlineStr::from_str_truncate(device_state_label(dstate)),
                hw_addr: InlineStr::from_str_truncate(&hw_addr),
                driver: InlineStr::from_str_truncate(&driver),
                managed,
                connected: dstate == 100,
                speed_mbps,
            });

            if dtype == 2 {
                if net.wifi_dev_path.is_empty() {
                    net.wifi_dev_path = InlineStr::from_str_truncate(dpath.as_str());
                }
                let active_ap = dbus_get_prop::<OwnedObjectPath>(
                    conn,
                    "org.freedesktop.NetworkManager",
                    dpath.as_str(),
                    "org.freedesktop.NetworkManager.Device.Wireless",
                    "ActiveAccessPoint",
                )
                .map(|p| p.as_str().to_string())
                .unwrap_or_default();
                if !active_ap.is_empty() && active_ap != "/" {
                    active_ap_paths.push(active_ap.clone());
                }

                let aps_res: zbus::Result<Vec<OwnedObjectPath>> = dbus_call!(
                    conn,
                    "org.freedesktop.NetworkManager",
                    dpath.as_str(),
                    "org.freedesktop.NetworkManager.Device.Wireless",
                    "GetAllAccessPoints",
                    &()
                );
                if let Ok(aps) = aps_res {
                    for ap_path in aps {
                        let Ok(ap_props) = dbus_get_all(
                            conn,
                            "org.freedesktop.NetworkManager",
                            ap_path.as_str(),
                            "org.freedesktop.NetworkManager.AccessPoint",
                        ) else {
                            continue;
                        };
                        let ssid_bytes: Vec<u8> = ap_props
                            .get("Ssid")
                            .and_then(|v| <Vec<u8>>::try_from(v.clone()).ok())
                            .unwrap_or_default();
                        if ssid_bytes.is_empty() {
                            continue;
                        }
                        let ssid_str = String::from_utf8_lossy(&ssid_bytes);
                        let strength = ap_props
                            .get("Strength")
                            .and_then(|v| v.downcast_ref::<u8>().ok())
                            .unwrap_or(0);
                        let freq_mhz = extract_u32(&ap_props, "Frequency", 0);
                        let hw = extract_str(&ap_props, "HwAddress");
                        let flags = extract_u32(&ap_props, "Flags", 0);
                        let wpa_flags = extract_u32(&ap_props, "WpaFlags", 0);
                        let rsn_flags = extract_u32(&ap_props, "RsnFlags", 0);
                        let security = WifiSecurity::from_ap_flags(flags, wpa_flags, rsn_flags);
                        let is_active = ap_path.as_str() == active_ap;

                        if is_active {
                            net.primary_wifi_strength = strength;
                            net.primary_ssid = InlineStr::from_str_truncate(&ssid_str);
                        }

                        let saved_match = net
                            .saved
                            .iter()
                            .find(|(_, s)| {
                                s.kind.as_str() == "802-11-wireless"
                                    && s.ssid.as_str() == ssid_str.as_ref()
                            })
                            .map(|(_, s)| s.path);

                        let slot = WifiApSlot {
                            ssid: InlineStr::from_str_truncate(&ssid_str),
                            bssid: InlineStr::from_str_truncate(&hw),
                            ap_path: InlineStr::from_str_truncate(ap_path.as_str()),
                            dev_path: InlineStr::from_str_truncate(dpath.as_str()),
                            strength,
                            freq_mhz,
                            security,
                            active: is_active,
                            saved_path: saved_match.unwrap_or_default(),
                        };

                        if let Some(existing) = ap_list
                            .iter_mut()
                            .find(|a| a.ssid.as_str() == slot.ssid.as_str())
                        {
                            if slot.active
                                || (!existing.active && slot.strength > existing.strength)
                            {
                                *existing = slot;
                            }
                        } else {
                            ap_list.push(slot);
                        }
                    }
                }
            }
        }

        ap_list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.strength.cmp(&a.strength))
                .then_with(|| a.ssid.as_str().cmp(b.ssid.as_str()))
        });
        for ap in ap_list {
            let _ = net.wifi_aps.insert(ap);
        }

        // ModemManager1 (WWAN / SIM)
        if dbus_name_has_owner(conn, "org.freedesktop.ModemManager1") {
            let mm_res: zbus::Result<ManagedObjects> = dbus_call!(
                conn,
                "org.freedesktop.ModemManager1",
                "/org/freedesktop/ModemManager1",
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                &()
            );
            if let Ok(objs) = mm_res {
                for (mpath, ifaces) in objs {
                    let Some(modem) = ifaces.get("org.freedesktop.ModemManager1.Modem") else {
                        continue;
                    };
                    let model = extract_str(modem, "Model");
                    let sim_path = modem
                        .get("Sim")
                        .and_then(|v| <OwnedObjectPath>::try_from(v.clone()).ok())
                        .map(|p| p.as_str().to_string())
                        .unwrap_or_default();
                    let unlock_code = modem
                        .get("UnlockRequired")
                        .and_then(|v| v.downcast_ref::<u32>().ok())
                        .unwrap_or(1);
                    let unlock_str = match unlock_code {
                        2 => "sim-pin",
                        3 => "sim-puk",
                        4 => "sim-pin2",
                        5 => "sim-puk2",
                        _ => "none",
                    };
                    let state_u32 = modem
                        .get("State")
                        .and_then(|v| v.downcast_ref::<i32>().ok())
                        .unwrap_or(0);
                    let state_str = match state_u32 {
                        -1 => "failed",
                        2 => "locked",
                        3 => "disabled",
                        6 => "enabled",
                        7 => "searching",
                        8 => "registered",
                        11 => "connected",
                        _ => "unknown",
                    };
                    let signal = modem
                        .get("SignalQuality")
                        .and_then(|v| <(u32, bool)>::try_from(v.clone()).ok())
                        .map(|(q, _)| q.min(100) as u8)
                        .unwrap_or(0);
                    let operator = ifaces
                        .get("org.freedesktop.ModemManager1.Modem.Modem3gpp")
                        .map(|g| extract_str(g, "OperatorName"))
                        .unwrap_or_default();

                    let _ = net.modems.insert(ModemSlot {
                        path: InlineStr::from_str_truncate(mpath.as_str()),
                        sim_path: InlineStr::from_str_truncate(&sim_path),
                        model: InlineStr::from_str_truncate(&model),
                        operator: InlineStr::from_str_truncate(&operator),
                        state_label: InlineStr::from_str_truncate(state_str),
                        unlock_required: InlineStr::from_str_truncate(unlock_str),
                        signal,
                    });
                }
            }
        }

        // BlueZ (Bluetooth PAN)
        if dbus_name_has_owner(conn, "org.bluez") {
            let bz_res: zbus::Result<ManagedObjects> = dbus_call!(
                conn,
                "org.bluez",
                "/",
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                &()
            );
            if let Ok(objs) = bz_res {
                for (bpath, ifaces) in objs {
                        let Some(dev) = ifaces.get("org.bluez.Device1") else {
                            continue;
                        };
                        let name = extract_str(dev, "Name");
                        let address = extract_str(dev, "Address");
                        let paired = extract_bool(dev, "Paired", false);
                        let connected = extract_bool(dev, "Connected", false);
                        let has_pan = dev
                            .get("UUIDs")
                            .and_then(|v| <Vec<String>>::try_from(v.clone()).ok())
                            .is_some_and(|uuids| {
                                uuids.iter().any(|u| {
                                    let lo = u.to_ascii_lowercase();
                                    lo.contains("00001115") || lo.contains("00001116")
                                })
                            });
                        if address.is_empty() || (!paired && !has_pan) {
                            continue;
                        }
                        let _ = net.bt_devices.insert(BluetoothSlot {
                            name: InlineStr::from_str_truncate(if name.is_empty() {
                                &address
                            } else {
                                &name
                            }),
                            address: InlineStr::from_str_truncate(&address),
                            dev_path: InlineStr::from_str_truncate(bpath.as_str()),
                            paired,
                            connected,
                            has_pan,
                        });
                }
            }
        }
    });

    Ok(())
}

pub fn set_networking_enabled(conn: &Connection, enabled: bool) -> zbus::Result<()> {
    dbus_call_void!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "Enable",
        &(enabled,)
    )
}

pub fn set_wireless_enabled(conn: &Connection, enabled: bool) -> zbus::Result<()> {
    dbus_set_prop(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "WirelessEnabled",
        Value::from(enabled),
    )
}

pub fn request_wifi_scan(conn: &Connection, dev_path: &str) -> zbus::Result<()> {
    if dev_path.is_empty() {
        return Ok(());
    }
    let opts: HashMap<&str, Value<'_>> = HashMap::new();
    dbus_call_void!(
        conn,
        "org.freedesktop.NetworkManager",
        dev_path,
        "org.freedesktop.NetworkManager.Device.Wireless",
        "RequestScan",
        &(opts,)
    )
}

pub fn activate_connection(
    conn: &Connection,
    conn_path: &str,
    dev_path: &str,
    specific_obj: &str,
) -> zbus::Result<()> {
    let c_obj = zbus::zvariant::ObjectPath::try_from(conn_path)?;
    let d_str = if dev_path.is_empty() { "/" } else { dev_path };
    let s_str = if specific_obj.is_empty() {
        "/"
    } else {
        specific_obj
    };
    let d_obj = zbus::zvariant::ObjectPath::try_from(d_str)?;
    let s_obj = zbus::zvariant::ObjectPath::try_from(s_str)?;
    let _: OwnedObjectPath = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "ActivateConnection",
        &(c_obj, d_obj, s_obj)
    )?;
    Ok(())
}

pub fn deactivate_connection(conn: &Connection, active_path: &str) -> zbus::Result<()> {
    let a_obj = zbus::zvariant::ObjectPath::try_from(active_path)?;
    dbus_call_void!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "DeactivateConnection",
        &(a_obj,)
    )
}

pub fn add_and_activate_wifi(
    conn: &Connection,
    ssid: &str,
    password: &str,
    identity: &str,
    security: WifiSecurity,
    hidden: bool,
    dev_path: &str,
) -> zbus::Result<()> {
    let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(ssid));
    conn_sec.insert("type", Value::from("802-11-wireless"));
    conn_sec.insert("autoconnect", Value::from(true));

    let mut wifi_sec: HashMap<&str, Value<'_>> = HashMap::new();
    wifi_sec.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
    wifi_sec.insert("mode", Value::from("infrastructure"));
    if hidden {
        wifi_sec.insert("hidden", Value::from(true));
    }

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", conn_sec);
    settings.insert("802-11-wireless", wifi_sec);

    if security.needs_password() {
        let mut sec: HashMap<&str, Value<'_>> = HashMap::new();
        match security {
            WifiSecurity::Wep => {
                sec.insert("key-mgmt", Value::from("none"));
                sec.insert("wep-key0", Value::from(password));
            }
            WifiSecurity::Wpa3Sae => {
                sec.insert("key-mgmt", Value::from("sae"));
                sec.insert("psk", Value::from(password));
            }
            WifiSecurity::Enterprise8021x => {
                sec.insert("key-mgmt", Value::from("wpa-eap"));
                let mut eap: HashMap<&str, Value<'_>> = HashMap::new();
                eap.insert("eap", Value::from(vec!["peap"]));
                eap.insert("phase2-auth", Value::from("mschapv2"));
                if !identity.is_empty() {
                    eap.insert("identity", Value::from(identity));
                }
                eap.insert("password", Value::from(password));
                settings.insert("802-1x", eap);
            }
            WifiSecurity::WpaPsk | WifiSecurity::Wpa2Psk | WifiSecurity::Open => {
                sec.insert("key-mgmt", Value::from("wpa-psk"));
                sec.insert("psk", Value::from(password));
            }
        }
        settings.insert("802-11-wireless-security", sec);
    }

    let d_str = if dev_path.is_empty() { "/" } else { dev_path };
    let d_obj = zbus::zvariant::ObjectPath::try_from(d_str)?;
    let s_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let _: (OwnedObjectPath, OwnedObjectPath) = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "AddAndActivateConnection",
        &(settings, d_obj, s_obj)
    )?;
    Ok(())
}

pub fn create_hotspot(
    conn: &Connection,
    ssid: &str,
    password: &str,
    dev_path: &str,
) -> zbus::Result<()> {
    let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(ssid));
    conn_sec.insert("type", Value::from("802-11-wireless"));
    conn_sec.insert("autoconnect", Value::from(false));

    let mut wifi_sec: HashMap<&str, Value<'_>> = HashMap::new();
    wifi_sec.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
    wifi_sec.insert("mode", Value::from("ap"));
    wifi_sec.insert("band", Value::from("bg"));

    let mut sec: HashMap<&str, Value<'_>> = HashMap::new();
    sec.insert("key-mgmt", Value::from("wpa-psk"));
    sec.insert("psk", Value::from(password));

    let mut ipv4: HashMap<&str, Value<'_>> = HashMap::new();
    ipv4.insert("method", Value::from("shared"));

    let mut ipv6: HashMap<&str, Value<'_>> = HashMap::new();
    ipv6.insert("method", Value::from("ignore"));

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", conn_sec);
    settings.insert("802-11-wireless", wifi_sec);
    settings.insert("802-11-wireless-security", sec);
    settings.insert("ipv4", ipv4);
    settings.insert("ipv6", ipv6);

    let d_str = if dev_path.is_empty() { "/" } else { dev_path };
    let d_obj = zbus::zvariant::ObjectPath::try_from(d_str)?;
    let s_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let _: (OwnedObjectPath, OwnedObjectPath) = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "AddAndActivateConnection",
        &(settings, d_obj, s_obj)
    )?;
    Ok(())
}

pub fn delete_connection(conn: &Connection, conn_path: &str) -> zbus::Result<()> {
    dbus_call_void!(
        conn,
        "org.freedesktop.NetworkManager",
        conn_path,
        "org.freedesktop.NetworkManager.Settings.Connection",
        "Delete",
        &()
    )
}

pub fn set_wwan_enabled(conn: &Connection, enabled: bool) -> zbus::Result<()> {
    dbus_set_prop(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "WwanEnabled",
        Value::from(enabled),
    )
}

fn path_to_nm_uri_bytes(path: &str) -> Vec<u8> {
    let trimmed = path.trim();
    let mut bytes = if trimmed.starts_with("file://") {
        trimmed.as_bytes().to_vec()
    } else {
        let mut s = String::from("file://");
        s.push_str(trimmed);
        s.into_bytes()
    };
    bytes.push(0);
    bytes
}

pub fn add_and_activate_wifi_enterprise(
    conn: &Connection,
    ssid: &str,
    hidden: bool,
    dev_path: &str,
    ent: EnterpriseConfig<'_>,
) -> zbus::Result<()> {
    let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(ssid));
    conn_sec.insert("type", Value::from("802-11-wireless"));
    conn_sec.insert("autoconnect", Value::from(true));

    let mut wifi_sec: HashMap<&str, Value<'_>> = HashMap::new();
    wifi_sec.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
    wifi_sec.insert("mode", Value::from("infrastructure"));
    if hidden {
        wifi_sec.insert("hidden", Value::from(true));
    }

    let mut sec: HashMap<&str, Value<'_>> = HashMap::new();
    sec.insert("key-mgmt", Value::from("wpa-eap"));

    let mut eap: HashMap<&str, Value<'_>> = HashMap::new();
    eap.insert("eap", Value::from(vec![ent.method.as_nm_str()]));
    if !ent.identity.is_empty() {
        eap.insert("identity", Value::from(ent.identity));
    }
    if !ent.anon_identity.is_empty() {
        eap.insert("anonymous-identity", Value::from(ent.anon_identity));
    }
    if !ent.ca_cert_path.is_empty() {
        eap.insert(
            "ca-cert",
            Value::from(path_to_nm_uri_bytes(ent.ca_cert_path)),
        );
    }
    match ent.method {
        EapMethod::Tls => {
            if !ent.client_cert_path.is_empty() {
                eap.insert(
                    "client-cert",
                    Value::from(path_to_nm_uri_bytes(ent.client_cert_path)),
                );
            }
            if !ent.private_key_path.is_empty() {
                eap.insert(
                    "private-key",
                    Value::from(path_to_nm_uri_bytes(ent.private_key_path)),
                );
            }
            if !ent.private_key_pass.is_empty() {
                eap.insert("private-key-password", Value::from(ent.private_key_pass));
            }
        }
        EapMethod::Peap | EapMethod::Ttls => {
            eap.insert(
                "phase2-auth",
                Value::from(if ent.method == EapMethod::Peap {
                    "mschapv2"
                } else {
                    "pap"
                }),
            );
            if !ent.password.is_empty() {
                eap.insert("password", Value::from(ent.password));
            }
        }
    }

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", conn_sec);
    settings.insert("802-11-wireless", wifi_sec);
    settings.insert("802-11-wireless-security", sec);
    settings.insert("802-1x", eap);

    let d_str = if dev_path.is_empty() { "/" } else { dev_path };
    let d_obj = zbus::zvariant::ObjectPath::try_from(d_str)?;
    let s_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let _: (OwnedObjectPath, OwnedObjectPath) = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "AddAndActivateConnection",
        &(settings, d_obj, s_obj)
    )?;
    Ok(())
}

pub fn unlock_sim_pin(conn: &Connection, sim_path: &str, pin: &str) -> zbus::Result<()> {
    dbus_call_void!(
        conn,
        "org.freedesktop.ModemManager1",
        sim_path,
        "org.freedesktop.ModemManager1.Sim",
        "SendPin",
        &(pin,)
    )
}

pub fn unlock_sim_puk(
    conn: &Connection,
    sim_path: &str,
    puk: &str,
    new_pin: &str,
) -> zbus::Result<()> {
    dbus_call_void!(
        conn,
        "org.freedesktop.ModemManager1",
        sim_path,
        "org.freedesktop.ModemManager1.Sim",
        "SendPuk",
        &(puk, new_pin)
    )
}

pub fn create_and_activate_gsm(
    conn: &Connection,
    name: &str,
    apn: &str,
    username: &str,
    password: &str,
    pin: &str,
) -> zbus::Result<()> {
    let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(name));
    conn_sec.insert("type", Value::from("gsm"));
    conn_sec.insert("autoconnect", Value::from(true));

    let mut gsm_sec: HashMap<&str, Value<'_>> = HashMap::new();
    gsm_sec.insert("apn", Value::from(apn));
    if !username.is_empty() {
        gsm_sec.insert("username", Value::from(username));
    }
    if !password.is_empty() {
        gsm_sec.insert("password", Value::from(password));
    }
    if !pin.is_empty() {
        gsm_sec.insert("pin", Value::from(pin));
    }

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", conn_sec);
    settings.insert("gsm", gsm_sec);

    let d_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let s_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let _: (OwnedObjectPath, OwnedObjectPath) = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "AddAndActivateConnection",
        &(settings, d_obj, s_obj)
    )?;
    Ok(())
}

fn net_prefs_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    base.join("arenade").join("rx-net.conf")
}

pub fn load_notifications_enabled() -> bool {
    let Ok(raw) = std::fs::read_to_string(net_prefs_path()) else {
        return true;
    };
    for line in raw.lines() {
        if let Some(v) = line.trim().strip_prefix("notifications=") {
            return v.trim() != "false";
        }
    }
    true
}

pub fn save_notifications_enabled(enabled: bool) {
    let path = net_prefs_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = if enabled {
        "notifications=true\n"
    } else {
        "notifications=false\n"
    };
    let _ = std::fs::write(path, content);
}

pub fn bluetooth_connect_pan(
    conn: &Connection,
    dev_path: &str,
    bdaddr: &str,
    name: &str,
    paired: bool,
) -> zbus::Result<()> {
    if !paired {
        let _ = dbus_call_void!(
            conn,
            "org.bluez",
            dev_path,
            "org.bluez.Device1",
            "Pair",
            &()
        );
    }
    let _ = dbus_call_void!(
        conn,
        "org.bluez",
        dev_path,
        "org.bluez.Device1",
        "Connect",
        &()
    );

    let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(name));
    conn_sec.insert("type", Value::from("bluetooth"));
    conn_sec.insert("autoconnect", Value::from(false));

    let mut bt_sec: HashMap<&str, Value<'_>> = HashMap::new();
    bt_sec.insert("bdaddr", Value::from(bdaddr));
    bt_sec.insert("type", Value::from("panu"));

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", conn_sec);
    settings.insert("bluetooth", bt_sec);

    let d_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let s_obj = zbus::zvariant::ObjectPath::try_from("/")?;
    let _: (OwnedObjectPath, OwnedObjectPath) = dbus_call!(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "AddAndActivateConnection",
        &(settings, d_obj, s_obj)
    )?;
    Ok(())
}
