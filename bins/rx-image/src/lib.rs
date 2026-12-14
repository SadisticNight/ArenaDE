#![forbid(unsafe_code)]

//! `rx-image`: LXImage-Qt-parity Wayland image viewer (`core-arena` + `core-ui` + `tiny-skia`).

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::icons::rasterize_svg_subset;
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, ColorRgba, InputState, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect, WakeHandle, XdgAppHandler, XdgWindowConfig,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "ico", "tif", "tiff",
];

const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DECODED_SIDE: u32 = 4096;
const MAX_DECODE_INPUT_SIDE: u32 = 16_384;
const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
const DEFAULT_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 16;
const PREFETCH_RADIUS: usize = 2;
const DECODE_QUEUE_CAP: usize = 32;

fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| IMAGE_EXTS.iter().any(|k| ext.eq_ignore_ascii_case(k)))
}

fn rgba_image_to_premul_pixmap(img: image::RgbaImage) -> Option<Pixmap> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let resized = if w > MAX_DECODED_SIDE || h > MAX_DECODED_SIDE {
        let scale = (MAX_DECODED_SIDE as f64 / w.max(h) as f64).min(1.0);
        let nw = ((w as f64 * scale).round() as u32).max(1);
        let nh = ((h as f64 * scale).round() as u32).max(1);
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (pw, ph) = resized.dimensions();
    let mut pm = Pixmap::new(pw, ph)?;
    let src = resized.as_raw();
    let dst = pm.data_mut();
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = s[3];
        if a == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        } else if a == 0 {
            d[0] = 0;
            d[1] = 0;
            d[2] = 0;
            d[3] = 0;
        } else {
            let a16 = a as u16;
            d[0] = ((s[0] as u16 * a16 + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a16 + 127) / 255) as u8;
            d[2] = ((s[2] as u16 * a16 + 127) / 255) as u8;
            d[3] = a;
        }
    }
    Some(pm)
}

