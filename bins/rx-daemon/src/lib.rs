#![forbid(unsafe_code)]

//! `rx-daemon`: unified headless daemon hosting `rx-power`, `rx-net`, `rx-audio`,
//! `rx-mount`, `rx-polkit`, and `rx-globalkeys` in a single process with shared
//! D-Bus connections (`1` system + `1` session).

mod file_manager;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use core_arena::CycleArena;
use core_ui::ArenaConfig;
use zbus::blocking::Connection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EnabledModules {
    power: bool,
    net: bool,
    audio: bool,
    mount: bool,
    polkit: bool,
    globalkeys: bool,
}

impl EnabledModules {
    fn all() -> Self {
        Self {
            power: true,
            net: true,
            audio: true,
            mount: true,
            polkit: true,
            globalkeys: true,
        }
    }

    fn from_csv(raw: &str) -> Self {
        if raw.trim().is_empty() {
            return Self::all();
        }
        let has = |needle: &str| raw.split(',').map(str::trim).any(|m| m == needle);
        let default_mods = ArenaConfig::default().session_modules;
        let is_default = raw.trim() == default_mods.as_str();
        Self {
            power: has("rx-power") || has("power"),
            net: has("rx-net") || has("net"),
            audio: has("rx-audio") || has("audio") || is_default,
            mount: has("rx-mount") || has("mount"),
            polkit: has("rx-polkit") || has("polkit"),
            globalkeys: has("rx-globalkeys") || has("globalkeys"),
        }
    }

    fn needs_system_bus(self) -> bool {
        self.power || self.net || self.mount || self.polkit
    }
}

fn run_self_test() {
    let all = EnabledModules::all();
    assert!(all.power && all.net && all.audio && all.mount && all.polkit && all.globalkeys);
    let partial = EnabledModules::from_csv("rx-power,rx-net");
    assert!(partial.power && partial.net);
    assert!(!partial.audio && !partial.mount && !partial.polkit && !partial.globalkeys);
    let def = EnabledModules::from_csv(ArenaConfig::default().session_modules.as_str());
    assert!(def.power && def.net && def.audio && def.mount && def.polkit && def.globalkeys);
    println!("rx-daemon self-test ok");
}

