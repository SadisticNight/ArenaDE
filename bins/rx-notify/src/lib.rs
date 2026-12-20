#![forbid(unsafe_code)]

//! `rx-notify`: desktop notifications daemon (`org.freedesktop.Notifications` + `wlr-layer-shell`).

mod center;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ColorRgba, IconCache, InputState, KeyboardInteractivity,
    Layer, LayerAppHandler, LayerSurfaceConfig, LocalTimezone, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect, WakeHandle,
};
use zbus::blocking::connection::Builder as ConnBuilder;
use zbus::zvariant::{OwnedValue, Value};

const MAX_CARDS: usize = 3;
const CARD_HEIGHT: f32 = 92.0;
const MAX_UNATTENDED: usize = 16;

#[derive(Copy, Clone, Debug)]
struct NotificationSlot {
    id: u32,
    app_name: InlineStr<48>,
    app_icon: core_ui::IconRef,
    summary: InlineStr<96>,
    body: InlineStr<160>,
    action_label: InlineStr<32>,
    urgency: u8,
    persistent: bool,
    expires_at: Instant,
}

struct NotifyStore {
    slots: FixedSlotArena<NotificationSlot, 8>,
    unattended: [Option<NotificationSlot>; MAX_UNATTENDED],
    unattended_head: usize,
    next_id: u32,
    default_timeout_ms: u32,
    dnd: bool,
    spacing: f32,
    icon_size: f32,
    show_actions: bool,
    allow_markup: bool,
    critical_persist: bool,
    blacklist: InlineStr<192>,
    unattended_max: usize,
}

struct NotifyPush {
    id: Option<u32>,
    replaces_id: u32,
    app_name: InlineStr<48>,
    app_icon: core_ui::IconRef,
    summary: InlineStr<96>,
    body: InlineStr<160>,
    action_label: InlineStr<32>,
    urgency: u8,
    expire_timeout_ms: i32,
}

fn strip_basic_markup(raw: &str) -> InlineStr<160> {
    let mut out = InlineStr::<160>::new();
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => {
                let _ = out.push_char(ch);
            }
            _ => {}
        }
    }
    out
}

fn is_blacklisted(blacklist: &str, app_name: &str) -> bool {
    let target = app_name.trim();
    if target.is_empty() || blacklist.trim().is_empty() {
        return false;
    }
    blacklist
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|entry| entry.eq_ignore_ascii_case(target))
}

impl NotifyStore {
    fn new() -> Self {
        Self {
            slots: FixedSlotArena::new(),
            unattended: [None; MAX_UNATTENDED],
            unattended_head: 0,
            next_id: 1,
            default_timeout_ms: 5000,
            dnd: false,
            spacing: 8.0,
            icon_size: 32.0,
            show_actions: true,
            allow_markup: true,
            critical_persist: true,
            blacklist: InlineStr::new(),
            unattended_max: MAX_UNATTENDED,
        }
    }

    fn apply_config(&mut self, cfg: &ArenaConfig) {
        self.default_timeout_ms = cfg.notify_timeout_ms;
        self.dnd = cfg.notify_dnd;
        self.spacing = cfg.notify_spacing.clamp(2, 32) as f32;
        self.icon_size = cfg.notify_icon_size.clamp(16, 64) as f32;
        self.show_actions = cfg.notify_show_actions;
        self.allow_markup = cfg.notify_allow_markup;
        self.critical_persist = cfg.notify_critical_persist;
        self.blacklist = cfg.notify_blacklist;
        self.unattended_max = (cfg.notify_unattended_max as usize).min(MAX_UNATTENDED);
    }

    fn record_unattended(&mut self, slot: NotificationSlot) {
        if self.unattended_max == 0 {
            return;
        }
        self.unattended[self.unattended_head % self.unattended_max] = Some(slot);
        self.unattended_head = (self.unattended_head + 1) % self.unattended_max;
    }