fn load_image_pixmap(path: &Path) -> Result<(Pixmap, u64), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "svg" {
        let raw = core_ui::security::read_text(path, core_ui::security::THEME_LIMIT)
            .map_err(|e| format!("No se pudo leer SVG: {e}"))?;
        let pixmap = rasterize_svg_subset(&raw, 512, ColorRgba::rgb(0xE2, 0xE8, 0xF0))
            .ok_or_else(|| "SVG no soportado".to_string())?;
        return Ok((pixmap, raw.len() as u64));
    }

    let meta = fs::metadata(path).map_err(|e| format!("No se pudo leer: {e}"))?;
    if !meta.is_file() {
        return Err("La ruta no es un archivo regular".to_string());
    }
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err("Imagen demasiado grande (>64 MiB)".to_string());
    }

    let file = fs::File::open(path).map_err(|e| format!("No se pudo leer: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_IMAGE_FILE_BYTES) as usize);
    file.take(MAX_IMAGE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("No se pudo leer: {e}"))?;
    if bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
        return Err("Imagen demasiado grande (>64 MiB)".to_string());
    }
    let size_bytes = bytes.len() as u64;

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if let Ok(pm) = Pixmap::decode_png(&bytes) {
            if pm.width() <= MAX_DECODED_SIDE && pm.height() <= MAX_DECODED_SIDE {
                return Ok((pm, size_bytes));
            }
        }
    }

    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| format!("Formato de imagen no soportado: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_INPUT_SIDE);
    limits.max_image_height = Some(MAX_DECODE_INPUT_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let dyn_img = reader
        .decode()
        .map_err(|e| format!("Error al decodificar imagen: {e}"))?;
    let pm = rgba_image_to_premul_pixmap(dyn_img.into_rgba8())
        .ok_or_else(|| "Dimensiones de imagen inválidas".to_string())?;
    Ok((pm, size_bytes))
}

enum CacheState {
    Loading,
    Ready { pixmap: Arc<Pixmap>, file_size: u64 },
    Failed(InlineStr<96>),
}

struct CacheEntry {
    path: PathBuf,
    state: CacheState,
    last_used: u64,
    bytes: usize,
}

struct DecodeReq {
    generation: u64,
    path: PathBuf,
}

struct DecodeDone {
    generation: u64,
    path: PathBuf,
    outcome: Result<(Pixmap, u64), String>,
}

struct ImageCache {
    entries: Vec<CacheEntry>,
    budget_bytes: usize,
    total_bytes: usize,
    tick: u64,
    generation: Arc<AtomicU64>,
    req_tx: mpsc::SyncSender<DecodeReq>,
    res_rx: mpsc::Receiver<DecodeDone>,
    waker: Arc<OnceLock<WakeHandle>>,
}

impl ImageCache {
    fn new() -> Self {
        Self::with_budget(DEFAULT_CACHE_BUDGET_BYTES)
    }

    fn with_budget(budget_bytes: usize) -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<DecodeReq>(DECODE_QUEUE_CAP);
        let (res_tx, res_rx) = mpsc::channel::<DecodeDone>();
        let generation = Arc::new(AtomicU64::new(1));
        let waker: Arc<OnceLock<WakeHandle>> = Arc::new(OnceLock::new());

        let worker_gen = Arc::clone(&generation);
        let worker_waker = Arc::clone(&waker);
        let _ = std::thread::Builder::new()
            .name("rx-image-decode".into())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    if req.generation != worker_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let outcome = load_image_pixmap(&req.path);
                    if req.generation != worker_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    if res_tx
                        .send(DecodeDone {
                            generation: req.generation,
                            path: req.path,
                            outcome,
                        })
                        .is_err()
                    {
                        break;
                    }
                    if let Some(w) = worker_waker.get() {
                        w.wake();
                    }
                }
            });

        Self {
            entries: Vec::with_capacity(MAX_CACHE_ENTRIES),
            budget_bytes,
            total_bytes: 0,
            tick: 0,
            generation,
            req_tx,
            res_rx,
            waker,
        }
    }

    fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    fn reset_generation(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get_ready(&mut self, path: &Path) -> Option<(Arc<Pixmap>, u64)> {
        let tick = self.next_tick();
        for entry in &mut self.entries {
            if entry.path == path {
                entry.last_used = tick;
                if let CacheState::Ready { pixmap, file_size } = &entry.state {
                    return Some((Arc::clone(pixmap), *file_size));
                }
                return None;
            }
        }
        None
    }

    fn get_failed(&self, path: &Path) -> Option<&str> {
        self.entries.iter().find_map(|entry| {
            if entry.path == path {
                if let CacheState::Failed(msg) = &entry.state {
                    return Some(msg.as_str());
                }
            }
            None
        })
    }

    fn insert_ready(
        &mut self,
        path: PathBuf,
        pixmap: Arc<Pixmap>,
        file_size: u64,
        pinned: Option<&Path>,
    ) {
        let tick = self.next_tick();
        let bytes = pixmap.data().len();
        if let Some(entry) = self.entries.iter_mut().find(|e| e.path == path) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            entry.state = CacheState::Ready { pixmap, file_size };
            entry.last_used = tick;
            entry.bytes = bytes;
            self.total_bytes = self.total_bytes.saturating_add(bytes);
        } else {
            self.entries.push(CacheEntry {
                path,
                state: CacheState::Ready { pixmap, file_size },
                last_used: tick,
                bytes,
            });
            self.total_bytes = self.total_bytes.saturating_add(bytes);
        }
        self.evict_to_budget(pinned);
    }

    fn request(&mut self, path: &Path, pinned: Option<&Path>) {
        let tick = self.next_tick();
        if let Some(entry) = self.entries.iter_mut().find(|e| e.path == path) {
            entry.last_used = tick;
            return;
        }
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            self.evict_one_lru(pinned);
        }
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            return;
        }
        let gen = self.generation.load(Ordering::Relaxed);
        self.entries.push(CacheEntry {
            path: path.to_path_buf(),
            state: CacheState::Loading,
            last_used: tick,
            bytes: 0,
        });
        if self
            .req_tx
            .try_send(DecodeReq {
                generation: gen,
                path: path.to_path_buf(),
            })
            .is_err()
        {
            self.entries.pop();
        }
    }

    fn poll(&mut self, pinned: Option<&Path>) -> bool {
        let cur_gen = self.generation.load(Ordering::Relaxed);
        let mut updated = false;
        while let Ok(done) = self.res_rx.try_recv() {
            if done.generation != cur_gen {
                continue;
            }
            let Some(pos) = self.entries.iter().position(|e| e.path == done.path) else {
                // Evicted while decoding in background: do not resurrect.
                continue;
            };
            let entry = &mut self.entries[pos];
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            match done.outcome {
                Ok((pm, sz)) => {
                    let bytes = pm.data().len();
                    entry.state = CacheState::Ready {
                        pixmap: Arc::new(pm),
                        file_size: sz,
                    };
                    entry.bytes = bytes;
                    self.total_bytes = self.total_bytes.saturating_add(bytes);
                }
                Err(err) => {
                    entry.state = CacheState::Failed(InlineStr::from_str_truncate(&err));
                    entry.bytes = 0;
                }
            }
            updated = true;
        }
        if updated {
            self.evict_to_budget(pinned);
        }
        updated
    }

    fn evict_one_lru(&mut self, pinned: Option<&Path>) -> bool {
        let victim = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| pinned != Some(e.path.as_path()))
            .min_by_key(|(_, e)| e.last_used)
            .map(|(i, _)| i);
        let Some(idx) = victim else {
            return false;
        };
        let removed = self.entries.swap_remove(idx);
        self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        true
    }

    fn evict_to_budget(&mut self, pinned: Option<&Path>) {
        while self.total_bytes > self.budget_bytes || self.entries.len() > MAX_CACHE_ENTRIES {
            if !self.evict_one_lru(pinned) {
                break;
            }
        }
    }

    #[cfg(test)]
    fn cached_bytes(&self) -> usize {
        self.total_bytes
    }
}

