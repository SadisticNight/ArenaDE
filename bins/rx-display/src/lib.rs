#![forbid(unsafe_code)]

//! `rx-display`: Wayland/X11 display configurator (`lxqt-config-monitor` 1:1 parity)
//! supporting resolution/refresh modes, rotation, HiDPI scale, multi-monitor position,
//! primary output, enable/disable, and saved profiles (`-l` / `--load`).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, CheckboxWidget, DropdownWidget, InputState, ListItem,
    ListWidget, RectWidget, SurfaceCanvas, TextEngine, TextInputWidget, Theme, UiRect,
    XdgAppHandler, XdgWindowConfig,
};

const WIN_W: u32 = 680;
const WIN_H: u32 = 460;
const MAX_MODES: usize = 16;

const ROTATION_LABELS: [&str; 4] = [
    "Normal (0°)",
    "Izquierda (90°)",
    "Invertida (180°)",
    "Derecha (270°)",
];
const ROTATION_KSCREEN: [&str; 4] = ["normal", "left", "inverted", "right"];
const SCALE_LABELS: [&str; 5] = [
    "100% (1.0)",
    "125% (1.25)",
    "150% (1.5)",
    "175% (1.75)",
    "200% (2.0)",
];
const SCALE_VALUES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

#[derive(Copy, Clone, Debug, PartialEq)]
struct DisplayOutputSlot {
    name: InlineStr<32>,
    mode: InlineStr<32>,
    available_modes: [InlineStr<24>; MAX_MODES],
    modes_len: usize,
    pos_x: i32,
    pos_y: i32,
    scale: f32,
    rotation: u8,
    primary: bool,
    enabled: bool,
    connected: bool,
}

impl Default for DisplayOutputSlot {
    fn default() -> Self {
        Self {
            name: InlineStr::new(),
            mode: InlineStr::from_str_truncate("auto"),
            available_modes: [InlineStr::new(); MAX_MODES],
            modes_len: 0,
            pos_x: 0,
            pos_y: 0,
            scale: 1.0,
            rotation: 0,
            primary: false,
            enabled: false,
            connected: false,
        }
    }
}

impl DisplayOutputSlot {
    fn push_mode(&mut self, mode: &str) {
        if self.modes_len >= MAX_MODES || mode.is_empty() {
            return;
        }
        if !self.available_modes[..self.modes_len]
            .iter()
            .any(|m| m.as_str() == mode)
        {
            self.available_modes[self.modes_len] = InlineStr::from_str_truncate(mode);
            self.modes_len += 1;
        }
    }

    fn mode_dimensions(&self) -> (i32, i32) {
        let res = self.mode.as_str().split('@').next().unwrap_or("1920x1080");
        if let Some((w_s, h_s)) = res.split_once('x') {
            if let (Ok(w), Ok(h)) = (w_s.parse::<i32>(), h_s.parse::<i32>()) {
                return (w.max(320), h.max(200));
            }
        }
        (1920, 1080)
    }
}

fn strip_ansi_into_inline<const N: usize>(raw: &str) -> InlineStr<N> {
    let mut out = InlineStr::new();
    let mut in_escape = false;
    for ch in raw.chars() {
        if in_escape {
            if ch.is_ascii_alphabetic() || ch == '~' {
                in_escape = false;
            }
            continue;
        }
        if ch == '\x1b' {
            in_escape = true;
            continue;
        }
        if !ch.is_control() || ch == ' ' || ch == '\t' {
            let _ = out.push_char(ch);
        }
    }
    out
}

fn extract_mode_token(tok: &str) -> Option<&str> {
    let trimmed = tok
        .rsplit(':')
        .next()
        .unwrap_or(tok)
        .trim_end_matches(['*', '!', '+', ',']);
    let has_x = trimmed.contains('x');
    let has_digits = trimmed.bytes().any(|b| b.is_ascii_digit());
    if has_x && has_digits {
        Some(trimmed)
    } else {
        None
    }
}

