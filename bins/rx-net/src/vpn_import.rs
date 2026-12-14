#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WgConfig {
    pub name: String,
    pub private_key: String,
    pub addresses: Vec<String>,
    pub dns: Vec<String>,
    pub mtu: Option<u32>,
    pub listen_port: Option<u32>,
    pub peer_public_key: String,
    pub peer_preshared_key: String,
    pub peer_endpoint: String,
    pub peer_allowed_ips: Vec<String>,
    pub peer_keepalive: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OvpnConfig {
    pub name: String,
    pub remote: String,
    pub port: String,
    pub proto_tcp: bool,
    pub dev_type: String,
    pub cipher: String,
    pub auth: String,
    pub auth_user_pass: bool,
    pub ca_path: String,
    pub cert_path: String,
    pub key_path: String,
    pub tls_auth_path: String,
    pub tls_crypt_path: String,
}

pub fn parse_wireguard_conf(name: &str, content: &str) -> Result<WgConfig, String> {
    let mut cfg = WgConfig {
        name: name.to_string(),
        private_key: String::new(),
        addresses: Vec::new(),
        dns: Vec::new(),
        mtu: None,
        listen_port: None,
        peer_public_key: String::new(),
        peer_preshared_key: String::new(),
        peer_endpoint: String::new(),
        peer_allowed_ips: Vec::new(),
        peer_keepalive: None,
    };

    let mut section = "";
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match (section.to_ascii_lowercase().as_str(), key.as_str()) {
            ("interface", "privatekey") => cfg.private_key = val.to_string(),
            ("interface", "address") => {
                for part in val.split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        cfg.addresses.push(p.to_string());
                    }
                }
            }
            ("interface", "dns") => {
                for part in val.split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        cfg.dns.push(p.to_string());
                    }
                }
            }
            ("interface", "mtu") => cfg.mtu = val.parse::<u32>().ok(),
            ("interface", "listenport") => cfg.listen_port = val.parse::<u32>().ok(),
            ("peer", "publickey") => cfg.peer_public_key = val.to_string(),
            ("peer", "presharedkey") => cfg.peer_preshared_key = val.to_string(),
            ("peer", "endpoint") => cfg.peer_endpoint = val.to_string(),
            ("peer", "allowedips") => {
                for part in val.split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        cfg.peer_allowed_ips.push(p.to_string());
                    }
                }
            }
            ("peer", "persistentkeepalive") => cfg.peer_keepalive = val.parse::<u32>().ok(),
            _ => {}
        }
    }

    if cfg.private_key.is_empty() || cfg.peer_public_key.is_empty() {
        return Err("Archivo WireGuard inválido: falta PrivateKey o PublicKey".into());
    }
    Ok(cfg)
}

