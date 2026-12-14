#![forbid(unsafe_code)]

//! `rx-audio`: PipeWire/PulseAudio volume tray applet (`ksni`) + Win10-style flyout (`core-ui`).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ColorRgba, IconCache, InputState, KeyboardInteractivity,
    Layer, LayerAppHandler, LayerSurfaceConfig, SliderWidget, SurfaceCanvas, TextAlign, TextEngine,
    Theme, UiRect,
};
use ksni::blocking::TrayMethods;

pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct AudioSinkSlot {
    id: InlineStr<64>,
    name: InlineStr<72>,
    volume_pct: u8,
    muted: bool,
    is_default: bool,
}

struct AudioState {
    sinks: FixedSlotArena<AudioSinkSlot, 12>,
    default_slot: Option<SlotId>,
}

impl AudioState {
    fn new() -> Self {
        Self {
            sinks: FixedSlotArena::new(),
            default_slot: None,
        }
    }

    fn set_default(&mut self, volume_pct: u8, muted: bool) {
        let clamped = volume_pct.min(150);
        if let Some(sid) = self.default_slot {
            if let Some(slot) = self.sinks.get_mut(sid) {
                slot.volume_pct = clamped;
                slot.muted = muted;
                return;
            }
        }
        self.default_slot = self.sinks.insert(AudioSinkSlot {
            id: InlineStr::from_str_truncate("@DEFAULT_AUDIO_SINK@"),
            name: InlineStr::from_str_truncate("Altavoces (Audio principal)"),
            volume_pct: clamped,
            muted,
            is_default: true,
        });
    }

    fn current(&self) -> (u8, bool) {
        self.default_slot
            .and_then(|sid| self.sinks.get(sid))
            .map(|s| (s.volume_pct, s.muted))
            .unwrap_or((50, false))
    }

    fn icon_name(&self) -> &'static str {
        let (vol, muted) = self.current();
        if muted || vol == 0 {
            "audio-volume-muted-symbolic"
        } else if vol < 35 {
            "audio-volume-low-symbolic"
        } else if vol < 70 {
            "audio-volume-medium-symbolic"
        } else {
            "audio-volume-high-symbolic"
        }
    }
}

fn parse_wpctl_volume(output: &str) -> Option<(u8, bool)> {
    let muted = output.contains("MUTED");
    for token in output.split_whitespace() {
        if let Ok(val) = token.parse::<f32>() {
            let pct = (val * 100.0).round().clamp(0.0, 150.0) as u8;
            return Some((pct, muted));
        }
    }
    None
}

fn parse_pactl_volume(output: &str) -> Option<u8> {
    for token in output.split_whitespace() {
        if let Some(num) = token.strip_suffix('%') {
            if let Ok(pct) = num.parse::<u16>() {
                return Some(pct.min(150) as u8);
            }
        }
    }
    None
}

/// Parses `wpctl status` Sinks section into `(id, description, is_default)`.
fn parse_wpctl_sinks(output: &str) -> Vec<(String, String, bool)> {
    let mut res = Vec::new();
    let mut in_audio = false;
    let mut in_sinks = false;

    for raw in output.lines() {
        let trimmed = raw.trim();
        if trimmed == "Audio" {
            in_audio = true;
            in_sinks = false;
            continue;
        }
        if in_audio && (trimmed == "Video" || trimmed == "Settings") {
            break;
        }
        if !in_audio {
            continue;
        }
        if trimmed.contains("Sinks:") {
            in_sinks = true;
            continue;
        }
        if in_sinks
            && (trimmed.contains("Sources:") || trimmed.contains("Streams:") || trimmed.is_empty())
        {
            in_sinks = false;
            continue;
        }
        if in_sinks {
            let cleaned = trimmed.trim_start_matches(['│', '├', '└', '─', ' ']);
            let is_default = cleaned.starts_with('*');
            let body = cleaned.trim_start_matches('*').trim();
            if let Some((id_part, rest)) = body.split_once('.') {
                let id = id_part.trim();
                if id.chars().all(|c| c.is_ascii_digit()) {
                    let name = rest.split('[').next().unwrap_or(rest).trim();
                    if !name.is_empty() {
                        res.push((id.to_string(), name.to_string(), is_default));
                    }
                }
            }
        }
    }
    res
}

