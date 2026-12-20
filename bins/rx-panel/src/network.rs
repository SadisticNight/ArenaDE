#![forbid(unsafe_code)]

use core_arena::InlineStr;
use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Row {
    pub name: InlineStr<64>,
    pub address: InlineStr<48>,
    pub(super) wired: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub rows: [Row; 16],
    pub len: usize,
}

impl Snapshot {
    pub fn selected(&self, name: &str) -> Option<&Row> {
        let rows = &self.rows[..self.len];
        if !name.is_empty() {
            return rows.iter().find(|row| row.name.as_str() == name);
        }
        rows.iter().find(|row| row.wired).or_else(|| rows.first())
    }

    pub fn read(conn: &Connection) -> Self {
        let mut result = Self::default();
        let Ok(manager) = Proxy::new(
            conn,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
        ) else {
            return result;
        };
        let Ok(devices) = manager.call::<_, _, Vec<OwnedObjectPath>>("GetDevices", &()) else {
            return result;
        };
        for path in devices {
            if result.len == result.rows.len() {
                break;
            }
            let Ok(device) = Proxy::new(
                conn,
                "org.freedesktop.NetworkManager",
                path.as_str(),
                "org.freedesktop.NetworkManager.Device",
            ) else {
                continue;
            };
            let kind = device.get_property::<u32>("DeviceType").unwrap_or(0);
            if kind == 32 {
                continue;
            } // Loopback.
            let Ok(name) = device.get_property::<String>("Interface") else {
                continue;
            };
            let Ok(ip_path) = device.get_property::<OwnedObjectPath>("Ip4Config") else {
                continue;
            };
            if ip_path.as_str() == "/" {
                continue;
            }
            let Ok(ip) = Proxy::new(
                conn,
                "org.freedesktop.NetworkManager",
                ip_path.as_str(),
                "org.freedesktop.NetworkManager.IP4Config",
            ) else {
                continue;
            };
            let Ok(addresses) = ip.get_property::<Vec<HashMap<String, OwnedValue>>>("AddressData")
            else {
                continue;
            };
            let Some(address) = addresses.iter().find_map(|entry| {
                entry
                    .get("address")
                    .and_then(|v| v.downcast_ref::<&str>().ok())
            }) else {
                continue;
            };
            result.rows[result.len] = Row {
                name: InlineStr::from_str_truncate(&name),
                address: InlineStr::from_str_truncate(address),
                wired: kind == 1,
            };
            result.len += 1;
        }
        result.rows[..result.len].sort_unstable_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
        result
    }
}

fn selection_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("arenade/panel-network")
}

pub(super) fn load_selection() -> InlineStr<64> {
    std::fs::read_to_string(selection_path())
        .map(|s| InlineStr::from_str_truncate(s.trim()))
        .unwrap_or_default()
}

pub(super) fn save_selection(name: InlineStr<64>) {
    std::thread::spawn(move || {
        let path = selection_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, name.as_str());
    });
}

pub(super) fn copy_text(address: InlineStr<128>, mode: DisplayMode) {
    if address.is_empty() || mode == DisplayMode::Cpu {
        return;
    }
    std::thread::spawn(move || {
        use std::io::Write;
        let copied = match std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                let written = child
                    .stdin
                    .take()
                    .is_some_and(|mut stdin| stdin.write_all(address.as_str().as_bytes()).is_ok());
                let succeeded = child.wait().is_ok_and(|status| status.success());
                written && succeeded
            }
            Err(_) => false,
        };
        let title = match (mode, copied) {
            (DisplayMode::Ip, true) => "IP copiada",
            (DisplayMode::Target, true) => "Target copiada",
            _ => "No se pudo copiar al portapapeles",
        };
        let Ok(conn) = zbus::blocking::connection::Builder::session().and_then(|builder| {
            builder
                .method_timeout(std::time::Duration::from_secs(1))
                .build()
        }) else {
            return;
        };
        let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        ) else {
            return;
        };
        let actions: [&str; 0] = [];
        let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
        let icon = if copied { "edit-copy" } else { "dialog-error" };
        let _ = proxy.call::<_, _, u32>(
            "Notify",
            &(
                "rx-panel",
                0u32,
                icon,
                title,
                "",
                &actions[..],
                hints,
                2500i32,
            ),
        );
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DisplayMode {
    #[default]
    Cpu,
    Ip,
    Target,
}

