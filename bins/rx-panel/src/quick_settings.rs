#![forbid(unsafe_code)]
//! Bounded quick-settings state. All system I/O runs on a worker, never in a frame.
use super::*;
use core_ui::wlr_control::{
    apply_wlr_projection, list_wlr_outputs, set_wlr_primary_scale, WlrGammaState,
};
use core_ui::{TextInputWidget, WakeHandle};
use std::sync::OnceLock;

const WIDTH: u32 = 360;
const HEIGHT: u32 = 420;
const ICONS: [&str; 26] = [
    "wifi_1",
    "bluetooth",
    "airplane",
    "accessibility",
    "battery_saver",
    "closed_caption",
    "weather_moon",
    "cellular_data_1",
    "share",
    "cast",
    "desktop",
    "brightness_high",
    "speaker_2",
    "battery_5",
    "settings",
    "arrow_left",
    "chevron_right",
    "arrow_clockwise",
    "zoom_in",
    "color",
    "person_voice",
    "keyboard",
    "speaker_mute",
    "checkmark",
    "speaker_0",
    "speaker_1",
];
const NET_ICONS: [&str; 11] = [
    "ethernet",
    "globe_warning",
    "wifi_1",
    "wifi_2",
    "wifi_3",
    "wifi_4",
    "wifi_warning",
    "wifi_lock",
    "shield_lock",
    "globe_off",
    "arrow_clockwise",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Wifi,
    Bluetooth,
    Accessibility,
    Cast,
    Project,
    Sound,
    Password,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Row {
    id: InlineStr<96>,
    label: InlineStr<96>,
    active: bool,
    saved: bool,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Output {
    name: InlineStr<48>,
    id: u32,
    width: u32,
    enabled: bool,
    x: i32,
    y: i32,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    access: [bool; 6],
    wifi: bool,
    wired: bool,
    bluetooth: bool,
    has_bluetooth: bool,
    airplane: bool,
    saver: bool,
    night: bool,
    spatial: bool,
    has_hw_backlight: bool,
    volume: Option<u8>,
    muted: bool,
    brightness: Option<u8>,
    battery: InlineStr<32>,
    networks: [Row; 16],
    network_len: usize,
    devices: [Row; 12],
    device_len: usize,
    sinks: [Row; 12],
    sink_len: usize,
    outputs: [Output; 4],
    output_len: usize,
    notice: InlineStr<128>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            access: [false; 6],
            wifi: false,
            wired: false,
            bluetooth: false,
            has_bluetooth: false,
            airplane: false,
            saver: false,
            night: false,
            spatial: false,
            has_hw_backlight: false,
            volume: None,
            muted: false,
            brightness: None,
            battery: InlineStr::from_str_truncate("Sin batería"),
            networks: [Row::default(); 16],
            network_len: 0,
            devices: [Row::default(); 12],
            device_len: 0,
            sinks: [Row::default(); 12],
            sink_len: 0,
            outputs: [Output::default(); 4],
            output_len: 0,
            notice: InlineStr::new(),
        }
    }
}
#[derive(Clone, Copy)]
enum Action {
    Refresh,
    Scan(Page),
    Wifi(bool),
    Bluetooth(bool),
    Airplane(bool),
    Saver(bool),
    Night(bool),
    Volume(u8),
    Mute(bool),
    AudioRefresh,
    Brightness(u8),
    Connect(InlineStr<96>, InlineStr<96>),
    ConnectSaved(InlineStr<96>),
    Disconnect,
    Device(InlineStr<96>, bool),
    Sink(InlineStr<96>),
    Spatial(bool),
    Project(usize),
    Hotspot,
    Share,
    Accessibility(usize),
    Cast,
    Effects,
    Settings(Page),
}
struct WorkerRequest {
    action: Action,
    page: Page,
}
#[derive(Debug)]
struct AudioUpdate {
    state: (Option<u8>, bool),
    ok: bool,
}
pub struct QuickSettings {
    pub page: Page,
    second: bool,
    offset: usize,
    focus: usize,
    password: InlineStr<96>,
    network: InlineStr<96>,
    snapshot: Snapshot,
    tx: Option<mpsc::SyncSender<WorkerRequest>>,
    rx: Option<mpsc::Receiver<Snapshot>>,
    audio_tx: Option<mpsc::SyncSender<Action>>,
    audio_rx: Option<mpsc::Receiver<AudioUpdate>>,
    audio_queued: u8,
    refresh_requested: bool,
    brightness_target: Option<u8>,
    waker: Arc<OnceLock<WakeHandle>>,
    icons: [InlineStr<192>; 26],
    net_icons: [InlineStr<192>; 11],
    dragging: [bool; 2],
    pending_slider: [Option<u8>; 2],
    last_refresh: Instant,
    queued_actions: u8,
}
impl QuickSettings {
    pub fn new(live: bool) -> Self {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".local/share"))
            })
            .unwrap_or_default()
            .join("arenade/menu-icons");
        let resolve_icon = |name: &str| {
            let filename = format!("{name}_24_regular.svg");
            let installed = base.join(&filename);
            let path = if installed.is_file() {
                installed
            } else {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../assets/icons/fluent-menu")
                    .join(filename)
            };
            InlineStr::from_str_truncate(&path.canonicalize().unwrap_or(path).to_string_lossy())
        };
        let icons = std::array::from_fn(|i| resolve_icon(ICONS[i]));
        let net_icons = std::array::from_fn(|i| resolve_icon(NET_ICONS[i]));
        let waker = Arc::new(OnceLock::new());
        let (tx, rx) = if live {
            let (tx, actions) = mpsc::sync_channel(8);
            let (updates, rx) = mpsc::sync_channel(1);
            let worker_waker = Arc::clone(&waker);
            std::thread::spawn(move || worker(actions, updates, worker_waker));
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let (audio_tx, audio_rx) = if live {
            let (tx, actions) = mpsc::sync_channel(8);
            let (updates, rx) = mpsc::sync_channel(8);
            let worker_waker = Arc::clone(&waker);
            std::thread::spawn(move || {
                while let Ok(action) = actions.recv() {
                    let ok = match action {
                        Action::Volume(pct) => set_audio_volume(pct),
                        Action::Mute(muted) => set_audio_mute(muted),
                        _ => true,
                    };
                    if updates
                        .send(AudioUpdate {
                            state: read_audio(),
                            ok,
                        })
                        .is_err()
                    {
                        break;
                    }
                    if let Some(waker) = worker_waker.get() {
                        waker.wake();
                    }
                }
            });
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        Self {
            page: Page::Home,
            second: false,
            offset: 0,
            focus: 23,
            password: InlineStr::new(),
            network: InlineStr::new(),
            snapshot: Snapshot::default(),
            tx,
            rx,
            audio_tx,
            audio_rx,
            audio_queued: 0,
            refresh_requested: false,
            brightness_target: None,
            waker,
            icons,
            net_icons,
            dragging: [false; 2],
            pending_slider: [None; 2],
            last_refresh: Instant::now(),
            queued_actions: 0,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tray(
        &self,
        canvas: &mut SurfaceCanvas,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        r: UiRect,
        sni_icon: &str,
        network: &super::network::Snapshot,
    ) {
        if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
        }
        let vertical = r.h > r.w;
        for i in 0..2 {
            let offset = (i as f32 - 0.5) * 25.0;
            let rect = UiRect::new(
                r.x + (r.w - 24.0) * 0.5 + if vertical { 0.0 } else { offset },
                r.y + (r.h - 24.0) * 0.5 + if vertical { offset } else { 0.0 },
                24.0,
                24.0,
            );
            if i == 0 {
                self.draw_network_icon(canvas, cache, theme, rect, sni_icon, network);
            } else {
                let icon = self.volume_icon();
                self.icon(canvas, cache, theme, icon, rect);
            }
        }
    }
    pub fn draw_network_icon(
        &self,
        canvas: &mut SurfaceCanvas,
        cache: &mut IconCache,
        theme: &Theme,
        rect: UiRect,
        sni_icon: &str,
        network: &super::network::Snapshot,
    ) {
        let wired_fallback = network.rows[..network.len].iter().any(|row| row.wired);
        let online_fallback = network.len > 0;
        let idx = match sni_icon {
            "network-wired-symbolic" => 0,
            "network-wired-no-route-symbolic" => 1,
            "network-wired-acquiring-symbolic" | "network-wireless-acquiring-symbolic" => 10,
            "network-wireless-signal-excellent-symbolic" => 2,
            "network-wireless-signal-good-symbolic" => 3,
            "network-wireless-signal-ok-symbolic" => 4,
            "network-wireless-signal-weak-symbolic" | "network-wireless-signal-none-symbolic" => 5,
            "network-wireless-no-route-symbolic" => 6,
            "network-wireless-vpn-symbolic" => 7,
            "network-vpn-symbolic" => 8,
            "network-offline-symbolic" => 9,
            _ if wired_fallback => 0,
            _ if online_fallback => 2,
            _ => 9,
        };
        cache.draw_monochrome_icon(
            canvas,
            self.net_icons[idx].as_str(),
            rect,
            theme.text_primary,
        );
    }
    fn volume_icon(&self) -> usize {
        match (self.snapshot.muted, self.snapshot.volume.unwrap_or(0)) {
            (true, _) => 22,
            (_, 0) => 24,
            (_, 1..=49) => 25,
            _ => 12,
        }
    }
    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn next_refresh_timeout(&self, open: bool) -> Option<Duration> {
        open.then(|| Duration::from_secs(5).saturating_sub(self.last_refresh.elapsed()))
    }
    pub fn refresh_audio(&mut self) {
        if self.audio_queued == 0 {
            self.send(Action::AudioRefresh);
        }
    }
    pub fn open(&mut self) {
        self.page = Page::Home;
        self.offset = 0;
        self.focus = 0;
        self.snapshot.notice = InlineStr::new();
        self.last_refresh = Instant::now();
        self.refresh_audio();
        self.send(Action::Refresh);
    }
    fn send(&mut self, action: Action) {
        if matches!(
            action,
            Action::Volume(_) | Action::Mute(_) | Action::AudioRefresh
        ) {
            // Audio never waits for network, Bluetooth or display discovery.
            if let Some(tx) = &self.audio_tx {
                if tx.try_send(action).is_ok() {
                    self.audio_queued = self.audio_queued.saturating_add(1);
                } else {
                    self.snapshot.notice =
                        InlineStr::from_str_truncate("Audio ocupado; vuelve a intentarlo");
                }
            }
            return;
        }
        if self.queued_actions > 0 && matches!(action, Action::Refresh) {
            // Keep the latest page refresh instead of losing it during a slow operation.
            self.refresh_requested = true;
            return;
        }
        if self.queued_actions > 0 && matches!(action, Action::Scan(_)) {
            return;
        }
        if let Some(tx) = &self.tx {
            match tx.try_send(WorkerRequest {
                action,
                page: self.page,
            }) {
                Ok(()) => {
                    self.queued_actions = self.queued_actions.saturating_add(1);
                    if let Action::Brightness(pct) = action {
                        self.brightness_target = Some(pct);
                    }
                }
                Err(_) => {
                    self.snapshot.notice =
                        InlineStr::from_str_truncate("Operación en curso; vuelve a intentarlo")
                }
            }
        }
    }
    pub fn tick(&mut self, open: bool) -> bool {
        let before = self.snapshot;
        if let Some(rx) = &self.rx {
            while let Ok(s) = rx.try_recv() {
                self.queued_actions = self.queued_actions.saturating_sub(1);
                let audio = (self.snapshot.volume, self.snapshot.muted);
                self.snapshot = s;
                (self.snapshot.volume, self.snapshot.muted) = audio;
                if self.queued_actions == 0 {
                    self.brightness_target = None;
                } else if let Some(pct) = self.brightness_target {
                    self.snapshot.brightness = Some(pct);
                }
                if let Some(pct) = self.pending_slider[0] {
                    self.snapshot.brightness = Some(pct);
                }
                if let Some(pct) = self.pending_slider[1] {
                    self.snapshot.volume = Some(pct);
                }
            }
        }
        if let Some(rx) = &self.audio_rx {
            while let Ok(AudioUpdate {
                state: (volume, muted),
                ok,
            }) = rx.try_recv()
            {
                self.audio_queued = self.audio_queued.saturating_sub(1);
                if self.audio_queued == 0 && self.pending_slider[1].is_none() {
                    self.snapshot.volume = volume;
                    self.snapshot.muted = muted;
                }
                if !ok {
                    self.snapshot.notice =
                        InlineStr::from_str_truncate("No se pudo cambiar el audio");
                }
            }
        }
        if self.queued_actions == 0 {
            if let Some(pct) = self.pending_slider[0].take() {
                self.send(Action::Brightness(pct));
            }
        }
        if self.audio_queued == 0 {
            if let Some(pct) = self.pending_slider[1].take() {
                self.send(Action::Volume(pct));
            }
        }
        // Fallback for hardware/services without a subscription here, only while visible.
        if open && self.last_refresh.elapsed() >= Duration::from_secs(5) {
            self.last_refresh = Instant::now();
            self.refresh_requested = true;
        }
        if self.refresh_requested && self.queued_actions == 0 {
            self.refresh_requested = false;
            self.send(Action::Refresh);
        }
        self.snapshot != before
    }
    fn navigate(&mut self, page: Page) {
        self.page = page;
        if matches!(page, Page::Wifi | Page::Bluetooth) {
            self.send(Action::Scan(page));
        }
        self.send(Action::Refresh);
        self.offset = 0;
        self.focus = 0;
        self.password = InlineStr::new();
    }
    pub fn request(anchor: UiRect, gravity: PopupGravity) -> PopupCommand {
        PopupCommand::Open(PopupRequest {
            anchor_rect: anchor,
            width: WIDTH,
            height: HEIGHT,
            gravity,
            grab: true,
        })
    }
    fn label(
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        label: &str,
        r: UiRect,
        size: f32,
    ) {
        canvas.draw_text_system_sans(
            text,
            label,
            r,
            theme.text_primary,
            size,
            20.0,
            TextAlign::Left,
        );
    }
    fn muted_label(
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        label: &str,
        r: UiRect,
        size: f32,
    ) {
        canvas.draw_text_system_sans(
            text,
            label,
            r,
            theme.text_secondary,
            size,
            18.0,
            TextAlign::Left,
        );
    }
    fn icon(
        &self,
        canvas: &mut SurfaceCanvas,
        cache: &mut IconCache,
        theme: &Theme,
        i: usize,
        r: UiRect,
    ) {
        cache.draw_monochrome_icon(canvas, self.icons[i].as_str(), r, theme.text_primary);
    }
    fn hit(&self, r: UiRect, input: &InputState, id: usize) -> bool {
        (input.pointer_just_released && r.contains(input.pointer_pos.0, input.pointer_pos.1))
            || (self.focus == id && (input.key_enter || input.key_space))
    }
    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        r: UiRect,
        label: &str,
        icon: usize,
        active: bool,
        id: usize,
    ) -> bool {
        let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
        canvas.fill_rounded_rect(
            r,
            5.0,
            if active || hover || self.focus == id {
                theme.bg_hover
            } else {
                theme.bg_widget
            },
        );
        if active {
            canvas.fill_rounded_rect(
                UiRect::new(r.x + 2.0, r.y + 10.0, 3.0, r.h - 20.0),
                1.5,
                theme.accent,
            );
        }
        self.icon(
            canvas,
            cache,
            theme,
            icon,
            UiRect::new(r.x + 14.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0),
        );
        Self::label(
            canvas,
            text,
            theme,
            label,
            UiRect::new(r.x + 44.0, r.y, r.w - 52.0, r.h),
            12.0,
        );
        self.hit(r, input, id)
    }
    fn draw_shortcut_badge(
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        x: f32,
        y: f32,
        keys: &[&str],
    ) {
        let mut cx = x;
        for key in keys {
            let kw = (key.len() as f32 * 7.0 + 10.0).max(20.0);
            let r = UiRect::new(cx, y, kw, 18.0);
            canvas.fill_rounded_rect(r, 3.0, theme.bg_widget);
            canvas.stroke_rounded_rect(r, 3.0, 1.0, theme.border);
            canvas.draw_text_system_sans(
                text,
                key,
                r,
                theme.text_secondary,
                9.5,
                16.0,
                TextAlign::Center,
            );
            cx += kw + 4.0;
        }
    }
    fn draw_toggle_pill(canvas: &mut SurfaceCanvas, theme: &Theme, toggle: UiRect, enabled: bool) {
        canvas.fill_rounded_rect(
            toggle,
            toggle.h * 0.5,
            if enabled {
                theme.accent
            } else {
                theme.bg_widget
            },
        );
        if !enabled {
            canvas.stroke_rounded_rect(toggle, toggle.h * 0.5, 1.0, theme.border);
        }
        let radius = (toggle.h - 6.0) * 0.5;
        let cx = toggle.x
            + if enabled {
                toggle.w - radius - 4.0
            } else {
                radius + 4.0
            };
        canvas.fill_circle(
            cx,
            toggle.y + toggle.h * 0.5,
            radius,
            if enabled {
                theme.text_on_accent
            } else {
                theme.text_secondary
            },
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.page == Page::Home {
                return false;
            }
            self.navigate(Page::Home);
            return true;
        }
        if input.key_tab {
            let ids: &[usize] = match self.page {
                Page::Home if self.second => &[0, 2, 4, 6, 8, 12, 13, 14, 15, 16, 23],
                Page::Home => &[0, 1, 2, 3, 4, 6, 8, 10, 12, 13, 14, 15, 16, 23],
                Page::Wifi | Page::Bluetooth => &[0, 1, 2, 3, 4, 5, 6, 18, 22, 23],
                Page::Sound => &[0, 2, 3, 14, 19, 20, 22, 23],
                Page::Accessibility => &[0, 2, 3, 4, 5, 6, 7, 22, 23],
                Page::Project => &[0, 2, 3, 4, 5, 22, 23],
                _ => &[0, 2, 22, 23],
            };
            let current = ids.iter().position(|id| *id == self.focus).unwrap_or(0);
            self.focus =
                ids[(current + if input.mod_shift { ids.len() - 1 } else { 1 }) % ids.len()];
        }
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.draw_material_surface(UiRect::new(0.0, 0.0, w, h), theme.bg_panel, 8.0);
        if self.page == Page::Home {
            self.home(canvas, text, cache, input, theme, bump);
        } else {
            self.detail(canvas, text, cache, input, theme, bump);
        }
        if !self.snapshot.notice.is_empty() {
            let nr = UiRect::new(14.0, h - 72.0, w - 28.0, 24.0);
            canvas.fill_rounded_rect(nr, 4.0, theme.bg_widget);
            canvas.stroke_rounded_rect(nr, 4.0, 1.0, theme.border);
            Self::label(
                canvas,
                text,
                theme,
                self.snapshot.notice.as_str(),
                UiRect::new(nr.x + 8.0, nr.y, nr.w - 16.0, nr.h),
                10.5,
            );
        }
        canvas.fill_rect(UiRect::new(0.0, h - 44.0, w, 1.0), theme.border);
        if self.page == Page::Home {
            self.icon(
                canvas,
                cache,
                theme,
                13,
                UiRect::new(16.0, h - 32.0, 20.0, 20.0),
            );
            Self::label(
                canvas,
                text,
                theme,
                self.snapshot.battery.as_str(),
                UiRect::new(44.0, h - 40.0, 220.0, 34.0),
                11.0,
            );
            let settings = UiRect::new(w - 42.0, h - 38.0, 30.0, 30.0);
            if settings.contains(input.pointer_pos.0, input.pointer_pos.1) {
                canvas.fill_rounded_rect(settings, 4.0, theme.bg_hover);
            }
            self.icon(canvas, cache, theme, 14, settings.inset(5.0));
            if self.hit(settings, input, 23) {
                self.send(Action::Settings(self.page));
            }
        } else {
            let show_refresh = matches!(self.page, Page::Wifi | Page::Bluetooth);
            let footer_w = if show_refresh { w - 58.0 } else { w - 24.0 };
            let footer = UiRect::new(12.0, h - 40.0, footer_w, 34.0);
            if footer.contains(input.pointer_pos.0, input.pointer_pos.1) {
                canvas.fill_rounded_rect(footer, 4.0, theme.bg_hover);
            }
            let footer_text = match self.page {
                Page::Wifi => "Más opciones de configuración Wi-Fi",
                Page::Bluetooth => "Más opciones de configuración de Bluetooth",
                Page::Accessibility => "Más opciones de configuración de accesibilidad",
                Page::Cast => "Más opciones de configuración de la transmisión",
                Page::Project => "Más opciones de configuración de pantalla",
                Page::Sound => "Más opciones de configuración del volumen",
                _ => "Más opciones de configuración",
            };
            Self::muted_label(
                canvas,
                text,
                theme,
                footer_text,
                UiRect::new(footer.x + 6.0, footer.y, footer.w - 12.0, footer.h),
                11.0,
            );
            if self.hit(footer, input, 22) {
                self.send(Action::Settings(self.page));
            }
            if show_refresh {
                let refresh = UiRect::new(w - 42.0, h - 38.0, 30.0, 30.0);
                if refresh.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    canvas.fill_rounded_rect(refresh, 4.0, theme.bg_hover);
                }
                self.icon(canvas, cache, theme, 17, refresh.inset(5.0));
                if self.hit(refresh, input, 18) {
                    self.send(Action::Scan(self.page));
                }
            }
        }
        true
    }
    #[allow(clippy::too_many_arguments)]
    fn home(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let w = canvas.width() as f32;
        let active_wifi = self.snapshot.networks[..self.snapshot.network_len]
            .iter()
            .find(|r| r.active)
            .map(|r| r.label);
        let use_ethernet = self.snapshot.wired && active_wifi.is_none();
        let network_label = active_wifi.unwrap_or_else(|| {
            InlineStr::from_str_truncate(if use_ethernet { "Ethernet" } else { "Wi-Fi" })
        });
        let labels = if self.second {
            [
                "Luz nocturna",
                "Modo avión",
                "Uso compartido en proximidad",
                "Transmitir",
                "Proyectar",
                "",
            ]
        } else {
            [
                network_label.as_str(),
                "Bluetooth",
                "Hostpot",
                "Accesibilidad",
                "Ahorro de energía",
                "Subtítulos en vivo",
            ]
        };
        let icons = if self.second {
            [6, 2, 8, 9, 10, 0]
        } else {
            [0, 1, 7, 3, 4, 5]
        };
        let states = if self.second {
            [
                self.snapshot.night,
                self.snapshot.airplane,
                false,
                false,
                false,
                false,
            ]
        } else {
            [
                self.snapshot.wifi,
                self.snapshot.bluetooth,
                false,
                false,
                self.snapshot.saver,
                self.snapshot.access[4],
            ]
        };
        let count = if self.second { 5 } else { 6 };
        let cell = (w - 64.0) / 3.0;
        for i in 0..count {
            let x = 20.0 + (i % 3) as f32 * (cell + 10.0);
            let y = 20.0 + (i / 3) as f32 * 94.0;
            let r = UiRect::new(x, y, cell, 48.0);
            let split = !self.second && matches!(i, 0 | 1);
            let detail = matches!((self.second, i), (false, 0 | 1 | 3) | (true, 3 | 4));
            let active_theme = Theme {
                text_primary: if states[i] {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                },
                ..*theme
            };
            if split {
                let split_x = x + cell - 34.0;
                let left_r = UiRect::new(x, y, cell - 34.0, 48.0);
                let right_r = UiRect::new(split_x, y, 34.0, 48.0);
                let hover_left = left_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let hover_right = right_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                canvas.fill_rounded_rect(
                    r,
                    5.0,
                    if states[i] {
                        theme.accent
                    } else {
                        theme.bg_widget
                    },
                );
                if hover_left || self.focus == i * 2 {
                    canvas.fill_rounded_rect(
                        left_r,
                        5.0,
                        if states[i] {
                            theme.accent
                        } else {
                            theme.bg_hover
                        },
                    );
                }
                if hover_right || self.focus == i * 2 + 1 {
                    canvas.fill_rounded_rect(
                        right_r,
                        5.0,
                        if states[i] {
                            theme.accent
                        } else {
                            theme.bg_hover
                        },
                    );
                }
                let div_color = if states[i] {
                    ColorRgba::rgba(255, 255, 255, 65)
                } else {
                    theme.border
                };
                canvas.fill_rect(UiRect::new(split_x, y + 6.0, 1.0, 36.0), div_color);
                let left_icon_r =
                    UiRect::new(left_r.x + (left_r.w - 20.0) * 0.5, y + 14.0, 20.0, 20.0);
                if i == 0 && use_ethernet {
                    cache.draw_monochrome_icon(
                        canvas,
                        self.net_icons[0].as_str(),
                        left_icon_r,
                        active_theme.text_primary,
                    );
                } else {
                    self.icon(canvas, cache, &active_theme, icons[i], left_icon_r);
                }
                self.icon(
                    canvas,
                    cache,
                    &active_theme,
                    16,
                    UiRect::new(right_r.x + (right_r.w - 16.0) * 0.5, y + 16.0, 16.0, 16.0),
                );
                if self.hit(right_r, input, i * 2 + 1) {
                    self.navigate(if i == 0 { Page::Wifi } else { Page::Bluetooth });
                } else if self.hit(left_r, input, i * 2) {
                    if i == 0 {
                        self.snapshot.wifi = !self.snapshot.wifi;
                        self.send(Action::Wifi(self.snapshot.wifi));
                    } else if self.snapshot.has_bluetooth {
                        self.snapshot.bluetooth = !self.snapshot.bluetooth;
                        self.send(Action::Bluetooth(self.snapshot.bluetooth));
                    } else {
                        self.navigate(Page::Bluetooth);
                    }
                }
            } else {
                let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                canvas.fill_rounded_rect(
                    r,
                    5.0,
                    if states[i] {
                        theme.accent
                    } else if hover || self.focus == i * 2 {
                        theme.bg_hover
                    } else {
                        theme.bg_widget
                    },
                );
                if detail {
                    self.icon(
                        canvas,
                        cache,
                        &active_theme,
                        icons[i],
                        UiRect::new(x + cell * 0.5 - 18.0, y + 14.0, 20.0, 20.0),
                    );
                    self.icon(
                        canvas,
                        cache,
                        &active_theme,
                        16,
                        UiRect::new(x + cell * 0.5 + 8.0, y + 16.0, 16.0, 16.0),
                    );
                } else {
                    self.icon(
                        canvas,
                        cache,
                        &active_theme,
                        icons[i],
                        UiRect::new(x + (cell - 20.0) * 0.5, y + 14.0, 20.0, 20.0),
                    );
                }
                if self.hit(r, input, i * 2) {
                    match (self.second, i) {
                        (false, 2) => self.send(Action::Hotspot),
                        (false, 3) => self.navigate(Page::Accessibility),
                        (false, 4) => {
                            self.snapshot.saver = !self.snapshot.saver;
                            self.send(Action::Saver(self.snapshot.saver));
                        }
                        (false, 5) => self.send(Action::Accessibility(4)),
                        (true, 0) => {
                            self.snapshot.night = !self.snapshot.night;
                            self.send(Action::Night(self.snapshot.night));
                        }
                        (true, 1) => {
                            self.snapshot.airplane = !self.snapshot.airplane;
                            self.send(Action::Airplane(self.snapshot.airplane));
                        }
                        (true, 2) => self.send(Action::Share),
                        (true, 3) => {
                            self.navigate(Page::Cast);
                            self.send(Action::Cast);
                        }
                        (true, 4) => self.navigate(Page::Project),
                        _ => {}
                    }
                }
            }
            canvas.draw_text_system_sans(
                text,
                labels[i],
                UiRect::new(x - 4.0, y + 52.0, cell + 8.0, 34.0),
                theme.text_primary,
                11.0,
                15.0,
                TextAlign::Center,
            );
        }
        let pager = UiRect::new(w - 22.0, 74.0, 18.0, 68.0);
        if pager.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(pager, 4.0, theme.bg_hover);
        }
        let cx = pager.x + pager.w * 0.5;
        if self.second {
            canvas.draw_text_system_sans(
                text,
                "▴",
                UiRect::new(pager.x, pager.y + 2.0, pager.w, 16.0),
                theme.text_secondary,
                10.0,
                14.0,
                TextAlign::Center,
            );
            canvas.fill_circle(cx, pager.y + 26.0, 2.5, theme.text_secondary);
            canvas.fill_circle(cx, pager.y + 38.0, 3.0, theme.accent);
        } else {
            canvas.fill_circle(cx, pager.y + 18.0, 3.0, theme.accent);
            canvas.fill_circle(cx, pager.y + 30.0, 2.5, theme.text_secondary);
            canvas.draw_text_system_sans(
                text,
                "▾",
                UiRect::new(pager.x, pager.y + 42.0, pager.w, 16.0),
                theme.text_secondary,
                10.0,
                14.0,
                TextAlign::Center,
            );
        }
        if self.hit(pager, input, 12) || input.scroll_delta_y != 0.0 {
            self.second = !self.second;
        }
        canvas.fill_rect(UiRect::new(0.0, 218.0, w, 1.0), theme.border);
        self.slider(canvas, text, cache, input, theme, bump, 0, 238.0);
        self.slider(canvas, text, cache, input, theme, bump, 1, 298.0);
        let sound = UiRect::new(w - 40.0, 298.0, 28.0, 32.0);
        if sound.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(sound, 4.0, theme.bg_hover);
        }
        self.icon(canvas, cache, theme, 16, sound.inset(6.0));
        if self.hit(sound, input, 16) {
            self.navigate(Page::Sound);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn slider(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        index: usize,
        y: f32,
    ) {
        let w = canvas.width() as f32;
        let value = if index == 0 {
            self.snapshot.brightness
        } else {
            self.snapshot.volume
        };
        let ir = UiRect::new(18.0, y + 5.0, 24.0, 24.0);
        if index == 1 && ir.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(ir, 4.0, theme.bg_hover);
        }
        if index == 1 && self.hit(ir, input, 15) {
            self.pending_slider[1] = None;
            self.snapshot.muted = !self.snapshot.muted;
            self.send(Action::Mute(self.snapshot.muted));
        }
        let mut val = value.unwrap_or(0) as f32;
        let slider = SliderWidget {
            rect: UiRect::new(54.0, y, w - 104.0, 32.0),
            min: 0.0,
            max: 100.0,
            step: 1.0,
            focused: self.focus == 13 + index,
            disabled: value.is_none(),
        };
        if slider
            .show(canvas, input, theme, &mut val, &mut self.dragging[index])
            .changed
        {
            let pct = val.round() as u8;
            if index == 0 {
                self.snapshot.brightness = Some(pct);
            } else {
                self.snapshot.volume = Some(pct);
                self.snapshot.muted = false;
            }
            self.pending_slider[index] = Some(pct);
            if index == 0 && self.queued_actions == 0 {
                self.pending_slider[0] = None;
                self.send(Action::Brightness(pct));
            } else if index == 1 && self.audio_queued == 0 {
                self.pending_slider[1] = None;
                self.send(Action::Volume(pct));
            }
        }
        let flush_slider = if index == 0 {
            (input.pointer_just_released
                || !self.dragging[0]
                || (self.focus == 13 && (input.key_left || input.key_right)))
                && self.queued_actions == 0
        } else {
            (input.pointer_just_released
                || (self.focus == 14 && (input.key_left || input.key_right)))
                && self.audio_queued == 0
        };
        if flush_slider && value.is_some() {
            if let Some(pct) = self.pending_slider[index].take() {
                self.send(if index == 0 {
                    Action::Brightness(pct)
                } else {
                    Action::Volume(pct)
                });
            }
        }
        let icon = if index == 0 { 11 } else { self.volume_icon() };
        self.icon(canvas, cache, theme, icon, ir.inset(1.0));
        if value.is_none() {
            Self::muted_label(
                canvas,
                text,
                theme,
                "No disponible",
                UiRect::new(60.0, y + 31.0, 220.0, 18.0),
                10.0,
            );
        } else {
            let label = CycleArena::alloc_fmt(bump, format_args!("{}%", val as u8));
            Self::muted_label(
                canvas,
                text,
                theme,
                label,
                UiRect::new(w - 49.0, y + 30.0, 45.0, 18.0),
                10.0,
            );
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn detail(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        cache: &mut IconCache,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        let w = canvas.width() as f32;
        let back = UiRect::new(12.0, 12.0, 30.0, 32.0);
        if back.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(back, 4.0, theme.bg_hover);
        }
        self.icon(canvas, cache, theme, 15, back.inset(6.0));
        if self.hit(back, input, 0) {
            self.navigate(Page::Home);
            return;
        }
        let title = match self.page {
            Page::Wifi => "Wi-Fi",
            Page::Bluetooth => "Bluetooth",
            Page::Accessibility => "Accesibilidad",
            Page::Cast => "Transmitir",
            Page::Project => "Proyectar",
            Page::Sound => "Salida de sonido",
            Page::Password => "Conectar a Wi-Fi",
            Page::Home => "",
        };
        Self::label(
            canvas,
            text,
            theme,
            title,
            UiRect::new(50.0, 12.0, w - 130.0, 32.0),
            14.0,
        );
        match self.page {
            Page::Cast => {
                Self::draw_shortcut_badge(canvas, text, theme, 134.0, 19.0, &["Super", "K"]);
                canvas.fill_rect(UiRect::new(0.0, 50.0, w * 0.56, 2.0), theme.accent);
                canvas.fill_rect(UiRect::new(w * 0.56, 51.0, w * 0.44, 1.0), theme.border);
            }
            Page::Project => {
                Self::draw_shortcut_badge(canvas, text, theme, 134.0, 19.0, &["Super", "P"]);
            }
            Page::Sound => {
                Self::draw_shortcut_badge(
                    canvas,
                    text,
                    theme,
                    182.0,
                    19.0,
                    &["Super", "CTRL", "V"],
                );
            }
            _ => {}
        }
        if matches!(self.page, Page::Wifi | Page::Bluetooth) {
            let enabled = if self.page == Page::Wifi {
                self.snapshot.wifi
            } else {
                self.snapshot.bluetooth
            };
            let toggle = UiRect::new(w - 58.0, 18.0, 42.0, 22.0);
            Self::draw_toggle_pill(canvas, theme, toggle, enabled);
            if self.hit(toggle, input, 1) {
                if self.page == Page::Wifi {
                    self.snapshot.wifi = !enabled;
                    self.send(Action::Wifi(!enabled));
                } else if self.snapshot.has_bluetooth {
                    self.snapshot.bluetooth = !enabled;
                    self.send(Action::Bluetooth(!enabled));
                } else {
                    self.snapshot.notice =
                        InlineStr::from_str_truncate("No hay adaptador Bluetooth en este equipo");
                }
            }
        }
        match self.page {
            Page::Wifi => {
                let active_idx = self.snapshot.networks[..self.snapshot.network_len]
                    .iter()
                    .position(|r| r.active);
                let mut list_y = 58.0;
                if let Some(idx) = active_idx {
                    let row = self.snapshot.networks[idx];
                    let card = UiRect::new(12.0, list_y, w - 24.0, 88.0);
                    canvas.fill_rounded_rect(card, 6.0, theme.bg_hover);
                    canvas.fill_rounded_rect(
                        UiRect::new(card.x + 2.0, card.y + 12.0, 3.0, 24.0),
                        1.5,
                        theme.accent,
                    );
                    self.icon(
                        canvas,
                        cache,
                        theme,
                        0,
                        UiRect::new(card.x + 14.0, card.y + 14.0, 20.0, 20.0),
                    );
                    Self::label(
                        canvas,
                        text,
                        theme,
                        row.label.as_str(),
                        UiRect::new(card.x + 44.0, card.y + 8.0, card.w - 60.0, 20.0),
                        12.0,
                    );
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        "Conectada, segura",
                        UiRect::new(card.x + 44.0, card.y + 28.0, card.w - 60.0, 18.0),
                        10.5,
                    );
                    let disc = UiRect::new(card.x + card.w - 134.0, card.y + 52.0, 120.0, 28.0);
                    canvas.fill_rounded_rect(
                        disc,
                        4.0,
                        if disc.contains(input.pointer_pos.0, input.pointer_pos.1) {
                            theme.bg_active
                        } else {
                            theme.bg_widget
                        },
                    );
                    canvas.stroke_rounded_rect(disc, 4.0, 1.0, theme.border);
                    canvas.draw_text_system_sans(
                        text,
                        "Desconectar",
                        disc,
                        theme.text_primary,
                        11.0,
                        16.0,
                        TextAlign::Center,
                    );
                    if self.hit(disc, input, 2) {
                        self.send(Action::Disconnect);
                    }
                    list_y += 96.0;
                }
                let others = self
                    .snapshot
                    .network_len
                    .saturating_sub(usize::from(active_idx.is_some()));
                let visible_count = if active_idx.is_some() { 4 } else { 5 };
                if input.scroll_delta_y != 0.0 {
                    self.offset = if input.scroll_delta_y > 0.0 {
                        (self.offset + 1).min(others.saturating_sub(visible_count))
                    } else {
                        self.offset.saturating_sub(1)
                    };
                }
                if self.snapshot.network_len == 0 {
                    Self::label(
                        canvas,
                        text,
                        theme,
                        if self.snapshot.wifi {
                            "No se encontraron redes Wi-Fi"
                        } else {
                            "Wi-Fi está desactivado"
                        },
                        UiRect::new(20.0, 120.0, w - 40.0, 28.0),
                        14.0,
                    );
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        if self.snapshot.wifi {
                            "Verifica que el adaptador inalámbrico esté conectado y pulsa actualizar."
                        } else {
                            "Activa Wi-Fi con el interruptor superior para buscar redes cercanas."
                        },
                        UiRect::new(20.0, 152.0, w - 40.0, 44.0),
                        11.5,
                    );
                } else {
                    let mut drawn = 0usize;
                    let mut skipped = 0usize;
                    let network_len = self.snapshot.network_len;
                    for idx in 0..network_len {
                        let row = self.snapshot.networks[idx];
                        if Some(idx) == active_idx {
                            continue;
                        }
                        if skipped < self.offset {
                            skipped += 1;
                            continue;
                        }
                        if drawn >= visible_count {
                            break;
                        }
                        let y = list_y + drawn as f32 * 50.0;
                        if self.button(
                            canvas,
                            text,
                            cache,
                            input,
                            theme,
                            UiRect::new(12.0, y, w - 24.0, 44.0),
                            row.label.as_str(),
                            0,
                            false,
                            3 + drawn,
                        ) {
                            if row.saved {
                                self.send(Action::ConnectSaved(row.id));
                            } else {
                                self.network = row.id;
                                self.navigate(Page::Password);
                            }
                        }
                        drawn += 1;
                    }
                }
            }
            Page::Bluetooth => {
                let len = self.snapshot.device_len;
                let visible_count = 5;
                if input.scroll_delta_y != 0.0 {
                    self.offset = if input.scroll_delta_y > 0.0 {
                        (self.offset + 1).min(len.saturating_sub(visible_count))
                    } else {
                        self.offset.saturating_sub(1)
                    };
                }
                if !self.snapshot.has_bluetooth {
                    Self::label(
                        canvas,
                        text,
                        theme,
                        "Bluetooth no disponible",
                        UiRect::new(20.0, 134.0, w - 40.0, 28.0),
                        14.0,
                    );
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        "No se detectó ningún adaptador Bluetooth activo en este equipo.",
                        UiRect::new(20.0, 166.0, w - 40.0, 52.0),
                        11.5,
                    );
                } else if !self.snapshot.bluetooth {
                    Self::label(
                        canvas,
                        text,
                        theme,
                        "Bluetooth está desactivado",
                        UiRect::new(20.0, 134.0, w - 40.0, 28.0),
                        14.0,
                    );
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        "Conéctate a dispositivos Bluetooth cercanos activando el Bluetooth con el botón de alternancia anterior.",
                        UiRect::new(20.0, 166.0, w - 40.0, 64.0),
                        11.5,
                    );
                } else if len == 0 {
                    Self::label(
                        canvas,
                        text,
                        theme,
                        "No se encontraron dispositivos",
                        UiRect::new(20.0, 134.0, w - 40.0, 28.0),
                        14.0,
                    );
                } else {
                    for visible in self.offset..len.min(self.offset + visible_count) {
                        let row = self.snapshot.devices[visible];
                        let y = 60.0 + (visible - self.offset) as f32 * 51.0;
                        let label = if row.active {
                            CycleArena::alloc_fmt(
                                bump,
                                format_args!("{} · Conectado", row.label.as_str()),
                            )
                        } else {
                            row.label.as_str()
                        };
                        if self.button(
                            canvas,
                            text,
                            cache,
                            input,
                            theme,
                            UiRect::new(12.0, y, w - 24.0, 46.0),
                            label,
                            1,
                            row.active,
                            2 + visible - self.offset,
                        ) {
                            self.send(Action::Device(row.id, row.active));
                        }
                    }
                }
            }
            Page::Sound => {
                Self::label(
                    canvas,
                    text,
                    theme,
                    "Dispositivo de salida",
                    UiRect::new(18.0, 52.0, w - 36.0, 24.0),
                    12.0,
                );
                let len = self.snapshot.sink_len;
                let visible_count = 2;
                if input.scroll_delta_y != 0.0 {
                    self.offset = if input.scroll_delta_y > 0.0 {
                        (self.offset + 1).min(len.saturating_sub(visible_count))
                    } else {
                        self.offset.saturating_sub(1)
                    };
                }
                if len == 0 {
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        "No hay dispositivos de sonido",
                        UiRect::new(20.0, 82.0, w - 40.0, 28.0),
                        12.0,
                    );
                } else {
                    for visible in self.offset..len.min(self.offset + visible_count) {
                        let row = self.snapshot.sinks[visible];
                        let y = 80.0 + (visible - self.offset) as f32 * 44.0;
                        if self.button(
                            canvas,
                            text,
                            cache,
                            input,
                            theme,
                            UiRect::new(12.0, y, w - 24.0, 40.0),
                            row.label.as_str(),
                            12,
                            row.active,
                            2 + visible - self.offset,
                        ) {
                            self.send(Action::Sink(row.id));
                        }
                    }
                }
                canvas.fill_rect(UiRect::new(0.0, 172.0, w, 1.0), theme.border);
                Self::label(
                    canvas,
                    text,
                    theme,
                    "Sonido espacial",
                    UiRect::new(18.0, 178.0, w - 36.0, 22.0),
                    12.0,
                );
                for (i, (label, target)) in [
                    ("Desactivado", false),
                    ("Sonido espacial (envolvente)", true),
                ]
                .iter()
                .enumerate()
                {
                    let r = UiRect::new(12.0, 204.0 + i as f32 * 38.0, w - 24.0, 34.0);
                    let active = self.snapshot.spatial == *target;
                    let hover = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if active || hover || self.focus == 19 + i {
                        canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                    }
                    if active {
                        canvas.fill_rounded_rect(
                            UiRect::new(r.x + 2.0, r.y + 8.0, 3.0, r.h - 16.0),
                            1.5,
                            theme.accent,
                        );
                    }
                    Self::label(
                        canvas,
                        text,
                        theme,
                        label,
                        UiRect::new(r.x + 14.0, r.y, r.w - 22.0, r.h),
                        11.5,
                    );
                    if self.hit(r, input, 19 + i) {
                        self.snapshot.spatial = *target;
                        self.send(Action::Spatial(*target));
                    }
                }
                canvas.fill_rect(UiRect::new(0.0, 286.0, w, 1.0), theme.border);
                Self::label(
                    canvas,
                    text,
                    theme,
                    "Mezclador de volumen",
                    UiRect::new(18.0, 294.0, w - 70.0, 24.0),
                    12.0,
                );
                let mixer_cfg = UiRect::new(w - 42.0, 292.0, 28.0, 28.0);
                if mixer_cfg.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    canvas.fill_rounded_rect(mixer_cfg, 4.0, theme.bg_hover);
                }
                self.icon(canvas, cache, theme, 14, mixer_cfg.inset(5.0));
                if self.hit(mixer_cfg, input, 21) {
                    self.send(Action::Effects);
                }
                self.slider(canvas, text, cache, input, theme, bump, 1, 326.0);
            }
            Page::Password => {
                Self::label(
                    canvas,
                    text,
                    theme,
                    self.network.as_str(),
                    UiRect::new(20.0, 72.0, w - 40.0, 40.0),
                    14.0,
                );
                let mut field = TextInputWidget::new(
                    UiRect::new(20.0, 132.0, w - 40.0, 38.0),
                    "Contraseña (vacía para red abierta)",
                );
                field.password_mode = true;
                field.focused = true;
                let submitted = field
                    .show(canvas, text, input, theme, bump, &mut self.password)
                    .submitted;
                if self.button(
                    canvas,
                    text,
                    cache,
                    input,
                    theme,
                    UiRect::new(20.0, 190.0, w - 40.0, 42.0),
                    "Conectar",
                    0,
                    false,
                    2,
                ) || submitted
                {
                    self.send(Action::Connect(self.network, self.password));
                    self.password = InlineStr::new();
                    self.navigate(Page::Wifi);
                }
            }
            Page::Accessibility => {
                for (i, (label, icon)) in [
                    ("Lupa", 18),
                    ("Filtros de color", 19),
                    ("Narrador", 20),
                    ("Audio mono", 12),
                    ("Subtítulos en vivo", 5),
                    ("Teclas especiales", 21),
                ]
                .iter()
                .enumerate()
                {
                    let r = UiRect::new(12.0, 58.0 + i as f32 * 48.0, w - 24.0, 42.0);
                    if r.contains(input.pointer_pos.0, input.pointer_pos.1) || self.focus == i + 2 {
                        canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                    }
                    self.icon(
                        canvas,
                        cache,
                        theme,
                        *icon,
                        UiRect::new(22.0, r.y + 12.0, 18.0, 18.0),
                    );
                    Self::label(
                        canvas,
                        text,
                        theme,
                        label,
                        UiRect::new(50.0, r.y, 146.0, r.h),
                        12.0,
                    );
                    let enabled = self.snapshot.access[i];
                    Self::muted_label(
                        canvas,
                        text,
                        theme,
                        if enabled { "Activado" } else { "Desactivado" },
                        UiRect::new(200.0, r.y + 2.0, 82.0, r.h),
                        10.5,
                    );
                    let toggle = UiRect::new(w - 58.0, r.y + 11.0, 40.0, 20.0);
                    Self::draw_toggle_pill(canvas, theme, toggle, enabled);
                    if self.hit(r, input, i + 2) {
                        self.snapshot.access[i] = !enabled;
                        self.send(Action::Accessibility(i));
                    }
                }
            }
            Page::Project => {
                for (i, label) in [
                    "Solo pantalla de PC",
                    "Duplicado",
                    "Ampliar",
                    "Solo segunda pantalla",
                ]
                .iter()
                .enumerate()
                {
                    if self.button(
                        canvas,
                        text,
                        cache,
                        input,
                        theme,
                        UiRect::new(12.0, 64.0 + i as f32 * 60.0, w - 24.0, 52.0),
                        label,
                        10,
                        self.snapshot.project_mode() == Some(i),
                        i + 2,
                    ) {
                        self.send(Action::Project(i));
                    }
                }
            }
            Page::Cast => {
                Self::label(
                    canvas,
                    text,
                    theme,
                    "Pantallas disponibles",
                    UiRect::new(20.0, 66.0, w - 40.0, 28.0),
                    13.0,
                );
                let hint = UiRect::new(20.0, 102.0, w - 40.0, 28.0);
                canvas.draw_text_system_sans(
                    text,
                    "¿No encuentras un dispositivo?",
                    hint,
                    theme.accent,
                    12.0,
                    18.0,
                    TextAlign::Left,
                );
                if self.hit(hint, input, 2)
                    || self.button(
                        canvas,
                        text,
                        cache,
                        input,
                        theme,
                        UiRect::new(20.0, 160.0, w - 40.0, 44.0),
                        "Buscar pantallas",
                        9,
                        false,
                        3,
                    )
                {
                    self.send(Action::Cast);
                }
            }
            Page::Home => {}
        }
    }
}

