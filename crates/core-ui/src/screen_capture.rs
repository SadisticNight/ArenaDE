#![forbid(unsafe_code)]

//! Native in-memory screen/region capture for Wayland (`ext-image-copy-capture-v1`,
//! `zwlr-screencopy-unstable-v1`) and KWin (`ScreenShot2` D-Bus + `org.arenade.KWinShot` fallback).

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use smithay_client_toolkit::{
    globals::GlobalData,
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_registry, wl_shm},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1 as ext_source,
        ext_output_image_capture_source_manager_v1 as ext_output_src,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1 as ext_frame,
        ext_image_copy_capture_manager_v1 as ext_copy_mgr,
        ext_image_copy_capture_session_v1 as ext_session,
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as wlr_frame, zwlr_screencopy_manager_v1 as wlr_screencopy_mgr,
};
use zbus::blocking::{connection::Builder, Proxy as DbusProxy};
use zbus::zvariant::{OwnedFd, OwnedValue, Value};

pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
const CAPTURE_WAIT: Duration = Duration::from_secs(3);
const KWIN_WAIT: Duration = Duration::from_secs(2);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CaptureRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone)]
struct OutputEntry {
    proxy: wl_output::WlOutput,
    x: i32,
    y: i32,
    mode_w: u32,
    mode_h: u32,
    logical_w: Option<u32>,
    logical_h: Option<u32>,
    transform: u32,
}

impl OutputEntry {
    fn logical_size(&self) -> (u32, u32) {
        if let (Some(w), Some(h)) = (self.logical_w, self.logical_h) {
            if w > 0 && h > 0 {
                return (w, h);
            }
        }
        if self.transform % 2 == 1 {
            (self.mode_h, self.mode_w)
        } else {
            (self.mode_w, self.mode_h)
        }
    }
}

#[derive(Default)]
struct CaptureState {
    shm: Option<Shm>,
    outputs: Vec<OutputEntry>,
    capture_token: u64,
    width: u32,
    height: u32,
    stride: u32,
    format: Option<wl_shm::Format>,
    constraints: bool,
    ready: bool,
    failed: bool,
    y_invert: bool,
    transform: u32,
    wlr_needs_buffer_done: bool,
}

pub fn transform_to_code(t: wl_output::Transform) -> u32 {
    match t {
        wl_output::Transform::Normal => 0,
        wl_output::Transform::_90 => 1,
        wl_output::Transform::_180 => 2,
        wl_output::Transform::_270 => 3,
        wl_output::Transform::Flipped => 4,
        wl_output::Transform::Flipped90 => 5,
        wl_output::Transform::Flipped180 => 6,
        wl_output::Transform::Flipped270 => 7,
        _ => 0,
    }
}

pub fn is_supported_shm_format(f: wl_shm::Format) -> bool {
    matches!(
        f,
        wl_shm::Format::Argb8888
            | wl_shm::Format::Xrgb8888
            | wl_shm::Format::Abgr8888
            | wl_shm::Format::Xbgr8888
    )
}

#[derive(Copy, Clone)]
pub struct ShmFrameDesc {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: wl_shm::Format,
    pub transform: u32,
    pub y_invert: bool,
}