pub fn run_main() {
    let mut modules_override: Option<String> = None;
    let mut args = core_arena::applet_args();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--modules" => {
                modules_override = args.next();
            }
            _ => {}
        }
    }

    let enabled = match modules_override {
        Some(ref csv) => EnabledModules::from_csv(csv),
        None => {
            let cfg = ArenaConfig::load_or_default();
            EnabledModules::from_csv(cfg.session_modules.as_str())
        }
    };

    let sys_conn = if enabled.needs_system_bus() {
        match Connection::system() {
            Ok(c) => Some(c),
            Err(err) => {
                eprintln!("rx-daemon: system D-Bus unavailable: {err}");
                None
            }
        }
    } else {
        None
    };

    let mut arena = CycleArena::new();
    let (wake_tx, wake_rx) = mpsc::channel::<()>();

    let polkit_rx = if enabled.polkit {
        sys_conn
            .as_ref()
            .and_then(|conn| rx_polkit::init_on_connection(conn, wake_tx.clone()))
    } else {
        None
    };

    let session_bus = match Connection::session() {
        Ok(conn) => {
            if let Err(error) = file_manager::register(&conn) {
                eprintln!("rx-daemon: FileManager1 registration failed: {error}");
            }
            if enabled.globalkeys {
                let globalkeys_bus = conn.clone();
                let _ = std::thread::Builder::new()
                    .name("globalkeys".into())
                    .spawn(move || rx_globalkeys::run_on_session_bus(&globalkeys_bus));
            }
            Some(conn)
        }
        Err(error) => {
            eprintln!("rx-daemon: session D-Bus unavailable: {error}");
            None
        }
    };

    let mut power = if enabled.power {
        sys_conn
            .as_ref()
            .map(|c| rx_power::PowerDaemon::init(c, &mut arena))
    } else {
        None
    };
    let mut net = if enabled.net {
        sys_conn
            .as_ref()
            .map(|c| rx_net::NetDaemon::init(c, &mut arena, wake_tx.clone()))
    } else {
        None
    };
    let mut audio = if enabled.audio {
        Some(rx_audio::AudioDaemon::init_with_wake(
            &mut arena,
            Some(wake_tx.clone()),
        ))
    } else {
        None
    };
    let mut mount = if enabled.mount {
        sys_conn
            .as_ref()
            .map(|c| rx_mount::MountDaemon::init(c, &mut arena, wake_tx.clone()))
    } else {
        None
    };

    if std::env::var_os("ARENADE_SMOKE_LOG").is_none() {
        spawn_logind_lock_listener();
    }

    let _control_server = core_ui::control::default_control_socket_path().and_then(|sock_path| {
        let inspect_line = format!(
            "OK modules=power:{},net:{},audio:{},mount:{},polkit:{},globalkeys:{} schema={}",
            enabled.power,
            enabled.net,
            enabled.audio,
            enabled.mount,
            enabled.polkit,
            enabled.globalkeys,
            core_ui::config::CONFIG_SCHEMA_VERSION,
        );
        match core_ui::control::ControlServer::start(sock_path, move |req| {
            if req == "inspect" {
                return inspect_line.clone();
            }
            if let Some(cmd_id) = req.strip_prefix("exec ") {
                let Some(spec) = core_ui::commands::find_command(cmd_id) else {
                    return "ERR unknown command".to_string();
                };
                if spec.id == "session.lock" {
                    let _ = core_ui::config::spawn_screen_locker();
                    return format!("OK spawned {}", spec.id);
                }
                if let Some(args) = core_ui::security::split_command(spec.exec) {
                    let mut cmd = core_ui::applet_command(&args[0]);
                    cmd.args(&args[1..])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    if cmd.spawn().is_ok() {
                        return format!("OK spawned {}", spec.id);
                    }
                    return format!("ERR spawn failed {}", spec.id);
                }
                return "ERR invalid command".to_string();
            }
            "ERR unknown method".to_string()
        }) {
            Ok(srv) => Some(srv),
            Err(err) => {
                eprintln!("rx-daemon: control socket unavailable: {err}");
                None
            }
        }
    });

    let now = Instant::now();
    let mut next_power = now + rx_power::POLL_INTERVAL;
    let mut next_net = now + rx_net::NET_POLL_INTERVAL;
    let mut next_audio = now + rx_audio::POLL_INTERVAL;
    let mut next_mount = now + rx_mount::POLL_FALLBACK_INTERVAL;

    loop {
        let _control_server =
            core_ui::control::default_control_socket_path().and_then(|sock_path| {
                let inspect_line = format!(
            "OK modules=power:{},net:{},audio:{},mount:{},polkit:{},globalkeys:{} schema={}",
            enabled.power,
            enabled.net,
            enabled.audio,
            enabled.mount,
            enabled.polkit,
            enabled.globalkeys,
            core_ui::config::CONFIG_SCHEMA_VERSION,
        );
                match core_ui::control::ControlServer::start(sock_path, move |req| {
                    if req == "inspect" {
                        return inspect_line.clone();
                    }
                    if let Some(cmd_id) = req.strip_prefix("exec ") {
                        let Some(spec) = core_ui::commands::find_command(cmd_id) else {
                            return "ERR unknown command".to_string();
                        };
                        if spec.id == "session.lock" {
                            let _ = core_ui::config::spawn_screen_locker();
                            return format!("OK spawned {}", spec.id);
                        }
                        if let Some(args) = core_ui::security::split_command(spec.exec) {
                            let mut cmd = core_ui::applet_command(&args[0]);
                            cmd.args(&args[1..])
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null());
                            if cmd.spawn().is_ok() {
                                return format!("OK spawned {}", spec.id);
                            }
                            return format!("ERR spawn failed {}", spec.id);
                        }
                        return "ERR invalid command".to_string();
                    }
                    "ERR unknown method".to_string()
                }) {
                    Ok(srv) => Some(srv),
                    Err(err) => {
                        eprintln!("rx-daemon: control socket unavailable: {err}");
                        None
                    }
                }
            });

        let now = Instant::now();
        let mut next_due = now + Duration::from_secs(60);
        if power.is_some() {
            next_due = next_due.min(next_power);
        }
        if net.is_some() {
            next_due = next_due.min(next_net);
        }
        if audio.is_some() {
            next_due = next_due.min(next_audio);
        }
        if mount.is_some() {
            next_due = next_due.min(next_mount);
        }

        let wait = next_due.saturating_duration_since(now);
        let woken_by_signal = match wake_rx.recv_timeout(wait) {
            Ok(()) => {
                std::thread::sleep(Duration::from_millis(80));
                while wake_rx.try_recv().is_ok() {}
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                false
            }
        };

        if let Some(bus) = &session_bus {
            file_manager::reap_windows(bus);
        }
        let tick = Instant::now();
        if let Some(ref rx) = polkit_rx {
            while let Ok(cmd) = rx.try_recv() {
                let _ = std::thread::Builder::new()
                    .name("polkit-dialog".into())
                    .spawn(move || rx_polkit::handle_command(cmd));
            }
        }
        if let Some(ref mut p) = power {
            if tick >= next_power {
                if let Some(ref conn) = sys_conn {
                    p.step(conn, &mut arena);
                }
                next_power = tick + rx_power::POLL_INTERVAL;
            }
        }
        if let Some(ref mut n) = net {
            let dirty = woken_by_signal && n.take_dirty();
            if dirty || tick >= next_net {
                if let Some(ref conn) = sys_conn {
                    n.step(conn, &mut arena);
                }
                next_net = tick + rx_net::NET_POLL_INTERVAL;
            }
        }
        if let Some(ref mut a) = audio {
            let dirty = woken_by_signal && a.take_dirty();
            if dirty || tick >= next_audio {
                a.step(&mut arena);
                next_audio = tick + rx_audio::POLL_INTERVAL;
            }
        }
        if let Some(ref mut m) = mount {
            let dirty = woken_by_signal && m.take_dirty();
            if dirty || tick >= next_mount {
                if let Some(ref conn) = sys_conn {
                    m.step(conn, &mut arena);
                }
                next_mount = tick + rx_mount::POLL_FALLBACK_INTERVAL;
            }
        }
    }
}

