//! Native Wayland screen & window capture for `rx-portal`.
//!
//! Captures individual windows via `ext-foreign-toplevel-list-v1` +
//! `ext-foreign-toplevel-image-capture-source-manager-v1` + `ext-image-copy-capture-v1`,
//! and monitors via `ext-output-image-capture-source-manager-v1` (with
//! `zwlr-screencopy-unstable-v1` fallback for `labwc 0.9.3`).

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use core_ui::screen_capture::{is_supported_shm_format, MAX_CAPTURE_BYTES};
use core_ui::wayland::{smithay_client_toolkit as sctk, wayland_client as wl};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use sctk::globals::GlobalData;
use sctk::shm::{slot::SlotPool, Shm, ShmHandler};
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1 as ext_handle, ext_foreign_toplevel_list_v1 as ext_list,
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1 as ext_toplevel_src,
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
use wl::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_registry, wl_shm},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const WAIT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEntry {
    pub identifier: String,
    pub app_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputEntry {
    pub name: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    Window {
        identifier: String,
        app_id: String,
        title: String,
    },
    Monitor {
        name: String,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Debug)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Converts a Wayland `wl_shm` buffer into tightly packed `BGRx` (`width * 4` stride).
pub fn shm_to_bgrx(
    src: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
    y_invert: bool,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let Some((row_bytes, total_bytes)) =
        crate::verified::checked_capture_layout(width, height, stride, src.len(), MAX_CAPTURE_BYTES)
    else {
        return Err("Invalid Wayland capture geometry or buffer size".to_string());
    };
    let stride_usize = stride as usize;
    if !is_supported_shm_format(format) {
        return Err(format!("Unsupported wl_shm format: {format:?}"));
    }

    out.resize(total_bytes, 0);
    let is_bgrx_order = matches!(format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888);

    for dy in 0..height as usize {
        let sy = if y_invert {
            height as usize - 1 - dy
        } else {
            dy
        };
        let src_row = &src[sy * stride_usize..sy * stride_usize + row_bytes];
        let dst_row = &mut out[dy * row_bytes..(dy + 1) * row_bytes];

        if is_bgrx_order && !matches!(format, wl_shm::Format::Argb8888) {
            dst_row.copy_from_slice(src_row);
        } else if is_bgrx_order {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        } else {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
struct ExtToplevel {
    handle: ext_handle::ExtForeignToplevelHandleV1,
    identifier: String,
    app_id: String,
    title: String,
}

#[derive(Clone)]
struct WlOutputInfo {
    proxy: wl_output::WlOutput,
    name: String,
    description: String,
    mode_w: u32,
    mode_h: u32,
    logical_w: Option<u32>,
    logical_h: Option<u32>,
}

impl WlOutputInfo {
    fn effective_size(&self) -> (u32, u32) {
        if self.mode_w > 0 && self.mode_h > 0 {
            (self.mode_w, self.mode_h)
        } else {
            (
                self.logical_w.unwrap_or(1280).max(1),
                self.logical_h.unwrap_or(720).max(1),
            )
        }
    }
}

#[derive(Default)]
struct CaptureState {
    shm: Option<Shm>,
    toplevels: Vec<ExtToplevel>,
    outputs: Vec<WlOutputInfo>,
    capture_token: u64,
    width: u32,
    height: u32,
    stride: u32,
    format: Option<wl_shm::Format>,
    constraints: bool,
    ready: bool,
    failed: bool,
    session_stopped: bool,
    y_invert: bool,
}

pub fn enumerate_targets() -> Result<(Vec<WindowEntry>, Vec<OutputEntry>), String> {
    let conn =
        Connection::connect_to_env().map_err(|e| format!("Wayland connection failed: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<CaptureState>(&conn).map_err(|e| format!("Wayland init: {e}"))?;
    let qh = queue.handle();

    let mut state = CaptureState::default();
    let _ext_list: Option<ext_list::ExtForeignToplevelListV1> = globals.bind(&qh, 1..=1, ()).ok();
    let xdg_out_mgr: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();

    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == wl_output::WlOutput::interface().name {
                let ver = g.version.min(4);
                let out: wl_output::WlOutput = globals.registry().bind(g.name, ver, &qh, ());
                let idx = state.outputs.len();
                state.outputs.push(WlOutputInfo {
                    proxy: out.clone(),
                    name: format!("output-{idx}"),
                    description: String::new(),
                    mode_w: 0,
                    mode_h: 0,
                    logical_w: None,
                    logical_h: None,
                });
                if let Some(ref mgr) = xdg_out_mgr {
                    let _ = mgr.get_xdg_output(&out, &qh, idx);
                }
            }
        }
    });

    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);

    let windows = state
        .toplevels
        .iter()
        .filter(|w| w.app_id != "rx-portal" && (!w.app_id.is_empty() || !w.title.is_empty()))
        .map(|w| WindowEntry {
            identifier: w.identifier.clone(),
            app_id: w.app_id.clone(),
            title: w.title.clone(),
        })
        .collect();

    let monitors = state
        .outputs
        .iter()
        .map(|o| {
            let (width, height) = o.effective_size();
            OutputEntry {
                name: o.name.clone(),
                description: o.description.clone(),
                width,
                height,
            }
        })
        .collect();

    Ok((windows, monitors))
}

fn pump_until(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    stop_flag: &AtomicBool,
    done: impl Fn(&CaptureState) -> bool,
) -> Result<bool, String> {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        queue
            .dispatch_pending(state)
            .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        if done(state) {
            return Ok(true);
        }
        if stop_flag.load(Ordering::Relaxed) || Instant::now() >= deadline {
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

pub fn run_capture_loop(
    target: CaptureTarget,
    include_cursor: bool,
    stop_flag: Arc<AtomicBool>,
    mut on_frame: impl FnMut(RawFrame) -> bool,
) -> Result<(), String> {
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

    let _ext_list: Option<ext_list::ExtForeignToplevelListV1> = globals.bind(&qh, 1..=1, ()).ok();
    let xdg_out_mgr: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();

    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == wl_output::WlOutput::interface().name {
                let ver = g.version.min(4);
                let out: wl_output::WlOutput = globals.registry().bind(g.name, ver, &qh, ());
                let idx = state.outputs.len();
                state.outputs.push(WlOutputInfo {
                    proxy: out.clone(),
                    name: format!("output-{idx}"),
                    description: String::new(),
                    mode_w: 0,
                    mode_h: 0,
                    logical_w: None,
                    logical_h: None,
                });
                if let Some(ref mgr) = xdg_out_mgr {
                    let _ = mgr.get_xdg_output(&out, &qh, idx);
                }
            }
        }
    });

    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);

    let copy_mgr: Option<ext_copy_mgr::ExtImageCopyCaptureManagerV1> =
        globals.bind(&qh, 1..=1, ()).ok();

    match target {
        CaptureTarget::Window {
            identifier,
            app_id,
            title,
        } => {
            let toplevel_src: ext_toplevel_src::ExtForeignToplevelImageCaptureSourceManagerV1 =
                globals.bind(&qh, 1..=1, ()).map_err(|_| {
                    "ext-foreign-toplevel-image-capture-source-manager-v1 unavailable".to_string()
                })?;
            let copy_mgr = copy_mgr
                .ok_or_else(|| "ext-image-copy-capture-manager-v1 unavailable".to_string())?;
            let handle = state
                .toplevels
                .iter()
                .find(|w| !identifier.is_empty() && w.identifier == identifier)
                .or_else(|| {
                    state
                        .toplevels
                        .iter()
                        .find(|w| w.app_id == app_id && w.title == title)
                })
                .or_else(|| state.toplevels.iter().find(|w| w.app_id == app_id))
                .map(|w| w.handle.clone())
                .ok_or_else(|| "Selected window is no longer available".to_string())?;

            let source = toplevel_src.create_source(&handle, &qh, ());
            let res = run_ext_session_loop(
                &conn,
                &mut queue,
                &mut state,
                &copy_mgr,
                &source,
                include_cursor,
                &stop_flag,
                &mut on_frame,
            );
            source.destroy();
            let _ = conn.flush();
            res
        }
        CaptureTarget::Monitor { name, .. } => {
            let output = state
                .outputs
                .iter()
                .find(|o| o.name == name)
                .or_else(|| state.outputs.first())
                .map(|o| o.proxy.clone())
                .ok_or_else(|| "No Wayland output available for capture".to_string())?;

            if let (Some(out_src), Some(copy_mgr)) = (
                globals
                    .bind::<ext_output_src::ExtOutputImageCaptureSourceManagerV1, _, _>(
                        &qh,
                        1..=1,
                        (),
                    )
                    .ok(),
                copy_mgr,
            ) {
                let source = out_src.create_source(&output, &qh, ());
                let res = run_ext_session_loop(
                    &conn,
                    &mut queue,
                    &mut state,
                    &copy_mgr,
                    &source,
                    include_cursor,
                    &stop_flag,
                    &mut on_frame,
                );
                source.destroy();
                let _ = conn.flush();
                res
            } else {
                let wlr_mgr: wlr_screencopy_mgr::ZwlrScreencopyManagerV1 = globals
                    .bind(&qh, 1..=3, ())
                    .map_err(|_| "No Wayland screen capture protocol available".to_string())?;
                run_wlr_screencopy_loop(
                    &conn,
                    &mut queue,
                    &mut state,
                    &wlr_mgr,
                    &output,
                    include_cursor,
                    &stop_flag,
                    &mut on_frame,
                )
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ext_session_loop(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    copy_mgr: &ext_copy_mgr::ExtImageCopyCaptureManagerV1,
    source: &ext_source::ExtImageCaptureSourceV1,
    include_cursor: bool,
    stop_flag: &AtomicBool,
    on_frame: &mut impl FnMut(RawFrame) -> bool,
) -> Result<(), String> {
    let qh = queue.handle();
    state.capture_token = state.capture_token.wrapping_add(1);
    let token = state.capture_token;
    state.width = 0;
    state.height = 0;
    state.format = None;
    state.constraints = false;
    state.session_stopped = false;

    let options = if include_cursor {
        ext_copy_mgr::Options::PaintCursors
    } else {
        ext_copy_mgr::Options::empty()
    };
    let session = copy_mgr.create_session(source, options, &qh, token);

    let got = pump_until(conn, queue, state, stop_flag, |s| {
        s.constraints || s.session_stopped
    })?;
    if !got || state.session_stopped {
        session.destroy();
        let _ = conn.flush();
        return Err("ext-image-copy-capture session stopped before constraints".to_string());
    }

    let mut pool_dims = (0u32, 0u32, wl_shm::Format::Xrgb8888);
    let mut pool_opt: Option<(SlotPool, sctk::shm::slot::Buffer)> = None;
    let mut bgrx_buf = Vec::new();

    while !stop_flag.load(Ordering::Relaxed) && !state.session_stopped {
        let frame_start = Instant::now();
        let (w, h) = (state.width, state.height);
        let Some(format) = state.format else {
            break;
        };
        let Some(stride) = w.checked_mul(4) else {
            break;
        };
        let Some(len) = (stride as usize)
            .checked_mul(h as usize)
            .filter(|&len| len > 0 && len <= MAX_CAPTURE_BYTES)
        else {
            break;
        };

        if pool_opt.is_none() || pool_dims != (w, h, format) {
            let shm = state
                .shm
                .as_ref()
                .ok_or_else(|| "wl_shm unavailable".to_string())?;
            let mut pool =
                SlotPool::new(len, shm).map_err(|e| format!("wl_shm SlotPool failed: {e}"))?;
            let (buffer, _) = pool
                .create_buffer(w as i32, h as i32, stride as i32, format)
                .map_err(|e| format!("wl_shm create_buffer failed: {e}"))?;
            pool_dims = (w, h, format);
            pool_opt = Some((pool, buffer));
        }

        let Some((ref mut pool, ref buffer)) = pool_opt else {
            break;
        };

        state.ready = false;
        state.failed = false;
        let frame = session.create_frame(&qh, token);
        frame.attach_buffer(buffer.wl_buffer());
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();

        let got_frame = pump_until(conn, queue, state, stop_flag, |s| {
            s.ready || s.failed || s.session_stopped
        })?;
        if got_frame && state.ready {
            if let Some(raw) = pool.canvas(buffer) {
                if shm_to_bgrx(raw, w, h, stride, format, false, &mut bgrx_buf).is_ok() {
                    let out = RawFrame {
                        width: w,
                        height: h,
                        data: bgrx_buf.clone(),
                    };
                    if !on_frame(out) {
                        frame.destroy();
                        break;
                    }
                }
            }
        }
        frame.destroy();
        let _ = conn.flush();

        if let Some(rem) = FRAME_INTERVAL.checked_sub(frame_start.elapsed()) {
            if !stop_flag.load(Ordering::Relaxed) {
                std::thread::sleep(rem);
            }
        }
    }

    session.destroy();
    let _ = conn.flush();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_wlr_screencopy_loop(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    wlr_mgr: &wlr_screencopy_mgr::ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    include_cursor: bool,
    stop_flag: &AtomicBool,
    on_frame: &mut impl FnMut(RawFrame) -> bool,
) -> Result<(), String> {
    let qh = queue.handle();
    let mut pool_dims = (0u32, 0u32, 0u32, wl_shm::Format::Xrgb8888);
    let mut pool_opt: Option<(SlotPool, sctk::shm::slot::Buffer)> = None;
    let mut bgrx_buf = Vec::new();

    while !stop_flag.load(Ordering::Relaxed) {
        let frame_start = Instant::now();
        state.capture_token = state.capture_token.wrapping_add(1);
        let token = state.capture_token;
        state.width = 0;
        state.height = 0;
        state.stride = 0;
        state.format = None;
        state.constraints = false;
        state.ready = false;
        state.failed = false;
        state.y_invert = false;

        let frame = wlr_mgr.capture_output(i32::from(include_cursor), output, &qh, token);
        let got_info = pump_until(conn, queue, state, stop_flag, |s| {
            s.constraints || s.failed
        })?;
        if !got_info || state.failed {
            frame.destroy();
            let _ = conn.flush();
            break;
        }

        let (w, h, stride) = (state.width, state.height, state.stride);
        let Some(format) = state.format else {
            frame.destroy();
            break;
        };
        let Some(len) = (stride as usize)
            .checked_mul(h as usize)
            .filter(|&len| len > 0 && len <= MAX_CAPTURE_BYTES)
        else {
            frame.destroy();
            break;
        };

        if pool_opt.is_none() || pool_dims != (w, h, stride, format) {
            let shm = state
                .shm
                .as_ref()
                .ok_or_else(|| "wl_shm unavailable".to_string())?;
            let mut pool =
                SlotPool::new(len, shm).map_err(|e| format!("wl_shm SlotPool failed: {e}"))?;
            let (buffer, _) = pool
                .create_buffer(w as i32, h as i32, stride as i32, format)
                .map_err(|e| format!("wl_shm create_buffer failed: {e}"))?;
            pool_dims = (w, h, stride, format);
            pool_opt = Some((pool, buffer));
        }

        let Some((ref mut pool, ref buffer)) = pool_opt else {
            frame.destroy();
            break;
        };

        frame.copy(buffer.wl_buffer());
        let got_frame = pump_until(conn, queue, state, stop_flag, |s| s.ready || s.failed)?;
        if got_frame && state.ready {
            if let Some(raw) = pool.canvas(buffer) {
                if shm_to_bgrx(raw, w, h, stride, format, state.y_invert, &mut bgrx_buf).is_ok() {
                    let out = RawFrame {
                        width: w,
                        height: h,
                        data: bgrx_buf.clone(),
                    };
                    if !on_frame(out) {
                        frame.destroy();
                        break;
                    }
                }
            }
        }
        frame.destroy();
        let _ = conn.flush();

        if let Some(rem) = FRAME_INTERVAL.checked_sub(frame_start.elapsed()) {
            if !stop_flag.load(Ordering::Relaxed) {
                std::thread::sleep(rem);
            }
        }
    }

    Ok(())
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

impl Dispatch<wl_registry::WlRegistry, wl::globals::GlobalListContents> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &wl::globals::GlobalListContents,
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

ignore_events_unit!(ext_toplevel_src::ExtForeignToplevelImageCaptureSourceManagerV1);
ignore_events_unit!(ext_output_src::ExtOutputImageCaptureSourceManagerV1);
ignore_events_unit!(ext_source::ExtImageCaptureSourceV1);
ignore_events_unit!(ext_copy_mgr::ExtImageCopyCaptureManagerV1);
ignore_events_unit!(wlr_screencopy_mgr::ZwlrScreencopyManagerV1);
ignore_events_unit!(zxdg_output_manager_v1::ZxdgOutputManagerV1);

impl Dispatch<wl_output::WlOutput, ()> for CaptureState {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.outputs.iter_mut().find(|o| &o.proxy == proxy) else {
            return;
        };
        match event {
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                out.mode_w = width.max(0) as u32;
                out.mode_h = height.max(0) as u32;
            }
            wl_output::Event::Name { name } => out.name = name,
            wl_output::Event::Description { description } => out.description = description,
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for CaptureState {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.outputs.get_mut(*idx) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                out.logical_w = Some(width.max(0) as u32);
                out.logical_h = Some(height.max(0) as u32);
            }
            zxdg_output_v1::Event::Name { name } => out.name = name,
            zxdg_output_v1::Event::Description { description } => out.description = description,
            _ => {}
        }
    }
}

impl Dispatch<ext_list::ExtForeignToplevelListV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ext_list::ExtForeignToplevelListV1,
        event: ext_list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_list::Event::Toplevel { toplevel } = event {
            state.toplevels.push(ExtToplevel {
                handle: toplevel,
                identifier: String::new(),
                app_id: String::new(),
                title: String::new(),
            });
        }
    }

    wl::event_created_child!(CaptureState, ext_list::ExtForeignToplevelListV1, [
        ext_list::EVT_TOPLEVEL_OPCODE => (ext_handle::ExtForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ext_handle::ExtForeignToplevelHandleV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        proxy: &ext_handle::ExtForeignToplevelHandleV1,
        event: ext_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_handle::Event::Closed) {
            state.toplevels.retain(|w| &w.handle != proxy);
            proxy.destroy();
            return;
        }
        if let Some(w) = state.toplevels.iter_mut().find(|w| &w.handle == proxy) {
            match event {
                ext_handle::Event::Identifier { identifier } => w.identifier = identifier,
                ext_handle::Event::AppId { app_id } => w.app_id = app_id,
                ext_handle::Event::Title { title } => w.title = title,
                _ => {}
            }
        }
    }
}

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
                if state.format.is_none() || f == wl_shm::Format::Xrgb8888 {
                    state.format = Some(f);
                }
            }
            ext_session::Event::Done => state.constraints = true,
            ext_session::Event::Stopped => state.session_stopped = true,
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
                state.format = Some(f);
                state.width = width;
                state.height = height;
                state.stride = stride;
            }
            wlr_frame::Event::BufferDone => state.constraints = true,
            wlr_frame::Event::Flags {
                flags: WEnum::Value(f),
            } => state.y_invert = f.contains(wlr_frame::Flags::YInvert),
            wlr_frame::Event::Ready { .. } => state.ready = true,
            wlr_frame::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}