pub fn shm_to_pixmap(
    raw: &[u8],
    desc: ShmFrameDesc,
    crop: Option<CaptureRect>,
) -> Result<Pixmap, String> {
    let ShmFrameDesc {
        width,
        height,
        stride,
        format,
        transform,
        y_invert,
    } = desc;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "Invalid Wayland capture width".to_string())?;
    if width == 0 || height == 0 || stride < row_bytes {
        return Err("Invalid Wayland capture dimensions".to_string());
    }
    let needed = (stride as usize)
        .checked_mul(height as usize)
        .filter(|&len| len <= raw.len() && len <= MAX_CAPTURE_BYTES)
        .ok_or_else(|| "Truncated or oversized Wayland capture buffer".to_string())?;
    let _ = needed;

    let rotated = transform % 2 == 1;
    let (logical_w, logical_h) = if rotated {
        (height, width)
    } else {
        (width, height)
    };

    let (crop_x, crop_y, out_w, out_h) = match crop {
        Some(sel) => {
            let x0 = sel.x.max(0) as u32;
            let y0 = sel.y.max(0) as u32;
            if x0 >= logical_w || y0 >= logical_h {
                return Err("Selected capture region is outside output bounds".to_string());
            }
            let cw = sel.w.min(logical_w - x0);
            let ch = sel.h.min(logical_h - y0);
            if cw == 0 || ch == 0 {
                return Err("Selected capture region is empty".to_string());
            }
            (x0, y0, cw, ch)
        }
        None => (0, 0, logical_w, logical_h),
    };

    let is_rgba_order = matches!(format, wl_shm::Format::Abgr8888 | wl_shm::Format::Xbgr8888);
    let is_opaque = matches!(format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Xbgr8888);

    let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for dy in 0..out_h {
        let ly = crop_y + dy;
        for dx in 0..out_w {
            let lx = crop_x + dx;
            let (mut sx, mut sy) = match transform % 4 {
                1 => (width - 1 - ly, lx),
                2 => (width - 1 - lx, height - 1 - ly),
                3 => (ly, height - 1 - lx),
                _ => (lx, ly),
            };
            if transform >= 4 {
                sx = width - 1 - sx;
            }
            if y_invert {
                sy = height - 1 - sy;
            }
            let src_off = (sy as usize) * (stride as usize) + (sx as usize) * 4;
            let dst_off = ((dy as usize) * (out_w as usize) + (dx as usize)) * 4;
            let s = &raw[src_off..src_off + 4];
            let d = &mut rgba[dst_off..dst_off + 4];
            let (r, g, b, a) = if is_rgba_order {
                (s[0], s[1], s[2], if is_opaque { 255 } else { s[3] })
            } else {
                (s[2], s[1], s[0], if is_opaque { 255 } else { s[3] })
            };
            d[0] = r.min(a);
            d[1] = g.min(a);
            d[2] = b.min(a);
            d[3] = a;
        }
    }

    let size =
        IntSize::from_wh(out_w, out_h).ok_or_else(|| "Invalid Wayland Pixmap size".to_string())?;
    Pixmap::from_vec(rgba, size).ok_or_else(|| "Pixmap::from_vec failed".to_string())
}

fn pump_until(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    done: impl Fn(&CaptureState) -> bool,
) -> Result<bool, String> {
    let deadline = Instant::now() + CAPTURE_WAIT;
    loop {
        queue
            .dispatch_pending(state)
            .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        if done(state) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        conn.flush()
            .map_err(|e| format!("Wayland flush failed: {e}"))?;
        if let Some(guard) = queue.prepare_read() {
            let backend = conn.backend();
            let fd = backend.poll_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(n) if n > 0 => {
                    guard
                        .read()
                        .map_err(|e| format!("Wayland read failed: {e}"))?;
                }
                Ok(_) => {}
                Err(e) => return Err(format!("Wayland poll failed: {e}")),
            }
        }
    }
}

fn capture_ext_source(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    copy_mgr: &ext_copy_mgr::ExtImageCopyCaptureManagerV1,
    source: &ext_source::ExtImageCaptureSourceV1,
    fallback_transform: u32,
    crop: Option<CaptureRect>,
) -> Result<Pixmap, String> {
    let qh = queue.handle();
    state.capture_token = state.capture_token.wrapping_add(1);
    let token = state.capture_token;
    state.width = 0;
    state.height = 0;
    state.format = None;
    state.constraints = false;
    state.ready = false;
    state.failed = false;
    state.y_invert = false;
    state.transform = fallback_transform;

    let session = copy_mgr.create_session(source, ext_copy_mgr::Options::empty(), &qh, token);
    let got_constraints = pump_until(conn, queue, state, |s| s.constraints || s.failed)?;
    if !got_constraints || state.failed {
        session.destroy();
        let _ = conn.flush();
        return Err("ext-image-copy-capture session failed before constraints".to_string());
    }

    let (w, h) = (state.width, state.height);
    let stride = w
        .checked_mul(4)
        .ok_or_else(|| "Capture width overflow".to_string())?;
    let len = (stride as usize)
        .checked_mul(h as usize)
        .filter(|&len| len > 0 && len <= MAX_CAPTURE_BYTES)
        .ok_or_else(|| "Invalid ext-image-copy-capture buffer size".to_string())?;
    let format = state
        .format
        .ok_or_else(|| "No supported wl_shm format offered by compositor".to_string())?;
    let shm = state
        .shm
        .as_ref()
        .ok_or_else(|| "wl_shm unavailable".to_string())?;
    let mut pool = SlotPool::new(len, shm).map_err(|e| format!("wl_shm SlotPool failed: {e}"))?;
    let (buffer, _) = pool
        .create_buffer(w as i32, h as i32, stride as i32, format)
        .map_err(|e| format!("wl_shm create_buffer failed: {e}"))?;

    let frame = session.create_frame(&qh, token);
    frame.attach_buffer(buffer.wl_buffer());
    frame.damage_buffer(0, 0, w as i32, h as i32);
    frame.capture();

    let got_frame = pump_until(conn, queue, state, |s| s.ready || s.failed)?;
    let result = if got_frame && state.ready {
        let raw = pool
            .canvas(&buffer)
            .ok_or_else(|| "Unable to read wl_shm capture canvas".to_string())?;
        shm_to_pixmap(
            raw,
            ShmFrameDesc {
                width: w,
                height: h,
                stride,
                format,
                transform: state.transform,
                y_invert: false,
            },
            crop,
        )
    } else {
        Err("ext-image-copy-capture frame timed out or failed".to_string())
    };
    frame.destroy();
    session.destroy();
    let _ = conn.flush();
    result
}