fn acquire_sleep_inhibitor(
    manager: &zbus::blocking::Proxy<'_>,
) -> Option<zbus::zvariant::OwnedFd> {
    manager
        .call(
            "Inhibit",
            &(
                "sleep",
                "ArenaDE",
                "Lock screen before suspend or hibernate",
                "delay",
            ),
        )
        .ok()
}

fn spawn_logind_lock_listener() {
    let _ = std::thread::Builder::new()
        .name("rx-logind-lock".into())
        .spawn(|| {
            let Ok(conn) = zbus::blocking::Connection::system() else {
                return;
            };
            let Ok(manager) = zbus::blocking::Proxy::new(
                &conn,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            ) else {
                return;
            };

            let mut sleep_inhibitor = acquire_sleep_inhibitor(&manager);
            let session_path: Option<zbus::zvariant::OwnedObjectPath> =
                manager.call("GetSessionByPID", &(std::process::id(),)).ok();

            if let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&conn) {
                let _ = dbus.inner().call_method(
                    "AddMatch",
                    &(
                        "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.login1.Manager',member='PrepareForSleep'",
                    ),
                );
                if let Some(ref path) = session_path {
                    let rule = format!(
                        "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.login1.Session',member='Lock',path='{}'",
                        path.as_str()
                    );
                    let _ = dbus.inner().call_method("AddMatch", &(rule,));
                }
            }

            let mut last_lock: Option<Instant> = None;
            let mut trigger_lock = || {
                let now = Instant::now();
                if last_lock.is_some_and(|prev| now.duration_since(prev) < Duration::from_secs(1)) {
                    return;
                }
                last_lock = Some(now);
                let _ = core_ui::config::spawn_screen_locker();
            };

            for msg in zbus::blocking::MessageIterator::from(&conn).flatten() {
                let header = msg.header();
                let member = header.member().map(|m| m.as_str());
                let iface = header.interface().map(|i| i.as_str());
                match (iface, member) {
                    (Some("org.freedesktop.login1.Manager"), Some("PrepareForSleep")) => {
                        if let Ok(going_to_sleep) = msg.body().deserialize::<bool>() {
                            if going_to_sleep {
                                trigger_lock();
                                if sleep_inhibitor.is_some() {
                                    std::thread::sleep(Duration::from_millis(300));
                                    sleep_inhibitor = None;
                                }
                            } else {
                                sleep_inhibitor = acquire_sleep_inhibitor(&manager);
                            }
                        }
                    }
                    (Some("org.freedesktop.login1.Session"), Some("Lock")) => {
                        trigger_lock();
                    }
                    _ => {}
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_enabled_modules_from_csv() {
        let all = EnabledModules::all();
        assert!(all.needs_system_bus());

        let only_audio = EnabledModules::from_csv("rx-audio");
        assert!(only_audio.audio);
        assert!(!only_audio.needs_system_bus());

        let subset = EnabledModules::from_csv("rx-bg,rx-panel,rx-power,rx-polkit");
        assert!(subset.power && subset.polkit);
        assert!(!subset.net && !subset.mount && !subset.globalkeys);
    }
}
