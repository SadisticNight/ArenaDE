#![forbid(unsafe_code)]

//! Backend Wayland en Rust puro (`ext-session-lock-v1` para labwc, COSMIC, KWin, Sway, Hyprland).

use std::fs::{self, File, OpenOptions};
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::Instant;

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::input::{KeyAction, LockSession};

struct LockOutputSurface {
    surface: wl_surface::WlSurface,
    lock_surface: Option<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,
    width: u32,
    height: u32,
    configured: bool,
    shm_file: Option<File>,
    pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    byte_buf: Vec<u8>,
}

struct WaylandState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    outputs: Vec<wl_output::WlOutput>,
    surfaces: Vec<LockOutputSurface>,
    session_lock: Option<ext_session_lock_v1::ExtSessionLockV1>,
    session: LockSession,
    pointer_x: f32,
    pointer_y: f32,
    locked: bool,
    running: bool,
    unlocked: bool,
    needs_redraw: bool,
    next_shm_id: u64,
}

impl WaylandState {
    fn new(greeter_mode: bool) -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            keyboard: None,
            pointer: None,
            lock_manager: None,
            xdg_wm_base: None,
            outputs: Vec::new(),
            surfaces: Vec::new(),
            session_lock: None,
            session: LockSession::new(1280, 720, greeter_mode),
            pointer_x: 0.0,
            pointer_y: 0.0,
            locked: false,
            running: true,
            unlocked: false,
            needs_redraw: false,
            next_shm_id: 0,
        }
    }

    fn ensure_surface_buffer(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        surf: &mut LockOutputSurface,
        shm_id: u64,
    ) -> Result<(), String> {
        let size = (surf.width as usize) * (surf.height as usize) * 4;
        if surf.buffer.is_some() && surf.byte_buf.len() == size {
            return Ok(());
        }

        if let Some(buf) = surf.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = surf.pool.take() {
            pool.destroy();
        }

        let path = format!("/dev/shm/kruel-dm-{}-{shm_id}", std::process::id());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|err| format!("Error creando shm {path}: {err}"))?;
        let _ = fs::remove_file(&path);
        file.set_len(size as u64)
            .map_err(|err| format!("Error ajustando tamaño shm: {err}"))?;

        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            surf.width as i32,
            surf.height as i32,
            (surf.width * 4) as i32,
            wl_shm::Format::Xrgb8888,
            qh,
            (),
        );

        surf.shm_file = Some(file);
        surf.pool = Some(pool);
        surf.buffer = Some(buffer);
        surf.byte_buf.resize(size, 0);
        Ok(())
    }
}

