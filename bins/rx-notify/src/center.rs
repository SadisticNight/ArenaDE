#![forbid(unsafe_code)]

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ColorRgba, IconCache, InputState, KeyboardInteractivity,
    Layer, LayerAppHandler, LayerSurfaceConfig, LocalTimezone, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect, WakeHandle,
};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

const MONTHS: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];
const DAYS: [&str; 7] = [
    "lunes",
    "martes",
    "miércoles",
    "jueves",
    "viernes",
    "sábado",
    "domingo",
];
const SHORT_MONTHS: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];
const ICONS: [&str; 7] = [
    "alert_snooze",
    "dismiss",
    "chevron_down",
    "chevron_up",
    "subtract",
    "add",
    "stop",
];
#[derive(Copy, Clone, Debug)]
pub struct HistorySlot {
    pub app_name: InlineStr<48>,
    pub summary: InlineStr<96>,
    pub body: InlineStr<160>,
    pub time_hm: InlineStr<12>,
    pub icon: core_ui::IconRef,
    pub image: InlineStr<256>,
}
fn runtime_file(name: &str) -> PathBuf {
    core_ui::security::runtime_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(name)
}
fn history_path() -> PathBuf {
    runtime_file("rx-notify-history.tsv")
}
fn focus_path() -> PathBuf {
    runtime_file("rx-notify-focus.state")
}
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
fn field(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}
pub fn append_history_entry(
    tz: &LocalTimezone,
    app: &str,
    summary: &str,
    body: &str,
    icon: &str,
    image: &str,
) {
    let (h, m, _) = tz.now_local_hms();
    let existing = std::fs::read_to_string(history_path()).unwrap_or_default();
    let mut lines: Vec<&str> = existing.lines().collect();
    if lines.len() > 15 {
        lines.drain(..lines.len() - 15);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!(
        "{}\t{}\t{}\t{h:02}:{m:02}\t{}\t{}\n",
        field(app),
        field(summary),
        field(super::strip_basic_markup(body).as_str()),
        field(icon),
        field(image)
    ));
    let _ = std::fs::write(history_path(), out);
}
fn load_history(out: &mut FixedSlotArena<HistorySlot, 16>) {
    out.clear();
    let Ok(raw) = std::fs::read_to_string(history_path()) else {
        return;
    };
    for line in raw.lines().rev().take(16) {
        let mut p = line.split('\t');
        let app = p.next().unwrap_or("");
        let summary = p.next().unwrap_or("");
        let body = p.next().unwrap_or("");
        let time = p.next().unwrap_or("");
        let icon = p.next().unwrap_or("");
        let image = p.next().unwrap_or("");
        if summary.is_empty() && body.is_empty() {
            continue;
        }
        let _ = out.insert(HistorySlot {
            app_name: InlineStr::from_str_truncate(app),
            summary: InlineStr::from_str_truncate(summary),
            body: InlineStr::from_str_truncate(body),
            time_hm: InlineStr::from_str_truncate(time),
            icon: InlineStr::from_str_truncate(icon),
            image: InlineStr::from_str_truncate(image),
        });
    }
}
fn save_history(store: &FixedSlotArena<HistorySlot, 16>) {
    let rows: Vec<_> = store.iter().map(|(_, s)| s).collect();
    let mut raw = String::new();
    for s in rows.into_iter().rev() {
        raw.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            s.app_name, s.summary, s.body, s.time_hm, s.icon, s.image
        ));
    }
    let _ = std::fs::write(history_path(), raw);
}
fn thumbnail(path: &str) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let path = path.strip_prefix("file://").unwrap_or(path);
    let mut f = std::fs::File::open(path).ok()?;
    if f.metadata().ok()?.len() > 8 * 1024 * 1024 {
        return None;
    }
    let mut hdr = [0u8; 24];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(hdr[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(hdr[20..24].try_into().ok()?);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let src = Pixmap::load_png(path).ok()?;
    let mut dst = Pixmap::new(336, 148)?;
    let scale = (336.0 / src.width() as f32).max(148.0 / src.height() as f32);
    let dx = (336.0 - src.width() as f32 * scale) / 2.0;
    let dy = (148.0 - src.height() as f32 * scale) / 2.0;
    dst.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &PixmapPaint::default(),
        Transform::from_scale(scale, scale).post_translate(dx, dy),
        None,
    );
    Some(dst)
}
const MAX_PREVIEWS: usize = 16;

struct PreviewSlot {
    occupied: bool,
    path: InlineStr<256>,
    pixmap: Option<Pixmap>,
    pending: bool,
    last_used: u64,
}

impl PreviewSlot {
    fn empty() -> Self {
        Self {
            occupied: false,
            path: InlineStr::new(),
            pixmap: None,
            pending: false,
            last_used: 0,
        }
    }
}

struct PreviewWorker {
    tx: mpsc::SyncSender<InlineStr<256>>,
    rx: mpsc::Receiver<(InlineStr<256>, Option<Pixmap>)>,
    waker: Arc<OnceLock<WakeHandle>>,
}

struct PreviewCache {
    slots: [PreviewSlot; MAX_PREVIEWS],
    tick: u64,
    worker: Option<PreviewWorker>,
}

impl PreviewCache {
    fn new(background: bool) -> Self {
        let worker = if background {
            let (tx, requests) = mpsc::sync_channel::<InlineStr<256>>(MAX_PREVIEWS);
            let (results, rx) = mpsc::sync_channel::<(InlineStr<256>, Option<Pixmap>)>(MAX_PREVIEWS);
            let waker = Arc::new(OnceLock::<WakeHandle>::new());
            let worker_waker = Arc::clone(&waker);
            std::thread::spawn(move || {
                while let Ok(path) = requests.recv() {
                    let loaded = thumbnail(path.as_str());
                    if results.send((path, loaded)).is_err() {
                        break;
                    }
                    if let Some(w) = worker_waker.get() {
                        w.wake();
                    }
                }
            });
            Some(PreviewWorker { tx, rx, waker })
        } else {
            None
        };
        Self {
            slots: std::array::from_fn(|_| PreviewSlot::empty()),
            tick: 0,
            worker,
        }
    }

    fn set_waker(&self, waker: WakeHandle) {
        if let Some(worker) = &self.worker {
            let _ = worker.waker.set(waker);
        }
    }

    fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            let result = self.worker.as_ref().and_then(|w| w.rx.try_recv().ok());
            let Some((path, pm)) = result else {
                break;
            };
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            if let Some(slot) = self
                .slots
                .iter_mut()
                .find(|s| s.occupied && s.path.as_str() == path.as_str())
            {
                slot.pixmap = pm;
                slot.pending = false;
                slot.last_used = tick;
            } else {
                let idx = self.evict_or_empty_idx();
                self.slots[idx] = PreviewSlot {
                    occupied: true,
                    path,
                    pixmap: pm,
                    pending: false,
                    last_used: tick,
                };
            }
            changed = true;
        }
        changed
    }

    fn evict_or_empty_idx(&self) -> usize {
        if let Some(idx) = self.slots.iter().position(|s| !s.occupied) {
            return idx;
        }
        let mut best_idx = 0usize;
        let mut best_tick = u64::MAX;
        for (i, slot) in self.slots.iter().enumerate() {
            if !slot.pending && slot.last_used < best_tick {
                best_tick = slot.last_used;
                best_idx = i;
            }
        }
        best_idx
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            *slot = PreviewSlot::empty();
        }
    }

    fn get_or_request(&mut self, path: &str) -> Option<&Pixmap> {
        if path.is_empty() {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.occupied && s.path.as_str() == path)
        {
            self.slots[idx].last_used = tick;
            return self.slots[idx].pixmap.as_ref();
        }
        if let Some(worker) = &self.worker {
            let key = InlineStr::<256>::from_str_truncate(path);
            if worker.tx.try_send(key).is_ok() {
                let idx = self.evict_or_empty_idx();
                self.slots[idx] = PreviewSlot {
                    occupied: true,
                    path: key,
                    pixmap: None,
                    pending: true,
                    last_used: tick,
                };
            }
        }
        None
    }
}