    fn push(&mut self, msg: &NotifyPush, now: Instant) -> u32 {
        let timeout_ms = if msg.expire_timeout_ms <= 0 {
            u64::from(self.default_timeout_ms.clamp(1000, 30_000))
        } else {
            msg.expire_timeout_ms.clamp(1000, 30_000) as u64
        };
        let expires_at = now + Duration::from_millis(timeout_ms);
        let persistent = msg.urgency >= 2 && self.critical_persist;
        let body = if self.allow_markup {
            msg.body
        } else {
            strip_basic_markup(msg.body.as_str())
        };

        if is_blacklisted(self.blacklist.as_str(), msg.app_name.as_str()) {
            return msg.id.unwrap_or_else(|| {
                let alloc = self.next_id;
                self.next_id = self.next_id.wrapping_add(1).max(1);
                alloc
            });
        }

        if self.dnd && msg.urgency < 2 {
            let id = msg.id.unwrap_or_else(|| {
                let alloc = self.next_id;
                self.next_id = self.next_id.wrapping_add(1).max(1);
                alloc
            });
            self.record_unattended(NotificationSlot {
                id,
                app_name: msg.app_name,
                app_icon: msg.app_icon,
                summary: msg.summary,
                body,
                action_label: msg.action_label,
                urgency: msg.urgency,
                persistent,
                expires_at,
            });
            return id;
        }

        if msg.replaces_id != 0 {
            let mut updated = false;
            for (_, slot) in self.slots.iter_mut() {
                if slot.id == msg.replaces_id {
                    slot.app_name = msg.app_name;
                    slot.app_icon = msg.app_icon;
                    slot.summary = msg.summary;
                    slot.body = body;
                    slot.action_label = msg.action_label;
                    slot.urgency = msg.urgency;
                    slot.persistent = persistent;
                    slot.expires_at = expires_at;
                    updated = true;
                    break;
                }
            }
            if updated {
                return msg.replaces_id;
            }
        }

        let id = msg.id.unwrap_or_else(|| {
            let alloc = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            alloc
        });

        if self.slots.len() >= self.slots.capacity() {
            if let Some((oldest_slot_id, _)) = self.slots.iter().min_by_key(|(_, s)| s.id) {
                if let Some(old) = self.slots.remove(oldest_slot_id) {
                    self.record_unattended(old);
                }
            }
        }

        let _ = self.slots.insert(NotificationSlot {
            id,
            app_name: msg.app_name,
            app_icon: msg.app_icon,
            summary: msg.summary,
            body,
            action_label: msg.action_label,
            urgency: msg.urgency,
            persistent,
            expires_at,
        });
        id
    }

    fn close(&mut self, id: u32) -> bool {
        let target = self
            .slots
            .iter()
            .find(|(_, s)| s.id == id)
            .map(|(sid, _)| sid);
        if let Some(sid) = target {
            self.slots.remove(sid).is_some()
        } else {
            false
        }
    }

    fn prune_expired(&mut self, now: Instant) -> bool {
        let mut expired = [None; 8];
        let mut count = 0usize;
        for (sid, slot) in self.slots.iter() {
            if !slot.persistent && now >= slot.expires_at && count < expired.len() {
                expired[count] = Some(sid);
                count += 1;
            }
        }
        let mut removed = false;
        for sid in expired.into_iter().flatten() {
            if let Some(old) = self.slots.remove(sid) {
                self.record_unattended(old);
                removed = true;
            }
        }
        removed
    }

    fn next_expiry(&self, now: Instant) -> Option<Duration> {
        self.slots
            .iter()
            .filter(|(_, slot)| !slot.persistent)
            .map(|(_, slot)| slot.expires_at)
            .min()
            .map(|earliest| earliest.saturating_duration_since(now))
    }
}

enum NotifyEvent {
    Push(Box<NotifyPush>),
    Close(u32),
}