pub fn run(greeter_mode: bool) -> Result<(), String> {
    let conn = Connection::connect_to_env()
        .map_err(|err| format!("No se pudo conectar al compositor Wayland: {err}"))?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();

    let mut state = WaylandState::new(greeter_mode);
    let _registry = display.get_registry(&qh, ());

    queue
        .roundtrip(&mut state)
        .map_err(|err| format!("Error en roundtrip inicial Wayland: {err}"))?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| "No se encontró wl_compositor".to_string())?;
    let shm = state
        .shm
        .clone()
        .ok_or_else(|| "No se encontró wl_shm".to_string())?;

    if greeter_mode {
        let wm_base = state
            .xdg_wm_base
            .clone()
            .ok_or_else(|| "El compositor no soporta xdg_wm_base".to_string())?;
        let surface = compositor.create_surface(&qh, ());
        let xdg_surf = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surf.get_toplevel(&qh, ());
        toplevel.set_title("Kruel-DM".to_string());
        toplevel.set_fullscreen(None);
        surface.commit();
        state.surfaces.push(LockOutputSurface {
            surface,
            lock_surface: None,
            xdg_surface: Some(xdg_surf),
            xdg_toplevel: Some(toplevel),
            width: 1280,
            height: 720,
            configured: false,
            shm_file: None,
            pool: None,
            buffer: None,
            byte_buf: Vec::new(),
        });
    } else {
        let lock_manager = state
            .lock_manager
            .clone()
            .ok_or_else(|| "El compositor no soporta ext-session-lock-v1".to_string())?;
        if state.outputs.is_empty() {
            return Err("No se detectaron monitores Wayland (wl_output)".to_string());
        }

        let lock = lock_manager.lock(&qh, ());
        state.session_lock = Some(lock.clone());

        for output in state.outputs.clone() {
            let surface = compositor.create_surface(&qh, ());
            let lock_surface = lock.get_lock_surface(&surface, &output, &qh, ());
            state.surfaces.push(LockOutputSurface {
                surface,
                lock_surface: Some(lock_surface),
                xdg_surface: None,
                xdg_toplevel: None,
                width: 0,
                height: 0,
                configured: false,
                shm_file: None,
                pool: None,
                buffer: None,
                byte_buf: Vec::new(),
            });
        }
    }

    let mut pixels: Vec<u32> = Vec::new();
    let mut last_frame = Instant::now();

    while state.running {
        queue
            .dispatch_pending(&mut state)
            .map_err(|err| format!("Error despachando eventos Wayland: {err}"))?;
        match state.session.poll_auth() {
            KeyAction::Unlocked => {
                state.unlocked = true;
                state.running = false;
            }
            KeyAction::Redraw => {
                state.needs_redraw = true;
            }
            KeyAction::None => {}
        }
        let _ = conn.flush();

        if !state.running {
            break;
        }

        if !state.needs_redraw {
            if let Some(guard) = conn.prepare_read() {
                let timeout = state.session.next_wake_timeout().map(|d| Timespec {
                    tv_sec: d.as_secs() as _,
                    tv_nsec: d.subsec_nanos() as _,
                });
                let wake_fd = state.session.auth_wake_fd();
                let mut fds = [
                    PollFd::new(&conn, PollFlags::IN),
                    PollFd::new(&wake_fd, PollFlags::IN),
                ];
                if let Ok(ready) = poll(&mut fds, timeout.as_ref()) {
                    if ready > 0 && fds[0].revents().contains(PollFlags::IN) {
                        let _ = guard.read();
                    } else {
                        drop(guard);
                    }
                } else {
                    drop(guard);
                }
            }
            queue
                .dispatch_pending(&mut state)
                .map_err(|err| format!("Error leyendo eventos Wayland: {err}"))?;
            match state.session.poll_auth() {
                KeyAction::Unlocked => {
                    state.unlocked = true;
                    state.running = false;
                }
                KeyAction::Redraw => {
                    state.needs_redraw = true;
                }
                KeyAction::None => {}
            }
        }

        if !state.running {
            break;
        }

        let now = Instant::now();
        let dt = now.duration_since(last_frame).as_secs_f32();
        last_frame = now;
        if state.session.advance_timers(dt) {
            state.needs_redraw = true;
        }

        if !state.needs_redraw {
            continue;
        }

        for idx in 0..state.surfaces.len() {
            if !state.surfaces[idx].configured
                || state.surfaces[idx].width == 0
                || state.surfaces[idx].height == 0
            {
                continue;
            }

            let w = state.surfaces[idx].width;
            let h = state.surfaces[idx].height;
            state.next_shm_id += 1;
            let shm_id = state.next_shm_id;

            WaylandState::ensure_surface_buffer(&shm, &qh, &mut state.surfaces[idx], shm_id)?;

            pixels.resize((w * h) as usize, 0);
            state.session.draw_frame(w, h, &mut pixels);

            let surf = &mut state.surfaces[idx];
            for (dst, &px) in surf
                .byte_buf
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(pixels.iter())
            {
                *dst = px.to_le_bytes();
            }

            if let Some(file) = &surf.shm_file {
                file.write_all_at(&surf.byte_buf, 0)
                    .map_err(|err| format!("Error escribiendo buffer shm: {err}"))?;
            }
            if let Some(buf) = &surf.buffer {
                surf.surface.attach(Some(buf), 0, 0);
                surf.surface.damage_buffer(0, 0, w as i32, h as i32);
                surf.surface.commit();
            }
        }

        state.needs_redraw = false;
        let _ = conn.flush();
    }

    if state.unlocked {
        if state.session_lock.is_some() && !state.locked {
            let _ = queue.roundtrip(&mut state);
        }
        // Unlock the session and release seat input objects before tearing down surfaces
        // so the compositor restores keyboard focus cleanly and without stuck state.
        if let Some(lock) = state.session_lock.take() {
            lock.unlock_and_destroy();
        }
        if let Some(kbd) = state.keyboard.take() {
            kbd.release();
        }
        if let Some(ptr) = state.pointer.take() {
            ptr.release();
        }
        for surf in state.surfaces.drain(..) {
            if let Some(buf) = surf.buffer {
                buf.destroy();
            }
            if let Some(pool) = surf.pool {
                pool.destroy();
            }
            if let Some(ls) = surf.lock_surface {
                ls.destroy();
            }
            if let Some(tl) = surf.xdg_toplevel {
                tl.destroy();
            }
            if let Some(xs) = surf.xdg_surface {
                xs.destroy();
            }
            surf.surface.destroy();
        }
        let _ = conn.flush();
        let _ = queue.roundtrip(&mut state);
    }

    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "wl_shm" => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    let out =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    state.outputs.push(out);
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(
                        registry
                            .bind::<ext_session_lock_manager_v1::ExtSessionLockManagerV1, _, _>(
                                name,
                                version.min(1),
                                qh,
                                (),
                            ),
                    );
                }
                "xdg_wm_base" => {
                    state.xdg_wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                if state.keyboard.is_none() {
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                }
            } else if let Some(kbd) = state.keyboard.take() {
                state.session.reset_held_keys();
                kbd.release();
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                if state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                }
            } else if let Some(ptr) = state.pointer.take() {
                ptr.release();
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _kbd: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { keys, .. } => {
                state.session.reset_held_keys();
                for &bytes in keys.as_chunks::<4>().0 {
                    let key = u32::from_ne_bytes(bytes);
                    if matches!(key, 29 | 42 | 54 | 97 | 100) {
                        state.session.handle_evdev_key(key, true);
                    }
                }
            }
            wl_keyboard::Event::Leave { .. } => state.session.reset_held_keys(),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_locked,
                ..
            } => {
                state
                    .session
                    .sync_wayland_modifiers(mods_depressed, mods_locked);
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                let pressed = key_state == wl_keyboard::KeyState::Pressed;
                match state.session.handle_evdev_key(key, pressed) {
                    KeyAction::Unlocked => {
                        state.unlocked = true;
                        state.running = false;
                    }
                    KeyAction::Redraw => {
                        state.needs_redraw = true;
                    }
                    KeyAction::None => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _ptr: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x as f32;
                state.pointer_y = surface_y as f32;
                if state.session.wake_prompt() {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                button: 272,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                let (w, h) = state
                    .surfaces
                    .first()
                    .map(|s| (s.width, s.height))
                    .unwrap_or((1280, 720));
                match state
                    .session
                    .handle_click(w, h, state.pointer_x, state.pointer_y)
                {
                    KeyAction::Unlocked => {
                        state.unlocked = true;
                        state.running = false;
                    }
                    KeyAction::Redraw => {
                        state.needs_redraw = true;
                    }
                    KeyAction::None => {}
                }
            }
            wl_pointer::Event::Button { .. } if state.session.wake_prompt() => {
                state.needs_redraw = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _lock: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => {
                state.locked = true;
            }
            ext_session_lock_v1::Event::Finished => {
                state.running = false;
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        lock_surface: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock_surface.ack_configure(serial);
            if let Some(surf) = state
                .surfaces
                .iter_mut()
                .find(|s| s.lock_surface.as_ref() == Some(lock_surface))
            {
                surf.width = width.max(1);
                surf.height = height.max(1);
                surf.configured = true;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WaylandState {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for WaylandState {
    fn event(
        state: &mut Self,
        xdg_surf: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surf.ack_configure(serial);
            if let Some(surf) = state
                .surfaces
                .iter_mut()
                .find(|s| s.xdg_surface.as_ref() == Some(xdg_surf))
            {
                surf.configured = true;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _tl: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    if let Some(surf) = state.surfaces.first_mut() {
                        surf.width = width as u32;
                        surf.height = height as u32;
                        state.needs_redraw = true;
                    }
                }
            }
            xdg_toplevel::Event::Close if state.session.greeter_mode => {
                state.running = false;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