pub fn parse_ovpn_conf(name: &str, content: &str, cert_dir: &Path) -> Result<OvpnConfig, String> {
    let mut cfg = OvpnConfig {
        name: name.to_string(),
        remote: String::new(),
        port: "1194".to_string(),
        proto_tcp: false,
        dev_type: "tun".to_string(),
        cipher: String::new(),
        auth: String::new(),
        auth_user_pass: false,
        ca_path: String::new(),
        cert_path: String::new(),
        key_path: String::new(),
        tls_auth_path: String::new(),
        tls_crypt_path: String::new(),
    };

    let mut current_tag: Option<&str> = None;
    let mut tag_buf = String::new();

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if let Some(tag) = current_tag {
            let close = format!("</{tag}>");
            if trimmed == close {
                let _ = fs::create_dir_all(cert_dir);
                let out_path = cert_dir.join(format!("{name}-{tag}.pem"));
                if fs::write(&out_path, &tag_buf).is_ok() {
                    let p_str = out_path.to_string_lossy().into_owned();
                    match tag {
                        "ca" => cfg.ca_path = p_str,
                        "cert" => cfg.cert_path = p_str,
                        "key" => cfg.key_path = p_str,
                        "tls-auth" => cfg.tls_auth_path = p_str,
                        "tls-crypt" => cfg.tls_crypt_path = p_str,
                        _ => {}
                    }
                }
                tag_buf.clear();
                current_tag = None;
            } else {
                tag_buf.push_str(raw_line);
                tag_buf.push('\n');
            }
            continue;
        }

        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        match trimmed {
            "<ca>" => current_tag = Some("ca"),
            "<cert>" => current_tag = Some("cert"),
            "<key>" => current_tag = Some("key"),
            "<tls-auth>" => current_tag = Some("tls-auth"),
            "<tls-crypt>" => current_tag = Some("tls-crypt"),
            _ => {
                let parts: Vec<&str> = trimmed.split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                match parts[0] {
                    "remote" if parts.len() >= 2 => {
                        cfg.remote = parts[1].to_string();
                        if parts.len() >= 3 {
                            cfg.port = parts[2].to_string();
                        }
                    }
                    "port" if parts.len() >= 2 => cfg.port = parts[1].to_string(),
                    "proto" if parts.len() >= 2 => {
                        cfg.proto_tcp = parts[1].to_ascii_lowercase().starts_with("tcp");
                    }
                    "dev" if parts.len() >= 2 => {
                        if parts[1].starts_with("tap") {
                            cfg.dev_type = "tap".to_string();
                        } else {
                            cfg.dev_type = "tun".to_string();
                        }
                    }
                    "cipher" | "data-ciphers" if parts.len() >= 2 => {
                        cfg.cipher = parts[1].split(':').next().unwrap_or("").to_string();
                    }
                    "auth" if parts.len() >= 2 => cfg.auth = parts[1].to_string(),
                    "auth-user-pass" => cfg.auth_user_pass = true,
                    "ca" if parts.len() >= 2 => cfg.ca_path = parts[1].to_string(),
                    "cert" if parts.len() >= 2 => cfg.cert_path = parts[1].to_string(),
                    "key" if parts.len() >= 2 => cfg.key_path = parts[1].to_string(),
                    _ => {}
                }
            }
        }
    }

    if cfg.remote.is_empty() {
        return Err("Archivo OpenVPN inválido: falta directiva 'remote'".into());
    }
    Ok(cfg)
}

