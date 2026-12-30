#![forbid(unsafe_code)]

//! `rx-comp`: ArenaDE's ultralight, security-hardened Wayland compositor.

pub mod auth;
pub mod backend_winit;
pub mod handlers;
pub mod input;
pub mod state;

use core_comp::{Capability, ClientRole, LockEvent, LockState, SecurityPolicy};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;

use crate::handlers::output_manager_ready;
use crate::state::{CalloopData, RxComp};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum RunMode {
    Nested,
    Headless,
    SelfTest,
}

fn print_help() {
    println!("rx-comp — ArenaDE Wayland compositor");
    println!("Usage: rx-comp [--nested | --headless | --self-test] [-c <command>]");
}

/// Entrypoint called by `rx-comp` binary and `arenade` multi-call dispatcher.
pub fn run_main() {
    let mut mode = RunMode::Nested;
    let mut startup_cmd: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => mode = RunMode::SelfTest,
            "--headless" => mode = RunMode::Headless,
            "--nested" => mode = RunMode::Nested,
            "-c" | "--command" => {
                startup_cmd = args.next();
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            other => {
                eprintln!("rx-comp: unknown argument '{other}'");
                std::process::exit(2);
            }
        }
    }

    let mut event_loop: EventLoop<'_, CalloopData> = match EventLoop::try_new() {
        Ok(el) => el,
        Err(err) => {
            eprintln!("rx-comp: failed to create event loop: {err}");
            std::process::exit(1);
        }
    };

    let display: Display<RxComp> = match Display::new() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("rx-comp: failed to create Wayland display: {err}");
            std::process::exit(1);
        }
    };

    let state = match RxComp::new(&mut event_loop, &display) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("rx-comp: initialization error: {err}");
            std::process::exit(1);
        }
    };

    let mut data = CalloopData { state, display };

    if mode == RunMode::SelfTest {
        let untrusted_blocked =
            !SecurityPolicy::can_use(ClientRole::UntrustedWayland, Capability::LayerShell);
        let shell_allowed =
            SecurityPolicy::can_use(ClientRole::ArenaShell, Capability::LayerShell);
        let lock_ok = data
            .state
            .security
            .lock_machine_mut()
            .apply(LockEvent::LockRequest)
            == LockState::Locked;
        let ready = output_manager_ready(&data.state);
        if !(untrusted_blocked && shell_allowed && lock_ok && ready) {
            eprintln!("rx-comp: self-test invariant check failed");
            std::process::exit(1);
        }
        println!(
            "rx-comp self-test OK (socket={})",
            data.state.socket_name.to_string_lossy()
        );
        return;
    }

    if mode == RunMode::Nested {
        if let Err(err) = backend_winit::init_winit(&mut event_loop, &mut data) {
            eprintln!("rx-comp: {err}");
            std::process::exit(1);
        }
    } else {
        std::env::set_var("WAYLAND_DISPLAY", &data.state.socket_name);
        println!(
            "rx-comp headless listening on WAYLAND_DISPLAY={}",
            data.state.socket_name.to_string_lossy()
        );
    }

    if let Some(cmd) = startup_cmd {
        if let Err(err) = std::process::Command::new(&cmd).spawn() {
            eprintln!("rx-comp: failed to spawn '{cmd}': {err}");
        }
    }

    if let Err(err) = event_loop.run(None, &mut data, |_| {}) {
        eprintln!("rx-comp: event loop exited with error: {err}");
        std::process::exit(1);
    }
}
