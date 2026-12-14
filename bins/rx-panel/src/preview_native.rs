#![forbid(unsafe_code)]

use super::{shrink, Target, MAX_CAPTURE_BYTES};
use core_arena::InlineStr;
use core_ui::wayland::{smithay_client_toolkit as sctk, wayland_client as wl};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use sctk::reexports::protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1 as handle, ext_foreign_toplevel_list_v1 as list,
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1 as source_manager,
        ext_image_capture_source_v1 as source,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as manager,
        ext_image_copy_capture_session_v1 as session,
    },
};
use sctk::{
    globals::GlobalData,
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use wl::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm},
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
};

#[derive(Default)]
struct State {
    shm: Option<Shm>,
    windows: Vec<Window>,
    width: u32,
    height: u32,
    format: Option<wl_shm::Format>,
    capture_token: u64,
    constraints: bool,
    ready: bool,
    failed: bool,
    transform: u32,
}
struct Window {
    handle: handle::ExtForeignToplevelHandleV1,
    app: InlineStr<64>,
    title: InlineStr<96>,
}
pub struct Capture {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    source_manager: source_manager::ExtForeignToplevelImageCaptureSourceManagerV1,
    manager: manager::ExtImageCopyCaptureManagerV1,
}
impl Capture {
    pub fn connect() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, queue) = registry_queue_init::<State>(&conn).ok()?;
        let qh = queue.handle();
        let source_manager = globals.bind(&qh, 1..=1, ()).ok()?;
        let manager = globals.bind(&qh, 1..=1, ()).ok()?;
        let _: list::ExtForeignToplevelListV1 = globals.bind(&qh, 1..=1, ()).ok()?;
        let shm = Shm::bind(&globals, &qh).ok()?;
        let mut capture = Self {
            conn,
            queue,
            state: State {
                shm: Some(shm),
                ..State::default()
            },
            source_manager,
            manager,
        };
        capture.queue.roundtrip(&mut capture.state).ok()?;
        Some(capture)
    }
    fn pump_until(
        &mut self,
        cancel: &AtomicU64,
        generation: u64,
        done: impl Fn(&State) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_millis(1200);
        loop {
            if cancel.load(Ordering::Acquire) != generation || Instant::now() >= deadline {
                return false;
            }
            if self.queue.dispatch_pending(&mut self.state).is_err() {
                return false;
            }
            if done(&self.state) {
                return true;
            }
            if self.conn.flush().is_err() {
                return false;
            }
            if let Some(guard) = self.queue.prepare_read() {
                let backend = self.conn.backend();
                let fd = backend.poll_fd();
                let mut fds = [PollFd::new(&fd, PollFlags::IN)];
                let timeout = Timespec {
                    tv_sec: 0,
                    tv_nsec: 50_000_000,
                };
                match poll(&mut fds, Some(&timeout)) {
                    Ok(n) if n > 0 => {
                        if guard.read().is_err() {
                            return false;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        }
    }
    pub fn capture(
        &mut self,
        target: &Target,
        cancel: &AtomicU64,
        generation: u64,
    ) -> Option<Pixmap> {
        self.queue.dispatch_pending(&mut self.state).ok()?;
        // Preserve native enumeration order for equally named windows; each ordinal is distinct.
        let handle = self
            .state
            .windows
            .iter()
            .filter(|w| w.app == target.app && w.title == target.title)
            .nth(target.ordinal)?
            .handle
            .clone();
        let qh = self.queue.handle();
        let source = self.source_manager.create_source(&handle, &qh, ());
        self.state.capture_token = self.state.capture_token.wrapping_add(1);
        let session = self.manager.create_session(
            &source,
            manager::Options::empty(),
            &qh,
            self.state.capture_token,
        );
        self.state.width = 0;
        self.state.height = 0;
        self.state.format = None;
        self.state.constraints = false;
        self.state.failed = false;
        let result = self.capture_session(&session, cancel, generation);
        session.destroy();
        source.destroy();
        let _ = self.conn.flush();
        result
    }
    fn capture_session(
        &mut self,
        session: &session::ExtImageCopyCaptureSessionV1,
        cancel: &AtomicU64,
        generation: u64,
    ) -> Option<Pixmap> {
        if !self.pump_until(cancel, generation, |s| s.constraints || s.failed) || self.state.failed
        {
            return None;
        }
        let (w, h) = (self.state.width, self.state.height);
        let stride = w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(h as usize)?;
        if w == 0
            || h == 0
            || len > MAX_CAPTURE_BYTES
            || w > i32::MAX as u32 / 4
            || h > i32::MAX as u32
        {
            return None;
        }
        let format = self.state.format?;
        let mut pool = SlotPool::new(len, self.state.shm.as_ref()?).ok()?;
        let (buffer, _) = pool
            .create_buffer(w as i32, h as i32, stride as i32, format)
            .ok()?;
        self.state.ready = false;
        self.state.failed = false;
        self.state.transform = 0;
        let frame = session.create_frame(&self.queue.handle(), self.state.capture_token);
        frame.attach_buffer(buffer.wl_buffer());
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        let ready = self.pump_until(cancel, generation, |s| s.ready || s.failed);
        let result = if ready && self.state.ready {
            pool.canvas(&buffer).and_then(|raw| {
                shrink(
                    raw,
                    w,
                    h,
                    stride,
                    false,
                    format == wl_shm::Format::Xrgb8888,
                    false,
                    self.state.transform,
                )
            })
        } else {
            None
        };
        frame.destroy();
        result
    }
}
impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        self.shm.as_mut().expect("bound shm")
    }
}
impl Dispatch<wl_shm::WlShm, GlobalData> for State {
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
macro_rules! ignore_events {
    ($ty:ty) => {
        impl Dispatch<$ty, ()> for State {
            fn event(
                _: &mut Self,
                _: &$ty,
                _: <$ty as wl::Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    };
}
ignore_events!(source_manager::ExtForeignToplevelImageCaptureSourceManagerV1);
ignore_events!(source::ExtImageCaptureSourceV1);
ignore_events!(manager::ExtImageCopyCaptureManagerV1);
impl Dispatch<list::ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &list::ExtForeignToplevelListV1,
        event: list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let list::Event::Toplevel { toplevel } = event {
            state.windows.push(Window {
                handle: toplevel,
                app: InlineStr::new(),
                title: InlineStr::new(),
            });
        }
    }
    wl::event_created_child!(State,list::ExtForeignToplevelListV1,[list::EVT_TOPLEVEL_OPCODE=>(handle::ExtForeignToplevelHandleV1,())]);
}
impl Dispatch<handle::ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &handle::ExtForeignToplevelHandleV1,
        event: handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, handle::Event::Closed) {
            state.windows.retain(|w| &w.handle != proxy);
            proxy.destroy();
            return;
        }
        if let Some(window) = state.windows.iter_mut().find(|w| &w.handle == proxy) {
            match event {
                handle::Event::AppId { app_id } => {
                    window.app = InlineStr::from_str_truncate(&app_id)
                }
                handle::Event::Title { title } => {
                    window.title = InlineStr::from_str_truncate(&title)
                }
                _ => {}
            }
        }
    }
}
impl Dispatch<session::ExtImageCopyCaptureSessionV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &session::ExtImageCopyCaptureSessionV1,
        event: session::Event,
        token: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *token != state.capture_token {
            return;
        }
        match event {
            session::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
            }
            session::Event::ShmFormat {
                format: WEnum::Value(f),
            } if matches!(f, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888) => {
                if state.format.is_none() || f == wl_shm::Format::Argb8888 {
                    state.format = Some(f);
                }
            }
            session::Event::Done => state.constraints = true,
            session::Event::Stopped => state.failed = true,
            _ => {}
        }
    }
}
impl Dispatch<frame::ExtImageCopyCaptureFrameV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &frame::ExtImageCopyCaptureFrameV1,
        event: frame::Event,
        token: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *token != state.capture_token {
            return;
        }
        match event {
            frame::Event::Ready => state.ready = true,
            frame::Event::Failed { .. } => state.failed = true,
            frame::Event::Transform {
                transform: WEnum::Value(t),
            } => {
                state.transform = match t {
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
            _ => {}
        }
    }
}

impl Dispatch<wl::protocol::wl_registry::WlRegistry, wl::globals::GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl::protocol::wl_registry::WlRegistry,
        _: wl::protocol::wl_registry::Event,
        _: &wl::globals::GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
