#![forbid(unsafe_code)]

//! Native `wl_shm` Wayland screen/region/window capture with zero OpenGL and zero QPainter.
//! Workspace/region capture delegates to `core_ui::screen_capture`; active-window capture uses
//! `ext-image-copy-capture-v1` + `ext-foreign-toplevel-list-v1` / `zwlr-foreign-toplevel-manager-v1`.

use std::path::Path;
use std::time::{Duration, Instant};

use core_ui::screen_capture::{
    is_supported_shm_format, shm_to_pixmap, transform_to_code, CaptureRect, ShmFrameDesc,
};
use core_ui::wayland::{smithay_client_toolkit as sctk, wayland_client as wl};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use sctk::globals::GlobalData;
use sctk::shm::{slot::SlotPool, Shm, ShmHandler};
use tiny_skia::Pixmap;
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1 as ext_handle, ext_foreign_toplevel_list_v1 as ext_list,
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1 as ext_toplevel_src,
        ext_image_capture_source_v1 as ext_source,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1 as ext_frame,
        ext_image_copy_capture_manager_v1 as ext_copy_mgr,
        ext_image_copy_capture_session_v1 as ext_session,
    },
};
use wayland_protocols_plasma::plasma_window_management::client::{
    org_kde_plasma_window::{self, OrgKdePlasmaWindow},
    org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as wlr_handle,
    zwlr_foreign_toplevel_manager_v1 as wlr_toplevel_mgr,
};
use wl::{
    globals::registry_queue_init,
    protocol::{wl_registry, wl_shm},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};

use crate::{SelectionRect, MAX_CAPTURE_BYTES};

const CAPTURE_WAIT: Duration = Duration::from_secs(3);

struct ExtToplevel {
    handle: ext_handle::ExtForeignToplevelHandleV1,
    app_id: String,
    title: String,
}

struct WlrToplevel {
    handle: wlr_handle::ZwlrForeignToplevelHandleV1,
    app_id: String,
    title: String,
    activated: bool,
    minimized: bool,
}

#[derive(Default)]
struct CaptureState {
    shm: Option<Shm>,
    ext_toplevels: Vec<ExtToplevel>,
    wlr_toplevels: Vec<WlrToplevel>,
    capture_token: u64,
    width: u32,
    height: u32,
    format: Option<wl_shm::Format>,
    constraints: bool,
    ready: bool,
    failed: bool,
    transform: u32,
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
    state.transform = 0;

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
            None,
        )
    } else {
        Err("ext-image-copy-capture frame timed out or failed".to_string())
    };
    frame.destroy();
    session.destroy();
    let _ = conn.flush();
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WindowCandidate {
    pub uuid: String,
    pub app_id: String,
    pub title: String,
    pub rect: SelectionRect,
}

#[derive(Default)]
struct PlasmaWinEntry {
    uuid: String,
    app_id: String,
    title: String,
    rect: SelectionRect,
    minimized: bool,
    skip_taskbar: bool,
}

#[derive(Default)]
struct PlasmaWindowListState {
    entries: Vec<PlasmaWinEntry>,
    stacking_order: Vec<String>,
}