/// Parses `pactl list sinks` into `(name_id, description, is_default)`.
fn parse_pactl_sinks(output: &str, default_name: &str) -> Vec<(String, String, bool)> {
    let mut res = Vec::new();
    let mut cur_id = String::new();
    let mut cur_desc = String::new();

    for raw in output.lines() {
        let line = raw.trim();
        if line.starts_with("Sink #") {
            if !cur_id.is_empty() {
                let is_def = cur_id == default_name;
                let desc = if cur_desc.is_empty() {
                    cur_id.clone()
                } else {
                    cur_desc.clone()
                };
                res.push((cur_id.clone(), desc, is_def));
            }
            cur_id.clear();
            cur_desc.clear();
        } else if let Some(n) = line.strip_prefix("Name:") {
            cur_id = n.trim().to_string();
        } else if let Some(d) = line.strip_prefix("Description:") {
            cur_desc = d.trim().to_string();
        }
    }
    if !cur_id.is_empty() {
        let is_def = cur_id == default_name;
        let desc = if cur_desc.is_empty() {
            cur_id.clone()
        } else {
            cur_desc
        };
        res.push((cur_id, desc, is_def));
    }
    res
}

fn query_wpctl_volume() -> Option<(u8, bool)> {
    let output = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_wpctl_volume(&String::from_utf8_lossy(&output.stdout))
}

fn query_tray_audio() -> Option<(u8, bool)> {
    query_wpctl_volume().or_else(|| {
        let volume = Command::new("pactl")
            .args(["get-sink-volume", "@DEFAULT_SINK@"])
            .output()
            .ok()?;
        let mute = Command::new("pactl")
            .args(["get-sink-mute", "@DEFAULT_SINK@"])
            .output()
            .ok()?;
        if !volume.status.success() || !mute.status.success() {
            return None;
        }
        let percent = parse_pactl_volume(&String::from_utf8_lossy(&volume.stdout))?;
        Some((
            percent,
            String::from_utf8_lossy(&mute.stdout).contains("yes"),
        ))
    })
}

fn query_audio(state: &mut AudioState) {
    state.sinks.clear();
    state.default_slot = None;

    if let Some((pct, muted)) = query_wpctl_volume() {
        if let Ok(st) = Command::new("wpctl").arg("status").output() {
            if st.status.success() {
                let st_txt = String::from_utf8_lossy(&st.stdout);
                for (id, name, is_def) in parse_wpctl_sinks(&st_txt) {
                    let sid = state.sinks.insert(AudioSinkSlot {
                        id: InlineStr::from_str_truncate(&id),
                        name: InlineStr::from_str_truncate(&name),
                        volume_pct: if is_def { pct } else { 50 },
                        muted: if is_def { muted } else { false },
                        is_default: is_def,
                    });
                    if is_def {
                        state.default_slot = sid;
                    }
                }
            }
        }
        if state.default_slot.is_none() {
            state.set_default(pct, muted);
        }
        return;
    }

    let vol = Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .output()
        .ok()
        .and_then(|o| parse_pactl_volume(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(50);
    let muted = Command::new("pactl")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("yes"))
        .unwrap_or(false);
    let default_name = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    if let Ok(list_out) = Command::new("pactl").args(["list", "sinks"]).output() {
        if list_out.status.success() {
            let txt = String::from_utf8_lossy(&list_out.stdout);
            for (id, name, is_def) in parse_pactl_sinks(&txt, &default_name) {
                let sid = state.sinks.insert(AudioSinkSlot {
                    id: InlineStr::from_str_truncate(&id),
                    name: InlineStr::from_str_truncate(&name),
                    volume_pct: if is_def { vol } else { 50 },
                    muted: if is_def { muted } else { false },
                    is_default: is_def,
                });
                if is_def {
                    state.default_slot = sid;
                }
            }
        }
    }
    if state.default_slot.is_none() {
        state.set_default(vol, muted);
    }
}

fn set_volume_pct(pct: u8) {
    let clamped = pct.min(100);
    if clamped > 0 {
        set_mute(false);
    }
    let wp_arg = format!("{:.2}", f32::from(clamped) / 100.0);
    let ok = Command::new("wpctl")
        .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &wp_arg])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let pa_arg = format!("{clamped}%");
        let _ = Command::new("pactl")
            .args(["set-sink-volume", "@DEFAULT_SINK@", &pa_arg])
            .status();
    }
}

