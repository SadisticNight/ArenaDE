use std::fs::{self, File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_LIMIT: usize = 64 * 1024;
pub const THEME_LIMIT: usize = 1024 * 1024;

pub fn read_text(path: impl AsRef<Path>, limit: usize) -> io::Result<String> {
    use rustix::fs::{open, Mode, OFlags};
    let file = File::from(open(
        path.as_ref(),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

pub fn runtime_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let meta = fs::symlink_metadata(&dir).ok()?;
    (dir.is_absolute()
        && meta.is_dir()
        && meta.uid() == rustix::process::getuid().as_raw()
        && meta.mode() & 0o777 == 0o700)
        .then_some(dir)
}

pub fn bind_private_socket(path: &Path) -> io::Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    if let Err(error) = fs::set_permissions(path, Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(listener)
}

pub fn same_user(stream: &UnixStream) -> bool {
    rustix::net::sockopt::socket_peercred(stream)
        .is_ok_and(|cred| cred.uid == rustix::process::getuid())
}

pub fn connect_private_socket(path: &Path) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    if !same_user(&stream) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stream)
}

pub async fn require_service(
    connection: &zbus::Connection,
    header: &zbus::message::Header<'_>,
    service: &str,
) -> zbus::fdo::Result<()> {
    let name = zbus::names::BusName::try_from(service)
        .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
    let owner = zbus::fdo::DBusProxy::new(connection)
        .await?
        .get_name_owner(name)
        .await?;
    if header.sender() == Some(&owner) {
        return Ok(());
    }
    Err(zbus::fdo::Error::AccessDenied(
        "Unexpected D-Bus sender".into(),
    ))
}

pub async fn require_session_user(
    connection: &zbus::Connection,
    header: &zbus::message::Header<'_>,
) -> zbus::fdo::Result<()> {
    let sender = header
        .sender()
        .ok_or_else(|| zbus::fdo::Error::AccessDenied("Missing D-Bus sender".into()))?;
    let uid = zbus::fdo::DBusProxy::new(connection)
        .await?
        .get_connection_unix_user(sender.clone().into())
        .await?;
    if uid == rustix::process::getuid().as_raw() {
        return Ok(());
    }
    Err(zbus::fdo::Error::AccessDenied(
        "Unexpected D-Bus user".into(),
    ))
}

pub fn privileged_command(executable: &Path, user: Option<&str>) -> io::Result<Command> {
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Se requiere una ruta absoluta",
        ));
    }
    let mut command = Command::new("/usr/bin/pkexec");
    command.env_clear();
    if let Some(user) = user {
        command.args(["--user", user]);
    }
    command.arg(executable);
    Ok(command)
}

pub fn split_command(command: &str) -> Option<Vec<String>> {
    shlex::split(command).filter(|args| args.first().is_some_and(|bin| !bin.is_empty()))
}

pub fn encode_command(args: &[String]) -> Option<String> {
    shlex::try_join(args.iter().map(String::as_str)).ok()
}
