#![forbid(unsafe_code)]
//! Native connection editor matching GNOME `nm-connection-editor` layout.
//! D-Bus calls and parsing run on a sleeping worker with a persistent connection and profile cache;
//! UI frames perform zero heap allocations.
use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    ButtonVariant, ButtonWidget, CheckboxWidget, DropdownWidget, IconCache, InputState, RectWidget,
    SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme, UiRect, WakeHandle,
    XdgAppHandler,
};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

type Settings = HashMap<String, HashMap<String, OwnedValue>>;
const SERVICE: &str = "org.freedesktop.NetworkManager";
const SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const CAPACITY: usize = 160;
const MAX_ADDR_ROWS: usize = 8;
const MAX_ROUTE_ROWS: usize = 8;

#[derive(Clone, Copy)]
struct Spec {
    section: &'static str,
    key: &'static str,
    label: &'static str,
    kind: &'static str,
}

macro_rules! fields {
    ($($section:literal { $($key:literal, $label:literal, $kind:literal;)* })*) => {
        const SPECS: &[Spec] = &[$($(Spec { section: $section, key: $key, label: $label, kind: $kind },)*)*];
    }
}

fields! {
    "connection" {
        "id", "Nombre de la conexión", "s";
        "interface-name", "Interfaz", "s";
        "autoconnect", "Conectar automáticamente", "b";
        "autoconnect-priority", "Prioridad de conexión automática", "i";
        "autoconnect-retries", "Reintentos automáticos (-1: pred.)", "i";
        "permissions", "Usuarios autorizados (user:nombre:; …)", "as";
        "metered", "Conexión medida", "u";
        "zone", "Zona de cortafuegos", "s";
        "secondaries", "UUID de VPN automáticas (;)", "as";
    }
    "802-3-ethernet" {
        "mac-address", "Dirección MAC del dispositivo", "mac";
        "cloned-mac-address", "Dirección MAC clonada", "s";
        "mtu", "MTU (0: automático)", "u";
        "auto-negotiate", "Negociación automática", "b";
        "speed", "Velocidad (Mb/s)", "u";
        "duplex", "Dúplex", "s";
        "wake-on-lan", "Wake on LAN (máscara)", "u";
    }
    "802-11-wireless" {
        "ssid", "SSID", "bytes";
        "mode", "Modo", "s";
        "band", "Banda", "s";
        "channel", "Canal (0: automático)", "u";
        "bssid", "BSSID", "mac";
        "mac-address", "Dirección MAC del dispositivo", "mac";
        "cloned-mac-address", "Dirección MAC clonada", "s";
        "mtu", "MTU (0: automático)", "u";
        "hidden", "Red oculta", "b";
        "powersave", "Ahorro de energía", "u";
    }
    "802-11-wireless-security" {
        "key-mgmt", "Seguridad", "s";
        "psk", "Contraseña WPA / WPA3", "secret";
        "psk-flags", "Almacenamiento de contraseña", "u";
        "auth-alg", "Autenticación (open / shared)", "s";
        "wep-key0", "Clave WEP", "secret";
        "wep-key-type", "Tipo de clave WEP (1: clave, 2: frase)", "u";
        "proto", "Protocolos (;): wpa / rsn", "as";
        "pairwise", "Cifrados de pares (;)", "as";
        "group", "Cifrados de grupo (;)", "as";
        "pmf", "Tramas protegidas (0: pred.)", "u";
    }
    "802-1x" {
        "eap", "Métodos EAP (;): tls / peap / ttls / pwd", "as";
        "identity", "Identidad", "s";
        "anonymous-identity", "Identidad anónima", "s";
        "ca-cert", "Certificado CA (ruta)", "cert";
        "system-ca-certs", "Usar certificados CA del sistema", "b";
        "domain-suffix-match", "Sufijo del dominio del servidor", "s";
        "domain-match", "Dominio del servidor", "s";
        "client-cert", "Certificado de cliente (ruta)", "cert";
        "private-key", "Clave privada (ruta)", "cert";
        "private-key-password", "Contraseña de clave privada", "secret";
        "password", "Contraseña EAP", "secret";
        "phase2-auth", "Autenticación interna", "s";
        "phase2-autheap", "EAP interno", "s";
    }
    "ipv4" {
        "method", "Método", "s";
        "address-data", "Direcciones (;): dirección/prefijo", "addresses";
        "gateway", "Puerta de enlace", "s";
        "dns-data", "Servidores DNS", "as";
        "dns-search", "Dominios de búsqueda", "as";
        "dns-priority", "Prioridad DNS", "i";
        "ignore-auto-dns", "Ignorar DNS automáticos", "b";
        "ignore-auto-routes", "Ignorar rutas automáticas", "b";
        "never-default", "Usar solo para recursos de esta red", "b";
        "may-fail", "Permitir que falle IPv4", "b";
        "route-metric", "Métrica de rutas (-1: automática)", "x";
        "route-table", "Tabla de rutas (0: pred.)", "u";
        "route-data", "Rutas (;): destino/prefijo,gateway,métrica", "routes";
        "dhcp-client-id", "ID de cliente DHCP", "s";
        "dhcp-hostname", "Nombre de host DHCP", "s";
    }
    "ipv6" {
        "method", "Método", "s";
        "address-data", "Direcciones (;): dirección/prefijo", "addresses";
        "gateway", "Puerta de enlace", "s";
        "dns-data", "Servidores DNS", "as";
        "dns-search", "Dominios de búsqueda", "as";
        "dns-priority", "Prioridad DNS", "i";
        "ignore-auto-dns", "Ignorar DNS automáticos", "b";
        "ignore-auto-routes", "Ignorar rutas automáticas", "b";
        "never-default", "Usar solo para recursos de esta red", "b";
        "may-fail", "Permitir que falle IPv6", "b";
        "route-metric", "Métrica de rutas (-1: automática)", "x";
        "route-table", "Tabla de rutas (0: pred.)", "u";
        "route-data", "Rutas (;): destino/prefijo,gateway,métrica", "routes";
        "ip6-privacy", "Privacidad IPv6", "i";
        "addr-gen-mode", "Modo de generación", "i";
    }
    "proxy" {
        "method", "Método", "i";
        "browser-only", "Solo navegadores", "b";
        "pac-url", "URL de configuración automática", "s";
        "pac-script", "Script PAC", "s";
    }
    "vpn" {
        "service-type", "Servicio VPN", "s";
        "user-name", "Usuario", "s";
        "persistent", "Conexión persistente", "b";
        "timeout", "Tiempo de espera (segundos)", "u";
        "data", "Opciones VPN (;): clave=valor", "dict";
        "secrets", "Credenciales VPN (;): clave=valor", "secretdict";
    }
    "wireguard" {
        "private-key", "Clave privada", "secret";
        "private-key-flags", "Almacenamiento de clave privada", "u";
        "listen-port", "Puerto de escucha", "q";
        "fwmark", "Marca de cortafuegos", "u";
        "mtu", "MTU (0: automático)", "u";
        "peer-routes", "Crear rutas a pares", "b";
        "peers", "Pares (;): clave-pública,endpoint,allowed-ips[,keepalive]", "wgpeers";
    }
    "gsm" {
        "apn", "APN", "s";
        "auto-config", "Configuración automática", "b";
        "number", "Número", "s";
        "username", "Usuario", "s";
        "password", "Contraseña", "secret";
        "pin", "PIN", "secret";
        "home-only", "Solo red propia", "b";
        "network-id", "Identificador de red", "s";
    }
    "vlan" {
        "parent", "Interfaz principal", "s";
        "id", "Identificador VLAN", "u";
        "flags", "Opciones VLAN (máscara)", "u";
    }
    "bridge" {
        "stp", "Spanning Tree Protocol", "b";
        "priority", "Prioridad", "u";
        "forward-delay", "Retardo de reenvío", "u";
        "hello-time", "Intervalo hello", "u";
        "max-age", "Edad máxima", "u";
        "ageing-time", "Tiempo de envejecimiento", "u";
        "multicast-snooping", "Inspección multicast", "b";
    }
    "bond" { "options", "Opciones (;): mode=active-backup; miimon=100", "dict"; }
    "bluetooth" {
        "bdaddr", "Dirección Bluetooth", "mac";
        "type", "Tipo (panu / dun)", "s";
    }
    "pppoe" {
        "service", "Servicio", "s";
        "username", "Usuario", "s";
        "password", "Contraseña", "secret";
    }
}

fn choices(spec: Spec) -> &'static [(&'static str, &'static str)] {
    match (spec.section, spec.key) {
        ("ipv4", "method") => &[
            ("", "Predeterminado"),
            ("auto", "Automático (DHCP)"),
            ("manual", "Manual"),
            ("link-local", "Solo enlace local"),
            ("shared", "Compartida con otros equipos"),
            ("disabled", "Desactivado"),
        ],
        ("ipv6", "method") => &[
            ("", "Predeterminado"),
            ("auto", "Automático"),
            ("dhcp", "Solo DHCP"),
            ("manual", "Manual"),
            ("link-local", "Solo enlace local"),
            ("shared", "Compartida"),
            ("disabled", "Desactivado"),
            ("ignore", "Ignorar"),
        ],
        ("802-11-wireless-security", "key-mgmt") => &[
            ("", "Ninguna"),
            ("none", "WEP"),
            ("wpa-psk", "WPA / WPA2 Personal"),
            ("sae", "WPA3 Personal"),
            ("wpa-eap", "WPA / WPA2 Enterprise"),
            ("owe", "Cifrado inalámbrico oportunista"),
        ],
        ("802-11-wireless", "mode") => &[
            ("", "Predeterminado"),
            ("infrastructure", "Infraestructura"),
            ("ap", "Punto de acceso"),
            ("adhoc", "Ad hoc"),
        ],
        ("802-11-wireless", "band") => &[("", "Automática"), ("a", "5 GHz"), ("bg", "2,4 GHz")],
        (_, "duplex") => &[
            ("", "Predeterminado"),
            ("half", "Semidúplex"),
            ("full", "Dúplex completo"),
        ],
        (_, "metered") => &[("0", "Automática"), ("1", "Sí"), ("2", "No")],
        ("proxy", "method") => &[("0", "Ninguno"), ("1", "Automático")],
        (_, "psk-flags" | "private-key-flags") => &[
            ("0", "Guardar para todos los usuarios"),
            ("1", "Guardar solo para este usuario"),
            ("2", "Preguntar siempre"),
        ],
        (_, "ip6-privacy") => &[
            ("-1", "Predeterminada"),
            ("0", "Desactivada"),
            ("1", "Preferir direcciones públicas"),
            ("2", "Preferir direcciones temporales"),
        ],
        (_, "addr-gen-mode") => &[("0", "EUI-64"), ("1", "Estable y privada")],
        (_, "powersave") => &[
            ("0", "Predeterminado"),
            ("1", "Ignorar"),
            ("2", "Desactivado"),
            ("3", "Activado"),
        ],
        (_, "phase2-auth") => &[
            ("", "Ninguna"),
            ("mschapv2", "MSCHAPv2"),
            ("pap", "PAP"),
            ("chap", "CHAP"),
            ("mschap", "MSCHAP"),
            ("gtc", "GTC"),
        ],
        (_, "service-type") => &[
            ("org.freedesktop.NetworkManager.openvpn", "OpenVPN"),
            ("org.freedesktop.NetworkManager.openconnect", "OpenConnect"),
            ("org.freedesktop.NetworkManager.l2tp", "L2TP"),
            ("org.freedesktop.NetworkManager.pptp", "PPTP"),
            ("org.freedesktop.NetworkManager.vpnc", "Cisco VPN (vpnc)"),
        ],
        _ => &[],
    }
}

const TYPES: &[(&str, &str)] = &[
    ("Ethernet", "802-3-ethernet"),
    ("Wi-Fi", "802-11-wireless"),
    ("VPN", "vpn"),
    ("WireGuard", "wireguard"),
    ("Móvil", "gsm"),
    ("VLAN", "vlan"),
    ("Puente", "bridge"),
    ("Bond", "bond"),
    ("Bluetooth", "bluetooth"),
    ("DSL / PPPoE", "pppoe"),
];

#[derive(Clone, Copy, Default)]
struct Field {
    spec: usize,
    value: InlineStr<1024>,
    dirty: bool,
    locked: bool,
}

#[derive(Clone, Copy, Default)]
struct Profile {
    path: InlineStr<128>,
    name: InlineStr<128>,
    kind: InlineStr<40>,
    last_used: InlineStr<48>,
}

#[derive(Clone, Copy, Default)]
struct AddrRow {
    address: InlineStr<48>,
    mask: InlineStr<32>,
    gateway: InlineStr<48>,
}

impl AddrRow {
    fn is_empty(&self) -> bool {
        self.address.as_str().trim().is_empty()
            && self.mask.as_str().trim().is_empty()
            && self.gateway.as_str().trim().is_empty()
    }
}

#[derive(Clone, Copy, Default)]
struct RouteRow {
    dest: InlineStr<48>,
    mask: InlineStr<32>,
    next_hop: InlineStr<48>,
    metric: InlineStr<12>,
}