fn adjust_volume(delta_pct: i8) {
    if delta_pct > 0 {
        set_mute(false);
    }
    let wp_arg = if delta_pct >= 0 {
        format!("{}%+", delta_pct)
    } else {
        format!("{}%-", delta_pct.unsigned_abs())
    };
    let ok = Command::new("wpctl")
        .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &wp_arg])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let pa_arg = if delta_pct >= 0 {
            format!("+{delta_pct}%")
        } else {
            format!("{delta_pct}%")
        };
        let _ = Command::new("pactl")
            .args(["set-sink-volume", "@DEFAULT_SINK@", &pa_arg])
            .status();
    }
}

fn set_default_sink(id: &str) {
    if id.chars().all(|c| c.is_ascii_digit()) {
        let _ = Command::new("wpctl").args(["set-default", id]).status();
    } else {
        let _ = Command::new("pactl")
            .args(["set-default-sink", id])
            .status();
    }
}

fn set_mute(muted: bool) {
    let val = if muted { "1" } else { "0" };
    let ok = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", val])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let _ = Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", val])
            .status();
    }
}

fn toggle_mute() {
    let ok = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let _ = Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", "toggle"])
            .status();
    }
}

fn popup_socket_path() -> Option<PathBuf> {
    let dir = core_ui::security::runtime_dir()?;
    Some(dir.join("rx-audio-popup.sock"))
}

fn try_toggle_existing_popup() -> bool {
    let Some(sock) = popup_socket_path() else {
        return false;
    };
    if let Ok(mut stream) = core_ui::security::connect_private_socket(&sock) {
        let _ = stream.write_all(b"close");
        return true;
    }
    false
}

fn spawn_singleton_listener() -> Arc<AtomicBool> {
    let close_flag = Arc::new(AtomicBool::new(false));
    let Some(sock) = popup_socket_path() else {
        return close_flag;
    };
    let _ = std::fs::remove_file(&sock);
    let Ok(listener) = core_ui::security::bind_private_socket(&sock) else {
        return close_flag;
    };
    let flag_clone = close_flag.clone();
    std::thread::spawn(move || {
        if let Some(mut s) = listener
            .incoming()
            .flatten()
            .find(core_ui::security::same_user)
        {
            let mut buf = [0u8; 16];
            let _ = s.read(&mut buf);
            flag_clone.store(true, Ordering::Relaxed);
        }
        let _ = std::fs::remove_file(&sock);
    });
    close_flag
}

struct AudioTray {
    state: AudioState,
    title: InlineStr<48>,
}

impl AudioTray {
    fn new() -> Self {
        Self {
            state: AudioState::new(),
            title: InlineStr::from_str_truncate("Audio: 50%"),
        }
    }

    fn refresh_title(&mut self, arena: &mut CycleArena) {
        let (vol, muted) = self.state.current();
        self.title = arena.scope(|bump| {
            if muted {
                InlineStr::from_str_truncate(CycleArena::alloc_fmt(
                    bump,
                    format_args!("Audio: Silenciado ({vol}%)"),
                ))
            } else {
                InlineStr::from_str_truncate(CycleArena::alloc_fmt(
                    bump,
                    format_args!("Audio: {vol}%"),
                ))
            }
        });
    }

    fn refresh_from_system(&mut self) {
        if let Some((vol, muted)) = query_tray_audio() {
            self.state.set_default(vol, muted);
            let mut arena = CycleArena::new();
            self.refresh_title(&mut arena);
        }
    }
}