pub(super) fn load_widgets() -> u8 {
    std::fs::read_to_string(selection_path().with_file_name("panel-widgets"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u8>().ok())
        .map(|mask| mask & 7)
        .unwrap_or(7)
}

pub(super) fn save_widgets(mask: u8) {
    std::thread::spawn(move || {
        let _ = write_setting("panel-widgets", &(mask & 7).to_string());
    });
}

pub(super) fn load_mode() -> DisplayMode {
    match std::fs::read_to_string(selection_path().with_file_name("panel-display"))
        .unwrap_or_default()
        .trim()
    {
        "ip" => DisplayMode::Ip,
        "target" => DisplayMode::Target,
        _ => DisplayMode::Cpu,
    }
}

pub(super) fn save_mode(mode: DisplayMode) {
    std::thread::spawn(move || {
        let value = match mode {
            DisplayMode::Cpu => "cpu",
            DisplayMode::Ip => "ip",
            DisplayMode::Target => "target",
        };
        let _ = write_setting("panel-display", value);
    });
}

/// Compact content-based width using a conservative monospace advance.
/// Four pixels of padding, a 16 px icon and a 6 px icon/text gap.
pub(super) fn indicator_width(value: &str, font_size: f32) -> f32 {
    30.0 + (value.chars().count() as f32 * font_size * 0.62)
        .ceil()
        .min(240.0)
}

/// Themed network indicators with a geometric fallback.
pub(super) fn draw_indicator_icon(
    icons: &mut core_ui::IconCache,
    canvas: &mut core_ui::SurfaceCanvas,
    mode: DisplayMode,
    rect: core_ui::UiRect,
) {
    use core_ui::{ColorRgba, UiRect};
    let name = match mode {
        DisplayMode::Cpu => return,
        DisplayMode::Ip => "arenade-ip-address",
        DisplayMode::Target => "arenade-target",
    };
    if icons.draw_icon(canvas, name, rect, ColorRgba::rgb(255, 255, 255)) {
        return;
    }
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let radius = rect.w.min(rect.h) * 0.45;
    match mode {
        DisplayMode::Cpu => {}
        DisplayMode::Ip => {
            let blue = ColorRgba::rgb(72, 177, 235);
            canvas.stroke_circle(cx, cy, radius, 1.3, blue);
            canvas.stroke_rounded_rect(
                UiRect::new(cx - radius * 0.4, cy - radius, radius * 0.8, radius * 2.0),
                radius * 0.4,
                1.0,
                blue,
            );
            canvas.draw_line(cx - radius, cy, cx + radius, cy, 1.0, blue);
            for offset in [-0.45, 0.45] {
                canvas.draw_line(
                    cx - radius * 0.86,
                    cy + radius * offset,
                    cx + radius * 0.86,
                    cy + radius * offset,
                    1.0,
                    blue,
                );
            }
        }
        DisplayMode::Target => {
            let red = ColorRgba::rgb(231, 67, 76);
            let white = ColorRgba::rgb(247, 244, 238);
            canvas.fill_circle(cx, cy, radius, red);
            canvas.fill_circle(cx, cy, radius * 0.74, white);
            canvas.fill_circle(cx, cy, radius * 0.48, red);
            canvas.fill_circle(cx, cy, radius * 0.22, white);
            let arrow = ColorRgba::rgb(237, 183, 72);
            canvas.draw_line(cx, cy, cx + radius, cy - radius, 1.6, arrow);
            canvas.draw_line(
                cx + radius,
                cy - radius,
                cx + radius * 0.45,
                cy - radius,
                1.5,
                arrow,
            );
            canvas.draw_line(
                cx + radius,
                cy - radius,
                cx + radius,
                cy - radius * 0.45,
                1.5,
                arrow,
            );
        }
    }
}

pub(super) fn load_target() -> InlineStr<128> {
    std::fs::read_to_string(selection_path().with_file_name("panel-target"))
        .map(|s| InlineStr::from_str_truncate(s.trim()))
        .unwrap_or_default()
}

fn write_setting(name: &str, value: &str) -> std::io::Result<()> {
    let path = selection_path().with_file_name(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, value)?;
    std::fs::rename(temporary, path)
}

pub(super) fn write_target(value: &str) -> std::io::Result<()> {
    if value.len() > 128 || value.chars().any(char::is_control) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "usa como máximo 128 bytes y una sola línea",
        ));
    }
    write_setting("panel-target", value.trim())
}

pub(super) fn save_target(value: InlineStr<128>) {
    std::thread::spawn(move || {
        let _ = write_target(value.as_str());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wired_default_and_explicit_selection() {
        let mut s = Snapshot {
            len: 2,
            ..Snapshot::default()
        };
        s.rows[0] = Row {
            name: InlineStr::from_str_truncate("wlan0"),
            address: InlineStr::from_str_truncate("192.168.1.2"),
            wired: false,
        };
        s.rows[1] = Row {
            name: InlineStr::from_str_truncate("eth0"),
            address: InlineStr::from_str_truncate("10.0.0.2"),
            wired: true,
        };
        assert_eq!(s.selected("").unwrap().name.as_str(), "eth0");
        assert_eq!(s.selected("wlan0").unwrap().address.as_str(), "192.168.1.2");
        assert!(s.selected("tun0").is_none());
        s.len = 1;
        assert_eq!(s.selected("").unwrap().name.as_str(), "wlan0");
        s.len = 0;
        assert!(s.selected("").is_none());
    }
}