struct NotificationsDbus {
    tx: mpsc::Sender<NotifyEvent>,
    next_id: Arc<AtomicU32>,
    waker: Arc<OnceLock<WakeHandle>>,
    blacklist: Arc<Mutex<InlineStr<192>>>,
    tz: LocalTimezone,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationsDbus {
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body", "persistence"]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("rx-notify", "ArenaDE", "0.1.0", "1.2")
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id != 0 {
            replaces_id
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed).max(1)
        };
        let urgency = hints
            .get("urgency")
            .and_then(|v| match &**v {
                Value::U8(u) => Some(*u),
                Value::U32(u) => Some(*u as u8),
                Value::I32(i) => Some((*i).max(0) as u8),
                _ => None,
            })
            .unwrap_or(1);
        let action_label = actions
            .get(1)
            .map(|s| InlineStr::from_str_truncate(s))
            .unwrap_or_default();
        let blacklisted = self
            .blacklist
            .lock()
            .map(|bl| is_blacklisted(bl.as_str(), &app_name))
            .unwrap_or(false);
        if !blacklisted {
            let image = hints
                .get("image-path")
                .or_else(|| hints.get("image_path"))
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .unwrap_or_else(|| {
                    if app_icon.starts_with('/') {
                        &app_icon
                    } else {
                        ""
                    }
                });
            center::append_history_entry(&self.tz, &app_name, &summary, &body, &app_icon, image);
        }
        let _ = self.tx.send(NotifyEvent::Push(Box::new(NotifyPush {
            id: Some(id),
            replaces_id,
            app_name: InlineStr::from_str_truncate(&app_name),
            app_icon: InlineStr::from_str_truncate(&app_icon),
            summary: InlineStr::from_str_truncate(&summary),
            body: InlineStr::from_str_truncate(&body),
            action_label,
            urgency,
            expire_timeout_ms: expire_timeout,
        })));
        if let Some(w) = self.waker.get() {
            w.wake();
        }
        id
    }

    fn close_notification(&self, id: u32) {
        let _ = self.tx.send(NotifyEvent::Close(id));
        if let Some(w) = self.waker.get() {
            w.wake();
        }
    }
}

struct NotifyLayerApp {
    store: NotifyStore,
    icons: IconCache,
    rx: mpsc::Receiver<NotifyEvent>,
    dbus_waker: Arc<OnceLock<WakeHandle>>,
    shared_blacklist: Arc<Mutex<InlineStr<192>>>,
    focus: center::FocusCache,
    dirty_after_click: bool,
    configured_dnd: bool,
}

impl NotifyLayerApp {
    fn new(rx: mpsc::Receiver<NotifyEvent>, cfg: &ArenaConfig) -> Self {
        Self::new_with_shared(
            rx,
            cfg,
            Arc::new(OnceLock::new()),
            Arc::new(Mutex::new(cfg.notify_blacklist)),
        )
    }

    fn new_with_shared(
        rx: mpsc::Receiver<NotifyEvent>,
        cfg: &ArenaConfig,
        dbus_waker: Arc<OnceLock<WakeHandle>>,
        shared_blacklist: Arc<Mutex<InlineStr<192>>>,
    ) -> Self {
        let mut store = NotifyStore::new();
        store.apply_config(cfg);
        Self {
            store,
            icons: IconCache::new_background(cfg.icon_theme.as_str()),
            rx,
            dbus_waker,
            shared_blacklist,
            focus: center::FocusCache::new(),
            dirty_after_click: false,
            configured_dnd: cfg.notify_dnd,
        }
    }

    fn drain_events(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        while let Ok(ev) = self.rx.try_recv() {
            dirty = true;
            match ev {
                NotifyEvent::Push(msg) => {
                    self.store.dnd = self.configured_dnd || self.focus.is_active();
                    let _ = self.store.push(&msg, now);
                }
                NotifyEvent::Close(id) => {
                    let _ = self.store.close(id);
                }
            }
        }
        dirty |= self.store.prune_expired(now);
        dirty
    }
}

impl LayerAppHandler for NotifyLayerApp {
    fn set_waker(&mut self, waker: WakeHandle) {
        let _ = self.dbus_waker.set(waker.clone());
        self.icons.set_waker(waker);
    }

    fn poll_background(&mut self) -> bool {
        let mut dirty = self.icons.poll();
        dirty |= self.drain_events(Instant::now());
        dirty
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.store.apply_config(cfg);
        self.configured_dnd = cfg.notify_dnd;
        if let Ok(mut bl) = self.shared_blacklist.lock() {
            *bl = cfg.notify_blacklist;
        }
        self.icons.set_theme(cfg.icon_theme.as_str());
    }

    fn on_tick(&mut self) -> bool {
        self.store.dnd = self.configured_dnd || self.focus.is_active();
        let mut dirty = std::mem::take(&mut self.dirty_after_click);
        dirty |= self.drain_events(Instant::now());
        dirty
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        if self.dirty_after_click {
            Some(Duration::ZERO)
        } else {
            self.store.next_expiry(Instant::now())
        }
    }

    fn on_timer_ready(&mut self) -> bool {
        self.on_tick()
    }