// Worker-only process helpers; timeout bounds disconnected services and missing hardware.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new("timeout")
        .args(["2", program])
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
fn run(program: &str, args: &[&str]) -> bool {
    output(program, args).is_some()
}
fn read_audio() -> (Option<u8>, bool) {
    if let Some(raw) = output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) {
        let volume = raw
            .split_whitespace()
            .find_map(|v| v.parse::<f32>().ok())
            .map(|v| (v * 100.0).round().clamp(0.0, 100.0) as u8);
        return (volume, raw.contains("MUTED"));
    }
    let volume = output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]).and_then(|raw| {
        raw.split_whitespace()
            .find_map(|v| v.strip_suffix('%')?.parse::<u8>().ok())
    });
    let muted =
        output("pactl", &["get-sink-mute", "@DEFAULT_SINK@"]).is_some_and(|v| v.contains("yes"));
    (volume, muted)
}
fn set_audio_mute(muted: bool) -> bool {
    let value = if muted { "1" } else { "0" };
    run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", value])
        || run("pactl", &["set-sink-mute", "@DEFAULT_SINK@", value])
}
fn set_audio_volume(pct: u8) -> bool {
    let value = format!("{pct}%");
    (run("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &value])
        || run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &value]))
        && set_audio_mute(false)
}
fn launch(program: &str, args: &[&str]) -> bool {
    let mut command = if program.starts_with("rx-") {
        core_ui::applet_command(program)
    } else {
        Command::new(program)
    };
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .is_ok()
}
fn bluetooth_available() -> bool {
    let has_hci = std::fs::read_dir("/sys/class/bluetooth")
        .ok()
        .is_some_and(|mut entries| entries.next().is_some());
    has_hci && output("pgrep", &["-x", "bluetoothd"]).is_some()
}
fn read_hw_backlight() -> Option<u8> {
    let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
    for entry in entries.flatten() {
        let cur = std::fs::read_to_string(entry.path().join("brightness"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        let max = std::fs::read_to_string(entry.path().join("max_brightness"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        if let (Some(cur), Some(max)) = (cur, max) {
            if let Some(pct) = (cur * 100).checked_div(max) {
                return Some(pct.min(100) as u8);
            }
        }
    }
    None
}
struct WorkerBackend {
    gamma: Option<WlrGammaState>,
    sw_brightness: u8,
    night_light: bool,
    color_filter: bool,
    zoomed: bool,
    sticky_keys: bool,
}
impl WorkerBackend {
    fn new() -> Self {
        Self {
            gamma: WlrGammaState::connect(),
            sw_brightness: 100,
            night_light: false,
            color_filter: false,
            zoomed: false,
            sticky_keys: false,
        }
    }
    fn apply_gamma(&mut self) -> bool {
        if self.gamma.is_none() {
            self.gamma = WlrGammaState::connect();
        }
        if self
            .gamma
            .as_mut()
            .is_some_and(|g| g.apply(self.sw_brightness, self.night_light, self.color_filter))
        {
            return true;
        }
        self.gamma = WlrGammaState::connect();
        self.gamma
            .as_mut()
            .is_some_and(|g| g.apply(self.sw_brightness, self.night_light, self.color_filter))
    }
}
fn refresh_brightness(backend: &WorkerBackend, s: &mut Snapshot) {
    s.has_hw_backlight = false;
    s.brightness = None;
    if let Some(hw) = read_hw_backlight() {
        s.has_hw_backlight = true;
        s.brightness = Some(hw);
    } else if backend.gamma.is_some() {
        s.has_hw_backlight = false;
        s.brightness = Some(backend.sw_brightness);
    }
}
fn read_snapshot(backend: &WorkerBackend, page: Page, previous: &Snapshot) -> Snapshot {
    let wired = output("nmcli", &["-t", "-f", "TYPE,STATE", "device"])
        .is_some_and(|raw| raw.lines().any(|l| l.starts_with("ethernet:connected")));
    let mut s = Snapshot {
        wifi: output("nmcli", &["radio", "wifi"]).is_some_and(|v| v.trim() == "enabled"),
        wired,
        has_bluetooth: bluetooth_available(),
        notice: InlineStr::new(),
        ..*previous
    };
    if matches!(page, Page::Home | Page::Wifi) {
        s.networks = [Row::default(); 16];
        s.network_len = 0;
    }
    if s.wifi && matches!(page, Page::Home | Page::Wifi) {
        let saved_conns =
            output("nmcli", &["-t", "-f", "NAME", "connection", "show"]).unwrap_or_default();
        if let Some(raw) = output(
            "nmcli",
            &[
                "-t",
                "--escape",
                "no",
                "-f",
                "IN-USE,SIGNAL,SSID",
                "device",
                "wifi",
                "list",
                "--rescan",
                "no",
            ],
        ) {
            for line in raw.lines() {
                let mut fields = line.splitn(3, ':');
                let active = fields.next() == Some("*");
                let _ = fields.next();
                let name = fields.next().unwrap_or("");
                if name.is_empty()
                    || s.networks[..s.network_len]
                        .iter()
                        .any(|r| r.id.as_str() == name)
                {
                    continue;
                }
                if s.network_len == 16 {
                    break;
                }
                let saved = saved_conns.lines().any(|c| c.trim() == name);
                s.networks[s.network_len] = Row {
                    id: InlineStr::from_str_truncate(name),
                    label: InlineStr::from_str_truncate(name),
                    active,
                    saved,
                };
                s.network_len += 1;
            }
        }
    }
    s.bluetooth = false;
    if page == Page::Bluetooth {
        s.devices = [Row::default(); 12];
        s.device_len = 0;
    }
    if s.has_bluetooth {
        s.bluetooth = output("bluetoothctl", &["show"]).is_some_and(|v| v.contains("Powered: yes"));
        if s.bluetooth && page == Page::Bluetooth {
            let connected = output("bluetoothctl", &["devices", "Connected"]).unwrap_or_default();
            if let Some(raw) = output("bluetoothctl", &["devices"]) {
                for line in raw.lines().take(12) {
                    let mut f = line.splitn(3, ' ');
                    let _ = f.next();
                    let id = f.next().unwrap_or("");
                    let name = f.next().unwrap_or(id);
                    let active = connected
                        .lines()
                        .any(|line| line.split_whitespace().nth(1) == Some(id));
                    s.devices[s.device_len] = Row {
                        id: InlineStr::from_str_truncate(id),
                        label: InlineStr::from_str_truncate(name),
                        active,
                        saved: false,
                    };
                    s.device_len += 1;
                }
            }
        }
    }
    s.airplane = output("nmcli", &["-t", "-f", "WIFI,WWAN", "radio", "all"])
        .is_some_and(|v| v.trim().split(':').all(|v| v == "disabled"))
        && !s.bluetooth;
    s.saver = output("powerprofilesctl", &["get"]).is_some_and(|v| v.trim() == "power-saver");
    if backend.gamma.is_some() {
        s.night = backend.night_light;
    } else {
        s.night = output(
            "qdbus6",
            &[
                "org.kde.KWin",
                "/org/kde/KWin/NightLight",
                "org.kde.KWin.NightLight.enabled",
            ],
        )
        .is_some_and(|v| v.trim() == "true");
    }
    let default = output("pactl", &["get-default-sink"]).unwrap_or_default();
    s.access[0] = backend.zoomed;
    s.access[1] = backend.color_filter;
    s.access[2] = output("pgrep", &["-x", "orca"]).is_some();
    s.access[3] = default.trim() == "arenade_mono";
    s.access[4] = output("pgrep", &["-x", "livecaptions"]).is_some();
    s.access[5] = backend.sticky_keys;
    s.spatial =
        default.trim() == "arenade_spatial" || output("pgrep", &["-x", "easyeffects"]).is_some();
    if page == Page::Sound {
        s.sinks = [Row::default(); 12];
        s.sink_len = 0;
        if let Some(raw) = output("pactl", &["list", "sinks"]) {
            for line in raw.lines() {
                let line = line.trim();
                if let Some(name) = line.strip_prefix("Name: ") {
                    if s.sink_len == 12 {
                        break;
                    }
                    s.sinks[s.sink_len] = Row {
                        id: InlineStr::from_str_truncate(name),
                        label: InlineStr::from_str_truncate(name),
                        active: name == default.trim(),
                        saved: false,
                    };
                    s.sink_len += 1;
                } else if let Some(label) = line.strip_prefix("Description: ") {
                    if s.sink_len > 0 {
                        s.sinks[s.sink_len - 1].label = InlineStr::from_str_truncate(label);
                    }
                }
            }
        }
    }
    refresh_brightness(backend, &mut s);
    s.battery = InlineStr::from_str_truncate("Sin batería");
    if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
        for entry in entries.flatten() {
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("capacity")) {
                s.battery = InlineStr::from_str_truncate(&format!("{}%", raw.trim()));
                break;
            }
        }
    }
    if page == Page::Project {
        s.outputs = [Output::default(); 4];
        s.output_len = 0;
        if let Some(heads) = list_wlr_outputs() {
            for head in heads.into_iter().take(4) {
                s.outputs[s.output_len] = Output {
                    name: head.name,
                    id: s.output_len as u32 + 1,
                    width: head.width,
                    enabled: head.enabled,
                    x: head.x,
                    y: head.y,
                };
                s.output_len += 1;
            }
        } else if let Some(raw) = output("kscreen-doctor", &["-o"]) {
            parse_outputs(&raw, &mut s);
        }
    }
    s
}
fn parse_outputs(raw: &str, s: &mut Snapshot) {
    let mut current = None;
    for line in raw.lines() {
        let mut clean = String::new();
        let mut escape = false;
        for ch in line.chars() {
            if escape {
                if ch.is_ascii_alphabetic() {
                    escape = false;
                }
                continue;
            }
            if ch == '\x1b' {
                escape = true;
                continue;
            }
            clean.push(ch);
        }
        let line = clean.trim();
        if let Some(header) = line.strip_prefix("Output:") {
            current = None;
            let mut parts = header.split_whitespace();
            let id = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let Some(name) = parts.next() else {
                continue;
            };
            let status: Vec<_> = parts.collect();
            if status.contains(&"disconnected") || s.output_len == 4 {
                continue;
            }
            let slot = Output {
                name: InlineStr::from_str_truncate(name),
                id,
                enabled: status.contains(&"enabled"),
                ..Output::default()
            };
            s.outputs[s.output_len] = slot;
            current = Some(s.output_len);
            s.output_len += 1;
        } else if let Some(i) = current {
            if line == "enabled" {
                s.outputs[i].enabled = true;
            }
            if line == "disabled" {
                s.outputs[i].enabled = false;
            }
            if let Some(geometry) = line.strip_prefix("Geometry:") {
                let mut parts = geometry.split_whitespace();
                if let Some((x, y)) = parts.next().and_then(|v| v.split_once(',')) {
                    s.outputs[i].x = x.parse().unwrap_or(0);
                    s.outputs[i].y = y.parse().unwrap_or(0);
                }
                if let Some((w, _)) = parts.next().and_then(|v| v.split_once('x')) {
                    s.outputs[i].width = w.parse().unwrap_or(0);
                }
            }
        }
    }
    // Built-in panel first; external-only desktops retain compositor order.
    if let Some(i) = s.outputs[..s.output_len]
        .iter()
        .position(|o| o.name.as_str().starts_with("eDP") || o.name.as_str().starts_with("LVDS"))
    {
        s.outputs.swap(0, i);
    }
}
impl Snapshot {
    fn project_mode(&self) -> Option<usize> {
        if self.output_len == 0 {
            return None;
        }
        if self.output_len == 1 || !self.outputs[1].enabled {
            return Some(0);
        }
        if !self.outputs[0].enabled {
            return Some(3);
        }
        Some(
            if (self.outputs[0].x, self.outputs[0].y) == (self.outputs[1].x, self.outputs[1].y) {
                1
            } else {
                2
            },
        )
    }
}
fn unload_pactl_sink(sink_name: &str) {
    if let Some(raw) = output("pactl", &["list", "short", "modules"]) {
        for line in raw.lines() {
            if line.contains(sink_name) {
                if let Some(id) = line.split_whitespace().next() {
                    let _ = run("pactl", &["unload-module", id]);
                }
            }
        }
    }
}
fn perform(action: Action, s: &Snapshot, backend: &mut WorkerBackend) -> Result<(), &'static str> {
    let ok = match action {
        Action::Refresh => true,
        Action::Scan(page) => {
            if page == Page::Bluetooth {
                if s.has_bluetooth {
                    run("bluetoothctl", &["--timeout", "2", "scan", "on"])
                } else {
                    return Err("No hay adaptador Bluetooth en este equipo");
                }
            } else {
                run("nmcli", &["device", "wifi", "rescan"])
            }
        }
        Action::Wifi(on) => run("nmcli", &["radio", "wifi", if on { "on" } else { "off" }]),
        Action::Bluetooth(on) => {
            if !s.has_bluetooth {
                return Err("No hay adaptador Bluetooth en este equipo");
            }
            run("bluetoothctl", &["power", if on { "on" } else { "off" }])
        }
        Action::Airplane(on) => {
            let wifi = run("nmcli", &["radio", "all", if on { "off" } else { "on" }]);
            if output("rfkill", &["-n", "-o", "ID"]).is_some_and(|v| !v.trim().is_empty()) {
                let _ = run("rfkill", &[if on { "block" } else { "unblock" }, "all"]);
            }
            let bt = if s.has_bluetooth {
                run("bluetoothctl", &["power", if on { "off" } else { "on" }])
            } else {
                true
            };
            wifi && bt
        }
        Action::Saver(on) => run(
            "powerprofilesctl",
            &["set", if on { "power-saver" } else { "balanced" }],
        ),
        Action::Night(on) => {
            if backend.gamma.is_some() {
                backend.night_light = on;
                if !backend.apply_gamma() {
                    return Err("El compositor no permite ajustar la luz nocturna");
                }
                true
            } else {
                run(
                    "kwriteconfig6",
                    &[
                        "--file",
                        "kwinrc",
                        "--group",
                        "NightColor",
                        "--key",
                        "Active",
                        if on { "true" } else { "false" },
                    ],
                ) && run("qdbus6", &["org.kde.KWin", "/KWin", "reconfigure"])
            }
        }
        Action::Volume(pct) => set_audio_volume(pct),
        Action::Mute(muted) => set_audio_mute(muted),
        Action::AudioRefresh => true,
        Action::Brightness(pct) => {
            if s.has_hw_backlight {
                run("brightnessctl", &["set", &format!("{}%", pct.max(1))])
            } else if backend.gamma.is_some() {
                backend.sw_brightness = pct.min(100);
                if !backend.apply_gamma() {
                    return Err("El compositor no permite ajustar el brillo por software");
                }
                true
            } else {
                return Err("Brillo no disponible en esta pantalla");
            }
        }
        Action::ConnectSaved(ssid) => run("nmcli", &["connection", "up", ssid.as_str()]),
        Action::Connect(ssid, password) => {
            use std::io::Write;
            let child = Command::new("timeout")
                .args([
                    "20",
                    "nmcli",
                    "--wait",
                    "15",
                    "--ask",
                    "device",
                    "wifi",
                    "connect",
                    ssid.as_str(),
                ])
                .env("LC_ALL", "C")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match child {
                Ok(mut child) => {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = writeln!(stdin, "{}", password.as_str());
                    }
                    child.wait().is_ok_and(|status| status.success())
                }
                Err(_) => false,
            }
        }
        Action::Disconnect => {
            let mut success = false;
            if let Some(raw) = output("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE", "device"]) {
                for line in raw.lines() {
                    let f: Vec<_> = line.split(':').collect();
                    if f.len() == 3 && f[1] == "wifi" && f[2] == "connected" {
                        success |= run("nmcli", &["device", "disconnect", f[0]]);
                    }
                }
            }
            success
        }
        Action::Device(id, connected) => run(
            "bluetoothctl",
            &[
                if connected { "disconnect" } else { "connect" },
                id.as_str(),
            ],
        ),
        Action::Sink(id) => run("pactl", &["set-default-sink", id.as_str()]),
        Action::Spatial(on) => {
            if !on {
                unload_pactl_sink("sink_name=arenade_spatial");
                let _ = run("pkill", &["-x", "easyeffects"]);
                true
            } else {
                unload_pactl_sink("sink_name=arenade_mono");
                if let Some(id) = output("pactl", &["get-default-sink"]) {
                    let master = id.trim();
                    if master != "arenade_spatial" {
                        run(
                            "pactl",
                            &[
                                "load-module",
                                "module-remap-sink",
                                &format!("master={master}"),
                                "sink_name=arenade_spatial",
                                "channels=2",
                                "channel_map=front-left,front-right",
                                "master_channel_map=front-left,front-right",
                                "remix=yes",
                            ],
                        ) && run("pactl", &["set-default-sink", "arenade_spatial"])
                    } else {
                        true
                    }
                } else {
                    false
                }
            }
        }
        Action::Project(mode) => {
            if list_wlr_outputs().is_some() {
                return apply_wlr_projection(mode);
            }
            if s.output_len < 2 {
                return Err("Conecta una segunda pantalla para proyectar");
            }
            let first = s.outputs[0].name.as_str();
            let second = s.outputs[1].name.as_str();
            let source = s.outputs[0].id;
            let width = s.outputs[0].width;
            if mode == 2 && width == 0 {
                return Err("Configura primero la resolución de la pantalla principal");
            }
            let args = match mode {
                0 => vec![
                    format!("output.{first}.enable"),
                    format!("output.{second}.disable"),
                    format!("output.{first}.position.0,0"),
                ],
                1 => vec![
                    format!("output.{first}.enable"),
                    format!("output.{second}.enable"),
                    format!("output.{first}.position.0,0"),
                    format!("output.{second}.position.0,0"),
                    format!("output.{second}.replicationSource.{source}"),
                ],
                2 => vec![
                    format!("output.{first}.enable"),
                    format!("output.{second}.enable"),
                    format!("output.{second}.replicationSource.0"),
                    format!("output.{first}.position.0,0"),
                    format!("output.{second}.position.{width},0"),
                ],
                _ => vec![
                    format!("output.{second}.enable"),
                    format!("output.{second}.replicationSource.0"),
                    format!("output.{second}.position.0,0"),
                    format!("output.{first}.disable"),
                ],
            };
            run(
                "kscreen-doctor",
                &args.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        }
        Action::Hotspot => launch("rx-net", &["--editor", "--tab", "hotspot"]),
        Action::Share => {
            if !launch("localsend", &[]) && !launch("kdeconnect-app", &[]) {
                return Err("Instala LocalSend o KDE Connect para compartir");
            }
            true
        }
        Action::Cast => {
            if !launch("gnome-network-displays", &[]) {
                return Err("Instala gnome-network-displays para usar Miracast");
            }
            true
        }
        Action::Accessibility(i) => match i {
            0 => {
                let next = !backend.zoomed;
                if list_wlr_outputs().is_some() {
                    set_wlr_primary_scale(next)?;
                    backend.zoomed = next;
                    true
                } else {
                    let ok = run(
                        "qdbus6",
                        &[
                            "org.kde.kglobalaccel",
                            "/component/kwin",
                            "org.kde.kglobalaccel.Component.invokeShortcut",
                            if next { "Zoom In" } else { "Actual Size" },
                        ],
                    );
                    if ok {
                        backend.zoomed = next;
                    }
                    ok
                }
            }
            1 => {
                let next = !backend.color_filter;
                if backend.gamma.is_some() {
                    backend.color_filter = next;
                    if !backend.apply_gamma() {
                        backend.color_filter = !next;
                        return Err("El compositor no permite filtros de color");
                    }
                    true
                } else {
                    launch("systemsettings", &["kcm_access"])
                }
            }
            2 => {
                if output("pgrep", &["-x", "orca"]).is_some() {
                    return if run("pkill", &["-x", "orca"]) {
                        Ok(())
                    } else {
                        Err("No se pudo desactivar el narrador")
                    };
                }
                if !launch("orca", &["--replace"]) {
                    return Err("Instala Orca para activar el narrador");
                }
                true
            }
            3 => {
                if output("pactl", &["get-default-sink"])
                    .is_some_and(|d| d.trim() == "arenade_mono")
                {
                    unload_pactl_sink("sink_name=arenade_mono");
                    return Ok(());
                }
                unload_pactl_sink("sink_name=arenade_spatial");
                if let Some(id) = output("pactl", &["get-default-sink"]) {
                    run(
                        "pactl",
                        &[
                            "load-module",
                            "module-remap-sink",
                            &format!("master={}", id.trim()),
                            "sink_name=arenade_mono",
                            "channels=2",
                            "channel_map=mono,mono",
                            "master_channel_map=front-left,front-right",
                        ],
                    ) && run("pactl", &["set-default-sink", "arenade_mono"])
                } else {
                    false
                }
            }
            4 => {
                if output("pgrep", &["-x", "livecaptions"]).is_some() {
                    return if run("pkill", &["-x", "livecaptions"]) {
                        Ok(())
                    } else {
                        Err("No se pudo cerrar Live Captions")
                    };
                }
                if !launch("livecaptions", &[]) {
                    return Err("Subtítulos en vivo: instala Live Captions");
                }
                true
            }
            _ => {
                backend.sticky_keys = !backend.sticky_keys;
                let val = if backend.sticky_keys { "true" } else { "false" };
                let _ = run(
                    "gsettings",
                    &[
                        "set",
                        "org.gnome.desktop.a11y.keyboard",
                        "stickykeys-enable",
                        val,
                    ],
                );
                let _ = run(
                    "kwriteconfig6",
                    &[
                        "--file",
                        "kaccessrc",
                        "--group",
                        "Keyboard",
                        "--key",
                        "StickyKeys",
                        val,
                    ],
                );
                true
            }
        },
        Action::Effects => {
            if !launch("easyeffects", &[]) && !launch("rx-audio", &["--popup"]) {
                launch("pavucontrol", &[])
            } else {
                true
            }
        }
        Action::Settings(page) => match page {
            Page::Wifi => launch("rx-net", &["--editor"]),
            Page::Bluetooth => {
                launch("blueman-manager", &[])
                    || launch("systemsettings", &["kcm_bluetooth"])
                    || launch("rx-settings", &[])
            }
            Page::Accessibility => {
                launch("rx-settings", &[]) || launch("systemsettings", &["kcm_access"])
            }
            Page::Sound => launch("rx-audio", &["--popup"]) || launch("pavucontrol", &[]),
            Page::Cast | Page::Project => launch("rx-display", &[]),
            _ => launch("rx-settings", &[]),
        },
    };
    if ok {
        Ok(())
    } else {
        Err("No se pudo aplicar; revisa el dispositivo o los permisos")
    }
}
fn worker(
    actions: mpsc::Receiver<WorkerRequest>,
    updates: mpsc::SyncSender<Snapshot>,
    waker: Arc<OnceLock<WakeHandle>>,
) {
    let mut backend = WorkerBackend::new();
    let mut current = Snapshot::default();
    let mut initialized = false;
    while let Ok(WorkerRequest { action, page }) = actions.recv() {
        if !initialized && !matches!(action, Action::Refresh) {
            current = read_snapshot(&backend, page, &current);
        }
        let result = perform(action, &current, &mut backend);
        // Launch-only actions do not change the controls and need no hardware rescan.
        if matches!(action, Action::Brightness(_)) {
            refresh_brightness(&backend, &mut current);
            initialized = true;
        } else if matches!(action, Action::Night(_)) && backend.gamma.is_some() {
            current.night = backend.night_light;
            initialized = true;
        } else if !matches!(action, Action::Settings(_) | Action::Effects | Action::Cast) {
            current = read_snapshot(&backend, page, &current);
            initialized = true;
        }
        current.notice = InlineStr::from_str_truncate(match result {
            Ok(()) => "",
            Err(msg) => msg,
        });
        if updates.send(current).is_err() {
            break;
        }
        if let Some(waker) = waker.get() {
            waker.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> QuickSettings {
        let mut ui = QuickSettings::new(false);
        ui.snapshot.wifi = true;
        ui.snapshot.has_bluetooth = true;
        ui.snapshot.brightness = Some(72);
        ui.snapshot.volume = Some(56);
        ui.snapshot.battery = InlineStr::from_str_truncate("95%");
        ui.snapshot.network_len = 3;
        for (i, name) in ["Red de ejemplo", "Invitados", "Oficina"]
            .iter()
            .enumerate()
        {
            ui.snapshot.networks[i] = Row {
                id: InlineStr::from_str_truncate(name),
                label: InlineStr::from_str_truncate(name),
                active: i == 0,
                saved: i == 0,
            };
        }
        ui.snapshot.sink_len = 2;
        ui.snapshot.sinks[0] = Row {
            id: InlineStr::from_str_truncate("speaker"),
            label: InlineStr::from_str_truncate("Altavoces (Realtek Audio)"),
            active: true,
            saved: false,
        };
        ui.snapshot.sinks[1] = Row {
            id: InlineStr::from_str_truncate("headphones"),
            label: InlineStr::from_str_truncate("Auriculares"),
            active: false,
            saved: false,
        };
        ui
    }
    #[test]
    fn all_quick_settings_pages_keep_arena_capacity_after_warmup() {
        let mut ui = sample();
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::with_font_family("Noto Sans");
        let mut cache = IconCache::new("Adwaita");
        let input = InputState::new();
        for theme in [Theme::lxqt_dark(), Theme::lxqt_light()] {
            for page in [
                Page::Home,
                Page::Wifi,
                Page::Bluetooth,
                Page::Accessibility,
                Page::Cast,
                Page::Project,
                Page::Sound,
                Page::Password,
            ] {
                ui.page = page;
                for _ in 0..3 {
                    arena.scope(|b| {
                        assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b))
                    });
                }
                let baseline = arena.allocated_bytes();
                for _ in 0..100 {
                    arena.scope(|b| {
                        assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b))
                    });
                }
                assert_eq!(arena.allocated_bytes(), baseline, "{page:?}");
                if let Some(dir) = std::env::var_os("ARENADE_QUICK_SETTINGS_PREVIEW") {
                    std::fs::create_dir_all(&dir).unwrap();
                    canvas
                        .pixmap()
                        .save_png(std::path::Path::new(&dir).join(format!(
                            "{page:?}-{}.png",
                            if theme.is_dark { "dark" } else { "light" }
                        )))
                        .unwrap();
                }
            }
        }
    }
    #[test]
    fn split_buttons_navigate_and_escape_clears_wifi_secret() {
        let mut ui = sample();
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::with_font_family("Noto Sans");
        let mut cache = IconCache::new("Adwaita");
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (108.0, 40.0);
        input.pointer_just_released = true;
        arena.scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        assert_eq!(ui.page, Page::Wifi);
        ui.page = Page::Password;
        ui.password = InlineStr::from_str_truncate("private");
        input = InputState::new();
        input.key_escape = true;
        arena.scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        assert_eq!(ui.page, Page::Home);
        assert!(ui.password.is_empty());
        assert!(!arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
    }
    #[test]
    fn kscreen_colored_outputs_use_logical_width_and_current_layout() {
        let raw="\x1b[32mOutput: 1 eDP-1\x1b[0m\n enabled\n connected\n Geometry: 0,0 1536x864\nOutput: 2 HDMI-A-1 enabled connected\n Geometry: 1536,0 1920x1080\nOutput: 3 DP-2 disabled disconnected\n";
        let mut snapshot = Snapshot::default();
        parse_outputs(raw, &mut snapshot);
        assert_eq!(snapshot.output_len, 2);
        assert_eq!(snapshot.outputs[0].width, 1536);
        assert_eq!(snapshot.project_mode(), Some(2));
        snapshot.outputs[1].x = 0;
        assert_eq!(snapshot.project_mode(), Some(1));
        snapshot.outputs[0].enabled = false;
        assert_eq!(snapshot.project_mode(), Some(3));
    }
    #[test]
    fn second_tile_page_and_slider_release_outside_are_bounded() {
        let mut ui = sample();
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let mut cache = IconCache::new("Adwaita");
        let theme = Theme::lxqt_light();
        let (tx, rx) = mpsc::sync_channel(8);
        ui.audio_tx = Some(tx);
        ui.second = true;
        let mut input = InputState::new();
        input.pointer_pos = (100.0, 310.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        arena.scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        assert!(matches!(rx.try_recv(), Ok(Action::Volume(_))));
        assert!(ui.pending_slider[1].is_none());
        input = InputState::new();
        input.pointer_pos = (0.0, 0.0);
        input.pointer_just_released = true;
        arena.scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        assert!(rx.try_recv().is_err());
        assert!(ui.pending_slider[1].is_none());
        // Slot 6 (bottom-right) on page 2 is empty and must not trigger anything.
        input = InputState::new();
        input.pointer_pos = (290.0, 140.0);
        input.pointer_just_released = true;
        arena.scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        assert!(rx.try_recv().is_err());
        input = InputState::new();
        for _ in 0..3 {
            arena
                .scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena
                .scope(|b| assert!(ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        if let Some(dir) = std::env::var_os("ARENADE_QUICK_SETTINGS_PREVIEW") {
            canvas
                .pixmap()
                .save_png(std::path::Path::new(&dir).join("Home-second-light.png"))
                .unwrap();
        }
    }
    #[test]
    fn audio_drag_coalesces_and_ignores_stale_updates() {
        let mut ui = sample();
        ui.snapshot.muted = true;
        assert_eq!(ui.volume_icon(), 22);
        let (tx, actions) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(8);
        ui.audio_tx = Some(tx);
        ui.audio_rx = Some(rx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let mut cache = IconCache::new("Adwaita");
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (100.0, 310.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        assert!(!ui.snapshot.muted);
        ui.tick(false);
        assert!(matches!(actions.try_recv(), Ok(Action::Volume(_))));
        input.pointer_just_pressed = false;
        input.pointer_pos = (200.0, 310.0);
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        let target = ui.snapshot.volume;
        ui.tick(false);
        assert!(actions.try_recv().is_err());
        updates
            .send(AudioUpdate {
                state: (Some(10), true),
                ok: true,
            })
            .unwrap();
        ui.tick(false);
        assert_eq!(ui.snapshot.volume, target);
        assert!(!ui.snapshot.muted);
        assert!(matches!(actions.try_recv(), Ok(Action::Volume(pct)) if Some(pct) == target));
        for (volume, muted, icon) in [
            (0, false, 24),
            (20, false, 25),
            (80, false, 12),
            (80, true, 22),
        ] {
            ui.snapshot.volume = Some(volume);
            ui.snapshot.muted = muted;
            assert_eq!(ui.volume_icon(), icon);
        }
    }
    #[test]
    fn unchanged_and_coalesced_responses_do_not_request_redraws() {
        let mut ui = sample();
        let (updates, rx) = mpsc::sync_channel(2);
        ui.rx = Some(rx);
        ui.queued_actions = 1;
        assert!(updates.send(ui.snapshot).is_ok());
        assert!(!ui.tick(false));
        assert_eq!(ui.queued_actions, 0);
        assert!(!ui.tick(false));

        let (audio, rx) = mpsc::sync_channel(2);
        ui.audio_rx = Some(rx);
        ui.audio_queued = 2;
        assert!(audio
            .send(AudioUpdate {
                state: (Some(10), true),
                ok: true
            })
            .is_ok());
        assert!(audio
            .send(AudioUpdate {
                state: (ui.snapshot.volume, ui.snapshot.muted),
                ok: true
            })
            .is_ok());
        assert!(!ui.tick(false));
        assert_eq!(ui.audio_queued, 0);
        assert!(audio
            .send(AudioUpdate {
                state: (Some(30), false),
                ok: true
            })
            .is_ok());
        assert!(ui.tick(false));
        assert!(!ui.tick(false));
    }

    #[test]
    fn page_refresh_survives_an_in_flight_operation_and_uses_latest_page() {
        let mut ui = sample();
        let (tx, requests) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(1);
        ui.tx = Some(tx);
        ui.rx = Some(rx);
        ui.send(Action::Refresh);
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Refresh,
                page: Page::Home
            })
        ));
        ui.navigate(Page::Sound);
        ui.navigate(Page::Project);
        assert!(requests.try_recv().is_err());
        assert!(updates.send(ui.snapshot).is_ok());
        assert!(!ui.tick(false));
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Refresh,
                page: Page::Project
            })
        ));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn older_brightness_reply_cannot_undo_a_newer_requested_value() {
        let mut ui = sample();
        let (tx, _requests) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(1);
        ui.tx = Some(tx);
        ui.rx = Some(rx);
        ui.send(Action::Brightness(30));
        ui.send(Action::Brightness(80));
        ui.snapshot.brightness = Some(80);
        let mut reply = ui.snapshot;
        reply.brightness = Some(30);
        assert!(updates.send(reply).is_ok());
        assert!(!ui.tick(false));
        assert_eq!(ui.snapshot.brightness, Some(80));
        reply.brightness = Some(75); // Backend may round the final requested level.
        assert!(updates.send(reply).is_ok());
        assert!(ui.tick(false));
        assert_eq!(ui.snapshot.brightness, Some(75));
        assert!(ui.brightness_target.is_none());
    }

    #[test]
    fn closed_settings_do_not_schedule_periodic_discovery() {
        let mut ui = sample();
        let (tx, requests) = mpsc::sync_channel(8);
        ui.tx = Some(tx);
        ui.last_refresh = Instant::now() - Duration::from_secs(6);
        assert!(!ui.tick(false));
        assert!(requests.try_recv().is_err());
        assert!(!ui.tick(true));
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Refresh,
                ..
            })
        ));
        assert!(!ui.tick(true));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn brightness_drag_sends_live_coalesces_and_flushes_on_leave() {
        let mut ui = sample();
        let (tx, requests) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(1);
        ui.tx = Some(tx);
        ui.rx = Some(rx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let mut cache = IconCache::new("Adwaita");
        let theme = Theme::lxqt_dark();

        // 1. Initial drag sends Action::Brightness immediately when queued_actions == 0.
        let mut input = InputState::new();
        input.pointer_pos = (100.0, 250.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Brightness(_),
                ..
            })
        ));
        assert_eq!(ui.queued_actions, 1);
        assert!(ui.pending_slider[0].is_none());

        // 2. Dragging while queued_actions > 0 stores pending_slider[0] and flushes in tick().
        input.pointer_just_pressed = false;
        input.pointer_pos = (200.0, 250.0);
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        let target = ui.snapshot.brightness;
        assert!(requests.try_recv().is_err());
        assert_eq!(ui.pending_slider[0], target);

        updates.send(ui.snapshot).unwrap();
        ui.tick(false);
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Brightness(pct),
                ..
            }) if Some(pct) == target
        ));
        assert!(ui.pending_slider[0].is_none());

        // 3. Pointer leave while dragging (pointer_pressed=false, pointer_just_released=false)
        //    must still flush a pending value once queued_actions drops to 0.
        input.pointer_pos = (150.0, 250.0);
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        let leave_target = ui.snapshot.brightness;
        assert_eq!(ui.pending_slider[0], leave_target);
        updates.send(ui.snapshot).unwrap();
        ui.tick(false);
        assert!(matches!(
            requests.try_recv(),
            Ok(WorkerRequest {
                action: Action::Brightness(pct),
                ..
            }) if Some(pct) == leave_target
        ));
        // Now simulate pointer Leave without pointer_just_released.
        input = InputState::new();
        input.pointer_pos = (f32::NAN, f32::NAN);
        arena.scope(|b| ui.draw(&mut canvas, &mut text, &mut cache, &input, &theme, b));
        assert!(!ui.dragging[0]);
    }

    #[test]
    fn fluent_assets_are_present_and_render() {
        let ui = sample();
        let mut canvas = SurfaceCanvas::new(24, 24).unwrap();
        let mut cache = IconCache::new("Adwaita");
        for path in &ui.icons {
            assert!(
                cache.draw_monochrome_icon(
                    &mut canvas,
                    path.as_str(),
                    UiRect::new(0.0, 0.0, 24.0, 24.0),
                    ColorRgba::rgb(255, 255, 255)
                ),
                "{}",
                path.as_str()
            );
        }
    }
}
