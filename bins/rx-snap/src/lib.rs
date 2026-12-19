#![forbid(unsafe_code)]

//! `rx-snap`: compositor-independent Windows 11-style Snap Layouts bar for ArenaDE.

use std::cell::Cell;
use std::io::{Seek, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_arena::Bump;
use core_ui::{
    run_layer_app, Anchor, ColorRgba, InputState, KeyboardInteractivity, Layer, LayerAppHandler,
    LayerSurfaceConfig, SurfaceCanvas, TextEngine, Theme, UiRect,
};
use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

const GRID: u8 = 12;
const BAR_WIDTH: u32 = 344;
const BAR_HEIGHT: u32 = 240;
const BAR_PAD_X: f32 = 14.0;
const BAR_PAD_Y: f32 = 12.0;
const THUMB_W: f32 = 98.0;
const THUMB_H: f32 = 64.0;
const THUMB_GAP: f32 = 12.0;
const PANE_GAP: f32 = 3.0;
const BAR_RADIUS: f32 = 12.0;
const PANE_RADIUS: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapZone {
    pub id: u8,
    pub region_name: &'static str,
    pub labwc_key: &'static str,
    pub evdev_keycode: u32,
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

impl SnapZone {
    const fn new(
        id: u8,
        region_name: &'static str,
        labwc_key: &'static str,
        evdev_keycode: u32,
        rect: [u8; 4],
    ) -> Self {
        Self {
            id,
            region_name,
            labwc_key,
            evdev_keycode,
            x: rect[0],
            y: rect[1],
            w: rect[2],
            h: rect[3],
        }
    }

    const fn pct_x(self) -> u32 {
        (self.x as u32 * 100) / GRID as u32
    }

    const fn pct_y(self) -> u32 {
        (self.y as u32 * 100) / GRID as u32
    }

    const fn pct_w(self) -> u32 {
        ((self.x as u32 + self.w as u32) * 100) / GRID as u32 - self.pct_x()
    }

    const fn pct_h(self) -> u32 {
        ((self.y as u32 + self.h as u32) * 100) / GRID as u32 - self.pct_y()
    }
}

const ZONE_LEFT: SnapZone = SnapZone::new(0, "arenade-snap-left", "C-A-S-W-F1", 59, [0, 0, 6, 12]);
const ZONE_RIGHT: SnapZone =
    SnapZone::new(1, "arenade-snap-right", "C-A-S-W-F2", 60, [6, 0, 6, 12]);
const ZONE_LEFT_WIDE: SnapZone =
    SnapZone::new(2, "arenade-snap-left-wide", "C-A-S-W-F3", 61, [0, 0, 8, 12]);
const ZONE_RIGHT_NARROW: SnapZone = SnapZone::new(
    3,
    "arenade-snap-right-narrow",
    "C-A-S-W-F4",
    62,
    [8, 0, 4, 12],
);
const ZONE_TOP_RIGHT: SnapZone =
    SnapZone::new(4, "arenade-snap-top-right", "C-A-S-W-F5", 63, [6, 0, 6, 6]);
const ZONE_BOTTOM_RIGHT: SnapZone = SnapZone::new(
    5,
    "arenade-snap-bottom-right",
    "C-A-S-W-F6",
    64,
    [6, 6, 6, 6],
);
const ZONE_TOP_LEFT: SnapZone =
    SnapZone::new(6, "arenade-snap-top-left", "C-A-S-W-F7", 65, [0, 0, 6, 6]);
const ZONE_BOTTOM_LEFT: SnapZone = SnapZone::new(
    7,
    "arenade-snap-bottom-left",
    "C-A-S-W-F8",
    66,
    [0, 6, 6, 6],
);
const ZONE_THIRD_LEFT: SnapZone = SnapZone::new(
    8,
    "arenade-snap-third-left",
    "C-A-S-W-F9",
    67,
    [0, 0, 4, 12],
);
const ZONE_THIRD_CENTER: SnapZone = SnapZone::new(
    9,
    "arenade-snap-third-center",
    "C-A-S-W-F10",
    68,
    [4, 0, 4, 12],
);
const ZONE_QUARTER_LEFT: SnapZone = SnapZone::new(
    10,
    "arenade-snap-quarter-left",
    "C-A-S-W-F11",
    87,
    [0, 0, 3, 12],
);
const ZONE_CENTER_WIDE: SnapZone = SnapZone::new(
    11,
    "arenade-snap-center-wide",
    "C-A-S-W-F12",
    88,
    [3, 0, 6, 12],
);
const ZONE_QUARTER_RIGHT: SnapZone = SnapZone::new(
    12,
    "arenade-snap-quarter-right",
    "C-A-S-W-0",
    11,
    [9, 0, 3, 12],
);

const UNIQUE_ZONES: [SnapZone; 13] = [
    ZONE_LEFT,
    ZONE_RIGHT,
    ZONE_LEFT_WIDE,
    ZONE_RIGHT_NARROW,
    ZONE_TOP_RIGHT,
    ZONE_BOTTOM_RIGHT,
    ZONE_TOP_LEFT,
    ZONE_BOTTOM_LEFT,
    ZONE_THIRD_LEFT,
    ZONE_THIRD_CENTER,
    ZONE_QUARTER_LEFT,
    ZONE_CENTER_WIDE,
    ZONE_QUARTER_RIGHT,
];

// Previous horizontal maximize selector retained for reuse in the task manager.
/*
const LAYOUTS: [&[SnapZone]; 6] = [
    // 1. 50 / 50
    &[ZONE_LEFT, ZONE_RIGHT],
    // 2. 67 / 33
    &[ZONE_LEFT_WIDE, ZONE_RIGHT_NARROW],
    // 3. 50 + right split
    &[ZONE_LEFT, ZONE_TOP_RIGHT, ZONE_BOTTOM_RIGHT],
    // 4. 2x2 grid
    &[ZONE_TOP_LEFT, ZONE_TOP_RIGHT, ZONE_BOTTOM_LEFT, ZONE_BOTTOM_RIGHT],
    // 5. 3 equal columns
    &[ZONE_THIRD_LEFT, ZONE_THIRD_CENTER, ZONE_RIGHT_NARROW],
    // 6. 25 / 50 / 25
    &[ZONE_QUARTER_LEFT, ZONE_CENTER_WIDE, ZONE_QUARTER_RIGHT],
];

const TOTAL_PANES: usize = 17;

*/
// Compact maximize-hover gallery, independent from KWin's top-edge drag bar.
const LAYOUTS: [&[SnapZone]; 8] = [
    &[ZONE_LEFT, ZONE_RIGHT],
    &[ZONE_LEFT_WIDE, ZONE_RIGHT_NARROW],
    &[ZONE_LEFT, ZONE_RIGHT],
    &[ZONE_LEFT_WIDE, ZONE_RIGHT_NARROW],
    &[ZONE_THIRD_LEFT, ZONE_THIRD_CENTER, ZONE_RIGHT_NARROW],
    &[ZONE_LEFT, ZONE_TOP_RIGHT, ZONE_BOTTOM_RIGHT],
    &[
        ZONE_TOP_LEFT,
        ZONE_TOP_RIGHT,
        ZONE_BOTTOM_LEFT,
        ZONE_BOTTOM_RIGHT,
    ],
    &[ZONE_QUARTER_LEFT, ZONE_CENTER_WIDE, ZONE_QUARTER_RIGHT],
];
const TOTAL_PANES: usize = 21;

#[derive(Clone, Copy, Debug)]
struct PaneSlot {
    layout_idx: usize,
    zone_idx: usize,
    zone: SnapZone,
    rect: UiRect,
}

const fn compute_pane_rect(layout_idx: usize, zone: SnapZone) -> UiRect {
    // Previous horizontal bar geometry, retained for the drag selector:
    // let origin_x = BAR_PAD_X + layout_idx as f32 * (THUMB_W + THUMB_GAP);
    // let origin_y = BAR_PAD_Y;
    let origin_x = BAR_PAD_X + (layout_idx % 3) as f32 * (THUMB_W + THUMB_GAP);
    let origin_y = BAR_PAD_Y + (layout_idx / 3) as f32 * (THUMB_H + THUMB_GAP);
    let x0 = origin_x + (zone.x as f32 / GRID as f32) * THUMB_W;
    let y0 = origin_y + (zone.y as f32 / GRID as f32) * THUMB_H;
    let x1 = origin_x + ((zone.x + zone.w) as f32 / GRID as f32) * THUMB_W;
    let y1 = origin_y + ((zone.y + zone.h) as f32 / GRID as f32) * THUMB_H;
    let half_gap = PANE_GAP * 0.5;
    UiRect::new(
        x0 + half_gap,
        y0 + half_gap,
        (x1 - x0) - PANE_GAP,
        (y1 - y0) - PANE_GAP,
    )
}

const fn build_pane_slots() -> [PaneSlot; TOTAL_PANES] {
    let mut slots = [PaneSlot {
        layout_idx: 0,
        zone_idx: 0,
        zone: ZONE_LEFT,
        rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
    }; TOTAL_PANES];
    let mut out = 0;
    let mut li = 0;
    while li < LAYOUTS.len() {
        let zones = LAYOUTS[li];
        let mut zi = 0;
        while zi < zones.len() {
            let zone = zones[zi];
            slots[out] = PaneSlot {
                layout_idx: li,
                zone_idx: zi,
                zone,
                rect: compute_pane_rect(li, zone),
            };
            out += 1;
            zi += 1;
        }
        li += 1;
    }
    slots
}

const PANE_SLOTS: [PaneSlot; TOTAL_PANES] = build_pane_slots();

struct SnapApp {
    selected_idx: Option<usize>,
    hovered_idx: Option<usize>,
    chosen: Rc<Cell<Option<SnapZone>>>,
    saw_focus: bool,
}

impl SnapApp {
    fn new(chosen: Rc<Cell<Option<SnapZone>>>) -> Self {
        Self {
            selected_idx: None,
            hovered_idx: None,
            chosen,
            saw_focus: false,
        }
    }

    fn hit_test(pos: (f32, f32)) -> Option<usize> {
        let mut i = 0;
        while i < PANE_SLOTS.len() {
            if PANE_SLOTS[i].rect.contains(pos.0, pos.1) {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn step_selection(&mut self, forward: bool) {
        self.selected_idx = Some(match self.selected_idx {
            None => {
                if forward {
                    0
                } else {
                    PANE_SLOTS.len() - 1
                }
            }
            Some(idx) => {
                if forward {
                    (idx + 1) % PANE_SLOTS.len()
                } else if idx == 0 {
                    PANE_SLOTS.len() - 1
                } else {
                    idx - 1
                }
            }
        });
    }

    fn step_vertical(&mut self, down: bool) {
        let Some(cur) = self.selected_idx else {
            self.selected_idx = Some(0);
            return;
        };
        let slot = PANE_SLOTS[cur];
        let mut best: Option<(usize, i32)> = None;
        let mut i = 0;
        while i < PANE_SLOTS.len() {
            let cand = PANE_SLOTS[i];
            if cand.layout_idx == slot.layout_idx && i != cur {
                let dy = cand.zone.y as i32 - slot.zone.y as i32;
                let valid = if down { dy > 0 } else { dy < 0 };
                if valid {
                    let dist = dy.abs() + (cand.zone.x as i32 - slot.zone.x as i32).abs();
                    if best.is_none_or(|(_, d)| dist < d) {
                        best = Some((i, dist));
                    }
                }
            }
            i += 1;
        }
        if let Some((idx, _)) = best {
            self.selected_idx = Some(idx);
        }
    }
}

impl LayerAppHandler for SnapApp {
    fn on_tick(&mut self) -> bool {
        false
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        if !input.focus_lost {
            self.saw_focus = true;
        } else if self.saw_focus {
            return false;
        }

        if input.key_right || input.key_tab {
            self.step_selection(true);
        } else if input.key_left {
            self.step_selection(false);
        } else if input.key_down {
            self.step_vertical(true);
        } else if input.key_up {
            self.step_vertical(false);
        }

        let hovered = if input.pointer_left {
            None
        } else {
            Self::hit_test(input.pointer_pos)
        };
        if hovered != self.hovered_idx {
            self.hovered_idx = hovered;
            if hovered.is_some() {
                self.selected_idx = hovered;
            }
        }

        if input.pointer_just_released {
            if let Some(idx) = input
                .primary_release_pos
                .and_then(Self::hit_test)
                .or(hovered)
            {
                self.chosen.set(Some(PANE_SLOTS[idx].zone));
                return false;
            }
        }

        if (input.key_enter || input.key_space) && self.selected_idx.is_some() {
            if let Some(idx) = self.selected_idx {
                self.chosen.set(Some(PANE_SLOTS[idx].zone));
                return false;
            }
        }

        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        let outer = UiRect::new(0.0, 0.0, BAR_WIDTH as f32, BAR_HEIGHT as f32);
        canvas.draw_material_surface(outer, theme.bg_panel, BAR_RADIUS);
        canvas.stroke_rounded_rect(outer.inset(0.5), BAR_RADIUS, 1.0, theme.border);

        let active_idx = hovered.or(self.selected_idx);
        let mut i = 0;
        while i < PANE_SLOTS.len() {
            let slot = PANE_SLOTS[i];
            let active = active_idx == Some(i);
            let fill = if active {
                ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 220)
            } else {
                ColorRgba::rgba(theme.bg_widget.r, theme.bg_widget.g, theme.bg_widget.b, 230)
            };
            let stroke = if active {
                theme.border_focus
            } else {
                theme.border
            };
            canvas.fill_rounded_rect(slot.rect, PANE_RADIUS, fill);
            canvas.stroke_rounded_rect(slot.rect.inset(0.5), PANE_RADIUS, 1.0, stroke);
            let _ = (slot.layout_idx, slot.zone_idx);
            i += 1;
        }

        true
    }
}

fn config_home() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
}

fn render_regions_block() -> String {
    let mut out = String::from("  <regions>\n");
    for zone in UNIQUE_ZONES {
        out.push_str(&format!(
            "    <region name=\"{}\" x=\"{}%\" y=\"{}%\" width=\"{}%\" height=\"{}%\"/>\n",
            zone.region_name,
            zone.pct_x(),
            zone.pct_y(),
            zone.pct_w(),
            zone.pct_h()
        ));
    }
    out.push_str("  </regions>");
    out
}

fn upsert_tag_block(xml: &str, open_tag: &str, close_tag: &str, replacement: &str) -> String {
    if let Some(start) = xml.find(open_tag) {
        if let Some(rel_end) = xml[start..].find(close_tag) {
            let end = start + rel_end + close_tag.len();
            let mut out = String::with_capacity(xml.len() + replacement.len());
            out.push_str(xml[..start].trim_end_matches([' ', '\t']));
            out.push_str(replacement);
            out.push_str(&xml[end..]);
            return out;
        }
    }
    if let Some(root_end) = xml.rfind("</labwc_config>") {
        let mut out = String::with_capacity(xml.len() + replacement.len() + 4);
        out.push_str(xml[..root_end].trim_end());
        out.push('\n');
        out.push_str(replacement);
        out.push('\n');
        out.push_str(&xml[root_end..]);
        return out;
    }
    format!("<labwc_config>\n{replacement}\n</labwc_config>\n")
}

fn ensure_keybind_in_keyboard(xml: &str, key: &str, inner_xml: &str) -> String {
    let needle = format!("key=\"{key}\"");
    if xml.contains(&needle) {
        return xml.to_string();
    }
    let entry = format!("    <keybind key=\"{key}\">\n      {inner_xml}\n    </keybind>\n");
    if let Some(kb_end) = xml.rfind("</keyboard>") {
        let mut out = String::with_capacity(xml.len() + entry.len());
        out.push_str(&xml[..kb_end]);
        out.push_str(&entry);
        out.push_str(&xml[kb_end..]);
        return out;
    }
    let kb_block = format!("  <keyboard>\n    <default/>\n{entry}  </keyboard>");
    upsert_tag_block(xml, "<keyboard>", "</keyboard>", &kb_block)
}

/// Ensures `rc.xml` contains ArenaDE's 13 snap `<region>` definitions and keybinds.
/// Returns `Ok(true)` if the file was modified.
pub fn sync_labwc_rc_xml(rc_path: &Path) -> Result<bool, String> {
    let existing = if rc_path.exists() {
        std::fs::read_to_string(rc_path).map_err(|e| format!("read {}: {e}", rc_path.display()))?
    } else {
        String::from("<labwc_config>\n</labwc_config>\n")
    };

    let regions_block = render_regions_block();
    let mut updated = upsert_tag_block(&existing, "<regions>", "</regions>", &regions_block);
    updated = ensure_keybind_in_keyboard(
        &updated,
        "W-z",
        "<action name=\"Execute\" command=\"rx-snap\"/>",
    );
    for zone in UNIQUE_ZONES {
        let action = format!(
            "<action name=\"SnapToRegion\" region=\"{}\"/>",
            zone.region_name
        );
        updated = ensure_keybind_in_keyboard(&updated, zone.labwc_key, &action);
    }
    if !updated.ends_with('\n') {
        updated.push('\n');
    }

    if updated == existing {
        return Ok(false);
    }
    if let Some(parent) = rc_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(rc_path, updated).map_err(|e| format!("write {}: {e}", rc_path.display()))?;
    Ok(true)
}

fn sync_labwc_and_reconfigure() -> Result<(), String> {
    let cfg = config_home().ok_or_else(|| "XDG_CONFIG_HOME / HOME unavailable".to_string())?;
    let rc_path = cfg.join("labwc").join("rc.xml");
    if sync_labwc_rc_xml(&rc_path)? {
        let _ = Command::new("labwc").arg("--reconfigure").status();
        std::thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

fn snap_via_kwin(zone: SnapZone) -> Result<(), String> {
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let dbus = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .map_err(|e| e.to_string())?;
    let has_kwin: bool = dbus
        .call("NameHasOwner", &("org.kde.KWin",))
        .map_err(|e| e.to_string())?;
    if !has_kwin {
        return Err("org.kde.KWin not active".to_string());
    }

    let runtime = std::env::var("XDG_RUNTIME_DIR").map_err(|e| e.to_string())?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("arenade-snap-{}-{time}", std::process::id());
    let path = format!("{runtime}/{name}.js");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;

    let script_body = format!(
        "const w = workspace.activeWindow;\n\
         if (w && w.normalWindow && w.moveable && w.resizeable) {{\n\
           const a = workspace.clientArea(KWin.MaximizeArea, w.output, workspace.currentDesktop);\n\
           const x0 = Math.round(a.x + a.width * {} / {GRID});\n\
           const y0 = Math.round(a.y + a.height * {} / {GRID});\n\
           const x1 = Math.round(a.x + a.width * {} / {GRID});\n\
           const y1 = Math.round(a.y + a.height * {} / {GRID});\n\
           w.setMaximize(false, false);\n\
           w.frameGeometry = {{ x: x0, y: y0, width: x1 - x0, height: y1 - y0 }};\n\
         }}\n",
        zone.x,
        zone.y,
        zone.x + zone.w,
        zone.y + zone.h,
    );

    let res = (|| -> Result<(), String> {
        file.write_all(script_body.as_bytes())
            .map_err(|e| e.to_string())?;
        drop(file);
        let manager = zbus::blocking::Proxy::new(
            &conn,
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting",
        )
        .map_err(|e| e.to_string())?;
        let id: i32 = manager
            .call("loadScript", &(&path, &name))
            .map_err(|e| e.to_string())?;
        if id < 0 {
            return Err("KWin rejected snap script".to_string());
        }
        let script_path = format!("/Scripting/Script{id}");
        let script = zbus::blocking::Proxy::new(
            &conn,
            "org.kde.KWin",
            script_path.as_str(),
            "org.kde.kwin.Script",
        )
        .map_err(|e| e.to_string())?;
        let run_res: Result<(), _> = script.call("run", &());
        let _ = manager.call::<_, _, bool>("unloadScript", &(&name,));
        run_res.map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&path);
    res
}

const MINIMAL_XKB_KEYMAP: &str = "\
xkb_keymap {\n\
  xkb_keycodes \"arenade_snap\" {\n\
    minimum = 8;\n\
    maximum = 255;\n\
    <AE10> = 19;\n\
    <LCTL> = 37;\n\
    <LFSH> = 50;\n\
    <LALT> = 64;\n\
    <FK01> = 67;\n\
    <FK02> = 68;\n\
    <FK03> = 69;\n\
    <FK04> = 70;\n\
    <FK05> = 71;\n\
    <FK06> = 72;\n\
    <FK07> = 73;\n\
    <FK08> = 74;\n\
    <FK09> = 75;\n\
    <FK10> = 76;\n\
    <FK11> = 95;\n\
    <FK12> = 96;\n\
    <LWIN> = 133;\n\
  };\n\
  xkb_types \"complete\" {\n\
    virtual_modifiers Alt,Super;\n\
    type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; };\n\
  };\n\
  xkb_compatibility \"complete\" {\n\
    interpret Any+AnyOf(all) { action = SetMods(modifiers=modMapMods,clearLocks); };\n\
  };\n\
  xkb_symbols \"arenade_snap\" {\n\
    key <AE10> { [ 0 ] };\n\
    key <LCTL> { [ Control_L ] };\n\
    key <LFSH> { [ Shift_L ] };\n\
    key <LALT> { [ Alt_L ] };\n\
    key <LWIN> { [ Super_L ] };\n\
    key <FK01> { [ F1 ] };\n\
    key <FK02> { [ F2 ] };\n\
    key <FK03> { [ F3 ] };\n\
    key <FK04> { [ F4 ] };\n\
    key <FK05> { [ F5 ] };\n\
    key <FK06> { [ F6 ] };\n\
    key <FK07> { [ F7 ] };\n\
    key <FK08> { [ F8 ] };\n\
    key <FK09> { [ F9 ] };\n\
    key <FK10> { [ F10 ] };\n\
    key <FK11> { [ F11 ] };\n\
    key <FK12> { [ F12 ] };\n\
    modifier_map Shift { <LFSH> };\n\
    modifier_map Control { <LCTL> };\n\
    modifier_map Mod1 { <LALT> };\n\
    modifier_map Mod4 { <LWIN> };\n\
  };\n\
};\n";

struct VirtualKeyState {
    seat: Option<wl_seat::WlSeat>,
    vk_mgr: Option<ZwpVirtualKeyboardManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for VirtualKeyState {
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
            version,
        } = event
        {
            if interface == "wl_seat" && state.seat.is_none() {
                state.seat =
                    Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(1), qh, ()));
            } else if interface == "zwp_virtual_keyboard_manager_v1" && state.vk_mgr.is_none() {
                state.vk_mgr = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for VirtualKeyState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for VirtualKeyState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: <ZwpVirtualKeyboardManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for VirtualKeyState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: <ZwpVirtualKeyboardV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn send_virtual_shortcut(evdev_keycode: u32) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut eq = conn.new_event_queue::<VirtualKeyState>();
    let qh = eq.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());
    let mut state = VirtualKeyState {
        seat: None,
        vk_mgr: None,
    };
    eq.roundtrip(&mut state).map_err(|e| e.to_string())?;

    let seat = state
        .seat
        .as_ref()
        .ok_or_else(|| "missing wl_seat".to_string())?;
    let mgr = state
        .vk_mgr
        .as_ref()
        .ok_or_else(|| "compositor lacks zwp_virtual_keyboard_manager_v1".to_string())?;
    let vk = mgr.create_virtual_keyboard(seat, &qh, ());

    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let path = format!("{runtime}/arenade-keymap-{}.xkb", std::process::id());
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    file.write_all(MINIMAL_XKB_KEYMAP.as_bytes())
        .map_err(|e| e.to_string())?;
    file.rewind().map_err(|e| e.to_string())?;

    vk.keymap(
        wl_keyboard::KeymapFormat::XkbV1.into(),
        file.as_fd(),
        MINIMAL_XKB_KEYMAP.len() as u32,
    );
    eq.roundtrip(&mut state).map_err(|e| e.to_string())?;

    // Shift (0x01) | Control (0x04) | Mod1/Alt (0x08) | Mod4/Super (0x40) = 0x4D
    const MODS: u32 = 0x01 | 0x04 | 0x08 | 0x40;
    vk.modifiers(MODS, 0, 0, 0);
    vk.key(1, evdev_keycode, 1);
    vk.key(2, evdev_keycode, 0);
    vk.modifiers(0, 0, 0, 0);
    eq.roundtrip(&mut state).map_err(|e| e.to_string())?;
    vk.destroy();
    let _ = eq.roundtrip(&mut state);
    Ok(())
}

fn snap_via_sway_or_hyprland(zone: SnapZone) -> bool {
    if std::env::var_os("SWAYSOCK").is_some() {
        let cmd = format!(
            "floating enable; resize set {} ppt {} ppt; move position {} ppt {} ppt",
            zone.pct_w(),
            zone.pct_h(),
            zone.pct_x(),
            zone.pct_y()
        );
        return Command::new("swaymsg")
            .arg(cmd)
            .status()
            .is_ok_and(|s| s.success());
    }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        let _ = Command::new("hyprctl")
            .args(["dispatch", "setfloating", "active"])
            .status();
        let size = format!("{}% {}%", zone.pct_w(), zone.pct_h());
        let pos = format!("{}% {}%", zone.pct_x(), zone.pct_y());
        let _ = Command::new("hyprctl")
            .args(["dispatch", "resizeactive", "exact", &size])
            .status();
        return Command::new("hyprctl")
            .args(["dispatch", "moveactive", "exact", &pos])
            .status()
            .is_ok_and(|s| s.success());
    }
    false
}

fn apply_snap_zone(zone: SnapZone) {
    if snap_via_kwin(zone).is_ok() {
        return;
    }
    if snap_via_sway_or_hyprland(zone) {
        return;
    }
    if let Err(err) = sync_labwc_and_reconfigure() {
        eprintln!("rx-snap: sync labwc failed: {err}");
        return;
    }
    // Give the compositor a brief moment to return focus to the previously active window.
    std::thread::sleep(Duration::from_millis(45));
    if let Err(err) = send_virtual_shortcut(zone.evdev_keycode) {
        eprintln!("rx-snap: virtual keyboard snap failed: {err}");
    }
}

fn verify_layouts_geometry() -> Result<(), &'static str> {
    for layout in LAYOUTS {
        let mut covered = [[false; GRID as usize]; GRID as usize];
        for zone in layout {
            if zone.w == 0 || zone.h == 0 || zone.x + zone.w > GRID || zone.y + zone.h > GRID {
                return Err("zone out of grid bounds");
            }
            for yy in zone.y..(zone.y + zone.h) {
                for xx in zone.x..(zone.x + zone.w) {
                    if covered[yy as usize][xx as usize] {
                        return Err("overlapping zones in layout");
                    }
                    covered[yy as usize][xx as usize] = true;
                }
            }
        }
        for row in covered {
            for cell in row {
                if !cell {
                    return Err("uncovered gap in layout");
                }
            }
        }
    }
    Ok(())
}

// KWin owns both the popup and its target, so showing it never changes the
// active window before the chosen zone is applied. Other compositors retain
// the native layer-surface fallback below.
fn show_kwin_layouts() -> Result<bool, zbus::Error> {
    let conn = zbus::blocking::Connection::session()?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.arenade.KWinSnap",
        "/Snap",
        "org.arenade.KWinSnap",
    )?;
    proxy.call("ShowActive", &())
}

/// Entrypoint for `rx-snap`.
pub fn run_main() {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => {
                if let Err(err) = verify_layouts_geometry() {
                    eprintln!("rx-snap self-test failed: {err}");
                    std::process::exit(1);
                }
                return;
            }
            "--sync-labwc" => {
                if let Err(err) = sync_labwc_and_reconfigure() {
                    eprintln!("rx-snap --sync-labwc failed: {err}");
                    std::process::exit(1);
                }
                return;
            }
            _ => {}
        }
    }

    match show_kwin_layouts() {
        // A loaded KWin service owns the request, even if the active window
        // cannot be tiled. Do not open a second popup for an invalid target.
        Ok(_) => return,
        Err(err) => eprintln!("rx-snap: compositor menu unavailable, using native menu: {err}"),
    }

    let cfg = LayerSurfaceConfig {
        namespace: "rx-snap",
        layer: Layer::Overlay,
        anchor: Anchor::TOP,
        width: BAR_WIDTH,
        height: BAR_HEIGHT,
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        margin: (10, 0, 0, 0),
        tick_interval: Duration::from_millis(250),
    };

    let chosen = Rc::new(Cell::new(None));
    let app = SnapApp::new(Rc::clone(&chosen));
    if let Err(err) = run_layer_app(cfg, app) {
        eprintln!("rx-snap failed: {err}");
        std::process::exit(1);
    }
    if let Some(zone) = chosen.get() {
        apply_snap_zone(zone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_arena::CycleArena;
    use core_ui::ArenaConfig;

    #[test]
    fn all_hover_layouts_cover_unit_grid_without_overlap() {
        assert_eq!(LAYOUTS.len(), 8);
        assert_eq!(UNIQUE_ZONES.len(), 13);
        verify_layouts_geometry().expect("all hover layouts must partition 12x12 grid cleanly");
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let cfg = ArenaConfig::default();
        let mut theme = Theme::lxqt_dark();
        theme.border_radius = 12.0;
        let mut canvas = SurfaceCanvas::new(BAR_WIDTH, BAR_HEIGHT).expect("canvas");
        canvas.configure_material(&cfg);
        let mut text = TextEngine::new();
        let mut input = InputState::new();
        input.pointer_pos = (150.0, 36.0);
        let mut app = SnapApp::new(Rc::new(Cell::new(None)));
        let mut arena = CycleArena::new();

        // Warmup frame
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        let baseline = arena.allocated_bytes();

        for _ in 0..100 {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
            assert_eq!(arena.allocated_bytes(), baseline);
        }
    }

    #[test]
    fn labwc_rc_xml_sync_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("rx-snap-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let rc = dir.join("rc.xml");
        std::fs::write(
            &rc,
            "<labwc_config>\n  <keyboard>\n    <default/>\n  </keyboard>\n</labwc_config>\n",
        )
        .unwrap();

        assert!(sync_labwc_rc_xml(&rc).unwrap());
        let first = std::fs::read_to_string(&rc).unwrap();
        assert!(first.contains("<region name=\"arenade-snap-left\""));
        assert!(first.contains("key=\"W-z\""));
        assert!(first.contains("key=\"C-A-S-W-0\""));
        assert!(!sync_labwc_rc_xml(&rc).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