fn parse_kscreen_outputs(raw: &str, out: &mut FixedSlotArena<DisplayOutputSlot, 8>) {
    out.clear();
    let mut current: Option<DisplayOutputSlot> = None;

    for line in raw.lines() {
        let clean = strip_ansi_into_inline::<512>(line);
        let s = clean.as_str().trim();
        if s.is_empty() {
            continue;
        }
        if let Some(rest) = s.strip_prefix("Output:") {
            if let Some(prev) = current.take() {
                if prev.connected {
                    let _ = out.insert(prev);
                }
            }
            let mut parts = rest.split_whitespace();
            let _id = parts.next();
            let Some(name) = parts.next() else {
                continue;
            };
            let mut slot = DisplayOutputSlot {
                name: InlineStr::from_str_truncate(name),
                connected: true,
                ..DisplayOutputSlot::default()
            };
            for tok in parts {
                match tok {
                    "enabled" => slot.enabled = true,
                    "disabled" => slot.enabled = false,
                    "connected" => slot.connected = true,
                    "disconnected" => slot.connected = false,
                    "primary" => slot.primary = true,
                    _ => {
                        if (tok.contains('*') || tok.contains('@')) && slot.mode.as_str() == "auto"
                        {
                            if let Some(m) = extract_mode_token(tok) {
                                slot.mode = InlineStr::from_str_truncate(m);
                                slot.push_mode(m);
                            }
                        }
                    }
                }
            }
            current = Some(slot);
            continue;
        }

        if let Some(ref mut slot) = current {
            match s {
                "enabled" => slot.enabled = true,
                "disabled" => slot.enabled = false,
                "connected" => slot.connected = true,
                "disconnected" => slot.connected = false,
                "primary" | "priority 1" => slot.primary = true,
                _ => {
                    if let Some(modes_rest) = s.strip_prefix("Modes:") {
                        for tok in modes_rest.split_whitespace() {
                            if let Some(m) = extract_mode_token(tok) {
                                slot.push_mode(m);
                                if tok.contains('*') {
                                    slot.mode = InlineStr::from_str_truncate(m);
                                }
                            }
                        }
                    } else if s.contains('@') && !s.starts_with("Geometry:") {
                        for tok in s.split_whitespace() {
                            if let Some(m) = extract_mode_token(tok) {
                                slot.push_mode(m);
                                if tok.contains('*') {
                                    slot.mode = InlineStr::from_str_truncate(m);
                                }
                            }
                        }
                    } else if let Some(geom) = s.strip_prefix("Geometry:") {
                        let mut gp = geom.split_whitespace();
                        if let Some(xy) = gp.next() {
                            if let Some((xs, ys)) = xy.split_once(',') {
                                slot.pos_x = xs.parse().unwrap_or(slot.pos_x);
                                slot.pos_y = ys.parse().unwrap_or(slot.pos_y);
                            }
                        }
                        if slot.mode.as_str() == "auto" {
                            if let Some(dim) = gp.next() {
                                if let Some(m) = extract_mode_token(dim) {
                                    slot.mode = InlineStr::from_str_truncate(m);
                                    slot.push_mode(m);
                                }
                            }
                        }
                    } else if let Some(sc) = s.strip_prefix("Scale:") {
                        if let Ok(v) = sc.trim().parse::<f32>() {
                            slot.scale = v.clamp(0.5, 3.0);
                        }
                    } else if let Some(rot) = s.strip_prefix("Rotation:") {
                        let r = rot.trim().to_ascii_lowercase();
                        slot.rotation = if r.contains("left") || r == "2" {
                            1
                        } else if r.contains("invert") || r == "4" {
                            2
                        } else if r.contains("right") || r == "8" {
                            3
                        } else {
                            0
                        };
                    }
                }
            }
        }
    }

    if let Some(last) = current.take() {
        if last.connected {
            let _ = out.insert(last);
        }
    }
}