fn capture_wlr_screencopy_output(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    mgr: &wlr_screencopy_mgr::ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    output_transform: u32,
    region: Option<CaptureRect>,
) -> Result<Pixmap, String> {
    let qh = queue.handle();
    state.capture_token = state.capture_token.wrapping_add(1);
    let token = state.capture_token;
    state.width = 0;
    state.height = 0;
    state.stride = 0;
    state.format = None;
    state.ready = false;
    state.failed = false;
    state.y_invert = false;
    state.transform = output_transform;
    state.wlr_needs_buffer_done = mgr.version() >= 3;

    let mut used_region_request = false;
    let frame = if let Some(r) = region {
        if r.x >= 0 && r.y >= 0 {
            used_region_request = true;
            mgr.capture_output_region(0, output, r.x, r.y, r.w as i32, r.h as i32, &qh, token)
        } else {
            mgr.capture_output(0, output, &qh, token)
        }
    } else {
        mgr.capture_output(0, output, &qh, token)
    };

    let got_buf = pump_until(conn, queue, state, |s| {
        s.failed || (s.format.is_some() && (!s.wlr_needs_buffer_done || s.constraints))
    })?;
    if !got_buf || state.failed {
        frame.destroy();
        let _ = conn.flush();
        return Err("wlr-screencopy buffer negotiation failed".to_string());
    }

    let (w, h, stride) = (state.width, state.height, state.stride);
    let format = state
        .format
        .ok_or_else(|| "No supported wl_shm format from wlr-screencopy".to_string())?;
    let len = (stride as usize)
        .checked_mul(h as usize)
        .filter(|&len| len > 0 && len <= MAX_CAPTURE_BYTES)
        .ok_or_else(|| "Invalid wlr-screencopy buffer size".to_string())?;
    let shm = state
        .shm
        .as_ref()
        .ok_or_else(|| "wl_shm unavailable".to_string())?;
    let mut pool = SlotPool::new(len, shm).map_err(|e| format!("wl_shm SlotPool failed: {e}"))?;
    let (buffer, _) = pool
        .create_buffer(w as i32, h as i32, stride as i32, format)
        .map_err(|e| format!("wl_shm create_buffer failed: {e}"))?;

    frame.copy(buffer.wl_buffer());
    let got_ready = pump_until(conn, queue, state, |s| s.ready || s.failed)?;
    let crop = if used_region_request { None } else { region };
    let result = if got_ready && state.ready {
        let raw = pool
            .canvas(&buffer)
            .ok_or_else(|| "Unable to read wlr-screencopy canvas".to_string())?;
        shm_to_pixmap(
            raw,
            ShmFrameDesc {
                width: w,
                height: h,
                stride,
                format,
                transform: 0,
                y_invert: state.y_invert,
            },
            crop,
        )
    } else {
        Err("wlr-screencopy frame failed or timed out".to_string())
    };
    frame.destroy();
    let _ = conn.flush();
    result
}