pub fn import_vpn_file(conn: &Connection, file_path: &str) -> Result<String, String> {
    let path = Path::new(file_path.trim());
    let content = fs::read_to_string(path).map_err(|e| format!("No se pudo leer archivo: {e}"))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("imported-vpn");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let settings_proxy = Proxy::new(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager/Settings",
        "org.freedesktop.NetworkManager.Settings",
    )
    .map_err(|e| format!("D-Bus Settings error: {e}"))?;

    if ext == "conf" || content.contains("[Interface]") {
        let wg = parse_wireguard_conf(stem, &content)?;
        let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
        conn_sec.insert("id", Value::from(wg.name.as_str()));
        conn_sec.insert("type", Value::from("wireguard"));
        conn_sec.insert("interface-name", Value::from(wg.name.as_str()));
        conn_sec.insert("autoconnect", Value::from(false));

        let mut wg_sec: HashMap<&str, Value<'_>> = HashMap::new();
        wg_sec.insert("private-key", Value::from(wg.private_key.as_str()));
        if let Some(lp) = wg.listen_port {
            wg_sec.insert("listen-port", Value::from(lp));
        }
        if let Some(mtu) = wg.mtu {
            wg_sec.insert("mtu", Value::from(mtu));
        }

        let mut peer_map: HashMap<&str, Value<'_>> = HashMap::new();
        peer_map.insert("public-key", Value::from(wg.peer_public_key.as_str()));
        if !wg.peer_preshared_key.is_empty() {
            peer_map.insert("preshared-key", Value::from(wg.peer_preshared_key.as_str()));
        }
        if !wg.peer_endpoint.is_empty() {
            peer_map.insert("endpoint", Value::from(wg.peer_endpoint.as_str()));
        }
        if !wg.peer_allowed_ips.is_empty() {
            let ips: Vec<&str> = wg.peer_allowed_ips.iter().map(String::as_str).collect();
            peer_map.insert("allowed-ips", Value::from(ips));
        }
        if let Some(ka) = wg.peer_keepalive {
            peer_map.insert("persistent-keepalive", Value::from(ka));
        }
        wg_sec.insert("peers", Value::from(vec![peer_map]));

        let mut ip4_sec: HashMap<&str, Value<'_>> = HashMap::new();
        let mut ip4_addrs: Vec<HashMap<&str, Value<'_>>> = Vec::new();
        for addr in &wg.addresses {
            if let Some((ip_s, pref_s)) = addr.split_once('/') {
                if ip_s.trim().parse::<Ipv4Addr>().is_ok() {
                    let prefix = pref_s.trim().parse::<u32>().unwrap_or(32);
                    let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                    m.insert("address", Value::from(ip_s.trim()));
                    m.insert("prefix", Value::from(prefix));
                    ip4_addrs.push(m);
                }
            }
        }
        if !ip4_addrs.is_empty() {
            ip4_sec.insert("method", Value::from("manual"));
            ip4_sec.insert("address-data", Value::from(ip4_addrs));
        } else {
            ip4_sec.insert("method", Value::from("auto"));
        }
        let dns_u32: Vec<u32> = wg
            .dns
            .iter()
            .filter_map(|d| d.parse::<Ipv4Addr>().ok())
            .map(|ip| u32::from_ne_bytes(ip.octets()))
            .collect();
        if !dns_u32.is_empty() {
            ip4_sec.insert("dns", Value::from(dns_u32));
        }

        let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
        settings.insert("connection", conn_sec);
        settings.insert("wireguard", wg_sec);
        settings.insert("ipv4", ip4_sec);

        let _: OwnedObjectPath = settings_proxy
            .call("AddConnection", &(settings,))
            .map_err(|e| format!("NetworkManager rechazó WireGuard: {e}"))?;
        Ok(format!("WireGuard '{}' importado", wg.name))
    } else {
        let cert_dir = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
            .join(".local/share/arenade/vpn-certs");
        let ovpn = parse_ovpn_conf(stem, &content, &cert_dir)?;

        let mut conn_sec: HashMap<&str, Value<'_>> = HashMap::new();
        conn_sec.insert("id", Value::from(ovpn.name.as_str()));
        conn_sec.insert("type", Value::from("vpn"));
        conn_sec.insert("autoconnect", Value::from(false));

        let mut data: HashMap<&str, &str> = HashMap::new();
        data.insert("remote", ovpn.remote.as_str());
        data.insert("port", ovpn.port.as_str());
        data.insert("proto-tcp", if ovpn.proto_tcp { "yes" } else { "no" });
        data.insert("dev-type", ovpn.dev_type.as_str());
        if !ovpn.cipher.is_empty() {
            data.insert("cipher", ovpn.cipher.as_str());
        }
        if !ovpn.auth.is_empty() {
            data.insert("auth", ovpn.auth.as_str());
        }
        if !ovpn.ca_path.is_empty() {
            data.insert("ca", ovpn.ca_path.as_str());
        }
        if !ovpn.cert_path.is_empty() {
            data.insert("cert", ovpn.cert_path.as_str());
        }
        if !ovpn.key_path.is_empty() {
            data.insert("key", ovpn.key_path.as_str());
        }
        if !ovpn.tls_auth_path.is_empty() {
            data.insert("ta", ovpn.tls_auth_path.as_str());
        }
        if !ovpn.tls_crypt_path.is_empty() {
            data.insert("tls-crypt", ovpn.tls_crypt_path.as_str());
        }
        data.insert(
            "connection-type",
            if ovpn.auth_user_pass && ovpn.cert_path.is_empty() {
                "password"
            } else if ovpn.auth_user_pass {
                "password-tls"
            } else {
                "tls"
            },
        );

        let mut vpn_sec: HashMap<&str, Value<'_>> = HashMap::new();
        vpn_sec.insert(
            "service-type",
            Value::from("org.freedesktop.NetworkManager.openvpn"),
        );
        vpn_sec.insert("data", Value::from(data));

        let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
        settings.insert("connection", conn_sec);
        settings.insert("vpn", vpn_sec);

        let _: OwnedObjectPath = settings_proxy
            .call("AddConnection", &(settings,))
            .map_err(|e| format!("NetworkManager rechazó OpenVPN: {e}"))?;
        Ok(format!("OpenVPN '{}' importado", ovpn.name))
    }
}
