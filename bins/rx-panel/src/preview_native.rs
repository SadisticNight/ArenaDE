#![forbid(unsafe_code)]

use super::{shrink, Target, MAX_CAPTURE_BYTES, MAX_VISIBLE};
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
    shm::{
        slot::{Buffer, SlotPool},
        Shm,
    },
};
use std::{
    os::unix::net::UnixStream,
    sync::Arc,
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use wl::{
    protocol::{wl_callback, wl_output, wl_registry, wl_shm},
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(125);

#[derive(Default)]
struct State {
    shm: Option<Shm>,
    source_manager: Option<source_manager::ExtForeignToplevelImageCaptureSourceManagerV1>,
    manager: Option<manager::ExtImageCopyCaptureManagerV1>,
    list: Option<list::ExtForeignToplevelListV1>,
    registry_ready: bool,
    windows: Vec<Window>,
    slots: Vec<Slot>,
}
struct Window {
    handle: handle::ExtForeignToplevelHandleV1,
    identifier: InlineStr<64>,
}
struct CaptureBuffer {
    pool: SlotPool,
    buffer: Buffer,
    width: u32,
    height: u32,
    format: wl_shm::Format,
    bytes: usize,
}
struct Slot {
    identifier: InlineStr<64>,
    token: u64,
    source: source::ExtImageCaptureSourceV1,
    session: session::ExtImageCopyCaptureSessionV1,
    frame: Option<frame::ExtImageCopyCaptureFrameV1>,
    buffer: Option<CaptureBuffer>,
    width: u32,
    height: u32,
    format: Option<wl_shm::Format>,
    constraints: bool,
    ready: bool,
    stopped: bool,
    transform: u32,
    next_frame: Instant,
    last: Option<Arc<Pixmap>>,
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        self.session.destroy();
        self.source.destroy();
    }
}
pub struct Capture {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    targets: [Target; MAX_VISIBLE],
    len: usize,
    token: u64,
    resend: bool,
}
impl Capture {
    pub fn connect() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        conn.display().sync(&qh, ());
        conn.flush().ok()?;
        Some(Self {
            conn,
            queue,
            state: State::default(),
            targets: [Target::default(); MAX_VISIBLE],
            len: 0,
            token: 0,
            resend: false,
        })
    }
    pub fn configure(&mut self, targets: [Target; MAX_VISIBLE], len: usize) {
        self.targets = targets;
        self.len = len.min(MAX_VISIBLE);
        self.resend = true;
        self.state.slots.retain(|s| {
            !s.stopped
                && self.targets[..self.len]
                    .iter()
                    .any(|t| t.uuid == s.identifier)
        });
    }
    /// Reuses sessions and SHM buffers. An outstanding frame waits for compositor damage.
    pub fn advance(&mut self) -> Option<[Option<Arc<Pixmap>>; MAX_VISIBLE]> {
        self.queue.dispatch_pending(&mut self.state).ok()?;
        let qh = self.queue.handle();
        let mut images = std::array::from_fn(|_| None);
        if self.state.registry_ready && (self.state.list.is_none() || self.state.shm.is_none()) {
            eprintln!("rx-panel: faltan enumeración ext o buffers SHM para capturar ventanas.");
            return None;
        }
        let (Some(source_manager), Some(manager)) =
            (&self.state.source_manager, &self.state.manager)
        else {
            if self.state.registry_ready {
                eprintln!("rx-panel: faltan fuentes ext de captura por ventana; instala el runtime privado de ArenaDE.");
                return None;
            }
            return Some(images);
        };
        for target in &self.targets[..self.len] {
            if target.uuid.is_empty()
                || self.state.slots.iter().any(|s| s.identifier == target.uuid)
            {
                continue;
            }
            let Some(window) = self
                .state
                .windows
                .iter()
                .find(|w| w.identifier == target.uuid)
            else {
                continue;
            };
            self.token = self.token.wrapping_add(1);
            let source = source_manager.create_source(&window.handle, &qh, ());
            let session =
                manager.create_session(&source, manager::Options::empty(), &qh, self.token);
            self.state.slots.push(Slot {
                identifier: target.uuid,
                token: self.token,
                source,
                session,
                frame: None,
                buffer: None,
                width: 0,
                height: 0,
                format: None,
                constraints: false,
                ready: false,
                stopped: false,
                transform: 0,
                next_frame: Instant::now(),
                last: None,
            });
        }
        let mut allocated: usize = self
            .state
            .slots
            .iter()
            .filter_map(|s| s.buffer.as_ref())
            .map(|b| b.bytes)
            .sum();
        for slot in &mut self.state.slots {
            if slot.stopped {
                // Keep the small last thumbnail, release the full-size storage/session on reconfigure.
                if let Some(frame) = slot.frame.take() {
                    frame.destroy();
                }
                if let Some(buffer) = slot.buffer.take() {
                    allocated -= buffer.bytes;
                }
                continue;
            }
            if slot.ready {
                slot.ready = false;
                if let Some(frame) = slot.frame.take() {
                    frame.destroy();
                }
                if let Some(b) = &mut slot.buffer {
                    let image = b.pool.canvas(&b.buffer).and_then(|raw| {
                        shrink(
                            raw,
                            b.width,
                            b.height,
                            b.width * 4,
                            false,
                            b.format == wl_shm::Format::Xrgb8888,
                            false,
                            slot.transform,
                        )
                    });
                    if let Some(image) = image {
                        if slot.last.as_ref().is_none_or(|last| {
                            last.width() != image.width()
                                || last.height() != image.height()
                                || last.data() != image.data()
                        }) {
                            let image = Arc::new(image);
                            for (i, target) in self.targets[..self.len].iter().enumerate() {
                                if target.uuid == slot.identifier {
                                    images[i] = Some(Arc::clone(&image));
                                }
                            }
                            slot.last = Some(image);
                        }
                    }
                }
                slot.next_frame = Instant::now() + FRAME_INTERVAL;
            }
            if slot.frame.is_some() || !slot.constraints || Instant::now() < slot.next_frame {
                continue;
            }
            let Some(format) = slot.format else {
                slot.stopped = true;
                continue;
            };
            let valid = slot
                .width
                .checked_mul(4)
                .and_then(|stride| stride.checked_mul(slot.height))
                .map(|len| len as usize)
                .filter(|len| {
                    *len > 0
                        && *len <= MAX_CAPTURE_BYTES
                        && slot.width <= i32::MAX as u32 / 4
                        && slot.height <= i32::MAX as u32
                });
            let Some(bytes) = valid else {
                slot.stopped = true;
                continue;
            };
            let replace = slot.buffer.as_ref().is_none_or(|b| {
                b.width != slot.width || b.height != slot.height || b.format != format
            });
            if replace {
                if let Some(old) = slot.buffer.take() {
                    allocated -= old.bytes;
                }
                if allocated + bytes > MAX_CAPTURE_BYTES {
                    slot.stopped = true;
                    continue;
                }
                let shm = self.state.shm.as_ref()?;
                let Some(mut pool) = SlotPool::new(bytes, shm).ok() else {
                    slot.stopped = true;
                    continue;
                };
                let Ok((buffer, _)) = pool.create_buffer(
                    slot.width as i32,
                    slot.height as i32,
                    (slot.width * 4) as i32,
                    format,
                ) else {
                    slot.stopped = true;
                    continue;
                };
                slot.buffer = Some(CaptureBuffer {
                    pool,
                    buffer,
                    width: slot.width,
                    height: slot.height,
                    format,
                    bytes,
                });
                allocated += bytes;
            }
            let buffer = slot.buffer.as_ref()?;
            let frame = slot.session.create_frame(&qh, slot.token);
            frame.attach_buffer(buffer.buffer.wl_buffer());
            // The reused buffer already holds the previous frame. Only new buffers are wholly damaged.
            if replace {
                frame.damage_buffer(0, 0, buffer.width as i32, buffer.height as i32);
            }
            slot.transform = 0;
            frame.capture();
            slot.frame = Some(frame);
        }
        if self.resend {
            self.resend = false;
            for (i, target) in self.targets[..self.len].iter().enumerate() {
                if images[i].is_none() {
                    images[i] = self
                        .state
                        .slots
                        .iter()
                        .find(|s| s.identifier == target.uuid)
                        .and_then(|s| s.last.clone());
                }
            }
        }
        self.conn.flush().ok()?;
        Some(images)
    }
    /// Sleeps on Wayland or a command socket, with a timer only while a new frame is rate-limited.
    pub fn wait(&mut self, commands: &UnixStream) -> bool {
        let Some(guard) = self.queue.prepare_read() else {
            return true;
        };
        if self.conn.flush().is_err() {
            return false;
        }
        let backend = self.conn.backend();
        let fd = backend.poll_fd();
        let mut fds = [
            PollFd::new(&fd, PollFlags::IN),
            PollFd::new(commands, PollFlags::IN),
        ];
        let now = Instant::now();
        let timeout = self
            .state
            .slots
            .iter()
            .filter(|s| !s.stopped && s.constraints && s.frame.is_none())
            .map(|s| s.next_frame.saturating_duration_since(now))
            .min()
            .map(|d| Timespec {
                tv_sec: d.as_secs() as i64,
                tv_nsec: d.subsec_nanos() as i64,
            });
        if poll(&mut fds, timeout.as_ref()).is_err() {
            return false;
        }
        if fds[0].revents().intersects(PollFlags::ERR | PollFlags::HUP) {
            return false;
        }
        if fds[0].revents().contains(PollFlags::IN) && guard.read().is_err() {
            return false;
        }
        true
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
                identifier: InlineStr::new(),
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
            if let Some(window) = state.windows.iter().find(|w| &w.handle == proxy) {
                for slot in &mut state.slots {
                    if slot.identifier == window.identifier {
                        slot.stopped = true;
                    }
                }
            }
            state.windows.retain(|w| &w.handle != proxy);
            proxy.destroy();
        } else if let handle::Event::Identifier { identifier } = event {
            if let Some(window) = state.windows.iter_mut().find(|w| &w.handle == proxy) {
                window.identifier = InlineStr::from_str_truncate(&identifier);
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
        let Some(slot) = state.slots.iter_mut().find(|s| s.token == *token) else {
            return;
        };
        match event {
            session::Event::BufferSize { width, height } => {
                slot.width = width;
                slot.height = height;
                slot.format = None;
                slot.constraints = false;
            }
            session::Event::ShmFormat {
                format: WEnum::Value(f),
            } if matches!(f, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888) => {
                if slot.format.is_none() || f == wl_shm::Format::Argb8888 {
                    slot.format = Some(f);
                }
            }
            session::Event::Done => slot.constraints = true,
            session::Event::Stopped => slot.stopped = true,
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
        let Some(slot) = state.slots.iter_mut().find(|s| s.token == *token) else {
            return;
        };
        match event {
            frame::Event::Ready => slot.ready = true,
            frame::Event::Failed { reason } => {
                if let Some(frame) = slot.frame.take() {
                    frame.destroy();
                }
                // A resize can invalidate a pending buffer; retain the thumbnail and negotiate again.
                if reason == WEnum::Value(frame::FailureReason::BufferConstraints) {
                    slot.buffer = None;
                    slot.next_frame = Instant::now() + FRAME_INTERVAL;
                } else {
                    slot.stopped = true;
                }
            }
            frame::Event::Transform {
                transform: WEnum::Value(t),
            } => {
                slot.transform = match t {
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
impl Dispatch<wl_registry::WlRegistry, ()> for State {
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
            version: _,
        } = event
        {
            match interface.as_str() {
                "wl_shm" => {
                    state.shm = Some(Shm::from(
                        registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, GlobalData),
                    ))
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.source_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.manager = Some(registry.bind(name, 1, qh, ()))
                }
                "ext_foreign_toplevel_list_v1" => state.list = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.registry_ready = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Runs only on a dedicated compositor populated by the smoke-test script.
    #[test]
    #[ignore = "requires an isolated private labwc session and three test windows"]
    fn real_window_pixels_are_captured_by_stable_identifier() {
        assert_eq!(std::env::var("ARENADE_PREVIEW_TEST").as_deref(), Ok("1"));
        let output =
            std::path::PathBuf::from(std::env::var_os("ARENADE_PREVIEW_TEST_OUTPUT").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let (commands, mut timeout) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            let _ = timeout.write(&[1]);
        });
        let mut capture = Capture::connect().expect("Wayland capture connection");
        let deadline = Instant::now() + Duration::from_secs(10);
        while capture.state.windows.len() < 3 && Instant::now() < deadline {
            capture.advance().expect("capture globals");
            if capture.state.windows.len() < 3 {
                assert!(capture.wait(&commands));
            }
        }
        assert!(
            capture.state.windows.len() >= 3,
            "expected two Wayland clients and one XWayland client"
        );
        let mut targets = [Target::default(); MAX_VISIBLE];
        for (i, window) in capture.state.windows.iter().take(3).enumerate() {
            assert!(!window.identifier.is_empty());
            targets[i] = Target {
                id: InlineStr::from_str_truncate(&format!("wlr-test-{i}")),
                uuid: window.identifier,
            };
        }
        capture.configure(targets, 3);
        let mut images: [Option<Arc<Pixmap>>; MAX_VISIBLE] = std::array::from_fn(|_| None);
        while images[..3].iter().any(Option::is_none) && Instant::now() < deadline {
            for (old, new) in images
                .iter_mut()
                .zip(capture.advance().expect("capture frame"))
            {
                if new.is_some() {
                    *old = new;
                }
            }
            if images[..3].iter().any(Option::is_none) {
                assert!(capture.wait(&commands));
            }
        }
        for (i, image) in images[..3].iter().enumerate() {
            let image = image
                .as_ref()
                .expect("real thumbnail for every test window");
            assert!(image.width() > 0 && image.height() > 0);
            assert!(image
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0));
            image
                .save_png(output.join(format!("window-{i}.png")))
                .unwrap();
            std::fs::write(
                output.join(format!("window-{i}.id")),
                targets[i].uuid.as_str(),
            )
            .unwrap();
        }
        assert!(
            images[..3]
                .windows(2)
                .any(|pair| pair[0].as_ref().unwrap().data() != pair[1].as_ref().unwrap().data()),
            "test clients must have different contents"
        );
        if std::env::var("ARENADE_PREVIEW_REQUIRE_DAMAGE").as_deref() == Ok("1") {
            let mut changed = false;
            while !changed && Instant::now() < deadline {
                for (i, image) in capture.advance().expect("damage frame").iter().enumerate() {
                    if let (Some(new), Some(old)) = (image, &images[i]) {
                        if new.data() != old.data() {
                            new.save_png(output.join(format!("window-{i}-updated.png")))
                                .unwrap();
                            changed = true;
                        }
                    }
                }
                if !changed {
                    assert!(capture.wait(&commands));
                }
            }
            assert!(
                changed,
                "a stationary hover must receive new pixels after compositor damage"
            );
        }
        capture.configure([Target::default(); MAX_VISIBLE], 0);
        assert!(
            capture.state.slots.is_empty(),
            "closing hover releases all capture sessions"
        );
    }
}