fn scale_crop_to_pixmap(rect: CaptureRect, logical_size: (u32, u32), pm: &Pixmap) -> CaptureRect {
    let (lw, lh) = logical_size;
    if lw == 0 || lh == 0 || (lw == pm.width() && lh == pm.height()) {
        return rect;
    }
    let sx = pm.width() as f64 / lw as f64;
    let sy = pm.height() as f64 / lh as f64;
    CaptureRect {
        x: ((rect.x as f64) * sx).round() as i32,
        y: ((rect.y as f64) * sy).round() as i32,
        w: (((rect.w as f64) * sx).round() as u32).max(1),
        h: (((rect.h as f64) * sy).round() as u32).max(1),
    }
}

fn crop_pixmap(pm: &Pixmap, rect: CaptureRect) -> Result<Pixmap, String> {
    let x0 = rect.x.max(0) as u32;
    let y0 = rect.y.max(0) as u32;
    if x0 >= pm.width() || y0 >= pm.height() {
        return Err("Capture region outside workspace bounds".to_string());
    }
    let cw = rect.w.min(pm.width() - x0);
    let ch = rect.h.min(pm.height() - y0);
    if cw == 0 || ch == 0 {
        return Err("Empty capture region".to_string());
    }
    let mut out = Pixmap::new(cw, ch).ok_or_else(|| "Pixmap::new crop failed".to_string())?;
    let src = pm.data();
    let dst = out.data_mut();
    let src_stride = pm.width() as usize * 4;
    let dst_stride = cw as usize * 4;
    for row in 0..ch as usize {
        let s_off = (y0 as usize + row) * src_stride + (x0 as usize) * 4;
        let d_off = row * dst_stride;
        dst[d_off..d_off + dst_stride].copy_from_slice(&src[s_off..s_off + dst_stride]);
    }
    Ok(out)
}