impl RouteRow {
    fn is_empty(&self) -> bool {
        self.dest.as_str().trim().is_empty()
            && self.mask.as_str().trim().is_empty()
            && self.next_hop.as_str().trim().is_empty()
            && self.metric.as_str().trim().is_empty()
    }
}

#[derive(Clone, Copy)]
struct IpTable {
    addrs: [AddrRow; MAX_ADDR_ROWS],
    addrs_len: usize,
    selected_addr: Option<usize>,
    routes: [RouteRow; MAX_ROUTE_ROWS],
    routes_len: usize,
    selected_route: Option<usize>,
    show_routes: bool,
    addrs_dirty: bool,
    routes_dirty: bool,
    addrs_locked: bool,
    routes_locked: bool,
}

impl Default for IpTable {
    fn default() -> Self {
        Self {
            addrs: [AddrRow::default(); MAX_ADDR_ROWS],
            addrs_len: 0,
            selected_addr: None,
            routes: [RouteRow::default(); MAX_ROUTE_ROWS],
            routes_len: 0,
            selected_route: None,
            show_routes: false,
            addrs_dirty: false,
            routes_dirty: false,
            addrs_locked: false,
            routes_locked: false,
        }
    }
}

impl IpTable {
    fn dirty(&self) -> bool {
        self.addrs_dirty || self.routes_dirty
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Field(usize),
    AddrCell { ipv6: bool, row: usize, col: u8 },
    RouteCell { ipv6: bool, row: usize, col: u8 },
}

struct Form {
    path: InlineStr<128>,
    kind: InlineStr<40>,
    fields: FixedSlotArena<Field, CAPACITY>,
    ipv4: IpTable,
    ipv6: IpTable,
}

impl Form {
    fn empty() -> Self {
        Self {
            path: InlineStr::new(),
            kind: InlineStr::new(),
            fields: FixedSlotArena::new(),
            ipv4: IpTable::default(),
            ipv6: IpTable::default(),
        }
    }

    fn dirty(&self) -> bool {
        self.fields.iter().any(|(_, f)| f.dirty) || self.ipv4.dirty() || self.ipv6.dirty()
    }

    fn field(&self, section: &str, key: &str) -> Option<&Field> {
        self.fields
            .iter()
            .find(|(_, f)| SPECS[f.spec].section == section && SPECS[f.spec].key == key)
            .map(|(_, f)| f)
    }

    fn field_mut(&mut self, section: &str, key: &str) -> Option<&mut Field> {
        self.fields
            .iter_mut()
            .find(|(_, f)| SPECS[f.spec].section == section && SPECS[f.spec].key == key)
            .map(|(_, f)| f)
    }
}

enum Request {
    List,
    Load(InlineStr<128>),
    New(usize),
    Save(Vec<(usize, String)>),
    Delete(InlineStr<128>),
}

enum Reply {
    List(Box<FixedSlotArena<Profile, 128>>),
    Form(Box<Form>),
    Done,
    Error(String),
}

macro_rules! dbus_call {
    ($conn:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some(SERVICE), $path, Some($iface), $method, $body)
            .map_err(|e| e.to_string())
            .and_then(|msg| msg.body().deserialize().map_err(|e| e.to_string()))
    }};
}

macro_rules! dbus_call_void {
    ($conn:expr, $path:expr, $iface:expr, $method:expr, $body:expr) => {{
        $conn
            .call_method(Some(SERVICE), $path, Some($iface), $method, $body)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }};
}

fn get_settings(conn: &Connection, path: &str) -> Result<Settings, String> {
    dbus_call!(conn, path, IFACE, "GetSettings", &())
}

fn copy_settings(source: &Settings) -> Result<Settings, String> {
    source
        .iter()
        .map(|(section, values)| {
            let values = values
                .iter()
                .map(|(key, value)| {
                    value
                        .try_clone()
                        .map(|value| (key.clone(), value))
                        .map_err(|e| e.to_string())
                })
                .collect::<Result<_, _>>()?;
            Ok((section.clone(), values))
        })
        .collect()
}

fn string_value(settings: &Settings, section: &str, key: &str) -> String {
    settings
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(|v| v.downcast_ref::<&str>().ok())
        .unwrap_or("")
        .to_owned()
}

fn owned(value: Value<'_>) -> Result<OwnedValue, String> {
    value.try_to_owned().map_err(|e| e.to_string())
}

fn pieces(value: &str) -> impl Iterator<Item = &str> {
    value.split(';').map(str::trim).filter(|s| !s.is_empty())
}