fn parse_xrandr_outputs(raw: &str, out: &mut FixedSlotArena<DisplayOutputSlot, 8>) {
    out.clear();
    let mut current: Option<DisplayOutputSlot> = None;
    for line in raw.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some(prev) = current.take() {
                let _ = out.insert(prev);
            }
            let mut parts = line.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            if parts.next() != Some("connected") {
                continue;
            }
            let mut slot = DisplayOutputSlot {
                name: InlineStr::from_str_truncate(name),
                connected: true,
                ..DisplayOutputSlot::default()
            };
            for tok in parts {
                if tok == "primary" {
                    slot.primary = true;
                } else if let Some((dim, pos)) = tok.split_once('+') {
                    if extract_mode_token(dim).is_some() {
                        slot.enabled = true;
                        slot.mode = InlineStr::from_str_truncate(dim);
                        if let Some((xs, ys)) = pos.split_once('+') {
                            slot.pos_x = xs.parse().unwrap_or(0);
                            slot.pos_y = ys.parse().unwrap_or(0);
                        }
                    }
                }
            }
            current = Some(slot);
        } else if let Some(ref mut slot) = current {
            let mut cols = line.split_whitespace();
            let Some(dim) = cols.next() else {
                continue;
            };
            if extract_mode_token(dim).is_none() {
                continue;
            }
            let rate = cols
                .next()
                .map(|r| r.trim_end_matches(['*', '+']))
                .unwrap_or("60");
            let mut full = InlineStr::<24>::from_str_truncate(dim);
            full.push_str_truncate("@");
            full.push_str_truncate(rate);
            slot.push_mode(full.as_str());
            if line.contains('*') {
                slot.mode = InlineStr::from_str_truncate(full.as_str());
                slot.enabled = true;
            }
        }
    }
    if let Some(last) = current.take() {
        let _ = out.insert(last);
    }
}

fn query_outputs(out: &mut FixedSlotArena<DisplayOutputSlot, 8>) {
    if let Ok(res) = Command::new("kscreen-doctor").arg("-o").output() {
        if res.status.success() {
            let txt = String::from_utf8_lossy(&res.stdout);
            parse_kscreen_outputs(&txt, out);
            if !out.is_empty() {
                return;
            }
        }
    }
    if let Ok(res) = Command::new("xrandr").arg("--query").output() {
        if res.status.success() {
            let txt = String::from_utf8_lossy(&res.stdout);
            parse_xrandr_outputs(&txt, out);
            if !out.is_empty() {
                return;
            }
        }
    }
    out.clear();
    let mut fallback = DisplayOutputSlot {
        name: InlineStr::from_str_truncate("Virtual-1"),
        mode: InlineStr::from_str_truncate("1280x720@60"),
        enabled: true,
        connected: true,
        primary: true,
        ..DisplayOutputSlot::default()
    };
    fallback.push_mode("1920x1080@60");
    fallback.push_mode("1280x720@60");
    let _ = out.insert(fallback);
}

fn apply_output_config(slot: &DisplayOutputSlot) -> Result<(), InlineStr<64>> {
    let name = slot.name.as_str();
    if !slot.enabled {
        let arg = format!("output.{name}.disable");
        if Command::new("kscreen-doctor")
            .arg(&arg)
            .status()
            .is_ok_and(|s| s.success())
        {
            return Ok(());
        }
        if Command::new("xrandr")
            .args(["--output", name, "--off"])
            .status()
            .is_ok_and(|s| s.success())
        {
            return Ok(());
        }
        return Err(InlineStr::from_str_truncate(
            "No se pudo deshabilitar salida",
        ));
    }

    let rot_ks = ROTATION_KSCREEN[usize::from(slot.rotation.min(3))];
    let mut ks_args = vec![
        format!("output.{name}.enable"),
        format!("output.{name}.position.{},{}", slot.pos_x, slot.pos_y),
        format!("output.{name}.scale.{:.2}", slot.scale),
        format!("output.{name}.rotation.{rot_ks}"),
    ];
    if slot.mode.as_str() != "auto" {
        ks_args.push(format!("output.{name}.mode.{}", slot.mode.as_str()));
    }
    if slot.primary {
        ks_args.push(format!("output.{name}.primary"));
    }
    if Command::new("kscreen-doctor")
        .args(&ks_args)
        .status()
        .is_ok_and(|s| s.success())
    {
        return Ok(());
    }

    let (res, rate) = slot
        .mode
        .as_str()
        .split_once('@')
        .unwrap_or((slot.mode.as_str(), "60"));
    let pos_str = format!("{}x{}", slot.pos_x, slot.pos_y);
    let mut xr_args = vec!["--output", name, "--pos", &pos_str, "--rotate", rot_ks];
    if res != "auto" {
        xr_args.extend(["--mode", res, "--rate", rate]);
    } else {
        xr_args.push("--auto");
    }
    if slot.primary {
        xr_args.push("--primary");
    }
    if Command::new("xrandr")
        .args(&xr_args)
        .status()
        .is_ok_and(|s| s.success())
    {
        return Ok(());
    }
    Err(InlineStr::from_str_truncate(
        "Error aplicando configuración",
    ))
}