fn rotate_pixmap_90_cw(src: &Pixmap) -> Option<Pixmap> {
    let sw = src.width();
    let sh = src.height();
    let mut dst = Pixmap::new(sh, sw)?;
    let sdata = src.data();
    let ddata = dst.data_mut();
    for y in 0..sh {
        for x in 0..sw {
            let si = ((y * sw + x) * 4) as usize;
            let dx = sh - 1 - y;
            let dy = x;
            let di = ((dy * sh + dx) * 4) as usize;
            ddata[di..di + 4].copy_from_slice(&sdata[si..si + 4]);
        }
    }
    Some(dst)
}

fn format_bytes_in(bytes: u64, bump: &Bump) -> &str {
    if bytes >= 1024 * 1024 {
        let mb = bytes as f32 / (1024.0 * 1024.0);
        CycleArena::alloc_fmt(bump, format_args!("{mb:.2} MiB"))
    } else if bytes >= 1024 {
        let kb = bytes as f32 / 1024.0;
        CycleArena::alloc_fmt(bump, format_args!("{kb:.1} KiB"))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{bytes} B"))
    }
}

struct ImageApp {
    siblings: Vec<PathBuf>,
    current_idx: usize,
    pixmap: Option<Arc<Pixmap>>,
    file_size: u64,
    fit_to_window: bool,
    zoom: f32,
    pan: (f32, f32),
    dragging: bool,
    last_drag_pos: (f32, f32),
    status_msg: InlineStr<96>,
    cache: ImageCache,
    loading_current: bool,
}

