#![forbid(unsafe_code)]

//! Bounded, on-demand native window thumbnails. Full-size captures never reach the UI thread.
#[path = "preview_native.rs"]
mod native;

use core_arena::InlineStr;
use core_ui::wayland::WakeHandle;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc, Arc, Mutex, OnceLock,
};
use std::time::Duration;
use tiny_skia::Pixmap;
use zbus::zvariant::{OwnedFd, OwnedValue, Value};

pub const MAX_VISIBLE: usize = 4;
pub const WIDTH: u32 = 216;
pub const HEIGHT: u32 = 122;
pub const CARD_WIDTH: u32 = 236;
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub id: InlineStr<32>,
    pub uuid: InlineStr<64>,
}
#[derive(Clone, Copy)]
struct Request {
    generation: u64,
    targets: [Target; MAX_VISIBLE],
    len: usize,
}
struct ResultBatch {
    generation: u64,
    images: [Option<Arc<Pixmap>>; MAX_VISIBLE],
}

pub struct Controller {
    tx: Option<mpsc::SyncSender<Request>>,
    command_wake: Option<UnixStream>,
    result: Arc<Mutex<Option<ResultBatch>>>,
    cancel: Arc<AtomicU64>,
    waker: Arc<OnceLock<WakeHandle>>,
    generation: u64,
    targets: [Target; MAX_VISIBLE],
    len: usize,
    pending: Option<Request>,
    pub images: [Option<Arc<Pixmap>>; MAX_VISIBLE],
    cache: [Option<(InlineStr<32>, Arc<Pixmap>)>; 16],
    cache_cursor: usize,
    priming: bool,
    background: Option<Target>,
}
impl Controller {
    pub fn new(live: bool) -> Self {
        let (tx, requests) = mpsc::sync_channel(1);
        let result = Arc::new(Mutex::new(None));
        let worker_result = result.clone();
        let cancel = Arc::new(AtomicU64::new(0));
        let worker_cancel = cancel.clone();
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let worker_waker = waker.clone();
        let sockets = UnixStream::pair()
            .ok()
            .filter(|(a, b)| a.set_nonblocking(true).is_ok() && b.set_nonblocking(true).is_ok());
        let mut command_wake = None;
        let sender = if let (true, Some((ui_socket, worker_socket))) = (live, sockets) {
            command_wake = Some(ui_socket);
            std::thread::Builder::new()
                .name("panel-previews".into())
                .stack_size(512 * 1024)
                .spawn(move || {
                    worker(
                        requests,
                        worker_result,
                        worker_cancel,
                        worker_waker,
                        worker_socket,
                    )
                })
                .ok()
                .map(|_| tx)
        } else {
            None
        };
        Self {
            tx: sender,
            command_wake,
            result,
            cancel,
            waker,
            generation: 0,
            targets: [Target::default(); MAX_VISIBLE],
            len: 0,
            pending: None,
            images: std::array::from_fn(|_| None),
            cache: std::array::from_fn(|_| None),
            cache_cursor: 0,
            priming: false,
            background: None,
        }
    }
    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn request(&mut self, targets: [Target; MAX_VISIBLE], len: usize) {
        if !self.priming && self.generation != 0 && self.targets == targets && self.len == len {
            return;
        }
        self.priming = false;
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cancel.store(self.generation, Ordering::Release);
        self.targets = targets;
        self.len = len;
        self.images = std::array::from_fn(|i| {
            if i >= len {
                return None;
            }
            self.cache
                .iter()
                .flatten()
                .find(|(id, _)| *id == targets[i].id)
                .map(|(_, pixmap)| Arc::clone(pixmap))
        });
        self.pending = Some(Request {
            generation: self.generation,
            targets,
            len,
        });
        self.send_pending();
    }
    fn send_pending(&mut self) {
        if let (Some(tx), Some(request)) = (&self.tx, self.pending.take()) {
            if let Err(mpsc::TrySendError::Full(request)) = tx.try_send(request) {
                self.pending = Some(request);
            }
            if let Some(mut socket) = self.command_wake.as_ref() {
                let _ = socket.write(&[1]);
            }
        }
    }
    pub fn poll(&mut self) -> bool {
        self.send_pending();
        let Some(batch) = self.result.try_lock().ok().and_then(|mut slot| slot.take()) else {
            return false;
        };
        if batch.generation != self.generation || self.len == 0 {
            return false;
        }
        for (i, image) in batch.images.into_iter().take(self.len).enumerate() {
            let Some(image) = image else {
                continue;
            };
            let id = self.targets[i].id;
            let slot = self
                .cache
                .iter()
                .position(|entry| entry.as_ref().is_some_and(|(key, _)| *key == id))
                .or_else(|| self.cache.iter().position(Option::is_none))
                .unwrap_or_else(|| {
                    let index = self.cache_cursor;
                    self.cache_cursor = (index + 1) % self.cache.len();
                    index
                });
            self.cache[slot] = Some((id, Arc::clone(&image)));
            self.images[i] = Some(image);
        }
        !self.priming
    }
    pub fn prime(&mut self, target: Target) {
        self.background = Some(target);
        if self.tx.is_none() || self.is_active() || (self.priming && self.targets[0] == target) {
            return;
        }
        let mut targets = [Target::default(); MAX_VISIBLE];
        targets[0] = target;
        self.request(targets, 1);
        self.priming = true;
    }