fn profile_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("arenade/monitor-profile.conf"))
}

fn render_profile(outputs: &FixedSlotArena<DisplayOutputSlot, 8>) -> String {
    let mut out = String::new();
    for (_, s) in outputs.iter() {
        let _ = writeln!(
            out,
            "{}|{}|{}|{}|{}|{:.2}|{}|{}",
            s.name.as_str(),
            s.enabled,
            s.mode.as_str(),
            s.pos_x,
            s.pos_y,
            s.scale,
            s.rotation,
            s.primary
        );
    }
    out
}

fn save_monitor_profile(
    outputs: &FixedSlotArena<DisplayOutputSlot, 8>,
) -> Result<(), InlineStr<64>> {
    let Some(path) = profile_path() else {
        return Err(InlineStr::from_str_truncate("HOME no definido"));
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, render_profile(outputs))
        .map_err(|_| InlineStr::from_str_truncate("Error guardando perfil"))
}

fn apply_profile_text(
    raw: &str,
    outputs: &mut FixedSlotArena<DisplayOutputSlot, 8>,
    live: bool,
) -> usize {
    let mut applied = 0usize;
    for line in raw.lines() {
        let parts: Vec<&str> = line.trim().split('|').collect();
        if parts.len() < 8 {
            continue;
        }
        let name = parts[0];
        let target_id = outputs
            .iter()
            .find(|(_, s)| s.name.as_str() == name)
            .map(|(id, _)| id);
        let Some(id) = target_id else {
            continue;
        };
        if let Some(slot) = outputs.get_mut(id) {
            slot.enabled = parts[1] == "true";
            slot.mode = InlineStr::from_str_truncate(parts[2]);
            slot.pos_x = parts[3].parse().unwrap_or(0);
            slot.pos_y = parts[4].parse().unwrap_or(0);
            slot.scale = parts[5].parse::<f32>().unwrap_or(1.0).clamp(0.5, 3.0);
            slot.rotation = parts[6].parse::<u8>().unwrap_or(0).min(3);
            slot.primary = parts[7] == "true";
            if !live || apply_output_config(slot).is_ok() {
                applied += 1;
            }
        }
    }
    applied
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActiveDropdown {
    None,
    Mode,
    Rotation,
    Scale,
}

fn scale_idx(scale: f32) -> usize {
    SCALE_VALUES
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            ((*a - scale).abs())
                .partial_cmp(&((*b - scale).abs()))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

struct DisplayApp {
    outputs: FixedSlotArena<DisplayOutputSlot, 8>,
    selected: usize,
    scroll: usize,
    pos_x_input: InlineStr<12>,
    pos_y_input: InlineStr<12>,
    focus_field: usize,
    open_dropdown: ActiveDropdown,
    dropdown_rect: UiRect,
    status: InlineStr<64>,
    live_system: bool,
}

impl DisplayApp {
    fn new(live_system: bool) -> Self {
        let mut outputs = FixedSlotArena::new();
        if live_system {
            query_outputs(&mut outputs);
        }
        let mut app = Self {
            outputs,
            selected: 0,
            scroll: 0,
            pos_x_input: InlineStr::from_str_truncate("0"),
            pos_y_input: InlineStr::from_str_truncate("0"),
            focus_field: 0,
            open_dropdown: ActiveDropdown::None,
            dropdown_rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
            status: InlineStr::from_str_truncate("Selecciona pantalla y propiedades"),
            live_system,
        };
        app.sync_pos_inputs();
        app
    }

    fn selected_slot(&self) -> Option<DisplayOutputSlot> {
        self.outputs.iter().nth(self.selected).map(|(_, s)| *s)
    }

    fn selected_slot_mut(&mut self) -> Option<&mut DisplayOutputSlot> {
        let id = self.outputs.iter().nth(self.selected).map(|(id, _)| id)?;
        self.outputs.get_mut(id)
    }

    fn sync_pos_inputs(&mut self) {
        if let Some(slot) = self.selected_slot() {
            let mut bx = InlineStr::<12>::new();
            let _ = write!(bx, "{}", slot.pos_x);
            self.pos_x_input = bx;
            let mut by = InlineStr::<12>::new();
            let _ = write!(by, "{}", slot.pos_y);
            self.pos_y_input = by;
        }
    }

    fn commit_pos_inputs(&mut self) {
        let px = self.pos_x_input.as_str().trim().parse::<i32>().ok();
        let py = self.pos_y_input.as_str().trim().parse::<i32>().ok();
        if let Some(slot) = self.selected_slot_mut() {
            if let Some(x) = px {
                slot.pos_x = x;
            }
            if let Some(y) = py {
                slot.pos_y = y;
            }
        }
    }

    fn apply_selected(&mut self) {
        self.commit_pos_inputs();
        let Some(slot) = self.selected_slot() else {
            return;
        };
        if slot.primary {
            let target_name = slot.name;
            let ids: Vec<_> = self.outputs.iter().map(|(id, _)| id).collect();
            for id in ids {
                if let Some(entry) = self.outputs.get_mut(id) {
                    entry.primary = entry.name == target_name;
                }
            }
        }
        if self.live_system {
            match apply_output_config(&slot) {
                Ok(()) => self.status = InlineStr::from_str_truncate("Configuración aplicada"),
                Err(msg) => self.status = msg,
            }
        } else {
            self.status = InlineStr::from_str_truncate("Configuración aplicada (sim)");
        }
    }
}

impl XdgAppHandler for DisplayApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.open_dropdown != ActiveDropdown::None {
                self.open_dropdown = ActiveDropdown::None;
            } else {
                return false;
            }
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
            "Configuración de Monitores (rx-display)",
            title_r,
            theme.text_primary,
            theme.font_size + 1.5,
        );

        let (_, rest) = rest.split_top(8.0);
        let (main_r, footer_r) = rest.split_top((rest.h - 44.0).max(200.0));
        let (list_r, props_r) = main_r.split_left(200.0);
        let props_r = UiRect::new(
            props_r.x + 12.0,
            props_r.y,
            (props_r.w - 12.0).max(200.0),
            props_r.h,
        );

        // Outputs list
        let mut items = ArenaVec::new_in(bump);
        if self.outputs.is_empty() {
            items.push(ListItem {
                primary: "Sin salidas",
                secondary: None,
            });
        } else {
            for (_, out) in self.outputs.iter() {
                let state_tag = if out.enabled { "On" } else { "Off" };
                let prim_tag = if out.primary { " ★" } else { "" };
                let prim =
                    CycleArena::alloc_fmt(bump, format_args!("{}{}", out.name.as_str(), prim_tag));
                let sec = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "[{state_tag}] {} @{},{}",
                        out.mode.as_str(),
                        out.pos_x,
                        out.pos_y
                    ),
                );
                items.push(ListItem {
                    primary: prim,
                    secondary: Some(sec),
                });
            }
        }
        if ListWidget::new(list_r, &items)
            .show(
                canvas,
                text,
                input,
                theme,
                &mut self.selected,
                &mut self.scroll,
            )
            .selection_changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.sync_pos_inputs();
        }

        // Properties panel
        RectWidget::bordered(props_r, theme.bg_panel, theme.border).draw(canvas, theme);
        let p_in = props_r.inset(12.0);
        if let Some(slot) = self.selected_slot() {
            let (r1, p_rest) = p_in.split_top(32.0);
            let (l1, c1) = r1.split_left(120.0);
            canvas.draw_text(
                text,
                "Resolución/Hz:",
                l1,
                theme.text_primary,
                theme.font_size,
            );
            let mut mode_opts = ArenaVec::<&str>::new_in(bump);
            for m in &slot.available_modes[..slot.modes_len] {
                mode_opts.push(m.as_str());
            }
            if mode_opts.is_empty() {
                mode_opts.push(slot.mode.as_str());
            }
            let m_idx = mode_opts
                .iter()
                .position(|&m| m == slot.mode.as_str())
                .unwrap_or(0);
            let dd_m = UiRect::new(c1.x, c1.y, 220.0, 28.0);
            let mut open_m = self.open_dropdown == ActiveDropdown::Mode;
            DropdownWidget::new(dd_m, mode_opts.as_slice()).show(
                canvas,
                text,
                input,
                theme,
                m_idx,
                &mut open_m,
            );
            if open_m {
                self.open_dropdown = ActiveDropdown::Mode;
                self.dropdown_rect = dd_m;
            } else if self.open_dropdown == ActiveDropdown::Mode {
                self.open_dropdown = ActiveDropdown::None;
            }

            let (_, p_rest) = p_rest.split_top(10.0);
            let (r2, p_rest) = p_rest.split_top(32.0);
            let (l2, c2) = r2.split_left(120.0);
            canvas.draw_text(text, "Rotación:", l2, theme.text_primary, theme.font_size);
            let dd_r = UiRect::new(c2.x, c2.y, 220.0, 28.0);
            let mut open_r = self.open_dropdown == ActiveDropdown::Rotation;
            DropdownWidget::new(dd_r, &ROTATION_LABELS).show(
                canvas,
                text,
                input,
                theme,
                usize::from(slot.rotation.min(3)),
                &mut open_r,
            );
            if open_r {
                self.open_dropdown = ActiveDropdown::Rotation;
                self.dropdown_rect = dd_r;
            } else if self.open_dropdown == ActiveDropdown::Rotation {
                self.open_dropdown = ActiveDropdown::None;
            }

            let (_, p_rest) = p_rest.split_top(10.0);
            let (r3, p_rest) = p_rest.split_top(32.0);
            let (l3, c3) = r3.split_left(120.0);
            canvas.draw_text(
                text,
                "Escala HiDPI:",
                l3,
                theme.text_primary,
                theme.font_size,
            );
            let dd_s = UiRect::new(c3.x, c3.y, 220.0, 28.0);
            let mut open_s = self.open_dropdown == ActiveDropdown::Scale;
            DropdownWidget::new(dd_s, &SCALE_LABELS).show(
                canvas,
                text,
                input,
                theme,
                scale_idx(slot.scale),
                &mut open_s,
            );
            if open_s {
                self.open_dropdown = ActiveDropdown::Scale;
                self.dropdown_rect = dd_s;
            } else if self.open_dropdown == ActiveDropdown::Scale {
                self.open_dropdown = ActiveDropdown::None;
            }

            let (_, p_rest) = p_rest.split_top(10.0);
            let (r4, p_rest) = p_rest.split_top(32.0);
            let (l4, c4) = r4.split_left(120.0);
            canvas.draw_text(
                text,
                "Posición X / Y:",
                l4,
                theme.text_primary,
                theme.font_size,
            );
            if (TextInputWidget {
                rect: UiRect::new(c4.x, c4.y, 90.0, 28.0),
                placeholder: "0",
                password_mode: false,
                focused: self.focus_field == 1,
            })
            .show(canvas, text, input, theme, bump, &mut self.pos_x_input)
            .clicked
            {
                self.focus_field = 1;
            }
            if (TextInputWidget {
                rect: UiRect::new(c4.x + 100.0, c4.y, 90.0, 28.0),
                placeholder: "0",
                password_mode: false,
                focused: self.focus_field == 2,
            })
            .show(canvas, text, input, theme, bump, &mut self.pos_y_input)
            .clicked
            {
                self.focus_field = 2;
            }

            let (_, p_rest) = p_rest.split_top(8.0);
            let (r5, p_rest) = p_rest.split_top(30.0);
            let (mw, mh) = slot.mode_dimensions();
            for (idx, (lbl, nx, ny)) in
                [("Espejo (0,0)", 0, 0), ("Derecha", mw, 0), ("Abajo", 0, mh)]
                    .iter()
                    .enumerate()
            {
                let b_r = UiRect::new(r5.x + idx as f32 * 116.0, r5.y, 108.0, 26.0);
                if ButtonWidget::new(b_r, lbl)
                    .show(canvas, text, input, theme)
                    .clicked
                {
                    if let Some(s) = self.selected_slot_mut() {
                        s.pos_x = *nx;
                        s.pos_y = *ny;
                    }
                    self.sync_pos_inputs();
                }
            }

            let (_, p_rest) = p_rest.split_top(12.0);
            let (r6, p_rest) = p_rest.split_top(28.0);
            let mut en = slot.enabled;
            if CheckboxWidget::new(UiRect::new(r6.x, r6.y, 200.0, 26.0), "Salida habilitada")
                .show(canvas, text, input, theme, &mut en)
                .toggled
            {
                if let Some(s) = self.selected_slot_mut() {
                    s.enabled = en;
                }
            }

            let (r7, _) = p_rest.split_top(28.0);
            let mut prim = slot.primary;
            if CheckboxWidget::new(
                UiRect::new(r7.x, r7.y, 240.0, 26.0),
                "Monitor principal (Primary)",
            )
            .show(canvas, text, input, theme, &mut prim)
            .toggled
            {
                if let Some(s) = self.selected_slot_mut() {
                    s.primary = prim;
                }
            }
        }

        // Footer
        let fy = footer_r.y + 10.0;
        let status_r = UiRect::new(footer_r.x, fy + 4.0, (footer_r.w - 390.0).max(80.0), 22.0);
        canvas.draw_text(
            text,
            self.status.as_str(),
            status_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let apply_r = UiRect::new(footer_r.x + footer_r.w - 374.0, fy, 86.0, 28.0);
        let save_r = UiRect::new(apply_r.x + 92.0, fy, 108.0, 28.0);
        let ref_r = UiRect::new(save_r.x + 114.0, fy, 84.0, 28.0);
        let close_r = UiRect::new(ref_r.x + 90.0, fy, 78.0, 28.0);

        if (ButtonWidget {
            rect: apply_r,
            label: "Aplicar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.outputs.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.apply_selected();
        }
        if ButtonWidget::new(save_r, "Guardar perfil")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.commit_pos_inputs();
            if self.live_system {
                self.status = match save_monitor_profile(&self.outputs) {
                    Ok(()) => InlineStr::from_str_truncate("Perfil guardado (-l)"),
                    Err(e) => e,
                };
            } else {
                self.status = InlineStr::from_str_truncate("Perfil guardado (sim)");
            }
        }
        if ButtonWidget::new(ref_r, "Refrescar")
            .show(canvas, text, input, theme)
            .clicked
            && self.live_system
        {
            query_outputs(&mut self.outputs);
            self.sync_pos_inputs();
            self.status = InlineStr::from_str_truncate("Salidas actualizadas");
        }
        if ButtonWidget::new(close_r, "Cerrar")
            .show(canvas, text, input, theme)
            .clicked
        {
            return false;
        }

        // Open dropdown popup overlay
        match self.open_dropdown {
            ActiveDropdown::None => {}
            ActiveDropdown::Mode => {
                if let Some(slot) = self.selected_slot() {
                    let mut mode_opts = ArenaVec::<&str>::new_in(bump);
                    for m in &slot.available_modes[..slot.modes_len] {
                        mode_opts.push(m.as_str());
                    }
                    if mode_opts.is_empty() {
                        mode_opts.push(slot.mode.as_str());
                    }
                    let mut sel = mode_opts
                        .iter()
                        .position(|&m| m == slot.mode.as_str())
                        .unwrap_or(0);
                    let mut open = true;
                    if DropdownWidget::new(self.dropdown_rect, mode_opts.as_slice())
                        .show_popup(canvas, text, input, theme, &mut sel, &mut open)
                        .changed
                    {
                        let chosen = InlineStr::<32>::from_str_truncate(mode_opts[sel]);
                        if let Some(s) = self.selected_slot_mut() {
                            s.mode = chosen;
                        }
                    }
                    if !open {
                        self.open_dropdown = ActiveDropdown::None;
                    }
                }
            }
            ActiveDropdown::Rotation => {
                if let Some(slot) = self.selected_slot() {
                    let mut sel = usize::from(slot.rotation.min(3));
                    let mut open = true;
                    if DropdownWidget::new(self.dropdown_rect, &ROTATION_LABELS)
                        .show_popup(canvas, text, input, theme, &mut sel, &mut open)
                        .changed
                    {
                        if let Some(s) = self.selected_slot_mut() {
                            s.rotation = sel as u8;
                        }
                    }
                    if !open {
                        self.open_dropdown = ActiveDropdown::None;
                    }
                }
            }
            ActiveDropdown::Scale => {
                if let Some(slot) = self.selected_slot() {
                    let mut sel = scale_idx(slot.scale);
                    let mut open = true;
                    if DropdownWidget::new(self.dropdown_rect, &SCALE_LABELS)
                        .show_popup(canvas, text, input, theme, &mut sel, &mut open)
                        .changed
                    {
                        if let Some(s) = self.selected_slot_mut() {
                            s.scale = SCALE_VALUES[sel];
                        }
                    }
                    if !open {
                        self.open_dropdown = ActiveDropdown::None;
                    }
                }
            }
        }

        true
    }
}