impl ImageApp {
    fn new(initial_path: Option<PathBuf>) -> Self {
        let mut app = Self {
            siblings: Vec::new(),
            current_idx: 0,
            pixmap: None,
            file_size: 0,
            fit_to_window: true,
            zoom: 1.0,
            pan: (0.0, 0.0),
            dragging: false,
            last_drag_pos: (0.0, 0.0),
            status_msg: InlineStr::from_str_truncate("Sin imagen"),
            cache: ImageCache::new(),
            loading_current: false,
        };
        if let Some(p) = initial_path {
            app.open_path(&p);
        }
        app
    }

    fn apply_ready_pixmap(&mut self, path: &Path, pm: Arc<Pixmap>, sz: u64) {
        self.pixmap = Some(pm);
        self.file_size = sz;
        self.fit_to_window = true;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.loading_current = false;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imagen");
        self.status_msg = InlineStr::from_str_truncate(name);
    }

    fn open_path(&mut self, path: &Path) {
        self.cache.reset_generation();
        self.siblings.clear();
        self.current_idx = 0;

        if path.is_dir() {
            self.scan_dir(path, None);
        } else {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            self.scan_dir(parent, Some(path));
            if self.siblings.is_empty() && path.is_file() {
                self.siblings.push(path.to_path_buf());
            }
        }

        let Some(cur_path) = self.siblings.get(self.current_idx).cloned() else {
            self.pixmap = None;
            self.loading_current = false;
            self.status_msg = InlineStr::from_str_truncate("No hay imágenes en esta carpeta");
            return;
        };

        match load_image_pixmap(&cur_path) {
            Ok((pm, sz)) => {
                let arc_pm = Arc::new(pm);
                self.cache
                    .insert_ready(cur_path.clone(), Arc::clone(&arc_pm), sz, Some(&cur_path));
                self.apply_ready_pixmap(&cur_path, arc_pm, sz);
            }
            Err(e) => {
                self.pixmap = None;
                self.loading_current = false;
                self.status_msg = InlineStr::from_str_truncate(&e);
            }
        }
        self.prefetch_neighbors();
    }