impl ksni::Tray for AudioTray {
    fn id(&self) -> String {
        "rx-audio".into()
    }

    fn icon_name(&self) -> String {
        self.state.icon_name().into()
    }

    fn title(&self) -> String {
        self.title.as_str().into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let (_, muted) = self.state.current();
        vec![
            StandardItem {
                label: self.title.as_str().into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Subir +5%".into(),
                activate: Box::new(|tray: &mut AudioTray| {
                    adjust_volume(5);
                    tray.refresh_from_system();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Bajar -5%".into(),
                activate: Box::new(|tray: &mut AudioTray| {
                    adjust_volume(-5);
                    tray.refresh_from_system();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if muted { "Activar sonido" } else { "Silenciar" }.into(),
                activate: Box::new(|tray: &mut AudioTray| {
                    toggle_mute();
                    tray.refresh_from_system();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Abrir control".into(),
                activate: Box::new(|_| {
                    let _ = core_ui::applet_command("rx-audio")
                        .arg("--popup")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

struct AudioPopupApp {
    state: AudioState,
    live_system: bool,
    slider_dragging: bool,
    devices_expanded: bool,
    panel_height: f32,
    icons: IconCache,
    close_flag: Arc<AtomicBool>,
}

impl AudioPopupApp {
    fn new(live_system: bool, panel_height: f32, close_flag: Arc<AtomicBool>) -> Self {
        let mut state = AudioState::new();
        if live_system {
            query_audio(&mut state);
        } else {
            let _ = state.sinks.insert(AudioSinkSlot {
                id: InlineStr::from_str_truncate("1"),
                name: InlineStr::from_str_truncate("Line 1 (Virtual Audio Cable)"),
                volume_pct: 66,
                muted: false,
                is_default: false,
            });
            state.default_slot = state.sinks.insert(AudioSinkSlot {
                id: InlineStr::from_str_truncate("2"),
                name: InlineStr::from_str_truncate("Altavoces (High Definition Audio)"),
                volume_pct: 66,
                muted: false,
                is_default: true,
            });
        }
        let cfg = ArenaConfig::load_or_default();
        Self {
            state,
            live_system,
            slider_dragging: false,
            devices_expanded: true,
            panel_height,
            icons: IconCache::new(cfg.effective_panel_icon_theme()),
            close_flag,
        }
    }

    fn desired_height(&self) -> u32 {
        let sink_rows = self.state.sinks.len().clamp(1, 6) as u32;
        if self.devices_expanded {
            46 + sink_rows * 40 + 64
        } else {
            46 + 64
        }
    }
}

impl LayerAppHandler for AudioPopupApp {
    fn on_tick(&mut self) -> bool {
        if !self.live_system || self.slider_dragging {
            return false;
        }
        let Some((volume, muted)) = query_tray_audio() else {
            return false;
        };
        let next = (volume.min(150), muted);
        if next == self.state.current() {
            return false;
        }
        self.state.set_default(next.0, next.1);
        true
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.icons.set_theme(cfg.effective_panel_icon_theme());
        self.panel_height = cfg.panel_height as f32;
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape || input.focus_lost || self.close_flag.load(Ordering::Relaxed) {
            if let Some(path) = popup_socket_path() {
                let _ = std::fs::remove_file(path);
            }
            return false;
        }
        if input.key_up {
            if self.live_system {
                adjust_volume(5);
                query_audio(&mut self.state);
            } else {
                let (v, _) = self.state.current();
                self.state.set_default(v.saturating_add(5).min(100), false);
            }
        }
        if input.key_down {
            if self.live_system {
                adjust_volume(-5);
                query_audio(&mut self.state);
            } else {
                let (v, m) = self.state.current();
                self.state.set_default(v.saturating_sub(5), m);
            }
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let card_w = 360.0_f32.min(w);
        let card_h = (self.desired_height() as f32).min(h);
        // The transparent overlay catches outside clicks; the flyout itself touches the panel.
        let mut outer_rect = UiRect::new(
            (w - card_w).max(0.0),
            (h - card_h - self.panel_height).max(0.0),
            card_w,
            card_h,
        );
        if (input.pointer_just_pressed || input.secondary_just_released)
            && !outer_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            if let Some(path) = popup_socket_path() {
                let _ = std::fs::remove_file(path);
            }
            return false;
        }
        // Handle expansion before laying out this frame, rather than waiting for the next tick.
        let previous_header = UiRect::new(
            outer_rect.x + 12.0,
            outer_rect.y + 6.0,
            outer_rect.w - 24.0,
            36.0,
        );
        if input.pointer_just_released
            && previous_header.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.devices_expanded = !self.devices_expanded;
            let height = (self.desired_height() as f32).min(h);
            outer_rect.y = (h - height - self.panel_height).max(0.0);
            outer_rect.h = height;
        }
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        let root = outer_rect;
        let bg = theme.bg_window;
        let fg = theme.text_primary;
        canvas.draw_material_surface(root, bg, theme.border_radius);
        canvas.stroke_rect(root, 1.0, theme.border);
        let inner = UiRect::new(root.x + 12.0, root.y + 6.0, root.w - 24.0, root.h - 12.0);

        // 1. Header ("Seleccionar dispositivo de reproducción  ⌄")
        let (hdr_r, rest) = inner.split_top(36.0);
        let hdr_hov = hdr_r.contains(input.pointer_pos.0, input.pointer_pos.1);
        if hdr_hov {
            canvas.fill_rect(hdr_r, theme.bg_hover);
        }
        let hdr_text_r = UiRect::new(hdr_r.x, hdr_r.y, hdr_r.w - 20.0, hdr_r.h);
        canvas.draw_text_aligned(
            text,
            "Seleccionar dispositivo de reproducción",
            hdr_text_r,
            fg,
            14.0,
            theme.line_height,
            TextAlign::Left,
        );
        canvas.draw_text_aligned(
            text,
            if self.devices_expanded { "⌄" } else { "⌃" },
            hdr_text_r,
            theme.text_secondary,
            theme.font_size + 1.0,
            theme.line_height,
            TextAlign::Right,
        );

        let (_, cur) = rest.split_top(4.0);

        // 2. Output device list (Win10 style)
        if self.devices_expanded {
            let mut switch_id: Option<InlineStr<64>> = None;
            let list_limit = (root.y + root.h - 64.0 - cur.y).max(0.0);
            let mut used = 0.0_f32;

            for (sid, sink) in self.state.sinks.iter().take(6) {
                if used + 40.0 > list_limit {
                    break;
                }
                let row_r = UiRect::new(root.x + 1.0, cur.y + used, root.w - 2.0, 40.0);
                used += 40.0;
                let is_def = self.state.default_slot == Some(sid) || sink.is_default;
                let hovered = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);

                if is_def {
                    canvas.fill_rect(row_r, theme.accent);
                } else if hovered {
                    canvas.fill_rect(row_r, theme.bg_hover);
                }

                let fg = if is_def {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                };
                canvas.draw_text_aligned(
                    text,
                    sink.name.as_str(),
                    UiRect::new(row_r.x + 10.0, row_r.y, row_r.w - 20.0, row_r.h),
                    fg,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );

                if hovered && input.pointer_just_released && !is_def {
                    switch_id = Some(sink.id);
                }
            }

            if let Some(target_id) = switch_id {
                if self.live_system {
                    set_default_sink(target_id.as_str());
                    query_audio(&mut self.state);
                } else {
                    for (sid, s) in self.state.sinks.iter_mut() {
                        s.is_default = s.id == target_id;
                        if s.is_default {
                            self.state.default_slot = Some(sid);
                        }
                    }
                }
            }
        }

        // 3. Bottom Volume Bar: [Speaker Mute] [======Slider======] [ 66 ]
        let vol_r = UiRect::new(inner.x, root.y + root.h - 48.0, inner.w, 36.0);
        let mute_r = UiRect::new(vol_r.x, vol_r.y, 36.0, 36.0);
        let num_w = 44.0_f32;
        let slider_r = UiRect::new(
            mute_r.x + mute_r.w + 8.0,
            vol_r.y + 6.0,
            (vol_r.w - mute_r.w - num_w - 16.0).max(60.0),
            24.0,
        );
        let num_r = UiRect::new(vol_r.x + vol_r.w - num_w, vol_r.y, num_w, 36.0);

        let mute_hov = mute_r.contains(input.pointer_pos.0, input.pointer_pos.1);
        if mute_hov && input.pointer_just_released {
            let (vol, muted) = self.state.current();
            if self.live_system {
                toggle_mute();
                query_audio(&mut self.state);
            } else {
                self.state.set_default(vol, !muted);
            }
        }

        let (vol, muted) = self.state.current();
        let mut vol_f = vol.min(100) as f32;
        let slider_res = SliderWidget {
            rect: slider_r,
            min: 0.0,
            max: 100.0,
            step: 1.0,
            focused: true,
            disabled: false,
        }
        .show(canvas, input, theme, &mut vol_f, &mut self.slider_dragging);
        // Keep the shared slider interaction, with the thin Win10 track and vertical thumb.
        canvas.fill_rect(slider_r, bg);
        let track_x = slider_r.x + 7.0;
        let track_w = (slider_r.w - 14.0).max(1.0);
        let track_y = slider_r.y + slider_r.h * 0.5;
        let thumb_x = track_x + track_w * vol_f / 100.0;
        canvas.fill_rect(
            UiRect::new(track_x, track_y - 1.0, track_w, 2.0),
            theme.border,
        );
        canvas.fill_rect(
            UiRect::new(track_x, track_y - 1.0, thumb_x - track_x, 2.0),
            theme.accent,
        );
        canvas.fill_rounded_rect(
            UiRect::new(thumb_x - 4.0, track_y - 12.0, 8.0, 24.0),
            4.0,
            if self.slider_dragging {
                fg
            } else {
                theme.accent
            },
        );
        if slider_res.changed {
            let target = vol_f.round().clamp(0.0, 100.0) as u8;
            let next_muted = if target > 0 { false } else { muted };
            if self.live_system {
                set_volume_pct(target);
            }
            self.state.set_default(target, next_muted);
        }

        if mute_hov {
            canvas.fill_rounded_rect(mute_r, 5.0, theme.bg_hover);
        }
        let (final_vol, final_muted) = self.state.current();
        let icon_color = fg;
        if !self.icons.draw_icon(
            canvas,
            self.state.icon_name(),
            mute_r.inset(7.0),
            icon_color,
        ) {
            canvas.draw_text_aligned(
                text,
                if final_muted || final_vol == 0 {
                    "M"
                } else {
                    "V"
                },
                mute_r,
                icon_color,
                theme.font_size,
                theme.line_height,
                TextAlign::Center,
            );
        }

        let num_str = CycleArena::alloc_fmt(bump, format_args!("{}", final_vol.min(100)));
        canvas.draw_text_aligned(
            text,
            num_str,
            num_r,
            fg,
            theme.font_size + 6.0,
            theme.line_height + 4.0,
            TextAlign::Right,
        );

        true
    }
}

fn run_self_test() {
    assert_eq!(parse_wpctl_volume("Volume: 0.42"), Some((42, false)));
    assert_eq!(parse_wpctl_volume("Volume: 0.75 [MUTED]"), Some((75, true)));
    let flag = Arc::new(AtomicBool::new(false));
    let mut app = AudioPopupApp::new(false, 32.0, flag);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(360, 180).unwrap();
    let mut text = TextEngine::new();
    let mut input = InputState::new();
    let theme = Theme::lxqt_dark();

    input.key_up = true;
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    assert_eq!(app.state.current(), (71, false));
    println!("rx-audio self-test ok");
}

fn spawn_audio_watcher(dirty: Arc<AtomicBool>, wake_tx: mpsc::Sender<()>) {
    let _ = std::thread::Builder::new()
        .name("audio-watch".into())
        .spawn(move || loop {
            let mut child = match Command::new("pactl")
                .arg("subscribe")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };
            if let Some(stdout) = child.stdout.take() {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if line.contains("on sink") || line.contains("on server") {
                                dirty.store(true, Ordering::Release);
                                if wake_tx.send(()).is_err() {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            let _ = child.wait();
            std::thread::sleep(Duration::from_secs(5));
        });
}

pub struct AudioDaemon {
    tray_handle: Option<ksni::blocking::Handle<AudioTray>>,
    last_volume: Option<(u8, bool)>,
    dirty: Arc<AtomicBool>,
}

impl AudioDaemon {
    pub fn init(arena: &mut CycleArena) -> Self {
        Self::init_with_wake(arena, None)
    }

    pub fn init_with_wake(arena: &mut CycleArena, wake_tx: Option<mpsc::Sender<()>>) -> Self {
        let mut initial = AudioTray::new();
        let last_volume = query_tray_audio();
        if let Some((volume, muted)) = last_volume {
            initial.state.set_default(volume, muted);
        }
        initial.refresh_title(arena);

        let tray_handle = match initial.assume_sni_available(true).spawn() {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("rx-audio: failed to spawn SNI tray: {err}");
                None
            }
        };
        let dirty = Arc::new(AtomicBool::new(false));
        if let Some(tx) = wake_tx {
            spawn_audio_watcher(Arc::clone(&dirty), tx);
        }
        Self {
            tray_handle,
            last_volume,
            dirty,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn step(&mut self, arena: &mut CycleArena) {
        let Some(ref handle) = self.tray_handle else {
            return;
        };
        let Some((volume, muted)) = query_tray_audio() else {
            return;
        };
        let current = (volume.min(150), muted);
        if self.last_volume == Some(current) {
            return;
        }
        self.last_volume = Some(current);
        handle.update(|tray: &mut AudioTray| {
            tray.state.set_default(volume, muted);
            tray.refresh_title(arena);
        });
    }
}

pub fn run_main() {
    let args: Vec<String> = core_arena::applet_args().collect();
    if args.iter().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }
    if args.iter().any(|a| a == "--vol-up") {
        adjust_volume(5);
        return;
    }
    if args.iter().any(|a| a == "--vol-down") {
        adjust_volume(-5);
        return;
    }
    if args.iter().any(|a| a == "--toggle-mute") {
        toggle_mute();
        return;
    }

    if args.iter().any(|a| a == "--popup") {
        if try_toggle_existing_popup() {
            return;
        }
        let close_flag = spawn_singleton_listener();
        let arena_cfg = ArenaConfig::load_or_default();
        let app = AudioPopupApp::new(true, arena_cfg.panel_height as f32, close_flag);
        let cfg = LayerSurfaceConfig {
            namespace: "rx-audio",
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            width: 0,
            height: 0,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            margin: (0, 0, 0, 0),
            tick_interval: Duration::from_millis(400),
        };
        if let Err(err) = run_layer_app(cfg, app) {
            eprintln!("rx-audio: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let mut arena = CycleArena::new();
    let mut daemon = AudioDaemon::init(&mut arena);
    if daemon.tray_handle.is_none() {
        std::process::exit(1);
    }
    loop {
        std::thread::sleep(POLL_INTERVAL);
        daemon.step(&mut arena);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wpctl_and_pactl_outputs() {
        assert_eq!(parse_wpctl_volume("Volume: 0.00 [MUTED]"), Some((0, true)));
        assert_eq!(parse_wpctl_volume("Volume: 0.88"), Some((88, false)));
        assert_eq!(
            parse_pactl_volume("Volume: front-left: 42598 /  65% / -11.23 dB"),
            Some(65)
        );
        let wp_status = "Audio\n ├─ Sinks:\n │  * 47. Built-in Audio Analog Stereo [vol: 0.66]\n │    52. HDMI Audio [vol: 1.00]\n ├─ Sources:\n";
        let sinks = parse_wpctl_sinks(wp_status);
        assert_eq!(sinks.len(), 2);
        assert_eq!(
            sinks[0],
            ("47".into(), "Built-in Audio Analog Stereo".into(), true)
        );
        assert_eq!(sinks[1], ("52".into(), "HDMI Audio".into(), false));
    }

    #[test]
    fn flyout_controls_follow_the_panel_and_outside_click_dismisses() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut app = AudioPopupApp::new(false, 32.0, flag);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        // Click mute inside the flyout, immediately above the bottom panel.
        let mut input = InputState::new();
        input.pointer_pos = (944.0, 658.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(app.state.current().1);
        // Collapse the device list, then confirm the volume row stays anchored.
        input.pointer_pos = (950.0, 510.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.devices_expanded);
        input.pointer_pos = (944.0, 658.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.state.current().1);
        input.pointer_just_released = false;
        input.pointer_just_pressed = true;
        input.pointer_pos = (400.0, 300.0);
        assert!(!arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }

    #[test]
    fn icon_and_popup_render_headless() {
        let mut tray = AudioTray::new();
        tray.state.set_default(0, false);
        assert_eq!(tray.state.icon_name(), "audio-volume-muted-symbolic");
        tray.state.set_default(80, false);
        assert_eq!(tray.state.icon_name(), "audio-volume-high-symbolic");

        let flag = Arc::new(AtomicBool::new(false));
        let mut app = AudioPopupApp::new(false, 32.0, flag);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(360, 180).unwrap();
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
    fn volume_icon_levels_and_slider_unmute_dynamically() {
        let mut state = AudioState::new();
        state.set_default(0, false);
        assert_eq!(state.icon_name(), "audio-volume-muted-symbolic");
        state.set_default(50, true);
        assert_eq!(state.icon_name(), "audio-volume-muted-symbolic");
        state.set_default(15, false);
        assert_eq!(state.icon_name(), "audio-volume-low-symbolic");
        state.set_default(50, false);
        assert_eq!(state.icon_name(), "audio-volume-medium-symbolic");
        state.set_default(85, false);
        assert_eq!(state.icon_name(), "audio-volume-high-symbolic");

        let flag = Arc::new(AtomicBool::new(false));
        let mut app = AudioPopupApp::new(false, 32.0, flag);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, 720).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        app.state.set_default(66, true);
        assert_eq!(app.state.icon_name(), "audio-volume-muted-symbolic");

        let mut key_input = InputState::new();
        key_input.key_up = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &key_input, &theme, bump)));
        assert_eq!(app.state.current(), (71, false));
        assert_eq!(app.state.icon_name(), "audio-volume-high-symbolic");

        app.state.set_default(100, true);
        assert_eq!(app.state.icon_name(), "audio-volume-muted-symbolic");

        // Slider track spans [983.0, 1209.0] at y=658.0 for 1280x720 with panel_height=32.
        let mut drag = InputState::new();
        drag.pointer_pos = (983.0 + 226.0 * 0.15, 658.0);
        drag.pointer_just_pressed = true;
        drag.pointer_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &drag, &theme, bump)));
        assert_eq!(app.state.current(), (15, false));
        assert_eq!(app.state.icon_name(), "audio-volume-low-symbolic");

        drag.pointer_just_pressed = false;
        drag.pointer_pos = (983.0 + 226.0 * 0.50, 658.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &drag, &theme, bump)));
        assert_eq!(app.state.current(), (50, false));
        assert_eq!(app.state.icon_name(), "audio-volume-medium-symbolic");

        drag.pointer_pos = (983.0 + 226.0 * 0.85, 658.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &drag, &theme, bump)));
        assert_eq!(app.state.current(), (85, false));
        assert_eq!(app.state.icon_name(), "audio-volume-high-symbolic");

        drag.pointer_pos = (983.0, 658.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &drag, &theme, bump)));
        assert_eq!(app.state.current(), (0, false));
        assert_eq!(app.state.icon_name(), "audio-volume-muted-symbolic");
    }
}