fn audit_100_frames_zero_growth() {
    let mut app = DisplayApp::new(false);
    parse_kscreen_outputs(
        "Output: 1 Virtual-1 enabled connected Geometry: 0,0 1280x720\n\tModes: 1:1280x720@60*! 2:1920x1080@60",
        &mut app.outputs,
    );
    app.sync_pos_inputs();
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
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

fn run_self_test() {
    audit_100_frames_zero_growth();
    println!("rx-display self-test ok");
}

pub fn run_main() {
    let mut list_only = false;
    let mut load_profile = false;
    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--list" => list_only = true,
            "-l" | "--load" => load_profile = true,
            _ => {}
        }
    }

    if list_only {
        let mut out = FixedSlotArena::new();
        query_outputs(&mut out);
        for (_, slot) in out.iter() {
            println!(
                "{} [{}] {} pos={},{} scale={:.2}",
                slot.name.as_str(),
                if slot.enabled { "enabled" } else { "disabled" },
                slot.mode.as_str(),
                slot.pos_x,
                slot.pos_y,
                slot.scale
            );
        }
        return;
    }

    if load_profile {
        let mut out = FixedSlotArena::new();
        query_outputs(&mut out);
        if let Some(path) = profile_path() {
            if let Ok(raw) = std::fs::read_to_string(path) {
                let n = apply_profile_text(&raw, &mut out, true);
                println!("rx-display: applied {n} output(s) from saved profile");
            }
        }
        return;
    }

    let cfg = XdgWindowConfig {
        title: "Monitores — ArenaDE",
        app_id: "rx-display",
        width: WIN_W,
        height: WIN_H,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(cfg, DisplayApp::new(true)) {
        eprintln!("rx-display: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kscreen_outputs_with_modes_scale_rotation_and_geometry() {
        let sample = "\
\x1b[01;32mOutput:\x1b[0m 1 eDP-1 enabled connected primary Panel
\tModes: 1:1920x1080@60!* 2:1280x720@60
\tGeometry: 0,0 1920x1080
\tScale: 1.25
\tRotation: left
Output: 2 HDMI-A-1
\tdisabled
\tconnected
\tModes: 1:1920x1080@60 2:2560x1440@144
Output: 3 DP-1
\tdisabled
\tdisconnected
";
        let mut out = FixedSlotArena::new();
        parse_kscreen_outputs(sample, &mut out);
        let slots: Vec<DisplayOutputSlot> = out.iter().map(|(_, s)| *s).collect();
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].name.as_str(), "eDP-1");
        assert!(slots[0].enabled);
        assert!(slots[0].primary);
        assert_eq!(slots[0].mode.as_str(), "1920x1080@60");
        assert_eq!(slots[0].modes_len, 2);
        assert!((slots[0].scale - 1.25).abs() < 0.01);
        assert_eq!(slots[0].rotation, 1);
        assert_eq!(slots[1].name.as_str(), "HDMI-A-1");
        assert!(!slots[1].enabled);
        assert_eq!(slots[1].modes_len, 2);
    }

    #[test]
    fn parses_xrandr_and_profile_roundtrips() {
        let sample = "\
Screen 0: minimum 320 x 200, current 1280 x 720, maximum 8192 x 8192
XWAYLAND0 connected primary 1280x720+0+0 (normal left inverted right x axis y axis) 0mm x 0mm
   1280x720      59.86*+
   1920x1080     60.00
HDMI-1 disconnected (normal left inverted right x axis y axis)
";
        let mut app = DisplayApp::new(false);
        parse_xrandr_outputs(sample, &mut app.outputs);
        assert_eq!(app.outputs.len(), 1);
        let slot = app.selected_slot().unwrap();
        assert_eq!(slot.name.as_str(), "XWAYLAND0");
        assert!(slot.primary);
        assert_eq!(slot.modes_len, 2);

        if let Some(s) = app.selected_slot_mut() {
            s.pos_x = 1920;
            s.scale = 1.5;
            s.rotation = 3;
        }
        let txt = render_profile(&app.outputs);
        let mut out2 = FixedSlotArena::new();
        parse_xrandr_outputs(sample, &mut out2);
        let applied = apply_profile_text(&txt, &mut out2, false);
        assert_eq!(applied, 1);
        let restored = out2.iter().next().unwrap().1;
        assert_eq!(restored.pos_x, 1920);
        assert!((restored.scale - 1.5).abs() < 0.01);
        assert_eq!(restored.rotation, 3);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }
}