    fn scan_dir(&mut self, dir: &Path, target: Option<&Path>) {
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() && is_image_file(&p) {
                    self.siblings.push(p);
                }
            }
        }
        self.siblings.sort_by(|a, b| {
            a.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .cmp(
                    &b.file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase()),
                )
        });
        if let Some(t) = target {
            if let Some(idx) = self.siblings.iter().position(|p| p == t) {
                self.current_idx = idx;
            }
        }
    }

    fn prefetch_neighbors(&mut self) {
        let len = self.siblings.len();
        if len <= 1 {
            return;
        }
        let pinned_path = self.siblings.get(self.current_idx).cloned();
        let pinned = pinned_path.as_deref();
        for offset in 1..=PREFETCH_RADIUS {
            if offset >= len {
                break;
            }
            let next_idx = (self.current_idx + offset) % len;
            let next_path = self.siblings[next_idx].clone();
            self.cache.request(&next_path, pinned);

            let prev_idx = (self.current_idx + len - offset) % len;
            if prev_idx != next_idx {
                let prev_path = self.siblings[prev_idx].clone();
                self.cache.request(&prev_path, pinned);
            }
        }
    }

    fn sync_cache_poll(&mut self) {
        let cur_path = self.siblings.get(self.current_idx).cloned();
        let changed = self.cache.poll(cur_path.as_deref());
        if !changed || !self.loading_current {
            return;
        }
        if let Some(path) = cur_path {
            if let Some((pm, sz)) = self.cache.get_ready(&path) {
                self.apply_ready_pixmap(&path, pm, sz);
                self.prefetch_neighbors();
            } else if let Some(err) = self.cache.get_failed(&path) {
                self.pixmap = None;
                self.loading_current = false;
                self.status_msg = InlineStr::from_str_truncate(err);
            }
        }
    }

    fn load_current(&mut self) {
        let Some(path) = self.siblings.get(self.current_idx).cloned() else {
            self.pixmap = None;
            self.loading_current = false;
            self.status_msg = InlineStr::from_str_truncate("No hay imágenes en esta carpeta");
            return;
        };
        if let Some((pm, sz)) = self.cache.get_ready(&path) {
            self.apply_ready_pixmap(&path, pm, sz);
            self.prefetch_neighbors();
            return;
        }
        if let Some(err) = self.cache.get_failed(&path) {
            self.pixmap = None;
            self.loading_current = false;
            self.status_msg = InlineStr::from_str_truncate(err);
            self.prefetch_neighbors();
            return;
        }
        self.pixmap = None;
        self.loading_current = true;
        self.status_msg = InlineStr::from_str_truncate("Cargando...");
        self.cache.request(&path, Some(&path));
        self.prefetch_neighbors();
    }

    fn prev_image(&mut self) {
        if self.siblings.len() > 1 {
            self.current_idx = if self.current_idx == 0 {
                self.siblings.len() - 1
            } else {
                self.current_idx - 1
            };
            self.load_current();
        }
    }

    fn next_image(&mut self) {
        if self.siblings.len() > 1 {
            self.current_idx = (self.current_idx + 1) % self.siblings.len();
            self.load_current();
        }
    }

    fn effective_zoom(&self, view_w: f32, view_h: f32) -> f32 {
        let Some(pm) = self.pixmap.as_ref() else {
            return 1.0;
        };
        if self.fit_to_window {
            let sx = (view_w - 16.0).max(16.0) / pm.width().max(1) as f32;
            let sy = (view_h - 16.0).max(16.0) / pm.height().max(1) as f32;
            sx.min(sy).clamp(0.05, 1.0)
        } else {
            self.zoom
        }
    }

    fn zoom_by(&mut self, factor: f32, view_w: f32, view_h: f32) {
        let cur = self.effective_zoom(view_w, view_h);
        self.fit_to_window = false;
        self.zoom = (cur * factor).clamp(0.05, 16.0);
    }

    fn rotate_cw(&mut self) {
        if let Some(pm) = self.pixmap.take() {
            if let Some(rot) = rotate_pixmap_90_cw(pm.as_ref()) {
                self.pixmap = Some(Arc::new(rot));
                self.pan = (0.0, 0.0);
            } else {
                self.pixmap = Some(pm);
            }
        }
    }
}