    fn input_region_rect(&self) -> Option<UiRect> {
        if self.store.slots.is_empty() {
            Some(UiRect::new(0.0, 0.0, 0.0, 0.0))
        } else {
            None
        }
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        let _ = self.drain_events(Instant::now());

        // Transparent overlay when empty so no dark box blocks the desktop.
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));

        let w = canvas.width() as f32;
        let mut clicked_id: Option<u32> = None;

        for (idx, (_, slot)) in self.store.slots.iter().take(MAX_CARDS).enumerate() {
            let y = idx as f32 * (CARD_HEIGHT + self.store.spacing);
            let card_r = UiRect::new(0.0, y, w, CARD_HEIGHT);
            let hovered = card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered && input.pointer_just_released {
                clicked_id = Some(slot.id);
            }

            let fill = if hovered {
                theme.bg_hover
            } else {
                theme.bg_panel
            };
            let border = if slot.urgency >= 2 {
                theme.danger
            } else {
                theme.border
            };
            RectWidget::rounded_bordered(card_r, fill, border, 8.0).draw_surface(canvas, theme);

            let mut header_x = card_r.x + 12.0;
            if !slot.app_icon.is_empty() {
                let isz = self.store.icon_size.clamp(14.0, 20.0);
                let icon_r = UiRect::new(header_x, card_r.y + 8.0 + (18.0 - isz) * 0.5, isz, isz);
                if self
                    .icons
                    .draw_icon(canvas, slot.app_icon.as_str(), icon_r, theme.text_primary)
                {
                    header_x += isz + 6.0;
                }
            }
            let app_w = (card_r.x + card_r.w - 36.0 - header_x).max(60.0);
            canvas.draw_text(
                text,
                slot.app_name.as_str(),
                UiRect::new(header_x, card_r.y + 8.0, app_w, 18.0),
                theme.text_secondary,
                theme.font_size - 2.0,
            );
            if hovered {
                let close = UiRect::new(card_r.x + card_r.w - 28.0, card_r.y + 6.0, 20.0, 20.0);
                if close.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    canvas.fill_rounded_rect(close, 4.0, theme.bg_widget);
                }
                let p = 6.0;
                canvas.draw_line(
                    close.x + p,
                    close.y + p,
                    close.x + close.w - p,
                    close.y + close.h - p,
                    1.2,
                    theme.text_secondary,
                );
                canvas.draw_line(
                    close.x + close.w - p,
                    close.y + p,
                    close.x + p,
                    close.y + close.h - p,
                    1.2,
                    theme.text_secondary,
                );
            }

            let content_w = (card_r.w - 24.0).max(80.0);
            let sum_r = UiRect::new(card_r.x + 12.0, card_r.y + 30.0, content_w, 20.0);
            let body_r = UiRect::new(card_r.x + 12.0, card_r.y + 52.0, content_w, 32.0);
            canvas.draw_text_aligned_bold(
                text,
                slot.summary.as_str(),
                sum_r,
                theme.text_primary,
                theme.font_size,
                18.0,
                TextAlign::Left,
            );
            let body_w = if self.store.show_actions && !slot.action_label.is_empty() {
                (content_w - 92.0).max(60.0)
            } else {
                content_w
            };
            canvas.draw_text_wrapped(
                text,
                slot.body.as_str(),
                UiRect::new(body_r.x, body_r.y, body_w, body_r.h),
                theme.text_secondary,
                theme.font_size - 1.0,
                15.0,
                TextAlign::Left,
                2,
            );
            if self.store.show_actions && !slot.action_label.is_empty() {
                let chip_r = UiRect::new(card_r.x + card_r.w - 96.0, card_r.y + 56.0, 84.0, 24.0);
                canvas.fill_rounded_rect(chip_r, 4.0, theme.bg_widget);
                canvas.stroke_rounded_rect(chip_r, 4.0, 1.0, theme.border);
                canvas.draw_text_aligned(
                    text,
                    slot.action_label.as_str(),
                    chip_r,
                    theme.text_primary,
                    theme.font_size - 2.0,
                    16.0,
                    TextAlign::Center,
                );
            }
        }

        if let Some(id) = clicked_id {
            if self.store.close(id) {
                self.dirty_after_click = true;
            }
        }

        true
    }
}

fn audit_100_frames_zero_growth() {
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(NotifyEvent::Push(Box::new(NotifyPush {
        id: Some(1),
        replaces_id: 0,
        app_name: InlineStr::from_str_truncate("rx-power"),
        app_icon: InlineStr::new(),
        summary: InlineStr::from_str_truncate("Batería baja"),
        body: InlineStr::from_str_truncate("Queda 14% de batería"),
        action_label: InlineStr::new(),
        urgency: 1,
        expire_timeout_ms: 30_000,
    })));
    let mut app = NotifyLayerApp::new(rx, &ArenaConfig::default());
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(340, 260).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();

    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    assert_eq!(app.store.slots.len(), 1);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    println!("rx-notify self-test ok");
}