    pub fn pause_background(&mut self) {
        self.background = None;
        if self.priming {
            self.clear();
        }
    }

    pub fn forget(&mut self, id: &str) {
        if self
            .background
            .is_some_and(|target| target.id.as_str() == id)
        {
            self.background = None;
        }
        for entry in &mut self.cache {
            if entry.as_ref().is_some_and(|(key, _)| key.as_str() == id) {
                *entry = None;
            }
        }
        if self
            .targets
            .iter()
            .take(self.len)
            .any(|target| target.id.as_str() == id)
        {
            self.clear();
        }
    }

    pub fn is_active(&self) -> bool {
        !self.priming && self.len > 0
    }

    pub fn clear(&mut self) {
        self.priming = false;
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cancel.store(self.generation, Ordering::Release);
        self.len = 0;
        if let Ok(mut slot) = self.result.try_lock() {
            *slot = None;
        }
        self.targets = [Target::default(); MAX_VISIBLE];
        self.images = std::array::from_fn(|_| None);
        self.pending = Some(Request {
            generation: self.generation,
            targets: self.targets,
            len: 0,
        });
        self.send_pending();
        if let Some(target) = self.background {
            self.prime(target);
        }
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel.store(u64::MAX, Ordering::Release);
        if let Some(mut socket) = self.command_wake.as_ref() {
            let _ = socket.write(&[1]);
        }
    }
}
fn publish(
    result: &Mutex<Option<ResultBatch>>,
    cancel: &AtomicU64,
    waker: &OnceLock<WakeHandle>,
    generation: u64,
    images: [Option<Arc<Pixmap>>; MAX_VISIBLE],
) {
    if images.iter().all(Option::is_none) {
        return;
    }
    let Ok(mut slot) = result.lock() else {
        return;
    };
    if cancel.load(Ordering::Acquire) != generation {
        return;
    }
    if let Some(previous) = slot.as_mut().filter(|b| b.generation == generation) {
        for (old, new) in previous.images.iter_mut().zip(images) {
            if new.is_some() {
                *old = new;
            }
        }
    } else {
        *slot = Some(ResultBatch { generation, images });
    }
    // The UI uses try_lock: release before waking it so the only notification
    // cannot be consumed while the result is still locked by this worker.
    drop(slot);
    if let Some(waker) = waker.get() {
        waker.wake();
    }
}
fn worker(
    rx: mpsc::Receiver<Request>,
    result: Arc<Mutex<Option<ResultBatch>>>,
    cancel: Arc<AtomicU64>,
    waker: Arc<OnceLock<WakeHandle>>,
    mut commands: UnixStream,
) {
    let mut native = None;
    let mut native_attempted = false;
    let kwin_capture_allowed = !std::path::Path::new("/sys/module/vmwgfx").is_dir();
    let mut kwin = None;
    let mut current: Option<Request> = None;
    let mut pending = rx.recv().ok();
    loop {
        if cancel.load(Ordering::Acquire) == u64::MAX {
            return;
        }
        let mut bytes = [0; 64];
        while commands.read(&mut bytes).is_ok_and(|n| n > 0) {}
        let mut changed = false;
        if let Some(request) = pending.take() {
            current = Some(request);
            changed = true;
        }
        loop {
            match rx.try_recv() {
                Ok(request) => {
                    current = Some(request);
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
        let Some(request) = current else {
            return;
        };
        if changed {
            if let Some(waker) = waker.get() {
                waker.wake();
            }
        }
        let native_request = request.targets[..request.len]
            .iter()
            .any(|t| t.id.as_str().starts_with("wlr-"));
        if native_request && !native_attempted {
            native_attempted = true;
            native = native::Capture::connect();
            if native.is_none() {
                eprintln!("rx-panel: captura por ventana no disponible; se necesita el runtime labwc de ArenaDE o los protocolos ext de captura.");
            }
            changed = true;
        }
        if let Some(capture) = native.as_mut() {
            if changed {
                capture.configure(
                    request.targets,
                    if native_request { request.len } else { 0 },
                );
            }
            if let Some(images) = capture.advance() {
                publish(&result, &cancel, &waker, request.generation, images);
            } else {
                native = None;
                continue;
            }
        }
        // Keep the existing KWin backend; the private labwc runtime never uses this path.
        if changed && !native_request && request.len > 0 && kwin_capture_allowed {
            if kwin.is_none() {
                kwin = zbus::blocking::connection::Builder::session()
                    .ok()
                    .and_then(|b| b.method_timeout(Duration::from_secs(2)).build().ok());
            }
            let images = std::array::from_fn(|i| {
                if i >= request.len || cancel.load(Ordering::Acquire) != request.generation {
                    return None;
                }
                kwin.as_ref()
                    .and_then(|conn| capture_kwin(conn, request.targets[i].uuid.as_str()))
                    .map(Arc::new)
            });
            publish(&result, &cancel, &waker, request.generation, images);
        }
        if let Some(capture) = native.as_mut() {
            if !capture.wait(&commands) {
                native = None;
            }
        } else {
            // No active capture: block on commands, never periodically retry a missing protocol.
            pending = rx.recv().ok();
            if pending.is_none() {
                return;
            }
        }
    }
}

fn metadata(meta: &HashMap<String, OwnedValue>, name: &str) -> Option<u32> {
    u32::try_from(meta.get(name)?.clone()).ok()
}
fn capture_kwin(conn: &zbus::blocking::Connection, uuid: &str) -> Option<Pixmap> {
    let proxy = zbus::blocking::Proxy::new(
        conn,
        "org.kde.KWin",
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
    )
    .ok()?;
    let (mut reader, writer) = UnixStream::pair().ok()?;
    reader.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let options: HashMap<&str, Value<'_>> = HashMap::from([
        ("include-cursor", Value::from(false)),
        ("include-decoration", Value::from(true)),
        ("include-shadow", Value::from(false)),
        ("native-resolution", Value::from(false)),
    ]);
    let meta: HashMap<String, OwnedValue> = proxy
        .call(
            "CaptureWindow",
            &(
                uuid,
                options,
                OwnedFd::from(std::os::fd::OwnedFd::from(writer)),
            ),
        )
        .ok()?;
    let w = metadata(&meta, "width")?;
    let h = metadata(&meta, "height")?;
    let stride = metadata(&meta, "stride")?;
    let format = metadata(&meta, "format")?;
    let len = (stride as usize).checked_mul(h as usize)?;
    if len > MAX_CAPTURE_BYTES || stride < w.checked_mul(4)? || len == 0 {
        return None;
    }
    let mut raw = vec![0; len];
    reader.read_exact(&mut raw).ok()?;
    let (rgba, opaque, straight) = match format {
        4 => (false, true, false),
        5 => (false, false, true),
        6 => (false, false, false),
        17 => (true, false, true),
        18 => (true, false, false),
        _ => return None,
    };
    shrink(&raw, w, h, stride, rgba, opaque, straight, 0)
}

/// Bilinear, premultiplied downsampling, including all Wayland buffer transforms.
#[allow(clippy::too_many_arguments)]
pub(super) fn shrink(
    raw: &[u8],
    w: u32,
    h: u32,
    stride: u32,
    rgba: bool,
    opaque: bool,
    straight: bool,
    transform: u32,
) -> Option<Pixmap> {
    if w == 0
        || h == 0
        || stride < w.checked_mul(4)?
        || (stride as usize).checked_mul(h as usize)? > raw.len()
    {
        return None;
    }
    let rotated = transform % 2 == 1;
    let (logical_w, logical_h) = if rotated { (h, w) } else { (w, h) };
    let scale = (WIDTH as f32 / logical_w as f32)
        .min(HEIGHT as f32 / logical_h as f32)
        .min(1.0);
    let out_w = (logical_w as f32 * scale).round().max(1.0) as u32;
    let out_h = (logical_h as f32 * scale).round().max(1.0) as u32;
    let mut out = Pixmap::new(out_w, out_h)?;
    let sample = |x: u32, y: u32| -> [f32; 4] {
        let (mut x, y) = match transform % 4 {
            1 => (w - 1 - y, x),
            2 => (w - 1 - x, h - 1 - y),
            3 => (y, h - 1 - x),
            _ => (x, y),
        };
        if transform >= 4 {
            x = w - 1 - x;
        }
        let offset = y as usize * stride as usize + x as usize * 4;
        let p = &raw[offset..offset + 4];
        let alpha = if opaque { 255 } else { p[3] };
        let factor = if straight { alpha as f32 / 255.0 } else { 1.0 };
        let (r, b) = if rgba { (p[0], p[2]) } else { (p[2], p[0]) };
        [
            r as f32 * factor,
            p[1] as f32 * factor,
            b as f32 * factor,
            alpha as f32,
        ]
    };
    for y in 0..out_h {
        for x in 0..out_w {
            let sx = ((x as f32 + 0.5) * logical_w as f32 / out_w as f32 - 0.5)
                .clamp(0.0, (logical_w - 1) as f32);
            let sy = ((y as f32 + 0.5) * logical_h as f32 / out_h as f32 - 0.5)
                .clamp(0.0, (logical_h - 1) as f32);
            let x0 = sx.floor() as u32;
            let y0 = sy.floor() as u32;
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let p = [
                sample(x0, y0),
                sample((x0 + 1).min(logical_w - 1), y0),
                sample(x0, (y0 + 1).min(logical_h - 1)),
                sample((x0 + 1).min(logical_w - 1), (y0 + 1).min(logical_h - 1)),
            ];
            let offset = (y as usize * out_w as usize + x as usize) * 4;
            for (c, channel) in out.data_mut()[offset..offset + 4].iter_mut().enumerate() {
                *channel = (p[0][c] * (1.0 - fx) * (1.0 - fy)
                    + p[1][c] * fx * (1.0 - fy)
                    + p[2][c] * (1.0 - fx) * fy
                    + p[3][c] * fx * fy)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_preview_never_waits_for_worker_result_lock() {
        let mut c = Controller::new(false);
        c.request([Target::default(); MAX_VISIBLE], 1);
        let result = c.result.clone();
        let mut guard = result.lock().unwrap();
        let mut images = std::array::from_fn(|_| None);
        images[0] = Pixmap::new(10, 10).map(Arc::new);
        *guard = Some(ResultBatch {
            generation: c.generation,
            images,
        });
        let (done, completed) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            c.clear();
            let _ = done.send(c);
        });
        let mut c = completed
            .recv_timeout(Duration::from_secs(1))
            .expect("closing the UI must not wait for the capture worker's mutex");
        assert_eq!(c.len, 0);
        drop(guard);
        thread.join().unwrap();
        assert!(!c.poll(), "a late frame cannot reopen a closed preview");
        assert!(c.images.iter().all(Option::is_none));
    }

    #[test]
    fn partial_damage_batches_merge_without_losing_other_windows() {
        let result = Mutex::new(None);
        let cancel = AtomicU64::new(7);
        let waker = OnceLock::new();
        let first = Arc::new(Pixmap::new(10, 10).unwrap());
        let second = Arc::new(Pixmap::new(20, 10).unwrap());
        let mut images = std::array::from_fn(|_| None);
        images[0] = Some(first.clone());
        publish(&result, &cancel, &waker, 7, images);
        let mut images = std::array::from_fn(|_| None);
        images[1] = Some(second.clone());
        publish(&result, &cancel, &waker, 7, images);
        let batch = result.lock().unwrap().take().unwrap();
        assert!(Arc::ptr_eq(batch.images[0].as_ref().unwrap(), &first));
        assert!(Arc::ptr_eq(batch.images[1].as_ref().unwrap(), &second));
        publish(&result, &cancel, &waker, 6, batch.images);
        assert!(result.lock().unwrap().is_none());
    }

    #[test]
    fn background_capture_continues_after_hover_and_keeps_the_last_frame() {
        let mut c = Controller::new(false);
        let (tx, _rx) = mpsc::sync_channel(1);
        c.tx = Some(tx);
        let target = Target {
            id: InlineStr::from_str_truncate("wlr-1"),
            uuid: InlineStr::from_str_truncate("stable-window-one"),
        };
        c.prime(target);
        assert!(!c.is_active());
        let mut images = std::array::from_fn(|_| None);
        images[0] = Pixmap::new(10, 10).map(Arc::new);
        *c.result.lock().unwrap() = Some(ResultBatch {
            generation: c.generation,
            images,
        });
        assert!(!c.poll());
        let generation = c.generation;
        c.prime(target);
        assert_eq!(c.generation, generation);
        let mut targets = [Target::default(); MAX_VISIBLE];
        targets[0] = target;
        c.request(targets, 1);
        assert!(c.is_active());
        assert!(c.images[0].is_some());
        c.clear();
        assert!(c.priming);
        assert_eq!(c.targets[0], target);
        assert!(c.images[0].is_some());
        c.pause_background();
        assert_eq!(c.len, 0);
        assert!(!c.priming);
        c.request(targets, 1);
        assert!(
            c.images[0].is_some(),
            "minimization keeps the last valid thumbnail"
        );
        c.prime(target);
        c.forget("wlr-1");
        assert!(c.background.is_none());
        assert_eq!(c.len, 0);
    }

    #[test]
    fn unavailable_capture_keeps_last_thumbnail_until_window_closes() {
        let mut controller = Controller::new(false);
        let mut targets = [Target::default(); MAX_VISIBLE];
        targets[0].id = InlineStr::from_str_truncate("wlr-1");
        controller.request(targets, 1);
        let mut images = std::array::from_fn(|_| None);
        images[0] = Pixmap::new(10, 10).map(Arc::new);
        *controller.result.lock().unwrap() = Some(ResultBatch {
            generation: controller.generation,
            images,
        });
        assert!(controller.poll());
        controller.clear();
        controller.request(targets, 1);
        *controller.result.lock().unwrap() = Some(ResultBatch {
            generation: controller.generation,
            images: std::array::from_fn(|_| None),
        });
        controller.poll();
        assert!(controller.images[0].is_some());
        controller.forget("wlr-1");
        controller.request(targets, 1);
        assert!(controller.images[0].is_none());
    }

    #[test]
    fn downsampling_is_bounded_and_preserves_aspect_ratio() {
        let raw = vec![255; 800 * 600 * 4];
        let p = shrink(&raw, 800, 600, 3200, true, true, false, 0).unwrap();
        assert!(p.width() <= WIDTH && p.height() <= HEIGHT);
        assert!((p.width() as f32 / p.height() as f32 - 4.0 / 3.0).abs() < 0.02);
    }
    #[test]
    fn pixels_formats_alpha_and_transform_are_preserved() {
        let p = shrink(
            &[0, 0, 255, 128, 255, 0, 0, 255],
            2,
            1,
            8,
            false,
            false,
            true,
            0,
        )
        .unwrap();
        assert_eq!(p.data(), &[128, 0, 0, 128, 0, 0, 255, 255]);
        let p = shrink(
            &[255, 0, 0, 255, 0, 0, 255, 255],
            2,
            1,
            8,
            true,
            false,
            false,
            1,
        )
        .unwrap();
        assert_eq!((p.width(), p.height()), (1, 2));
        assert_eq!(p.data(), &[0, 0, 255, 255, 255, 0, 0, 255]);
    }
    #[test]
    fn malformed_capture_dimensions_are_rejected() {
        assert!(shrink(&[0; 4], 2, 2, 8, true, false, false, 0).is_none());
    }
    #[test]
    fn closing_preview_releases_frames_and_invalidates_pending_results() {
        let mut c = Controller::new(false);
        c.images[0] = Some(Arc::new(Pixmap::new(10, 10).unwrap()));
        c.clear();
        assert!(c.images.iter().all(Option::is_none));
    }
}