impl XdgAppHandler for ImageApp {
    fn uses_window_material(&self) -> bool {
        false
    }
    fn set_waker(&mut self, waker: WakeHandle) {
        self.cache.set_waker(waker);
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        self.sync_cache_poll();
        if input.key_escape || input.captured_shortcut.as_str() == "Control+Q" {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let view_h_est = (h - 68.0).max(100.0);
        let view_w_est = (w - 16.0).max(100.0);

        if input.key_left {
            self.prev_image();
        } else if input.key_right || input.key_space {
            self.next_image();
        } else if input.key_backspace {
            self.prev_image();
        }
        match input.captured_shortcut.as_str() {
            "Control+0" => {
                self.fit_to_window = true;
                self.pan = (0.0, 0.0);
            }
            "Control+1" => {
                self.fit_to_window = false;
                self.zoom = 1.0;
                self.pan = (0.0, 0.0);
            }
            "Control+plus" | "Control+equal" => self.zoom_by(1.2, view_w_est, view_h_est),
            "Control+minus" => self.zoom_by(1.0 / 1.2, view_w_est, view_h_est),
            "Control+R" => self.rotate_cw(),
            _ => {}
        }
        if input.typed_text.as_str() == "r" || input.typed_text.as_str() == "R" {
            self.rotate_cw();
        } else if input.typed_text.as_str() == "+" || input.typed_text.as_str() == "=" {
            self.zoom_by(1.2, view_w_est, view_h_est);
        } else if input.typed_text.as_str() == "-" {
            self.zoom_by(1.0 / 1.2, view_w_est, view_h_est);
        }

        canvas.clear(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);
        let inner = root.inset(8.0);

        // 1. Top toolbar
        let (toolbar, rest) = inner.split_top(28.0);
        let mut bx = toolbar.x;
        let has_nav = self.siblings.len() > 1;
        let has_img = self.pixmap.is_some();

        let prev_btn = UiRect::new(bx, toolbar.y, 76.0, toolbar.h);
        bx += 80.0;
        if (ButtonWidget {
            rect: prev_btn,
            label: "< Ant",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_nav,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.prev_image();
        }

        let next_btn = UiRect::new(bx, toolbar.y, 76.0, toolbar.h);
        bx += 84.0;
        if (ButtonWidget {
            rect: next_btn,
            label: "Sig >",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_nav,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.next_image();
        }

        let zoom_out_btn = UiRect::new(bx, toolbar.y, 32.0, toolbar.h);
        bx += 36.0;
        if (ButtonWidget {
            rect: zoom_out_btn,
            label: "-",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_img,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.zoom_by(1.0 / 1.2, view_w_est, view_h_est);
        }

        let zoom_in_btn = UiRect::new(bx, toolbar.y, 32.0, toolbar.h);
        bx += 36.0;
        if (ButtonWidget {
            rect: zoom_in_btn,
            label: "+",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_img,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.zoom_by(1.2, view_w_est, view_h_est);
        }

        let fit_btn = UiRect::new(bx, toolbar.y, 68.0, toolbar.h);
        bx += 72.0;
        if (ButtonWidget {
            rect: fit_btn,
            label: "Ajustar",
            variant: if self.fit_to_window {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: !has_img,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.fit_to_window = true;
            self.pan = (0.0, 0.0);
        }

        let orig_btn = UiRect::new(bx, toolbar.y, 48.0, toolbar.h);
        bx += 52.0;
        if (ButtonWidget {
            rect: orig_btn,
            label: "1:1",
            variant: if !self.fit_to_window && (self.zoom - 1.0).abs() < 0.02 {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: !has_img,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.fit_to_window = false;
            self.zoom = 1.0;
            self.pan = (0.0, 0.0);
        }

        let rot_btn = UiRect::new(bx, toolbar.y, 82.0, toolbar.h);
        if (ButtonWidget {
            rect: rot_btn,
            label: "Rotar 90",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_img,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.rotate_cw();
        }

        // 2. Viewport & Status bar
        let (_, rest) = rest.split_top(6.0);
        let status_h = 22.0;
        let view_r = UiRect::new(rest.x, rest.y, rest.w, (rest.h - status_h - 4.0).max(80.0));
        let status_r = UiRect::new(rest.x, view_r.y + view_r.h + 4.0, rest.w, status_h);

        RectWidget::bordered(view_r, theme.bg_panel, theme.border).draw(canvas, theme);

        // Mouse wheel zoom & drag-pan inside viewport
        if view_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
            if input.scroll_delta_y < 0.0 {
                self.zoom_by(1.15, view_r.w, view_r.h);
            } else if input.scroll_delta_y > 0.0 {
                self.zoom_by(1.0 / 1.15, view_r.w, view_r.h);
            }
            if input.pointer_just_pressed && !self.fit_to_window {
                self.dragging = true;
                self.last_drag_pos = input.pointer_pos;
            }
        }
        if !input.pointer_pressed {
            self.dragging = false;
        } else if self.dragging {
            let dx = input.pointer_pos.0 - self.last_drag_pos.0;
            let dy = input.pointer_pos.1 - self.last_drag_pos.1;
            self.pan.0 += dx;
            self.pan.1 += dy;
            self.last_drag_pos = input.pointer_pos;
        }

        let eff_zoom = self.effective_zoom(view_r.w, view_r.h);
        if let Some(ref pm) = self.pixmap {
            let draw_w = pm.width() as f32 * eff_zoom;
            let draw_h = pm.height() as f32 * eff_zoom;
            let dx = view_r.x + (view_r.w - draw_w) * 0.5 + self.pan.0;
            let dy = view_r.y + (view_r.h - draw_h) * 0.5 + self.pan.1;
            let tf = Transform::from_scale(eff_zoom, eff_zoom).post_translate(dx, dy);
            let mut clip_mask = tiny_skia::Mask::new(canvas.width(), canvas.height());
            if let Some(ref mut mask) = clip_mask {
                let mut pb = tiny_skia::PathBuilder::new();
                if let Some(sk_r) = tiny_skia::Rect::from_xywh(
                    view_r.x + 1.0,
                    view_r.y + 1.0,
                    (view_r.w - 2.0).max(1.0),
                    (view_r.h - 2.0).max(1.0),
                ) {
                    pb.push_rect(sk_r);
                    if let Some(path) = pb.finish() {
                        mask.fill_path(
                            &path,
                            tiny_skia::FillRule::Winding,
                            false,
                            Transform::identity(),
                        );
                        canvas.pixmap_mut().draw_pixmap(
                            0,
                            0,
                            (**pm).as_ref(),
                            &PixmapPaint::default(),
                            tf,
                            Some(mask),
                        );
                    }
                }
            } else {
                canvas.pixmap_mut().draw_pixmap(
                    0,
                    0,
                    (**pm).as_ref(),
                    &PixmapPaint::default(),
                    tf,
                    None,
                );
            }
        } else {
            canvas.draw_text_aligned(
                text,
                self.status_msg.as_str(),
                view_r,
                theme.text_secondary,
                14.0,
                20.0,
                TextAlign::Center,
            );
        }

        // 3. Status bar
        if let Some(ref pm) = self.pixmap {
            let sz_s = format_bytes_in(self.file_size, bump);
            let pct = (eff_zoom * 100.0).round() as u32;
            let left_txt = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{}  |  {}x{}  |  {}  |  {}%  |  {}/{}",
                    self.status_msg.as_str(),
                    pm.width(),
                    pm.height(),
                    sz_s,
                    pct,
                    self.current_idx + 1,
                    self.siblings.len().max(1)
                ),
            );
            canvas.draw_text(text, left_txt, status_r, theme.text_secondary, 11.5);
        } else {
            canvas.draw_text(
                text,
                "Uso: rx-image <ruta_imagen>",
                status_r,
                theme.text_secondary,
                11.5,
            );
        }
        canvas.draw_text_aligned(
            text,
            "<-/->: Navegar | Rueda/+/-: Zoom | R: Rotar | Esc: Cerrar",
            status_r,
            theme.text_secondary,
            11.0,
            15.0,
            TextAlign::Right,
        );

        true
    }
}

fn run_self_test() {
    let app = ImageApp::new(None);
    assert!(app.pixmap.is_none());
    println!("rx-image self-test ok");
}

pub fn run_main() {
    let mut target: Option<PathBuf> = None;
    for arg in core_arena::applet_args() {
        if arg == "--self-test" {
            run_self_test();
            return;
        }
        target = Some(PathBuf::from(arg));
    }

    let app = ImageApp::new(target);
    let win_cfg = XdgWindowConfig {
        title: "Visor de imágenes — ArenaDE",
        app_id: "rx-image",
        width: 860,
        height: 580,
        resizable: true,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-image: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_image_extensions() {
        assert!(is_image_file(Path::new("photo.PNG")));
        assert!(is_image_file(Path::new("pic.jpeg")));
        assert!(!is_image_file(Path::new("notes.txt")));
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let mut app = ImageApp::new(None);
        app.pixmap = Pixmap::new(64, 64).map(Arc::new);
        let mut canvas = SurfaceCanvas::new(860, 580).expect("canvas");
        let mut text = TextEngine::new();
        let theme = Theme::default();
        let input = InputState::new();
        let mut arena = CycleArena::new();

        for _ in 0..5 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        let baseline_cap = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline_cap);
    }

    #[test]
    fn decodes_png_jpeg_gif_bmp_natively_without_external_tools() {
        let dir = tempfile::tempdir().unwrap();
        let rgba = image::RgbaImage::from_pixel(16, 12, image::Rgba([200, 100, 50, 128]));
        let rgb = image::RgbImage::from_pixel(20, 10, image::Rgb([30, 140, 220]));

        let png_path = dir.path().join("sample.png");
        rgba.save_with_format(&png_path, image::ImageFormat::Png)
            .unwrap();
        let jpg_path = dir.path().join("sample.jpg");
        rgb.save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .unwrap();
        let gif_path = dir.path().join("sample.gif");
        rgba.save_with_format(&gif_path, image::ImageFormat::Gif)
            .unwrap();
        let bmp_path = dir.path().join("sample.bmp");
        rgb.save_with_format(&bmp_path, image::ImageFormat::Bmp)
            .unwrap();

        let (pm_png, _) = load_image_pixmap(&png_path).unwrap();
        assert_eq!((pm_png.width(), pm_png.height()), (16, 12));
        let (pm_jpg, _) = load_image_pixmap(&jpg_path).unwrap();
        assert_eq!((pm_jpg.width(), pm_jpg.height()), (20, 10));
        let (pm_gif, _) = load_image_pixmap(&gif_path).unwrap();
        assert_eq!((pm_gif.width(), pm_gif.height()), (16, 12));
        let (pm_bmp, _) = load_image_pixmap(&bmp_path).unwrap();
        assert_eq!((pm_bmp.width(), pm_bmp.height()), (20, 10));
    }

    #[test]
    fn cache_evicts_lru_to_stay_within_byte_budget_and_keeps_pinned() {
        // Each 32x32 pixmap uses 32 * 32 * 4 = 4096 bytes.
        let mut cache = ImageCache::with_budget(8192);
        let p1 = PathBuf::from("a.png");
        let p2 = PathBuf::from("b.png");
        let p3 = PathBuf::from("c.png");

        cache.insert_ready(
            p1.clone(),
            Arc::new(Pixmap::new(32, 32).unwrap()),
            10,
            Some(&p1),
        );
        cache.insert_ready(
            p2.clone(),
            Arc::new(Pixmap::new(32, 32).unwrap()),
            10,
            Some(&p1),
        );
        assert_eq!(cache.cached_bytes(), 8192);

        // Touch p1 via request/get_ready? Keep p1 pinned when inserting p3 so p2 must be evicted.
        cache.insert_ready(
            p3.clone(),
            Arc::new(Pixmap::new(32, 32).unwrap()),
            10,
            Some(&p1),
        );
        assert!(cache.cached_bytes() <= 8192);
        assert!(cache.get_ready(&p1).is_some());
        assert!(cache.get_ready(&p2).is_none());
        assert!(cache.get_ready(&p3).is_some());
    }

    #[test]
    fn background_prefetch_loads_neighbors_and_drops_stale_generations() {
        let dir = tempfile::tempdir().unwrap();
        let img1 = dir.path().join("01.png");
        let img2 = dir.path().join("02.jpg");
        let img3 = dir.path().join("03.bmp");

        let px = image::RgbImage::from_pixel(12, 12, image::Rgb([10, 120, 240]));
        px.save_with_format(&img1, image::ImageFormat::Png).unwrap();
        px.save_with_format(&img2, image::ImageFormat::Jpeg)
            .unwrap();
        px.save_with_format(&img3, image::ImageFormat::Bmp).unwrap();

        let mut app = ImageApp::new(Some(img1.clone()));
        assert!(app.pixmap.is_some());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            app.sync_cache_poll();
            if app.cache.get_ready(&img2).is_some() && app.cache.get_ready(&img3).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.cache.get_ready(&img2).is_some());
        assert!(app.cache.get_ready(&img3).is_some());

        // Switching generation drops cached entries and prevents stale results from appearing.
        app.cache.reset_generation();
        assert_eq!(app.cache.cached_bytes(), 0);
        assert!(app.cache.get_ready(&img2).is_none());
    }
}