pub struct FocusCache {
    path: PathBuf,
    modified: Option<(Option<SystemTime>, u64)>,
    end: Option<u64>,
}

impl FocusCache {
    pub fn new() -> Self {
        Self {
            path: focus_path(),
            modified: None,
            end: None,
        }
    }

    pub fn refresh(&mut self) -> (Option<u64>, bool) {
        let prev = self.end;
        let meta = std::fs::metadata(&self.path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        if meta != self.modified {
            self.modified = meta;
            if meta.is_some() {
                let parsed = std::fs::read_to_string(&self.path)
                    .ok()
                    .and_then(|raw| raw.split_whitespace().next()?.parse::<u64>().ok());
                self.end = parsed.filter(|&e| e > unix_now());
            } else {
                self.end = None;
            }
        } else if self.end.is_some_and(|e| e <= unix_now()) {
            self.end = None;
        }
        (self.end, self.end != prev)
    }

    pub fn is_active(&mut self) -> bool {
        self.refresh().0.is_some()
    }

    pub fn clear(&mut self) {
        self.modified = None;
        self.end = None;
    }
}

fn center_socket_path() -> Option<PathBuf> {
    Some(core_ui::security::runtime_dir()?.join("rx-notify-center.sock"))
}
fn try_toggle_existing_center() -> bool {
    if let Some(path) = center_socket_path() {
        if let Ok(mut s) = core_ui::security::connect_private_socket(&path) {
            let _ = s.write_all(b"close");
            return true;
        }
    }
    false
}
fn spawn_center_listener(waker: Arc<OnceLock<WakeHandle>>) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let Some(path) = center_socket_path() else {
        return flag;
    };
    let _ = std::fs::remove_file(&path);
    if let Ok(listener) = core_ui::security::bind_private_socket(&path) {
        let f = flag.clone();
        std::thread::spawn(move || {
            if let Some(mut s) = listener
                .incoming()
                .flatten()
                .find(core_ui::security::same_user)
            {
                let mut buf = [0u8; 16];
                let _ = s.read(&mut buf);
                f.store(true, Ordering::Relaxed);
                if let Some(w) = waker.get() {
                    w.wake();
                }
            }
            let _ = std::fs::remove_file(path);
        });
    }
    flag
}
#[derive(Copy, Clone, PartialEq, Eq)]
enum CalendarView {
    Days,
    Months,
    Years,
}
#[derive(Copy, Clone)]
enum Pending {
    Clear,
    Remove(SlotId),
    RemoveApp(InlineStr<48>),
    MuteApp(InlineStr<48>),
    Dnd,
    Settings,
    OpenImage(SlotId),
    Focus,
}
pub struct ActionCenterApp {
    pub history: FixedSlotArena<HistorySlot, 16>,
    pub expanded: bool,
    pub dnd: bool,
    configured_dnd: bool,
    live_system: bool,
    close_flag: Arc<AtomicBool>,
    close_waker: Arc<OnceLock<WakeHandle>>,
    closing: bool,
    next_anim_frame: Option<Instant>,
    slide_offset: f32,
    tz: LocalTimezone,
    year: i32,
    month: u32,
    selected: (i32, u32, u32),
    calendar_view: CalendarView,
    offset: usize,
    expanded_app: InlineStr<48>,
    expanded_cards: [Option<SlotId>; 16],
    menu_card: Option<SlotId>,
    icons: IconCache,
    fluent: [InlineStr<192>; 7],
    previews: PreviewCache,
    pending: [Option<Pending>; 4],
    pending_len: usize,
    history_file: PathBuf,
    modified: Option<SystemTime>,
    focus: FocusCache,
    focus_minutes: u32,
    focus_end: Option<u64>,
    last_focus_sec: Option<u64>,
    keyboard_focus: usize,
    last_h: f32,
    redraw: bool,
}
impl ActionCenterApp {
    #[cfg(test)]
    pub fn new(live_system: bool, close_flag: Arc<AtomicBool>) -> Self {
        Self::new_with_waker(live_system, close_flag, Arc::new(OnceLock::new()))
    }

