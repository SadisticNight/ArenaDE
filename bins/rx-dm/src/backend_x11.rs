#![forbid(unsafe_code)]

//! Backend X11 en Rust puro vía `x11rb` (`override-redirect` + `GrabKeyboard`/`GrabPointer`).

use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    ConnectionExt, CreateWindowAux, EventMask, GrabMode, GrabStatus, ImageFormat, KeyButMask,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::COPY_DEPTH_FROM_PARENT;

use crate::input::{KeyAction, LockSession};

pub fn run(greeter_mode: bool) -> Result<(), String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|err| format!("No se pudo conectar a X11: {err}"))?;
    let screen = &conn.setup().roots[screen_num];
    let width = screen.width_in_pixels as u32;
    let height = screen.height_in_pixels as u32;

    let win = conn
        .generate_id()
        .map_err(|err| format!("Error generando ID X11: {err}"))?;
    let gc = conn
        .generate_id()
        .map_err(|err| format!("Error generando GC X11: {err}"))?;

    let event_mask = EventMask::EXPOSURE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::POINTER_MOTION;

    let win_aux = CreateWindowAux::new()
        .background_pixel(screen.black_pixel)
        .override_redirect(1)
        .event_mask(event_mask);

    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        screen.root,
        0,
        0,
        screen.width_in_pixels,
        screen.height_in_pixels,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &win_aux,
    )
    .map_err(|err| format!("Error creando ventana X11: {err}"))?;

    conn.create_gc(gc, win, &Default::default())
        .map_err(|err| format!("Error creando GC X11: {err}"))?;
    conn.map_window(win)
        .map_err(|err| format!("Error mapeando ventana X11: {err}"))?;
    conn.flush()
        .map_err(|err| format!("Error en flush X11: {err}"))?;

    // Reintentar captura breve por si un atajo de teclado aún mantiene el grab.
    grab_inputs(&conn, win)?;

    let mut session = LockSession::new(width, height, greeter_mode);
    let mut pixels = vec![0u32; (width * height) as usize];
    let mut byte_buf = vec![0u8; pixels.len() * 4];
    let max_req_bytes = conn.maximum_request_bytes();

    let mut last_frame = Instant::now();
    loop {
        while let Some(ev) = conn
            .poll_for_event()
            .map_err(|err| format!("Error leyendo eventos X11: {err}"))?
        {
            match ev {
                Event::KeyPress(k) => {
                    let evdev = (k.detail as u32).saturating_sub(8);
                    if session.handle_key(evdev, true, k.state.contains(KeyButMask::CONTROL))
                        == KeyAction::Unlocked
                    {
                        cleanup(&conn, win, gc);
                        return Ok(());
                    }
                }
                Event::KeyRelease(k) => {
                    let evdev = (k.detail as u32).saturating_sub(8);
                    let _ = session.handle_evdev_key(evdev, false);
                }
                Event::ButtonPress(b) if b.detail == 1 => {
                    if session.handle_click(width, height, b.event_x as f32, b.event_y as f32)
                        == KeyAction::Unlocked
                    {
                        cleanup(&conn, win, gc);
                        return Ok(());
                    }
                }
                Event::ButtonPress(_) | Event::MotionNotify(_) => {
                    session.wake_prompt();
                }
                _ => {}
            }
        }

        let now = Instant::now();
        let dt = now.duration_since(last_frame).as_secs_f32();
        last_frame = now;

        session.render(width, height, &mut pixels, dt);
        put_image_chunked(
            &conn,
            win,
            gc,
            screen.root_depth,
            width,
            height,
            &pixels,
            &mut byte_buf,
            max_req_bytes,
        )?;

        thread::sleep(Duration::from_millis(16));
    }
}

fn grab_inputs(conn: &impl Connection, win: u32) -> Result<(), String> {
    let mut kbd_ok = false;
    let mut ptr_ok = false;

    for _ in 0..25 {
        if !kbd_ok {
            if let Ok(cookie) = conn.grab_keyboard(
                false,
                win,
                x11rb::CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            ) {
                if let Ok(reply) = cookie.reply() {
                    kbd_ok = reply.status == GrabStatus::SUCCESS;
                }
            }
        }
        if !ptr_ok {
            if let Ok(cookie) = conn.grab_pointer(
                false,
                win,
                EventMask::BUTTON_PRESS | EventMask::POINTER_MOTION,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                win,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            ) {
                if let Ok(reply) = cookie.reply() {
                    ptr_ok = reply.status == GrabStatus::SUCCESS;
                }
            }
        }
        if kbd_ok && ptr_ok {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }

    Err("No se pudo capturar teclado/ratón en X11".to_string())
}

#[allow(clippy::too_many_arguments)]
fn put_image_chunked(
    conn: &impl Connection,
    win: u32,
    gc: u32,
    depth: u8,
    width: u32,
    height: u32,
    pixels: &[u32],
    byte_buf: &mut [u8],
    max_req_bytes: usize,
) -> Result<(), String> {
    for (dst, &px) in byte_buf
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(pixels.iter())
    {
        *dst = px.to_le_bytes();
    }

    let row_bytes = (width as usize) * 4;
    let usable_bytes = max_req_bytes.saturating_sub(64).max(row_bytes);
    let rows_per_chunk = (usable_bytes / row_bytes).max(1).min(height as usize);

    let mut y = 0usize;
    while y < height as usize {
        let chunk_rows = rows_per_chunk.min(height as usize - y);
        let start = y * row_bytes;
        let end = start + chunk_rows * row_bytes;
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            win,
            gc,
            width as u16,
            chunk_rows as u16,
            0,
            y as i16,
            0,
            depth,
            &byte_buf[start..end],
        )
        .map_err(|err| format!("Error enviando frame X11: {err}"))?;
        y += chunk_rows;
    }
    conn.flush()
        .map_err(|err| format!("Error en flush X11: {err}"))?;
    Ok(())
}

fn cleanup(conn: &impl Connection, win: u32, gc: u32) {
    let _ = conn.ungrab_pointer(x11rb::CURRENT_TIME);
    let _ = conn.ungrab_keyboard(x11rb::CURRENT_TIME);
    let _ = conn.free_gc(gc);
    let _ = conn.destroy_window(win);
    let _ = conn.flush();
}
