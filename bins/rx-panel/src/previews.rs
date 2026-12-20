#![forbid(unsafe_code)]

//! Bounded, on-demand native window thumbnails. Full-size captures never reach the UI thread.
#[path = "preview_native.rs"]
mod native;

use core_arena::InlineStr;
use core_ui::wayland::WakeHandle;
use std::collections::HashMap;
use std::io::Read;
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
    pub app: InlineStr<64>,
    pub title: InlineStr<96>,
    pub ordinal: usize,
}
#[derive(Clone, Copy)]
struct Request {
    generation: u64,
    targets: [Target; MAX_VISIBLE],
    len: usize,
}
struct ResultBatch {
    generation: u64,
    images: [Option<Pixmap>; MAX_VISIBLE],
}

pub struct Controller {
    tx: Option<mpsc::SyncSender<Request>>,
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
    last_active: InlineStr<32>,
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
        let sender = if live {
            std::thread::Builder::new()
                .name("panel-previews".into())
                .stack_size(512 * 1024)
                .spawn(move || worker(requests, worker_result, worker_cancel, worker_waker))
                .ok()
                .map(|_| tx)
        } else {
            None
        };
        Self {
            tx: sender,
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
            last_active: InlineStr::new(),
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
        }
    }
    pub fn poll(&mut self) -> bool {
        self.send_pending();
        let Some(batch) = self.result.lock().ok().and_then(|mut slot| slot.take()) else {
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
            let image = Arc::new(image);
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
        if self.priming {
            self.clear();
            return false;
        }
        true
    }
    pub fn prime(&mut self, target: Target) {
        if self.tx.is_none() || self.len != 0 || self.last_active == target.id {
            return;
        }
        self.last_active = target.id;
        let mut targets = [Target::default(); MAX_VISIBLE];
        targets[0] = target;
        self.request(targets, 1);
        self.priming = true;
    }

    pub fn forget(&mut self, id: &str) {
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
        if let Ok(mut slot) = self.result.lock() {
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
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel.store(u64::MAX, Ordering::Release);
    }
}
fn worker(
    rx: mpsc::Receiver<Request>,
    result: Arc<Mutex<Option<ResultBatch>>>,
    cancel: Arc<AtomicU64>,
    waker: Arc<OnceLock<WakeHandle>>,
) {
    let mut native = None;
    let kwin_capture_allowed = !std::path::Path::new("/sys/module/vmwgfx").is_dir();
    let mut kwin = None;
    while let Ok(mut request) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            request = newer;
        }
        if request.len == 0 {
            native = None;
            kwin = None;
            continue;
        }
        let mut images = std::array::from_fn(|_| None);
        for (i, target) in request.targets.iter().take(request.len).enumerate() {
            if cancel.load(Ordering::Acquire) != request.generation {
                break;
            }
            let image = if !target.uuid.is_empty() {
                if !kwin_capture_allowed {
                    continue;
                }
                if kwin.is_none() {
                    kwin = zbus::blocking::connection::Builder::session()
                        .ok()
                        .and_then(|b| b.method_timeout(Duration::from_secs(2)).build().ok());
                }
                kwin.as_ref()
                    .and_then(|conn| capture_kwin(conn, target.uuid.as_str()))
            } else {
                if native.is_none() {
                    native = native::Capture::connect();
                }
                native
                    .as_mut()
                    .and_then(|capture| capture.capture(target, &cancel, request.generation))
            };
            images[i] = image;
        }
        let mut notified = false;
        if let Ok(mut slot) = result.lock() {
            if cancel.load(Ordering::Acquire) == request.generation {
                *slot = Some(ResultBatch {
                    generation: request.generation,
                    images,
                });
                notified = true;
            }
        }
        if notified {
            if let Some(w) = waker.get() {
                w.wake();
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
    fn unavailable_capture_keeps_last_thumbnail_until_window_closes() {
        let mut controller = Controller::new(false);
        let mut targets = [Target::default(); MAX_VISIBLE];
        targets[0].id = InlineStr::from_str_truncate("wlr-1");
        controller.request(targets, 1);
        let mut images = std::array::from_fn(|_| None);
        images[0] = Pixmap::new(10, 10);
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