fn composite_outputs(entries: &[(OutputEntry, Pixmap)]) -> Result<Pixmap, String> {
    if entries.len() == 1 {
        let (_, pm) = &entries[0];
        let mut copy =
            Pixmap::new(pm.width(), pm.height()).ok_or_else(|| "Pixmap::new failed".to_string())?;
        copy.data_mut().copy_from_slice(pm.data());
        return Ok(copy);
    }
    let min_x = entries.iter().map(|(o, _)| o.x).min().unwrap_or(0);
    let min_y = entries.iter().map(|(o, _)| o.y).min().unwrap_or(0);
    let max_x = entries
        .iter()
        .map(|(o, pm)| o.x + pm.width() as i32)
        .max()
        .unwrap_or(1);
    let max_y = entries
        .iter()
        .map(|(o, pm)| o.y + pm.height() as i32)
        .max()
        .unwrap_or(1);
    let total_w = (max_x - min_x).max(1) as u32;
    let total_h = (max_y - min_y).max(1) as u32;
    let mut canvas = Pixmap::new(total_w, total_h)
        .ok_or_else(|| "Workspace Pixmap allocation failed".to_string())?;
    let paint = PixmapPaint::default();
    for (out, pm) in entries {
        canvas.draw_pixmap(
            out.x - min_x,
            out.y - min_y,
            pm.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }
    Ok(canvas)
}

pub fn capture_outputs_pixmap(region: Option<CaptureRect>) -> Result<Pixmap, String> {
    let conn =
        Connection::connect_to_env().map_err(|e| format!("Wayland connection failed: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<CaptureState>(&conn).map_err(|e| format!("Wayland init: {e}"))?;
    let qh = queue.handle();

    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm bind failed: {e}"))?;
    let mut state = CaptureState {
        shm: Some(shm),
        ..CaptureState::default()
    };

    let xdg_out_mgr: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();
    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == "wl_output" {
                let ver = g.version.min(4);
                let out: wl_output::WlOutput = globals.registry().bind(g.name, ver, &qh, g.name);
                if let Some(ref mgr) = xdg_out_mgr {
                    let _ = mgr.get_xdg_output(&out, &qh, g.name);
                }
                state.outputs.push(OutputEntry {
                    proxy: out,
                    x: 0,
                    y: 0,
                    mode_w: 0,
                    mode_h: 0,
                    logical_w: None,
                    logical_h: None,
                    transform: 0,
                });
            }
        }
    });

    if state.outputs.is_empty() {
        return Err("No Wayland wl_output globals available".to_string());
    }
    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);

    let ext_out_src: Option<ext_output_src::ExtOutputImageCaptureSourceManagerV1> =
        globals.bind(&qh, 1..=1, ()).ok();
    let ext_copy: Option<ext_copy_mgr::ExtImageCopyCaptureManagerV1> =
        globals.bind(&qh, 1..=1, ()).ok();
    let wlr_sc: Option<wlr_screencopy_mgr::ZwlrScreencopyManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();

    let outputs = state.outputs.clone();

    if let (Some(src_mgr), Some(copy_mgr)) = (&ext_out_src, &ext_copy) {
        if let Some(rect) = region {
            if outputs.len() == 1 {
                let out = &outputs[0];
                let source = src_mgr.create_source(&out.proxy, &qh, ());
                let pm = capture_ext_source(
                    &conn,
                    &mut queue,
                    &mut state,
                    copy_mgr,
                    &source,
                    out.transform,
                    None,
                );
                source.destroy();
                if let Ok(pm) = pm {
                    let scaled = scale_crop_to_pixmap(rect, out.logical_size(), &pm);
                    return crop_pixmap(&pm, scaled);
                }
            }
        }

        let mut captured = Vec::with_capacity(outputs.len());
        let mut ext_ok = true;
        for out in &outputs {
            let source = src_mgr.create_source(&out.proxy, &qh, ());
            let res = capture_ext_source(
                &conn,
                &mut queue,
                &mut state,
                copy_mgr,
                &source,
                out.transform,
                None,
            );
            source.destroy();
            match res {
                Ok(pm) => captured.push((out.clone(), pm)),
                Err(_) => {
                    ext_ok = false;
                    break;
                }
            }
        }
        if ext_ok && !captured.is_empty() {
            let full = composite_outputs(&captured)?;
            return match region {
                Some(rect) => {
                    let min_x = captured.iter().map(|(o, _)| o.x).min().unwrap_or(0);
                    let min_y = captured.iter().map(|(o, _)| o.y).min().unwrap_or(0);
                    let adj = CaptureRect {
                        x: rect.x - min_x,
                        y: rect.y - min_y,
                        w: rect.w,
                        h: rect.h,
                    };
                    crop_pixmap(&full, adj)
                }
                None => Ok(full),
            };
        }
    }

    if let Some(sc_mgr) = &wlr_sc {
        if let Some(rect) = region {
            if let Some(out) = outputs.iter().find(|o| {
                let (lw, lh) = o.logical_size();
                rect.x >= o.x
                    && rect.y >= o.y
                    && (rect.x + rect.w as i32) <= (o.x + lw as i32)
                    && (rect.y + rect.h as i32) <= (o.y + lh as i32)
            }) {
                let local = CaptureRect {
                    x: rect.x - out.x,
                    y: rect.y - out.y,
                    w: rect.w,
                    h: rect.h,
                };
                if let Ok(pm) = capture_wlr_screencopy_output(
                    &conn,
                    &mut queue,
                    &mut state,
                    sc_mgr,
                    &out.proxy,
                    out.transform,
                    Some(local),
                ) {
                    return Ok(pm);
                }
            }
        }

        let mut captured = Vec::with_capacity(outputs.len());
        for out in &outputs {
            let pm = capture_wlr_screencopy_output(
                &conn,
                &mut queue,
                &mut state,
                sc_mgr,
                &out.proxy,
                out.transform,
                None,
            )?;
            captured.push((out.clone(), pm));
        }
        let full = composite_outputs(&captured)?;
        return match region {
            Some(rect) => {
                let min_x = captured.iter().map(|(o, _)| o.x).min().unwrap_or(0);
                let min_y = captured.iter().map(|(o, _)| o.y).min().unwrap_or(0);
                crop_pixmap(
                    &full,
                    CaptureRect {
                        x: rect.x - min_x,
                        y: rect.y - min_y,
                        w: rect.w,
                        h: rect.h,
                    },
                )
            }
            None => Ok(full),
        };
    }

    Err("compositor does not expose ext-image-copy-capture-v1 or wlr-screencopy-v1".to_string())
}

