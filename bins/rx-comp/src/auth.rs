#![forbid(unsafe_code)]

//! Peer credential (`SO_PEERCRED`) classification for incoming Wayland clients.
//!
//! External applications (browsers, Electron, Java/Burp) are assigned
//! [`ClientRole::UntrustedWayland`]. Only same-UID ArenaDE binaries verified
//! via `/proc/<pid>/exe` (and `/proc/<pid>/cmdline` for `arenade` multi-call
//! symlinks) receive privileged shell, locker, or capture roles.

use std::os::unix::net::UnixStream;
use std::path::Path;

use core_comp::ClientRole;
use rustix::net::sockopt;
use rustix::process::getuid;

/// Maps an executable basename (and optional `argv[0]` basename when invoked via
/// the `arenade` multi-call binary) to a [`ClientRole`].
#[must_use]
pub fn classify_binary_name(exe_name: &str, argv0_name: Option<&str>) -> ClientRole {
    let effective = if exe_name == "arenade" {
        argv0_name.unwrap_or(exe_name)
    } else {
        exe_name
    };

    match effective {
        "rx-lock" | "rx-dm" => ClientRole::ArenaLocker,
        "rx-shot" | "rx-portal" => ClientRole::ArenaCapture,
        "rx-panel" | "rx-bg" | "rx-menu" | "rx-notify" | "rx-runner" | "rx-leave"
        | "rx-clip" | "rx-snap" | "rx-display" | "rx-globalkeys" | "rx-tasks"
        | "rx-session" | "rx-polkit" | "rx-sudo" | "rx-askpass" => ClientRole::ArenaShell,
        _ => ClientRole::UntrustedWayland,
    }
}

/// Classifies an incoming Wayland Unix socket client using `SO_PEERCRED`.
///
/// Fails closed to [`ClientRole::UntrustedWayland`] on any credential mismatch
/// or `/proc` inspection error.
#[must_use]
pub fn classify_client_stream(stream: &UnixStream) -> ClientRole {
    let Ok(cred) = sockopt::get_socket_peercred(stream) else {
        return ClientRole::UntrustedWayland;
    };
    if cred.uid != getuid() {
        return ClientRole::UntrustedWayland;
    }

    let pid = cred.pid.as_raw_nonzero().get();
    let exe_path = format!("/proc/{pid}/exe");
    let Ok(exe_target) = std::fs::read_link(&exe_path) else {
        return ClientRole::UntrustedWayland;
    };
    let Some(exe_name) = exe_target.file_name().and_then(|s| s.to_str()) else {
        return ClientRole::UntrustedWayland;
    };

    let cmdline_path = format!("/proc/{pid}/cmdline");
    let argv0_owned = std::fs::read(&cmdline_path).ok().and_then(|bytes| {
        let first = bytes.split(|&b| b == 0).next()?;
        let s = std::str::from_utf8(first).ok()?;
        Path::new(s)
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToOwned::to_owned)
    });

    classify_binary_name(exe_name, argv0_owned.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_standalone_and_multicall_arena_binaries() {
        assert_eq!(classify_binary_name("rx-lock", None), ClientRole::ArenaLocker);
        assert_eq!(
            classify_binary_name("arenade", Some("rx-dm")),
            ClientRole::ArenaLocker
        );
        assert_eq!(
            classify_binary_name("rx-portal", None),
            ClientRole::ArenaCapture
        );
        assert_eq!(
            classify_binary_name("arenade", Some("rx-shot")),
            ClientRole::ArenaCapture
        );
        assert_eq!(
            classify_binary_name("rx-panel", None),
            ClientRole::ArenaShell
        );
        assert_eq!(
            classify_binary_name("arenade", Some("rx-menu")),
            ClientRole::ArenaShell
        );
    }

    #[test]
    fn external_clients_always_untrusted() {
        assert_eq!(
            classify_binary_name("firefox", None),
            ClientRole::UntrustedWayland
        );
        assert_eq!(
            classify_binary_name("chrome", Some("rx-panel")),
            ClientRole::UntrustedWayland
        );
        assert_eq!(
            classify_binary_name("arenade", Some("unknown-app")),
            ClientRole::UntrustedWayland
        );
    }
}