    fn new_with_waker(
        live_system: bool,
        close_flag: Arc<AtomicBool>,
        close_waker: Arc<OnceLock<WakeHandle>>,
    ) -> Self {
        let cfg = ArenaConfig::load_or_default();
        let tz = LocalTimezone::load_system();
        let (y, m, d, _) = tz.now_local_ymd();
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
            .unwrap_or_default()
            .join("arenade/menu-icons");
        let fluent = std::array::from_fn(|i| {
            let file = format!("{}_24_regular.svg", ICONS[i]);
            let installed = base.join(&file);
            let path = if installed.is_file() {
                installed
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../assets/icons/fluent-menu")
                    .join(file)
            };
            InlineStr::from_str_truncate(&path.canonicalize().unwrap_or(path).to_string_lossy())
        });
        let icons = if live_system {
            IconCache::new_persistent_background(cfg.icon_theme.as_str())
        } else {
            IconCache::new(cfg.icon_theme.as_str())
        };
        let mut app = Self {
            history: FixedSlotArena::new(),
            expanded: true,
            dnd: cfg.notify_dnd,
            configured_dnd: cfg.notify_dnd,
            live_system,
            close_flag,
            close_waker,
            closing: false,
            next_anim_frame: None,
            slide_offset: if live_system { 360.0 } else { 0.0 },
            tz,
            year: y,
            month: m,
            selected: (y, m, d),
            calendar_view: CalendarView::Days,
            offset: 0,
            expanded_app: InlineStr::new(),
            expanded_cards: [None; 16],
            menu_card: None,
            icons,
            fluent,
            previews: PreviewCache::new(live_system),
            pending: [None; 4],
            pending_len: 0,
            history_file: history_path(),
            modified: None,
            focus: FocusCache::new(),
            focus_minutes: 30,
            focus_end: None,
            last_focus_sec: None,
            keyboard_focus: 0,
            last_h: 0.0,
            redraw: false,
        };
        if live_system {
            app.reload();
            let (focus, _) = app.focus.refresh();
            app.focus_end = focus;
            app.last_focus_sec = focus.map(|e| e.saturating_sub(unix_now()));
            app.dnd = app.configured_dnd || focus.is_some();
        } else {
            let _ = app.history.insert(HistorySlot {
                app_name: InlineStr::from_str_truncate("ArenaDE"),
                summary: InlineStr::from_str_truncate("Compilación completada"),
                body: InlineStr::from_str_truncate(
                    "Todos los controles se completaron correctamente.",
                ),
                time_hm: InlineStr::from_str_truncate("16:54"),
                icon: InlineStr::new(),
                image: InlineStr::new(),
            });
        }
        app
    }
    fn push_pending_into(
        pending: &mut [Option<Pending>],
        pending_len: &mut usize,
        action: Pending,
    ) {
        if *pending_len < pending.len() {
            pending[*pending_len] = Some(action);
            *pending_len += 1;
        } else {
            pending[pending.len() - 1] = Some(action);
        }
    }
    fn push_pending(&mut self, action: Pending) {
        Self::push_pending_into(&mut self.pending, &mut self.pending_len, action);
    }
    fn reload(&mut self) {
        load_history(&mut self.history);
        self.modified = std::fs::metadata(&self.history_file)
            .ok()
            .and_then(|m| m.modified().ok());
    }
    fn draw_triangle_up(c: &mut SurfaceCanvas, cx: f32, cy: f32, color: ColorRgba) {
        for row in 0..5 {
            let w = (row * 2 + 1) as f32;
            c.fill_rect(
                UiRect::new(cx - w * 0.5, cy - 2.0 + row as f32, w, 1.0),
                color,
            );
        }
    }
    fn draw_triangle_down(c: &mut SurfaceCanvas, cx: f32, cy: f32, color: ColorRgba) {
        for row in 0..5 {
            let w = ((4 - row) * 2 + 1) as f32;
            c.fill_rect(
                UiRect::new(cx - w * 0.5, cy - 2.0 + row as f32, w, 1.0),
                color,
            );
        }
    }
    fn draw_triangle_right(c: &mut SurfaceCanvas, cx: f32, cy: f32, color: ColorRgba) {
        for col in 0..5 {
            let h = ((4 - col) * 2 + 1) as f32;
            c.fill_rect(
                UiRect::new(cx - 2.0 + col as f32, cy - h * 0.5, 1.0, h),
                color,
            );
        }
    }
    fn label_color(
        c: &mut SurfaceCanvas,
        t: &mut TextEngine,
        label: &str,
        r: UiRect,
        color: ColorRgba,
        size: f32,
    ) {
        c.draw_text_system_sans(t, label, r, color, size, 20.0, TextAlign::Left);
    }
    fn label(
        c: &mut SurfaceCanvas,
        t: &mut TextEngine,
        theme: &Theme,
        label: &str,
        r: UiRect,
        size: f32,
    ) {
        Self::label_color(c, t, label, r, theme.text_primary, size);
    }
    fn hit(&self, r: UiRect, input: &InputState, id: usize) -> bool {
        (r.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_released)
            || (self.keyboard_focus == id && (input.key_enter || input.key_space))
    }
    #[allow(clippy::too_many_arguments)]
    fn icon_button(
        &mut self,
        c: &mut SurfaceCanvas,
        input: &InputState,
        theme: &Theme,
        r: UiRect,
        icon: usize,
        id: usize,
        boxed: bool,
        tint: ColorRgba,
    ) -> bool {
        let hovered =
            r.contains(input.pointer_pos.0, input.pointer_pos.1) || self.keyboard_focus == id;
        if boxed {
            let fill = if hovered {
                theme.bg_hover
            } else {
                theme.bg_widget
            };
            c.fill_rounded_rect(r, 4.0, fill);
            c.stroke_rounded_rect(r, 4.0, 1.0, theme.border);
        } else if hovered {
            c.fill_rounded_rect(r, 4.0, theme.bg_hover);
        }
        self.icons
            .draw_monochrome_icon(c, self.fluent[icon].as_str(), r.inset(6.0), tint);
        self.hit(r, input, id)
    }
    fn change_month(&mut self, step: i32) {
        let value = self.year * 12 + self.month as i32 - 1 + step;
        self.year = value.div_euclid(12);
        self.month = value.rem_euclid(12) as u32 + 1;
    }
    fn calendar_height(&self, h: f32) -> f32 {
        if self.expanded {
            358.0_f32
                .min(h - 12.0 - if self.dnd { 300.0 } else { 256.0 })
                .max(260.0)
        } else {
            96.0
        }
    }
    fn notifications_rect(&self, w: f32, h: f32) -> UiRect {
        let ch = self.calendar_height(h);
        let max_nh = (h - ch - 12.0).max(160.0);
        if self.history.is_empty() {
            let nh = (if self.dnd { 300.0_f32 } else { 256.0_f32 }).min(max_nh);
            UiRect::new(0.0, (h - ch - 12.0 - nh).max(0.0), w, nh)
        } else {
            UiRect::new(0.0, 0.0, w, max_nh)
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn calendar(
        &mut self,
        c: &mut SurfaceCanvas,
        t: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        b: &Bump,
        r: UiRect,
    ) {
        RectWidget::rounded_bordered(r, theme.bg_panel, theme.border, 8.0).draw_surface(c, theme);
        c.fill_rect(
            UiRect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, 45.0),
            ColorRgba::rgba(0, 0, 0, 28),
        );
        let (y, m, d, wd) = self.tz.now_local_ymd();
        let date = CycleArena::alloc_fmt(
            b,
            format_args!("{}, {} de {}", DAYS[wd as usize], d, MONTHS[m as usize - 1]),
        );
        let date_r = UiRect::new(r.x + 16.0, r.y + 6.0, r.w - 72.0, 34.0);
        Self::label(c, t, theme, date, date_r, 13.0);
        if input.pointer_just_released && date_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.year = y;
            self.month = m;
            self.selected = (y, m, d);
            self.calendar_view = CalendarView::Days;
            self.redraw = true;
        }
        if self.icon_button(
            c,
            input,
            theme,
            UiRect::new(r.x + r.w - 42.0, r.y + 9.0, 28.0, 28.0),
            if self.expanded { 2 } else { 3 },
            3,
            true,
            theme.text_primary,
        ) {
            self.expanded = !self.expanded;
            self.redraw = true;
            return;
        }
        c.fill_rect(
            UiRect::new(r.x + 1.0, r.y + 46.0, r.w - 2.0, 1.0),
            theme.border,
        );
        if self.expanded {
            let decade = (self.year / 10) * 10;
            let title = match self.calendar_view {
                CalendarView::Days => CycleArena::alloc_fmt(
                    b,
                    format_args!("{} de {}", MONTHS[self.month as usize - 1], self.year),
                ),
                CalendarView::Months => CycleArena::alloc_fmt(b, format_args!("{}", self.year)),
                CalendarView::Years => {
                    CycleArena::alloc_fmt(b, format_args!("{decade} - {}", decade + 9))
                }
            };
            let title_r = UiRect::new(r.x + 16.0, r.y + 54.0, r.w - 104.0, 28.0);
            c.draw_text_aligned_bold(
                t,
                title,
                title_r,
                theme.text_primary,
                13.0,
                18.0,
                TextAlign::Left,
            );
            if input.pointer_just_released
                && title_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                let next_view = match self.calendar_view {
                    CalendarView::Days => CalendarView::Months,
                    CalendarView::Months => CalendarView::Years,
                    CalendarView::Years => CalendarView::Years,
                };
                if next_view != self.calendar_view {
                    self.calendar_view = next_view;
                    self.redraw = true;
                }
            }
            let up_r = UiRect::new(r.x + r.w - 76.0, r.y + 54.0, 28.0, 28.0);
            if up_r.contains(input.pointer_pos.0, input.pointer_pos.1) || self.keyboard_focus == 4 {
                c.fill_rounded_rect(up_r, 4.0, theme.bg_hover);
            }
            Self::draw_triangle_up(
                c,
                up_r.x + up_r.w * 0.5,
                up_r.y + up_r.h * 0.5,
                theme.text_primary,
            );
            if self.hit(up_r, input, 4) {
                match self.calendar_view {
                    CalendarView::Days => self.change_month(-1),
                    CalendarView::Months => self.year -= 1,
                    CalendarView::Years => self.year -= 10,
                }
                self.redraw = true;
            }
            let dn_r = UiRect::new(r.x + r.w - 42.0, r.y + 54.0, 28.0, 28.0);
            if dn_r.contains(input.pointer_pos.0, input.pointer_pos.1) || self.keyboard_focus == 5 {
                c.fill_rounded_rect(dn_r, 4.0, theme.bg_hover);
            }
            Self::draw_triangle_down(
                c,
                dn_r.x + dn_r.w * 0.5,
                dn_r.y + dn_r.h * 0.5,
                theme.text_primary,
            );
            if self.hit(dn_r, input, 5) {
                match self.calendar_view {
                    CalendarView::Days => self.change_month(1),
                    CalendarView::Months => self.year += 1,
                    CalendarView::Years => self.year += 10,
                }
                self.redraw = true;
            }
            match self.calendar_view {
                CalendarView::Days => {
                    let cw = (r.w - 24.0) / 7.0;
                    let ch = (r.h - 160.0) / 6.0;
                    for (i, day) in ["Do", "Lu", "Ma", "Mi", "Ju", "Vi", "Sa"]
                        .iter()
                        .enumerate()
                    {
                        c.draw_text_aligned_bold(
                            t,
                            day,
                            UiRect::new(r.x + 12.0 + i as f32 * cw, r.y + 88.0, cw, 22.0),
                            theme.text_primary,
                            11.5,
                            16.0,
                            TextAlign::Center,
                        );
                    }
                    let start =
                        (LocalTimezone::first_weekday_of_month(self.year, self.month) + 1) % 7;
                    let max = LocalTimezone::days_in_month(self.year, self.month);
                    let (py, pm) = if self.month == 1 {
                        (self.year - 1, 12)
                    } else {
                        (self.year, self.month - 1)
                    };
                    let (ny, nm) = if self.month == 12 {
                        (self.year + 1, 1)
                    } else {
                        (self.year, self.month + 1)
                    };
                    for i in 0..42 {
                        let day = i - start as i32 + 1;
                        let (cy, cm, cd) = if day < 1 {
                            (
                                py,
                                pm,
                                (LocalTimezone::days_in_month(py, pm) as i32 + day) as u32,
                            )
                        } else if day > max as i32 {
                            (ny, nm, (day - max as i32) as u32)
                        } else {
                            (self.year, self.month, day as u32)
                        };
                        let cr = UiRect::new(
                            r.x + 12.0 + (i % 7) as f32 * cw,
                            r.y + 112.0 + (i / 7) as f32 * ch,
                            cw,
                            ch,
                        );
                        let today = (cy, cm, cd) == (y, m, d);
                        let selected = (cy, cm, cd) == self.selected;
                        let hovered = cr.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let rad = ch.min(cw) / 2.0 - 2.0;
                        if today {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.accent);
                        } else if hovered {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.bg_hover);
                        }
                        if !today && selected {
                            c.stroke_circle(
                                cr.x + cw / 2.0,
                                cr.y + ch / 2.0,
                                rad,
                                1.5,
                                theme.accent,
                            );
                        }
                        let label = CycleArena::alloc_fmt(b, format_args!("{cd}"));
                        c.draw_text_system_sans(
                            t,
                            label,
                            cr,
                            if today {
                                theme.text_on_accent
                            } else if cm != self.month {
                                theme.text_secondary
                            } else {
                                theme.text_primary
                            },
                            12.0,
                            18.0,
                            TextAlign::Center,
                        );
                        if input.pointer_just_released && hovered {
                            self.selected = (cy, cm, cd);
                            self.redraw = true;
                        }
                    }
                }
                CalendarView::Months => {
                    let cw = (r.w - 24.0) / 4.0;
                    let ch = (r.h - 144.0) / 3.0;
                    for (idx, name) in SHORT_MONTHS.iter().enumerate() {
                        let mo = idx as u32 + 1;
                        let cr = UiRect::new(
                            r.x + 12.0 + (idx % 4) as f32 * cw,
                            r.y + 92.0 + (idx / 4) as f32 * ch,
                            cw,
                            ch,
                        );
                        let is_cur = self.year == y && mo == m;
                        let hovered = cr.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let rad = ch.min(cw) * 0.38;
                        if is_cur {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.accent);
                        } else if hovered {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.bg_hover);
                        }
                        c.draw_text_system_sans(
                            t,
                            name,
                            cr,
                            if is_cur {
                                theme.text_on_accent
                            } else {
                                theme.text_primary
                            },
                            12.5,
                            18.0,
                            TextAlign::Center,
                        );
                        if input.pointer_just_released && hovered {
                            self.month = mo;
                            self.calendar_view = CalendarView::Days;
                            self.redraw = true;
                        }
                    }
                }
                CalendarView::Years => {
                    let cw = (r.w - 24.0) / 4.0;
                    let ch = (r.h - 144.0) / 3.0;
                    let start_y = decade - 1;
                    for idx in 0..12 {
                        let yr = start_y + idx;
                        let cr = UiRect::new(
                            r.x + 12.0 + (idx % 4) as f32 * cw,
                            r.y + 92.0 + (idx / 4) as f32 * ch,
                            cw,
                            ch,
                        );
                        let is_cur = yr == y;
                        let in_decade = yr >= decade && yr <= decade + 9;
                        let hovered = cr.contains(input.pointer_pos.0, input.pointer_pos.1);
                        let rad = ch.min(cw) * 0.38;
                        if is_cur {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.accent);
                        } else if hovered {
                            c.fill_circle(cr.x + cw / 2.0, cr.y + ch / 2.0, rad, theme.bg_hover);
                        }
                        let label = CycleArena::alloc_fmt(b, format_args!("{yr}"));
                        c.draw_text_system_sans(
                            t,
                            label,
                            cr,
                            if is_cur {
                                theme.text_on_accent
                            } else if !in_decade {
                                theme.text_secondary
                            } else {
                                theme.text_primary
                            },
                            12.5,
                            18.0,
                            TextAlign::Center,
                        );
                        if input.pointer_just_released && hovered {
                            self.year = yr;
                            self.calendar_view = CalendarView::Months;
                            self.redraw = true;
                        }
                    }
                }
            }
        }
        let fy = r.y + r.h - 46.0;
        c.fill_rect(
            UiRect::new(r.x + 1.0, fy, r.w - 2.0, r.h - (fy - r.y) - 1.0),
            ColorRgba::rgba(0, 0, 0, 28),
        );
        c.fill_rect(
            UiRect::new(r.x + 1.0, fy - 1.0, r.w - 2.0, 1.0),
            theme.border,
        );
        let active = self.focus_end.is_some();
        if self.icon_button(
            c,
            input,
            theme,
            UiRect::new(r.x + 16.0, fy + 9.0, 28.0, 28.0),
            4,
            6,
            true,
            if active || self.focus_minutes <= 15 {
                theme.text_secondary
            } else {
                theme.text_primary
            },
        ) && !active
        {
            self.focus_minutes = self.focus_minutes.saturating_sub(15).max(15);
            self.redraw = true;
        }
        if self.icon_button(
            c,
            input,
            theme,
            UiRect::new(r.x + 114.0, fy + 9.0, 28.0, 28.0),
            5,
            7,
            true,
            if active || self.focus_minutes >= 240 {
                theme.text_secondary
            } else {
                theme.text_primary
            },
        ) && !active
        {
            self.focus_minutes = (self.focus_minutes + 15).min(240);
            self.redraw = true;
        }
        let remaining = self.focus_end.map(|end| end.saturating_sub(unix_now()));
        if let Some(seconds) = remaining {
            let label =
                CycleArena::alloc_fmt(b, format_args!("{}:{:02}", seconds / 60, seconds % 60));
            c.draw_text_aligned_bold(
                t,
                label,
                UiRect::new(r.x + 48.0, fy + 8.0, 62.0, 30.0),
                theme.text_primary,
                12.5,
                18.0,
                TextAlign::Center,
            );
        } else {
            let num = CycleArena::alloc_fmt(b, format_args!("{}", self.focus_minutes));
            c.draw_text_aligned_bold(
                t,
                num,
                UiRect::new(r.x + 46.0, fy + 8.0, 30.0, 30.0),
                theme.text_primary,
                12.5,
                18.0,
                TextAlign::Right,
            );
            c.draw_text_system_sans(
                t,
                "mins",
                UiRect::new(r.x + 80.0, fy + 8.0, 32.0, 30.0),
                theme.text_secondary,
                12.0,
                18.0,
                TextAlign::Left,
            );
        }
        let button = UiRect::new(r.x + r.w - 144.0, fy + 8.0, 128.0, 30.0);
        let btn_hov =
            button.contains(input.pointer_pos.0, input.pointer_pos.1) || self.keyboard_focus == 8;
        c.fill_rounded_rect(
            button,
            4.0,
            if btn_hov {
                theme.bg_hover
            } else {
                theme.bg_widget
            },
        );
        c.stroke_rounded_rect(button, 4.0, 1.0, theme.border);
        if active {
            self.icons.draw_monochrome_icon(
                c,
                self.fluent[6].as_str(),
                UiRect::new(button.x + 12.0, button.y + 8.0, 14.0, 14.0),
                theme.text_primary,
            );
        } else {
            Self::draw_triangle_right(c, button.x + 18.0, button.y + 15.0, theme.text_primary);
        }
        c.draw_text_system_sans(
            t,
            if active {
                "Finalizar"
            } else {
                "Concentración"
            },
            UiRect::new(button.x + 30.0, button.y, 92.0, 30.0),
            theme.text_primary,
            12.0,
            18.0,
            TextAlign::Left,
        );
        if self.hit(button, input, 8) {
            self.push_pending(Pending::Focus);
            if !self.live_system {
                self.focus_end = if active {
                    None
                } else {
                    Some(unix_now() + self.focus_minutes as u64 * 60)
                };
                self.dnd = !active;
            }
        }
    }
}
impl LayerAppHandler for ActionCenterApp {
    fn set_waker(&mut self, waker: WakeHandle) {
        let _ = self.close_waker.set(waker.clone());
        self.icons.set_waker(waker.clone());
        self.previews.set_waker(waker);
    }
    fn poll_background(&mut self) -> bool {
        if self.close_flag.load(Ordering::Relaxed) {
            self.closing = true;
            return true;
        }
        let mut changed = self.icons.poll();
        changed |= self.previews.poll();
        changed
    }
    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.configured_dnd = cfg.notify_dnd;
        self.dnd = self.configured_dnd || self.focus_end.is_some();
        self.icons.set_theme(cfg.icon_theme.as_str());
    }
    fn on_tick(&mut self) -> bool {
        if self.close_flag.load(Ordering::Relaxed) {
            self.closing = true;
            return true;
        }
        let mut changed = std::mem::take(&mut self.redraw);
        let pending_count = self.pending_len;
        self.pending_len = 0;
        for i in 0..pending_count {
            let Some(action) = self.pending[i].take() else {
                continue;
            };
            changed = true;
            match action {
                Pending::Clear => {
                    self.history.clear();
                    self.previews.clear();
                    if self.live_system {
                        let _ = std::fs::remove_file(&self.history_file);
                    }
                }
                Pending::Remove(id) => {
                    let _ = self.history.remove(id);
                    if self.live_system {
                        save_history(&self.history);
                        self.reload();
                    }
                }
                Pending::RemoveApp(app) => {
                    let mut ids = [None; 16];
                    for (idx, (id, _slot)) in self
                        .history
                        .iter()
                        .filter(|(_, s)| s.app_name == app)
                        .take(16)
                        .enumerate()
                    {
                        ids[idx] = Some(id);
                    }
                    for id in ids.into_iter().flatten() {
                        let _ = self.history.remove(id);
                    }
                    if self.expanded_app == app {
                        self.expanded_app = InlineStr::new();
                    }
                    self.menu_card = None;
                    if self.live_system {
                        save_history(&self.history);
                        self.reload();
                    }
                }
                Pending::MuteApp(app) => {
                    if self.live_system {
                        let mut cfg = ArenaConfig::load_or_default();
                        let cur = cfg.notify_blacklist.as_str().trim();
                        let already = cur
                            .split(',')
                            .map(str::trim)
                            .any(|e| e.eq_ignore_ascii_case(app.as_str()));
                        if !already {
                            if cur.is_empty() {
                                cfg.notify_blacklist = InlineStr::from_str_truncate(app.as_str());
                            } else {
                                let mut next = InlineStr::<192>::from_str_truncate(cur);
                                next.push_str_truncate(", ");
                                next.push_str_truncate(app.as_str());
                                cfg.notify_blacklist = next;
                            }
                            let _ = cfg.save();
                        }
                    }
                    let mut ids = [None; 16];
                    for (idx, (id, _slot)) in self
                        .history
                        .iter()
                        .filter(|(_, s)| s.app_name == app)
                        .take(16)
                        .enumerate()
                    {
                        ids[idx] = Some(id);
                    }
                    for id in ids.into_iter().flatten() {
                        let _ = self.history.remove(id);
                    }
                    if self.expanded_app == app {
                        self.expanded_app = InlineStr::new();
                    }
                    self.menu_card = None;
                    if self.live_system {
                        save_history(&self.history);
                        self.reload();
                    }
                }
                Pending::Dnd => {
                    self.configured_dnd = !self.dnd;
                    self.dnd = self.configured_dnd;
                    if self.live_system && self.focus_end.is_some() {
                        let _ = std::fs::remove_file(focus_path());
                        self.focus.clear();
                        self.focus_end = None;
                        self.last_focus_sec = None;
                    }
                    if self.live_system {
                        let mut cfg = ArenaConfig::load_or_default();
                        cfg.notify_dnd = self.dnd;
                        let _ = cfg.save();
                    }
                }
                Pending::OpenImage(id) => {
                    if let Some(slot) = self.history.get(id).filter(|_| self.live_system) {
                        let _ = core_ui::applet_command("rx-image")
                            .arg(slot.image.as_str())
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()
                            .map(|mut c| std::thread::spawn(move || c.wait()));
                    }
                }
                Pending::Settings => {
                    if self.live_system {
                        let _ = core_ui::applet_command("rx-settings")
                            .args(["--tab", "notify"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()
                            .map(|mut child| std::thread::spawn(move || child.wait()));
                    }
                }
                Pending::Focus => {
                    if self.live_system {
                        if self.focus_end.is_some() {
                            let _ = std::fs::remove_file(focus_path());
                            self.focus.clear();
                            self.focus_end = None;
                            self.last_focus_sec = None;
                        } else {
                            let _ = core_ui::applet_command("rx-notify")
                                .args(["--focus-timer", &self.focus_minutes.to_string()])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn()
                                .map(|mut child| std::thread::spawn(move || child.wait()));
                        }
                    }
                }
            }
        }
        if self.live_system {
            let modified = std::fs::metadata(&self.history_file)
                .ok()
                .and_then(|m| m.modified().ok());
            if modified != self.modified {
                self.reload();
                changed = true;
            }
            let (focus, focus_changed) = self.focus.refresh();
            let focus_sec = focus.map(|end| end.saturating_sub(unix_now()));
            if focus_changed || focus_sec != self.last_focus_sec {
                changed = true;
            }
            self.focus_end = focus;
            self.last_focus_sec = focus_sec;
            let next_dnd = self.configured_dnd || focus.is_some();
            if next_dnd != self.dnd {
                self.dnd = next_dnd;
                changed = true;
            }
        }
        if self.slide_offset > 0.5 {
            self.slide_offset *= 0.68;
            if self.slide_offset < 1.0 {
                self.slide_offset = 0.0;
            } else {
                self.next_anim_frame = Some(Instant::now() + Duration::from_millis(16));
            }
            changed = true;
        }
        changed
    }
    fn next_timer_timeout(&self) -> Option<Duration> {
        if self.redraw || self.pending_len > 0 {
            Some(Duration::ZERO)
        } else {
            self.next_anim_frame
                .map(|t| t.saturating_duration_since(Instant::now()))
        }
    }
    fn on_timer_ready(&mut self) -> bool {
        self.next_anim_frame = None;
        self.on_tick()
    }
    fn input_region_rect(&self) -> Option<UiRect> {
        if self.last_h > 0.0 {
            let nr = self.notifications_rect(360.0, self.last_h);
            Some(UiRect::new(0.0, nr.y, 360.0, (self.last_h - nr.y).max(0.0)))
        } else {
            None
        }
    }
    fn blur_region_rect(&self, width: u32, height: u32) -> Option<UiRect> {
        let nr = self.notifications_rect(width as f32, height as f32);
        Some(UiRect::new(
            0.0,
            nr.y,
            width as f32,
            (height as f32 - nr.y).max(0.0),
        ))
    }
    fn frame(
        &mut self,
        c: &mut SurfaceCanvas,
        t: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        b: &Bump,
    ) -> bool {
        if self.closing
            || input.key_escape
            || input.focus_lost
            || self.close_flag.load(Ordering::Relaxed)
        {
            return false;
        }
        if input.key_tab {
            self.keyboard_focus = (self.keyboard_focus + if input.mod_shift { 8 } else { 1 }) % 9;
            self.redraw = true;
        }
        let w = c.width() as f32;
        let h = c.height() as f32;
        self.last_h = h;
        c.clear(ColorRgba::rgba(0, 0, 0, 0));
        let ox = self.slide_offset;
        let ch = self.calendar_height(h);
        let calendar = UiRect::new(ox, h - ch, w, ch);
        let mut notifications = self.notifications_rect(w, h);
        notifications.x += ox;
        let nx = notifications.x;
        let ny = notifications.y;
        RectWidget::rounded_bordered(notifications, theme.bg_panel, theme.border, 8.0)
            .draw_surface(c, theme);
        Self::label(
            c,
            t,
            theme,
            "Notificaciones",
            UiRect::new(nx + 16.0, ny + 12.0, w - 160.0, 28.0),
            14.0,
        );
        let dnd_x = if self.history.is_empty() {
            nx + w - 44.0
        } else {
            nx + w - 140.0
        };
        let dnd = UiRect::new(dnd_x, ny + 12.0, 28.0, 28.0);
        let dnd_hov = dnd.contains(input.pointer_pos.0, input.pointer_pos.1);
        if self.dnd {
            c.fill_rounded_rect(dnd, 4.0, theme.accent);
            self.icons.draw_monochrome_icon(
                c,
                self.fluent[0].as_str(),
                dnd.inset(6.0),
                theme.text_on_accent,
            );
            if self.hit(dnd, input, 0) {
                self.push_pending(Pending::Dnd);
            }
        } else if self.icon_button(c, input, theme, dnd, 0, 0, true, theme.text_primary) {
            self.push_pending(Pending::Dnd);
        }
        let clear = UiRect::new(nx + w - 104.0, ny + 12.0, 88.0, 28.0);
        if !self.history.is_empty() {
            let clear_hov = clear.contains(input.pointer_pos.0, input.pointer_pos.1)
                || self.keyboard_focus == 1;
            c.fill_rounded_rect(
                clear,
                4.0,
                if clear_hov {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                },
            );
            c.stroke_rounded_rect(clear, 4.0, 1.0, theme.border);
            c.draw_text_system_sans(
                t,
                "Borrar todo",
                clear,
                theme.text_primary,
                11.5,
                18.0,
                TextAlign::Center,
            );
            if self.hit(clear, input, 1) {
                self.push_pending(Pending::Clear);
            }
        }
        let start = if self.dnd {
            self.icons.draw_monochrome_icon(
                c,
                self.fluent[0].as_str(),
                UiRect::new(nx + 16.0, ny + 54.0, 16.0, 16.0),
                theme.text_primary,
            );
            c.draw_text_aligned_bold(
                t,
                "No molestar activado",
                UiRect::new(nx + 38.0, ny + 50.0, w - 54.0, 22.0),
                theme.text_primary,
                13.0,
                18.0,
                TextAlign::Left,
            );
            c.draw_text_wrapped(
                t,
                "Solo verás banners para notificaciones prioritarias y alarmas.",
                UiRect::new(nx + 16.0, ny + 74.0, w - 32.0, 36.0),
                theme.text_secondary,
                12.0,
                17.0,
                TextAlign::Left,
                2,
            );
            let settings = UiRect::new(nx + 16.0, ny + 114.0, 196.0, 22.0);
            Self::label_color(
                c,
                t,
                "Configuración de notificaciones",
                settings,
                theme.accent,
                12.0,
            );
            c.fill_rect(UiRect::new(nx + 16.0, ny + 132.0, 186.0, 1.0), theme.accent);
            if self.hit(settings, input, 2) {
                self.push_pending(Pending::Settings);
            }
            ny + 146.0
        } else {
            ny + 52.0
        };
        let bottom = notifications.y + notifications.h - 12.0;
        let prev_offset = self.offset;
        if input.scroll_delta_y > 0.0 {
            self.offset = (self.offset + 1).min(self.history.len().saturating_sub(1));
        } else if input.scroll_delta_y < 0.0 {
            self.offset = self.offset.saturating_sub(1);
        }
        self.offset = self.offset.min(self.history.len().saturating_sub(1));
        if self.offset != prev_offset {
            self.redraw = true;
        }
        if self.history.is_empty() {
            c.draw_text_system_sans(
                t,
                "No hay nuevas notificaciones",
                UiRect::new(nx + 16.0, start, w - 32.0, (bottom - start).max(32.0)),
                theme.text_secondary,
                12.5,
                20.0,
                TextAlign::Center,
            );
        }
        let mut seen = [InlineStr::<48>::new(); 16];
        let mut seen_len = 0;
        let mut y = start;
        let mut clicked_group = None;
        let mut overflow = false;
        let mut menu_overlay: Option<(UiRect, InlineStr<48>)> = None;
        let mut menu_toggled = false;
        for (_index, (id, slot)) in self.history.iter().enumerate().skip(self.offset) {
            let new_group = !seen[..seen_len].contains(&slot.app_name);
            if !new_group && self.expanded_app != slot.app_name {
                continue;
            }
            let card_expanded = self.expanded_cards.contains(&Some(id));
            let group_count = self
                .history
                .iter()
                .filter(|(_, s)| s.app_name == slot.app_name)
                .count();
            let show_group_btn = new_group && group_count > 1;
            let header_h = if new_group { 28.0 } else { 0.0 };
            let body_h = if card_expanded && slot.body.len() > 70 {
                80.0
            } else {
                34.0
            };
            let btn_h = if show_group_btn { 34.0 } else { 0.0 };
            let has_preview = self.previews.get_or_request(slot.image.as_str()).is_some();
            let image_h = if has_preview {
                let avail = bottom - y - header_h - 54.0 - body_h - btn_h - 12.0;
                if avail >= 40.0 {
                    avail.min(148.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let card_h =
                54.0 + body_h + if image_h > 0.0 { image_h + 8.0 } else { 0.0 } + btn_h + 10.0;
            if y + header_h + card_h > bottom {
                overflow = true;
                break;
            }
            if new_group {
                seen[seen_len] = slot.app_name;
                seen_len += 1;
                let hdr_r = UiRect::new(nx + 12.0, y, w - 24.0, 28.0);
                if !slot.icon.is_empty() {
                    self.icons.draw_icon(
                        c,
                        slot.icon.as_str(),
                        UiRect::new(nx + 16.0, y + 6.0, 16.0, 16.0),
                        theme.text_primary,
                    );
                }
                Self::label(
                    c,
                    t,
                    theme,
                    slot.app_name.as_str(),
                    UiRect::new(nx + 38.0, y + 2.0, w - 80.0, 24.0),
                    12.0,
                );
                if hdr_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    let close_app = UiRect::new(nx + w - 38.0, y + 2.0, 24.0, 24.0);
                    if close_app.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        c.fill_rounded_rect(close_app, 4.0, theme.bg_hover);
                    }
                    self.icons.draw_monochrome_icon(
                        c,
                        self.fluent[1].as_str(),
                        close_app.inset(6.0),
                        theme.text_secondary,
                    );
                    if input.pointer_just_released
                        && close_app.contains(input.pointer_pos.0, input.pointer_pos.1)
                    {
                        Self::push_pending_into(
                            &mut self.pending,
                            &mut self.pending_len,
                            Pending::RemoveApp(slot.app_name),
                        );
                    }
                }
                y += 28.0;
            }
            let r = UiRect::new(nx + 12.0, y, w - 24.0, card_h);
            c.fill_rounded_rect(r, 6.0, theme.bg_widget);
            c.stroke_rounded_rect(r, 6.0, 1.0, theme.border);
            let card_hov = r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let header = UiRect::new(r.x + 10.0, r.y + 4.0, 96.0, 24.0);
            Self::label_color(
                c,
                t,
                slot.time_hm.as_str(),
                header,
                theme.text_secondary,
                11.0,
            );
            self.icons.draw_monochrome_icon(
                c,
                self.fluent[if card_expanded { 3 } else { 2 }].as_str(),
                UiRect::new(r.x + 52.0, r.y + 9.0, 14.0, 14.0),
                theme.text_secondary,
            );
            if header.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_released
            {
                if let Some(i) = self.expanded_cards.iter().position(|s| *s == Some(id)) {
                    self.expanded_cards[i] = None;
                    self.redraw = true;
                } else if let Some(i) = self.expanded_cards.iter().position(Option::is_none) {
                    self.expanded_cards[i] = Some(id);
                    self.redraw = true;
                }
            }
            if card_hov || self.menu_card == Some(id) {
                let more = UiRect::new(r.x + r.w - 54.0, r.y + 6.0, 22.0, 22.0);
                if more.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    c.fill_rounded_rect(more, 4.0, theme.bg_hover);
                }
                for dot in 0..3 {
                    c.fill_rect(
                        UiRect::new(more.x + 5.0 + dot as f32 * 5.0, more.y + 10.0, 2.0, 2.0),
                        theme.text_secondary,
                    );
                }
                if input.pointer_just_released
                    && more.contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    self.menu_card = if self.menu_card == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                    menu_toggled = true;
                    self.redraw = true;
                }
                let close = UiRect::new(r.x + r.w - 30.0, r.y + 6.0, 22.0, 22.0);
                if close.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    c.fill_rounded_rect(close, 4.0, theme.bg_hover);
                }
                self.icons.draw_monochrome_icon(
                    c,
                    self.fluent[1].as_str(),
                    close.inset(5.0),
                    theme.text_secondary,
                );
                if input.pointer_just_released
                    && close.contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    Self::push_pending_into(
                        &mut self.pending,
                        &mut self.pending_len,
                        Pending::Remove(id),
                    );
                }
                if self.menu_card == Some(id) {
                    menu_overlay = Some((more, slot.app_name));
                }
            }
            c.draw_text_aligned_bold(
                t,
                slot.summary.as_str(),
                UiRect::new(r.x + 12.0, r.y + 30.0, r.w - 24.0, 22.0),
                theme.text_primary,
                13.0,
                18.0,
                TextAlign::Left,
            );
            c.draw_text_wrapped(
                t,
                slot.body.as_str(),
                UiRect::new(r.x + 12.0, r.y + 52.0, r.w - 24.0, body_h),
                theme.text_secondary,
                12.0,
                16.0,
                TextAlign::Left,
                if card_expanded { 5 } else { 2 },
            );
            if image_h > 0.0 {
                if let Some(pm) = self.previews.get_or_request(slot.image.as_str()) {
                    let img_r = UiRect::new(r.x, r.y + 54.0 + body_h, r.w, image_h);
                    if input.pointer_just_released
                        && img_r.contains(input.pointer_pos.0, input.pointer_pos.1)
                    {
                        Self::push_pending_into(
                            &mut self.pending,
                            &mut self.pending_len,
                            Pending::OpenImage(id),
                        );
                    }
                    c.pixmap_mut().draw_pixmap(
                        r.x as i32,
                        (r.y + 54.0 + body_h) as i32,
                        pm.as_ref(),
                        &PixmapPaint::default(),
                        Transform::from_scale(r.w / 336.0, image_h / 148.0),
                        None,
                    );
                }
            }
            if show_group_btn {
                let button = UiRect::new(r.x + 12.0, r.y + card_h - 34.0, 142.0, 24.0);
                let btn_hov = button.contains(input.pointer_pos.0, input.pointer_pos.1);
                c.fill_rounded_rect(
                    button,
                    4.0,
                    if btn_hov {
                        theme.bg_hover
                    } else {
                        theme.bg_panel
                    },
                );
                c.stroke_rounded_rect(button, 4.0, 1.0, theme.border);
                let label = if self.expanded_app == slot.app_name {
                    "Contraer grupo"
                } else {
                    CycleArena::alloc_fmt(b, format_args!("+ {} notificaciones", group_count - 1))
                };
                c.draw_text_system_sans(
                    t,
                    label,
                    button,
                    theme.text_primary,
                    11.0,
                    16.0,
                    TextAlign::Center,
                );
                if input.pointer_just_released && btn_hov {
                    clicked_group = Some(slot.app_name);
                }
            }
            y += card_h + 8.0;
        }
        if self.history.len() > 1 && (self.offset > 0 || overflow) {
            let track_h = (bottom - start).max(24.0);
            let total = self.history.len() as f32;
            let thumb_h = (track_h / total * 2.5).clamp(24.0, track_h * 0.6);
            let frac = self.offset as f32 / (self.history.len() - 1).max(1) as f32;
            let thumb_y = start + frac * (track_h - thumb_h);
            c.fill_rounded_rect(
                UiRect::new(nx + w - 6.0, thumb_y, 3.0, thumb_h),
                1.5,
                theme.text_secondary,
            );
        }
        if let Some(app) = clicked_group {
            self.expanded_app = if self.expanded_app == app {
                InlineStr::new()
            } else {
                app
            };
            self.redraw = true;
        }
        self.calendar(c, t, input, theme, b, calendar);
        if let Some((anchor, app_name)) = menu_overlay {
            let mw = 220.0;
            let mh = 62.0;
            let mx = (anchor.x + anchor.w - mw).max(nx + 8.0);
            let my = (anchor.y + 26.0).min(h - mh - 8.0);
            let mr = UiRect::new(mx, my, mw, mh);
            c.fill_rounded_rect(mr, 6.0, theme.bg_panel);
            c.stroke_rounded_rect(mr, 6.0, 1.0, theme.border);
            let item1 = UiRect::new(mx + 4.0, my + 4.0, mw - 8.0, 26.0);
            let item2 = UiRect::new(mx + 4.0, my + 32.0, mw - 8.0, 26.0);
            if item1.contains(input.pointer_pos.0, input.pointer_pos.1) {
                c.fill_rounded_rect(item1, 4.0, theme.bg_hover);
            }
            if item2.contains(input.pointer_pos.0, input.pointer_pos.1) {
                c.fill_rounded_rect(item2, 4.0, theme.bg_hover);
            }
            Self::label(
                c,
                t,
                theme,
                "Silenciar esta aplicación",
                UiRect::new(item1.x + 8.0, item1.y + 2.0, item1.w - 12.0, 22.0),
                11.5,
            );
            Self::label(
                c,
                t,
                theme,
                "Configuración de notificaciones",
                UiRect::new(item2.x + 8.0, item2.y + 2.0, item2.w - 12.0, 22.0),
                11.5,
            );
            if input.pointer_just_released && !menu_toggled {
                if item1.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    self.push_pending(Pending::MuteApp(app_name));
                } else if item2.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    self.push_pending(Pending::Settings);
                    self.menu_card = None;
                } else {
                    self.menu_card = None;
                    self.redraw = true;
                }
            }
        } else if input.pointer_just_released && !menu_toggled && self.menu_card.is_some() {
            self.menu_card = None;
            self.redraw = true;
        }
        if dnd_hov {
            let tip_text = if self.dnd {
                "No molestar: activado"
            } else {
                "No molestar: desactivado"
            };
            let tip_w = 164.0;
            let tip_r = UiRect::new(
                (dnd.x + dnd.w - tip_w).max(nx + 8.0),
                dnd.y + 34.0,
                tip_w,
                26.0,
            );
            c.fill_rounded_rect(tip_r, 4.0, theme.bg_panel);
            c.stroke_rounded_rect(tip_r, 4.0, 1.0, theme.border);
            c.draw_text_system_sans(
                t,
                tip_text,
                tip_r,
                theme.text_primary,
                11.0,
                16.0,
                TextAlign::Center,
            );
        }
        true
    }
}
pub fn run_focus_timer(minutes: u32) {
    let end = unix_now() + minutes.clamp(5, 240) as u64 * 60;
    let token = format!("{end} {}", std::process::id());
    if std::fs::write(focus_path(), &token).is_err() {
        return;
    }
    loop {
        if std::fs::read_to_string(focus_path()).ok().as_deref() != Some(&token) {
            return;
        }
        if unix_now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = std::fs::remove_file(focus_path());
    if let Ok(conn) = zbus::blocking::Connection::session() {
        if let Ok(proxy) = zbus::blocking::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        ) {
            let hints =
                std::collections::HashMap::from([("urgency", zbus::zvariant::Value::U8(2))]);
            let _: Result<u32, _> = proxy.call(
                "Notify",
                &(
                    "ArenaDE",
                    0u32,
                    "appointment-soon",
                    "Concentración completada",
                    "Tu sesión de concentración ha finalizado.",
                    Vec::<&str>::new(),
                    hints,
                    0i32,
                ),
            );
        }
    }
}
pub fn run_action_center() {
    if try_toggle_existing_center() {
        return;
    }
    let layer = LayerSurfaceConfig {
        namespace: "rx-notify-center",
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::RIGHT,
        width: 360,
        height: 0,
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        // The compositor already excludes the panel reserved zone.
        margin: (12, 12, 12, 12),
        tick_interval: Duration::from_millis(500),
    };
    let close_waker = Arc::new(OnceLock::new());
    let close_flag = spawn_center_listener(Arc::clone(&close_waker));
    if let Err(e) = run_layer_app(layer, ActionCenterApp::new_with_waker(true, close_flag, close_waker)) {
        eprintln!("rx-notify: action center Wayland error: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combined_center_calendar_focus_and_history_are_bounded() {
        let mut app = ActionCenterApp::new(false, Arc::new(AtomicBool::new(false)));
        let mut canvas = SurfaceCanvas::new(360, 680).unwrap();
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        for expanded in [true, false] {
            app.expanded = expanded;
            for _ in 0..3 {
                arena.scope(|b| {
                    assert!(app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b))
                });
            }
            let bytes = arena.allocated_bytes();
            for _ in 0..100 {
                arena.scope(|b| {
                    assert!(app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b))
                });
            }
            assert_eq!(bytes, arena.allocated_bytes());
            if let Some(dir) = std::env::var_os("ARENADE_CENTER_PREVIEW") {
                std::fs::create_dir_all(&dir).unwrap();
                canvas
                    .pixmap()
                    .save_png(PathBuf::from(dir).join(if expanded {
                        "calendar-expanded.png"
                    } else {
                        "calendar-collapsed.png"
                    }))
                    .unwrap();
            }
        }
        let mut input = InputState::new();
        input.pointer_pos = (330.0, 680.0 - 96.0 + 20.0);
        input.pointer_just_released = true;
        arena.scope(|b| assert!(app.frame(&mut canvas, &mut text, &input, &theme, b)));
        assert!(app.expanded);
        app.year = 2026;
        app.month = 1;
        app.change_month(-1);
        assert_eq!((app.year, app.month), (2025, 12));
        app.change_month(1);
        assert_eq!((app.year, app.month), (2026, 1));
        input.pointer_pos = (250.0, 654.0);
        arena.scope(|b| assert!(app.frame(&mut canvas, &mut text, &input, &theme, b)));
        assert!(app.focus_end.is_some());
        assert!(app.dnd);
        input.pointer_pos = (300.0, 24.0);
        arena.scope(|b| assert!(app.frame(&mut canvas, &mut text, &input, &theme, b)));
        app.on_tick();
        assert!(app.history.is_empty());
    }
    #[test]
    fn dnd_keeps_critical_alarms_visible() {
        let mut store = super::super::NotifyStore::new();
        store.dnd = true;
        let message = super::super::NotifyPush {
            id: None,
            replaces_id: 0,
            app_name: InlineStr::from_str_truncate("ArenaDE"),
            app_icon: InlineStr::new(),
            summary: InlineStr::from_str_truncate("Fin de concentración"),
            body: InlineStr::new(),
            action_label: InlineStr::new(),
            urgency: 2,
            expire_timeout_ms: 1000,
        };
        store.push(&message, Instant::now());
        assert_eq!(store.slots.len(), 1);
    }
}
