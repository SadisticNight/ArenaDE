#![forbid(unsafe_code)]

//! `rx-dm`: bloqueador de pantalla con salvapantallas en bucle y UI estilo LightDM en Rust puro.

mod auth;
mod backend_wayland;
mod backend_x11;
mod core;
mod input;
mod savers;
mod ui;

use std::env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayBackend {
    Wayland,
    X11,
}

fn detect_backend() -> Result<DisplayBackend, String> {
    if env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        Ok(DisplayBackend::Wayland)
    } else if env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        Ok(DisplayBackend::X11)
    } else {
        Err("No se detectó WAYLAND_DISPLAY ni DISPLAY en la sesión actual".to_string())
    }
}

pub fn run_main() {
    if core_arena::applet_args().any(|arg| arg == "--sync-greeter") {
        let cfg = core_ui::ArenaConfig::load_or_default();
        if let Err(err) = core_ui::lock_appearance::sync_greeter_appearance(&cfg) {
            eprintln!("rx-dm: {err}");
            std::process::exit(1);
        }
        return;
    }
    if core_arena::applet_args().any(|arg| arg == "--x11-client") {
        if let Err(err) = auth::run_x11_client() {
            eprintln!("rx-dm: {err}");
            std::process::exit(1);
        }
        return;
    }
    let greeter_mode = core_arena::applet_args().any(|a| a == "--greeter")
        || env::var_os("GREETD_SOCK").is_some_and(|v| !v.is_empty());

    let backend = match detect_backend() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("rx-dm: {err}");
            std::process::exit(1);
        }
    };

    let result = match backend {
        DisplayBackend::Wayland => backend_wayland::run(greeter_mode),
        DisplayBackend::X11 => backend_x11::run(greeter_mode),
    };

    if let Err(err) = result {
        eprintln!("rx-dm error: {err}");
        std::process::exit(1);
    }
}
