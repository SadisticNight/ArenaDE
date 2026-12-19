#![forbid(unsafe_code)]

//! `rx-power`: lightweight UPower + systemd-logind power daemon backed by `core-arena`.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ButtonVariant, ButtonWidget, ColorRgba, InputState,
    KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect,
};
use ksni::blocking::TrayMethods;
use zbus::blocking::{Connection, Proxy};

pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BatteryState {
    Unknown,
    Charging,
    Discharging,
    Empty,
    FullyCharged,
    PendingCharge,
    PendingDischarge,
}

impl BatteryState {
    fn from_upower(raw: u32) -> Self {
        match raw {
            1 => Self::Charging,
            2 => Self::Discharging,
            3 => Self::Empty,
            4 => Self::FullyCharged,
            5 => Self::PendingCharge,
            6 => Self::PendingDischarge,
            _ => Self::Unknown,
        }
    }

    fn is_discharging(self) -> bool {
        matches!(
            self,
            Self::Discharging | Self::PendingDischarge | Self::Empty
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Empty => "empty",
            Self::FullyCharged => "full",
            Self::PendingCharge => "pending-charge",
            Self::PendingDischarge => "pending-discharge",
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct PowerDeviceSlot {
    path: InlineStr<96>,
    percentage: f64,
    state: BatteryState,
    is_present: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TargetAction {
    Nothing,
    Lock,
    Suspend,
    Hibernate,
    PowerOff,
    ScreenOff,
    Dim,
}

impl TargetAction {
    fn from_str(raw: &str) -> Self {
        match raw.trim() {
            "lock" => Self::Lock,
            "suspend" => Self::Suspend,
            "hibernate" => Self::Hibernate,
            "poweroff" => Self::PowerOff,
            "screenoff" => Self::ScreenOff,
            "dim" => Self::Dim,
            _ => Self::Nothing,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PowerAction {
    None,
    WarnLowBattery {
        percentage: u8,
    },
    CriticalBattery {
        percentage: u8,
        action: TargetAction,
    },
    LidClosed {
        action: TargetAction,
    },
    IdleAction {
        action: TargetAction,
    },
}

struct PowerMonitor {
    devices: FixedSlotArena<PowerDeviceSlot, 8>,
    display_slot: Option<SlotId>,
    lid_closed: bool,
    external_monitor_connected: bool,
    warned_low: bool,
    acted_for_lid: bool,
    low_level: f64,
    critical_level: f64,
    critical_action: TargetAction,
    notify_low: bool,
    lid_ac_action: TargetAction,
    lid_bat_action: TargetAction,
    lid_ignore_external: bool,
    idle_ac_dim_mins: u32,
    idle_ac_off_mins: u32,
    idle_ac_lock_mins: u32,
    idle_ac_suspend_mins: u32,
    idle_bat_dim_mins: u32,
    idle_bat_off_mins: u32,
    idle_bat_lock_mins: u32,
    suspend_timeout_mins: u32,
    idle_ac_secs: u64,
    idle_discharging_secs: u64,
}

impl PowerMonitor {
    fn with_config(cfg: &ArenaConfig) -> Self {
        let mut m = Self {
            devices: FixedSlotArena::new(),
            display_slot: None,
            lid_closed: false,
            external_monitor_connected: false,
            warned_low: false,
            acted_for_lid: false,
            low_level: f64::from(cfg.power_low_level),
            critical_level: f64::from(cfg.power_critical_level),
            critical_action: TargetAction::from_str(cfg.power_critical_action.as_str()),
            notify_low: cfg.power_notify_low,
            lid_ac_action: TargetAction::from_str(cfg.power_lid_ac_action.as_str()),
            lid_bat_action: TargetAction::from_str(cfg.power_lid_bat_action.as_str()),
            lid_ignore_external: cfg.power_lid_ignore_external,
            idle_ac_dim_mins: cfg.power_idle_ac_dim_mins,
            idle_ac_off_mins: cfg.power_idle_ac_off_mins,
            idle_ac_lock_mins: cfg.power_idle_ac_lock_mins,
            idle_ac_suspend_mins: cfg.power_idle_ac_suspend_mins,
            idle_bat_dim_mins: cfg.power_idle_bat_dim_mins,
            idle_bat_off_mins: cfg.power_idle_bat_off_mins,
            idle_bat_lock_mins: cfg.power_idle_bat_lock_mins,
            suspend_timeout_mins: cfg.suspend_timeout_mins,
            idle_ac_secs: 0,
            idle_discharging_secs: 0,
        };
        m.apply_config(cfg);
        m
    }

    fn new() -> Self {
        Self::with_config(&ArenaConfig::load_or_default())
    }

    fn apply_config(&mut self, cfg: &ArenaConfig) {
        self.low_level = f64::from(cfg.power_low_level.clamp(5, 50));
        self.critical_level = f64::from(cfg.power_critical_level.clamp(2, 20));
        self.critical_action = TargetAction::from_str(cfg.power_critical_action.as_str());
        self.notify_low = cfg.power_notify_low;
        self.lid_ac_action = TargetAction::from_str(cfg.power_lid_ac_action.as_str());
        self.lid_bat_action = TargetAction::from_str(cfg.power_lid_bat_action.as_str());
        self.lid_ignore_external = cfg.power_lid_ignore_external;
        self.idle_ac_dim_mins = cfg.power_idle_ac_dim_mins;
        self.idle_ac_off_mins = cfg.power_idle_ac_off_mins;
        self.idle_ac_lock_mins = cfg.power_idle_ac_lock_mins;
        self.idle_ac_suspend_mins = cfg.power_idle_ac_suspend_mins;
        self.idle_bat_dim_mins = cfg.power_idle_bat_dim_mins;
        self.idle_bat_off_mins = cfg.power_idle_bat_off_mins;
        self.idle_bat_lock_mins = cfg.power_idle_bat_lock_mins;
        self.suspend_timeout_mins = cfg.suspend_timeout_mins;
    }

    fn update_display_device(
        &mut self,
        path: &str,
        percentage: f64,
        state: BatteryState,
        is_present: bool,
    ) {
        let clamped_pct = percentage.clamp(0.0, 100.0);
        if let Some(id) = self.display_slot {
            if let Some(slot) = self.devices.get_mut(id) {
                slot.path = InlineStr::from_str_truncate(path);
                slot.percentage = clamped_pct;
                slot.state = state;
                slot.is_present = is_present;
                return;
            }
        }
        self.display_slot = self.devices.insert(PowerDeviceSlot {
            path: InlineStr::from_str_truncate(path),
            percentage: clamped_pct,
            state,
            is_present,
        });
    }

    fn update_idle(&mut self, is_discharging: bool, session_idle: bool, elapsed_secs: u64) {
        if !session_idle {
            self.idle_discharging_secs = 0;
            self.idle_ac_secs = 0;
            return;
        }
        if is_discharging {
            self.idle_discharging_secs = self.idle_discharging_secs.saturating_add(elapsed_secs);
            self.idle_ac_secs = 0;
        } else {
            self.idle_discharging_secs = 0;
            self.idle_ac_secs = self.idle_ac_secs.saturating_add(elapsed_secs);
        }
    }

    fn evaluate_policy(&mut self) -> PowerAction {
        let Some(id) = self.display_slot else {
            return PowerAction::None;
        };
        let Some(dev) = self.devices.get(id).copied() else {
            return PowerAction::None;
        };
        if !dev.is_present {
            self.warned_low = false;
            self.acted_for_lid = false;
            return PowerAction::None;
        }

        if !dev.state.is_discharging() || dev.percentage > self.low_level + 5.0 {
            self.warned_low = false;
        }
        if !self.lid_closed {
            self.acted_for_lid = false;
        }

        if self.lid_closed
            && !(self.lid_ignore_external && self.external_monitor_connected)
            && !self.acted_for_lid
        {
            let lid_act = if dev.state.is_discharging() {
                self.lid_bat_action
            } else {
                self.lid_ac_action
            };
            if lid_act != TargetAction::Nothing {
                self.acted_for_lid = true;
                return PowerAction::LidClosed { action: lid_act };
            }
        }
        if dev.state.is_discharging()
            && dev.percentage <= self.critical_level
            && self.critical_action != TargetAction::Nothing
        {
            return PowerAction::CriticalBattery {
                percentage: dev.percentage.round() as u8,
                action: self.critical_action,
            };
        }
        if dev.state.is_discharging() {
            if self.suspend_timeout_mins > 0
                && self.idle_discharging_secs >= u64::from(self.suspend_timeout_mins) * 60
            {
                self.idle_discharging_secs = 0;
                return PowerAction::IdleAction {
                    action: TargetAction::Suspend,
                };
            }
        } else if self.idle_ac_suspend_mins > 0
            && self.idle_ac_secs >= u64::from(self.idle_ac_suspend_mins) * 60
        {
            self.idle_ac_secs = 0;
            return PowerAction::IdleAction {
                action: TargetAction::Suspend,
            };
        }
        if self.notify_low
            && dev.state.is_discharging()
            && dev.percentage <= self.low_level
            && !self.warned_low
        {
            self.warned_low = true;
            return PowerAction::WarnLowBattery {
                percentage: dev.percentage.round() as u8,
            };
        }
        PowerAction::None
    }

    fn format_status<'a>(&self, bump: &'a Bump) -> &'a str {
        match self.display_slot.and_then(|id| self.devices.get(id)) {
            Some(dev) if dev.is_present => CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "rx-power: {} {:.1}% ({}) lid_closed={}",
                    dev.path.as_str(),
                    dev.percentage,
                    dev.state.label(),
                    self.lid_closed
                ),
            ),
            _ => CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "rx-power: no battery present (lid_closed={})",
                    self.lid_closed
                ),
            ),
        }
    }
}

fn poll_upower(conn: &Connection, monitor: &mut PowerMonitor) -> zbus::Result<()> {
    let upower = Proxy::new(
        conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )?;
    let lid_closed: bool = upower.get_property("LidIsClosed").unwrap_or(false);
    monitor.lid_closed = lid_closed;

    let display_path = "/org/freedesktop/UPower/devices/DisplayDevice";
    let dev = Proxy::new(
        conn,
        "org.freedesktop.UPower",
        display_path,
        "org.freedesktop.UPower.Device",
    )?;
    let is_present: bool = dev.get_property("IsPresent").unwrap_or(false);
    let percentage: f64 = dev.get_property("Percentage").unwrap_or(100.0);
    let raw_state: u32 = dev.get_property("State").unwrap_or(0);
    monitor.update_display_device(
        display_path,
        percentage,
        BatteryState::from_upower(raw_state),
        is_present,
    );
    Ok(())
}

fn session_idle_hint(conn: &Connection) -> bool {
    let Ok(session) = Proxy::new(
        conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session",
    ) else {
        return false;
    };
    session.get_property::<bool>("IdleHint").unwrap_or(false)
}

fn logind_power_call(conn: &Connection, method: &str) -> zbus::Result<()> {
    let login = Proxy::new(
        conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    login.call::<_, _, ()>(method, &(true,))
}

fn execute_target_action(conn: &Connection, action: TargetAction) {
    match action {
        TargetAction::Nothing => {}
        TargetAction::Lock => {
            let _ = core_ui::config::spawn_screen_locker();
        }
        TargetAction::Suspend => {
            if let Err(err) = logind_power_call(conn, "Suspend") {
                eprintln!("rx-power: suspend failed: {err}");
            }
        }
        TargetAction::Hibernate => {
            if let Err(err) = logind_power_call(conn, "Hibernate") {
                eprintln!("rx-power: hibernate failed: {err}");
            }
        }
        TargetAction::PowerOff => {
            if let Err(err) = logind_power_call(conn, "PowerOff") {
                eprintln!("rx-power: poweroff failed: {err}");
            }
        }
        TargetAction::ScreenOff => {
            let _ = Command::new("kscreen-doctor")
                .args(["--dpms", "off"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        TargetAction::Dim => {
            let _ = Command::new("brightnessctl")
                .args(["set", "20%"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn is_arena_desktop(current: Option<&str>) -> bool {
    current.is_some_and(|value| {
        value
            .split(':')
            .any(|name| name.trim().eq_ignore_ascii_case("ArenaDE"))
    })
}

fn arena_session_active() -> bool {
    is_arena_desktop(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref())
}

fn notify_low_battery(bump: &Bump, percentage: u8) {
    if !arena_session_active() {
        return;
    }
    let Ok(session) = Connection::session() else {
        return;
    };
    let Ok(proxy) = Proxy::new(
        &session,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    ) else {
        return;
    };
    let body = CycleArena::alloc_fmt(
        bump,
        format_args!("Battery at {percentage}%. Connect a charger soon."),
    );
    let actions: [&str; 0] = [];
    let hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
        std::collections::HashMap::new();
    let _ = proxy.call::<_, _, u32>(
        "Notify",
        &(
            "rx-power",
            0u32,
            "battery-caution",
            "Low Battery",
            body,
            &actions[..],
            hints,
            5000i32,
        ),
    );
}

const ALERT_SCRIM: ColorRgba = ColorRgba::rgba(0x00, 0x00, 0x00, 96);

const fn with_alpha(c: ColorRgba, a: u8) -> ColorRgba {
    ColorRgba::rgba(c.r, c.g, c.b, a)
}

const LOW_BATTERY_TITLE: &str = "La batería se está agotando.";
const LOW_BATTERY_SUBTITLE: &str = "Se recomienda que conecte su PC.";
const LOW_BATTERY_CLOSE_LABEL: &str = "Cerrar";

fn low_battery_alert_geometry(canvas_w: f32, canvas_h: f32) -> (UiRect, UiRect) {
    let box_w = 680.0_f32.min((canvas_w - 32.0).max(280.0));
    let box_h = 162.0_f32.min((canvas_h - 32.0).max(140.0));
    let banner = UiRect::new(
        ((canvas_w - box_w) * 0.5).round(),
        ((canvas_h - box_h) * 0.5).round(),
        box_w,
        box_h,
    );
    let btn_w = 90.0;
    let btn_h = 32.0;
    let pad = 24.0;
    let close_btn = UiRect::new(
        banner.x + banner.w - pad - btn_w,
        banner.y + banner.h - pad - btn_h,
        btn_w,
        btn_h,
    );
    (banner, close_btn)
}

fn should_auto_close_for_battery(is_present: bool, state: BatteryState) -> bool {
    is_present && !state.is_discharging() && state != BatteryState::Unknown
}

struct LowBatteryAlertApp {
    auto_close_on_ac: bool,
    dismiss_requested: bool,
    upower_conn: Option<Connection>,
}

impl LowBatteryAlertApp {
    fn new(auto_close_on_ac: bool) -> Self {
        let upower_conn = if auto_close_on_ac {
            Connection::system().ok()
        } else {
            None
        };
        Self {
            auto_close_on_ac,
            dismiss_requested: false,
            upower_conn,
        }
    }
}

impl LayerAppHandler for LowBatteryAlertApp {
    fn on_tick(&mut self) -> bool {
        if !self.auto_close_on_ac {
            return false;
        }
        let Some(ref conn) = self.upower_conn else {
            return false;
        };
        let Ok(dev) = Proxy::new(
            conn,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        ) else {
            return false;
        };
        let Ok(is_present) = dev.get_property::<bool>("IsPresent") else {
            return false;
        };
        let Ok(raw_state) = dev.get_property::<u32>("State") else {
            return false;
        };
        if should_auto_close_for_battery(is_present, BatteryState::from_upower(raw_state)) {
            self.dismiss_requested = true;
            return true;
        }
        false
    }

    fn blur_region_rect(&self, width: u32, height: u32) -> Option<UiRect> {
        Some(low_battery_alert_geometry(width as f32, height as f32).0)
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        if self.dismiss_requested || input.key_escape || input.key_enter || input.key_space {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));

        let (banner, close_btn) = low_battery_alert_geometry(w, h);

        // Draw scrim only around the centered banner so the glass panel is not double-darkened.
        let right_x = banner.x + banner.w;
        let bottom_y = banner.y + banner.h;
        canvas.fill_rect(UiRect::new(0.0, 0.0, w, banner.y), ALERT_SCRIM);
        canvas.fill_rect(
            UiRect::new(0.0, bottom_y, w, (h - bottom_y).max(0.0)),
            ALERT_SCRIM,
        );
        canvas.fill_rect(UiRect::new(0.0, banner.y, banner.x, banner.h), ALERT_SCRIM);
        canvas.fill_rect(
            UiRect::new(right_x, banner.y, (w - right_x).max(0.0), banner.h),
            ALERT_SCRIM,
        );

        // Match windows and panel without an independent tint, alpha or gloss.
        RectWidget::bordered(banner, theme.bg_panel, theme.border).draw_surface(canvas, theme);

        let text_w = (banner.w - 48.0).max(1.0);
        let title_r = UiRect::new(banner.x + 24.0, banner.y + 22.0, text_w, 34.0);
        let title_size = if banner.w < 460.0 { 19.0 } else { 24.0 };
        canvas.draw_text_aligned(
            text,
            LOW_BATTERY_TITLE,
            title_r,
            theme.text_primary,
            title_size,
            30.0,
            TextAlign::Left,
        );

        let sub_r = UiRect::new(banner.x + 24.0, banner.y + 62.0, text_w, 44.0);
        if banner.w < 460.0 {
            canvas.draw_text_wrapped(
                text,
                LOW_BATTERY_SUBTITLE,
                sub_r,
                theme.text_secondary,
                14.5,
                20.0,
                TextAlign::Left,
                2,
            );
        } else {
            canvas.draw_text_aligned(
                text,
                LOW_BATTERY_SUBTITLE,
                UiRect::new(sub_r.x, sub_r.y, sub_r.w, 24.0),
                theme.text_secondary,
                14.5,
                20.0,
                TextAlign::Left,
            );
        }

        let hovered = input
            .valid_pointer_pos()
            .is_some_and(|(px, py)| close_btn.contains(px, py));
        let btn_fill = if hovered && input.pointer_pressed {
            with_alpha(theme.bg_active, 230)
        } else if hovered {
            with_alpha(theme.bg_hover, 215)
        } else {
            with_alpha(theme.bg_widget, 185)
        };
        let btn_border = if hovered {
            theme.border_focus
        } else {
            with_alpha(theme.text_primary, 210)
        };
        canvas.fill_rect(close_btn, btn_fill);
        canvas.stroke_rect(close_btn, 2.0, btn_border);
        canvas.draw_text_aligned_bold(
            text,
            LOW_BATTERY_CLOSE_LABEL,
            close_btn.inset(2.0),
            theme.text_primary,
            14.0,
            18.0,
            TextAlign::Center,
        );

        !(hovered && input.pointer_just_released)
    }
}

fn spawn_low_battery_alert() -> Option<Child> {
    if !arena_session_active() {
        return None;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_wayland {
        return None;
    }
    let mut cmd = if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe
            .parent()
            .map(|d| d.join("rx-power"))
            .filter(|p| p.is_file())
        {
            Command::new(sibling)
        } else if exe.file_name().and_then(|s| s.to_str()) == Some("arenade") {
            let mut c = Command::new(exe);
            c.arg("rx-power");
            c
        } else {
            Command::new("rx-power")
        }
    } else {
        Command::new("rx-power")
    };
    cmd.args(["--low-battery-alert", "--auto-close-on-ac"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

#[derive(Copy, Clone)]
struct PowerTray {
    percentage: f64,
    state: BatteryState,
    is_present: bool,
    lid_closed: bool,
    title_cache: InlineStr<48>,
}

impl PowerTray {
    fn new() -> Self {
        Self {
            percentage: 100.0,
            state: BatteryState::Unknown,
            is_present: false,
            lid_closed: false,
            title_cache: InlineStr::from_str_truncate("Battery: AC"),
        }
    }

    fn sync_from_monitor(&mut self, monitor: &PowerMonitor, arena: &mut CycleArena) {
        self.lid_closed = monitor.lid_closed;
        if let Some(dev) = monitor.display_slot.and_then(|id| monitor.devices.get(id)) {
            self.is_present = dev.is_present;
            self.percentage = dev.percentage;
            self.state = dev.state;
        } else {
            self.is_present = false;
        }
        let is_present = self.is_present;
        let pct = self.percentage.round() as u8;
        let st_label = self.state.label();
        self.title_cache = arena.scope(|bump| {
            if is_present {
                InlineStr::from_str_truncate(CycleArena::alloc_fmt(
                    bump,
                    format_args!("Battery: {pct}% ({st_label})"),
                ))
            } else {
                InlineStr::from_str_truncate("Battery: AC")
            }
        });
    }

    fn icon_name_str(&self) -> &'static str {
        if !self.is_present {
            return "ac-adapter-symbolic";
        }

        if self.state == BatteryState::FullyCharged
            || (self.state == BatteryState::Charging && self.percentage >= 100.0)
        {
            return "battery-full-charging-symbolic";
        }

        let level = match self.state {
            BatteryState::FullyCharged => 5,
            BatteryState::Empty => 0,
            _ => (self.percentage.clamp(0.0, 100.0) / 20.0).ceil() as usize,
        };
        let icons = if self.state == BatteryState::Charging {
            [
                "battery-000-charging-symbolic",
                "battery-020-charging-symbolic",
                "battery-040-charging-symbolic",
                "battery-060-charging-symbolic",
                "battery-080-charging-symbolic",
                "battery-100-charging-symbolic",
            ]
        } else {
            [
                "battery-000-symbolic",
                "battery-020-symbolic",
                "battery-040-symbolic",
                "battery-060-symbolic",
                "battery-080-symbolic",
                "battery-100-symbolic",
            ]
        };
        icons[level]
    }
}

#[test]
fn power_tray_icon_tracks_level_and_charging() {
    let mut tray = PowerTray {
        is_present: true,
        state: BatteryState::Discharging,
        percentage: 0.0,
        ..PowerTray::new()
    };
    for (percentage, icon) in [
        (0.0, "battery-000-symbolic"),
        (20.0, "battery-020-symbolic"),
        (21.0, "battery-040-symbolic"),
        (55.0, "battery-060-symbolic"),
        (75.0, "battery-080-symbolic"),
        (100.0, "battery-100-symbolic"),
    ] {
        tray.percentage = percentage;
        assert_eq!(tray.icon_name_str(), icon);
    }
    tray.percentage = 55.0;
    tray.state = BatteryState::Charging;
    assert_eq!(tray.icon_name_str(), "battery-060-charging-symbolic");
    tray.percentage = 96.0;
    assert_eq!(tray.icon_name_str(), "battery-100-charging-symbolic");
    tray.percentage = 99.9;
    assert_eq!(tray.icon_name_str(), "battery-100-charging-symbolic");
    tray.percentage = 100.0;
    assert_eq!(tray.icon_name_str(), "battery-full-charging-symbolic");
    tray.state = BatteryState::FullyCharged;
    assert_eq!(tray.icon_name_str(), "battery-full-charging-symbolic");
    tray.is_present = false;
    assert_eq!(tray.icon_name_str(), "ac-adapter-symbolic");
}

impl std::fmt::Debug for PowerTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowerTray")
            .field("title", &self.title_cache.as_str())
            .finish()
    }
}

impl ksni::Tray for PowerTray {
    fn id(&self) -> String {
        "rx-power".into()
    }

    fn icon_name(&self) -> String {
        self.icon_name_str().into()
    }

    fn title(&self) -> String {
        self.title_cache.as_str().into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: self.title_cache.as_str().into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Pantallas...".into(),
                activate: Box::new(|_| {
                    let _ = Command::new("rx-display")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Suspender".into(),
                activate: Box::new(|_| {
                    if let Ok(c) = Connection::system() {
                        let _ = logind_power_call(&c, "Suspend");
                    }
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

struct PowerPopupApp {
    monitor: PowerMonitor,
    status_line: InlineStr<64>,
    live_system: bool,
}

impl PowerPopupApp {
    fn new(live_system: bool) -> Self {
        let mut monitor = PowerMonitor::new();
        if live_system {
            if let Ok(conn) = Connection::system() {
                let _ = poll_upower(&conn, &mut monitor);
            }
        }
        Self {
            monitor,
            status_line: InlineStr::new(),
            live_system,
        }
    }

    fn spawn_display(&mut self) {
        let resolved = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("rx-display")))
            .filter(|p| p.is_file());
        let mut cmd = match resolved {
            Some(path) => Command::new(path),
            None => Command::new("rx-display"),
        };
        let _ = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

impl LayerAppHandler for PowerPopupApp {
    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.monitor.suspend_timeout_mins = cfg.suspend_timeout_mins;
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(14.0);
        let (title_r, rest) = inner.split_top(26.0);
        canvas.draw_text(
            text,
            "Energía y batería",
            title_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (_, rest) = rest.split_top(6.0);
        let (info_r, rest) = rest.split_top(30.0);
        let info_str = match self
            .monitor
            .display_slot
            .and_then(|id| self.monitor.devices.get(id))
        {
            Some(dev) if dev.is_present => CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "Batería: {}% ({})",
                    dev.percentage.round() as u8,
                    dev.state.label()
                ),
            ),
            _ => "Alimentación: Corriente alterna (AC)",
        };
        canvas.draw_text(
            text,
            info_str,
            info_r,
            theme.text_secondary,
            theme.font_size,
        );

        let (lid_r, rest) = rest.split_top(24.0);
        let lid_str = if self.status_line.is_empty() {
            let lid_lbl = if self.monitor.lid_closed {
                "cerrada"
            } else {
                "abierta"
            };
            if self.monitor.suspend_timeout_mins == 0 {
                CycleArena::alloc_fmt(bump, format_args!("Tapa: {lid_lbl} | Auto-susp: Off"))
            } else {
                CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "Tapa: {lid_lbl} | Auto-susp: {}m",
                        self.monitor.suspend_timeout_mins
                    ),
                )
            }
        } else {
            self.status_line.as_str()
        };
        canvas.draw_text(
            text,
            lid_str,
            lid_r,
            theme.text_secondary,
            theme.font_size - 1.5,
        );

        let (_, btn_row) = rest.split_top(16.0);
        let gap = 8.0;
        let btn_w = ((inner.w - gap * 2.0) / 3.0).max(70.0);
        let btn_h = 32.0;

        if (ButtonWidget {
            rect: UiRect::new(btn_row.x, btn_row.y, btn_w, btn_h),
            label: "Pantallas",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.spawn_display();
            return false;
        }
        if (ButtonWidget {
            rect: UiRect::new(btn_row.x + btn_w + gap, btn_row.y, btn_w, btn_h),
            label: "Suspender",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if self.live_system {
                if let Ok(conn) = Connection::system() {
                    if logind_power_call(&conn, "Suspend").is_err() {
                        self.status_line = InlineStr::from_str_truncate("Error al suspender");
                    } else {
                        return false;
                    }
                }
            } else {
                self.status_line = InlineStr::from_str_truncate("Suspensión simulada");
            }
        }
        !(ButtonWidget {
            rect: UiRect::new(btn_row.x + (btn_w + gap) * 2.0, btn_row.y, btn_w, btn_h),
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

fn audit_low_battery_alert_100_frames_zero_growth() {
    let mut alert = LowBatteryAlertApp::new(false);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| alert.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();

    for _ in 0..100 {
        assert!(arena.scope(|bump| alert.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    let mut arena = CycleArena::new();
    let mut monitor = PowerMonitor::with_config(&ArenaConfig::default());
    monitor.update_display_device(
        "/org/freedesktop/UPower/devices/DisplayDevice",
        14.0,
        BatteryState::Discharging,
        true,
    );
    assert_eq!(
        monitor.evaluate_policy(),
        PowerAction::WarnLowBattery { percentage: 14 }
    );
    let mut tray = PowerTray::new();
    tray.sync_from_monitor(&monitor, &mut arena);
    assert_eq!(tray.title_cache.as_str(), "Battery: 14% (discharging)");

    monitor.update_display_device(
        "/org/freedesktop/UPower/devices/DisplayDevice",
        4.0,
        BatteryState::Discharging,
        true,
    );
    assert_eq!(
        monitor.evaluate_policy(),
        PowerAction::CriticalBattery {
            percentage: 4,
            action: TargetAction::Suspend
        }
    );
    arena.scope(|bump| {
        let status = monitor.format_status(bump);
        assert!(status.contains("4.0%"));
    });

    let mut popup = PowerPopupApp::new(false);
    let mut canvas = SurfaceCanvas::new(340, 180).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();
    assert!(arena.scope(|bump| popup.frame(&mut canvas, &mut text, &input, &theme, bump)));

    audit_low_battery_alert_100_frames_zero_growth();
    println!("rx-power self-test ok");
}

pub struct PowerDaemon {
    monitor: PowerMonitor,
    tray_handle: Option<ksni::blocking::Handle<PowerTray>>,
    last_cfg_mtime: Option<std::time::SystemTime>,
    alert_child: Option<Child>,
    last_tray_key: Option<(bool, u8, BatteryState, bool, InlineStr<48>)>,
}

fn poll_and_dispatch(
    conn: &Connection,
    monitor: &mut PowerMonitor,
    arena: &mut CycleArena,
    print_status: bool,
    alert_child: &mut Option<Child>,
) {
    if let Some(child) = alert_child.as_mut() {
        if !matches!(child.try_wait(), Ok(None)) {
            *alert_child = None;
        }
    }
    if let Err(err) = poll_upower(conn, monitor) {
        eprintln!("rx-power: UPower poll warning: {err}");
        return;
    }
    let is_discharging = monitor
        .display_slot
        .and_then(|id| monitor.devices.get(id))
        .is_some_and(|d| d.is_present && d.state.is_discharging());
    let session_idle = session_idle_hint(conn);
    monitor.update_idle(is_discharging, session_idle, POLL_INTERVAL.as_secs());

    let action = monitor.evaluate_policy();
    arena.scope(|bump| {
        if print_status {
            println!("{}", monitor.format_status(bump));
        }
        match action {
            PowerAction::None => {}
            PowerAction::WarnLowBattery { percentage } => {
                eprintln!("rx-power: low battery warning ({percentage}%)");
                if print_status {
                    notify_low_battery(bump, percentage);
                } else if alert_child.is_none() {
                    if let Some(child) = spawn_low_battery_alert() {
                        *alert_child = Some(child);
                    } else {
                        notify_low_battery(bump, percentage);
                    }
                }
            }
            PowerAction::CriticalBattery { percentage, action } => {
                eprintln!("rx-power: critical battery ({percentage}%), executing {action:?}");
                execute_target_action(conn, action);
            }
            PowerAction::LidClosed { action } => {
                eprintln!("rx-power: lid closed, executing {action:?}");
                execute_target_action(conn, action);
            }
            PowerAction::IdleAction { action } => {
                eprintln!("rx-power: idle timeout, executing {action:?}");
                execute_target_action(conn, action);
            }
        }
    });
}

impl PowerDaemon {
    pub fn init(conn: &Connection, arena: &mut CycleArena) -> Self {
        let mut monitor = PowerMonitor::new();
        let _ = poll_upower(conn, &mut monitor);

        let mut initial_tray = PowerTray::new();
        initial_tray.sync_from_monitor(&monitor, arena);
        let last_tray_key = Some((
            initial_tray.is_present,
            initial_tray.percentage.round() as u8,
            initial_tray.state,
            initial_tray.lid_closed,
            initial_tray.title_cache,
        ));
        let tray_handle = match initial_tray.assume_sni_available(true).spawn() {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("rx-power: failed to spawn SNI tray: {err}");
                None
            }
        };
        Self {
            monitor,
            tray_handle,
            last_cfg_mtime: ArenaConfig::config_mtime(),
            alert_child: None,
            last_tray_key,
        }
    }

    pub fn step(&mut self, conn: &Connection, arena: &mut CycleArena) {
        let cur_mtime = ArenaConfig::config_mtime();
        if cur_mtime != self.last_cfg_mtime {
            self.last_cfg_mtime = cur_mtime;
            let cfg = ArenaConfig::load_or_default();
            self.monitor.apply_config(&cfg);
        }
        poll_and_dispatch(conn, &mut self.monitor, arena, false, &mut self.alert_child);
        if let Some(ref handle) = self.tray_handle {
            let mut snapshot = PowerTray::new();
            snapshot.sync_from_monitor(&self.monitor, arena);
            let key = (
                snapshot.is_present,
                snapshot.percentage.round() as u8,
                snapshot.state,
                snapshot.lid_closed,
                snapshot.title_cache,
            );
            if self.last_tray_key.as_ref() != Some(&key) {
                self.last_tray_key = Some(key);
                handle.update(|tray: &mut PowerTray| {
                    *tray = snapshot;
                });
            }
        }
    }
}

pub fn run_main() {
    let mut once = false;
    let mut popup = false;
    let mut low_battery_alert = false;
    let mut auto_close_on_ac = false;
    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--brightness-up" | "--brightness-down" => {
                let step = if arg == "--brightness-up" {
                    "+5%"
                } else {
                    "5%-"
                };
                match Command::new("brightnessctl")
                    .args(["--class=backlight", "--min-value=1", "set", step])
                    .status()
                {
                    Ok(status) if status.success() => {}
                    Ok(status) => eprintln!("rx-power: brightnessctl failed: {status}"),
                    Err(err) => eprintln!("rx-power: brightnessctl: {err}"),
                }
                return;
            }
            "--once" => once = true,
            "--popup" => popup = true,
            "--low-battery-alert" => low_battery_alert = true,
            "--auto-close-on-ac" => auto_close_on_ac = true,
            _ => {}
        }
    }

    if low_battery_alert {
        if !arena_session_active() {
            eprintln!("rx-power: el aviso nativo de batería sólo se muestra en una sesión ArenaDE");
            return;
        }
        let cfg = LayerSurfaceConfig {
            namespace: "rx-power-low-battery",
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            width: 1280,
            height: 720,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            margin: (0, 0, 0, 0),
            tick_interval: Duration::from_secs(1),
        };
        if let Err(err) = run_layer_app(cfg, LowBatteryAlertApp::new(auto_close_on_ac)) {
            eprintln!("rx-power: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    if popup {
        let arena_cfg = ArenaConfig::load_or_default();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-power",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width: 340,
            height: 180,
            exclusive_zone: 0,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (0, 8, arena_cfg.panel_height as i32 + 4, 0),
            tick_interval: std::time::Duration::from_millis(500),
        };
        if let Err(err) = run_layer_app(cfg, PowerPopupApp::new(true)) {
            eprintln!("rx-power: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let conn = match Connection::system() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-power: system D-Bus unavailable: {err}");
            std::process::exit(1);
        }
    };

    let mut arena = CycleArena::new();
    let mut monitor = PowerMonitor::new();
    let _ = poll_upower(&conn, &mut monitor);

    let mut initial_tray = PowerTray::new();
    initial_tray.sync_from_monitor(&monitor, &mut arena);
    let tray_handle = if !once {
        initial_tray.assume_sni_available(true).spawn().ok()
    } else {
        None
    };

    let mut last_cfg_mtime = ArenaConfig::config_mtime();
    let mut alert_child: Option<Child> = None;
    loop {
        let cur_mtime = ArenaConfig::config_mtime();
        if cur_mtime != last_cfg_mtime {
            last_cfg_mtime = cur_mtime;
            let cfg = ArenaConfig::load_or_default();
            monitor.apply_config(&cfg);
        }
        poll_and_dispatch(&conn, &mut monitor, &mut arena, once, &mut alert_child);
        if let Some(ref handle) = tray_handle {
            let mut snapshot = PowerTray::new();
            snapshot.sync_from_monitor(&monitor, &mut arena);
            handle.update(|tray: &mut PowerTray| {
                *tray = snapshot;
            });
        }

        if once {
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_trigger_warning_and_critical_suspend() {
        let cfg = ArenaConfig {
            power_low_level: 30,
            power_critical_level: 5,
            ..ArenaConfig::default()
        };
        let mut monitor = PowerMonitor::with_config(&cfg);
        monitor.update_display_device("/dev/bat0", 50.0, BatteryState::Discharging, true);
        assert_eq!(monitor.evaluate_policy(), PowerAction::None);

        monitor.update_display_device("/dev/bat0", 30.0, BatteryState::Discharging, true);
        assert_eq!(
            monitor.evaluate_policy(),
            PowerAction::WarnLowBattery { percentage: 30 }
        );
        // Second evaluation at 29% must not spam low-battery warnings.
        monitor.update_display_device("/dev/bat0", 29.0, BatteryState::Discharging, true);
        assert_eq!(monitor.evaluate_policy(), PowerAction::None);

        monitor.update_display_device("/dev/bat0", 5.0, BatteryState::Discharging, true);
        assert_eq!(
            monitor.evaluate_policy(),
            PowerAction::CriticalBattery {
                percentage: 5,
                action: TargetAction::Suspend
            }
        );
    }

    #[test]
    fn lid_closed_only_suspends_when_discharging() {
        let mut monitor = PowerMonitor::with_config(&ArenaConfig::default());
        monitor.lid_closed = true;
        monitor.update_display_device("/dev/bat0", 80.0, BatteryState::Charging, true);
        assert_eq!(monitor.evaluate_policy(), PowerAction::None);

        monitor.update_display_device("/dev/bat0", 80.0, BatteryState::Discharging, true);
        assert_eq!(
            monitor.evaluate_policy(),
            PowerAction::LidClosed {
                action: TargetAction::Suspend
            }
        );
        assert_eq!(monitor.evaluate_policy(), PowerAction::None);
    }

    #[test]
    fn active_session_resets_idle_counters_and_never_suspends() {
        let mut monitor = PowerMonitor::with_config(&ArenaConfig::default());
        monitor.update_display_device("/dev/bat0", 80.0, BatteryState::Discharging, true);

        for _ in 0..200 {
            monitor.update_idle(true, false, 10);
            assert_eq!(monitor.idle_discharging_secs, 0);
            assert_eq!(monitor.evaluate_policy(), PowerAction::None);
        }

        monitor.update_idle(true, true, 15 * 60);
        assert_eq!(
            monitor.evaluate_policy(),
            PowerAction::IdleAction {
                action: TargetAction::Suspend
            }
        );
    }

    #[test]
    fn low_battery_alert_zero_arena_growth_over_100_frames_after_warmup() {
        audit_low_battery_alert_100_frames_zero_growth();
    }

    #[test]
    fn native_battery_warning_is_exclusive_to_arena_sessions() {
        for desktop in [
            None,
            Some(""),
            Some("GNOME"),
            Some("KDE"),
            Some("labwc"),
            Some("NotArenaDE"),
            Some("ArenaDE-other"),
        ] {
            assert!(
                !is_arena_desktop(desktop),
                "unexpected Arena session: {desktop:?}"
            );
        }
        for desktop in [
            "ArenaDE",
            "arenade",
            "ArenaDE:labwc",
            "labwc:ArenaDE",
            " ArenaDE ",
        ] {
            assert!(is_arena_desktop(Some(desktop)));
        }
    }

    #[test]
    fn low_battery_alert_renders_win10_modal_and_handles_clicks() {
        let mut alert = LowBatteryAlertApp::new(false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut text = TextEngine::new();
        let dark = Theme::lxqt_dark();
        let light = Theme::lxqt_light();
        let mut cfg = ArenaConfig::default();
        cfg.wallpaper_png.clear();
        cfg.window_material.kind = core_ui::MaterialKind::Mica;
        cfg.window_material.opacity = 70;
        cfg.theme = dark;
        canvas.configure_material(&cfg);
        let mut reference = SurfaceCanvas::new(1280, 720).unwrap();
        reference.configure_material(&cfg);
        reference.clear_window(dark.bg_window);

        let (banner, close_btn) = low_battery_alert_geometry(1280.0, 720.0);
        assert_eq!(banner, UiRect::new(300.0, 279.0, 680.0, 162.0));
        assert_eq!(alert.blur_region_rect(1280, 720), Some(banner));

        // Click outside the close button keeps the alert open.
        let mut outside_click = InputState::new();
        outside_click.pointer_pos = (100.0, 100.0);
        outside_click.pointer_just_released = true;
        let cont =
            arena.scope(|bump| alert.frame(&mut canvas, &mut text, &outside_click, &dark, bump));
        assert!(cont);

        let w = canvas.width() as usize;
        let sample_x = banner.x as usize + 12;
        let sample_y = (banner.y + banner.h) as usize - 12;
        let sample_off = (sample_y * w + sample_x) * 4;
        let scrim_off = (4 * w + 4) * 4;

        let data_dark = canvas.pixmap().data();
        assert_eq!(
            &data_dark[scrim_off..scrim_off + 4],
            &[0, 0, 0, 96],
            "outer scrim must match ALERT_SCRIM"
        );
        let dark_px = [
            data_dark[sample_off],
            data_dark[sample_off + 1],
            data_dark[sample_off + 2],
            data_dark[sample_off + 3],
        ];
        assert_eq!(dark_px[3], 255);
        assert_eq!(
            &dark_px,
            &reference.pixmap().data()[sample_off..sample_off + 4],
            "banner must use the shared material unchanged"
        );

        // Light mode keeps the shared material and adapts its tint.
        cfg.theme = light;
        canvas.configure_material(&cfg);
        reference.configure_material(&cfg);
        reference.clear_window(light.bg_window);
        let cont_light =
            arena.scope(|bump| alert.frame(&mut canvas, &mut text, &outside_click, &light, bump));
        assert!(cont_light);
        let data_light = canvas.pixmap().data();
        let light_px = [
            data_light[sample_off],
            data_light[sample_off + 1],
            data_light[sample_off + 2],
            data_light[sample_off + 3],
        ];
        assert_eq!(light_px[3], 255);
        assert_eq!(
            &light_px,
            &reference.pixmap().data()[sample_off..sample_off + 4]
        );
        assert!(
            light_px[0] > dark_px[0],
            "light theme banner ({light_px:?}) should be brighter than dark theme ({dark_px:?})"
        );

        // Clicking inside the "Cerrar" button dismisses the alert.
        let mut inside_click = InputState::new();
        inside_click.pointer_pos = (close_btn.x + 10.0, close_btn.y + 10.0);
        inside_click.pointer_just_released = true;
        let cont2 =
            arena.scope(|bump| alert.frame(&mut canvas, &mut text, &inside_click, &dark, bump));
        assert!(!cont2);
    }

    #[test]
    fn low_battery_alert_closes_on_keyboard_keys() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        for set_key in [
            |i: &mut InputState| i.key_escape = true,
            |i: &mut InputState| i.key_enter = true,
            |i: &mut InputState| i.key_space = true,
        ] {
            let mut alert = LowBatteryAlertApp::new(false);
            let mut input = InputState::new();
            set_key(&mut input);
            let cont =
                arena.scope(|bump| alert.frame(&mut canvas, &mut text, &input, &theme, bump));
            assert!(!cont);
        }
    }

    #[test]
    fn low_battery_alert_auto_close_policy() {
        assert!(should_auto_close_for_battery(true, BatteryState::Charging));
        assert!(should_auto_close_for_battery(
            true,
            BatteryState::FullyCharged
        ));
        assert!(should_auto_close_for_battery(
            true,
            BatteryState::PendingCharge
        ));

        assert!(!should_auto_close_for_battery(
            true,
            BatteryState::Discharging
        ));
        assert!(!should_auto_close_for_battery(
            true,
            BatteryState::PendingDischarge
        ));
        assert!(!should_auto_close_for_battery(true, BatteryState::Empty));
        assert!(!should_auto_close_for_battery(true, BatteryState::Unknown));
        assert!(!should_auto_close_for_battery(
            false,
            BatteryState::Charging
        ));
    }
}