fn pieces_list(value: &str) -> impl Iterator<Item = &str> {
    value
        .split([';', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_ipv4_mask_or_prefix(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if let Ok(prefix) = trimmed.parse::<u32>() {
        if prefix <= 32 {
            return Ok(prefix);
        }
        return Err("Prefijo IPv4 fuera de rango (0–32)".into());
    }
    let ip: Ipv4Addr = trimmed
        .parse()
        .map_err(|_| "Máscara de red o prefijo IPv4 inválido".to_owned())?;
    let bits = u32::from(ip);
    let ones = bits.leading_ones();
    if bits != if ones == 0 { 0 } else { !0u32 << (32 - ones) } {
        return Err("La máscara de red IPv4 debe ser contigua".into());
    }
    Ok(ones)
}

fn parse_prefix(raw: &str, ipv6: bool) -> Result<u32, String> {
    if ipv6 {
        let p = raw
            .trim()
            .parse::<u32>()
            .map_err(|_| "Prefijo IPv6 inválido (0–128)".to_owned())?;
        if p > 128 {
            return Err("Prefijo IPv6 fuera de rango (0–128)".into());
        }
        Ok(p)
    } else {
        parse_ipv4_mask_or_prefix(raw)
    }
}

fn decode(spec: Spec, value: &OwnedValue) -> Option<String> {
    match spec.kind {
        "s" | "secret" => value.downcast_ref::<&str>().ok().map(str::to_owned),
        "bytes" => Vec::<u8>::try_from(value.try_clone().ok()?)
            .ok()
            .and_then(|b| String::from_utf8(b).ok()),
        "cert" => Vec::<u8>::try_from(value.try_clone().ok()?)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| {
                s.trim_end_matches('\0')
                    .strip_prefix("file://")
                    .map(str::to_owned)
            }),
        "mac" => Vec::<u8>::try_from(value.try_clone().ok()?).ok().map(|v| {
            v.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        }),
        "as" => Vec::<String>::try_from(value.try_clone().ok()?)
            .ok()
            .map(|v| v.join("; ")),
        "dict" | "secretdict" => HashMap::<String, String>::try_from(value.try_clone().ok()?)
            .ok()
            .map(|v| {
                let mut items: Vec<_> = v.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
                items.sort();
                items.join("; ")
            }),
        "addresses" | "routes" => {
            let rows =
                Vec::<HashMap<String, OwnedValue>>::try_from(value.try_clone().ok()?).ok()?;
            let mut result = Vec::new();
            for row in rows {
                let allowed: &[&str] = if spec.kind == "addresses" {
                    &["address", "prefix"]
                } else {
                    &["dest", "prefix", "next-hop", "metric"]
                };
                if row.keys().any(|k| !allowed.contains(&k.as_str())) {
                    return None;
                }
                let key = if spec.kind == "addresses" {
                    "address"
                } else {
                    "dest"
                };
                let addr = row.get(key)?.downcast_ref::<&str>().ok()?;
                let prefix = row.get("prefix")?.downcast_ref::<u32>().ok()?;
                let mut text = format!("{addr}/{prefix}");
                if spec.kind == "routes" {
                    let hop = row
                        .get("next-hop")
                        .and_then(|v| v.downcast_ref::<&str>().ok())
                        .unwrap_or("");
                    let metric = row.get("metric").and_then(|v| v.downcast_ref::<u32>().ok());
                    text.push(',');
                    text.push_str(hop);
                    if let Some(metric) = metric {
                        text.push_str(&format!(",{metric}"));
                    }
                }
                result.push(text);
            }
            Some(result.join("; "))
        }
        "wgpeers" => {
            let rows =
                Vec::<HashMap<String, OwnedValue>>::try_from(value.try_clone().ok()?).ok()?;
            let mut result = Vec::new();
            for row in rows {
                let pubkey = row.get("public-key")?.downcast_ref::<&str>().ok()?;
                let endpoint = row
                    .get("endpoint")
                    .and_then(|v| v.downcast_ref::<&str>().ok())
                    .unwrap_or("");
                let allowed = row
                    .get("allowed-ips")
                    .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
                    .map(|v| v.join("|"))
                    .unwrap_or_default();
                let keepalive = row
                    .get("persistent-keepalive")
                    .and_then(|v| v.downcast_ref::<u32>().ok());
                let mut entry = format!("{pubkey},{endpoint},{allowed}");
                if let Some(ka) = keepalive {
                    entry.push_str(&format!(",{ka}"));
                }
                result.push(entry);
            }
            Some(result.join("; "))
        }
        "b" => value.downcast_ref::<bool>().ok().map(|v| v.to_string()),
        "u" => value.downcast_ref::<u32>().ok().map(|v| v.to_string()),
        "i" => value.downcast_ref::<i32>().ok().map(|v| v.to_string()),
        "x" => value.downcast_ref::<i64>().ok().map(|v| v.to_string()),
        "q" => value.downcast_ref::<u16>().ok().map(|v| v.to_string()),
        _ => None,
    }
}

fn encode(spec: Spec, text: &str) -> Result<OwnedValue, String> {
    let invalid = || format!("Valor inválido: {}", spec.label);
    match spec.kind {
        "s" | "secret" => owned(Value::from(text)),
        "bytes" => owned(Value::from(text.as_bytes().to_vec())),
        "cert" => owned(Value::from(format!("file://{text}\0").into_bytes())),
        "mac" => {
            let bytes: Result<Vec<u8>, _> =
                text.split(':').map(|v| u8::from_str_radix(v, 16)).collect();
            let bytes = bytes.map_err(|_| invalid())?;
            if bytes.len() != 6 {
                return Err(invalid());
            }
            owned(Value::from(bytes))
        }
        "b" => text
            .parse::<bool>()
            .map(OwnedValue::from)
            .map_err(|_| invalid()),
        "u" => text
            .parse::<u32>()
            .map(OwnedValue::from)
            .map_err(|_| invalid()),
        "i" => text
            .parse::<i32>()
            .map(OwnedValue::from)
            .map_err(|_| invalid()),
        "x" => text
            .parse::<i64>()
            .map(OwnedValue::from)
            .map_err(|_| invalid()),
        "q" => text
            .parse::<u16>()
            .map(OwnedValue::from)
            .map_err(|_| invalid()),
        "as" => {
            let items: Vec<String> = if matches!(spec.key, "dns-data" | "dns-search") {
                pieces_list(text).map(str::to_owned).collect()
            } else {
                pieces(text).map(str::to_owned).collect()
            };
            owned(Value::from(items))
        }
        "dict" | "secretdict" => {
            let mut map = HashMap::<String, String>::new();
            for entry in pieces(text) {
                let (k, v) = entry.split_once('=').ok_or_else(invalid)?;
                if k.trim().is_empty() || map.insert(k.trim().to_owned(), v.to_owned()).is_some() {
                    return Err(invalid());
                }
            }
            owned(Value::from(map))
        }
        "addresses" | "routes" => {
            let mut rows = Vec::new();
            for entry in pieces(text) {
                let parts: Vec<_> = entry.split(',').map(str::trim).collect();
                if parts.len() > if spec.kind == "routes" { 3 } else { 1 } {
                    return Err(invalid());
                }
                let (address, prefix_raw) = parts[0].split_once('/').ok_or_else(invalid)?;
                let ip: std::net::IpAddr = address.parse().map_err(|_| invalid())?;
                let ipv6 = spec.section == "ipv6";
                let prefix = parse_prefix(prefix_raw, ipv6).map_err(|_| invalid())?;
                if ip.is_ipv6() != ipv6 {
                    return Err(invalid());
                }
                let mut row = HashMap::<String, OwnedValue>::new();
                row.insert(
                    if spec.kind == "routes" {
                        "dest"
                    } else {
                        "address"
                    }
                    .to_owned(),
                    owned(Value::from(address))?,
                );
                row.insert("prefix".to_owned(), prefix.into());
                if let Some(hop) = parts.get(1).filter(|s| !s.is_empty()) {
                    if hop
                        .parse::<std::net::IpAddr>()
                        .map_err(|_| invalid())?
                        .is_ipv6()
                        != ipv6
                    {
                        return Err(invalid());
                    }
                    row.insert("next-hop".to_owned(), owned(Value::from(*hop))?);
                }
                if let Some(metric) = parts.get(2).filter(|s| !s.is_empty()) {
                    row.insert(
                        "metric".to_owned(),
                        metric.parse::<u32>().map_err(|_| invalid())?.into(),
                    );
                }
                rows.push(row);
            }
            owned(Value::from(rows))
        }
        "wgpeers" => {
            let mut rows = Vec::new();
            for entry in pieces(text) {
                let parts: Vec<_> = entry.split(',').map(str::trim).collect();
                if parts.is_empty() || parts.len() > 4 || parts[0].is_empty() {
                    return Err(invalid());
                }
                let mut row = HashMap::<String, OwnedValue>::new();
                row.insert("public-key".to_owned(), owned(Value::from(parts[0]))?);
                if let Some(endpoint) = parts.get(1).filter(|s| !s.is_empty()) {
                    row.insert("endpoint".to_owned(), owned(Value::from(*endpoint))?);
                }
                let allowed: Vec<String> = parts
                    .get(2)
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        s.split(['|', ' '])
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["0.0.0.0/0".to_owned()]);
                if !allowed.is_empty() {
                    row.insert("allowed-ips".to_owned(), owned(Value::from(allowed))?);
                }
                if let Some(ka) = parts.get(3).filter(|s| !s.is_empty()) {
                    let val = ka.parse::<u32>().map_err(|_| invalid())?;
                    row.insert("persistent-keepalive".to_owned(), val.into());
                }
                rows.push(row);
            }
            owned(Value::from(rows))
        }
        _ => Err(invalid()),
    }
}

fn relevant(section: &str, kind: &str, settings: &Settings) -> bool {
    section == "connection"
        || section == "ipv4"
        || section == "ipv6"
        || section == "proxy"
        || section == kind
        || settings.contains_key(section)
        || (kind == "802-11-wireless" && matches!(section, "802-11-wireless-security" | "802-1x"))
        || (kind == "802-3-ethernet" && section == "802-1x")
}

fn populate_ip_table(settings: &Settings, section: &str) -> IpTable {
    let mut table = IpTable::default();
    let Some(sec) = settings.get(section) else {
        return table;
    };
    let gw = sec
        .get("gateway")
        .and_then(|v| v.downcast_ref::<&str>().ok())
        .unwrap_or("");

    if let Some(raw_addrs) = sec.get("address-data") {
        let addr_spec = SPECS
            .iter()
            .find(|s| s.section == section && s.key == "address-data")
            .copied();
        let decoded_ok = addr_spec.and_then(|s| decode(s, raw_addrs));
        if let Some(decoded) = decoded_ok {
            let entries: Vec<&str> = pieces(&decoded).collect();
            if entries.len() > MAX_ADDR_ROWS {
                table.addrs_locked = true;
            } else {
                for (idx, entry) in entries.into_iter().enumerate() {
                    if let Some((addr, pref)) = entry.split_once('/') {
                        table.addrs[idx] = AddrRow {
                            address: InlineStr::from_str_truncate(addr),
                            mask: InlineStr::from_str_truncate(pref),
                            gateway: if idx == 0 && !gw.is_empty() {
                                InlineStr::from_str_truncate(gw)
                            } else {
                                InlineStr::new()
                            },
                        };
                        table.addrs_len += 1;
                    }
                }
            }
        } else {
            table.addrs_locked = true;
        }
    } else if !gw.is_empty() {
        table.addrs[0].gateway = InlineStr::from_str_truncate(gw);
        table.addrs_len = 1;
    }

    if let Some(raw_routes) = sec.get("route-data") {
        let route_spec = SPECS
            .iter()
            .find(|s| s.section == section && s.key == "route-data")
            .copied();
        let decoded_ok = route_spec.and_then(|s| decode(s, raw_routes));
        if let Some(decoded) = decoded_ok {
            let entries: Vec<&str> = pieces(&decoded).collect();
            if entries.len() > MAX_ROUTE_ROWS {
                table.routes_locked = true;
            } else {
                for (idx, entry) in entries.into_iter().enumerate() {
                    let mut parts = entry.split(',');
                    let dest_pref = parts.next().unwrap_or("");
                    let next_hop = parts.next().unwrap_or("");
                    let metric = parts.next().unwrap_or("");
                    if let Some((dest, pref)) = dest_pref.split_once('/') {
                        table.routes[idx] = RouteRow {
                            dest: InlineStr::from_str_truncate(dest),
                            mask: InlineStr::from_str_truncate(pref),
                            next_hop: InlineStr::from_str_truncate(next_hop),
                            metric: InlineStr::from_str_truncate(metric),
                        };
                        table.routes_len += 1;
                    }
                }
            }
        } else {
            table.routes_locked = true;
        }
    }

    table
}

fn serialize_ip_table(
    table: &IpTable,
    section: &str,
    edits: &mut Vec<(usize, String)>,
) -> Result<(), String> {
    let ipv6 = section == "ipv6";
    if table.addrs_dirty && !table.addrs_locked {
        let mut encoded_addrs = Vec::new();
        let mut first_gw: Option<&str> = None;
        for row in &table.addrs[..table.addrs_len] {
            if row.is_empty() {
                continue;
            }
            let addr = row.address.as_str().trim();
            if addr.is_empty() {
                return Err(format!(
                    "Falta la dirección {} en una fila",
                    if ipv6 { "IPv6" } else { "IPv4" }
                ));
            }
            let ip: std::net::IpAddr = addr.parse().map_err(|_| {
                format!(
                    "Dirección {} inválida: {addr}",
                    if ipv6 { "IPv6" } else { "IPv4" }
                )
            })?;
            if ip.is_ipv6() != ipv6 {
                return Err(format!(
                    "Dirección {} inválida: {addr}",
                    if ipv6 { "IPv6" } else { "IPv4" }
                ));
            }
            let mask_raw = row.mask.as_str().trim();
            let prefix = if mask_raw.is_empty() {
                if ipv6 {
                    64
                } else {
                    24
                }
            } else {
                parse_prefix(mask_raw, ipv6)?
            };
            let gw = row.gateway.as_str().trim();
            if !gw.is_empty() {
                let gw_ip: std::net::IpAddr = gw
                    .parse()
                    .map_err(|_| format!("Puerta de enlace inválida: {gw}"))?;
                if gw_ip.is_ipv6() != ipv6 {
                    return Err(format!("Puerta de enlace inválida: {gw}"));
                }
                if first_gw.is_none() {
                    first_gw = Some(gw);
                }
            }
            encoded_addrs.push(format!("{addr}/{prefix}"));
        }
        if let Some(addr_idx) = spec_index(section, "address-data") {
            edits.push((addr_idx, encoded_addrs.join("; ")));
        }
        if let Some(gw_idx) = spec_index(section, "gateway") {
            edits.push((gw_idx, first_gw.unwrap_or("").to_owned()));
        }
    }

    if table.routes_dirty && !table.routes_locked {
        let mut encoded_routes = Vec::new();
        for row in &table.routes[..table.routes_len] {
            if row.is_empty() {
                continue;
            }
            let dest = row.dest.as_str().trim();
            if dest.is_empty() {
                return Err("Falta la dirección de destino en una ruta".into());
            }
            let ip: std::net::IpAddr = dest
                .parse()
                .map_err(|_| format!("Destino de ruta inválido: {dest}"))?;
            if ip.is_ipv6() != ipv6 {
                return Err(format!("Destino de ruta inválido: {dest}"));
            }
            let mask_raw = row.mask.as_str().trim();
            let prefix = if mask_raw.is_empty() {
                if ipv6 {
                    64
                } else {
                    24
                }
            } else {
                parse_prefix(mask_raw, ipv6)?
            };
            let hop = row.next_hop.as_str().trim();
            if !hop.is_empty() {
                let hop_ip: std::net::IpAddr = hop
                    .parse()
                    .map_err(|_| format!("Puerta de enlace de ruta inválida: {hop}"))?;
                if hop_ip.is_ipv6() != ipv6 {
                    return Err(format!("Puerta de enlace de ruta inválida: {hop}"));
                }
            }
            let metric = row.metric.as_str().trim();
            if !metric.is_empty() {
                metric
                    .parse::<u32>()
                    .map_err(|_| format!("Métrica de ruta inválida: {metric}"))?;
            }
            let mut s = format!("{dest}/{prefix},{hop}");
            if !metric.is_empty() {
                s.push(',');
                s.push_str(metric);
            }
            encoded_routes.push(s);
        }
        if let Some(route_idx) = spec_index(section, "route-data") {
            edits.push((route_idx, encoded_routes.join("; ")));
        }
    }

    Ok(())
}

fn spec_index(section: &str, key: &str) -> Option<usize> {
    SPECS
        .iter()
        .position(|s| s.section == section && s.key == key)
}

fn make_form(path: &str, settings: &Settings) -> Form {
    let mut form = Form::empty();
    form.path = InlineStr::from_str_truncate(path);
    form.kind = InlineStr::from_str_truncate(&string_value(settings, "connection", "type"));
    for (i, spec) in SPECS.iter().enumerate() {
        if !relevant(spec.section, form.kind.as_str(), settings) {
            continue;
        }
        let raw = settings.get(spec.section).and_then(|s| s.get(spec.key));
        let decoded = raw.and_then(|v| decode(*spec, v));
        let locked = raw.is_some()
            && (decoded.is_none() || decoded.as_ref().is_some_and(|v| v.len() > 1024));
        let value = if locked {
            "Valor conservado; edición no disponible"
        } else {
            decoded.as_deref().unwrap_or("")
        };
        let _ = form.fields.insert(Field {
            spec: i,
            value: InlineStr::from_str_truncate(value),
            dirty: false,
            locked,
        });
    }
    form.ipv4 = populate_ip_table(settings, "ipv4");
    form.ipv6 = populate_ip_table(settings, "ipv6");
    form
}

fn patch(settings: &mut Settings, index: usize, text: &str) -> Result<(), String> {
    let spec = *SPECS.get(index).ok_or("Campo desconocido")?;
    if spec.section == "connection" && spec.key == "id" && text.trim().is_empty() {
        return Err("El nombre es obligatorio".into());
    }
    let value = if text.is_empty() {
        None
    } else {
        Some(encode(spec, text)?)
    };
    let section = settings.entry(spec.section.to_owned()).or_default();
    if let Some(value) = value {
        section.insert(spec.key.to_owned(), value);
    } else {
        section.remove(spec.key);
    }
    // Drop deprecated aliases only when their modern replacement is explicitly edited.
    if spec.key == "address-data" {
        section.remove("addresses");
    }
    if spec.key == "route-data" {
        section.remove("routes");
    }
    if spec.key == "dns-data" {
        section.remove("dns");
    }
    settings.retain(|_, section| !section.is_empty());
    Ok(())
}

fn new_settings(kind: &str) -> Result<Settings, String> {
    let mut settings = Settings::new();
    let mut section = HashMap::new();
    section.insert("id".into(), owned(Value::from("Nueva conexión"))?);
    section.insert("type".into(), owned(Value::from(kind))?);
    section.insert("autoconnect".into(), false.into());
    settings.insert("connection".into(), section);
    settings.insert(kind.into(), HashMap::new());
    for family in ["ipv4", "ipv6"] {
        settings
            .entry(family.into())
            .or_default()
            .insert("method".into(), owned(Value::from("auto"))?);
    }
    Ok(settings)
}

fn worker_handle(
    conn: &Connection,
    request: &Request,
    current: &mut Settings,
    path: &mut InlineStr<128>,
    cache: &mut HashMap<String, Settings>,
) -> Result<Reply, String> {
    match request {
        Request::New(i) => {
            *current = new_settings(TYPES.get(*i).ok_or("Tipo desconocido")?.1)?;
            path.clear();
            Ok(Reply::Form(Box::new(make_form("", current))))
        }
        Request::List => {
            let paths: Vec<OwnedObjectPath> =
                dbus_call!(conn, SETTINGS, SETTINGS_IFACE, "ListConnections", &())?;
            if paths.len() > 128 {
                return Err("Hay más de 128 perfiles; no se ha recortado la lista".into());
            }
            cache.clear();
            let mut profiles = FixedSlotArena::new();
            let mut sorted = Vec::with_capacity(paths.len());
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            for p in paths {
                let settings = get_settings(conn, p.as_str())?;
                let timestamp = settings
                    .get("connection")
                    .and_then(|section| section.get("timestamp"))
                    .and_then(|value| value.downcast_ref::<u64>().ok())
                    .unwrap_or(0);
                let elapsed = now.saturating_sub(timestamp);
                let last_used = if timestamp == 0 {
                    "Nunca".to_owned()
                } else if elapsed < 60 {
                    "Hace un momento".to_owned()
                } else if elapsed < 3600 {
                    format!("Hace {} min", elapsed / 60)
                } else if elapsed < 86400 {
                    format!("Hace {} h", elapsed / 3600)
                } else {
                    format!("Hace {} días", elapsed / 86400)
                };
                sorted.push(Profile {
                    last_used: InlineStr::from_str_truncate(&last_used),
                    path: InlineStr::from_str_truncate(p.as_str()),
                    name: InlineStr::from_str_truncate(&string_value(
                        &settings,
                        "connection",
                        "id",
                    )),
                    kind: InlineStr::from_str_truncate(&string_value(
                        &settings,
                        "connection",
                        "type",
                    )),
                });
                cache.insert(p.as_str().to_owned(), settings);
            }
            sorted.sort_by(|a, b| {
                kind_label(a.kind.as_str())
                    .cmp(kind_label(b.kind.as_str()))
                    .then_with(|| a.name.as_str().cmp(b.name.as_str()))
            });
            for profile in sorted {
                let _ = profiles.insert(profile);
            }
            Ok(Reply::List(Box::new(profiles)))
        }
        Request::Load(p) => {
            *current = if let Some(cached) = cache.get(p.as_str()) {
                copy_settings(cached)?
            } else {
                let fetched = get_settings(conn, p.as_str())?;
                cache.insert(p.as_str().to_owned(), copy_settings(&fetched)?);
                fetched
            };
            *path = *p;
            Ok(Reply::Form(Box::new(make_form(path.as_str(), current))))
        }
        Request::Save(pending) => {
            let mut latest = if path.is_empty() {
                copy_settings(current)?
            } else {
                get_settings(conn, path.as_str())?
            };
            // Retrieve existing secrets before full replacement; fail closed on access errors.
            if !path.is_empty() {
                for section in [
                    "802-11-wireless-security",
                    "802-1x",
                    "vpn",
                    "wireguard",
                    "gsm",
                    "pppoe",
                ] {
                    if !latest.contains_key(section) {
                        continue;
                    }
                    let secrets: Settings =
                        dbus_call!(conn, path.as_str(), IFACE, "GetSecrets", &(section,)).map_err(
                            |_| {
                                format!(
                            "No se pudieron recuperar las credenciales de {section}; no se guardó"
                        )
                            },
                        )?;
                    for (name, values) in secrets {
                        latest.entry(name).or_default().extend(values);
                    }
                }
            }
            for (i, value) in pending {
                patch(&mut latest, *i, value)?;
            }
            if path.is_empty() {
                let added: OwnedObjectPath =
                    dbus_call!(conn, SETTINGS, SETTINGS_IFACE, "AddConnection", &(&latest,))?;
                *path = InlineStr::from_str_truncate(added.as_str());
            } else {
                dbus_call_void!(conn, path.as_str(), IFACE, "Update", &(&latest,))?;
            }
            cache.insert(path.as_str().to_owned(), copy_settings(&latest)?);
            *current = latest;
            Ok(Reply::Form(Box::new(make_form(path.as_str(), current))))
        }
        Request::Delete(p) => {
            dbus_call_void!(conn, p.as_str(), IFACE, "Delete", &())?;
            cache.remove(p.as_str());
            Ok(Reply::Done)
        }
    }
}

fn worker(
    rx: mpsc::Receiver<Request>,
    tx: mpsc::SyncSender<Reply>,
    wake: Arc<OnceLock<WakeHandle>>,
) {
    let mut conn: Option<Connection> = None;
    let mut current = Settings::new();
    let mut path = InlineStr::<128>::new();
    let mut cache: HashMap<String, Settings> = HashMap::new();

    for request in rx {
        let result = if let Request::New(_) = request {
            worker_handle(
                conn.get_or_insert_with(|| Connection::system().expect("system bus")),
                &request,
                &mut current,
                &mut path,
                &mut cache,
            )
        } else {
            let mut attempt = 0;
            loop {
                if conn.is_none() {
                    match Connection::system() {
                        Ok(c) => conn = Some(c),
                        Err(e) => break Err(e.to_string()),
                    }
                }
                let res = worker_handle(
                    conn.as_ref().expect("checked"),
                    &request,
                    &mut current,
                    &mut path,
                    &mut cache,
                );
                if res.is_err() && attempt == 0 {
                    conn = None;
                    attempt += 1;
                    continue;
                }
                break res;
            }
        };
        let reply = result.unwrap_or_else(Reply::Error);
        if tx.send(reply).is_err() {
            break;
        }
        if let Some(wake) = wake.get() {
            wake.wake();
        }
    }
}

const EDITOR_ICONS: [&str; 6] = [
    "ethernet",        // 0
    "wifi_1",          // 1
    "shield_lock",     // 2
    "cellular_data_1", // 3
    "bluetooth",       // 4
    "globe",           // 5
];

fn resolve_editor_icons() -> [InlineStr<192>; 6] {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".local/share"))
        })
        .unwrap_or_default()
        .join("arenade/menu-icons");
    std::array::from_fn(|i| {
        let filename = format!("{}_24_regular.svg", EDITOR_ICONS[i]);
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

fn kind_label(kind: &str) -> &str {
    match kind {
        "802-3-ethernet" => "Ethernet",
        "802-11-wireless" => "Wi-Fi",
        "vpn" => "VPN",
        "wireguard" => "WireGuard",
        "gsm" => "Banda ancha móvil",
        "bluetooth" => "Bluetooth",
        "bridge" => "Puente",
        "bond" => "Enlace agregado",
        "vlan" => "VLAN",
        "pppoe" => "DSL",
        _ => "Otras conexiones",
    }
}

fn kind_icon_index(kind: &str) -> usize {
    match kind {
        "802-3-ethernet" => 0,
        "802-11-wireless" => 1,
        "vpn" | "wireguard" => 2,
        "gsm" => 3,
        "bluetooth" => 4,
        _ => 5,
    }
}

fn section_tab_label(section: &str) -> &str {
    match section {
        "connection" => "General",
        "802-3-ethernet" => "Ethernet",
        "802-11-wireless" => "Wi-Fi",
        "802-11-wireless-security" => "Seguridad Wi-Fi",
        "802-1x" => "Seguridad 802.1X",
        "ipv4" => "Ajustes de IPv4",
        "ipv6" => "Ajustes de IPv6",
        "proxy" => "Proxy",
        "vpn" => "VPN",
        "wireguard" => "WireGuard",
        "gsm" => "Móvil",
        "vlan" => "VLAN",
        "bridge" => "Puente",
        "bond" => "Bond",
        "bluetooth" => "Bluetooth",
        _ => "DSL / PPPoE",
    }
}

pub struct Editor {
    profiles: FixedSlotArena<Profile, 128>,
    profiles_dirty: bool,
    form: Option<Box<Form>>,
    section: usize,
    scroll: usize,
    scrollbar_drag: Option<(f32, usize)>,
    last_size: (f32, f32),
    focus: Option<FocusTarget>,
    new_type: usize,
    selected: usize,
    last_click: Option<(usize, Instant)>,
    status: InlineStr<256>,
    confirm_delete: bool,
    tx: mpsc::SyncSender<Request>,
    rx: mpsc::Receiver<Reply>,
    wake: Arc<OnceLock<WakeHandle>>,
    busy: bool,
    save_requested: bool,
    dropdown: Option<(usize, UiRect)>,
    icon_cache: IconCache,
    icons: [InlineStr<192>; 6],
}

impl Editor {
    pub fn new() -> Self {
        let (tx, requests) = mpsc::sync_channel(1);
        let (updates, rx) = mpsc::sync_channel(1);
        let wake = Arc::new(OnceLock::new());
        let w = Arc::clone(&wake);
        std::thread::spawn(move || worker(requests, updates, w));
        let mut app = Self {
            profiles: FixedSlotArena::new(),
            profiles_dirty: true,
            form: None,
            section: 0,
            scroll: 0,
            scrollbar_drag: None,
            last_size: (700.0, 500.0),
            focus: None,
            new_type: 0,
            selected: 0,
            last_click: None,
            status: InlineStr::new(),
            confirm_delete: false,
            tx,
            rx,
            wake,
            busy: false,
            save_requested: false,
            dropdown: None,
            icon_cache: IconCache::new_persistent_background("hicolor"),
            icons: resolve_editor_icons(),
        };
        app.send(Request::List);
        app
    }

    fn send(&mut self, request: Request) {
        if self.busy {
            return;
        }
        match self.tx.try_send(request) {
            Ok(()) => {
                self.busy = true;
                self.status = InlineStr::from_str_truncate("Cargando…");
            }
            Err(_) => {
                self.status =
                    InlineStr::from_str_truncate("No se pudo enviar la operación; reintentá")
            }
        }
    }

    fn return_to_list(&mut self) {
        self.form = None;
        self.scroll = 0;
        self.scrollbar_drag = None;
        self.focus = None;
        self.dropdown = None;
        if self.profiles_dirty || self.profiles.is_empty() {
            self.send(Request::List);
        } else {
            self.status.clear();
        }
    }

    fn hover_zone(&self, pos: (f32, f32)) -> u32 {
        let (x, y) = pos;
        let (w, h) = self.last_size;
        if !x.is_finite() || !y.is_finite() {
            return 0;
        }
        if self.form.is_none() {
            let list = UiRect::new(12.0, 12.0, (w - 148.0).max(160.0), (h - 76.0).max(80.0));
            let side_x = w - 124.0;
            if UiRect::new(side_x, 12.0, 112.0, 30.0).contains(x, y) {
                return 1;
            }
            if UiRect::new(side_x, 50.0, 112.0, 30.0).contains(x, y) {
                return 2;
            }
            if UiRect::new(side_x, 88.0, 112.0, 30.0).contains(x, y) {
                return 3;
            }
            if UiRect::new(12.0, h - 46.0, 180.0, 30.0).contains(x, y) {
                return 4;
            }
            if UiRect::new(w - 124.0, h - 46.0, 112.0, 30.0).contains(x, y) {
                return 5;
            }
            if list.contains(x, y) {
                if x >= list.x + list.w - 14.0 {
                    return 6;
                }
                return 10;
            }
            return 0;
        }
        if UiRect::new(w - 234.0, h - 40.0, 104.0, 28.0).contains(x, y) {
            return 101;
        }
        if UiRect::new(w - 120.0, h - 40.0, 108.0, 28.0).contains(x, y) {
            return 102;
        }
        if (50.0..80.0).contains(&y) && x >= 12.0 && x <= w - 12.0 {
            return 200 + ((x - 12.0) / 80.0) as u32;
        }
        let panel = UiRect::new(12.0, 80.0, (w - 24.0).max(120.0), (h - 132.0).max(120.0));
        if panel.contains(x, y) {
            if x >= panel.x + panel.w - 14.0 {
                return 103;
            }
            let row = ((y - panel.y) / 30.0) as u32;
            return 300 + row;
        }
        0
    }
}

fn handle_scrollbar(
    canvas: &mut SurfaceCanvas,
    input: &InputState,
    theme: &Theme,
    track: UiRect,
    (total, visible): (usize, usize),
    scroll: &mut usize,
    drag: &mut Option<(f32, usize)>,
) {
    let max_scroll = total.saturating_sub(visible);
    if max_scroll == 0 || track.h <= 8.0 {
        *drag = None;
        return;
    }
    let thumb_h = (track.h * visible as f32 / total as f32).clamp(24.0, track.h);
    let scrollable_px = (track.h - thumb_h).max(1.0);
    let mut offset = scrollable_px * (*scroll).min(max_scroll) as f32 / max_scroll as f32;
    let thumb_rect = UiRect::new(track.x, track.y + offset, track.w, thumb_h);
    let hit_track = UiRect::new(track.x - 6.0, track.y, track.w + 8.0, track.h);
    let hovered = hit_track.contains(input.pointer_pos.0, input.pointer_pos.1);

    if input.pointer_just_pressed && hovered {
        if input.pointer_pos.1 >= thumb_rect.y && input.pointer_pos.1 <= thumb_rect.y + thumb_h {
            *drag = Some((input.pointer_pos.1, *scroll));
        } else {
            let ratio =
                ((input.pointer_pos.1 - track.y - thumb_h * 0.5) / scrollable_px).clamp(0.0, 1.0);
            *scroll = (ratio * max_scroll as f32).round() as usize;
            *drag = Some((input.pointer_pos.1, *scroll));
        }
    } else if let Some((start_y, start_scroll)) = *drag {
        if input.pointer_pressed {
            let dy = input.pointer_pos.1 - start_y;
            let delta = (dy / scrollable_px * max_scroll as f32).round() as isize;
            *scroll = (start_scroll as isize + delta).clamp(0, max_scroll as isize) as usize;
        } else {
            *drag = None;
        }
    }

    offset = scrollable_px * (*scroll).min(max_scroll) as f32 / max_scroll as f32;
    let bar_w = if hovered || drag.is_some() { 6.0 } else { 4.0 };
    let bar_x = track.x + (track.w - bar_w);
    let color = if drag.is_some() {
        theme.accent
    } else if hovered {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    canvas.fill_rounded_rect(
        UiRect::new(bar_x, track.y + offset, bar_w, thumb_h),
        bar_w * 0.5,
        color,
    );
}

fn button(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    rect: UiRect,
    label: &str,
    disabled: bool,
) -> bool {
    ButtonWidget {
        rect,
        label,
        variant: ButtonVariant::Normal,
        focused: false,
        disabled,
    }
    .show(canvas, text, input, theme)
    .clicked
}

struct DrawCtx<'a> {
    canvas: &'a mut SurfaceCanvas,
    text: &'a mut TextEngine,
    input: &'a InputState,
    theme: &'a Theme,
    bump: &'a Bump,
}

fn draw_cell_input<const N: usize>(
    ctx: &mut DrawCtx<'_>,
    rect: UiRect,
    placeholder: &str,
    focused: bool,
    disabled: bool,
    value: &mut InlineStr<N>,
) -> bool {
    let mut quiet = InputState::new();
    quiet.pointer_pos = ctx.input.pointer_pos;
    let active_input = if disabled { &quiet } else { ctx.input };
    let resp = TextInputWidget {
        rect,
        placeholder,
        password_mode: false,
        focused: !disabled && focused,
    }
    .show(
        ctx.canvas,
        ctx.text,
        active_input,
        ctx.theme,
        ctx.bump,
        value,
    );
    resp.changed
}

fn field_placeholder(spec: Spec) -> &'static str {
    if spec.kind.contains("secret") {
        return "Sin cambios";
    }
    match (spec.section, spec.key) {
        ("ipv4", "dns-data") => "Predeterminado (ej: 1.1.1.1, 8.8.8.8)",
        ("ipv6", "dns-data") => "Predeterminado (ej: 2606:4700:4700::1111, 2001:4860:4860::8888)",
        ("ipv4" | "ipv6", "dns-search") => "Predeterminado (ej: empresa.local, red.lan)",
        ("ipv4", "dhcp-client-id") => "Predeterminado (ej: mi-equipo)",
        (_, "mac-address" | "bssid" | "bdaddr") => "Predeterminado (ej: AA:BB:CC:DD:EE:FF)",
        (_, "cloned-mac-address") => "Predeterminado (ej: permanent, random)",
        (_, "mtu") => "Automático (ej: 1500)",
        (_, "interface-name") => "Predeterminado (ej: eth0, wlan0)",
        (_, "pac-url") => "Predeterminado (ej: http://proxy.local/wpad.dat)",
        ("wireguard", "peers") => "clave-pub,host:51820,0.0.0.0/0,25",
        _ => "Predeterminado",
    }
}

fn draw_field_widget(
    ctx: &mut DrawCtx<'_>,
    rect: UiRect,
    field: &mut Field,
    focus: Option<FocusTarget>,
    dropdown: &mut Option<(usize, UiRect)>,
    busy: bool,
) {
    let spec = SPECS[field.spec];
    let mut quiet = InputState::new();
    quiet.pointer_pos = ctx.input.pointer_pos;
    let active = !busy && !field.locked;
    let is_focused = active && focus == Some(FocusTarget::Field(field.spec));
    if spec.kind == "b" {
        let mut checked = field.value.as_str() == "true";
        let mut widget = CheckboxWidget::new(rect, "Activado");
        widget.focused = is_focused;
        widget.disabled = !active;
        if widget
            .show(
                ctx.canvas,
                ctx.text,
                if dropdown.is_none() {
                    ctx.input
                } else {
                    &quiet
                },
                ctx.theme,
                &mut checked,
            )
            .toggled
        {
            field.value = InlineStr::from_str_truncate(if checked { "true" } else { "false" });
            field.dirty = true;
        }
    } else if !choices(spec).is_empty() && !field.locked {
        let options = choices(spec);
        let mut labels = core_arena::ArenaVec::with_capacity_in(options.len() + 1, ctx.bump);
        for (_, label) in options {
            labels.push(*label);
        }
        let selected = options
            .iter()
            .position(|(value, _)| *value == field.value.as_str());
        if selected.is_none() {
            labels.push(if field.value.is_empty() {
                "Predeterminado"
            } else {
                CycleArena::alloc_str(ctx.bump, field.value.as_str())
            });
        }
        let selected = selected.unwrap_or(options.len());
        let mut open = dropdown.is_some_and(|(id, _)| id == field.spec);
        let mut widget = DropdownWidget::new(rect, &labels);
        widget.disabled = !active;
        widget.focused = focus == Some(FocusTarget::Field(field.spec));
        widget.show(
            ctx.canvas,
            ctx.text,
            if dropdown.is_none() || open {
                ctx.input
            } else {
                &quiet
            },
            ctx.theme,
            selected,
            &mut open,
        );
        if open {
            *dropdown = Some((field.spec, rect));
        } else if dropdown.is_some_and(|(id, _)| id == field.spec) {
            *dropdown = None;
        }
    } else {
        let response = TextInputWidget {
            rect,
            placeholder: field_placeholder(spec),
            password_mode: spec.kind.contains("secret"),
            focused: is_focused,
        }
        .show(
            ctx.canvas,
            ctx.text,
            if active && dropdown.is_none() {
                ctx.input
            } else {
                &quiet
            },
            ctx.theme,
            ctx.bump,
            &mut field.value,
        );
        if response.changed {
            field.dirty = true;
        }
    }
}

fn draw_ip_page(
    ctx: &mut DrawCtx<'_>,
    panel: UiRect,
    form: &mut Form,
    ipv6: bool,
    focus: &mut Option<FocusTarget>,
    dropdown: &mut Option<(usize, UiRect)>,
    busy: bool,
) {
    let section = if ipv6 { "ipv6" } else { "ipv4" };
    let pad = 14.0;
    let inner_x = panel.x + pad;
    let inner_w = (panel.w - pad * 2.0).max(200.0);
    let mut y = panel.y + 12.0;

    let show_routes = if ipv6 {
        form.ipv6.show_routes
    } else {
        form.ipv4.show_routes
    };

    if show_routes {
        ctx.canvas.draw_text(
            ctx.text,
            if ipv6 {
                "Rutas de IPv6"
            } else {
                "Rutas de IPv4"
            },
            UiRect::new(inner_x, y, inner_w, 22.0),
            ctx.theme.text_primary,
            ctx.theme.font_size,
        );
        y += 26.0;

        let table_w = (inner_w - 102.0).max(160.0);
        let btn_x = inner_x + table_w + 10.0;
        let btn_w = 92.0;
        let row_h = 28.0;
        let table_h = 156.0;
        let table_rect = UiRect::new(inner_x, y, table_w, table_h);
        RectWidget::bordered(table_rect, ctx.theme.bg_window, ctx.theme.border)
            .draw(ctx.canvas, ctx.theme);

        let col_dest = table_w * 0.30;
        let col_mask = table_w * 0.24;
        let col_hop = table_w * 0.30;
        let col_metric = table_w - col_dest - col_mask - col_hop;

        let hdr_rect = UiRect::new(inner_x + 1.0, y + 1.0, table_w - 2.0, 24.0);
        ctx.canvas.fill_rect(hdr_rect, ctx.theme.bg_panel);
        ctx.canvas.draw_text(
            ctx.text,
            "Dirección",
            UiRect::new(inner_x + 6.0, y + 4.0, col_dest - 8.0, 18.0),
            ctx.theme.text_secondary,
            ctx.theme.font_size - 2.0,
        );
        ctx.canvas.draw_text(
            ctx.text,
            if ipv6 { "Prefijo" } else { "Máscara" },
            UiRect::new(inner_x + col_dest + 6.0, y + 4.0, col_mask - 8.0, 18.0),
            ctx.theme.text_secondary,
            ctx.theme.font_size - 2.0,
        );
        ctx.canvas.draw_text(
            ctx.text,
            "Puerta de enlace",
            UiRect::new(
                inner_x + col_dest + col_mask + 6.0,
                y + 4.0,
                col_hop - 8.0,
                18.0,
            ),
            ctx.theme.text_secondary,
            ctx.theme.font_size - 2.0,
        );
        ctx.canvas.draw_text(
            ctx.text,
            "Métrica",
            UiRect::new(
                inner_x + col_dest + col_mask + col_hop + 6.0,
                y + 4.0,
                col_metric - 8.0,
                18.0,
            ),
            ctx.theme.text_secondary,
            ctx.theme.font_size - 2.0,
        );
        ctx.canvas.fill_rect(
            UiRect::new(inner_x, y + 25.0, table_w, 1.0),
            ctx.theme.border,
        );

        let (routes_len, selected_route, routes_locked) = {
            let tbl = if ipv6 { &form.ipv6 } else { &form.ipv4 };
            (tbl.routes_len, tbl.selected_route, tbl.routes_locked)
        };
        let can_edit_routes = !busy && !routes_locked && dropdown.is_none();

        if routes_locked {
            ctx.canvas.draw_text(
                ctx.text,
                "Rutas existentes conservadas (edición no disponible)",
                UiRect::new(inner_x + 10.0, y + 34.0, table_w - 20.0, 22.0),
                ctx.theme.text_secondary,
                ctx.theme.font_size - 1.0,
            );
        } else {
            let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
            let max_vis = ((table_h - 28.0) / row_h) as usize;
            for r in 0..tbl.routes_len.min(max_vis) {
                let ry = y + 27.0 + r as f32 * row_h;
                let row_rect = UiRect::new(inner_x + 2.0, ry, table_w - 4.0, row_h - 2.0);
                if tbl.selected_route == Some(r) {
                    ctx.canvas.fill_rect(row_rect, ctx.theme.bg_active);
                }
                if row_rect.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
                    && ctx.input.pointer_just_pressed
                {
                    tbl.selected_route = Some(r);
                }
                let cols = [
                    UiRect::new(inner_x + 4.0, ry + 1.0, col_dest - 6.0, row_h - 4.0),
                    UiRect::new(
                        inner_x + col_dest + 2.0,
                        ry + 1.0,
                        col_mask - 4.0,
                        row_h - 4.0,
                    ),
                    UiRect::new(
                        inner_x + col_dest + col_mask + 2.0,
                        ry + 1.0,
                        col_hop - 4.0,
                        row_h - 4.0,
                    ),
                    UiRect::new(
                        inner_x + col_dest + col_mask + col_hop + 2.0,
                        ry + 1.0,
                        col_metric - 6.0,
                        row_h - 4.0,
                    ),
                ];
                for (c, crect) in cols.iter().enumerate() {
                    if crect.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
                        && ctx.input.pointer_just_pressed
                        && can_edit_routes
                    {
                        *focus = Some(FocusTarget::RouteCell {
                            ipv6,
                            row: r,
                            col: c as u8,
                        });
                    }
                }
                let row = &mut tbl.routes[r];
                if draw_cell_input(
                    ctx,
                    cols[0],
                    if ipv6 { "fd00::" } else { "10.0.0.0" },
                    *focus
                        == Some(FocusTarget::RouteCell {
                            ipv6,
                            row: r,
                            col: 0,
                        }),
                    !can_edit_routes,
                    &mut row.dest,
                ) {
                    tbl.routes_dirty = true;
                }
                if draw_cell_input(
                    ctx,
                    cols[1],
                    if ipv6 { "64" } else { "255.255.255.0" },
                    *focus
                        == Some(FocusTarget::RouteCell {
                            ipv6,
                            row: r,
                            col: 1,
                        }),
                    !can_edit_routes,
                    &mut row.mask,
                ) {
                    tbl.routes_dirty = true;
                }
                if draw_cell_input(
                    ctx,
                    cols[2],
                    if ipv6 { "::" } else { "192.168.1.1" },
                    *focus
                        == Some(FocusTarget::RouteCell {
                            ipv6,
                            row: r,
                            col: 2,
                        }),
                    !can_edit_routes,
                    &mut row.next_hop,
                ) {
                    tbl.routes_dirty = true;
                }
                if draw_cell_input(
                    ctx,
                    cols[3],
                    "",
                    *focus
                        == Some(FocusTarget::RouteCell {
                            ipv6,
                            row: r,
                            col: 3,
                        }),
                    !can_edit_routes,
                    &mut row.metric,
                ) {
                    tbl.routes_dirty = true;
                }
            }
        }

        if button(
            ctx.canvas,
            ctx.text,
            ctx.input,
            ctx.theme,
            UiRect::new(btn_x, y, btn_w, 28.0),
            "Añadir",
            busy || routes_locked || routes_len >= MAX_ROUTE_ROWS || dropdown.is_some(),
        ) {
            let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
            let idx = tbl.routes_len;
            tbl.routes[idx] = RouteRow::default();
            tbl.routes_len += 1;
            tbl.selected_route = Some(idx);
            tbl.routes_dirty = true;
            *focus = Some(FocusTarget::RouteCell {
                ipv6,
                row: idx,
                col: 0,
            });
        }
        if button(
            ctx.canvas,
            ctx.text,
            ctx.input,
            ctx.theme,
            UiRect::new(btn_x, y + 36.0, btn_w, 28.0),
            "Eliminar",
            busy || routes_locked || selected_route.is_none() || dropdown.is_some(),
        ) {
            if let Some(sel) = selected_route {
                let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
                if sel < tbl.routes_len {
                    for i in sel..tbl.routes_len.saturating_sub(1) {
                        tbl.routes[i] = tbl.routes[i + 1];
                    }
                    tbl.routes_len -= 1;
                    tbl.routes[tbl.routes_len] = RouteRow::default();
                    tbl.selected_route = if tbl.routes_len == 0 {
                        None
                    } else {
                        Some(sel.min(tbl.routes_len - 1))
                    };
                    tbl.routes_dirty = true;
                }
            }
        }

        y += table_h + 14.0;
        for (key, label) in [
            (
                "ignore-auto-routes",
                "Ignorar rutas obtenidas automáticamente",
            ),
            (
                "never-default",
                "Usar esta conexión solo para recursos en su red",
            ),
        ] {
            if let Some(field) = form.field_mut(section, key) {
                let mut checked = field.value.as_str() == "true";
                let mut cb = CheckboxWidget::new(UiRect::new(inner_x, y, inner_w, 24.0), label);
                cb.disabled = busy || field.locked;
                if cb
                    .show(ctx.canvas, ctx.text, ctx.input, ctx.theme, &mut checked)
                    .toggled
                {
                    field.value =
                        InlineStr::from_str_truncate(if checked { "true" } else { "false" });
                    field.dirty = true;
                }
                y += 28.0;
            }
        }

        if button(
            ctx.canvas,
            ctx.text,
            ctx.input,
            ctx.theme,
            UiRect::new(
                inner_x + inner_w - 100.0,
                panel.y + panel.h - 40.0,
                100.0,
                28.0,
            ),
            "Aceptar",
            busy,
        ) {
            let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
            tbl.show_routes = false;
            *focus = None;
        }
        return;
    }

    // Main IPv4 / IPv6 page (matching ce-page-ip4.ui / ce-page-ip6.ui)
    let label_w = 215.0;
    let field_x = inner_x + label_w + 8.0;
    let field_w = (inner_w - label_w - 8.0).max(160.0);

    let method_val = form
        .field(section, "method")
        .map(|f| InlineStr::<32>::from_str_truncate(f.value.as_str()))
        .unwrap_or_default();
    let addrs_disabled_by_method = matches!(
        method_val.as_str(),
        "disabled" | "ignore" | "link-local" | "shared"
    );
    let is_auto = method_val.is_empty() || method_val.as_str() == "auto";

    if let Some(field) = form.field_mut(section, "method") {
        ctx.canvas.draw_text(
            ctx.text,
            "Método",
            UiRect::new(inner_x, y + 4.0, label_w, 22.0),
            ctx.theme.text_primary,
            ctx.theme.font_size - 1.0,
        );
        let r = UiRect::new(field_x, y, field_w, 28.0);
        if r.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
            && ctx.input.pointer_just_pressed
            && !field.locked
        {
            *focus = Some(FocusTarget::Field(field.spec));
        }
        draw_field_widget(ctx, r, field, *focus, dropdown, busy);
        y += 34.0;
    }

    ctx.canvas.draw_text(
        ctx.text,
        "Direcciones",
        UiRect::new(inner_x, y, inner_w, 20.0),
        ctx.theme.text_primary,
        ctx.theme.font_size - 1.0,
    );
    y += 22.0;

    let table_w = (inner_w - 102.0).max(160.0);
    let btn_x = inner_x + table_w + 10.0;
    let btn_w = 92.0;
    let table_h = 112.0;
    let row_h = 28.0;
    let table_rect = UiRect::new(inner_x, y, table_w, table_h);
    RectWidget::bordered(table_rect, ctx.theme.bg_window, ctx.theme.border)
        .draw(ctx.canvas, ctx.theme);

    let col_addr = table_w * 0.36;
    let col_mask = table_w * 0.30;
    let col_gw = table_w - col_addr - col_mask;
    ctx.canvas.fill_rect(
        UiRect::new(inner_x + 1.0, y + 1.0, table_w - 2.0, 24.0),
        ctx.theme.bg_panel,
    );
    ctx.canvas.draw_text(
        ctx.text,
        "Dirección",
        UiRect::new(inner_x + 6.0, y + 4.0, col_addr - 8.0, 18.0),
        ctx.theme.text_secondary,
        ctx.theme.font_size - 2.0,
    );
    ctx.canvas.draw_text(
        ctx.text,
        if ipv6 { "Prefijo" } else { "Máscara de red" },
        UiRect::new(inner_x + col_addr + 6.0, y + 4.0, col_mask - 8.0, 18.0),
        ctx.theme.text_secondary,
        ctx.theme.font_size - 2.0,
    );
    ctx.canvas.draw_text(
        ctx.text,
        "Puerta de enlace",
        UiRect::new(
            inner_x + col_addr + col_mask + 6.0,
            y + 4.0,
            col_gw - 8.0,
            18.0,
        ),
        ctx.theme.text_secondary,
        ctx.theme.font_size - 2.0,
    );
    ctx.canvas.fill_rect(
        UiRect::new(inner_x, y + 25.0, table_w, 1.0),
        ctx.theme.border,
    );

    let (addrs_len, selected_addr, addrs_locked) = {
        let tbl = if ipv6 { &form.ipv6 } else { &form.ipv4 };
        (tbl.addrs_len, tbl.selected_addr, tbl.addrs_locked)
    };
    let can_edit_addrs = !busy && !addrs_locked && !addrs_disabled_by_method && dropdown.is_none();

    if addrs_locked {
        ctx.canvas.draw_text(
            ctx.text,
            "Direcciones existentes conservadas (edición no disponible)",
            UiRect::new(inner_x + 10.0, y + 34.0, table_w - 20.0, 22.0),
            ctx.theme.text_secondary,
            ctx.theme.font_size - 1.0,
        );
    } else {
        let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
        let max_vis = ((table_h - 28.0) / row_h) as usize;
        for r in 0..tbl.addrs_len.min(max_vis) {
            let ry = y + 27.0 + r as f32 * row_h;
            let row_rect = UiRect::new(inner_x + 2.0, ry, table_w - 4.0, row_h - 2.0);
            if tbl.selected_addr == Some(r) {
                ctx.canvas.fill_rect(row_rect, ctx.theme.bg_active);
            }
            if row_rect.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
                && ctx.input.pointer_just_pressed
            {
                tbl.selected_addr = Some(r);
            }
            let cols = [
                UiRect::new(inner_x + 4.0, ry + 1.0, col_addr - 6.0, row_h - 4.0),
                UiRect::new(
                    inner_x + col_addr + 2.0,
                    ry + 1.0,
                    col_mask - 4.0,
                    row_h - 4.0,
                ),
                UiRect::new(
                    inner_x + col_addr + col_mask + 2.0,
                    ry + 1.0,
                    col_gw - 6.0,
                    row_h - 4.0,
                ),
            ];
            for (c, crect) in cols.iter().enumerate() {
                if crect.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
                    && ctx.input.pointer_just_pressed
                    && can_edit_addrs
                {
                    *focus = Some(FocusTarget::AddrCell {
                        ipv6,
                        row: r,
                        col: c as u8,
                    });
                }
            }
            let row = &mut tbl.addrs[r];
            if draw_cell_input(
                ctx,
                cols[0],
                if ipv6 { "2001:db8::1" } else { "192.168.1.10" },
                *focus
                    == Some(FocusTarget::AddrCell {
                        ipv6,
                        row: r,
                        col: 0,
                    }),
                !can_edit_addrs,
                &mut row.address,
            ) {
                tbl.addrs_dirty = true;
            }
            if draw_cell_input(
                ctx,
                cols[1],
                if ipv6 { "64" } else { "255.255.255.0" },
                *focus
                    == Some(FocusTarget::AddrCell {
                        ipv6,
                        row: r,
                        col: 1,
                    }),
                !can_edit_addrs,
                &mut row.mask,
            ) {
                tbl.addrs_dirty = true;
            }
            if draw_cell_input(
                ctx,
                cols[2],
                if ipv6 { "fe80::1" } else { "192.168.1.1" },
                *focus
                    == Some(FocusTarget::AddrCell {
                        ipv6,
                        row: r,
                        col: 2,
                    }),
                !can_edit_addrs,
                &mut row.gateway,
            ) {
                tbl.addrs_dirty = true;
            }
        }
    }

    if button(
        ctx.canvas,
        ctx.text,
        ctx.input,
        ctx.theme,
        UiRect::new(btn_x, y, btn_w, 28.0),
        "Añadir",
        busy || addrs_locked
            || addrs_disabled_by_method
            || addrs_len >= MAX_ADDR_ROWS
            || dropdown.is_some(),
    ) {
        let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
        let idx = tbl.addrs_len;
        tbl.addrs[idx] = AddrRow::default();
        tbl.addrs_len += 1;
        tbl.selected_addr = Some(idx);
        tbl.addrs_dirty = true;
        *focus = Some(FocusTarget::AddrCell {
            ipv6,
            row: idx,
            col: 0,
        });
    }
    if button(
        ctx.canvas,
        ctx.text,
        ctx.input,
        ctx.theme,
        UiRect::new(btn_x, y + 36.0, btn_w, 28.0),
        "Eliminar",
        busy || addrs_locked
            || addrs_disabled_by_method
            || selected_addr.is_none()
            || dropdown.is_some(),
    ) {
        if let Some(sel) = selected_addr {
            let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
            if sel < tbl.addrs_len {
                for i in sel..tbl.addrs_len.saturating_sub(1) {
                    tbl.addrs[i] = tbl.addrs[i + 1];
                }
                tbl.addrs_len -= 1;
                tbl.addrs[tbl.addrs_len] = AddrRow::default();
                tbl.selected_addr = if tbl.addrs_len == 0 {
                    None
                } else {
                    Some(sel.min(tbl.addrs_len - 1))
                };
                tbl.addrs_dirty = true;
            }
        }
    }

    y += table_h + 10.0;
    let dns_label = if is_auto {
        "Servidores DNS adicionales"
    } else {
        "Servidores DNS"
    };
    let rows: &[(&str, &str)] = if ipv6 {
        &[
            ("dns-data", dns_label),
            ("dns-search", "Dominios de búsqueda"),
            ("ip6-privacy", "Privacidad IPv6"),
            ("addr-gen-mode", "Modo de generación"),
        ]
    } else {
        &[
            ("dns-data", dns_label),
            ("dns-search", "Dominios de búsqueda"),
            ("dhcp-client-id", "ID de cliente DHCP"),
        ]
    };

    for (key, label) in rows {
        if let Some(field) = form.field_mut(section, key) {
            ctx.canvas.draw_text(
                ctx.text,
                label,
                UiRect::new(inner_x, y + 4.0, label_w, 22.0),
                ctx.theme.text_primary,
                ctx.theme.font_size - 1.0,
            );
            let r = UiRect::new(field_x, y, field_w, 28.0);
            if r.contains(ctx.input.pointer_pos.0, ctx.input.pointer_pos.1)
                && ctx.input.pointer_just_pressed
                && !field.locked
                && dropdown.is_none()
            {
                *focus = Some(FocusTarget::Field(field.spec));
            }
            draw_field_widget(ctx, r, field, *focus, dropdown, busy);
            y += 34.0;
        }
    }

    let bottom_y = (panel.y + panel.h - 36.0).max(y + 4.0);
    if let Some(field) = form.field_mut(section, "may-fail") {
        let mut required = field.value.as_str() == "false";
        let req_label = if ipv6 {
            "Requerir direccionamiento IPv6 para completar esta conexión"
        } else {
            "Requerir direccionamiento IPv4 para completar esta conexión"
        };
        let mut cb = CheckboxWidget::new(
            UiRect::new(inner_x, bottom_y + 2.0, (inner_w - 110.0).max(120.0), 24.0),
            req_label,
        );
        cb.disabled = busy || field.locked;
        if cb
            .show(ctx.canvas, ctx.text, ctx.input, ctx.theme, &mut required)
            .toggled
        {
            field.value = InlineStr::from_str_truncate(if required { "false" } else { "true" });
            field.dirty = true;
        }
    }
    if button(
        ctx.canvas,
        ctx.text,
        ctx.input,
        ctx.theme,
        UiRect::new(inner_x + inner_w - 100.0, bottom_y, 100.0, 28.0),
        "Rutas…",
        busy || dropdown.is_some(),
    ) {
        let tbl = if ipv6 { &mut form.ipv6 } else { &mut form.ipv4 };
        tbl.show_routes = true;
        *focus = None;
        *dropdown = None;
    }
}

impl XdgAppHandler for Editor {
    fn uses_window_material(&self) -> bool {
        false
    }

    fn set_waker(&mut self, waker: WakeHandle) {
        self.icon_cache.set_waker(waker.clone());
        let _ = self.wake.set(waker.clone());
        waker.wake();
    }

    fn motion_redraw(&self, old: (f32, f32), new: (f32, f32)) -> bool {
        self.scrollbar_drag.is_some()
            || self.dropdown.is_some()
            || self.hover_zone(old) != self.hover_zone(new)
    }

    fn poll_background(&mut self) -> bool {
        let mut changed = self.icon_cache.poll();
        if self.save_requested {
            self.save_requested = false;
            let mut edits = Vec::new();
            let mut validation_err: Option<String> = None;
            if let Some(form) = self.form.as_ref() {
                for (_, field) in form.fields.iter() {
                    if field.dirty {
                        edits.push((field.spec, field.value.as_str().to_owned()));
                    }
                }
                if let Err(err) = serialize_ip_table(&form.ipv4, "ipv4", &mut edits) {
                    validation_err = Some(err);
                } else if let Err(err) = serialize_ip_table(&form.ipv6, "ipv6", &mut edits) {
                    validation_err = Some(err);
                }
            }
            self.busy = false;
            if let Some(err) = validation_err {
                self.status = InlineStr::from_str_truncate(&err);
            } else {
                self.profiles_dirty = true;
                self.send(Request::Save(edits));
            }
            changed = true;
        }
        while let Ok(reply) = self.rx.try_recv() {
            changed = true;
            self.busy = false;
            match reply {
                Reply::List(profiles) => {
                    self.profiles = *profiles;
                    self.profiles_dirty = false;
                    self.status.clear();
                }
                Reply::Form(form) => {
                    self.form = Some(form);
                    self.section = 0;
                    self.scroll = 0;
                    self.focus = None;
                    self.dropdown = None;
                    self.status = InlineStr::from_str_truncate(
                        "Perfil cargado. Los cambios se aplican al guardar.",
                    );
                }
                Reply::Done => {
                    self.profiles_dirty = true;
                    self.status = InlineStr::from_str_truncate("Operación completada");
                    self.send(Request::List);
                }
                Reply::Error(error) => self.status = InlineStr::from_str_truncate(&error),
            }
        }
        changed
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let dropdown_was_open = self.dropdown.is_some();
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        self.last_size = (w, h);
        canvas.clear(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw(canvas, theme);

        if self.form.is_none() {
            canvas.draw_text(
                text,
                self.status.as_str(),
                UiRect::new(200.0, h - 42.0, (w - 340.0).max(1.0), 26.0),
                theme.text_secondary,
                theme.font_size - 1.0,
            );
            let list = UiRect::new(12.0, 12.0, (w - 148.0).max(160.0), (h - 76.0).max(80.0));
            RectWidget::bordered(list, theme.bg_panel, theme.border).draw(canvas, theme);
            let header = UiRect::new(list.x + 1.0, list.y + 1.0, list.w - 2.0, 28.0);
            canvas.fill_rect(header, theme.bg_window);
            let used_x = list.x + list.w * 0.66;
            canvas.draw_text(
                text,
                "Nombre",
                UiRect::new(list.x + 10.0, header.y + 5.0, list.w * 0.6, 20.0),
                theme.text_primary,
                theme.font_size,
            );
            canvas.draw_text(
                text,
                "Última utilización",
                UiRect::new(used_x + 8.0, header.y + 5.0, list.w * 0.34 - 12.0, 20.0),
                theme.text_primary,
                theme.font_size - 1.0,
            );
            canvas.fill_rect(
                UiRect::new(list.x, header.y + header.h, list.w, 1.0),
                theme.border,
            );
            canvas.fill_rect(UiRect::new(used_x, header.y, 1.0, header.h), theme.border);
            let mut rows = core_arena::ArenaVec::new_in(bump);
            let mut previous = "";
            for (index, (_, profile)) in self.profiles.iter().enumerate() {
                let group = kind_label(profile.kind.as_str());
                if group != previous {
                    rows.push((None, profile));
                    previous = group;
                }
                rows.push((Some(index), profile));
            }
            let visible = ((list.h - 30.0) / 26.0).max(1.0) as usize;
            if input.scroll_delta_y != 0.0
                && list.contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                self.scroll =
                    (self.scroll as i32 + input.scroll_delta_y.signum() as i32 * 3).max(0) as usize;
            }
            if input.key_up {
                self.selected = self.selected.saturating_sub(1);
            }
            if input.key_down {
                self.selected = (self.selected + 1).min(self.profiles.len().saturating_sub(1));
            }
            if input.key_up || input.key_down {
                if let Some(row) = rows
                    .iter()
                    .position(|(index, _)| *index == Some(self.selected))
                {
                    if row < self.scroll {
                        self.scroll = row;
                    } else if row >= self.scroll + visible {
                        self.scroll = row + 1 - visible;
                    }
                }
            }
            self.scroll = self.scroll.min(rows.len().saturating_sub(visible));
            let total_rows = rows.len();
            let mut double_clicked_path: Option<InlineStr<128>> = None;
            for (row_index, (index, profile)) in
                rows.iter().enumerate().skip(self.scroll).take(visible)
            {
                let r = UiRect::new(
                    list.x + 1.0,
                    list.y + 30.0 + (row_index - self.scroll) as f32 * 26.0,
                    list.w - 2.0,
                    26.0,
                );
                if let Some(index) = *index {
                    if index == self.selected {
                        canvas.fill_rect(r, theme.bg_active);
                    }
                    canvas.draw_text(
                        text,
                        profile.name.as_str(),
                        UiRect::new(r.x + 36.0, r.y + 5.0, used_x - r.x - 42.0, 20.0),
                        theme.text_primary,
                        theme.font_size,
                    );
                    canvas.draw_text(
                        text,
                        profile.last_used.as_str(),
                        UiRect::new(used_x + 8.0, r.y + 5.0, list.w * 0.34 - 16.0, 20.0),
                        theme.text_secondary,
                        theme.font_size - 1.0,
                    );
                    if r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        && input.pointer_just_released
                        && !self.busy
                        && self.dropdown.is_none()
                    {
                        let now = Instant::now();
                        let is_double = self.last_click.is_some_and(|(prev, t)| {
                            prev == index && now.duration_since(t) <= Duration::from_millis(400)
                        });
                        if is_double {
                            double_clicked_path = Some(profile.path);
                            self.last_click = None;
                        } else {
                            self.last_click = Some((index, now));
                        }
                        self.selected = index;
                        self.confirm_delete = false;
                    }
                } else {
                    self.icon_cache.draw_monochrome_icon(
                        canvas,
                        self.icons[kind_icon_index(profile.kind.as_str())].as_str(),
                        UiRect::new(r.x + 9.0, r.y + 5.0, 16.0, 16.0),
                        theme.text_secondary,
                    );
                    canvas.draw_text(
                        text,
                        kind_label(profile.kind.as_str()),
                        UiRect::new(r.x + 30.0, r.y + 5.0, r.w - 36.0, 20.0),
                        theme.text_primary,
                        theme.font_size,
                    );
                }
            }
            // Release rows before mutating self.scroll via scrollbar
            drop(rows);
            if total_rows > visible {
                let track = UiRect::new(list.x + list.w - 9.0, list.y + 31.0, 6.0, list.h - 33.0);
                handle_scrollbar(
                    canvas,
                    input,
                    theme,
                    track,
                    (total_rows, visible),
                    &mut self.scroll,
                    &mut self.scrollbar_drag,
                );
            } else {
                self.scrollbar_drag = None;
            }
            if let Some(path) = double_clicked_path {
                self.send(Request::Load(path));
                return true;
            }
            let selected = self
                .profiles
                .iter()
                .nth(self.selected)
                .map(|(_, profile)| profile.path);
            let side_x = w - 124.0;
            let blocked = self.busy || self.dropdown.is_some();
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(side_x, 12.0, 112.0, 30.0),
                "Añadir…",
                blocked,
            ) {
                self.send(Request::New(self.new_type));
            }
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(side_x, 50.0, 112.0, 30.0),
                "Editar…",
                blocked || selected.is_none(),
            ) || (input.key_enter && !blocked)
            {
                if let Some(path) = selected {
                    self.send(Request::Load(path));
                }
            }
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(side_x, 88.0, 112.0, 30.0),
                if self.confirm_delete {
                    "Confirmar"
                } else {
                    "Eliminar"
                },
                blocked || selected.is_none(),
            ) {
                if self.confirm_delete {
                    if let Some(path) = selected {
                        self.send(Request::Delete(path));
                    }
                    self.confirm_delete = false;
                } else {
                    self.confirm_delete = true;
                }
            }
            let type_rect = UiRect::new(12.0, h - 46.0, 180.0, 30.0);
            let mut options = core_arena::ArenaVec::with_capacity_in(TYPES.len(), bump);
            for (label, _) in TYPES {
                options.push(*label);
            }
            let mut open = self.dropdown.is_some_and(|(id, _)| id == usize::MAX);
            let mut dropdown = DropdownWidget::new(type_rect, &options);
            dropdown.disabled = self.busy;
            dropdown.show(canvas, text, input, theme, self.new_type, &mut open);
            dropdown.show_popup(canvas, text, input, theme, &mut self.new_type, &mut open);
            self.dropdown = if open {
                Some((usize::MAX, type_rect))
            } else {
                None
            };
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(w - 124.0, h - 46.0, 112.0, 30.0),
                "Cerrar",
                blocked,
            ) {
                return false;
            }
        } else {
            let form = self.form.as_mut().expect("form checked");

            // Top row: Connection name (matching nm-connection-editor.ui)
            canvas.draw_text(
                text,
                "Nombre de la conexión",
                UiRect::new(14.0, 16.0, 166.0, 22.0),
                theme.text_primary,
                theme.font_size,
            );
            if let Some(id_field) = form.field_mut("connection", "id") {
                let id_rect = UiRect::new(186.0, 12.0, (w - 198.0).max(120.0), 28.0);
                if id_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.pointer_just_pressed
                    && !id_field.locked
                    && self.dropdown.is_none()
                {
                    self.focus = Some(FocusTarget::Field(id_field.spec));
                }
                let mut ctx = DrawCtx {
                    canvas,
                    text,
                    input,
                    theme,
                    bump,
                };
                draw_field_widget(
                    &mut ctx,
                    id_rect,
                    id_field,
                    self.focus,
                    &mut self.dropdown,
                    self.busy,
                );
            }

            let mut sections = core_arena::ArenaVec::new_in(bump);
            for (_, field) in form.fields.iter() {
                let section = SPECS[field.spec].section;
                if !sections.contains(&section) {
                    sections.push(section);
                }
            }
            self.section = self.section.min(sections.len().saturating_sub(1));

            // Horizontal GtkNotebook-style tab bar
            let tab_y = 50.0;
            let tab_h = 30.0;
            let avail_w = (w - 24.0).max(120.0);
            let mut raw_widths = core_arena::ArenaVec::with_capacity_in(sections.len(), bump);
            let mut total_tab_w = 0.0f32;
            for section in &sections {
                let label = section_tab_label(section);
                let tw = ((label.chars().count() as f32) * ((theme.font_size - 1.0) * 0.56) + 20.0)
                    .clamp(58.0, 146.0);
                raw_widths.push(tw);
                total_tab_w += tw;
            }
            let scale = if total_tab_w > avail_w && total_tab_w > 0.0 {
                avail_w / total_tab_w
            } else {
                1.0
            };

            let panel = UiRect::new(12.0, tab_y + tab_h, avail_w, (h - 132.0).max(120.0));
            RectWidget::bordered(panel, theme.bg_panel, theme.border).draw(canvas, theme);

            let mut tx = 12.0;
            for (i, section) in sections.iter().enumerate() {
                let label = section_tab_label(section);
                let tw = raw_widths[i] * scale;
                let tr = UiRect::new(tx, tab_y, tw, tab_h);
                let active_tab = self.section == i;
                let hovered = tr.contains(input.pointer_pos.0, input.pointer_pos.1);
                if active_tab {
                    canvas.fill_rect(UiRect::new(tr.x, tr.y, tr.w, tr.h + 1.0), theme.bg_panel);
                    canvas.fill_rect(UiRect::new(tr.x, tr.y, tr.w, 1.0), theme.border);
                    canvas.fill_rect(UiRect::new(tr.x, tr.y, 1.0, tr.h), theme.border);
                    canvas.fill_rect(
                        UiRect::new(tr.x + tr.w - 1.0, tr.y, 1.0, tr.h),
                        theme.border,
                    );
                    canvas.fill_rect(UiRect::new(tr.x + 1.0, tr.y, tr.w - 2.0, 2.0), theme.accent);
                } else {
                    canvas.fill_rect(
                        tr,
                        if hovered {
                            theme.bg_hover
                        } else {
                            theme.bg_window
                        },
                    );
                    canvas.fill_rect(UiRect::new(tr.x, tr.y, tr.w, 1.0), theme.border);
                    canvas.fill_rect(UiRect::new(tr.x, tr.y, 1.0, tr.h), theme.border);
                    canvas.fill_rect(
                        UiRect::new(tr.x + tr.w - 1.0, tr.y, 1.0, tr.h),
                        theme.border,
                    );
                }
                canvas.draw_text_aligned(
                    text,
                    label,
                    UiRect::new(tr.x + 4.0, tr.y + 4.0, (tr.w - 8.0).max(1.0), tr.h - 6.0),
                    if active_tab {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    },
                    theme.font_size - 1.0,
                    theme.line_height,
                    TextAlign::Center,
                );
                if hovered && input.pointer_just_released && !self.busy && self.dropdown.is_none() {
                    self.section = i;
                    self.scroll = 0;
                    self.focus = None;
                }
                tx += tw;
            }

            let section = sections[self.section];
            if section == "ipv4" || section == "ipv6" {
                let mut ctx = DrawCtx {
                    canvas,
                    text,
                    input,
                    theme,
                    bump,
                };
                draw_ip_page(
                    &mut ctx,
                    panel,
                    form,
                    section == "ipv6",
                    &mut self.focus,
                    &mut self.dropdown,
                    self.busy,
                );
            } else {
                let count = form
                    .fields
                    .iter()
                    .filter(|(_, f)| {
                        let s = SPECS[f.spec];
                        s.section == section && !(s.section == "connection" && s.key == "id")
                    })
                    .count();
                let row_h = 36.0;
                let visible = ((panel.h - 20.0) / row_h).max(1.0) as usize;
                if input.scroll_delta_y != 0.0
                    && panel.contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    self.scroll =
                        (self.scroll as i32 + input.scroll_delta_y.signum() as i32).max(0) as usize;
                }
                self.scroll = self.scroll.min(count.saturating_sub(visible));
                if input.key_tab {
                    let mut ids = core_arena::ArenaVec::new_in(bump);
                    for (_, f) in form.fields.iter().filter(|(_, f)| {
                        let s = SPECS[f.spec];
                        s.section == section
                            && !(s.section == "connection" && s.key == "id")
                            && !f.locked
                    }) {
                        ids.push(f.spec);
                    }
                    if !ids.is_empty() {
                        let at = ids
                            .iter()
                            .position(|id| Some(FocusTarget::Field(*id)) == self.focus)
                            .unwrap_or(ids.len() - 1);
                        self.focus = Some(FocusTarget::Field(
                            ids[(at + if input.mod_shift { ids.len() - 1 } else { 1 }) % ids.len()],
                        ));
                    }
                }
                let inner_x = panel.x + 14.0;
                let label_w = 240.0;
                let field_x = inner_x + label_w + 10.0;
                let field_w = (panel.w - label_w - 46.0).max(140.0);
                for (index, (_, field)) in form
                    .fields
                    .iter_mut()
                    .filter(|(_, f)| {
                        let s = SPECS[f.spec];
                        s.section == section && !(s.section == "connection" && s.key == "id")
                    })
                    .enumerate()
                    .skip(self.scroll)
                    .take(visible)
                {
                    let spec = SPECS[field.spec];
                    let y = panel.y + 12.0 + (index - self.scroll) as f32 * row_h;
                    canvas.draw_text(
                        text,
                        spec.label,
                        UiRect::new(inner_x, y + 4.0, label_w, 24.0),
                        theme.text_primary,
                        theme.font_size - 1.0,
                    );
                    let r = UiRect::new(field_x, y, field_w, 28.0);
                    if r.contains(input.pointer_pos.0, input.pointer_pos.1)
                        && input.pointer_just_pressed
                        && !field.locked
                        && self.dropdown.is_none()
                    {
                        self.focus = Some(FocusTarget::Field(field.spec));
                    }
                    let mut ctx = DrawCtx {
                        canvas,
                        text,
                        input,
                        theme,
                        bump,
                    };
                    draw_field_widget(
                        &mut ctx,
                        r,
                        field,
                        self.focus,
                        &mut self.dropdown,
                        self.busy,
                    );
                }
                if count > visible {
                    let track =
                        UiRect::new(panel.x + panel.w - 9.0, panel.y + 8.0, 6.0, panel.h - 16.0);
                    handle_scrollbar(
                        canvas,
                        input,
                        theme,
                        track,
                        (count, visible),
                        &mut self.scroll,
                        &mut self.scrollbar_drag,
                    );
                } else {
                    self.scrollbar_drag = None;
                }
            }

            if let Some((id, rect)) = self.dropdown {
                if let Some((_, field)) = form.fields.iter_mut().find(|(_, f)| f.spec == id) {
                    let options = choices(SPECS[id]);
                    let mut labels =
                        core_arena::ArenaVec::with_capacity_in(options.len() + 1, bump);
                    for (_, label) in options {
                        labels.push(*label);
                    }
                    let selected = options.iter().position(|(v, _)| *v == field.value.as_str());
                    if selected.is_none() {
                        labels.push(if field.value.is_empty() {
                            "Predeterminado"
                        } else {
                            CycleArena::alloc_str(bump, field.value.as_str())
                        });
                    }
                    let mut selected = selected.unwrap_or(options.len());
                    let mut open = true;
                    let response = DropdownWidget::new(rect, &labels).show_popup(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut selected,
                        &mut open,
                    );
                    if response.changed && selected < options.len() {
                        field.value = InlineStr::from_str_truncate(options[selected].0);
                        field.dirty = true;
                    }
                    if !open {
                        self.dropdown = None;
                    }
                }
            }

            // Footer: bounded status text + Cancelar/Descartar + Guardar
            canvas.draw_text(
                text,
                self.status.as_str(),
                UiRect::new(14.0, h - 40.0, (w - 260.0).max(1.0), 26.0),
                theme.text_secondary,
                theme.font_size - 1.0,
            );
            let dirty = form.dirty();
            let new_profile = form.path.is_empty();
            let _ = form;
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(w - 234.0, h - 40.0, 104.0, 28.0),
                if dirty { "Descartar" } else { "Cancelar" },
                self.busy,
            ) {
                self.return_to_list();
            }
            if button(
                canvas,
                text,
                input,
                theme,
                UiRect::new(w - 120.0, h - 40.0, 108.0, 28.0),
                "Guardar",
                self.busy || (!dirty && !new_profile),
            ) {
                self.save_requested = true;
                self.busy = true;
                if let Some(wake) = self.wake.get() {
                    wake.wake();
                }
            }
        }

        if input.key_escape && !self.busy && !dropdown_was_open {
            if self.form.as_ref().is_some_and(|form| form.dirty()) {
                self.status = InlineStr::from_str_truncate(
                    "Hay cambios sin guardar. Usá Guardar o Descartar.",
                );
            } else if self.form.is_some() {
                self.return_to_list();
            } else {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(section: &str, key: &str) -> usize {
        SPECS
            .iter()
            .position(|s| s.section == section && s.key == key)
            .unwrap()
    }

    #[test]
    fn editing_ip_preserves_unknown_settings_and_only_replaces_edited_aliases() {
        let mut settings = new_settings("802-3-ethernet").unwrap();
        settings
            .entry("vendor-extension".into())
            .or_default()
            .insert("opaque".into(), 77u32.into());
        let ipv4 = settings.get_mut("ipv4").unwrap();
        ipv4.insert(
            "dns".into(),
            owned(Value::from(vec![0x01010101u32])).unwrap(),
        );
        ipv4.insert(
            "route-data".into(),
            encode(
                SPECS[spec("ipv4", "route-data")],
                "10.0.0.0/8,192.168.1.1,30",
            )
            .unwrap(),
        );
        patch(
            &mut settings,
            spec("ipv4", "address-data"),
            "192.168.1.2/24; 10.0.0.2/8",
        )
        .unwrap();
        assert_eq!(
            settings["vendor-extension"]["opaque"]
                .downcast_ref::<u32>()
                .unwrap(),
            77
        );
        assert!(settings["ipv4"].contains_key("dns"));
        let address = &settings["ipv4"]["address-data"];
        assert_eq!(
            decode(SPECS[spec("ipv4", "address-data")], address).unwrap(),
            "192.168.1.2/24; 10.0.0.2/8"
        );
        assert_eq!(
            decode(
                SPECS[spec("ipv4", "route-data")],
                &settings["ipv4"]["route-data"]
            )
            .unwrap(),
            "10.0.0.0/8,192.168.1.1,30"
        );
        patch(&mut settings, spec("ipv4", "dns-data"), "9.9.9.9, 1.1.1.1").unwrap();
        assert!(!settings["ipv4"].contains_key("dns"));
        assert_eq!(
            decode(
                SPECS[spec("ipv4", "dns-data")],
                &settings["ipv4"]["dns-data"]
            )
            .unwrap(),
            "9.9.9.9; 1.1.1.1"
        );
    }

    #[test]
    fn ipv4_netmask_and_prefix_parsing() {
        assert_eq!(parse_ipv4_mask_or_prefix("24").unwrap(), 24);
        assert_eq!(parse_ipv4_mask_or_prefix("255.255.255.0").unwrap(), 24);
        assert_eq!(parse_ipv4_mask_or_prefix("255.255.0.0").unwrap(), 16);
        assert_eq!(parse_ipv4_mask_or_prefix("0.0.0.0").unwrap(), 0);
        assert!(parse_ipv4_mask_or_prefix("255.0.255.0").is_err());
        assert!(parse_ipv4_mask_or_prefix("33").is_err());
    }

    #[test]
    fn ip_table_round_trip_edits_address_gateway_and_route() {
        let mut settings = new_settings("802-3-ethernet").unwrap();
        settings
            .entry("vendor-extension".into())
            .or_default()
            .insert("opaque".into(), 99u32.into());
        let mut form = make_form("/profile/1", &settings);
        form.ipv4.addrs[0] = AddrRow {
            address: InlineStr::from_str_truncate("192.168.50.10"),
            mask: InlineStr::from_str_truncate("255.255.255.0"),
            gateway: InlineStr::from_str_truncate("192.168.50.1"),
        };
        form.ipv4.addrs_len = 1;
        form.ipv4.addrs_dirty = true;
        form.ipv4.routes[0] = RouteRow {
            dest: InlineStr::from_str_truncate("10.10.0.0"),
            mask: InlineStr::from_str_truncate("255.255.0.0"),
            next_hop: InlineStr::from_str_truncate("192.168.50.254"),
            metric: InlineStr::from_str_truncate("100"),
        };
        form.ipv4.routes_len = 1;
        form.ipv4.routes_dirty = true;

        let mut edits = Vec::new();
        serialize_ip_table(&form.ipv4, "ipv4", &mut edits).unwrap();
        for (idx, val) in edits {
            patch(&mut settings, idx, &val).unwrap();
        }
        assert_eq!(
            decode(
                SPECS[spec("ipv4", "address-data")],
                &settings["ipv4"]["address-data"]
            )
            .unwrap(),
            "192.168.50.10/24"
        );
        assert_eq!(
            decode(SPECS[spec("ipv4", "gateway")], &settings["ipv4"]["gateway"]).unwrap(),
            "192.168.50.1"
        );
        assert_eq!(
            decode(
                SPECS[spec("ipv4", "route-data")],
                &settings["ipv4"]["route-data"]
            )
            .unwrap(),
            "10.10.0.0/16,192.168.50.254,100"
        );
        assert_eq!(
            settings["vendor-extension"]["opaque"]
                .downcast_ref::<u32>()
                .unwrap(),
            99
        );
    }

    #[test]
    fn invalid_addresses_fail_without_changing_existing_value() {
        let mut settings = new_settings("802-3-ethernet").unwrap();
        let index = spec("ipv4", "address-data");
        patch(&mut settings, index, "10.0.0.2/24").unwrap();
        for invalid in ["10.0.0.2/33", "::1/64", "10.0.0.2", "garbage/24"] {
            assert!(patch(&mut settings, index, invalid).is_err());
            assert_eq!(
                decode(SPECS[index], &settings["ipv4"]["address-data"]).unwrap(),
                "10.0.0.2/24"
            );
        }
        assert!(patch(
            &mut settings,
            spec("ipv6", "route-data"),
            "::/0,192.168.1.1,1"
        )
        .is_err());
    }

    #[test]
    fn unsupported_or_oversized_values_are_locked_and_retained() {
        let mut settings = new_settings("802-11-wireless").unwrap();
        settings
            .get_mut("802-11-wireless")
            .unwrap()
            .insert("ssid".into(), owned(Value::from(vec![255u8, 254])).unwrap());
        let form = make_form("/profile/1", &settings);
        assert!(
            form.fields
                .iter()
                .find(|(_, f)| f.spec == spec("802-11-wireless", "ssid"))
                .unwrap()
                .1
                .locked
        );
        let copied = copy_settings(&settings).unwrap();
        assert_eq!(
            Vec::<u8>::try_from(copied["802-11-wireless"]["ssid"].try_clone().unwrap()).unwrap(),
            vec![255u8, 254]
        );
        assert!(SPECS.len() <= CAPACITY);
    }

    #[test]
    fn native_editor_has_zero_arena_growth_after_warmup() {
        let (tx, _requests) = mpsc::sync_channel(1);
        let (_updates, rx) = mpsc::sync_channel(1);
        let mut settings = new_settings("802-11-wireless").unwrap();
        patch(
            &mut settings,
            spec("ipv4", "address-data"),
            "192.168.1.2/24",
        )
        .unwrap();
        patch(
            &mut settings,
            spec("ipv4", "route-data"),
            "10.0.0.0/8,192.168.1.1,20",
        )
        .unwrap();
        let mut app = Editor {
            profiles: FixedSlotArena::new(),
            profiles_dirty: false,
            form: Some(Box::new(make_form("/profile/1", &settings))),
            section: 0,
            scroll: 0,
            scrollbar_drag: None,
            last_size: (700.0, 500.0),
            focus: None,
            new_type: 0,
            selected: 0,
            last_click: None,
            status: InlineStr::new(),
            confirm_delete: false,
            tx,
            rx,
            wake: Arc::new(OnceLock::new()),
            busy: false,
            save_requested: false,
            dropdown: None,
            icon_cache: IconCache::new_persistent_background("hicolor"),
            icons: resolve_editor_icons(),
        };
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(700, 500).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        for section in 0..8 {
            app.section = section;
            assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        if let Some(form) = app.form.as_mut() {
            form.ipv4.show_routes = true;
            form.ipv6.show_routes = true;
        }
        for section in 0..8 {
            app.section = section;
            assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        let baseline = arena.allocated_bytes();
        for i in 0..100 {
            app.section = i % 8;
            assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }

    #[test]
    fn wireguard_peers_round_trip_and_validation() {
        let mut settings = new_settings("wireguard").unwrap();
        let index = spec("wireguard", "peers");
        patch(
            &mut settings,
            index,
            "pubkey1=,vpn.example.com:51820,10.0.0.0/24|192.168.10.0/24,25",
        )
        .unwrap();
        assert_eq!(
            decode(SPECS[index], &settings["wireguard"]["peers"]).unwrap(),
            "pubkey1=,vpn.example.com:51820,10.0.0.0/24|192.168.10.0/24,25"
        );
        assert!(patch(&mut settings, index, ",vpn.example.com:51820,0.0.0.0/0,25").is_err());
        assert!(patch(
            &mut settings,
            index,
            "pubkey2=,vpn.example.com:51820,0.0.0.0/0,abc"
        )
        .is_err());
        assert_eq!(
            decode(SPECS[index], &settings["wireguard"]["peers"]).unwrap(),
            "pubkey1=,vpn.example.com:51820,10.0.0.0/24|192.168.10.0/24,25"
        );
    }
}