fn meta_u32(meta: &HashMap<String, OwnedValue>, key: &str) -> Option<u32> {
    let val = meta.get(key)?;
    if let Ok(v) = u32::try_from(val.clone()) {
        return Some(v);
    }
    if let Ok(v) = i32::try_from(val.clone()) {
        return u32::try_from(v).ok();
    }
    None
}

fn kwin_pixels_to_pixmap(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
) -> Result<Pixmap, String> {
    if width == 0 || height == 0 || stride < width * 4 {
        return Err("Invalid KWin screenshot dimensions".to_string());
    }
    let needed = (stride as usize) * (height as usize);
    if raw.len() < needed {
        return Err("Truncated KWin screenshot buffer".to_string());
    }

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    let is_rgba_order = matches!(format, 16..=18);
    let is_opaque = matches!(format, 4 | 16);
    let is_straight_alpha = matches!(format, 5 | 17);

    for y in 0..height as usize {
        let row_src = &raw[y * stride as usize..y * stride as usize + (width as usize) * 4];
        let row_dst = &mut rgba[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
        for x in 0..width as usize {
            let s = &row_src[x * 4..x * 4 + 4];
            let d = &mut row_dst[x * 4..x * 4 + 4];
            let (r, g, b, a) = if is_rgba_order {
                (s[0], s[1], s[2], if is_opaque { 255 } else { s[3] })
            } else {
                (s[2], s[1], s[0], if is_opaque { 255 } else { s[3] })
            };
            if is_straight_alpha && a < 255 {
                let a16 = a as u16;
                d[0] = ((r as u16 * a16 + 127) / 255) as u8;
                d[1] = ((g as u16 * a16 + 127) / 255) as u8;
                d[2] = ((b as u16 * a16 + 127) / 255) as u8;
                d[3] = a;
            } else {
                d[0] = r.min(a);
                d[1] = g.min(a);
                d[2] = b.min(a);
                d[3] = a;
            }
        }
    }

    let size =
        IntSize::from_wh(width, height).ok_or_else(|| "Invalid KWin Pixmap size".to_string())?;
    Pixmap::from_vec(rgba, size).ok_or_else(|| "Pixmap::from_vec failed".to_string())
}

/// Captures an area directly in memory via `org.kde.KWin.ScreenShot2` without PNG encoding.
pub fn capture_kwin_dbus_area_pixmap(rect: CaptureRect) -> Result<Pixmap, String> {
    let conn = Builder::session()
        .and_then(|builder| builder.method_timeout(KWIN_WAIT).build())
        .map_err(|e| format!("D-Bus session error: {e}"))?;
    let proxy = DbusProxy::new(
        &conn,
        "org.kde.KWin",
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
    )
    .map_err(|e| format!("ScreenShot2 proxy error: {e}"))?;

    let (mut reader, writer) =
        UnixStream::pair().map_err(|e| format!("UnixStream::pair error: {e}"))?;
    reader
        .set_read_timeout(Some(KWIN_WAIT))
        .map_err(|e| format!("screenshot pipe timeout error: {e}"))?;
    let fd = OwnedFd::from(std::os::fd::OwnedFd::from(writer));
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("include-cursor", Value::from(false));
    options.insert("include-decoration", Value::from(true));
    options.insert("native-resolution", Value::from(true));

    let meta: HashMap<String, OwnedValue> = proxy
        .call(
            "CaptureArea",
            &(rect.x, rect.y, rect.w, rect.h, options, fd),
        )
        .map_err(|e| format!("CaptureArea failed: {e}"))?;

    let width = meta_u32(&meta, "width").ok_or_else(|| "missing width".to_string())?;
    let height = meta_u32(&meta, "height").ok_or_else(|| "missing height".to_string())?;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "Invalid KWin screenshot width".to_string())?;
    let stride = meta_u32(&meta, "stride").unwrap_or(row_bytes);
    let format = meta_u32(&meta, "format").unwrap_or(6);
    let len = (stride as usize)
        .checked_mul(height as usize)
        .filter(|&len| len <= MAX_CAPTURE_BYTES)
        .filter(|_| width > 0 && height > 0 && stride >= row_bytes)
        .ok_or_else(|| "Invalid or oversized KWin screenshot buffer".to_string())?;

    let mut raw = vec![0; len];
    reader
        .read_exact(&mut raw)
        .map_err(|e| format!("read screenshot pipe failed: {e}"))?;
    kwin_pixels_to_pixmap(&raw, width, height, stride, format)
}

