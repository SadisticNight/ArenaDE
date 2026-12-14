//! UDisks2 D-Bus device discovery and mount/unmount helpers for `rx-fm`.

use std::process::{Command, Stdio};

use core_arena::{FixedSlotArena, InlineStr};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

#[derive(Copy, Clone, Debug)]
pub struct UDisksDevice {
    pub object_path: InlineStr<128>,
    pub device_path: InlineStr<64>,
    pub label: InlineStr<48>,
    pub mount_point: InlineStr<128>,
    pub size_bytes: u64,
    pub mounted: bool,
}

fn cstr_bytes_to_str(raw: &[u8]) -> &str {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    std::str::from_utf8(&raw[..end]).unwrap_or("")
}

pub fn query_udisks2_devices(out: &mut FixedSlotArena<UDisksDevice, 16>) {
    out.clear();
    let Ok(conn) = Connection::system() else {
        return;
    };
    let Ok(mgr) = Proxy::new(
        &conn,
        "org.freedesktop.UDisks2",
        "/org/freedesktop/UDisks2/Manager",
        "org.freedesktop.UDisks2.Manager",
    ) else {
        return;
    };
    let options: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
        std::collections::HashMap::new();
    let Ok(paths): Result<Vec<OwnedObjectPath>, _> = mgr.call("GetBlockDevices", &(options,))
    else {
        return;
    };

    for obj_path in paths {
        let Ok(block) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            obj_path.as_str(),
            "org.freedesktop.UDisks2.Block",
        ) else {
            continue;
        };
        let usage: String = block.get_property("IdUsage").unwrap_or_default();
        if usage != "filesystem" {
            continue;
        }
        let hint_ignore: bool = block.get_property("HintIgnore").unwrap_or(false);
        let hint_system: bool = block.get_property("HintSystem").unwrap_or(false);
        if hint_ignore {
            continue;
        }

        let dev_bytes: Vec<u8> = block.get_property("Device").unwrap_or_default();
        let dev_str = cstr_bytes_to_str(&dev_bytes);
        let id_label: String = block.get_property("IdLabel").unwrap_or_default();
        let size_bytes: u64 = block.get_property("Size").unwrap_or(0);

        let mut removable = !hint_system;
        if let Ok(drive_path) = block.get_property::<OwnedObjectPath>("Drive") {
            if drive_path.as_str() != "/" {
                if let Ok(drive) = Proxy::new(
                    &conn,
                    "org.freedesktop.UDisks2",
                    drive_path.as_str(),
                    "org.freedesktop.UDisks2.Drive",
                ) {
                    removable = drive.get_property::<bool>("Removable").unwrap_or(removable);
                }
            }
        }

        let Ok(fs) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            obj_path.as_str(),
            "org.freedesktop.UDisks2.Filesystem",
        ) else {
            continue;
        };
        let mounts: Vec<Vec<u8>> = fs.get_property("MountPoints").unwrap_or_default();
        let mount_str = mounts
            .first()
            .map(|m| cstr_bytes_to_str(m))
            .unwrap_or("")
            .to_string();
        let mounted = !mount_str.is_empty();

        // Show removable devices, or mounted non-root volumes (/media, /run/media, /mnt).
        let is_external_mount = mount_str.starts_with("/media/")
            || mount_str.starts_with("/run/media/")
            || mount_str.starts_with("/mnt/");
        if !removable && !is_external_mount {
            continue;
        }

        let label_text = if !id_label.is_empty() {
            id_label
        } else if let Some(base) = dev_str.rsplit('/').next() {
            base.to_string()
        } else {
            "Disco".to_string()
        };

        let slot = UDisksDevice {
            object_path: InlineStr::from_str_truncate(obj_path.as_str()),
            device_path: InlineStr::from_str_truncate(dev_str),
            label: InlineStr::from_str_truncate(&label_text),
            mount_point: InlineStr::from_str_truncate(&mount_str),
            size_bytes,
            mounted,
        };
        if out.insert(slot).is_none() {
            break;
        }
    }
}

pub fn mount_udisks2(dev: &UDisksDevice) -> Result<InlineStr<128>, String> {
    if let Ok(conn) = Connection::system() {
        if let Ok(fs) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            dev.object_path.as_str(),
            "org.freedesktop.UDisks2.Filesystem",
        ) {
            let options: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
                std::collections::HashMap::new();
            if let Ok(mp) = fs.call::<_, _, String>("Mount", &(options,)) {
                return Ok(InlineStr::from_str_truncate(&mp));
            }
        }
    }
    let out = Command::new("udisksctl")
        .args([
            "mount",
            "-b",
            dev.device_path.as_str(),
            "--no-user-interaction",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("udisksctl error: {e}"))?;
    if out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(idx) = stdout.find(" at ") {
            let mp = stdout[idx + 4..].trim().trim_end_matches('.');
            return Ok(InlineStr::from_str_truncate(mp));
        }
    }
    Err("No se pudo montar el dispositivo".to_string())
}

pub fn unmount_udisks2(dev: &UDisksDevice) -> Result<(), String> {
    if let Ok(conn) = Connection::system() {
        if let Ok(fs) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            dev.object_path.as_str(),
            "org.freedesktop.UDisks2.Filesystem",
        ) {
            let options: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
                std::collections::HashMap::new();
            if fs.call::<_, _, ()>("Unmount", &(options,)).is_ok() {
                return Ok(());
            }
        }
    }
    let out = Command::new("udisksctl")
        .args([
            "unmount",
            "-b",
            dev.device_path.as_str(),
            "--no-user-interaction",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("udisksctl error: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err("No se pudo desmontar".to_string())
    }
}
