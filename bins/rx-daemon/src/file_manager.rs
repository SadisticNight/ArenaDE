use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::Mutex;

use zbus::blocking::Connection;
use zbus::fdo::{Error, Result};

const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const MAX_WINDOWS: usize = 32;

#[derive(Default)]
struct FileManager {
    children: Mutex<Vec<Child>>,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    async fn show_folders(
        &self,
        uris: Vec<String>,
        _startup_id: String,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<()> {
        core_ui::security::require_session_user(bus, &header).await?;
        if uris.len() > MAX_WINDOWS {
            return Err(Error::LimitsExceeded("Too many folders".into()));
        }
        let mut folders = Vec::new();
        for uri in uris {
            let path = directory_uri(&uri).ok_or_else(|| {
                Error::InvalidArgs("Expected an existing local directory URI".into())
            })?;
            if !folders.contains(&path) {
                folders.push(path);
            }
        }

        let mut children = self
            .children
            .lock()
            .map_err(|_| Error::Failed("File manager state unavailable".into()))?;
        children.retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
        if folders.len() + children.len() > MAX_WINDOWS {
            return Err(Error::LimitsExceeded("Too many open folder windows".into()));
        }
        for path in folders {
            let child = core_ui::applet_command("rx-fm")
                .arg("--show-folder")
                .arg(path)
                .stdin(Stdio::null())
                .spawn()
                .map_err(|error| Error::Failed(error.to_string()))?;
            children.push(child);
        }
        Ok(())
    }
}

fn directory_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if path.len() > 16_384 || !path.starts_with('/') {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                (high * 16 + low) as u8
            }
            b'?' | b'#' | b' ' | 0..=31 | 127 => return None,
            byte => byte,
        });
    }
    let path = PathBuf::from(String::from_utf8(decoded).ok()?);
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    (canonical.is_dir() && canonical.to_str().is_some()).then_some(canonical)
}

pub fn register(bus: &Connection) -> zbus::Result<()> {
    use zbus::fdo::RequestNameFlags;
    bus.object_server().at(PATH, FileManager::default())?;
    if let Err(error) = bus.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        bus.object_server().remove::<FileManager, _>(PATH)?;
        if !matches!(error, zbus::Error::NameTaken) {
            return Err(error);
        }
        eprintln!("rx-daemon: {NAME} already has an owner");
    }
    Ok(())
}

pub fn reap_windows(bus: &Connection) {
    if let Ok(interface) = bus.object_server().interface::<_, FileManager>(PATH) {
        if let Ok(mut children) = interface.get().children.lock() {
            children.retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_local_directory_uris() {
        assert_eq!(directory_uri("file:///"), Some(PathBuf::from("/")));
        assert_eq!(directory_uri("file://localhost/"), Some(PathBuf::from("/")));
        for uri in [
            "file:///etc/passwd",
            "file:///etc/passwd/",
            "file://remote/",
            "https://localhost/",
            "file:///nonexistent-arenade-directory",
            "file:///%00",
            "file:///%zz",
            "file:///%",
            "file:///#fragment",
            "file:///?query",
        ] {
            assert!(directory_uri(uri).is_none(), "{uri}");
        }
    }
}