fn call_arenade_kwin_shot_area(
    rect: CaptureRect,
    out_path: &std::path::Path,
) -> Result<(), String> {
    let conn = Builder::session()
        .and_then(|builder| builder.method_timeout(KWIN_WAIT).build())
        .map_err(|e| format!("D-Bus session error: {e}"))?;
    let proxy = DbusProxy::new(
        &conn,
        "org.arenade.KWinShot",
        "/Shot",
        "org.arenade.KWinShot",
    )
    .map_err(|e| format!("KWinShot proxy error: {e}"))?;
    let out_str = out_path.to_string_lossy().into_owned();
    let ok: bool = proxy
        .call(
            "CaptureArea",
            &(
                rect.x,
                rect.y,
                rect.w as i32,
                rect.h as i32,
                out_str.as_str(),
            ),
        )
        .map_err(|e| format!("KWinShot CaptureArea failed: {e}"))?;
    if ok && out_path.metadata().is_ok_and(|m| m.len() > 0) {
        Ok(())
    } else {
        Err("KWinShot returned false".to_string())
    }
}

/// Fallback for KWin in `KWIN_COMPOSE=Q` mode via `org.arenade.KWinShot` without spawning `rx-shot`.
pub fn capture_arenade_kwin_shot_area_pixmap(rect: CaptureRect) -> Result<Pixmap, String> {
    let file = tempfile::Builder::new()
        .prefix("arenade-backdrop-")
        .suffix(".png")
        .tempfile_in(
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir),
        )
        .map_err(|e| format!("tempfile failed: {e}"))?;

    let res = match call_arenade_kwin_shot_area(rect, file.path()) {
        Ok(()) => Ok(()),
        Err(err) if err.contains("ServiceUnknown") || err.contains("NameHasNoOwner") => {
            if let Ok(conn) =
                Builder::session().and_then(|builder| builder.method_timeout(KWIN_WAIT).build())
            {
                if let Ok(effects_proxy) =
                    DbusProxy::new(&conn, "org.kde.KWin", "/Effects", "org.kde.kwin.Effects")
                {
                    let _ = effects_proxy.call::<_, _, bool>("loadEffect", &("arenade_shot",));
                    call_arenade_kwin_shot_area(rect, file.path())
                } else {
                    Err(err)
                }
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    };
    res?;

    let mut header = [0u8; 24];
    std::fs::File::open(file.path())
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|e| format!("read header failed: {e}"))?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("Invalid PNG header from KWinShot".to_string());
    }
    let w = u32::from_be_bytes(header[16..20].try_into().map_err(|_| "bad width")?);
    let h = u32::from_be_bytes(header[20..24].try_into().map_err(|_| "bad height")?);
    if w.checked_mul(h).is_none_or(|px| px > 4_194_304) {
        return Err("Oversized PNG from KWinShot".to_string());
    }
    Pixmap::load_png(file.path()).map_err(|e| format!("Pixmap::load_png failed: {e}"))
}

impl ShmHandler for CaptureState {
    fn shm_state(&mut self) -> &mut Shm {
        self.shm.as_mut().expect("wl_shm bound")
    }
}