impl Dispatch<wl_registry::WlRegistry, wl::globals::GlobalListContents> for PlasmaWindowListState {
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

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for PlasmaWindowListState {
    fn event(
        state: &mut Self,
        wm: &OrgKdePlasmaWindowManagement,
        event: org_kde_plasma_window_management::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            org_kde_plasma_window_management::Event::Window { id } if wm.version() < 13 => {
                let uuid = format!("id:{id}");
                if !state.entries.iter().any(|e| e.uuid == uuid) {
                    state.entries.push(PlasmaWinEntry {
                        uuid: uuid.clone(),
                        ..PlasmaWinEntry::default()
                    });
                }
                let _ = wm.get_window(id, qh, uuid);
            }
            org_kde_plasma_window_management::Event::WindowWithUuid { id: _, uuid } => {
                if !state.entries.iter().any(|e| e.uuid == uuid) {
                    state.entries.push(PlasmaWinEntry {
                        uuid: uuid.clone(),
                        ..PlasmaWinEntry::default()
                    });
                }
                let _ = wm.get_window_by_uuid(uuid.clone(), qh, uuid);
            }
            org_kde_plasma_window_management::Event::StackingOrderUuidChanged { uuids } => {
                state.stacking_order = uuids
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            _ => {}
        }
    }
}

impl Dispatch<OrgKdePlasmaWindow, String> for PlasmaWindowListState {
    fn event(
        state: &mut Self,
        _proxy: &OrgKdePlasmaWindow,
        event: org_kde_plasma_window::Event,
        uuid: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.entries.iter_mut().find(|e| &e.uuid == uuid) else {
            return;
        };
        match event {
            org_kde_plasma_window::Event::TitleChanged { title } => entry.title = title,
            org_kde_plasma_window::Event::AppIdChanged { app_id } => entry.app_id = app_id,
            org_kde_plasma_window::Event::StateChanged { flags } => {
                entry.minimized = (flags & 0x2) != 0;
                entry.skip_taskbar = (flags & 0x1000) != 0;
            }
            org_kde_plasma_window::Event::Geometry {
                x,
                y,
                width,
                height,
            } => {
                entry.rect = SelectionRect {
                    x,
                    y,
                    w: width,
                    h: height,
                };
            }
            org_kde_plasma_window::Event::Unmapped => {
                entry.rect = SelectionRect::default();
            }
            _ => {}
        }
    }
}

pub(crate) fn list_visible_windows() -> Vec<WindowCandidate> {
    let Ok(conn) = Connection::connect_to_env() else {
        return Vec::new();
    };
    let Ok((globals, mut queue)) = registry_queue_init::<PlasmaWindowListState>(&conn) else {
        return Vec::new();
    };
    let qh = queue.handle();
    let Ok(_wm) = globals.bind::<OrgKdePlasmaWindowManagement, _, _>(&qh, 1..=17, ()) else {
        return Vec::new();
    };
    let mut state = PlasmaWindowListState::default();
    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);

    let is_visible = |e: &PlasmaWinEntry| -> bool {
        !e.minimized
            && !e.skip_taskbar
            && e.rect.w > 0
            && e.rect.h > 0
            && !matches!(
                e.app_id.as_str(),
                "rx-shot" | "rx-panel" | "rx-bg" | "rx-notify"
            )
    };

    let mut out = Vec::new();
    for uuid in state.stacking_order.iter().rev() {
        if let Some(e) = state
            .entries
            .iter()
            .find(|e| &e.uuid == uuid && is_visible(e))
        {
            out.push(WindowCandidate {
                uuid: e.uuid.clone(),
                app_id: e.app_id.clone(),
                title: e.title.clone(),
                rect: e.rect,
            });
        }
    }
    for e in &state.entries {
        if is_visible(e) && !out.iter().any(|w| w.uuid == e.uuid) {
            out.push(WindowCandidate {
                uuid: e.uuid.clone(),
                app_id: e.app_id.clone(),
                title: e.title.clone(),
                rect: e.rect,
            });
        }
    }
    out
}

pub(crate) fn capture_workspace_pixmap() -> Result<Pixmap, String> {
    core_ui::screen_capture::capture_outputs_pixmap(None)
}

pub(crate) fn capture_workspace(out_path: &Path) -> Result<(), String> {
    capture_workspace_pixmap()?
        .save_png(out_path)
        .map_err(|e| format!("save_png failed: {e}"))
}

pub(crate) fn capture_region(rect: SelectionRect, out_path: &Path) -> Result<(), String> {
    core_ui::screen_capture::capture_outputs_pixmap(Some(CaptureRect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }))?
    .save_png(out_path)
    .map_err(|e| format!("save_png failed: {e}"))
}