pub fn run_main() {
    let mut args = core_arena::applet_args();
    if args.next().as_deref() == Some("--focus-timer") {
        if let Some(minutes) = args.next().and_then(|s| s.parse().ok()) {
            center::run_focus_timer(minutes);
        }
        return;
    }

    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }
    if core_arena::applet_args().any(|a| a == "--center") {
        center::run_action_center();
        return;
    }

    let arena_cfg = ArenaConfig::load_or_default();
    let (tx, rx) = mpsc::channel();
    let next_id = Arc::new(AtomicU32::new(1));
    let dbus_waker = Arc::new(OnceLock::new());
    let shared_blacklist = Arc::new(Mutex::new(arena_cfg.notify_blacklist));
    let dbus_service = NotificationsDbus {
        tx,
        next_id,
        waker: Arc::clone(&dbus_waker),
        blacklist: Arc::clone(&shared_blacklist),
        tz: LocalTimezone::load_system(),
    };

    let _conn = match ConnBuilder::session()
        .and_then(|b| b.name("org.freedesktop.Notifications"))
        .map(|b| b.allow_name_replacements(true).replace_existing_names(true))
        .and_then(|b| b.serve_at("/org/freedesktop/Notifications", dbus_service))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-notify: org.freedesktop.Notifications already owned by host ({err}), exiting cleanly");
            std::process::exit(0);
        }
    };
    let (anchor, margin) = match arena_cfg.notify_position.as_str() {
        "top-left" => (Anchor::TOP | Anchor::LEFT, (10, 0, 0, 10)),
        "top-center" => (Anchor::TOP, (10, 0, 0, 0)),
        "top-right" => (Anchor::TOP | Anchor::RIGHT, (10, 10, 0, 0)),
        "bottom-left" => (Anchor::BOTTOM | Anchor::LEFT, (0, 0, 10, 10)),
        "bottom-center" => (Anchor::BOTTOM, (0, 0, 10, 0)),
        _ => (Anchor::BOTTOM | Anchor::RIGHT, (0, 12, 12, 0)),
    };

    let notify_w = arena_cfg.notify_width.clamp(240, 600);
    let notify_h = (MAX_CARDS as u32 * CARD_HEIGHT as u32)
        + ((MAX_CARDS as u32).saturating_sub(1) * arena_cfg.notify_spacing.clamp(2, 32))
        + 10;

    let cfg = LayerSurfaceConfig {
        namespace: "rx-notify",
        layer: Layer::Overlay,
        anchor,
        width: notify_w,
        height: notify_h,
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::None,
        margin,
        tick_interval: Duration::from_secs(2),
    };

    if let Err(err) = run_layer_app(
        cfg,
        NotifyLayerApp::new_with_shared(rx, &arena_cfg, dbus_waker, shared_blacklist),
    ) {
        eprintln!("rx-notify: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_replaces_and_prunes_expired_notifications() {
        let mut store = NotifyStore::new();
        let t0 = Instant::now();
        let id1 = store.push(
            &NotifyPush {
                id: None,
                replaces_id: 0,
                app_name: InlineStr::from_str_truncate("app"),
                app_icon: InlineStr::new(),
                summary: InlineStr::from_str_truncate("Initial"),
                body: InlineStr::from_str_truncate("Hello"),
                action_label: InlineStr::new(),
                urgency: 1,
                expire_timeout_ms: 2000,
            },
            t0,
        );
        assert_eq!(store.slots.len(), 1);

        let id1_rep = store.push(
            &NotifyPush {
                id: None,
                replaces_id: id1,
                app_name: InlineStr::from_str_truncate("app"),
                app_icon: InlineStr::new(),
                summary: InlineStr::from_str_truncate("Updated"),
                body: InlineStr::from_str_truncate("World"),
                action_label: InlineStr::new(),
                urgency: 1,
                expire_timeout_ms: 3000,
            },
            t0,
        );
        assert_eq!(id1_rep, id1);
        assert_eq!(store.slots.len(), 1);
        let (_, slot) = store.slots.iter().next().unwrap();
        assert_eq!(slot.summary.as_str(), "Updated");

        // Still active at +2s, expired at +3.1s.
        assert!(!store.prune_expired(t0 + Duration::from_secs(2)));
        assert!(store.prune_expired(t0 + Duration::from_millis(3100)));
        assert!(store.slots.is_empty());
    }

    #[test]
    fn click_dismisses_rendered_notification_card() {
        let (tx, rx) = mpsc::channel();
        tx.send(NotifyEvent::Push(Box::new(NotifyPush {
            id: Some(7),
            replaces_id: 0,
            app_name: InlineStr::from_str_truncate("ArenaDE"),
            app_icon: InlineStr::new(),
            summary: InlineStr::from_str_truncate("Test"),
            body: InlineStr::from_str_truncate("Click to dismiss"),
            action_label: InlineStr::new(),
            urgency: 1,
            expire_timeout_ms: 5000,
        })))
        .unwrap();

        let mut app = NotifyLayerApp::new(rx, &ArenaConfig::default());
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(340, 260).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut input = InputState::new();
        input.pointer_pos = (40.0, 20.0);
        input.pointer_just_released = true;
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(app.store.slots.is_empty());
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }

    #[test]
    fn blacklist_critical_persist_and_markup_strip_work() {
        let mut store = NotifyStore::new();
        let cfg = ArenaConfig {
            notify_blacklist: InlineStr::from_str_truncate("Spotify, Slack"),
            notify_allow_markup: false,
            notify_critical_persist: true,
            ..ArenaConfig::default()
        };
        store.apply_config(&cfg);
        let t0 = Instant::now();

        store.push(
            &NotifyPush {
                id: None,
                replaces_id: 0,
                app_name: InlineStr::from_str_truncate("spotify"),
                app_icon: InlineStr::new(),
                summary: InlineStr::from_str_truncate("Now Playing"),
                body: InlineStr::from_str_truncate("Track"),
                action_label: InlineStr::new(),
                urgency: 1,
                expire_timeout_ms: 2000,
            },
            t0,
        );
        assert_eq!(store.slots.len(), 0);

        store.push(
            &NotifyPush {
                id: None,
                replaces_id: 0,
                app_name: InlineStr::from_str_truncate("Battery"),
                app_icon: InlineStr::new(),
                summary: InlineStr::from_str_truncate("Crit"),
                body: InlineStr::from_str_truncate("<b>Low</b> power"),
                action_label: InlineStr::new(),
                urgency: 2,
                expire_timeout_ms: 1000,
            },
            t0,
        );
        assert_eq!(store.slots.len(), 1);
        let (_, slot) = store.slots.iter().next().unwrap();
        assert_eq!(slot.body.as_str(), "Low power");
        assert!(!store.prune_expired(t0 + Duration::from_secs(60)));
        assert_eq!(store.slots.len(), 1);
    }

    #[test]
    fn action_center_zero_arena_growth_over_100_frames() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut app = center::ActionCenterApp::new(false, flag);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(380, 680).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();

        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }

    #[test]
    fn notify_layer_on_tick_is_idle_when_no_events_or_expiry() {
        let (tx, rx) = mpsc::channel();
        let mut app = NotifyLayerApp::new(rx, &ArenaConfig::default());
        assert!(!app.on_tick());

        tx.send(NotifyEvent::Push(Box::new(NotifyPush {
            id: Some(11),
            replaces_id: 0,
            app_name: InlineStr::from_str_truncate("rx-power"),
            app_icon: InlineStr::new(),
            summary: InlineStr::from_str_truncate("Estado"),
            body: InlineStr::from_str_truncate("Conectado"),
            action_label: InlineStr::new(),
            urgency: 1,
            expire_timeout_ms: 1000,
        })))
        .unwrap();
        assert!(app.on_tick());
        assert!(!app.on_tick());

        if let Some((_, slot)) = app.store.slots.iter_mut().next() {
            slot.expires_at = Instant::now() - Duration::from_millis(10);
        }
        assert!(app.on_tick());
        assert!(!app.on_tick());
    }

    #[test]
    fn action_center_stops_ticking_once_slide_finishes() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut app = center::ActionCenterApp::new(false, Arc::clone(&flag));
        assert!(!app.on_tick());
        assert!(app.next_timer_timeout().is_none());

        flag.store(true, Ordering::Relaxed);
        assert!(app.on_tick());
    }
}