impl Dispatch<wl_shm::WlShm, GlobalData> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, wayland_client::globals::GlobalListContents>
    for CaptureState
{
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, u32> for CaptureState {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.outputs.iter_mut().find(|o| &o.proxy == proxy) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                if entry.logical_w.is_none() {
                    entry.x = x;
                    entry.y = y;
                }
                if let WEnum::Value(t) = transform {
                    entry.transform = transform_to_code(t);
                }
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                entry.mode_w = width.max(0) as u32;
                entry.mode_h = height.max(0) as u32;
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, u32> for CaptureState {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.proxy.data::<u32>().is_some_and(|n| n == name))
        else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                entry.x = x;
                entry.y = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } if width > 0 && height > 0 => {
                entry.logical_w = Some(width as u32);
                entry.logical_h = Some(height as u32);
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_manager_v1::ZxdgOutputManagerV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &zxdg_output_manager_v1::ZxdgOutputManagerV1,
        _: zxdg_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events_unit {
    ($ty:ty) => {
        impl Dispatch<$ty, ()> for CaptureState {
            fn event(
                _: &mut Self,
                _: &$ty,
                _: <$ty as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    };
}

ignore_events_unit!(ext_output_src::ExtOutputImageCaptureSourceManagerV1);
ignore_events_unit!(ext_source::ExtImageCaptureSourceV1);
ignore_events_unit!(ext_copy_mgr::ExtImageCopyCaptureManagerV1);
ignore_events_unit!(wlr_screencopy_mgr::ZwlrScreencopyManagerV1);

impl Dispatch<ext_session::ExtImageCopyCaptureSessionV1, u64> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ext_session::ExtImageCopyCaptureSessionV1,
        event: ext_session::Event,
        token: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *token != state.capture_token {
            return;
        }
        match event {
            ext_session::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
            }
            ext_session::Event::ShmFormat {
                format: WEnum::Value(f),
            } if is_supported_shm_format(f) => {
                if state.format.is_none() || f == wl_shm::Format::Argb8888 {
                    state.format = Some(f);
                }
            }
            ext_session::Event::Done => state.constraints = true,
            ext_session::Event::Stopped => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_frame::ExtImageCopyCaptureFrameV1, u64> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ext_frame::ExtImageCopyCaptureFrameV1,
        event: ext_frame::Event,
        token: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *token != state.capture_token {
            return;
        }
        match event {
            ext_frame::Event::Ready => state.ready = true,
            ext_frame::Event::Failed { .. } => state.failed = true,
            ext_frame::Event::Transform {
                transform: WEnum::Value(t),
            } => state.transform = transform_to_code(t),
            _ => {}
        }
    }
}

impl Dispatch<wlr_frame::ZwlrScreencopyFrameV1, u64> for CaptureState {
    fn event(
        state: &mut Self,
        _: &wlr_frame::ZwlrScreencopyFrameV1,
        event: wlr_frame::Event,
        token: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *token != state.capture_token {
            return;
        }
        match event {
            wlr_frame::Event::Buffer {
                format: WEnum::Value(f),
                width,
                height,
                stride,
            } if is_supported_shm_format(f) => {
                if state.format.is_none() || f == wl_shm::Format::Argb8888 {
                    state.format = Some(f);
                    state.width = width;
                    state.height = height;
                    state.stride = stride;
                }
            }
            wlr_frame::Event::BufferDone => state.constraints = true,
            wlr_frame::Event::Flags {
                flags: WEnum::Value(fl),
            } => state.y_invert = fl.contains(wlr_frame::Flags::YInvert),
            wlr_frame::Event::Ready { .. } => state.ready = true,
            wlr_frame::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_shm_xrgb_and_abgr_buffers_with_y_invert_transform_and_crop() {
        let raw_xrgb = [
            0x10u8, 0x20, 0x30, 0x00, 0x40, 0x50, 0x60, 0x00, // row 0
            0x70, 0x80, 0x90, 0x00, 0xaa, 0xbb, 0xcc, 0x00, // row 1
        ];
        let pm = shm_to_pixmap(
            &raw_xrgb,
            ShmFrameDesc {
                width: 2,
                height: 2,
                stride: 8,
                format: wl_shm::Format::Xrgb8888,
                transform: 0,
                y_invert: true,
            },
            None,
        )
        .expect("xrgb y_invert");
        assert_eq!(
            &pm.data()[0..8],
            &[0x90, 0x80, 0x70, 255, 0xcc, 0xbb, 0xaa, 255]
        );

        let raw_abgr = [
            10, 20, 30, 255, 40, 50, 60, 255, // row 0
            70, 80, 90, 255, 100, 110, 120, 200, // row 1
        ];
        let rotated_crop = shm_to_pixmap(
            &raw_abgr,
            ShmFrameDesc {
                width: 2,
                height: 2,
                stride: 8,
                format: wl_shm::Format::Abgr8888,
                transform: 1,
                y_invert: false,
            },
            Some(CaptureRect {
                x: 1,
                y: 0,
                w: 1,
                h: 2,
            }),
        )
        .expect("abgr transform + crop");
        assert_eq!((rotated_crop.width(), rotated_crop.height()), (1, 2));
        assert_eq!(&rotated_crop.data()[0..4], &[100, 110, 120, 200]);
    }
}