pub(crate) fn capture_active_window(out_path: &Path) -> Result<(), String> {
    let conn =
        Connection::connect_to_env().map_err(|e| format!("Wayland connection failed: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<CaptureState>(&conn).map_err(|e| format!("Wayland init: {e}"))?;
    let qh = queue.handle();

    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm bind failed: {e}"))?;
    let toplevel_src: ext_toplevel_src::ExtForeignToplevelImageCaptureSourceManagerV1 =
        globals.bind(&qh, 1..=1, ()).map_err(|_| {
            "ext-foreign-toplevel-image-capture-source-manager-v1 unavailable".to_string()
        })?;
    let copy_mgr: ext_copy_mgr::ExtImageCopyCaptureManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| "ext-image-copy-capture-manager-v1 unavailable".to_string())?;
    let _ext_list: ext_list::ExtForeignToplevelListV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| "ext-foreign-toplevel-list-v1 unavailable".to_string())?;
    let _wlr_mgr: Option<wlr_toplevel_mgr::ZwlrForeignToplevelManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();

    let mut state = CaptureState {
        shm: Some(shm),
        ..CaptureState::default()
    };
    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);

    let active_wlr = state
        .wlr_toplevels
        .iter()
        .filter(|w| w.app_id != "rx-shot")
        .find(|w| w.activated && !w.minimized)
        .or_else(|| {
            state
                .wlr_toplevels
                .iter()
                .filter(|w| w.app_id != "rx-shot")
                .find(|w| !w.minimized)
        });

    let target_handle = if let Some(wlr) = active_wlr {
        let ordinal = state
            .wlr_toplevels
            .iter()
            .take_while(|other| !std::ptr::eq(*other, wlr))
            .filter(|other| other.app_id == wlr.app_id && other.title == wlr.title)
            .count();
        state
            .ext_toplevels
            .iter()
            .filter(|e| e.app_id == wlr.app_id && e.title == wlr.title)
            .nth(ordinal)
            .or_else(|| {
                state
                    .ext_toplevels
                    .iter()
                    .find(|e| e.app_id == wlr.app_id && e.title == wlr.title)
            })
            .map(|e| e.handle.clone())
    } else {
        let candidates: Vec<_> = state
            .ext_toplevels
            .iter()
            .filter(|e| e.app_id != "rx-shot")
            .collect();
        if candidates.len() == 1 {
            Some(candidates[0].handle.clone())
        } else {
            candidates.last().map(|e| e.handle.clone())
        }
    };

    let Some(handle) = target_handle else {
        return Err("No active Wayland toplevel available for window capture".to_string());
    };

    let source = toplevel_src.create_source(&handle, &qh, ());
    let res = capture_ext_source(&conn, &mut queue, &mut state, &copy_mgr, &source);
    source.destroy();
    let _ = conn.flush();
    let pm = res?;
    pm.save_png(out_path)
        .map_err(|e| format!("save_png failed: {e}"))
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
ignore_events_unit!(ext_source::ExtImageCaptureSourceV1);
ignore_events_unit!(ext_copy_mgr::ExtImageCopyCaptureManagerV1);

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
            state.ext_toplevels.push(ExtToplevel {
                handle: toplevel,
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
            state.ext_toplevels.retain(|w| &w.handle != proxy);
            proxy.destroy();
            return;
        }
        if let Some(w) = state.ext_toplevels.iter_mut().find(|w| &w.handle == proxy) {
            match event {
                ext_handle::Event::AppId { app_id } => w.app_id = app_id,
                ext_handle::Event::Title { title } => w.title = title,
                _ => {}
            }
        }
    }
}

impl Dispatch<wlr_toplevel_mgr::ZwlrForeignToplevelManagerV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &wlr_toplevel_mgr::ZwlrForeignToplevelManagerV1,
        event: wlr_toplevel_mgr::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wlr_toplevel_mgr::Event::Toplevel { toplevel } = event {
            state.wlr_toplevels.push(WlrToplevel {
                handle: toplevel,
                app_id: String::new(),
                title: String::new(),
                activated: false,
                minimized: false,
            });
        }
    }

    wl::event_created_child!(CaptureState, wlr_toplevel_mgr::ZwlrForeignToplevelManagerV1, [
        wlr_toplevel_mgr::EVT_TOPLEVEL_OPCODE => (wlr_handle::ZwlrForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<wlr_handle::ZwlrForeignToplevelHandleV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        proxy: &wlr_handle::ZwlrForeignToplevelHandleV1,
        event: wlr_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wlr_handle::Event::Closed) {
            state.wlr_toplevels.retain(|w| &w.handle != proxy);
            proxy.destroy();
            return;
        }
        if let Some(w) = state.wlr_toplevels.iter_mut().find(|w| &w.handle == proxy) {
            match event {
                wlr_handle::Event::AppId { app_id } => w.app_id = app_id,
                wlr_handle::Event::Title { title } => w.title = title,
                wlr_handle::Event::State { state: raw } => {
                    let mut activated = false;
                    let mut minimized = false;
                    for &chunk in raw.as_chunks::<4>().0 {
                        let v = u32::from_ne_bytes(chunk);
                        if v == wlr_handle::State::Activated as u32 {
                            activated = true;
                        } else if v == wlr_handle::State::Minimized as u32 {
                            minimized = true;
                        }
                    }
                    w.activated = activated;
                    w.minimized = minimized;
                }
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
