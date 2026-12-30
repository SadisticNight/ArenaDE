#![forbid(unsafe_code)]

//! `rx-panel`: persistent Wayland bottom taskbar (`wlr-layer-shell` + `ext-foreign-toplevel-list`).

mod catalogue;
mod clock;
mod context;
mod desktops;
mod net_menu;
mod network;
mod panel_io;
mod previews;
mod quick_settings;
mod settings;
mod task_icons;
mod tray;
mod widget_board;

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::config::TaskbarGrouping;
use core_ui::icons::{canonical_app_alias, normalize_app_id, normalized_app_leaf};
use core_ui::wayland::{WakeHandle, MAX_WINDOW_DESKTOPS};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ButtonWidget, ColorRgba, ContextMenuItem, DropEvent,
    IconCache, IconRef, InputState, KeyboardInteractivity, Layer, LayerAppHandler,
    LayerSurfaceConfig, LocalTimezone, PopupCommand, PopupGravity, PopupMenuWidget, PopupRequest,
    RectWidget, SeparatorWidget, SliderWidget, SurfaceCanvas, TextAlign, TextEngine, Theme,
    ToplevelAction, ToplevelActionRequest, ToplevelEvent, UiRect,
};
use zbus::blocking::connection::Builder as ConnBuilder;
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const PANEL_HEIGHT: u32 = 48;
const PANEL_POSITIONS: [(&str, &str); 4] = [
    ("bottom", "Abajo"),
    ("top", "Arriba"),
    ("left", "Izquierda"),
    ("right", "Derecha"),
];
const CREATE_KWIN_DESKTOP: usize = usize::MAX - 1;
const DND_ACTIVATE_DELAY: Duration = Duration::from_millis(400);
const PEEK_DELAY: Duration = Duration::from_millis(350);
const DESKTOP_FLYOUT_CARD_W: f32 = 220.0;
const DESKTOP_FLYOUT_CARD_H: f32 = 162.0;
const DESKTOP_FLYOUT_GAP: f32 = 10.0;
const DESKTOP_FLYOUT_PAD: f32 = 10.0;
const DESKTOP_FLYOUT_HEIGHT: u32 = 182;
const DESKTOP_FLYOUT_HOVER_DELAY: Duration = Duration::from_millis(280);
const DESKTOP_FLYOUT_EXIT_DELAY: Duration = Duration::from_millis(260);

#[derive(Copy, Clone, Debug)]
struct ToplevelSlot {
    capture_handle: InlineStr<64>,
    id: InlineStr<32>,
    app_id: InlineStr<64>,
    title: InlineStr<96>,
    icon_name: IconRef,
    desktop: Option<usize>,
    desktop_ids: Option<[InlineStr<64>; MAX_WINDOW_DESKTOPS]>,
    active: bool,
    minimized: bool,
    urgent: bool,
}

impl ToplevelSlot {
    fn icon_key(&self) -> task_icons::LookupKey {
        task_icon_key(self.app_id.as_str(), self.title.as_str())
    }

    fn app_group(&self) -> AppGroup {
        AppGroup {
            id: self.id,
            app_id: if separate_vm_task(self.app_id.as_str(), self.title.as_str()) {
                InlineStr::new()
            } else {
                self.app_id
            },
        }
    }

    fn on_desktop(&self, index: usize, desktops: &[InlineStr<64>; MAX_WINDOW_DESKTOPS]) -> bool {
        let id = desktops[index.min(MAX_WINDOW_DESKTOPS - 1)];
        if let Some(ids) = self.desktop_ids.as_ref().filter(|_| !id.is_empty()) {
            ids.contains(&id) || ids.iter().all(InlineStr::is_empty)
        } else {
            self.desktop.is_none_or(|desktop| desktop == index)
        }
    }
}

pub(crate) const MAX_DIRMENU_ITEMS: usize = 20;

#[derive(Copy, Clone, Debug)]
pub(crate) struct DirMenuEntry {
    pub(crate) label: InlineStr<48>,
    pub(crate) path: InlineStr<192>,
    pub(crate) is_dir: bool,
}

impl Default for DirMenuEntry {
    fn default() -> Self {
        Self {
            label: InlineStr::new(),
            path: InlineStr::new(),
            is_dir: false,
        }
    }
}

fn wm_class_matches(wm: &str, target_wm: &str) -> bool {
    let wm_norm = normalize_app_id(wm);
    let target_norm = normalize_app_id(target_wm);
    let wm_leaf = normalized_app_leaf(wm);
    let target_leaf = normalized_app_leaf(target_wm);
    let wm_alias = canonical_app_alias(wm);
    let target_alias = canonical_app_alias(target_wm);
    wm.eq_ignore_ascii_case(target_wm)
        || wm_norm.eq_ignore_ascii_case(target_norm)
        || wm_leaf.eq_ignore_ascii_case(target_leaf)
        || wm_alias.is_some_and(|a| target_alias == Some(a))
}

fn parse_desktop_icon(raw: &str, match_wm_class: Option<&str>) -> Option<IconRef> {
    let mut in_main = false;
    let mut icon: Option<&str> = None;
    let mut wm_matches = match_wm_class.is_none();

    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_main = t == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some(val) = t.strip_prefix("Icon=") {
            let ic = val.trim();
            if !ic.is_empty() {
                icon = Some(ic);
            }
        } else if let Some(target_wm) = match_wm_class {
            if let Some(wm) = t.strip_prefix("StartupWMClass=") {
                if wm_class_matches(wm.trim(), target_wm) {
                    wm_matches = true;
                }
            }
        }
    }

    if wm_matches {
        icon.map(IconRef::from_str_truncate)
    } else {
        None
    }
}

const BURP_WINDOW_CLASS: &str = "install4j-burp-StartBurp";
const BURP_BROWSER_CLASS: &str = "burp-browser";

fn resolve_app_icon(app_id: &str) -> IconRef {
    let dirs = core_ui::applications::application_dirs();
    resolve_app_icon_in_dirs(app_id, &dirs)
}

fn resolve_app_icon_in_dirs(app_id: &str, dirs: &[std::path::PathBuf]) -> IconRef {
    if app_id.eq_ignore_ascii_case(BURP_BROWSER_CLASS) {
        return IconRef::from_str_truncate("chromium");
    }

    if app_id.trim().is_empty() {
        return IconRef::from_str_truncate("application-x-executable");
    }
    let raw_trimmed = app_id.trim();
    let raw_stem = if raw_trimmed.len() >= 8
        && raw_trimmed[raw_trimmed.len() - 8..].eq_ignore_ascii_case(".desktop")
    {
        &raw_trimmed[..raw_trimmed.len() - 8]
    } else {
        raw_trimmed
    };
    let norm = normalize_app_id(raw_trimmed);
    let leaf = normalized_app_leaf(raw_trimmed);
    let alias = canonical_app_alias(raw_trimmed);
    let lower = norm.to_ascii_lowercase();
    let prefix = lower.split('-').next().unwrap_or(&lower);
    let mut candidates = Vec::with_capacity(10);
    for cand in [
        raw_stem.to_string(),
        norm.to_string(),
        lower.clone(),
        leaf.to_string(),
        leaf.to_ascii_lowercase(),
        alias.unwrap_or("").to_string(),
        format!("kali-{lower}"),
        format!("kali-{prefix}"),
    ] {
        if !cand.is_empty() && !candidates.iter().any(|existing| existing == &cand) {
            candidates.push(cand);
        }
    }
    for dir in dirs {
        for name in &candidates {
            if let Ok(raw) = std::fs::read_to_string(dir.join(format!("{name}.desktop"))) {
                if let Some(icon) = parse_desktop_icon(&raw, None) {
                    return icon;
                }
            }
        }
    }
    // Match normalized desktop stems or StartupWMClass when filenames differ from the app ID.
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let stem_matches = path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| wm_class_matches(stem, raw_trimmed));
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Some(icon) = parse_desktop_icon(&raw, (!stem_matches).then_some(raw_trimmed))
                {
                    return icon;
                }
            }
        }
    }
    IconRef::from_str_truncate(alias.unwrap_or(norm))
}

fn virtualbox_title_name(title: &str) -> Option<&str> {
    [
        " - Oracle VM VirtualBox",
        " - Oracle VirtualBox",
        " - VirtualBoxVM",
        " - VirtualBox",
    ]
    .into_iter()
    .find_map(|suffix| title.strip_suffix(suffix))
    .map(str::trim)
    .filter(|name| !name.is_empty())
}

fn extract_vm_name(title: &str) -> &str {
    let title = virtualbox_title_name(title).unwrap_or(title);
    title
        .split_once(" [")
        .map(|(name, _)| name)
        .unwrap_or(title)
        .trim()
}

fn task_icon_key(app_id: &str, title: &str) -> task_icons::LookupKey {
    let is_vm = separate_vm_task(app_id, title);
    task_icons::LookupKey {
        app_id: InlineStr::from_str_truncate(app_id),
        vm_name: if is_vm {
            InlineStr::from_str_truncate(extract_vm_name(title))
        } else {
            InlineStr::new()
        },
        is_vm,
    }
}

fn resolve_task_icon(key: task_icons::LookupKey) -> IconRef {
    if key.is_vm {
        resolve_vm_icon(key.vm_name.as_str())
    } else {
        resolve_app_icon(key.app_id.as_str())
    }
}

fn resolve_vm_icon(vm_name: &str) -> IconRef {
    let dir = vbox_config_dir();
    resolve_vm_icon_with_config(vm_name, dir.as_deref())
}

fn vbox_config_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("VBOX_USER_HOME").filter(|dir| !dir.is_empty()) {
        return Some(std::path::PathBuf::from(dir));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|dir| !dir.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".config"))
        })
        .map(|base| base.join("VirtualBox"))
}

fn read_bounded_regular_file(path: &std::path::Path, max_bytes: usize) -> Option<String> {
    use std::io::Read;

    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn unescape_xml_attr(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = tag[search_from..].find(attr) {
        let start = search_from + rel;
        let preceded_by_ws = start > 0 && bytes[start - 1].is_ascii_whitespace();
        let after = start + attr.len();
        if preceded_by_ws && tag[after..].starts_with("=\"") {
            let value_start = after + 2;
            if let Some(end_rel) = tag[value_start..].find('"') {
                return Some(&tag[value_start..value_start + end_rel]);
            }
        }
        search_from = after;
    }
    None
}

fn extract_vbox_machine_os_type(vbox_xml: &str, expected_name: Option<&str>) -> Option<String> {
    let start = vbox_xml.find("<Machine ")?;
    let end = vbox_xml[start..].find('>')? + start + 1;
    let tag = &vbox_xml[start..end];
    if let Some(expected) = expected_name {
        let name = extract_xml_attr(tag, "name").map(unescape_xml_attr)?;
        if !name.eq_ignore_ascii_case(expected) {
            return None;
        }
    }
    extract_xml_attr(tag, "OSType").map(unescape_xml_attr)
}

fn find_vbox_os_type(vm_name: &str, config_dir: &std::path::Path) -> Option<String> {
    const MAX_VBOX_GLOBAL_BYTES: usize = 512 * 1024;
    const MAX_VBOX_FILE_BYTES: usize = 256 * 1024;
    const MAX_FALLBACK_ENTRIES: usize = 64;

    let global_xml =
        read_bounded_regular_file(&config_dir.join("VirtualBox.xml"), MAX_VBOX_GLOBAL_BYTES)?;
    let start = global_xml.find("<MachineRegistry")?;
    let tail = &global_xml[start..];
    let end = tail.find("</MachineRegistry>").unwrap_or(tail.len());
    let registry = &tail[..end];

    let mut fallback_paths = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = registry[cursor..].find("<MachineEntry ") {
        let tag_start = cursor + rel;
        let Some(tag_end_rel) = registry[tag_start..].find('>') else {
            break;
        };
        let tag = &registry[tag_start..tag_start + tag_end_rel + 1];
        cursor = tag_start + tag_end_rel + 1;

        let Some(raw_src) = extract_xml_attr(tag, "src") else {
            continue;
        };
        let src = unescape_xml_attr(raw_src);
        let candidate = std::path::Path::new(&src);
        let path = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            config_dir.join(candidate)
        };
        if path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case(vm_name))
        {
            if let Some(vbox_xml) = read_bounded_regular_file(&path, MAX_VBOX_FILE_BYTES) {
                if let Some(os_type) = extract_vbox_machine_os_type(&vbox_xml, None) {
                    return Some(os_type);
                }
            }
        } else if fallback_paths.len() < MAX_FALLBACK_ENTRIES {
            fallback_paths.push(path);
        }
    }

    for path in fallback_paths {
        if let Some(vbox_xml) = read_bounded_regular_file(&path, MAX_VBOX_FILE_BYTES) {
            if let Some(os_type) = extract_vbox_machine_os_type(&vbox_xml, Some(vm_name)) {
                return Some(os_type);
            }
        }
    }
    None
}

fn map_vbox_os_type(os_type: &str) -> Option<&'static str> {
    let lower = os_type.to_ascii_lowercase();
    if lower.starts_with("windows") {
        Some("vbox-windows")
    } else if lower.starts_with("ubuntu") {
        Some("vbox-ubuntu")
    } else if lower.starts_with("debian") {
        Some("vbox-debian")
    } else if lower.starts_with("fedora") {
        Some("vbox-fedora")
    } else if lower.starts_with("arch") {
        Some("vbox-arch")
    } else if lower.starts_with("opensuse") {
        Some("vbox-opensuse")
    } else if lower.starts_with("linux")
        || lower.starts_with("redhat")
        || lower.starts_with("oracle")
        || lower.starts_with("gentoo")
        || lower.starts_with("mandriva")
        || lower.starts_with("turbolinux")
        || lower.starts_with("xandros")
        || lower.starts_with("otherlinux")
        || lower.contains("linux")
    {
        Some("vbox-linux")
    } else {
        None
    }
}

fn map_vm_name_keyword(vm_name: &str) -> Option<&'static str> {
    let lower = vm_name.to_ascii_lowercase();
    if lower.contains("kali") {
        Some("vbox-kali")
    } else if lower.contains("windows")
        || lower.contains("win10")
        || lower.contains("win11")
        || lower.contains("win7")
        || lower.contains("win8")
        || lower.contains("winxp")
    {
        Some("vbox-windows")
    } else if lower.contains("ubuntu") {
        Some("vbox-ubuntu")
    } else if lower.contains("debian") {
        Some("vbox-debian")
    } else if lower.contains("fedora") {
        Some("vbox-fedora")
    } else if lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "arch" || tok == "archlinux")
    {
        Some("vbox-arch")
    } else if lower.contains("opensuse") || lower.contains("suse") {
        Some("vbox-opensuse")
    } else if [
        "linux", "redhat", "rhel", "centos", "rocky", "alma", "gentoo", "manjaro", "mint", "parrot",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        Some("vbox-linux")
    } else {
        None
    }
}

fn resolve_vm_icon_with_config(
    vm_name: &str,
    vbox_config_dir: Option<&std::path::Path>,
) -> IconRef {
    if vm_name.to_ascii_lowercase().contains("kali") {
        return InlineStr::from_str_truncate("vbox-kali");
    }
    if !vm_name.is_empty() {
        if let Some(dir) = vbox_config_dir {
            if let Some(os_type) = find_vbox_os_type(vm_name, dir) {
                if let Some(icon) = map_vbox_os_type(&os_type) {
                    return InlineStr::from_str_truncate(icon);
                }
            }
        }
        if let Some(icon) = map_vm_name_keyword(vm_name) {
            return InlineStr::from_str_truncate(icon);
        }
    }
    InlineStr::from_str_truncate("virtualbox")
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QuickLaunchEntry {
    desktop_source: InlineStr<256>,
    desktop_id: InlineStr<64>,
    startup_wm_class: InlineStr<64>,
    label: InlineStr<24>,
    cmd: InlineStr<256>,
    icon: IconRef,
}

fn draw_app_icon(
    cache: &mut IconCache,
    canvas: &mut SurfaceCanvas,
    name: &str,
    rect: UiRect,
    color: ColorRgba,
) -> bool {
    cache.draw_icon(canvas, name, rect, color)
        || cache.draw_icon(canvas, "application-x-executable", rect, color)
}

fn with_alpha(color: ColorRgba, alpha: u8) -> ColorRgba {
    ColorRgba::rgba(color.r, color.g, color.b, alpha)
}

fn draw_window_thumbnail(canvas: &mut SurfaceCanvas, image: &tiny_skia::Pixmap, bounds: UiRect) {
    let scale = (bounds.w / image.width() as f32).min(bounds.h / image.height() as f32);
    let x = bounds.x + (bounds.w - image.width() as f32 * scale) * 0.5;
    let y = bounds.y + (bounds.h - image.height() as f32 * scale) * 0.5;
    canvas.pixmap_mut().draw_pixmap(
        0,
        0,
        image.as_ref(),
        &tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        },
        tiny_skia::Transform::from_scale(scale, scale).post_translate(x, y),
        None,
    );
}

fn draw_running_task(
    canvas: &mut SurfaceCanvas,
    theme: &Theme,
    bounds: UiRect,
    fill: ColorRgba,
    window_count: usize,
) {
    let rear_cards = window_count.saturating_sub(1).min(2);
    let card = UiRect::new(
        bounds.x + 1.0,
        bounds.y + 1.0,
        bounds.w - 2.0,
        bounds.h - 2.0,
    );
    let face = UiRect::new(card.x, card.y, card.w - 3.0 * rear_cards as f32, card.h);
    let outline = with_alpha(theme.text_primary, 125);
    for layer in (0..=rear_cards).rev() {
        let rect = UiRect::new(face.x + 3.0 * layer as f32, face.y, face.w, face.h);
        canvas.fill_rounded_rect(rect, 5.0, outline);
        canvas.fill_rounded_rect(rect.inset(1.0), 4.0, fill);
    }
    let width = (face.w * 0.4).min(18.0);
    canvas.fill_rounded_rect(
        UiRect::new(
            face.x + (face.w - width) * 0.5,
            face.y + face.h - 4.0,
            width,
            3.0,
        ),
        1.5,
        theme.accent,
    );
}

fn preview_target(win: &ToplevelSlot) -> previews::Target {
    previews::Target {
        id: win.id,
        uuid: win.capture_handle,
    }
}

// Console titles identify XWayland windows even when the compositor reports
// a shared, empty, or distribution-specific application ID. Manager titles do
// not have a guest-name suffix and keep the normal grouping policy.
fn separate_vm_task(app_id: &str, title: &str) -> bool {
    let app_id = normalize_app_id(app_id);
    let leaf = normalized_app_leaf(app_id);
    [
        "VirtualBoxVM",
        "VirtualBox Machine",
        "virtualbox-machine",
        "vmware-vmx",
        "vmware-mks",
        "vmware-view",
        "vmplayer",
        "virt-viewer",
        "remote-viewer",
        "qemu",
    ]
    .iter()
    .any(|id| app_id.eq_ignore_ascii_case(id) || leaf.eq_ignore_ascii_case(id))
        || app_id
            .get(..12)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("qemu-system-"))
        || virtualbox_title_name(title).is_some()
}

#[derive(Clone, Copy)]
struct AppGroup {
    id: InlineStr<32>,
    app_id: InlineStr<64>,
}

impl AppGroup {
    fn matches(self, window: &ToplevelSlot) -> bool {
        self.matches_group(window.app_group())
    }

    fn matches_group(self, other: Self) -> bool {
        self.id == other.id
            || (!self.app_id.is_empty()
                && self
                    .app_id
                    .as_str()
                    .eq_ignore_ascii_case(other.app_id.as_str()))
    }
}

const VISIBLE_TRAY_ITEMS: usize = 8;
const MAX_ITEMS_PER_PLUGIN: usize = if MAX_QUICKLAUNCH > VISIBLE_TRAY_ITEMS {
    MAX_QUICKLAUNCH
} else {
    VISIBLE_TRAY_ITEMS
};
const MAX_MOVABLE_ITEMS: usize = 32 + MAX_PLUGINS * MAX_ITEMS_PER_PLUGIN;
const APP_ANIMATION_FRAME: Duration = Duration::from_millis(16);

#[derive(Clone, Copy)]
enum AppButton {
    Pinned(usize),
    Running(AppGroup, usize, SlotId),
    Status(PanelPlugin, usize),
    Tray(usize, SlotId),
}

#[derive(Clone, Copy)]
enum AppButtonKey {
    Pinned(usize),
    Running(AppGroup),
    Status(usize),
    Tray(usize, SlotId),
}

impl AppButtonKey {
    fn matches(self, other: Self) -> bool {
        match (self, other) {
            (Self::Pinned(a), Self::Pinned(b)) => a == b,
            (Self::Running(a), Self::Running(b)) => a.matches_group(b),
            (Self::Status(a), Self::Status(b)) => a == b,
            (Self::Tray(a, service), Self::Tray(b, other_service)) => {
                a == b && service == other_service
            }
            _ => false,
        }
    }
}

impl AppButton {
    fn key(self) -> AppButtonKey {
        match self {
            Self::Pinned(index) => AppButtonKey::Pinned(index),
            Self::Running(group, ..) => AppButtonKey::Running(group),
            Self::Status(_, index) => AppButtonKey::Status(index),
            Self::Tray(index, service) => AppButtonKey::Tray(index, service),
        }
    }
}

struct AppDrag {
    key: AppButtonKey,
    origin: (f32, f32),
    grab_offset: f32,
    active: bool,
}

fn pin_token_matches(
    token: &str,
    raw_app: &str,
    app_norm: &str,
    app_leaf: &str,
    app_alias: Option<&str>,
) -> bool {
    if token.is_empty() {
        return false;
    }
    let tok_norm = normalize_app_id(token);
    let tok_leaf = normalized_app_leaf(token);
    let tok_alias = canonical_app_alias(token);
    raw_app.eq_ignore_ascii_case(token)
        || app_norm.eq_ignore_ascii_case(tok_norm)
        || app_leaf.eq_ignore_ascii_case(tok_norm)
        || app_norm.eq_ignore_ascii_case(tok_leaf)
        || app_leaf.eq_ignore_ascii_case(tok_leaf)
        || app_alias.is_some_and(|a| tok_alias == Some(a))
}

fn pinned_matches(pin: &QuickLaunchEntry, win: &ToplevelSlot) -> bool {
    if separate_vm_task(win.app_id.as_str(), win.title.as_str()) {
        return false;
    }
    let cmd = pin.cmd.as_str().split_whitespace().next().unwrap_or("");
    let cmd = cmd.rsplit('/').next().unwrap_or(cmd);
    let raw_app = win.app_id.as_str();
    let app_norm = normalize_app_id(raw_app);
    let app_leaf = normalized_app_leaf(raw_app);
    let app_alias = canonical_app_alias(raw_app);
    let cmd_norm = normalize_app_id(cmd);
    pin_token_matches(
        pin.desktop_id.as_str(),
        raw_app,
        app_norm,
        app_leaf,
        app_alias,
    ) || pin_token_matches(
        pin.startup_wm_class.as_str(),
        raw_app,
        app_norm,
        app_leaf,
        app_alias,
    ) || pin_token_matches(cmd, raw_app, app_norm, app_leaf, app_alias)
        || (cmd_norm == "rx-fm" && app_norm == "org.arenade.rx-fm")
        || (app_norm.eq_ignore_ascii_case(BURP_WINDOW_CLASS)
            && (cmd_norm.eq_ignore_ascii_case("burpsuite")
                || pin.icon.as_str() == "arenade-cobre-burpsuite"))
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PanelPlugin {
    MainMenu,
    QuickLaunch,
    DesktopSwitch,
    Taskbar,
    DirectoryMenu,
    DesktopFiles,
    Screenshot,
    Address,
    SearchIcon,
    SearchBox,
    KbIndicator,
    CpuLoad,
    Sensors,
    SysStat,
    Mount,
    Tray,
    Clock,
    ShowDesktop,
    Leave,
}

impl PanelPlugin {
    fn from_name(raw: &str) -> Option<Self> {
        const NAMES: &[(PanelPlugin, &[&str])] = &[
            (PanelPlugin::MainMenu, &["mainmenu", "menu", "fancymenu"]),
            (PanelPlugin::QuickLaunch, &["quicklaunch"]),
            (PanelPlugin::DesktopSwitch, &["desktopswitch", "pager"]),
            (PanelPlugin::Taskbar, &["taskbar"]),
            (PanelPlugin::DirectoryMenu, &["directorymenu", "dirmenu"]),
            (PanelPlugin::DesktopFiles, &["desktopfiles"]),
            (PanelPlugin::Screenshot, &["screenshot"]),
            (PanelPlugin::Address, &["address"]),
            (PanelPlugin::SearchIcon, &["searchicon"]),
            (PanelPlugin::SearchBox, &["searchbox"]),
            (PanelPlugin::KbIndicator, &["kbindicator", "kb"]),
            (PanelPlugin::CpuLoad, &["cpuload"]),
            (PanelPlugin::Sensors, &["sensors"]),
            (PanelPlugin::SysStat, &["sysstat"]),
            (PanelPlugin::Mount, &["mount"]),
            (PanelPlugin::Tray, &["tray", "systray", "statusnotifier"]),
            (PanelPlugin::Clock, &["clock", "worldclock"]),
            (PanelPlugin::ShowDesktop, &["showdesktop"]),
            (PanelPlugin::Leave, &["leave", "power"]),
        ];
        let name = raw.trim();
        NAMES.iter().find_map(|(plugin, aliases)| {
            aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
                .then_some(*plugin)
        })
    }
}

fn focus_state_active(runtime: &std::path::Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(runtime.join("rx-notify-focus.state")) else {
        return false;
    };
    let Some(end) = raw
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    end > now
}

fn resolve_alert_snooze_icon() -> InlineStr<192> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".local/share"))
        })
        .unwrap_or_default()
        .join("arenade/menu-icons/alert_snooze_24_regular.svg");
    let path = if base.is_file() {
        base
    } else {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/icons/fluent-menu/alert_snooze_24_regular.svg")
    };
    InlineStr::from_str_truncate(&path.canonicalize().unwrap_or(path).to_string_lossy())
}

#[derive(Clone)]
struct SysStatsState {
    target: InlineStr<128>,
    networks: network::Snapshot,
    kwin_overview: bool,
    notification_count: usize,
    notify_dnd: bool,
    cpu_pct: u8,
    temp_c: Option<i32>,
    mem_used_mb: u64,
    mem_total_mb: u64,
    kb_layout: InlineStr<8>,
    prev_idle: u64,
    prev_total: u64,
    last_poll: Instant,
    live_system: bool,
}

impl SysStatsState {
    fn new(live_system: bool) -> Self {
        let kwin_overview = live_system
            && zbus::blocking::Connection::session().is_ok_and(|conn| {
                zbus::blocking::Proxy::new(
                    &conn,
                    "org.kde.KWin",
                    "/VirtualDesktopManager",
                    "org.kde.KWin.VirtualDesktopManager",
                )
                .is_ok_and(|proxy| proxy.get_property::<String>("current").is_ok())
            });
        let mut s = Self {
            target: network::load_target(),
            networks: network::Snapshot::default(),
            kwin_overview,
            notification_count: 0,
            notify_dnd: false,
            cpu_pct: 12,
            temp_c: None,
            mem_used_mb: 0,
            mem_total_mb: 0,
            kb_layout: InlineStr::from_str_truncate("ES"),
            prev_idle: 0,
            prev_total: 0,
            last_poll: Instant::now() - Duration::from_secs(10),
            live_system,
        };
        if live_system {
            s.poll_if_due();
        }
        s
    }

    fn poll_if_due(&mut self) {
        if !self.live_system || self.last_poll.elapsed() < Duration::from_millis(1500) {
            return;
        }
        self.last_poll = Instant::now();
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
        self.notification_count = std::fs::read_to_string(runtime.join("rx-notify-history.tsv"))
            .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0);
        self.notify_dnd = ArenaConfig::load_or_default().notify_dnd || focus_state_active(&runtime);
        self.read_cpu();
        self.read_mem();
        self.read_temp();
        self.read_kb_layout();
    }

    fn read_cpu(&mut self) {
        let Ok(stat) = std::fs::read_to_string("/proc/stat") else {
            return;
        };
        let Some(first) = stat.lines().next() else {
            return;
        };
        let mut nums = first
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse::<u64>().ok());
        let user = nums.next().unwrap_or(0);
        let nice = nums.next().unwrap_or(0);
        let sys = nums.next().unwrap_or(0);
        let idle = nums.next().unwrap_or(0);
        let iowait = nums.next().unwrap_or(0);
        let irq = nums.next().unwrap_or(0);
        let softirq = nums.next().unwrap_or(0);
        let total = user + nice + sys + idle + iowait + irq + softirq;
        let idle_all = idle + iowait;
        if self.prev_total > 0 && total > self.prev_total {
            let dt = total - self.prev_total;
            let di = idle_all.saturating_sub(self.prev_idle);
            self.cpu_pct = (((dt.saturating_sub(di)) * 100) / dt).min(100) as u8;
        }
        self.prev_idle = idle_all;
        self.prev_total = total;
    }

    fn read_mem(&mut self) {
        let Ok(info) = std::fs::read_to_string("/proc/meminfo") else {
            return;
        };
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in info.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
        }
        if total_kb > 0 {
            self.mem_total_mb = total_kb / 1024;
            self.mem_used_mb = total_kb.saturating_sub(avail_kb) / 1024;
        }
    }

    fn read_temp(&mut self) {
        let Ok(rd) = std::fs::read_dir("/sys/class/thermal") else {
            return;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("thermal_zone") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("temp")) {
                if let Ok(milli) = raw.trim().parse::<i32>() {
                    self.temp_c = Some(milli / 1000);
                    return;
                }
            }
        }
    }

    fn changed_from(&self, other: &Self) -> bool {
        self.notification_count != other.notification_count
            || self.notify_dnd != other.notify_dnd
            || self.cpu_pct != other.cpu_pct
            || self.temp_c != other.temp_c
            || self.mem_used_mb != other.mem_used_mb
            || self.mem_total_mb != other.mem_total_mb
            || self.kb_layout != other.kb_layout
            || self.target != other.target
            || self.networks != other.networks
    }

    fn read_kb_layout(&mut self) {
        if let Some(code) = core_ui::keyboard::configured_primary_layout() {
            self.kb_layout = InlineStr::from_str_truncate(&code.to_ascii_uppercase());
            return;
        }
        if let Some(code) = read_kde_kb_layout() {
            self.kb_layout = code;
            return;
        }
        if let Ok(out) = Command::new("setxkbmap").arg("-query").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    if let Some(rest) = line.strip_prefix("layout:") {
                        let first = rest.split(',').next().unwrap_or("us").trim();
                        if !first.is_empty() {
                            self.kb_layout =
                                InlineStr::from_str_truncate(&first.to_ascii_uppercase());
                            return;
                        }
                    }
                }
            }
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct TrayItemSlot {
    service: InlineStr<64>,
    item_id: InlineStr<32>,
    title: InlineStr<48>,
    icon_name: IconRef,
    menu_path: InlineStr<96>,
}

const MAX_DBUSMENU_ITEMS: usize = 24;

#[derive(Copy, Clone, Debug)]
struct DbusMenuEntry {
    id: i32,
    label: InlineStr<64>,
    icon_name: IconRef,
    enabled: bool,
    is_separator: bool,
    checked: Option<bool>,
}

impl Default for DbusMenuEntry {
    fn default() -> Self {
        Self {
            id: 0,
            label: InlineStr::new(),
            icon_name: InlineStr::new(),
            enabled: true,
            is_separator: false,
            checked: None,
        }
    }
}

enum TrayWatcherEvent {
    Upsert(Box<TrayItemSlot>),
    UpsertPixmap {
        service: InlineStr<64>,
        width: i32,
        height: i32,
        argb_be: Vec<u8>,
    },
    DbusMenuReady {
        bus_name: InlineStr<64>,
        menu_path: InlineStr<96>,
        anchor_rect: UiRect,
        slot: SlotId,
        service: InlineStr<64>,
        item_id: InlineStr<32>,
        open_fallback_menu: bool,
        items: Box<[DbusMenuEntry; MAX_DBUSMENU_ITEMS]>,
        len: usize,
    },
    Remove(InlineStr<64>),
    DesktopState {
        current: usize,
        count: usize,
        ids: Box<[InlineStr<64>; MAX_WINDOW_DESKTOPS]>,
    },
    ReloadConfig,
}

enum DbusMenuCmd {
    SaveHiddenTray {
        id: InlineStr<32>,
        hidden: bool,
    },
    FetchMenu {
        bus_name: InlineStr<64>,
        menu_path: InlineStr<96>,
        anchor_rect: UiRect,
        slot: SlotId,
        service: InlineStr<64>,
        item_id: InlineStr<32>,
        open_fallback_menu: bool,
    },
    ClickItem {
        bus_name: InlineStr<64>,
        menu_path: InlineStr<96>,
        item_id: i32,
    },
    ActivateSni {
        service: InlineStr<64>,
    },
}

enum PanelPopupState {
    WidgetBoard,
    LeftIndicatorMenu,
    HiddenTray,
    QuickSettings,
    Previews {
        group: AppGroup,
        page: usize,
        limit: usize,
    },
    None,
    Overview {
        page: usize,
    },
    DesktopFlyout {
        page: usize,
        limit: usize,
    },
    SettingsMenu(context::MenuState),
    TaskContext {
        win_id: InlineStr<32>,
    },
    QuickLaunchContext {
        idx: usize,
    },
    QuickLaunchAdd,
    NetMenu,
    NetContextMenu {
        net_enabled: bool,
        wifi_enabled: bool,
    },
    TrayDbusMenu {
        bus_name: InlineStr<64>,
        menu_path: InlineStr<96>,
        slot: SlotId,
        service: InlineStr<64>,
        item_id: InlineStr<32>,
        items: Box<[DbusMenuEntry; MAX_DBUSMENU_ITEMS]>,
        len: usize,
    },
    ClockContext,
    Calendar {
        year: i32,
        month: u32,
    },
    DirectoryMenu,
    Keyboard {
        len: usize,
        selected: usize,
        failed: bool,
    },
    SysStat,
    Tooltip {
        text: InlineStr<64>,
    },
}

struct StatsUpdate {
    stats: SysStatsState,
    clock_config: Option<(clock::ClockConfig, Option<std::time::SystemTime>)>,
}

struct WakingSender<T> {
    tx: mpsc::Sender<T>,
    waker: Arc<OnceLock<WakeHandle>>,
}

impl<T> Clone for WakingSender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            waker: Arc::clone(&self.waker),
        }
    }
}

impl<T> WakingSender<T> {
    fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        let res = self.tx.send(value);
        if res.is_ok() {
            if let Some(w) = self.waker.get() {
                w.wake();
            }
        }
        res
    }
}

struct StatusNotifierWatcherIface {
    tx: WakingSender<TrayWatcherEvent>,
    notify_tx: mpsc::Sender<()>,
    items: Arc<Mutex<Vec<String>>>,
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if hb.len() < nb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn extract_percent_token(title: &str) -> Option<&str> {
    for word in title.split_whitespace() {
        let tok = word.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ':' | ';'));
        if let Some(num) = tok.strip_suffix('%') {
            if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
                return Some(tok);
            }
        }
    }
    None
}

fn parse_sni_target(full: &str) -> (&str, &str) {
    match full.find('/') {
        Some(idx) if idx > 0 => (&full[..idx], &full[idx..]),
        _ => (full, "/StatusNotifierItem"),
    }
}

fn format_compact_tray_label(
    service: &str,
    id_prop: &str,
    title_prop: &str,
    icon_prop: &str,
) -> InlineStr<48> {
    let is_audio = id_prop == "rx-audio"
        || service.contains("rx-audio")
        || title_prop.starts_with("Audio:")
        || contains_ascii_ci(icon_prop, "audio-volume");
    if is_audio {
        if contains_ascii_ci(title_prop, "silenciado")
            || contains_ascii_ci(title_prop, "mute")
            || contains_ascii_ci(icon_prop, "muted")
        {
            return InlineStr::from_str_truncate("Vol: Mute");
        }
        if let Some(pct) = extract_percent_token(title_prop) {
            let mut out = InlineStr::from_str_truncate("Vol: ");
            out.push_str_truncate(pct);
            return out;
        }
        return InlineStr::from_str_truncate("Vol");
    }

    let is_net = id_prop == "rx-net"
        || service.contains("rx-net")
        || title_prop.starts_with("Connected:")
        || title_prop.starts_with("Connecting:")
        || title_prop.starts_with("Disconnected:")
        || title_prop.starts_with("Network:")
        || contains_ascii_ci(icon_prop, "network-");
    if is_net {
        if contains_ascii_ci(title_prop, "disconnected")
            || contains_ascii_ci(title_prop, "disabled")
            || contains_ascii_ci(title_prop, "offline")
            || contains_ascii_ci(icon_prop, "offline")
        {
            return InlineStr::from_str_truncate("Net: Off");
        }
        if contains_ascii_ci(title_prop, "[Portal]") {
            return InlineStr::from_str_truncate("Net: Portal");
        }
        let has_vpn = contains_ascii_ci(title_prop, "[VPN]") || contains_ascii_ci(icon_prop, "vpn");
        if contains_ascii_ci(title_prop, "wireless")
            || contains_ascii_ci(title_prop, "wifi")
            || contains_ascii_ci(icon_prop, "wireless")
        {
            if let Some(pct) = extract_percent_token(title_prop) {
                let mut out = InlineStr::from_str_truncate("WiFi ");
                out.push_str_truncate(pct);
                if has_vpn {
                    out.push_str_truncate(" VPN");
                }
                return out;
            }
            return InlineStr::from_str_truncate(if has_vpn { "WiFi: VPN" } else { "WiFi: OK" });
        }
        if contains_ascii_ci(title_prop, "ethernet")
            || contains_ascii_ci(title_prop, "wired")
            || contains_ascii_ci(icon_prop, "wired")
        {
            return InlineStr::from_str_truncate(if has_vpn { "Eth: VPN" } else { "Eth: OK" });
        }
        if has_vpn {
            return InlineStr::from_str_truncate("VPN: OK");
        }
        return InlineStr::from_str_truncate("Net: OK");
    }

    let is_power = id_prop == "rx-power"
        || service.contains("rx-power")
        || title_prop.starts_with("Battery:")
        || contains_ascii_ci(icon_prop, "battery")
        || contains_ascii_ci(icon_prop, "ac-adapter");
    if is_power {
        if let Some(pct) = extract_percent_token(title_prop) {
            let mut out = InlineStr::from_str_truncate("Bat: ");
            out.push_str_truncate(pct);
            return out;
        }
        if contains_ascii_ci(title_prop, "ac") || contains_ascii_ci(icon_prop, "ac-adapter") {
            return InlineStr::from_str_truncate("Bat: AC");
        }
        return InlineStr::from_str_truncate("Bat");
    }

    let is_mount = id_prop == "rx-mount"
        || service.contains("rx-mount")
        || title_prop.starts_with("USB:")
        || contains_ascii_ci(icon_prop, "drive-removable");
    if is_mount {
        if contains_ascii_ci(title_prop, "montado")
            || (contains_ascii_ci(title_prop, "mont.")
                && !contains_ascii_ci(title_prop, "(0 mont.)"))
        {
            return InlineStr::from_str_truncate("USB: OK");
        }
        return InlineStr::from_str_truncate("USB");
    }

    let is_clip = id_prop == "rx-clip"
        || service.contains("rx-clip")
        || title_prop.starts_with("Portapapeles")
        || contains_ascii_ci(icon_prop, "edit-paste")
        || contains_ascii_ci(icon_prop, "klipper");
    if is_clip {
        if !title_prop.is_empty() {
            return InlineStr::from_str_truncate(title_prop);
        }
        return InlineStr::from_str_truncate("Portapapeles");
    }

    let candidate = if !id_prop.is_empty() && !id_prop.starts_with("org.kde.") {
        id_prop
    } else if !title_prop.is_empty() && !title_prop.starts_with("org.kde.") {
        title_prop
    } else {
        let leaf = service
            .rsplit('/')
            .next()
            .unwrap_or(service)
            .trim_start_matches(':');
        if leaf.is_empty()
            || leaf.starts_with("org.kde.StatusNotifierItem")
            || leaf.eq_ignore_ascii_case("StatusNotifierItem")
            || leaf.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            "Tray"
        } else {
            leaf
        }
    };
    let short = candidate.split_whitespace().next().unwrap_or(candidate);
    if short.is_empty() {
        InlineStr::from_str_truncate("Tray")
    } else {
        InlineStr::from_str_truncate(short)
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl StatusNotifierWatcherIface {
    fn register_status_notifier_item(&self, service: String, #[zbus(header)] header: Header<'_>) {
        let full = if service.starts_with('/') {
            let sender = header.sender().map(|s| s.as_str()).unwrap_or("unknown");
            format!("{sender}{service}")
        } else {
            service
        };
        let label = format_compact_tray_label(&full, "", "", "");

        if let Ok(mut list) = self.items.lock() {
            if !list.contains(&full) {
                list.push(full.clone());
            }
        }
        let _ = self
            .tx
            .send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
                service: InlineStr::from_str_truncate(&full),
                item_id: InlineStr::new(),
                title: label,
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })));
        let _ = self.notify_tx.send(());
    }

    fn register_status_notifier_host(&self, _service: String) {}

    async fn reload_config(
        &self,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_session_user(bus, &header).await?;
        let _ = self.tx.send(TrayWatcherEvent::ReloadConfig);
        let _ = self.notify_tx.send(());
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().map(|g| g.clone()).unwrap_or_default()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

#[cfg(test)]
fn format_local_clock<'a>(bump: &'a Bump, tz: &LocalTimezone) -> &'a str {
    let (hour, min, sec) = tz.now_local_hms();
    CycleArena::alloc_fmt(bump, format_args!("{hour:02}:{min:02}:{sec:02}"))
}

fn spawn_sibling(bin: &str) {
    let path = std::path::Path::new(bin);
    if path.is_absolute() && path.extension().is_some_and(|ext| ext == "desktop") {
        if let Some(args) = core_ui::applications::desktop_file_exec(path) {
            let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            spawn_sibling_args(&args[0], &rest);
        }
    } else if let Some(args) = core_ui::security::split_command(bin) {
        let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
        spawn_sibling_args(&args[0], &rest);
    }
}

static SPAWNED_CHILDREN: Mutex<Vec<std::process::Child>> = Mutex::new(Vec::new());

fn reap_spawned_children() {
    if let Ok(mut children) = SPAWNED_CHILDREN.try_lock() {
        children.retain_mut(|ch| matches!(ch.try_wait(), Ok(None)));
    }
}

fn spawn_sibling_args(bin: &str, args: &[&str]) {
    let resolved = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin)))
        .filter(|path| path.is_file());

    let mut cmd = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(bin),
    };
    if let Ok(mut children) = SPAWNED_CHILDREN.lock() {
        children.retain_mut(|ch| matches!(ch.try_wait(), Ok(None)));
        if let Ok(child) = cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if children.len() < 32 {
                children.push(child);
            }
        }
    } else {
        let _ = cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

pub(crate) fn collect_ql_add_candidates() -> ([QuickLaunchEntry; 14], usize) {
    let mut out = [QuickLaunchEntry::default(); 14];
    let mut len = 0;
    let home = std::env::var("HOME").unwrap_or_default();
    let local_dir = format!("{home}/.local/share/applications");
    let dirs = [local_dir.as_str(), "/usr/share/applications"];
    let mut collected: Vec<QuickLaunchEntry> = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for item in rd.flatten() {
            let p = item.path();
            if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(entry) = parse_desktop_quicklaunch(&p.to_string_lossy()) {
                if !collected.iter().any(|e| e.cmd == entry.cmd) {
                    collected.push(entry);
                }
            }
        }
    }
    collected.sort_by_key(|a| a.label.as_str().to_lowercase());
    for entry in collected.into_iter().take(14) {
        out[len] = entry;
        len += 1;
    }
    (out, len)
}

pub(crate) fn collect_dir_menu(dir: &str) -> ([DirMenuEntry; MAX_DIRMENU_ITEMS], usize) {
    let mut out = [DirMenuEntry::default(); MAX_DIRMENU_ITEMS];
    let mut len = 0;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (out, 0);
    };
    let mut items: Vec<(bool, String, String)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with('.') {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        items.push((
            !is_dir,
            name_s.into_owned(),
            entry.path().to_string_lossy().into_owned(),
        ));
    }
    items.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    for (not_dir, name, path) in items.into_iter().take(MAX_DIRMENU_ITEMS) {
        out[len] = DirMenuEntry {
            label: InlineStr::from_str_truncate(&name),
            path: InlineStr::from_str_truncate(&path),
            is_dir: !not_dir,
        };
        len += 1;
    }
    (out, len)
}

const MAX_QUICKLAUNCH: usize = 8;
const MAX_PLUGINS: usize = 16;
const SCREENSHOT_BUTTON_SPAN: f32 = 28.0;

fn parse_desktop_quicklaunch(path_or_id: &str) -> Option<QuickLaunchEntry> {
    let candidate = if path_or_id.contains('/') {
        std::path::PathBuf::from(path_or_id)
    } else {
        let local = std::env::var("HOME")
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join(".local/share/applications")
                    .join(path_or_id)
            })
            .ok();
        if let Some(ref p) = local {
            if p.is_file() {
                p.clone()
            } else {
                std::path::PathBuf::from("/usr/share/applications").join(path_or_id)
            }
        } else {
            std::path::PathBuf::from("/usr/share/applications").join(path_or_id)
        }
    };
    let raw = core_ui::security::read_text(&candidate, core_ui::security::DESKTOP_LIMIT).ok()?;
    let mut in_main = false;
    let mut label = InlineStr::<24>::new();
    let mut raw_exec = None;
    let mut startup_wm_class = InlineStr::new();
    let mut icon = IconRef::from_str_truncate("application-x-executable");
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_main = t == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            match k.trim() {
                "Name" if label.is_empty() => label = InlineStr::from_str_truncate(v.trim()),
                "Exec" if raw_exec.is_none() => raw_exec = Some(v.trim()),
                "Icon" => icon = InlineStr::from_str_truncate(v.trim()),
                "StartupWMClass" => startup_wm_class = InlineStr::from_str_truncate(v.trim()),
                _ => {}
            }
        }
    }
    let args = core_ui::applications::desktop_exec(
        raw_exec?,
        label.as_str(),
        icon.as_str(),
        Some(&candidate),
    )?;
    let encoded = core_ui::security::encode_command(&args)?;
    let cmd = InlineStr::from_str_truncate(&encoded);
    if cmd.as_str() != encoded {
        return None;
    }
    if label.is_empty() {
        label = InlineStr::from_str_truncate(cmd.as_str());
    }
    let source = candidate.to_str()?;
    let desktop_source = InlineStr::from_str_truncate(source);
    let id = candidate.file_stem()?.to_str()?;
    let desktop_id = InlineStr::from_str_truncate(id);
    // Never retain a truncated path or identity that could match another launcher.
    if desktop_source.as_str() != source || desktop_id.as_str() != id {
        return None;
    }
    Some(QuickLaunchEntry {
        desktop_source,
        desktop_id,
        startup_wm_class,
        label,
        cmd,
        icon,
    })
}

fn parse_quicklaunch(raw: &str) -> ([QuickLaunchEntry; MAX_QUICKLAUNCH], usize) {
    let mut entries = [QuickLaunchEntry {
        desktop_source: InlineStr::new(),
        desktop_id: InlineStr::new(),
        startup_wm_class: InlineStr::new(),
        label: InlineStr::new(),
        cmd: InlineStr::new(),
        icon: InlineStr::new(),
    }; MAX_QUICKLAUNCH];
    let mut len = 0usize;
    for chunk in raw.split(';') {
        let trimmed = chunk.trim();
        if trimmed.is_empty() || len >= MAX_QUICKLAUNCH {
            continue;
        }
        if !trimmed.contains('|') && trimmed.ends_with(".desktop") {
            if let Some(entry) = parse_desktop_quicklaunch(trimmed) {
                entries[len] = entry;
                len += 1;
            }
            continue;
        }
        let mut parts = trimmed.split('|');
        let label = parts.next().unwrap_or("").trim();
        let cmd = parts.next().unwrap_or("").trim();
        let icon = parts.next().unwrap_or("").trim();
        let source = parts.next().unwrap_or("").trim();
        if cmd.is_empty() {
            continue;
        }
        entries[len] = QuickLaunchEntry {
            desktop_source: InlineStr::new(),
            desktop_id: InlineStr::new(),
            startup_wm_class: InlineStr::new(),
            label: InlineStr::from_str_truncate(if label.is_empty() { cmd } else { label }),
            cmd: InlineStr::from_str_truncate(cmd),
            icon: InlineStr::from_str_truncate(if icon.is_empty() {
                "application-x-executable"
            } else {
                icon
            }),
        };
        // Resolve metadata only while loading configuration, never during a frame.
        let source = if source.is_empty() && cmd.ends_with(".desktop") {
            cmd
        } else {
            source
        };
        if !source.is_empty() {
            if let Some(desktop) = parse_desktop_quicklaunch(source) {
                entries[len].desktop_source = desktop.desktop_source;
                entries[len].desktop_id = desktop.desktop_id;
                entries[len].startup_wm_class = desktop.startup_wm_class;
                let saved_icon = entries[len].icon.as_str();
                let broken_saved_path = std::path::Path::new(saved_icon).is_absolute()
                    && !std::path::Path::new(saved_icon).is_file();
                if (saved_icon.is_empty()
                    || saved_icon == "application-x-executable"
                    || broken_saved_path)
                    && !desktop.icon.is_empty()
                {
                    entries[len].icon = desktop.icon;
                }
            }
        }
        len += 1;
    }
    (entries, len)
}

fn serialize_quicklaunch(entries: &[QuickLaunchEntry]) -> InlineStr<4096> {
    let mut out = InlineStr::<4096>::new();
    for (idx, e) in entries.iter().enumerate() {
        if idx > 0 {
            out.push_str_truncate(";");
        }
        out.push_str_truncate(e.label.as_str());
        out.push_str_truncate("|");
        out.push_str_truncate(e.cmd.as_str());
        out.push_str_truncate("|");
        out.push_str_truncate(e.icon.as_str());
        if !e.desktop_source.is_empty() {
            out.push_str_truncate("|");
            out.push_str_truncate(e.desktop_source.as_str());
        }
    }
    out
}

fn persist_quicklaunch(entries: &[QuickLaunchEntry]) {
    let mut cfg = ArenaConfig::load_or_default();
    cfg.quicklaunch = serialize_quicklaunch(entries);
    let _ = cfg.save();
}

fn parse_plugins(raw: &str) -> ([PanelPlugin; MAX_PLUGINS], usize) {
    let mut list = [PanelPlugin::MainMenu; MAX_PLUGINS];
    let mut len = 0usize;
    let legacy_brightness = raw
        .split(',')
        .any(|tok| matches!(tok.trim(), "backlight" | "brightness"));
    for tok in raw.split(',') {
        if len >= MAX_PLUGINS {
            break;
        }
        if let Some(p) = PanelPlugin::from_name(tok) {
            list[len] = p;
            len += 1;
        }
    }
    // Old configurations used a separate brightness applet. Keep its control
    // accessible through quick settings without moving an existing tray.
    if legacy_brightness && !list[..len].contains(&PanelPlugin::Tray) {
        if len == MAX_PLUGINS {
            len -= 1;
        }
        list[len] = PanelPlugin::Tray;
        len += 1;
    }
    if len == 0 {
        list[0] = PanelPlugin::MainMenu;
        list[1] = PanelPlugin::DesktopSwitch;
        list[2] = PanelPlugin::Taskbar;
        list[3] = PanelPlugin::Tray;
        list[4] = PanelPlugin::Clock;
        list[5] = PanelPlugin::Leave;
        len = 6;
    }
    let active = &mut list[..len];
    if !active.contains(&PanelPlugin::KbIndicator) {
        let end = len - usize::from(active.last() == Some(&PanelPlugin::ShowDesktop));
        if let Some(index) = active[..end]
            .iter()
            .position(|&plugin| plugin == PanelPlugin::Screenshot)
        {
            active[index..end].rotate_left(1);
        }
    }
    (list, len)
}

const CHATGPT_TRAY_ICON: &str = "arenade-chatgpt-status";

fn tray_fallback_icon(item_id: &str, title: &str, icon_name: &str) -> &'static str {
    if item_id == "rx-audio" || title.starts_with("Vol") {
        if contains_ascii_ci(title, "mute") || contains_ascii_ci(icon_name, "muted") {
            return "audio-volume-muted";
        }
        if contains_ascii_ci(icon_name, "low") {
            return "audio-volume-low";
        }
        if contains_ascii_ci(icon_name, "medium") {
            return "audio-volume-medium";
        }
        if contains_ascii_ci(icon_name, "high") {
            return "audio-volume-high";
        }
        if let Some(pct) = extract_percent_token(title)
            .and_then(|tok| tok.strip_suffix('%'))
            .and_then(|num| num.parse::<u16>().ok())
        {
            return match pct {
                0 => "audio-volume-muted",
                1..=34 => "audio-volume-low",
                35..=69 => "audio-volume-medium",
                _ => "audio-volume-high",
            };
        }
        return "audio-volume-high";
    }
    if item_id == "rx-net"
        || title.starts_with("WiFi")
        || title.starts_with("Eth")
        || title.starts_with("Net")
    {
        if title.contains("Off") {
            return "network-offline";
        }
        if title.starts_with("Eth") {
            return "network-wired";
        }
        return "network-wireless";
    }
    if item_id == "rx-power" || title.starts_with("Bat") {
        return "battery-good";
    }
    if item_id == "rx-mount" || title.starts_with("USB") {
        return "drive-removable-media";
    }
    if item_id == "rx-clip" || title.starts_with("Portapapeles") || title.starts_with("Clip") {
        return "edit-paste";
    }
    "application-x-executable"
}

fn read_kde_kb_layout() -> Option<InlineStr<8>> {
    let conn = zbus::blocking::Connection::session().ok()?;
    let idx: u32 = conn
        .call_method(
            Some("org.kde.keyboard"),
            "/Layouts",
            Some("org.kde.KeyboardLayouts"),
            "getLayout",
            &(),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let list: Vec<(String, String, String)> = conn
        .call_method(
            Some("org.kde.keyboard"),
            "/Layouts",
            Some("org.kde.KeyboardLayouts"),
            "getLayoutsList",
            &(),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let (layout, _, _) = list.get(idx as usize)?;
    if layout.is_empty() {
        return None;
    }
    Some(InlineStr::from_str_truncate(&layout.to_ascii_uppercase()))
}

#[derive(Clone, Copy, Default)]
pub(crate) struct KeyboardLayout {
    code: InlineStr<16>,
    name: InlineStr<96>,
}

pub(crate) fn keyboard_layouts() -> ([KeyboardLayout; 16], usize, usize) {
    let mut rows = [KeyboardLayout::default(); 16];
    // A desktop service left on the session bus must not override the
    // compositor that owns this Wayland keyboard.
    let native = std::env::var_os("LABWC_PID").is_some() || core_ui::keyboard::cosmic_session();
    let kde = if native {
        None
    } else {
        zbus::blocking::Connection::session().ok()
    };
    if let Some(conn) = kde {
        if let Ok(reply) = conn.call_method(
            Some("org.kde.keyboard"),
            "/Layouts",
            Some("org.kde.KeyboardLayouts"),
            "getLayoutsList",
            &(),
        ) {
            if let Ok(list) = reply.body().deserialize::<Vec<(String, String, String)>>() {
                let len = list.len().min(rows.len());
                for (row, (code, _, name)) in rows.iter_mut().zip(list.iter()) {
                    row.code = InlineStr::from_str_truncate(code);
                    row.name = InlineStr::from_str_truncate(name);
                }
                let selected = conn
                    .call_method(
                        Some("org.kde.keyboard"),
                        "/Layouts",
                        Some("org.kde.KeyboardLayouts"),
                        "getLayout",
                        &(),
                    )
                    .ok()
                    .and_then(|r| r.body().deserialize::<u32>().ok())
                    .unwrap_or(0) as usize;
                if len > 0 {
                    return (rows, len, selected.min(len - 1));
                }
            }
        }
    }
    let cfg = core_ui::keyboard::configured_keyboard();
    let mut len = 0;
    for code in cfg
        .kb_layout
        .as_str()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(16)
    {
        rows[len].code = InlineStr::from_str_truncate(code);
        rows[len].name = InlineStr::from_str_truncate(match code {
            "latam" => "Español — Teclado Latinoamérica",
            "es" => "Español — Teclado España",
            "us" => "Inglés — Teclado Estados Unidos",
            _ => code,
        });
        len += 1;
    }
    let primary = core_ui::keyboard::configured_primary_layout();
    let selected = rows
        .iter()
        .take(len)
        .position(|r| Some(r.code.as_str()) == primary.as_deref())
        .unwrap_or(0);
    (rows, len, selected)
}

pub(crate) fn select_keyboard_layout(index: usize, code: &str) -> bool {
    // A desktop service left on the session bus must not override the
    // compositor that owns this Wayland keyboard.
    let native = std::env::var_os("LABWC_PID").is_some() || core_ui::keyboard::cosmic_session();
    let kde = if native {
        None
    } else {
        zbus::blocking::Connection::session().ok()
    };
    if let Some(conn) = kde {
        if let Ok(reply) = conn.call_method(
            Some("org.kde.keyboard"),
            "/Layouts",
            Some("org.kde.KeyboardLayouts"),
            "setLayout",
            &(index as u32),
        ) {
            if reply.body().deserialize::<bool>().unwrap_or(false) {
                return true;
            }
        }
    }
    if core_ui::keyboard::select_native_layout(index).unwrap_or(false) {
        return true;
    }
    // setxkbmap only changes an X11 keyboard; it cannot change a Wayland seat.
    if std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland") {
        return Command::new("setxkbmap")
            .arg(code)
            .status()
            .is_ok_and(|s| s.success());
    }
    false
}

fn resolve_menu_icon(configured: core_ui::IconRef) -> core_ui::IconRef {
    if configured.as_str() != "distro" {
        return configured;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/share"))
        });
    if let Some(directory) = data.map(|base| base.join("arenade/lock-avatars")) {
        for name in [core_arena::system_avatar_name(), "arenade.png"] {
            let path = directory.join(name);
            if path.is_file() {
                return InlineStr::from_str_truncate(path.to_string_lossy().as_ref());
            }
        }
    }
    InlineStr::from_str_truncate("start-here")
}

struct PanelLayerApp {
    previews: previews::Controller,
    preview_hover: Option<(InlineStr<32>, Instant)>,
    preview_exit: Option<Instant>,
    preview_entered: bool,
    preview_request: Option<PopupRequest>,
    desktop_hover: Option<Instant>,
    desktop_flyout_exit: Option<Instant>,
    desktop_flyout_entered: bool,
    desktop_flyout_request: Option<PopupRequest>,
    desktop_switch_hovered: Option<UiRect>,
    tray: tray::Interaction,
    fluent_caret: InlineStr<192>,
    toplevels: FixedSlotArena<ToplevelSlot, 32>,
    tray_items: FixedSlotArena<TrayItemSlot, 16>,
    tray_rx: mpsc::Receiver<TrayWatcherEvent>,
    tray_waker: Arc<OnceLock<WakeHandle>>,
    dbus_cmd_tx: Option<mpsc::Sender<DbusMenuCmd>>,
    desktop_tx: mpsc::Sender<usize>,
    current_desktop: usize,
    desktop_count: usize,
    labwc_desktops: bool,
    desktop_ids: [InlineStr<64>; MAX_WINDOW_DESKTOPS],
    has_ext_workspace: bool,
    pending_workspace: Option<usize>,
    pending_action: Option<ToplevelActionRequest>,
    pending_show_desktop: Option<bool>,
    show_desktop_active: bool,
    peek_active: bool,
    peek_hovered: bool,
    peek_hover_since: Option<Instant>,
    pending_popup: Option<PopupCommand>,
    popup_state: PanelPopupState,
    keyboard_rows: [KeyboardLayout; 16],
    icon_cache: IconCache,
    task_icons: task_icons::Controller,
    quick_settings: quick_settings::QuickSettings,
    net_menu: net_menu::NetMenu,
    panel_io: panel_io::PanelIoWorker,
    clock_timezones: [LocalTimezone; 8],
    plugins: [PanelPlugin; MAX_PLUGINS],
    plugins_len: usize,
    quicklaunch: [QuickLaunchEntry; MAX_QUICKLAUNCH],
    quicklaunch_len: usize,
    panel_position: InlineStr<16>,
    panel_icon_size: u32,
    panel_locked: bool,
    panel_small_buttons: bool,
    panel_peek: bool,
    panel_badges: bool,
    notify_dnd: bool,
    alert_snooze_icon: InlineStr<192>,
    panel_hidden_tray_icons: InlineStr<1024>,
    panel_taskbar_grouping: TaskbarGrouping,
    combine_tasks: bool,
    panel_menu_icon: core_ui::IconRef,
    panel_menu_show_text: bool,
    clock_show_date: bool,
    clock_config: clock::ClockConfig,
    clock_zone: usize,
    clock_modified: Option<std::time::SystemTime>,
    clock_live: bool,
    clock_canvas: SurfaceCanvas,
    taskbar_current_desktop: bool,
    ql_add_candidates: [QuickLaunchEntry; 14],
    ql_add_len: usize,
    widgets_anchor: UiRect,
    board_widgets: u8,
    widget_menu: Option<network::DisplayMode>,
    catalogue_mode: network::DisplayMode,
    catalogue_target: InlineStr<128>,
    catalogue_network: InlineStr<64>,
    catalogue_scroll: usize,
    left_mode: network::DisplayMode,
    target: InlineStr<128>,
    selected_network: InlineStr<64>,
    stats: SysStatsState,
    stats_rx: Option<mpsc::Receiver<StatsUpdate>>,
    stats_waker: Arc<OnceLock<WakeHandle>>,
    last_clock: (u8, u8, u8),
    tray_dirty: bool,
    dir_menu_path: InlineStr<192>,
    dir_menu_entries: [DirMenuEntry; MAX_DIRMENU_ITEMS],
    dir_menu_len: usize,
    hover_target: Option<(UiRect, InlineStr<64>)>,
    hover_since: Option<Instant>,
    tooltip_open: bool,
    task_rects: [(InlineStr<32>, UiRect); 32],
    task_rects_len: usize,
    app_order: [Option<AppButtonKey>; MAX_MOVABLE_ITEMS],
    app_drag: Option<AppDrag>,
    app_positions: [Option<(AppButtonKey, f32)>; MAX_MOVABLE_ITEMS],
    app_animation_frame: Option<Instant>,
    app_animation_redraw_requested: bool,
    dnd_hover_pos: Option<(f32, f32)>,
    dnd_hover_task: Option<(InlineStr<32>, Instant, bool)>,
    secondary_handled: bool,
}

impl PanelLayerApp {
    fn new(tray_rx: mpsc::Receiver<TrayWatcherEvent>) -> Self {
        let (desktop_tx, _desktop_rx) = mpsc::channel();
        Self::with_workers(
            tray_rx,
            Arc::new(OnceLock::new()),
            desktop_tx,
            None,
            &ArenaConfig::default(),
            false,
        )
    }

    #[cfg(test)]
    fn with_pager(
        tray_rx: mpsc::Receiver<TrayWatcherEvent>,
        desktop_tx: mpsc::Sender<usize>,
    ) -> Self {
        Self::with_workers(
            tray_rx,
            Arc::new(OnceLock::new()),
            desktop_tx,
            None,
            &ArenaConfig::default(),
            false,
        )
    }

    fn with_workers(
        tray_rx: mpsc::Receiver<TrayWatcherEvent>,
        tray_waker: Arc<OnceLock<WakeHandle>>,
        desktop_tx: mpsc::Sender<usize>,
        dbus_cmd_tx: Option<mpsc::Sender<DbusMenuCmd>>,
        cfg: &ArenaConfig,
        live_system: bool,
    ) -> Self {
        let (plugins, plugins_len) = parse_plugins(cfg.panel_plugins.as_str());
        let (quicklaunch, quicklaunch_len) = parse_quicklaunch(cfg.quicklaunch.as_str());
        let stats_waker = Arc::new(OnceLock::<WakeHandle>::new());
        Self {
            toplevels: FixedSlotArena::new(),
            tray_items: {
                let mut items = FixedSlotArena::new();
                Self::sync_screenshot_tray(&mut items, &plugins[..plugins_len]);
                items
            },
            tray_rx,
            tray_waker,
            dbus_cmd_tx,
            desktop_tx,
            current_desktop: 0,
            desktop_count: 4,
            labwc_desktops: desktops::labwc_session(),
            desktop_ids: [InlineStr::new(); MAX_WINDOW_DESKTOPS],
            has_ext_workspace: false,
            pending_workspace: None,
            pending_action: None,
            pending_show_desktop: None,
            show_desktop_active: false,
            peek_active: false,
            peek_hovered: false,
            peek_hover_since: None,
            pending_popup: None,
            popup_state: PanelPopupState::None,
            keyboard_rows: [KeyboardLayout::default(); 16],
            icon_cache: if live_system {
                IconCache::new_background(cfg.effective_panel_icon_theme())
            } else {
                IconCache::new(cfg.effective_panel_icon_theme())
            },
            task_icons: task_icons::Controller::new(live_system),
            quick_settings: quick_settings::QuickSettings::new(live_system),
            net_menu: net_menu::NetMenu::new(live_system),
            panel_io: panel_io::PanelIoWorker::new(live_system),
            clock_timezones: std::array::from_fn(|_| LocalTimezone::load_system()),
            plugins,
            plugins_len,
            quicklaunch,
            quicklaunch_len,
            panel_position: cfg.panel_position,
            panel_icon_size: cfg.panel_icon_size,
            panel_locked: cfg.panel_locked,
            panel_small_buttons: cfg.panel_small_buttons,
            panel_peek: cfg.panel_peek,
            panel_badges: cfg.panel_badges,
            notify_dnd: cfg.notify_dnd,
            alert_snooze_icon: resolve_alert_snooze_icon(),
            panel_hidden_tray_icons: cfg.panel_hidden_tray_icons,
            panel_taskbar_grouping: cfg.panel_taskbar_grouping,
            combine_tasks: true,
            panel_menu_icon: resolve_menu_icon(cfg.panel_menu_icon),
            panel_menu_show_text: cfg.panel_menu_show_text,
            clock_show_date: cfg.panel_clock_show_date,
            clock_config: clock::ClockConfig::default(),
            clock_zone: 0,
            clock_modified: None,
            clock_live: live_system,
            clock_canvas: SurfaceCanvas::new(320, 64).expect("clock canvas"),
            taskbar_current_desktop: cfg.panel_taskbar_current_desktop,
            ql_add_candidates: [QuickLaunchEntry {
                desktop_source: InlineStr::new(),
                desktop_id: InlineStr::new(),
                startup_wm_class: InlineStr::new(),
                label: InlineStr::new(),
                cmd: InlineStr::new(),
                icon: InlineStr::new(),
            }; 14],
            ql_add_len: 0,
            last_clock: (99, 99, 99),
            tray_dirty: false,
            widgets_anchor: UiRect::new(0.0, 0.0, 1.0, PANEL_HEIGHT as f32),
            board_widgets: if live_system {
                network::load_widgets()
            } else {
                7
            },
            widget_menu: None,
            catalogue_mode: network::DisplayMode::Cpu,
            catalogue_target: InlineStr::new(),
            catalogue_network: InlineStr::new(),
            catalogue_scroll: 0,
            left_mode: if live_system {
                network::load_mode()
            } else {
                network::DisplayMode::Cpu
            },
            target: network::load_target(),
            selected_network: network::load_selection(),
            stats: SysStatsState::new(false),
            stats_rx: if live_system {
                let (tx, rx) = mpsc::sync_channel(1);
                let worker_waker = Arc::clone(&stats_waker);
                std::thread::spawn(move || {
                    let mut state = SysStatsState::new(true);
                    let mut last_sent: Option<SysStatsState> = None;
                    let mut last_clock_modified: Option<std::time::SystemTime> = None;
                    let mut clock_initialized = false;
                    loop {
                        state.poll_if_due();
                        state.target = network::load_target();
                        state.networks = network::Snapshot::read();
                        let modified = clock::ClockConfig::path()
                            .and_then(|p| std::fs::metadata(p).ok())
                            .and_then(|m| m.modified().ok());
                        let clock_update = if !clock_initialized || modified != last_clock_modified
                        {
                            Some((clock::ClockConfig::load(), modified))
                        } else {
                            None
                        };
                        let stats_changed = last_sent
                            .as_ref()
                            .is_none_or(|prev| state.changed_from(prev));
                        if stats_changed || clock_update.is_some() {
                            let had_clock = clock_update.is_some();
                            match tx.try_send(StatsUpdate {
                                stats: state.clone(),
                                clock_config: clock_update,
                            }) {
                                Ok(()) => {
                                    last_sent = Some(state.clone());
                                    if had_clock {
                                        clock_initialized = true;
                                        last_clock_modified = modified;
                                    }
                                    if let Some(w) = worker_waker.get() {
                                        w.wake();
                                    }
                                }
                                Err(mpsc::TrySendError::Full(_)) => {}
                                Err(mpsc::TrySendError::Disconnected(_)) => break,
                            }
                        }
                        std::thread::sleep(Duration::from_millis(1500));
                    }
                });
                Some(rx)
            } else {
                None
            },
            stats_waker,
            dir_menu_path: InlineStr::from_str_truncate(
                &std::env::var("HOME").unwrap_or_else(|_| "/".to_string()),
            ),
            dir_menu_entries: [DirMenuEntry::default(); MAX_DIRMENU_ITEMS],
            dir_menu_len: 0,
            previews: previews::Controller::new(live_system),
            preview_hover: None,
            preview_exit: None,
            preview_entered: false,
            preview_request: None,
            desktop_hover: None,
            desktop_flyout_exit: None,
            desktop_flyout_entered: false,
            desktop_flyout_request: None,
            desktop_switch_hovered: None,
            tray: tray::Interaction::new(),
            fluent_caret: {
                let base = std::env::var_os("XDG_DATA_HOME")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|h| std::path::PathBuf::from(h).join(".local/share"))
                    })
                    .unwrap_or_else(|| std::path::PathBuf::from("/usr/share"));
                InlineStr::from_str_truncate(
                    base.join("arenade/menu-icons/chevron_up_24_regular.svg")
                        .to_string_lossy()
                        .as_ref(),
                )
            },
            hover_target: None,
            hover_since: None,
            tooltip_open: false,
            task_rects: [(InlineStr::new(), UiRect::new(0.0, 0.0, 0.0, 0.0)); 32],
            task_rects_len: 0,
            app_order: [None; MAX_MOVABLE_ITEMS],
            app_drag: None,
            app_positions: [None; MAX_MOVABLE_ITEMS],
            app_animation_frame: None,
            app_animation_redraw_requested: false,
            dnd_hover_pos: None,
            dnd_hover_task: None,
            secondary_handled: false,
        }
    }

    fn open_previews(&mut self, group: AppGroup, rect: UiRect, span: u32) {
        let limit = ((span / previews::CARD_WIDTH) as usize).clamp(1, previews::MAX_VISIBLE);
        let count = self
            .toplevels
            .iter()
            .filter(|(_, w)| group.matches(w))
            .count();
        self.preview_exit = None;
        self.preview_entered = false;
        self.tooltip_open = false;
        self.popup_state = PanelPopupState::Previews {
            group,
            page: 0,
            limit,
        };
        let anchor_rect = match self.panel_position.as_str() {
            "top" => UiRect::new(rect.x, 0.0, rect.w, rect.h + 8.0),
            "left" | "right" => rect,
            _ => UiRect::new(rect.x, 0.0, rect.w, rect.h),
        };
        let request = PopupRequest {
            anchor_rect,
            width: previews::CARD_WIDTH * count.clamp(1, limit) as u32,
            height: 164,
            gravity: self.bubble_gravity(),
            grab: false,
        };
        self.preview_request = Some(request);
        self.pending_popup = Some(PopupCommand::Open(request));
    }

    fn update_preview_layout(&mut self) {
        let PanelPopupState::Previews { group, limit, .. } = self.popup_state else {
            return;
        };
        let count = self
            .toplevels
            .iter()
            .filter(|(_, win)| group.matches(win))
            .count();
        if count == 0 {
            self.on_popup_closed();
            self.pending_popup = Some(PopupCommand::Close);
            return;
        }
        let Some(mut request) = self.preview_request else {
            return;
        };
        request.width = previews::CARD_WIDTH * count.min(limit) as u32;
        if let Some((_, rect)) = self.task_rects[..self.task_rects_len]
            .iter()
            .find(|(id, _)| {
                self.toplevels
                    .iter()
                    .any(|(_, win)| win.id == *id && group.matches(win))
            })
        {
            request.anchor_rect.x = rect.x;
            request.anchor_rect.w = rect.w;
            if matches!(self.panel_position.as_str(), "left" | "right") {
                request.anchor_rect.y = rect.y;
                request.anchor_rect.h = rect.h;
            }
        }
        if self.preview_request != Some(request) {
            self.preview_request = Some(request);
            self.pending_popup = Some(PopupCommand::Open(request));
        }
    }

    fn request_desktop_creation(&self) {
        let request = if self.labwc_desktops {
            MAX_WINDOW_DESKTOPS + self.desktop_count + 1
        } else {
            CREATE_KWIN_DESKTOP
        };
        let _ = self.desktop_tx.send(request);
    }

    fn desktop_flyout_tiles(&self) -> (usize, bool) {
        let can_create = (self.stats.kwin_overview || self.labwc_desktops)
            && self.desktop_count < MAX_WINDOW_DESKTOPS;
        (self.desktop_count + usize::from(can_create), can_create)
    }

    fn desktop_flyout_width(visible_tiles: usize) -> u32 {
        let n = visible_tiles.max(1) as f32;
        (2.0 * DESKTOP_FLYOUT_PAD + n * DESKTOP_FLYOUT_CARD_W + (n - 1.0) * DESKTOP_FLYOUT_GAP)
            .round() as u32
    }

    fn desktop_flyout_limit(span: u32) -> usize {
        let usable = span.saturating_sub((2.0 * DESKTOP_FLYOUT_PAD) as u32) as f32;
        let step = DESKTOP_FLYOUT_CARD_W + DESKTOP_FLYOUT_GAP;
        (((usable + DESKTOP_FLYOUT_GAP) / step).floor() as usize).clamp(1, MAX_WINDOW_DESKTOPS + 1)
    }

    fn open_desktop_flyout(&mut self, rect: UiRect, span: u32) {
        let limit = Self::desktop_flyout_limit(span);
        let (tiles, _) = self.desktop_flyout_tiles();
        self.desktop_flyout_exit = None;
        self.desktop_flyout_entered = false;
        self.tooltip_open = false;
        self.preview_hover = None;
        self.preview_exit = None;
        self.popup_state = PanelPopupState::DesktopFlyout { page: 0, limit };
        let request = PopupRequest {
            anchor_rect: self.net_menu_anchor(rect),
            width: Self::desktop_flyout_width(tiles.min(limit)),
            height: DESKTOP_FLYOUT_HEIGHT,
            gravity: self.bubble_gravity(),
            grab: false,
        };
        self.desktop_flyout_request = Some(request);
        self.pending_popup = Some(PopupCommand::Open(request));
    }

    fn update_desktop_flyout_layout(&mut self) {
        let PanelPopupState::DesktopFlyout { limit, .. } = self.popup_state else {
            return;
        };
        let Some(mut request) = self.desktop_flyout_request else {
            return;
        };
        let (tiles, _) = self.desktop_flyout_tiles();
        request.width = Self::desktop_flyout_width(tiles.min(limit));
        if self.desktop_flyout_request != Some(request) {
            self.desktop_flyout_request = Some(request);
            self.pending_popup = Some(PopupCommand::Open(request));
        }
    }

    fn bubble_gravity(&self) -> PopupGravity {
        match self.panel_position.as_str() {
            "top" => PopupGravity::Bottom,
            "left" => PopupGravity::Right,
            "right" => PopupGravity::Left,
            _ => PopupGravity::Top,
        }
    }

    fn hidden_tray_request(&self, mut rect: UiRect, grab: bool) -> PopupRequest {
        // Keep an 8 px gap from the panel edge, independent of icon padding.
        match self.panel_position.as_str() {
            "top" => rect.y = self.tray.bar_height() + 8.0 - rect.h,
            "left" => rect.x = self.tray.bar_width() + 8.0 - rect.w,
            "right" => rect.x = -8.0,
            _ => rect.y = -8.0,
        }
        PopupRequest {
            anchor_rect: rect,
            width: 192,
            height: 264,
            gravity: self.bubble_gravity(),
            grab,
        }
    }

    fn net_menu_anchor(&self, mut rect: UiRect) -> UiRect {
        // Keep an 8 px gap from the panel edge, matching hidden_tray_request.
        match self.panel_position.as_str() {
            "top" => rect.y = self.tray.bar_height() + 8.0 - rect.h,
            "left" => rect.x = self.tray.bar_width() + 8.0 - rect.w,
            "right" => rect.x = -8.0,
            _ => rect.y = -8.0,
        }
        rect
    }

    fn tray_menu_anchor(&self, chip_r: UiRect) -> UiRect {
        if !matches!(self.popup_state, PanelPopupState::HiddenTray) {
            return chip_r;
        }
        let mut parent_r = self.tray.popup_rect_to_parent(chip_r);
        let max_x = (self.tray.bar_width() - parent_r.w).max(0.0);
        let max_y = (self.tray.bar_height() - parent_r.h).max(0.0);
        parent_r.x = parent_r.x.clamp(0.0, max_x);
        parent_r.y = parent_r.y.clamp(0.0, max_y);
        self.net_menu_anchor(parent_r)
    }

    fn tray_item_hideable(item_id: &str) -> bool {
        !item_id.is_empty() && !matches!(item_id, "rx-audio" | "rx-net")
    }

    fn tray_menu_popup_height(len: usize, hideable: bool, items: &[DbusMenuEntry]) -> u32 {
        // Match PopupMenuWidget: 5 px shadow + 6 px padding per edge.
        let mut popup_h = 22.0_f32;
        if len > 0 {
            for entry in &items[..len] {
                popup_h += if entry.is_separator { 8.0 } else { 28.0 };
            }
        } else {
            popup_h += 28.0;
        }
        if hideable {
            popup_h += 8.0 + 28.0;
        }
        (popup_h.round() as u32).max(34)
    }

    fn open_tray_context_menu(&mut self, slot: SlotId, tray: TrayItemSlot, anchor_rect: UiRect) {
        let hideable = Self::tray_item_hideable(tray.item_id.as_str());
        let height = Self::tray_menu_popup_height(0, hideable, &[]);
        self.popup_state = PanelPopupState::TrayDbusMenu {
            bus_name: InlineStr::new(),
            menu_path: InlineStr::new(),
            slot,
            service: tray.service,
            item_id: tray.item_id,
            items: Box::new([DbusMenuEntry::default(); MAX_DBUSMENU_ITEMS]),
            len: 0,
        };
        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
            anchor_rect,
            width: 280,
            height,
            gravity: self.bubble_gravity(),
            grab: true,
        }));
    }

    fn quick_settings_request(&self, mut anchor: UiRect) -> PopupCommand {
        // Anchor to the clicked tray button, preserving the gap from the panel.
        match self.panel_position.as_str() {
            "top" => anchor.y = self.tray.bar_height() + 12.0 - anchor.h,
            "left" => anchor.x = self.tray.bar_width() + 12.0 - anchor.w,
            "right" => anchor.x = -12.0,
            _ => anchor.y = -12.0,
        }
        quick_settings::QuickSettings::request(anchor, self.bubble_gravity())
    }

    fn sync_screenshot_tray(items: &mut FixedSlotArena<TrayItemSlot, 16>, plugins: &[PanelPlugin]) {
        let existing = items
            .iter()
            .find(|(_, item)| item.item_id.as_str() == "rx-shot")
            .map(|(slot, _)| slot);
        let enabled =
            plugins.contains(&PanelPlugin::Tray) && plugins.contains(&PanelPlugin::Screenshot);
        if enabled && existing.is_none() {
            let _ = items.insert(TrayItemSlot {
                service: InlineStr::from_str_truncate("rx-shot"),
                item_id: InlineStr::from_str_truncate("rx-shot"),
                title: InlineStr::from_str_truncate("Recortes"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            });
        } else if !enabled {
            if let Some(slot) = existing {
                let _ = items.remove(slot);
            }
        }
    }

    fn set_tray_hidden(&mut self, slot: SlotId, hidden: bool) {
        let Some(item) = self.tray_items.get(slot) else {
            return;
        };
        let id = item.item_id;
        if id.is_empty() || matches!(id.as_str(), "rx-audio" | "rx-net") {
            return;
        }
        if settings::toggle_list(
            &mut self.panel_hidden_tray_icons,
            |entry| entry == id.as_str(),
            id.as_str(),
            hidden,
        ) {
            if let Some(tx) = &self.dbus_cmd_tx {
                let _ = tx.send(DbusMenuCmd::SaveHiddenTray { id, hidden });
            }
        }
    }

    fn apply_tray_outcome(&mut self, outcome: tray::Outcome) {
        if let Some((slot, hidden)) = outcome.visibility {
            self.set_tray_hidden(slot, hidden);
        }
        if outcome.close {
            self.popup_state = PanelPopupState::None;
            self.pending_popup = Some(PopupCommand::Close);
        }
    }

    fn hit_test_taskbar(&self, px: f32, py: f32) -> Option<InlineStr<32>> {
        self.task_rects[..self.task_rects_len]
            .iter()
            .find(|(_, rect)| rect.contains(px, py))
            .map(|(id, _)| *id)
    }

    fn update_dnd_hover_task(&mut self, px: f32, py: f32) {
        if let Some(win_id) = self.hit_test_taskbar(px, py) {
            if !self.dnd_hover_task.is_some_and(|(cur, _, _)| cur == win_id) {
                self.dnd_hover_task = Some((win_id, Instant::now(), false));
            }
        } else {
            self.dnd_hover_task = None;
        }
    }

    fn check_dnd_hover_timer(&mut self) -> bool {
        let Some((win_id, since, ref mut already_activated)) = self.dnd_hover_task else {
            return false;
        };
        if !*already_activated && since.elapsed() >= DND_ACTIVATE_DELAY {
            *already_activated = true;
            self.pending_action = Some(ToplevelActionRequest {
                id: win_id,
                action: ToplevelAction::Activate,
            });
            return true;
        }
        false
    }

    fn clear_dnd_hover(&mut self) {
        self.dnd_hover_pos = None;
        self.dnd_hover_task = None;
    }

    fn load_ql_add_candidates(&mut self) {
        let (candidates, len) = collect_ql_add_candidates();
        self.ql_add_candidates = candidates;
        self.ql_add_len = len;
    }

    fn load_dir_menu(&mut self, dir: &str) {
        self.dir_menu_path = InlineStr::from_str_truncate(dir);
        let (entries, len) = collect_dir_menu(dir);
        self.dir_menu_entries = entries;
        self.dir_menu_len = len;
    }

    fn apply_stats_update(&mut self, update: StatsUpdate) -> bool {
        let snapshot = update.stats;
        let mut changed = self.stats.changed_from(&snapshot);
        if !matches!(self.popup_state, PanelPopupState::LeftIndicatorMenu) {
            self.target = snapshot.target;
        }
        self.stats = snapshot;
        if let Some((cfg, modified)) = update.clock_config {
            self.clock_modified = modified;
            self.clock_config = cfg;
            self.clock_zone = self.clock_config.default;
            for i in 0..self.clock_config.len {
                self.clock_timezones[i] = self.clock_config.timezone(i);
            }
            changed = true;
        }
        changed
    }

    fn poll_stats(&mut self) -> bool {
        let mut changed = false;
        let mut pending = [None, None];
        let mut count = 0;
        if let Some(rx) = &self.stats_rx {
            while let Ok(update) = rx.try_recv() {
                if count < pending.len() {
                    pending[count] = Some(update);
                    count += 1;
                } else {
                    pending[count - 1] = Some(update);
                }
            }
        }
        for update in pending.into_iter().flatten() {
            changed |= self.apply_stats_update(update);
        }
        changed
    }

    fn poll_panel_io(&mut self) -> bool {
        let mut changed = false;
        while let Some(resp) = self.panel_io.try_recv() {
            match resp {
                panel_io::Response::DirMenuLoaded {
                    generation,
                    dir,
                    entries,
                    len,
                    open_popup,
                } => {
                    if generation != self.panel_io.dir_gen {
                        continue;
                    }
                    if let Some(req) = open_popup {
                        if !matches!(self.popup_state, PanelPopupState::None) {
                            continue;
                        }
                        self.dir_menu_path = dir;
                        self.dir_menu_entries = *entries;
                        self.dir_menu_len = len;
                        self.popup_state = PanelPopupState::DirectoryMenu;
                        self.pending_popup = Some(PopupCommand::Open(req));
                        changed = true;
                    } else if matches!(self.popup_state, PanelPopupState::DirectoryMenu) {
                        self.dir_menu_path = dir;
                        self.dir_menu_entries = *entries;
                        self.dir_menu_len = len;
                        changed = true;
                    }
                }
                panel_io::Response::QuickLaunchCandidatesLoaded {
                    generation,
                    candidates,
                    len,
                    mut open_popup,
                } => {
                    if generation != self.panel_io.ql_gen
                        || !matches!(self.popup_state, PanelPopupState::None)
                    {
                        continue;
                    }
                    self.ql_add_candidates = *candidates;
                    self.ql_add_len = len;
                    open_popup.height = ((len.max(1) as u32) * 28 + 12).min(410);
                    self.popup_state = PanelPopupState::QuickLaunchAdd;
                    self.pending_popup = Some(PopupCommand::Open(open_popup));
                    changed = true;
                }
                panel_io::Response::KeyboardLayoutsLoaded {
                    generation,
                    rows,
                    len,
                    selected,
                    mut open_popup,
                } => {
                    if generation != self.panel_io.kb_list_gen
                        || !matches!(self.popup_state, PanelPopupState::None)
                    {
                        continue;
                    }
                    self.keyboard_rows = *rows;
                    open_popup.height = (len.max(1) as u32 * 60) + 68;
                    self.popup_state = PanelPopupState::Keyboard {
                        len,
                        selected,
                        failed: false,
                    };
                    self.pending_popup = Some(PopupCommand::Open(open_popup));
                    changed = true;
                }
                panel_io::Response::KeyboardLayoutSelected {
                    generation,
                    code,
                    ok,
                } => {
                    if generation != self.panel_io.kb_select_gen {
                        continue;
                    }
                    if ok {
                        self.stats.kb_layout = code;
                        if matches!(self.popup_state, PanelPopupState::Keyboard { .. }) {
                            self.popup_state = PanelPopupState::None;
                            self.pending_popup = Some(PopupCommand::Close);
                        }
                        changed = true;
                    } else if let PanelPopupState::Keyboard { failed, .. } = &mut self.popup_state {
                        *failed = true;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn refresh_clock(&mut self) -> bool {
        let shows_seconds = self.clock_config.shows_seconds();
        let (h, m, s) = self.clock_timezones[self.clock_zone].now_local_hms();
        let key = (h, m, if shows_seconds { s } else { 0 });
        let changed = self.plugins[..self.plugins_len].contains(&PanelPlugin::Clock)
            && self.last_clock != key;
        self.last_clock = key;
        changed
    }

    fn next_clock_timeout(&self) -> Option<Duration> {
        if !self.clock_live || !self.plugins[..self.plugins_len].contains(&PanelPlugin::Clock) {
            return None;
        }
        let subsec_nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        let rem_nanos = 1_000_000_000u32.saturating_sub(subsec_nanos);
        let timeout = if self.clock_config.shows_seconds() {
            Duration::from_nanos(u64::from(rem_nanos))
        } else {
            let (_, _, sec) = self.clock_timezones[self.clock_zone].now_local_hms();
            let rem_secs = 59u64.saturating_sub(u64::from(sec % 60));
            Duration::from_secs(rem_secs) + Duration::from_nanos(u64::from(rem_nanos))
        };
        Some(timeout.max(Duration::from_millis(1)))
    }

    fn prime_active_preview(&mut self) {
        if let Some((_, win)) = self
            .toplevels
            .iter()
            .find(|(_, win)| win.active && !win.minimized)
        {
            self.previews.prime(preview_target(win));
        } else {
            self.previews.pause_background();
        }
    }

    fn drain_tray_events(&mut self) {
        while let Ok(event) = self.tray_rx.try_recv() {
            self.tray_dirty = true;
            match event {
                TrayWatcherEvent::Upsert(item) => {
                    let item = *item;
                    if item.item_id.as_str() == "rx-audio" {
                        self.quick_settings.refresh_audio();
                    }
                    let mut updated = false;
                    for (_, existing) in self.tray_items.iter_mut() {
                        if existing.service == item.service {
                            existing.item_id = item.item_id;
                            existing.title = item.title;
                            existing.icon_name = item.icon_name;
                            existing.menu_path = item.menu_path;
                            updated = true;
                            break;
                        }
                    }
                    if !updated {
                        let _ = self.tray_items.insert(item);
                    }
                }
                TrayWatcherEvent::UpsertPixmap {
                    service,
                    width,
                    height,
                    argb_be,
                } => {
                    let mut key = InlineStr::<96>::from_str_truncate("sni:");
                    key.push_str_truncate(service.as_str());
                    self.icon_cache
                        .insert_sni_pixmap(key.as_str(), width, height, &argb_be, 22);
                }
                TrayWatcherEvent::DbusMenuReady {
                    bus_name,
                    menu_path,
                    anchor_rect,
                    slot,
                    service,
                    item_id,
                    open_fallback_menu,
                    items,
                    len,
                } => {
                    if len == 0 && !open_fallback_menu {
                        if let Some(ref tx) = self.dbus_cmd_tx {
                            let _ = tx.send(DbusMenuCmd::ActivateSni { service });
                        }
                    } else {
                        let hideable = Self::tray_item_hideable(item_id.as_str());
                        let height = Self::tray_menu_popup_height(len, hideable, &items[..]);
                        self.popup_state = PanelPopupState::TrayDbusMenu {
                            bus_name,
                            menu_path,
                            slot,
                            service,
                            item_id,
                            items,
                            len,
                        };
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect,
                            width: 280,
                            height,
                            gravity: self.bubble_gravity(),
                            grab: true,
                        }));
                    }
                }
                TrayWatcherEvent::Remove(service) => {
                    let found = self
                        .tray_items
                        .iter()
                        .find(|(_, existing)| existing.service == service)
                        .map(|(sid, _)| sid);
                    if let Some(sid) = found {
                        let _ = self.tray_items.remove(sid);
                    }
                }
                TrayWatcherEvent::DesktopState {
                    current,
                    count,
                    ids,
                } => {
                    self.desktop_ids = *ids;
                    if !self.has_ext_workspace {
                        self.desktop_count = count.clamp(1, MAX_WINDOW_DESKTOPS);
                        self.current_desktop = current.min(self.desktop_count - 1);
                    }
                    self.update_desktop_flyout_layout();
                }
                TrayWatcherEvent::ReloadConfig => {}
            }
        }
    }

    fn request_desktop_switch(&mut self, idx: usize) {
        self.current_desktop = idx;
        if self.has_ext_workspace {
            self.pending_workspace = Some(idx);
        } else {
            let _ = self.desktop_tx.send(idx);
        }
    }
    fn popup_gravity(&self) -> PopupGravity {
        match self.panel_position.as_str() {
            "top" => PopupGravity::BottomLeft,
            "left" => PopupGravity::BottomRight,
            "right" => PopupGravity::BottomLeft,
            _ => PopupGravity::TopLeft,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn alloc_plugin_rect(
        from_end: bool,
        sz: f32,
        start_cur: &mut f32,
        end_cur: &mut f32,
        min_bound: f32,
        is_vertical: bool,
        pad: f32,
        item_w: f32,
        item_h: f32,
    ) -> Option<UiRect> {
        if from_end {
            if *end_cur - sz < min_bound {
                return None;
            }
            *end_cur -= sz;
            let r = if is_vertical {
                UiRect::new(pad, *end_cur, item_w, sz)
            } else {
                UiRect::new(*end_cur, pad, sz, item_h)
            };
            *end_cur -= pad;
            Some(r)
        } else {
            let r = if is_vertical {
                UiRect::new(pad, *start_cur, item_w, sz)
            } else {
                UiRect::new(*start_cur, pad, sz, item_h)
            };
            *start_cur += sz + pad;
            Some(r)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_plugin_item(
        &mut self,
        plugin_index: usize,
        from_end: bool,
        start_cur: &mut f32,
        end_cur: &mut f32,
        min_bound: f32,
        is_vertical: bool,
        pad: f32,
        item_w: f32,
        item_h: f32,
        gravity: PopupGravity,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        frame_hover: &mut Option<(UiRect, InlineStr<64>)>,
        app_slots: &mut ArenaVec<'_, (AppButton, UiRect)>,
        status_slots: &mut ArenaVec<'_, (AppButton, UiRect)>,
    ) {
        let plugin = self.plugins[plugin_index];
        match plugin {
            PanelPlugin::MainMenu => {
                let show_txt = !is_vertical && self.panel_menu_show_text;
                let sz = if is_vertical {
                    32.0
                } else if show_txt {
                    84.0
                } else {
                    44.0
                };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered && input.pointer_pressed {
                    canvas.fill_rounded_rect(r, 5.0, theme.bg_active);
                } else if hovered {
                    canvas.fill_rounded_rect(r, 5.0, theme.bg_hover);
                }
                let icon_sz = (self.panel_icon_size as f32).min(r.h - 4.0);
                let icon_x = if show_txt {
                    r.x + 5.0
                } else {
                    r.x + (r.w - icon_sz) * 0.5
                };
                let icon_r = UiRect::new(icon_x, r.y + (r.h - icon_sz) * 0.5, icon_sz, icon_sz);
                let drew = self.icon_cache.draw_icon(
                    canvas,
                    self.panel_menu_icon.as_str(),
                    icon_r,
                    theme.text_primary,
                );
                if show_txt {
                    let txt_r = if drew {
                        UiRect::new(icon_r.x + icon_sz + 2.0, r.y, r.w - icon_sz - 10.0, r.h)
                    } else {
                        r.inset(4.0)
                    };
                    canvas.draw_text_aligned(
                        text,
                        "Arena",
                        txt_r,
                        theme.text_primary,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                if hovered {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Menú de aplicaciones")));
                }
                if hovered && input.pointer_just_released {
                    spawn_sibling("rx-menu");
                }
            }
            PanelPlugin::QuickLaunch => {
                for step in 0..self.quicklaunch_len {
                    let q_idx = if from_end {
                        self.quicklaunch_len - 1 - step
                    } else {
                        step
                    };
                    let sz = if self.panel_small_buttons { 30.0 } else { 44.0 };
                    let Some(r) = Self::alloc_plugin_rect(
                        from_end,
                        sz,
                        start_cur,
                        end_cur,
                        min_bound,
                        is_vertical,
                        pad,
                        item_w,
                        item_h,
                    ) else {
                        break;
                    };
                    app_slots.push((AppButton::Pinned(q_idx), r));
                }
            }
            PanelPlugin::DesktopSwitch => {
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    40.0,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                }
                let size = (self.panel_icon_size as f32).min(r.w - 4.0).min(r.h - 4.0);
                let icon = UiRect::new(
                    r.x + (r.w - size) * 0.5,
                    r.y + (r.h - size) * 0.5,
                    size,
                    size,
                );
                if !self.icon_cache.draw_icon(
                    canvas,
                    "arenade-workspace-overview",
                    icon,
                    theme.text_primary,
                ) {
                    let screen = UiRect::new(r.x + 4.0, r.y + (r.h - 26.0) * 0.5, r.w - 8.0, 23.0);
                    canvas.fill_rounded_rect(screen, 2.0, theme.text_primary);
                    canvas.fill_rect(
                        UiRect::new(
                            screen.x + 2.0,
                            screen.y + 2.0,
                            screen.w - 4.0,
                            screen.h - 5.0,
                        ),
                        theme.bg_panel,
                    );
                    canvas.fill_rect(
                        UiRect::new(r.x + r.w * 0.5 - 2.0, screen.y + 23.0, 4.0, 3.0),
                        theme.text_primary,
                    );
                    canvas.fill_rect(
                        UiRect::new(r.x + r.w * 0.5 - 8.0, screen.y + 26.0, 16.0, 2.0),
                        theme.text_primary,
                    );
                }
                let clicked = hovered && input.pointer_just_released;
                if hovered && !input.pointer_left {
                    self.desktop_switch_hovered = Some(r);
                }
                if r.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y != 0.0
                {
                    let count = self.desktop_count.max(1);
                    let step = if input.scroll_delta_y > 0.0 { 1 } else { -1 };
                    let next =
                        (self.current_desktop as isize + step).rem_euclid(count as isize) as usize;
                    self.request_desktop_switch(next);
                }
                if clicked {
                    self.desktop_hover = None;
                    self.desktop_flyout_exit = None;
                    self.desktop_flyout_entered = false;
                    self.desktop_flyout_request = None;
                    self.popup_state = PanelPopupState::Overview { page: 0 };
                    self.pending_popup = Some(if self.stats.kwin_overview {
                        PopupCommand::OpenWorkArea
                    } else {
                        PopupCommand::Open(PopupRequest {
                            anchor_rect: r,
                            width: canvas.width().saturating_sub(32).clamp(600, 1280),
                            height: (canvas.width() / 2).clamp(420, 620),
                            gravity,
                            grab: true,
                        })
                    });
                }
            }

            PanelPlugin::Screenshot
                if self.plugins[..self.plugins_len].contains(&PanelPlugin::Tray) => {}
            PanelPlugin::DirectoryMenu
            | PanelPlugin::DesktopFiles
            | PanelPlugin::Address
            | PanelPlugin::SearchIcon
            | PanelPlugin::SearchBox
            | PanelPlugin::Screenshot => {
                let sz = if !is_vertical
                    && matches!(plugin, PanelPlugin::SearchBox | PanelPlugin::Address)
                {
                    132.0
                } else if plugin == PanelPlugin::Screenshot {
                    SCREENSHOT_BUTTON_SPAN
                } else {
                    30.0
                };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::Leave => {
                let sz = if is_vertical { 28.0 } else { 30.0 };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::ShowDesktop => {
                let sz = 14.0;
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                // Keep the full hit area, with only a quiet edge marker at rest.
                if hovered || self.show_desktop_active || self.peek_active {
                    canvas.fill_rect(
                        r,
                        with_alpha(theme.text_primary, if hovered { 20 } else { 12 }),
                    );
                }
                let separator = if is_vertical {
                    UiRect::new(r.x + 4.0, r.y, (r.w - 8.0).max(1.0), 1.0)
                } else {
                    UiRect::new(r.x, r.y + 4.0, 1.0, (r.h - 8.0).max(1.0))
                };
                canvas.fill_rect(
                    separator,
                    with_alpha(theme.text_primary, if hovered { 70 } else { 45 }),
                );
                let clicked = hovered && input.pointer_just_released;
                if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Mostrar escritorio")));
                }
                self.peek_hovered |= hovered && !input.pointer_left;
                if self.peek_hovered
                    && self.panel_peek
                    && !clicked
                    && !self.show_desktop_active
                    && matches!(
                        self.popup_state,
                        PanelPopupState::None | PanelPopupState::Tooltip { .. }
                    )
                {
                    let since = self.peek_hover_since.get_or_insert_with(Instant::now);
                    if !self.peek_active && since.elapsed() >= PEEK_DELAY {
                        self.peek_active = true;
                        self.pending_show_desktop = Some(true);
                    }
                } else {
                    self.peek_hover_since = None;
                }
                if clicked && self.peek_active {
                    self.peek_active = false;
                    self.show_desktop_active = true;
                } else if clicked {
                    let next = if self.show_desktop_active {
                        false
                    } else {
                        let has_visible = self.toplevels.iter().any(|(_, w)| !w.minimized);
                        has_visible || self.toplevels.is_empty()
                    };
                    self.show_desktop_active = next;
                    self.pending_show_desktop = Some(next);
                }
            }
            PanelPlugin::Clock => {
                let dnd_active = self.notify_dnd || self.stats.notify_dnd;
                let show_notif_icon = !is_vertical
                    && (dnd_active || (self.panel_badges && self.stats.notification_count > 0));
                let extra_notif = if show_notif_icon { 36.0 } else { 0.0 };
                let sz = if is_vertical {
                    if self.clock_config.flags[clock::ROTATE] {
                        180.0
                    } else {
                        68.0
                    }
                } else {
                    let time = self
                        .clock_config
                        .time(bump, &self.clock_timezones[self.clock_zone]);
                    let date = self
                        .clock_config
                        .date_text(bump, &self.clock_timezones[self.clock_zone]);
                    let mut chars = time.chars().count().max(10);
                    if (self.clock_show_date || self.clock_modified.is_some())
                        && self.clock_config.flags[clock::DATE]
                    {
                        chars = chars.max(date.chars().count());
                    }
                    if self.clock_config.flags[clock::ZONE] {
                        chars = chars.max(self.clock_config.label(self.clock_zone).chars().count());
                    }
                    (chars as f32 * theme.font_size * 0.6 + 16.0).clamp(88.0, 320.0) + extra_notif
                };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                let (clock_r, notif_r) = if show_notif_icon {
                    let nr = UiRect::new(r.x + r.w - 34.0, r.y, 34.0, r.h);
                    let cr = UiRect::new(r.x, r.y, r.w - 36.0, r.h);
                    (cr, Some(nr))
                } else {
                    (r, None)
                };

                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                }
                if hovered && self.clock_config.flags[clock::WHEEL] && input.scroll_delta_y != 0.0 {
                    let len = self.clock_config.len;
                    self.clock_zone = if input.scroll_delta_y > 0.0 {
                        (self.clock_zone + 1) % len
                    } else {
                        (self.clock_zone + len - 1) % len
                    };
                }
                if hovered && self.clock_config.flags[clock::TOOLTIP] {
                    let date = self
                        .clock_config
                        .date_text(bump, &self.clock_timezones[self.clock_zone]);
                    let tip = CycleArena::alloc_fmt(
                        bump,
                        format_args!("{date} · {}", self.clock_config.label(self.clock_zone)),
                    );
                    *frame_hover = Some((clock_r, InlineStr::from_str_truncate(tip)));
                }
                self.clock_config.draw(
                    canvas,
                    &mut self.clock_canvas,
                    text,
                    theme,
                    bump,
                    clock_r,
                    &self.clock_timezones[self.clock_zone],
                    self.clock_zone,
                    self.clock_show_date || self.clock_modified.is_some(),
                    is_vertical && self.clock_config.flags[clock::ROTATE],
                );
                if hovered && input.secondary_just_released {
                    self.popup_state = PanelPopupState::ClockContext;
                    self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                        anchor_rect: if is_vertical {
                            UiRect::new(0.0, clock_r.y, canvas.width() as f32, clock_r.h)
                        } else {
                            UiRect::new(clock_r.x, 0.0, clock_r.w, canvas.height() as f32)
                        },
                        width: 200,
                        height: 68,
                        gravity,
                        grab: true,
                    }));
                }
                if hovered && input.pointer_just_released && self.clock_live {
                    spawn_sibling_args("rx-notify", &["--center"]);
                }

                if let Some(nr) = notif_r {
                    let dnd_active = self.notify_dnd || self.stats.notify_dnd;
                    let n_hov = nr.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if n_hov {
                        canvas.fill_rounded_rect(nr, 4.0, theme.bg_hover);
                        *frame_hover = Some((
                            nr,
                            InlineStr::from_str_truncate(if dnd_active {
                                "No molestar: activado"
                            } else {
                                "Notificaciones"
                            }),
                        ));
                    }
                    let dnd_drawn = dnd_active
                        && [
                            self.alert_snooze_icon.as_str(),
                            "notifications-disabled-symbolic",
                        ]
                        .iter()
                        .any(|name| {
                            self.icon_cache.draw_monochrome_icon(
                                canvas,
                                name,
                                nr.inset(2.0),
                                theme.text_primary,
                            )
                        });
                    let drawn = dnd_drawn
                        || self.icon_cache.draw_icon(
                            canvas,
                            "arenade-notification-bell",
                            nr.inset(2.0),
                            theme.text_primary,
                        )
                        || [
                            "notifications-symbolic",
                            "preferences-desktop-notification-bell",
                            "notification-active",
                            "preferences-desktop-notification",
                        ]
                        .iter()
                        .any(|name| {
                            self.icon_cache.draw_monochrome_icon(
                                canvas,
                                name,
                                nr.inset(2.0),
                                theme.text_primary,
                            )
                        });
                    if !drawn {
                        let cx = nr.x + nr.w * 0.5;
                        let cy = nr.y + nr.h * 0.5;
                        let s = nr.w.min(nr.h) * 0.76;
                        canvas.fill_circle(cx, cy - s * 0.44, s * 0.10, theme.text_primary);
                        canvas.fill_rounded_rect(
                            UiRect::new(cx - s * 0.34, cy - s * 0.38, s * 0.68, s * 0.62),
                            s * 0.28,
                            theme.text_primary,
                        );
                        canvas.fill_rounded_rect(
                            UiRect::new(cx - s * 0.46, cy + s * 0.14, s * 0.92, s * 0.16),
                            s * 0.08,
                            theme.text_primary,
                        );
                        canvas.fill_circle(cx, cy + s * 0.38, s * 0.11, theme.text_primary);
                    }
                    if self.panel_badges && self.stats.notification_count > 0 {
                        let badge = UiRect::new(nr.x + nr.w - 17.0, nr.y, 19.0, 16.0);
                        canvas.fill_rounded_rect(badge, 8.0, theme.danger);
                        let count = CycleArena::alloc_fmt(
                            bump,
                            format_args!("{}", self.stats.notification_count.min(99)),
                        );
                        canvas.draw_text_aligned(
                            text,
                            count,
                            badge,
                            theme.text_on_accent,
                            10.0,
                            12.0,
                            TextAlign::Center,
                        );
                    }
                }
            }
            PanelPlugin::Tray => {
                let group_size = if is_vertical { 52.0 } else { 59.0 };
                if let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    group_size,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) {
                    status_slots.push((AppButton::Status(PanelPlugin::Tray, plugin_index), r));
                }
                if let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    28.0,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) {
                    status_slots.push((AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS + 1), r));
                }
                if let Some(index) = self.plugins[..self.plugins_len]
                    .iter()
                    .position(|plugin| *plugin == PanelPlugin::KbIndicator)
                {
                    if let Some(r) = Self::alloc_plugin_rect(
                        from_end,
                        if is_vertical { 26.0 } else { 40.0 },
                        start_cur,
                        end_cur,
                        min_bound,
                        is_vertical,
                        pad,
                        item_w,
                        item_h,
                    ) {
                        status_slots.push((AppButton::Status(PanelPlugin::KbIndicator, index), r));
                    }
                }
                if let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    28.0,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) {
                    status_slots.push((AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS), r));
                }
                for (slot, _) in self
                    .tray_items
                    .iter()
                    .filter(|(_, item)| {
                        !matches!(item.item_id.as_str(), "rx-audio" | "rx-net")
                            && !settings::tray_icon_hidden(
                                self.panel_hidden_tray_icons.as_str(),
                                item.item_id.as_str(),
                            )
                    })
                    .take(VISIBLE_TRAY_ITEMS)
                {
                    let sz = 28.0;
                    let Some(chip_r) = Self::alloc_plugin_rect(
                        from_end,
                        sz,
                        start_cur,
                        end_cur,
                        min_bound,
                        is_vertical,
                        pad,
                        item_w,
                        item_h,
                    ) else {
                        break;
                    };
                    status_slots.push((AppButton::Tray(plugin_index, slot), chip_r));
                }
            }
            PanelPlugin::CpuLoad => {
                let font_size = (theme.font_size - 2.0).max(10.0);
                let address = self
                    .stats
                    .networks
                    .selected(self.selected_network.as_str())
                    .map(|row| row.address.as_str())
                    .unwrap_or("Sin conexión");
                let target = self.target.as_str().trim();
                let sz = if is_vertical {
                    26.0
                } else if self.left_mode == network::DisplayMode::Cpu {
                    76.0
                } else {
                    network::indicator_width(address, font_size)
                        + if target.is_empty() {
                            0.0
                        } else {
                            6.0 + network::indicator_width(target, font_size)
                        }
                };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::Sensors => {
                let sz = if is_vertical { 26.0 } else { 44.0 };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::SysStat => {
                let sz = if is_vertical { 26.0 } else { 72.0 };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::Mount => {
                let sz = 28.0;
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::KbIndicator => {
                if self.plugins[..self.plugins_len].contains(&PanelPlugin::Tray) {
                    return;
                }
                let sz = if is_vertical { 26.0 } else { 40.0 };
                let Some(r) = Self::alloc_plugin_rect(
                    from_end,
                    sz,
                    start_cur,
                    end_cur,
                    min_bound,
                    is_vertical,
                    pad,
                    item_w,
                    item_h,
                ) else {
                    return;
                };
                status_slots.push((AppButton::Status(plugin, plugin_index), r));
            }
            PanelPlugin::Taskbar => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_status_item(
        &mut self,
        button: AppButton,
        r: UiRect,
        gravity: PopupGravity,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        frame_hover: &mut Option<(UiRect, InlineStr<64>)>,
    ) {
        match button {
            AppButton::Status(
                plugin @ (PanelPlugin::Address
                | PanelPlugin::SearchIcon
                | PanelPlugin::SearchBox
                | PanelPlugin::DesktopFiles),
                _,
            ) => {
                let (icon, label, command) = match plugin {
                    PanelPlugin::Address => ("folder-open", "Dirección", "rx-runner"),
                    PanelPlugin::DesktopFiles => ("user-desktop", "Escritorio", "rx-fm"),
                    _ => ("system-search", "Buscar", "rx-runner"),
                };
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if r.w >= 100.0 {
                    if ButtonWidget::new(r, label)
                        .show(canvas, text, input, theme)
                        .clicked
                    {
                        spawn_sibling(command);
                    }
                } else if self
                    .draw_icon_button(
                        canvas, text, input, theme, r, icon, label, false, false, None,
                    )
                    .0
                {
                    if plugin == PanelPlugin::DesktopFiles {
                        spawn_sibling_args(command, &["--desktop"]);
                    } else {
                        spawn_sibling(command);
                    }
                }
                if hovered {
                    *frame_hover = Some((r, InlineStr::from_str_truncate(label)));
                }
            }
            AppButton::Status(PanelPlugin::DirectoryMenu, _) => {
                let (clicked, _) = self.draw_icon_button(
                    canvas, text, input, theme, r, "folder", "Dir", false, false, None,
                );
                if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Directorios")));
                }
                if clicked {
                    let cur_dir = context::toolbar_path().unwrap_or(self.dir_menu_path);
                    let req = PopupRequest {
                        anchor_rect: r,
                        width: 224,
                        height: 360,
                        gravity,
                        grab: true,
                    };
                    if self.stats.live_system {
                        self.panel_io.request_dir_menu(cur_dir, Some(req));
                    } else {
                        self.load_dir_menu(cur_dir.as_str());
                        self.popup_state = PanelPopupState::DirectoryMenu;
                        self.pending_popup = Some(PopupCommand::Open(req));
                    }
                }
            }
            AppButton::Status(PanelPlugin::Leave, _) => {
                let (clicked, _) = self.draw_icon_button(
                    canvas,
                    text,
                    input,
                    theme,
                    r,
                    "system-shutdown",
                    "Salir",
                    false,
                    true,
                    None,
                );
                if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Salir de la sesión")));
                }
                if clicked {
                    spawn_sibling("rx-leave");
                }
            }
            AppButton::Status(PanelPlugin::Tray, index) if index == MAX_PLUGINS + 1 => {
                let net_tray = self
                    .tray_items
                    .iter()
                    .map(|(_, item)| item)
                    .find(|item| item.item_id.as_str() == "rx-net");
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                    let tooltip = net_tray
                        .filter(|item| !item.title.is_empty())
                        .map(|item| InlineStr::from_str_truncate(item.title.as_str()))
                        .unwrap_or_else(|| InlineStr::from_str_truncate("Conexiones de red"));
                    *frame_hover = Some((r, tooltip));
                    if input.pointer_just_released {
                        self.net_menu.open(net_menu::Mode::Connections);
                        self.popup_state = PanelPopupState::NetMenu;
                        self.pending_popup = Some(
                            self.net_menu
                                .request(self.net_menu_anchor(r), self.bubble_gravity()),
                        );
                    } else if input.secondary_just_released {
                        self.secondary_handled = true;
                        self.net_menu.open(net_menu::Mode::Context);
                        self.popup_state = PanelPopupState::NetMenu;
                        self.pending_popup = Some(
                            self.net_menu
                                .request(self.net_menu_anchor(r), self.bubble_gravity()),
                        );
                    }
                }
                let sni_icon = net_tray.map(|item| item.icon_name.as_str()).unwrap_or("");
                self.quick_settings.draw_network_icon(
                    canvas,
                    &mut self.icon_cache,
                    theme,
                    UiRect::new(
                        r.x + (r.w - 24.0) * 0.5,
                        r.y + (r.h - 24.0) * 0.5,
                        24.0,
                        24.0,
                    ),
                    sni_icon,
                    &self.stats.networks,
                );
            }
            AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS) => {
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rect(r, theme.bg_hover);
                }
                let glyph = UiRect::new(
                    r.x + (r.w - 14.0) * 0.5,
                    r.y + (r.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                );
                if !self.icon_cache.draw_monochrome_icon(
                    canvas,
                    self.fluent_caret.as_str(),
                    glyph,
                    theme.text_secondary,
                ) {
                    canvas.draw_text_aligned(
                        text,
                        "⌃",
                        r,
                        theme.text_secondary,
                        14.0,
                        16.0,
                        TextAlign::Center,
                    );
                }
                if hovered && input.pointer_just_released {
                    self.popup_state = PanelPopupState::HiddenTray;
                    let request = self.hidden_tray_request(r, true);
                    self.tray.open(request);
                    self.pending_popup = Some(PopupCommand::Open(request));
                }
                if hovered {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Iconos ocultos")));
                }
            }
            AppButton::Status(PanelPlugin::Tray, _) => {
                let net_sni = self
                    .tray_items
                    .iter()
                    .map(|(_, item)| item)
                    .find(|item| item.item_id.as_str() == "rx-net")
                    .map(|item| item.icon_name.as_str())
                    .unwrap_or("");
                self.quick_settings.draw_tray(
                    canvas,
                    &mut self.icon_cache,
                    input,
                    theme,
                    r,
                    net_sni,
                    &self.stats.networks,
                );
                if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    *frame_hover = Some((r, InlineStr::from_str_truncate("Ajustes rápidos")));
                    if input.pointer_just_released {
                        self.quick_settings.open();
                        self.popup_state = PanelPopupState::QuickSettings;
                        self.pending_popup = Some(self.quick_settings_request(r));
                    }
                }
            }
            AppButton::Tray(_, slot) => {
                let Some(tray) = self.tray_items.get(slot).copied() else {
                    return;
                };
                if tray.item_id.as_str() == "rx-shot" {
                    let hovered_shot = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hovered_shot && input.secondary_just_released {
                        let anchor = self.tray_menu_anchor(r);
                        self.open_tray_context_menu(slot, tray, anchor);
                        return;
                    }
                    self.draw_screenshot_button(canvas, input, theme, r, frame_hover);
                    if hovered_shot
                        && input.pointer_just_released
                        && matches!(self.popup_state, PanelPopupState::HiddenTray)
                    {
                        self.popup_state = PanelPopupState::None;
                    }
                    return;
                }
                let chip_r = r;
                let is_audio =
                    tray.item_id.as_str() == "rx-audio" || tray.title.as_str().starts_with("Vol");
                let is_net = tray.item_id.as_str() == "rx-net"
                    || tray.title.as_str().starts_with("WiFi")
                    || tray.title.as_str().starts_with("Eth")
                    || tray.title.as_str().starts_with("Net");
                let is_power =
                    tray.item_id.as_str() == "rx-power" || tray.title.as_str().starts_with("Bat");
                let is_mount =
                    tray.item_id.as_str() == "rx-mount" || tray.title.as_str().starts_with("USB");
                let is_clip = tray.item_id.as_str() == "rx-clip"
                    || tray.title.as_str().starts_with("Portapapeles")
                    || tray.title.as_str().starts_with("Clip");

                let hovered = chip_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered && input.pointer_pressed {
                    canvas.fill_rounded_rect(chip_r, 4.0, theme.bg_active);
                } else if hovered {
                    canvas.fill_rounded_rect(chip_r, 4.0, theme.bg_hover);
                }

                let mut sni_key = InlineStr::<96>::from_str_truncate("sni:");
                sni_key.push_str_truncate(tray.service.as_str());
                // Keep the same native icon size on the bar and in overflow; never magnify a tray raster.
                let size = 22.0_f32.min(chip_r.w - 6.0).min(chip_r.h - 6.0);
                let icon_r = UiRect::new(
                    chip_r.x + (chip_r.w - size) * 0.5,
                    chip_r.y + (chip_r.h - size) * 0.5,
                    size,
                    size,
                );
                let fallback_icon = tray_fallback_icon(
                    tray.item_id.as_str(),
                    tray.title.as_str(),
                    tray.icon_name.as_str(),
                );
                let custom_status_icon = if tray.item_id.as_str() == "Antigravity_status_icon_1" {
                    Some("arenade-antigravity-status")
                } else if tray.icon_name.as_str() == CHATGPT_TRAY_ICON {
                    Some(CHATGPT_TRAY_ICON)
                } else if tray.icon_name.as_str() == "/opt/forticlient/images/Forticlient.png" {
                    Some("arenade-forticlient-status")
                } else {
                    None
                };
                let drew_icon = custom_status_icon.is_some_and(|name| {
                    self.icon_cache
                        .draw_icon(canvas, name, icon_r, theme.text_primary)
                }) || (!tray.icon_name.is_empty()
                    && self.icon_cache.draw_icon(
                        canvas,
                        tray.icon_name.as_str(),
                        icon_r,
                        theme.text_primary,
                    ))
                    || self.icon_cache.draw_icon(
                        canvas,
                        sni_key.as_str(),
                        icon_r,
                        theme.text_primary,
                    )
                    || self
                        .icon_cache
                        .draw_icon(canvas, fallback_icon, icon_r, theme.text_primary);
                if !drew_icon {
                    canvas.draw_text_aligned(
                        text,
                        tray.title.as_str(),
                        chip_r.inset(2.0),
                        theme.text_primary,
                        (theme.font_size - 2.0).max(9.0),
                        theme.line_height,
                        TextAlign::Center,
                    );
                }

                if hovered {
                    let tip = if tray.title.is_empty() {
                        tray.item_id.as_str()
                    } else {
                        tray.title.as_str()
                    };
                    *frame_hover = Some((chip_r, InlineStr::from_str_truncate(tip)));
                }
                if hovered && input.scroll_delta_y != 0.0 && is_audio {
                    if input.scroll_delta_y < 0.0 {
                        spawn_sibling_args("rx-audio", &["--vol-up"]);
                    } else {
                        spawn_sibling_args("rx-audio", &["--vol-down"]);
                    }
                }
                if hovered && (input.pointer_just_released || input.secondary_just_released) {
                    let menu_anchor = self.tray_menu_anchor(chip_r);
                    let in_hidden = matches!(self.popup_state, PanelPopupState::HiddenTray);
                    if (is_audio || is_net) && input.pointer_just_released {
                        self.quick_settings.open();
                        self.popup_state = PanelPopupState::QuickSettings;
                        self.pending_popup = Some(self.quick_settings_request(menu_anchor));
                    } else if is_audio && (input.pointer_just_released || tray.menu_path.is_empty())
                    {
                        spawn_sibling_args("rx-audio", &["--popup"]);
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    } else if is_clip && (input.pointer_just_released || tray.menu_path.is_empty())
                    {
                        spawn_sibling_args("rx-clip", &["--popup"]);
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    } else if is_net && input.secondary_just_released {
                        let net_enabled = !contains_ascii_ci(tray.title.as_str(), "disabled")
                            && !contains_ascii_ci(tray.icon_name.as_str(), "offline");
                        let wifi_enabled = contains_ascii_ci(tray.icon_name.as_str(), "wireless");
                        self.popup_state = PanelPopupState::NetContextMenu {
                            net_enabled,
                            wifi_enabled,
                        };
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect: menu_anchor,
                            width: 224,
                            height: 220,
                            gravity: self.bubble_gravity(),
                            grab: true,
                        }));
                    } else if is_net && tray.menu_path.is_empty() {
                        spawn_sibling_args("rx-net", &["--popup"]);
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    } else if is_power && tray.menu_path.is_empty() {
                        spawn_sibling_args("rx-power", &["--popup"]);
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    } else if is_mount && tray.menu_path.is_empty() {
                        spawn_sibling_args("rx-mount", &["--popup"]);
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    } else if !tray.menu_path.is_empty() {
                        if let Some(ref tx) = self.dbus_cmd_tx {
                            let (bus_name, _) = parse_sni_target(tray.service.as_str());
                            let _ = tx.send(DbusMenuCmd::FetchMenu {
                                bus_name: InlineStr::from_str_truncate(bus_name),
                                menu_path: tray.menu_path,
                                anchor_rect: menu_anchor,
                                slot,
                                service: tray.service,
                                item_id: tray.item_id,
                                open_fallback_menu: input.secondary_just_released || in_hidden,
                            });
                        } else if input.secondary_just_released || in_hidden {
                            self.open_tray_context_menu(slot, tray, menu_anchor);
                        }
                    } else if input.secondary_just_released {
                        self.open_tray_context_menu(slot, tray, menu_anchor);
                    } else if input.pointer_just_released {
                        if let Some(ref tx) = self.dbus_cmd_tx {
                            let _ = tx.send(DbusMenuCmd::ActivateSni {
                                service: tray.service,
                            });
                        }
                        if in_hidden {
                            self.popup_state = PanelPopupState::None;
                        }
                    }
                }
            }
            AppButton::Status(PanelPlugin::CpuLoad, _) => {
                let address = self
                    .stats
                    .networks
                    .selected(self.selected_network.as_str())
                    .map(|row| row.address.as_str());
                let target = self.target.as_str().trim();
                let font_size = (theme.font_size - 2.0).max(10.0);
                let ip_width =
                    network::indicator_width(address.unwrap_or("Sin conexión"), font_size);
                let group_gap = if self.left_mode != network::DisplayMode::Cpu && !target.is_empty()
                {
                    6.0
                } else {
                    0.0
                };
                let cpu_rect = UiRect::new(
                    r.x,
                    r.y,
                    if self.left_mode == network::DisplayMode::Cpu {
                        r.w.min(76.0)
                    } else {
                        0.0
                    },
                    r.h,
                );
                let ip_rect = UiRect::new(
                    r.x + cpu_rect.w,
                    r.y,
                    if self.left_mode == network::DisplayMode::Cpu {
                        0.0
                    } else {
                        r.w.min(ip_width)
                    },
                    r.h,
                );
                let target_rect = UiRect::new(
                    ip_rect.x + ip_rect.w + group_gap,
                    r.y,
                    (r.w - cpu_rect.w - ip_rect.w - group_gap).max(0.0),
                    r.h,
                );
                for (rect, mode, label) in [
                    (
                        cpu_rect,
                        network::DisplayMode::Cpu,
                        CycleArena::alloc_fmt(bump, format_args!("CPU {}%", self.stats.cpu_pct)),
                    ),
                    (
                        ip_rect,
                        network::DisplayMode::Ip,
                        CycleArena::alloc_fmt(
                            bump,
                            format_args!("{}", address.unwrap_or("Sin conexión")),
                        ),
                    ),
                    (target_rect, network::DisplayMode::Target, target),
                ] {
                    if rect.w <= 0.0 {
                        continue;
                    }
                    if rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        canvas.fill_rounded_rect(rect, 4.0, theme.bg_hover);
                    }
                    let text_rect = if mode == network::DisplayMode::Cpu {
                        rect.inset(3.0)
                    } else {
                        network::draw_indicator_icon(
                            &mut self.icon_cache,
                            canvas,
                            mode,
                            UiRect::new(rect.x + 4.0, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0),
                        );
                        UiRect::new(
                            rect.x + 26.0,
                            rect.y + 3.0,
                            (rect.w - 30.0).max(0.0),
                            rect.h - 6.0,
                        )
                    };
                    canvas.draw_text_mono(
                        text,
                        label,
                        text_rect,
                        theme.text_primary,
                        (theme.font_size - 2.0).max(10.0),
                        theme.line_height,
                        if mode == network::DisplayMode::Cpu {
                            TextAlign::Center
                        } else {
                            TextAlign::Left
                        },
                    );
                }
                let bar_w = ((cpu_rect.w - 4.0) * self.stats.cpu_pct as f32 / 100.0).max(2.0);
                if cpu_rect.w > 0.0 {
                    canvas.fill_rect(
                        UiRect::new(cpu_rect.x + 2.0, cpu_rect.y + cpu_rect.h - 4.0, bar_w, 2.0),
                        theme.accent,
                    );
                }
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered && input.secondary_just_released {
                    self.catalogue_mode = if target_rect.w > 0.0
                        && target_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                    {
                        network::DisplayMode::Target
                    } else if ip_rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        network::DisplayMode::Ip
                    } else {
                        network::DisplayMode::Cpu
                    };
                    self.widgets_anchor = r;
                    self.widget_menu = None;
                    self.open_widget_board();
                } else if hovered && input.pointer_just_released {
                    if cpu_rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        self.popup_state = PanelPopupState::SysStat;
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect: cpu_rect,
                            width: 196,
                            height: 92,
                            gravity,
                            grab: true,
                        }));
                    } else if self.stats.live_system {
                        let value = if ip_rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
                            address.unwrap_or("")
                        } else {
                            target
                        };
                        if !value.is_empty() {
                            let mode = if ip_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                            {
                                network::DisplayMode::Ip
                            } else {
                                network::DisplayMode::Target
                            };
                            network::copy_text(InlineStr::from_str_truncate(value), mode);
                        }
                    }
                }
            }
            AppButton::Status(PanelPlugin::Sensors, _) => {
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                }
                let lbl = match self.stats.temp_c {
                    Some(tc) => CycleArena::alloc_fmt(bump, format_args!("{tc}°C")),
                    None => "--°C",
                };
                canvas.draw_text_mono(
                    text,
                    lbl,
                    r.inset(3.0),
                    theme.text_primary,
                    (theme.font_size - 2.0).max(10.0),
                    theme.line_height,
                    TextAlign::Center,
                );
                if hovered && input.pointer_just_released {
                    self.popup_state = PanelPopupState::SysStat;
                    self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                        anchor_rect: r,
                        width: 196,
                        height: 92,
                        gravity,
                        grab: true,
                    }));
                }
            }
            AppButton::Status(PanelPlugin::SysStat, _) => {
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(r, 4.0, theme.bg_hover);
                }
                let ram_pct = (self.stats.mem_used_mb * 100)
                    .checked_div(self.stats.mem_total_mb)
                    .unwrap_or(0)
                    .min(100);
                let lbl = CycleArena::alloc_fmt(
                    bump,
                    format_args!("{}% M{}%", self.stats.cpu_pct, ram_pct),
                );
                canvas.draw_text_mono(
                    text,
                    lbl,
                    r.inset(3.0),
                    theme.text_primary,
                    (theme.font_size - 2.0).max(10.0),
                    theme.line_height,
                    TextAlign::Center,
                );
                if hovered && input.pointer_just_released {
                    self.popup_state = PanelPopupState::SysStat;
                    self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                        anchor_rect: r,
                        width: 196,
                        height: 92,
                        gravity,
                        grab: true,
                    }));
                }
            }
            AppButton::Status(PanelPlugin::Mount, _) => {
                let (clicked, _) = self.draw_icon_button(
                    canvas,
                    text,
                    input,
                    theme,
                    r,
                    "drive-removable-media",
                    "USB",
                    false,
                    false,
                    None,
                );
                if r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    *frame_hover =
                        Some((r, InlineStr::from_str_truncate("Dispositivos extraíbles")));
                }
                if clicked {
                    spawn_sibling_args("rx-mount", &["--popup"]);
                }
            }
            AppButton::Status(PanelPlugin::Screenshot, _) => {
                self.draw_screenshot_button(canvas, input, theme, r, frame_hover);
            }
            AppButton::Status(PanelPlugin::KbIndicator, _) => {
                let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered {
                    canvas.fill_rounded_rect(
                        r,
                        4.0,
                        if input.pointer_pressed {
                            theme.bg_active
                        } else {
                            theme.bg_hover
                        },
                    );
                }
                let label = match self.stats.kb_layout.as_str() {
                    "ES" | "LATAM" | "es" | "latam" => "ESP",
                    "US" | "GB" | "us" | "gb" => "ENG",
                    code => code,
                };
                canvas.draw_text_aligned(
                    text,
                    label,
                    r,
                    theme.text_primary,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Center,
                );
                if hovered && input.pointer_just_released {
                    if self.stats.live_system {
                        self.panel_io.request_keyboard_layouts(PopupRequest {
                            anchor_rect: r,
                            width: 300,
                            height: 128,
                            gravity,
                            grab: true,
                        });
                    } else {
                        let (rows, len, selected) = keyboard_layouts();
                        self.keyboard_rows = rows;
                        self.popup_state = PanelPopupState::Keyboard {
                            len,
                            selected,
                            failed: false,
                        };
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect: r,
                            width: 300,
                            height: (len.max(1) as u32 * 60) + 68,
                            gravity,
                            grab: true,
                        }));
                    }
                }
            }
            _ => {}
        }
    }

    fn draw_screenshot_button(
        &mut self,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        theme: &Theme,
        rect: UiRect,
        frame_hover: &mut Option<(UiRect, InlineStr<64>)>,
    ) {
        if rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
            canvas.fill_rounded_rect(rect, 4.0, theme.bg_hover);
            *frame_hover = Some((rect, InlineStr::from_str_truncate("Recortes")));
            if input.pointer_just_released {
                spawn_sibling("rx-shot");
            }
        }
        let size = 22.0_f32.min(rect.w - 6.0).min(rect.h - 6.0);
        let icon = UiRect::new(
            rect.x + (rect.w - size) * 0.5,
            rect.y + (rect.h - size) * 0.5,
            size,
            size,
        );
        self.icon_cache
            .draw_icon(canvas, "arenade-cobre-recortes", icon, theme.text_primary);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_icon_button(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        rect: UiRect,
        icon_name: &str,
        fallback_label: &str,
        accent: bool,
        danger: bool,
        running: Option<(usize, bool)>,
    ) -> (bool, bool) {
        let hovered = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let clicked = hovered && input.pointer_just_released;
        let right_clicked = hovered && input.secondary_just_released;
        let base = if danger {
            theme.danger
        } else if accent {
            theme.accent
        } else {
            theme.bg_widget
        };
        let fill = if hovered && input.pointer_pressed {
            theme.bg_active
        } else if hovered {
            theme.bg_hover
        } else {
            base
        };
        let fg = if accent || danger {
            theme.text_on_accent
        } else {
            theme.text_primary
        };
        if let Some((window_count, active)) = running {
            let fill = if active && !hovered {
                theme.bg_active
            } else {
                fill
            };
            draw_running_task(canvas, theme, rect, fill, window_count);
        } else if hovered || accent || danger {
            canvas.fill_rounded_rect(rect, theme.border_radius.max(4.0), fill);
        }
        let icon_sz = (self.panel_icon_size as f32)
            .min(rect.h - 4.0)
            .min(rect.w - 4.0);
        let icon_r = UiRect::new(
            rect.x + (rect.w - icon_sz) * 0.5,
            rect.y + (rect.h - icon_sz) * 0.5,
            icon_sz,
            icon_sz,
        );
        if !self.icon_cache.draw_icon(canvas, icon_name, icon_r, fg) && !fallback_label.is_empty() {
            canvas.draw_text_aligned(
                text,
                fallback_label,
                rect.inset(2.0),
                fg,
                (theme.font_size - 1.5).max(10.0),
                theme.line_height,
                TextAlign::Center,
            );
        }
        (clicked, right_clicked)
    }
}

impl LayerAppHandler for PanelLayerApp {
    fn set_waker(&mut self, waker: core_ui::wayland::WakeHandle) {
        self.quick_settings.set_waker(waker.clone());
        self.task_icons.set_waker(waker.clone());
        self.icon_cache.set_waker(waker.clone());
        self.previews.set_waker(waker.clone());
        self.net_menu.set_waker(waker.clone());
        self.panel_io.set_waker(waker.clone());
        let _ = self.tray_waker.set(waker.clone());
        let _ = self.stats_waker.set(waker);
    }

    fn poll_background(&mut self) -> bool {
        self.drain_tray_events();
        let mut changed = std::mem::take(&mut self.tray_dirty);
        changed |= self.poll_stats();
        changed |= self.net_menu.tick();
        changed |= self.previews.poll();
        changed |= self.poll_panel_io();
        let windows = &mut self.toplevels;
        let icons_changed = self.task_icons.poll(|key, icon| {
            let mut changed = false;
            for (_, window) in windows.iter_mut() {
                if window.icon_key() == key && window.icon_name != icon {
                    window.icon_name = icon;
                    changed = true;
                }
            }
            changed
        });
        changed |= icons_changed;
        changed |= self.icon_cache.poll();
        changed |= self
            .quick_settings
            .tick(matches!(self.popup_state, PanelPopupState::QuickSettings));
        changed
    }

    fn on_tick(&mut self) -> bool {
        reap_spawned_children();
        self.secondary_handled = false;
        let mut changed = self.poll_background();
        changed |= self.refresh_clock();
        changed |= self.check_dnd_hover_timer();
        changed
    }

    fn accepts_dnd_drop(&self) -> bool {
        false
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        let drag = self
            .dnd_hover_task
            .filter(|(_, _, done)| !done)
            .map(|(_, since, _)| DND_ACTIVATE_DELAY.saturating_sub(since.elapsed()));
        let hover = self
            .preview_hover
            .filter(|_| !matches!(self.popup_state, PanelPopupState::Previews { .. }))
            .map(|(_, since)| Duration::from_millis(350).saturating_sub(since.elapsed()));
        let exit = self
            .preview_exit
            .map(|since| Duration::from_millis(260).saturating_sub(since.elapsed()));
        let desktop_hover = self
            .desktop_hover
            .filter(|_| !matches!(self.popup_state, PanelPopupState::DesktopFlyout { .. }))
            .map(|since| DESKTOP_FLYOUT_HOVER_DELAY.saturating_sub(since.elapsed()));
        let desktop_exit = self
            .desktop_flyout_exit
            .map(|since| DESKTOP_FLYOUT_EXIT_DELAY.saturating_sub(since.elapsed()));
        let animation = self
            .app_animation_frame
            .filter(|_| !self.app_animation_redraw_requested)
            .map(|since| APP_ANIMATION_FRAME.saturating_sub(since.elapsed()));
        let peek = self
            .peek_hover_since
            .filter(|_| !self.peek_active)
            .map(|since| PEEK_DELAY.saturating_sub(since.elapsed()));
        let tooltip = self
            .hover_since
            .filter(|_| !self.tooltip_open)
            .map(|since| Duration::from_millis(450).saturating_sub(since.elapsed()));
        let clock = self.next_clock_timeout();
        let quick_settings = self
            .quick_settings
            .next_refresh_timeout(matches!(self.popup_state, PanelPopupState::QuickSettings));
        [
            drag,
            hover,
            exit,
            desktop_hover,
            desktop_exit,
            animation,
            peek,
            tooltip,
            clock,
            quick_settings,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn on_timer_ready(&mut self) -> bool {
        let animation = self.app_animation_frame.is_some() && !self.app_animation_redraw_requested;
        self.app_animation_redraw_requested |= animation;
        let clock = self.refresh_clock();
        let tooltip = self.hover_since.is_some_and(|since| {
            !self.tooltip_open && since.elapsed() >= Duration::from_millis(450)
        });
        let quick_settings = matches!(self.popup_state, PanelPopupState::QuickSettings)
            && self.quick_settings.tick(true);
        self.check_dnd_hover_timer()
            || self.preview_hover.is_some()
            || self.preview_exit.is_some()
            || self.desktop_hover.is_some()
            || self.desktop_flyout_exit.is_some()
            || (self.peek_hover_since.is_some() && !self.peek_active)
            || animation
            || clock
            || tooltip
            || quick_settings
    }

    fn on_dnd_motion(&mut self, x: f32, y: f32) {
        if self.tooltip_open {
            self.pending_popup = Some(PopupCommand::Close);
            self.popup_state = PanelPopupState::None;
            self.tooltip_open = false;
        }
        self.dnd_hover_pos = Some((x, y));
        self.update_dnd_hover_task(x, y);
        let _ = self.check_dnd_hover_timer();
    }

    fn on_dnd_leave(&mut self) {
        self.clear_dnd_hover();
    }

    fn accepts_application_drop(&self) -> bool {
        self.stats.live_system && self.quicklaunch_len < MAX_QUICKLAUNCH
    }

    fn on_dnd_drop(&mut self, drop: DropEvent) {
        self.clear_dnd_hover();
        let [path] = drop.paths.as_slice() else {
            return;
        };
        if !self.accepts_application_drop() || !core_ui::applications::installed_launcher(path) {
            return;
        }
        let Some(path) = path.to_str().filter(|p| p.len() <= 256) else {
            return;
        };
        let Some(mut entry) = parse_desktop_quicklaunch(path) else {
            return;
        };
        entry.cmd = InlineStr::from_str_truncate(path);
        let current = &self.quicklaunch[..self.quicklaunch_len];
        if current.iter().any(|p| p.cmd == entry.cmd) {
            return;
        }
        let w = |entry: &QuickLaunchEntry| {
            entry.label.as_str().len() + entry.cmd.as_str().len() + entry.icon.as_str().len() + 3
        };
        if current.iter().map(w).sum::<usize>() + w(&entry) > 4096
            || [
                entry.label.as_str(),
                entry.cmd.as_str(),
                entry.icon.as_str(),
            ]
            .iter()
            .any(|s| s.contains([';', '|', '"', '\n', '\r']))
        {
            eprintln!("rx-panel: no se pudo guardar el anclaje en quicklaunch");
            return;
        }
        self.quicklaunch[self.quicklaunch_len] = entry;
        self.quicklaunch_len += 1;
        persist_quicklaunch(&self.quicklaunch[..self.quicklaunch_len]);
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.icon_cache.set_theme(cfg.effective_panel_icon_theme());
        self.task_icons.invalidate();
        self.task_icons
            .request(self.toplevels.iter().map(|(_, window)| window.icon_key()));
        let (plugins, plugins_len) = parse_plugins(cfg.panel_plugins.as_str());
        if self.plugins[..self.plugins_len] != plugins[..plugins_len] {
            for key in &mut self.app_order {
                if matches!(key, Some(AppButtonKey::Status(_) | AppButtonKey::Tray(..))) {
                    *key = None;
                }
            }
            self.app_drag = None;
            self.app_positions.fill(None);
            self.app_animation_frame = None;
        }
        self.plugins = plugins;
        self.plugins_len = plugins_len;
        Self::sync_screenshot_tray(&mut self.tray_items, &plugins[..plugins_len]);
        let (ql, ql_len) = parse_quicklaunch(cfg.quicklaunch.as_str());
        if self.quicklaunch[..self.quicklaunch_len] != ql[..ql_len] {
            self.app_order.fill(None);
            self.app_drag = None;
            self.app_positions.fill(None);
            self.app_animation_frame = None;
        }
        self.quicklaunch = ql;
        self.quicklaunch_len = ql_len;
        self.panel_position = cfg.panel_position;
        self.panel_icon_size = cfg.panel_icon_size;
        self.panel_locked = cfg.panel_locked;
        if self.panel_locked {
            self.app_drag = None;
        }
        self.panel_small_buttons = cfg.panel_small_buttons;
        self.panel_peek = cfg.panel_peek;
        self.panel_badges = cfg.panel_badges;
        self.notify_dnd = cfg.notify_dnd;
        self.panel_hidden_tray_icons = cfg.panel_hidden_tray_icons;
        self.panel_taskbar_grouping = cfg.panel_taskbar_grouping;
        self.panel_menu_icon = resolve_menu_icon(cfg.panel_menu_icon);
        self.panel_menu_show_text = cfg.panel_menu_show_text;
        self.clock_show_date = cfg.panel_clock_show_date;
        self.taskbar_current_desktop = cfg.panel_taskbar_current_desktop;
    }

    fn take_toplevel_action(&mut self) -> Option<ToplevelActionRequest> {
        self.pending_action.take()
    }

    fn take_show_desktop_request(&mut self) -> Option<bool> {
        self.pending_show_desktop.take()
    }

    fn take_popup_command(&mut self) -> Option<PopupCommand> {
        self.pending_popup.take()
    }

    fn on_popup_geometry(&mut self, bounds: UiRect) {
        if matches!(self.popup_state, PanelPopupState::HiddenTray) {
            self.tray.configure_popup(bounds);
        }
    }

    fn wants_parent_redraw(&self) -> bool {
        self.tray.is_dragging()
    }

    fn on_popup_closed(&mut self) {
        if let Some((slot, hidden)) = self.tray.finish_on_dismiss() {
            self.set_tray_hidden(slot, hidden);
        }
        if matches!(
            self.popup_state,
            PanelPopupState::Previews { .. } | PanelPopupState::Overview { .. }
        ) {
            self.previews.clear();
            self.preview_hover = None;
            self.preview_exit = None;
        }
        self.popup_state = PanelPopupState::None;
        self.preview_request = None;
        self.desktop_hover = None;
        self.desktop_flyout_exit = None;
        self.desktop_flyout_entered = false;
        self.desktop_flyout_request = None;
        self.tooltip_open = false;
    }

    fn popup_frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let full = UiRect::new(0.0, 0.0, w, h);
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));

        match &mut self.popup_state {
            PanelPopupState::None => false,
            PanelPopupState::WidgetBoard => {
                self.draw_widget_board(canvas, text, input, theme, bump)
            }
            PanelPopupState::LeftIndicatorMenu => {
                self.draw_widget_catalogue(canvas, text, input, theme, bump)
            }
            PanelPopupState::HiddenTray => {
                if input.key_escape {
                    return false;
                }
                RectWidget::bordered(full, theme.bg_panel, theme.border)
                    .draw_surface(canvas, theme);
                let mut slots = ArenaVec::new_in(bump);
                let mut visible = 0;
                for (slot, item) in self.tray_items.iter() {
                    if matches!(item.item_id.as_str(), "rx-audio" | "rx-net") {
                        continue;
                    }
                    let hidden = settings::tray_icon_hidden(
                        self.panel_hidden_tray_icons.as_str(),
                        item.item_id.as_str(),
                    );
                    if !hidden {
                        visible += 1;
                    }
                    if hidden || visible > VISIBLE_TRAY_ITEMS {
                        slots.push(slot);
                    }
                }
                let cell = |index: usize| {
                    UiRect::new(
                        8.0 + (index % 4) as f32 * 44.0,
                        8.0 + (index / 4) as f32 * 44.0,
                        40.0,
                        40.0,
                    )
                };
                if input.pointer_just_pressed {
                    let press = input.primary_press_pos.unwrap_or(input.pointer_pos);
                    if let Some((_, slot)) = slots
                        .iter()
                        .enumerate()
                        .find(|(i, _)| cell(*i).contains(press.0, press.1))
                    {
                        self.tray.begin(tray::Surface::Popup, *slot, press);
                    }
                }
                let outcome = self.tray.update(tray::Surface::Popup, input);
                let suppress = outcome.suppress_click || self.tray.is_dragging();
                self.apply_tray_outcome(outcome);
                if outcome.close {
                    return false;
                }
                let mut filtered = input.clone();
                if suppress {
                    filtered.pointer_just_released = false;
                    filtered.secondary_just_released = false;
                }
                if slots.is_empty() {
                    canvas.draw_text_aligned(
                        text,
                        "Sin iconos ocultos",
                        full,
                        theme.text_primary,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                if ButtonWidget::new(UiRect::new(8.0, h - 72.0, w - 16.0, 28.0), "Mostrar todos")
                    .show(canvas, text, &filtered, theme)
                    .clicked
                {
                    self.panel_hidden_tray_icons = InlineStr::new();
                    if let Some(tx) = &self.dbus_cmd_tx {
                        let _ = tx.send(DbusMenuCmd::SaveHiddenTray {
                            id: InlineStr::new(),
                            hidden: false,
                        });
                    }
                    return false;
                }
                if ButtonWidget::new(UiRect::new(8.0, h - 36.0, w - 16.0, 28.0), "Ocultar todos")
                    .show(canvas, text, &filtered, theme)
                    .clicked
                {
                    let mut all_slots = ArenaVec::new_in(bump);
                    for (slot, item) in self.tray_items.iter() {
                        if !settings::tray_icon_hidden(
                            self.panel_hidden_tray_icons.as_str(),
                            item.item_id.as_str(),
                        ) {
                            all_slots.push(slot);
                        }
                    }
                    for slot in all_slots.iter() {
                        self.set_tray_hidden(*slot, true);
                    }
                    return false;
                }
                let mut hover = None;
                for (index, slot) in slots.iter().enumerate() {
                    if self.tray.dragged_from(tray::Surface::Popup) == Some(*slot) {
                        continue;
                    }
                    self.render_status_item(
                        AppButton::Tray(MAX_PLUGINS, *slot),
                        cell(index),
                        self.bubble_gravity(),
                        canvas,
                        text,
                        &filtered,
                        theme,
                        bump,
                        &mut hover,
                    );
                }
                if let Some((slot, (x, y))) = self.tray.ghost(tray::Surface::Popup) {
                    let idle = InputState {
                        pointer_pos: (f32::NAN, f32::NAN),
                        ..InputState::new()
                    };
                    self.render_status_item(
                        AppButton::Tray(MAX_PLUGINS, slot),
                        UiRect::new(x - 20.0, y - 20.0, 40.0, 40.0),
                        self.bubble_gravity(),
                        canvas,
                        text,
                        &idle,
                        theme,
                        bump,
                        &mut None,
                    );
                }
                if !matches!(self.popup_state, PanelPopupState::HiddenTray)
                    && self.pending_popup.is_none()
                {
                    return false;
                }
                true
            }
            PanelPopupState::QuickSettings => {
                self.quick_settings
                    .draw(canvas, text, &mut self.icon_cache, input, theme, bump)
            }
            PanelPopupState::NetMenu => {
                self.net_menu
                    .draw(canvas, text, &mut self.icon_cache, input, theme, bump)
            }
            PanelPopupState::Previews { group, page, limit } => {
                if input.valid_pointer_pos().is_some() {
                    self.preview_entered = true;
                    self.preview_exit = None;
                } else if self.preview_entered && self.preview_exit.is_none() {
                    self.preview_exit = Some(Instant::now());
                }
                let count = self
                    .toplevels
                    .iter()
                    .filter(|(_, win)| group.matches(win))
                    .count();
                if count == 0 {
                    return false;
                }
                let pages = count.div_ceil(*limit);
                *page = (*page).min(pages - 1);
                if input.scroll_delta_y > 0.0 {
                    *page = (*page + 1).min(pages - 1);
                }
                if input.scroll_delta_y < 0.0 {
                    *page = page.saturating_sub(1);
                }
                let mut targets = [previews::Target::default(); previews::MAX_VISIBLE];
                let mut len = 0;
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                for (idx, (_, win)) in self
                    .toplevels
                    .iter()
                    .filter(|(_, win)| group.matches(win))
                    .skip(*page * *limit)
                    .take(*limit)
                    .enumerate()
                {
                    targets[idx] = preview_target(win);
                    len += 1;
                }
                self.previews.request(targets, len);
                let pointer = input.valid_pointer_pos();
                for (idx, target) in targets.iter().take(len).enumerate() {
                    let x = idx as f32 * previews::CARD_WIDTH as f32;
                    let card = UiRect::new(x + 4.0, 4.0, 228.0, 144.0);
                    let close = UiRect::new(x + 202.0, 4.0, 28.0, 26.0);
                    let hovered = pointer.is_some_and(|(x, y)| card.contains(x, y));
                    let close_hover = pointer.is_some_and(|(x, y)| close.contains(x, y));
                    if hovered {
                        canvas.fill_rounded_rect(card, 4.0, theme.bg_hover);
                    }
                    if let Some((_, win)) = self.toplevels.iter().find(|(_, w)| w.id == target.id) {
                        draw_app_icon(
                            &mut self.icon_cache,
                            canvas,
                            win.icon_name.as_str(),
                            UiRect::new(x + 10.0, 8.0, 17.0, 17.0),
                            theme.text_primary,
                        );
                        let title = if win.title.is_empty() {
                            win.app_id.as_str()
                        } else {
                            win.title.as_str()
                        };
                        let title_bounds = UiRect::new(x + 33.0, 5.0, 165.0, 25.0);
                        canvas.draw_text_aligned_clipped(
                            text,
                            title,
                            title_bounds,
                            title_bounds,
                            theme.text_primary,
                            theme.font_size,
                            theme.line_height,
                            TextAlign::Left,
                        );
                        let body = UiRect::new(x + 10.0, 32.0, 216.0, 112.0);
                        if let Some(image) = &self.previews.images[idx] {
                            draw_window_thumbnail(canvas, image, body);
                        } else {
                            draw_app_icon(
                                &mut self.icon_cache,
                                canvas,
                                win.icon_name.as_str(),
                                UiRect::new(x + 98.0, 68.0, 40.0, 40.0),
                                theme.text_secondary,
                            );
                        }
                    }
                    if hovered {
                        if close_hover {
                            canvas.fill_rounded_rect(close, 6.0, theme.danger);
                        }
                        canvas.draw_text_aligned(
                            text,
                            "×",
                            close,
                            theme.text_primary,
                            theme.font_size + 3.0,
                            theme.line_height,
                            TextAlign::Center,
                        );
                    }
                    if hovered && input.pointer_just_released {
                        self.pending_action = Some(ToplevelActionRequest {
                            id: target.id,
                            action: if close_hover {
                                ToplevelAction::Close
                            } else {
                                ToplevelAction::Activate
                            },
                        });
                        return close_hover;
                    }
                }
                if pages > 1 {
                    let label = CycleArena::alloc_fmt(
                        bump,
                        format_args!("{} / {} · Desplaza para ver más", *page + 1, pages),
                    );
                    canvas.draw_text_aligned(
                        text,
                        label,
                        UiRect::new(4.0, 148.0, w - 8.0, 16.0),
                        theme.text_secondary,
                        10.0,
                        14.0,
                        TextAlign::Center,
                    );
                }
                true
            }
            PanelPopupState::Overview { page } => {
                let margin = (w * 0.045).clamp(8.0, 48.0);
                let gap = (w * 0.022).clamp(6.0, 24.0);
                let rail_h = (h * 0.24).clamp(1.0, 166.0);
                let rail = UiRect::new(margin, h - rail_h - 8.0, w - 2.0 * margin, rail_h);
                canvas.clear_window(theme.bg_window);
                canvas.fill_rounded_rect(rail, 14.0, theme.bg_panel);
                let visible =
                    |win: &ToplevelSlot| win.on_desktop(self.current_desktop, &self.desktop_ids);
                let count = self
                    .toplevels
                    .iter()
                    .filter(|(_, win)| visible(win))
                    .count();
                let page_size = previews::MAX_VISIBLE;
                let pages = count.div_ceil(page_size).max(1);
                *page = (*page).min(pages - 1);
                if input.scroll_delta_y > 0.0 {
                    *page = (*page + 1).min(pages - 1);
                } else if input.scroll_delta_y < 0.0 {
                    *page = page.saturating_sub(1);
                }

                let windows = || {
                    self.toplevels
                        .iter()
                        .filter(|(_, win)| visible(win))
                        .skip(*page * page_size)
                        .take(page_size)
                };
                let shown = count.saturating_sub(*page * page_size).min(page_size);
                let mut targets = [previews::Target::default(); previews::MAX_VISIBLE];
                for (idx, (_, win)) in windows().enumerate() {
                    targets[idx] = preview_target(win);
                }
                self.previews.request(targets, shown);

                let grid_h = (rail.y - 34.0).max(1.0);
                let cols = shown.clamp(1, 2);
                let rows = shown.div_ceil(cols).max(1);
                let card_w = ((w - 2.0 * margin - gap * (cols - 1) as f32) / cols as f32)
                    .min(w * 0.34)
                    .min(520.0);
                let card_h = ((grid_h - gap * (rows - 1) as f32) / rows as f32)
                    .min(card_w * 0.66 + 34.0)
                    .max(1.0);
                let top = (grid_h - card_h * rows as f32 - gap * (rows - 1) as f32) * 0.5;
                for (idx, (_, win)) in windows().enumerate() {
                    let row = idx / cols;
                    let row_cols = (shown - row * cols).min(cols);
                    let row_w = row_cols as f32 * (card_w + gap) - gap;
                    let r = UiRect::new(
                        (w - row_w) * 0.5 + (idx % cols) as f32 * (card_w + gap),
                        top + row as f32 * (card_h + gap),
                        card_w,
                        card_h,
                    );
                    let hovered = r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let edge = if hovered || win.active {
                        theme.accent
                    } else {
                        theme.border
                    };
                    canvas.fill_rounded_rect(r, 10.0, edge);
                    canvas.fill_rounded_rect(r.inset(2.0), 8.0, theme.bg_widget);
                    let body =
                        UiRect::new(r.x + 5.0, r.y + 34.0, r.w - 10.0, (r.h - 39.0).max(1.0));
                    canvas.fill_rounded_rect(body, 6.0, theme.bg_panel);
                    if let Some(image) = &self.previews.images[idx] {
                        draw_window_thumbnail(canvas, image, body.inset(3.0));
                    } else {
                        let size = (body.h * 0.36).clamp(16.0, 54.0);
                        draw_app_icon(
                            &mut self.icon_cache,
                            canvas,
                            win.icon_name.as_str(),
                            UiRect::new(
                                body.x + (body.w - size) * 0.5,
                                body.y + (body.h - size) * 0.5,
                                size,
                                size,
                            ),
                            theme.text_secondary,
                        );
                    }
                    draw_app_icon(
                        &mut self.icon_cache,
                        canvas,
                        win.icon_name.as_str(),
                        UiRect::new(r.x + 10.0, r.y + 8.0, 18.0, 18.0),
                        theme.text_primary,
                    );
                    let title = if win.title.is_empty() {
                        win.app_id.as_str()
                    } else {
                        win.title.as_str()
                    };
                    canvas.draw_text_aligned(
                        text,
                        title,
                        UiRect::new(r.x + 36.0, r.y + 3.0, (r.w - 72.0).max(1.0), 28.0),
                        theme.text_primary,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    let close = UiRect::new(r.x + r.w - 32.0, r.y + 3.0, 28.0, 28.0);
                    let close_hover = close.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hovered {
                        if close_hover {
                            canvas.fill_rounded_rect(close, 6.0, theme.danger);
                        }
                        canvas.draw_text_aligned(
                            text,
                            "×",
                            close,
                            theme.text_primary,
                            theme.font_size + 3.0,
                            theme.line_height,
                            TextAlign::Center,
                        );
                    }
                    if hovered && input.pointer_just_released {
                        self.pending_action = Some(ToplevelActionRequest {
                            id: win.id,
                            action: if close_hover {
                                ToplevelAction::Close
                            } else {
                                ToplevelAction::Activate
                            },
                        });
                        return close_hover;
                    }
                }
                if count == 0 || pages > 1 {
                    let label = if count == 0 {
                        "No hay ventanas en este escritorio"
                    } else {
                        CycleArena::alloc_fmt(
                            bump,
                            format_args!(
                                "{} / {} · Desplaza para ver más ventanas",
                                *page + 1,
                                pages
                            ),
                        )
                    };
                    let y = if count == 0 {
                        grid_h * 0.5
                    } else {
                        rail.y - 30.0
                    };
                    canvas.draw_text_aligned(
                        text,
                        label,
                        UiRect::new(margin, y, w - margin * 2.0, 26.0),
                        theme.text_secondary,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                let can_create = (self.stats.kwin_overview || self.labwc_desktops)
                    && self.desktop_count < MAX_WINDOW_DESKTOPS;
                let tiles = self.desktop_count + usize::from(can_create);
                let tile_gap = 8.0;
                let tile_w =
                    ((rail.w - tile_gap * (tiles + 1) as f32) / tiles as f32).clamp(1.0, 184.0);
                let left = (w - (tiles as f32 * (tile_w + tile_gap) - tile_gap)) * 0.5;
                let mut selected = None;
                for idx in 0..tiles {
                    let tile = UiRect::new(
                        left + idx as f32 * (tile_w + tile_gap),
                        rail.y + 6.0,
                        tile_w,
                        (rail.h - 12.0).max(1.0),
                    );
                    let create = idx == self.desktop_count;
                    let current = idx == self.current_desktop;
                    let hovered = tile.contains(input.pointer_pos.0, input.pointer_pos.1);
                    let fill = if hovered {
                        theme.bg_hover
                    } else if current {
                        theme.bg_active
                    } else {
                        theme.bg_widget
                    };
                    canvas.fill_rounded_rect(tile, 8.0, fill);
                    let label = if create {
                        "Nuevo escritorio"
                    } else {
                        CycleArena::alloc_fmt(bump, format_args!("Escritorio {}", idx + 1))
                    };
                    canvas.draw_text_aligned(
                        text,
                        label,
                        UiRect::new(tile.x + 5.0, tile.y + 2.0, (tile.w - 10.0).max(1.0), 25.0),
                        theme.text_primary,
                        theme.font_size - 1.0,
                        theme.line_height,
                        TextAlign::Center,
                    );
                    let mini = UiRect::new(
                        tile.x + 5.0,
                        tile.y + 28.0,
                        (tile.w - 10.0).max(1.0),
                        (tile.h - 35.0).max(1.0),
                    );
                    canvas.fill_rounded_rect(mini, 5.0, theme.bg_window);
                    if create {
                        canvas.draw_text_aligned(
                            text,
                            "+",
                            mini,
                            theme.text_primary,
                            theme.font_size + 10.0,
                            theme.line_height + 10.0,
                            TextAlign::Center,
                        );
                    } else if let Some(image) = self
                        .previews
                        .images
                        .iter()
                        .flatten()
                        .next()
                        .filter(|_| current)
                    {
                        draw_window_thumbnail(canvas, image, mini.inset(4.0));
                    } else {
                        for (n, (_, win)) in self
                            .toplevels
                            .iter()
                            .filter(|(_, win)| win.on_desktop(idx, &self.desktop_ids))
                            .take(3)
                            .enumerate()
                        {
                            let size = (mini.w * 0.2).min(24.0);
                            draw_app_icon(
                                &mut self.icon_cache,
                                canvas,
                                win.icon_name.as_str(),
                                UiRect::new(
                                    mini.x + 4.0 + n as f32 * (size + 3.0),
                                    mini.y + (mini.h - size) * 0.5,
                                    size,
                                    size,
                                ),
                                theme.text_secondary,
                            );
                        }
                    }
                    if current {
                        canvas.fill_rounded_rect(
                            UiRect::new(
                                tile.x + tile.w * 0.36,
                                tile.y + tile.h - 4.0,
                                tile.w * 0.28,
                                2.0,
                            ),
                            1.0,
                            theme.accent,
                        );
                    }
                    if hovered && input.pointer_just_released {
                        if create {
                            self.request_desktop_creation();
                        } else {
                            selected = Some(idx);
                        }
                    }
                }
                if let Some(idx) = selected {
                    self.request_desktop_switch(idx);
                    return false;
                }
                true
            }
            PanelPopupState::DesktopFlyout { page, limit } => {
                if input.key_escape {
                    return false;
                }
                if input.valid_pointer_pos().is_some() {
                    self.desktop_flyout_entered = true;
                    self.desktop_flyout_exit = None;
                } else if self.desktop_flyout_entered && self.desktop_flyout_exit.is_none() {
                    self.desktop_flyout_exit = Some(Instant::now());
                }
                RectWidget::rounded_bordered(full, theme.bg_panel, theme.border, 10.0)
                    .draw_surface(canvas, theme);
                let can_create = (self.stats.kwin_overview || self.labwc_desktops)
                    && self.desktop_count < MAX_WINDOW_DESKTOPS;
                let tiles = self.desktop_count + usize::from(can_create);
                let limit = (*limit).max(1);
                let pages = tiles.div_ceil(limit).max(1);
                *page = (*page).min(pages - 1);
                if input.scroll_delta_y > 0.0 {
                    *page = (*page + 1).min(pages - 1);
                }
                if input.scroll_delta_y < 0.0 {
                    *page = page.saturating_sub(1);
                }
                let start = *page * limit;
                let end = (start + limit).min(tiles);
                let pointer = input.valid_pointer_pos();
                let mut selected = None;
                for (slot_idx, idx) in (start..end).enumerate() {
                    let x = DESKTOP_FLYOUT_PAD
                        + slot_idx as f32 * (DESKTOP_FLYOUT_CARD_W + DESKTOP_FLYOUT_GAP);
                    let card = UiRect::new(
                        x,
                        DESKTOP_FLYOUT_PAD,
                        DESKTOP_FLYOUT_CARD_W,
                        DESKTOP_FLYOUT_CARD_H,
                    );
                    let create = idx == self.desktop_count;
                    let current = !create && idx == self.current_desktop;
                    let hovered = pointer.is_some_and(|(px, py)| card.contains(px, py));
                    if hovered {
                        RectWidget::rounded_bordered(card, theme.bg_hover, theme.border, 8.0)
                            .draw(canvas, theme);
                    } else if current {
                        RectWidget::rounded_bordered(card, theme.bg_widget, theme.border, 8.0)
                            .draw(canvas, theme);
                    }
                    let label = if create {
                        "Nuevo escritorio"
                    } else {
                        CycleArena::alloc_fmt(bump, format_args!("Escritorio {}", idx + 1))
                    };
                    let title_rect = UiRect::new(card.x + 10.0, card.y + 6.0, card.w - 20.0, 22.0);
                    canvas.draw_text_aligned_clipped(
                        text,
                        label,
                        title_rect,
                        title_rect,
                        theme.text_primary,
                        theme.font_size,
                        theme.line_height,
                        TextAlign::Left,
                    );
                    let preview =
                        UiRect::new(card.x + 10.0, card.y + 32.0, card.w - 20.0, card.h - 46.0);
                    if create {
                        let fill = if hovered {
                            theme.bg_active
                        } else {
                            theme.bg_widget
                        };
                        RectWidget::rounded_bordered(preview, fill, theme.border, 6.0)
                            .draw(canvas, theme);
                        let cx = preview.x + preview.w * 0.5;
                        let cy = preview.y + preview.h * 0.5;
                        canvas.fill_rounded_rect(
                            UiRect::new(cx - 8.0, cy - 1.0, 16.0, 2.0),
                            1.0,
                            theme.text_primary,
                        );
                        canvas.fill_rounded_rect(
                            UiRect::new(cx - 1.0, cy - 8.0, 2.0, 16.0),
                            1.0,
                            theme.text_primary,
                        );
                    } else {
                        RectWidget::rounded_bordered(preview, theme.bg_window, theme.border, 6.0)
                            .draw(canvas, theme);
                        let win_count = self
                            .toplevels
                            .iter()
                            .filter(|(_, win)| win.on_desktop(idx, &self.desktop_ids))
                            .take(4)
                            .count();
                        if win_count > 0 {
                            let icon_sz = 24.0;
                            let icon_gap = 6.0;
                            let total_w =
                                win_count as f32 * icon_sz + (win_count - 1) as f32 * icon_gap;
                            let start_x = preview.x + (preview.w - total_w) * 0.5;
                            let icon_y = preview.y + (preview.h - icon_sz) * 0.5;
                            for (n, (_, win)) in self
                                .toplevels
                                .iter()
                                .filter(|(_, win)| win.on_desktop(idx, &self.desktop_ids))
                                .take(4)
                                .enumerate()
                            {
                                draw_app_icon(
                                    &mut self.icon_cache,
                                    canvas,
                                    win.icon_name.as_str(),
                                    UiRect::new(
                                        start_x + n as f32 * (icon_sz + icon_gap),
                                        icon_y,
                                        icon_sz,
                                        icon_sz,
                                    ),
                                    theme.text_secondary,
                                );
                            }
                        }
                    }
                    if current {
                        canvas.fill_rounded_rect(
                            UiRect::new(
                                card.x + (card.w - 28.0) * 0.5,
                                card.y + card.h - 6.0,
                                28.0,
                                3.0,
                            ),
                            1.5,
                            theme.accent,
                        );
                    }
                    if hovered && input.pointer_just_released {
                        if create {
                            self.request_desktop_creation();
                            return true;
                        }
                        selected = Some(idx);
                    }
                }
                if let Some(idx) = selected {
                    self.request_desktop_switch(idx);
                    return false;
                }
                true
            }

            PanelPopupState::SettingsMenu(menu) => {
                let menu = *menu;
                self.draw_context_menu(menu, canvas, text, input)
            }
            PanelPopupState::TaskContext { win_id } => {
                let target_id = *win_id;
                let is_min = self
                    .toplevels
                    .iter()
                    .find(|(_, w)| w.id == target_id)
                    .is_some_and(|(_, w)| w.minimized);
                let min_label = if is_min { "Restaurar" } else { "Minimizar" };
                let items = [
                    ContextMenuItem::item(min_label),
                    ContextMenuItem::item("Maximizar"),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Cerrar"),
                ];
                let res = PopupMenuWidget::new(full, &items).show(canvas, text, input, theme);
                if let Some(idx) = res.activated_index {
                    let action = match idx {
                        0 => Some(ToplevelAction::ToggleMinimize),
                        1 => Some(ToplevelAction::ToggleMaximize),
                        3 => Some(ToplevelAction::Close),
                        _ => None,
                    };
                    if let Some(action) = action {
                        self.pending_action = Some(ToplevelActionRequest {
                            id: target_id,
                            action,
                        });
                    }
                    self.popup_state = PanelPopupState::None;
                    return false;
                }
                true
            }
            PanelPopupState::QuickLaunchContext { idx } => {
                let q_idx = *idx;
                let items = [
                    ContextMenuItem::item("Ejecutar"),
                    ContextMenuItem::item("Agregar acceso rápido..."),
                    ContextMenuItem::item("Quitar de acceso rápido"),
                    ContextMenuItem::separator(),
                    ContextMenuItem::item("Configurar panel..."),
                ];
                let res = PopupMenuWidget::new(full, &items).show(canvas, text, input, theme);
                if let Some(act) = res.activated_index {
                    match act {
                        0 if q_idx < self.quicklaunch_len => {
                            spawn_sibling(self.quicklaunch[q_idx].cmd.as_str());
                        }
                        1 => {
                            let req = PopupRequest {
                                anchor_rect: UiRect::new(100.0, 680.0, 1.0, 1.0),
                                width: 240,
                                height: 120,
                                gravity: self.popup_gravity(),
                                grab: true,
                            };
                            if self.stats.live_system {
                                self.panel_io.request_ql_candidates(req);
                                self.popup_state = PanelPopupState::None;
                                return false;
                            }
                            self.load_ql_add_candidates();
                            let h = ((self.ql_add_len.max(1) as u32) * 28 + 12).min(410);
                            self.popup_state = PanelPopupState::QuickLaunchAdd;
                            self.pending_popup =
                                Some(PopupCommand::Open(PopupRequest { height: h, ..req }));
                            return false;
                        }
                        2 if q_idx < self.quicklaunch_len => {
                            for j in q_idx..self.quicklaunch_len.saturating_sub(1) {
                                self.quicklaunch[j] = self.quicklaunch[j + 1];
                            }
                            self.quicklaunch_len -= 1;
                            for key in &mut self.app_order {
                                if let Some(AppButtonKey::Pinned(index)) = key {
                                    if *index == q_idx {
                                        *key = None;
                                    } else if *index > q_idx {
                                        *index -= 1;
                                    }
                                }
                            }
                            self.app_drag = None;
                            self.app_positions.fill(None);
                            self.app_animation_frame = None;
                            if self.stats.live_system {
                                persist_quicklaunch(&self.quicklaunch[..self.quicklaunch_len]);
                            }
                        }
                        4 => {
                            spawn_sibling_args("rx-panel", &["--panel-settings"]);
                        }
                        _ => {}
                    }
                    self.popup_state = PanelPopupState::None;
                    return false;
                }
                true
            }
            PanelPopupState::QuickLaunchAdd => {
                let activated = {
                    let count = self.ql_add_len;
                    let mut ui_items = ArenaVec::with_capacity_in(count, bump);
                    for entry in &self.ql_add_candidates[..count] {
                        ui_items.push(ContextMenuItem {
                            icon: if entry.icon.is_empty() {
                                None
                            } else {
                                Some(entry.icon.as_str())
                            },
                            ..ContextMenuItem::item(entry.label.as_str())
                        });
                    }
                    PopupMenuWidget::new(full, &ui_items)
                        .show(canvas, text, input, theme)
                        .activated_index
                };
                if let Some(act) = activated {
                    if let Some(&entry) = self.ql_add_candidates[..self.ql_add_len].get(act) {
                        if self.quicklaunch_len < MAX_QUICKLAUNCH {
                            self.quicklaunch[self.quicklaunch_len] = entry;
                            self.quicklaunch_len += 1;
                            if self.stats.live_system {
                                persist_quicklaunch(&self.quicklaunch[..self.quicklaunch_len]);
                            }
                        }
                    }
                    self.popup_state = PanelPopupState::None;
                    return false;
                }
                true
            }
            PanelPopupState::NetContextMenu {
                net_enabled,
                wifi_enabled,
            } => {
                let items = [
                    ContextMenuItem::item("Enable Networking").with_checked(*net_enabled),
                    ContextMenuItem::item("Enable Wi-Fi").with_checked(*wifi_enabled),
                    ContextMenuItem::item("Enable Notifications"),
                    ContextMenuItem::separator(),
                    ContextMenuItem {
                        icon: Some("dialog-information-symbolic"),
                        ..ContextMenuItem::item("Connection Information")
                    },
                    ContextMenuItem {
                        icon: Some("preferences-system-network-symbolic"),
                        ..ContextMenuItem::item("Edit Connections...")
                    },
                    ContextMenuItem {
                        icon: Some("network-wireless-hotspot-symbolic"),
                        ..ContextMenuItem::item("Create Wi-Fi Hotspot...")
                    },
                ];
                if let Some(idx) = PopupMenuWidget::new(full, &items)
                    .show(canvas, text, input, theme)
                    .activated_index
                {
                    match idx {
                        0 => spawn_sibling_args("rx-net", &["--toggle-networking"]),
                        1 => spawn_sibling_args("rx-net", &["--toggle-wifi"]),
                        2 => spawn_sibling_args("rx-net", &["--toggle-notifications"]),
                        4 => spawn_sibling_args("rx-net", &["--editor", "--tab", "info"]),
                        5 => spawn_sibling_args("rx-net", &["--editor", "--tab", "edit"]),
                        6 => spawn_sibling_args("rx-net", &["--editor", "--tab", "hotspot"]),
                        _ => {}
                    }
                    self.popup_state = PanelPopupState::None;
                    return false;
                }
                true
            }
            PanelPopupState::TrayDbusMenu {
                bus_name,
                menu_path,
                slot,
                service,
                item_id,
                items,
                len,
            } => {
                let hideable = Self::tray_item_hideable(item_id.as_str());
                let is_hidden = hideable
                    && settings::tray_icon_hidden(
                        self.panel_hidden_tray_icons.as_str(),
                        item_id.as_str(),
                    );
                let activated = {
                    let mut ui_items = ArenaVec::with_capacity_in(*len + 3, bump);
                    if *len > 0 {
                        for entry in &items[..*len] {
                            ui_items.push(ContextMenuItem {
                                icon: if entry.icon_name.is_empty() {
                                    None
                                } else {
                                    Some(entry.icon_name.as_str())
                                },
                                enabled: entry.enabled,
                                is_separator: entry.is_separator,
                                checked: entry.checked,
                                ..ContextMenuItem::item(entry.label.as_str())
                            });
                        }
                    } else {
                        ui_items.push(ContextMenuItem::item("Abrir"));
                    }
                    if hideable {
                        ui_items.push(ContextMenuItem::separator());
                        ui_items.push(ContextMenuItem::item(if is_hidden {
                            "Mostrar en la barra de tareas"
                        } else {
                            "Ocultar icono"
                        }));
                    }
                    PopupMenuWidget::new(full, &ui_items)
                        .show(canvas, text, input, theme)
                        .activated_index
                };
                if let Some(idx) = activated {
                    let target_slot = *slot;
                    let target_service = *service;
                    let target_item_id = *item_id;
                    let target_bus = *bus_name;
                    let target_menu = *menu_path;
                    let clicked_entry_id = if *len > 0 && idx < *len {
                        items[..*len].get(idx).map(|e| e.id)
                    } else {
                        None
                    };
                    let fallback_open = *len == 0 && idx == 0;
                    let toggle_hidden = hideable && clicked_entry_id.is_none() && !fallback_open;

                    if let Some(entry_id) = clicked_entry_id {
                        if let Some(ref tx) = self.dbus_cmd_tx {
                            let _ = tx.send(DbusMenuCmd::ClickItem {
                                bus_name: target_bus,
                                menu_path: target_menu,
                                item_id: entry_id,
                            });
                        }
                    } else if fallback_open {
                        if target_item_id.as_str() == "rx-shot" {
                            spawn_sibling("rx-shot");
                        } else if let Some(ref tx) = self.dbus_cmd_tx {
                            let _ = tx.send(DbusMenuCmd::ActivateSni {
                                service: target_service,
                            });
                        }
                    } else if toggle_hidden {
                        self.set_tray_hidden(target_slot, !is_hidden);
                    }
                    self.popup_state = PanelPopupState::None;
                    return false;
                }
                true
            }
            PanelPopupState::ClockContext => {
                let items = [
                    ContextMenuItem::item("Configuración"),
                    ContextMenuItem::item("Calendario avanzado"),
                ];
                if let Some(index) = PopupMenuWidget::new(full, &items)
                    .show(canvas, text, input, theme)
                    .activated_index
                {
                    if index == 0 {
                        spawn_sibling_args("rx-panel", &["--clock-settings"]);
                        return false;
                    }
                    let (year, month, _, _) = self.clock_timezones[self.clock_zone].now_local_ymd();
                    self.popup_state = PanelPopupState::Calendar { year, month };
                    self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                        anchor_rect: UiRect::new(0.0, 0.0, 200.0, 48.0),
                        width: 440,
                        height: 284,
                        gravity: PopupGravity::TopRight,
                        grab: true,
                    }));
                }
                true
            }
            PanelPopupState::Calendar { year, month } => {
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                let (ty, tm, td, _) = self.clock_timezones[self.clock_zone].now_local_ymd();
                let date = CycleArena::alloc_fmt(bump, format_args!("{td:02}/{tm:02}/{ty}"));
                canvas.draw_text_aligned(
                    text,
                    date,
                    UiRect::new(8.0, 8.0, w - 16.0, 26.0),
                    theme.accent,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Center,
                );
                let week_width = if self.clock_config.flags[clock::WEEKS] {
                    24.0
                } else {
                    0.0
                };
                let inner = UiRect::new(8.0 + week_width, 42.0, 232.0 - week_width, 204.0);
                let (hdr_r, rest) = inner.split_top(26.0);
                let prev_r = UiRect::new(hdr_r.x, hdr_r.y, 26.0, hdr_r.h);
                let next_r = UiRect::new(hdr_r.x + hdr_r.w - 26.0, hdr_r.y, 26.0, hdr_r.h);
                let title_r = UiRect::new(prev_r.x + 30.0, hdr_r.y, hdr_r.w - 60.0, hdr_r.h);
                if ButtonWidget::new(prev_r, "<")
                    .show(canvas, text, input, theme)
                    .clicked
                {
                    if *month <= 1 {
                        *month = 12;
                        *year -= 1;
                    } else {
                        *month -= 1;
                    }
                }
                if ButtonWidget::new(next_r, ">")
                    .show(canvas, text, input, theme)
                    .clicked
                {
                    if *month >= 12 {
                        *month = 1;
                        *year += 1;
                    } else {
                        *month += 1;
                    }
                }
                let month_name = match *month {
                    1 => "Enero",
                    2 => "Febrero",
                    3 => "Marzo",
                    4 => "Abril",
                    5 => "Mayo",
                    6 => "Junio",
                    7 => "Julio",
                    8 => "Agosto",
                    9 => "Septiembre",
                    10 => "Octubre",
                    11 => "Noviembre",
                    _ => "Diciembre",
                };
                let title = CycleArena::alloc_fmt(bump, format_args!("{month_name} {}", *year));
                canvas.draw_text_aligned(
                    text,
                    title,
                    title_r,
                    theme.text_primary,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Center,
                );

                let (_, rest) = rest.split_top(4.0);
                let (wk_r, grid_r) = rest.split_top(20.0);
                let cell_w = (grid_r.w / 7.0).floor();
                for (i, d) in ["Lu", "Ma", "Mi", "Ju", "Vi", "Sa", "Do"]
                    .iter()
                    .enumerate()
                {
                    let cr = UiRect::new(wk_r.x + i as f32 * cell_w, wk_r.y, cell_w, 20.0);
                    canvas.draw_text_aligned(
                        text,
                        d,
                        cr,
                        theme.text_secondary,
                        (theme.font_size - 2.0).max(10.0),
                        theme.line_height,
                        TextAlign::Center,
                    );
                }

                let (ty, tm, td, _) = self.clock_timezones[self.clock_zone].now_local_ymd();
                let first_wd = LocalTimezone::first_weekday_of_month(*year, *month);
                let days = LocalTimezone::days_in_month(*year, *month);
                let cell_h = 22.0;
                if self.clock_config.flags[clock::WEEKS] {
                    for row in 0..6 {
                        let day = row * 7 + 4 - first_wd as i32;
                        let week = clock::iso_week(*year, *month, day);
                        let label = CycleArena::alloc_fmt(bump, format_args!("{week:02}"));
                        canvas.draw_text_aligned(
                            text,
                            label,
                            UiRect::new(8.0, grid_r.y + row as f32 * cell_h, 22.0, cell_h),
                            theme.text_secondary,
                            10.0,
                            theme.line_height,
                            TextAlign::Center,
                        );
                    }
                }
                for day in 1..=days {
                    let slot = first_wd + (day - 1);
                    let col = (slot % 7) as f32;
                    let row = (slot / 7) as f32;
                    let cr = UiRect::new(
                        grid_r.x + col * cell_w + 1.0,
                        grid_r.y + row * cell_h + 1.0,
                        (cell_w - 2.0).max(10.0),
                        cell_h - 2.0,
                    );
                    let is_today = *year == ty && *month == tm && day == td;
                    if is_today {
                        canvas.fill_rect(cr, theme.accent);
                    }
                    let d_str = CycleArena::alloc_fmt(bump, format_args!("{day}"));
                    canvas.draw_text_aligned(
                        text,
                        d_str,
                        cr,
                        if is_today {
                            theme.text_on_accent
                        } else {
                            theme.text_primary
                        },
                        (theme.font_size - 1.5).max(10.0),
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                let cx = 338.0;
                let cy = 130.0;
                let radius = 78.0;
                canvas.fill_circle(cx, cy, radius, theme.bg_hover);
                canvas.stroke_circle(cx, cy, radius, 2.0, theme.border);
                for tick in 0..60 {
                    let angle = tick as f32 * std::f32::consts::TAU / 60.0;
                    let length = if tick % 5 == 0 { 9.0 } else { 4.0 };
                    canvas.draw_line(
                        cx + angle.sin() * (radius - length),
                        cy - angle.cos() * (radius - length),
                        cx + angle.sin() * (radius - 3.0),
                        cy - angle.cos() * (radius - 3.0),
                        if tick % 5 == 0 { 2.0 } else { 1.0 },
                        theme.text_secondary,
                    );
                }
                let (hour, minute, second) = self.clock_timezones[self.clock_zone].now_local_hms();
                for (turn, length, width, color) in [
                    (
                        (hour % 12) as f32 / 12.0 + minute as f32 / 720.0,
                        40.0,
                        4.0,
                        theme.text_primary,
                    ),
                    (
                        minute as f32 / 60.0 + second as f32 / 3600.0,
                        59.0,
                        3.0,
                        theme.text_primary,
                    ),
                    (second as f32 / 60.0, 65.0, 1.0, theme.accent),
                ] {
                    let angle = turn * std::f32::consts::TAU;
                    canvas.draw_line(
                        cx,
                        cy,
                        cx + angle.sin() * length,
                        cy - angle.cos() * length,
                        width,
                        color,
                    );
                }
                canvas.fill_circle(cx, cy, 4.0, theme.accent);
                let time =
                    CycleArena::alloc_fmt(bump, format_args!("{hour:02}:{minute:02}:{second:02}"));
                canvas.draw_text_aligned(
                    text,
                    time,
                    UiRect::new(250.0, 216.0, 176.0, 26.0),
                    theme.text_primary,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Center,
                );
                if ButtonWidget::new(
                    UiRect::new(8.0, h - 32.0, w - 16.0, 26.0),
                    "Configurar fecha y hora…",
                )
                .show(canvas, text, input, theme)
                .clicked
                {
                    spawn_sibling_args("rx-panel", &["--clock-settings"]);
                    return false;
                }
                true
            }
            PanelPopupState::DirectoryMenu => {
                let has_parent = self.dir_menu_path.as_str() != "/";
                let max_entries = 14usize.min(self.dir_menu_len);
                let activated = {
                    let total_items = 3 + usize::from(has_parent) + max_entries;
                    let mut ui_items = ArenaVec::with_capacity_in(total_items, bump);
                    ui_items.push(ContextMenuItem {
                        icon: Some("system-file-manager"),
                        ..ContextMenuItem::item("Abrir en Gestor")
                    });
                    ui_items.push(ContextMenuItem {
                        icon: Some("utilities-terminal"),
                        ..ContextMenuItem::item("Terminal aquí")
                    });
                    if has_parent {
                        ui_items.push(ContextMenuItem {
                            icon: Some("go-up"),
                            ..ContextMenuItem::item("Subir (..)")
                        });
                    }
                    ui_items.push(ContextMenuItem::separator());
                    for entry in &self.dir_menu_entries[..max_entries] {
                        ui_items.push(ContextMenuItem {
                            icon: Some(if entry.is_dir {
                                "folder"
                            } else {
                                "text-x-generic"
                            }),
                            ..ContextMenuItem::item(entry.label.as_str())
                        });
                    }
                    PopupMenuWidget::new(full, &ui_items)
                        .show(canvas, text, input, theme)
                        .activated_index
                };
                if let Some(idx) = activated {
                    let sep_idx = if has_parent { 3 } else { 2 };
                    if idx == 0 {
                        spawn_sibling_args("rx-fm", &[self.dir_menu_path.as_str()]);
                        self.popup_state = PanelPopupState::None;
                        return false;
                    } else if idx == 1 {
                        let _ = Command::new("rx-terminal")
                            .arg("--directory")
                            .arg(self.dir_menu_path.as_str())
                            .current_dir(self.dir_menu_path.as_str())
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn();
                        self.popup_state = PanelPopupState::None;
                        return false;
                    } else if has_parent && idx == 2 {
                        if let Some(parent_path) = std::path::Path::new(self.dir_menu_path.as_str())
                            .parent()
                            .map(|p| InlineStr::<192>::from_str_truncate(&p.to_string_lossy()))
                        {
                            if self.stats.live_system {
                                self.panel_io.request_dir_menu(parent_path, None);
                            } else {
                                self.load_dir_menu(parent_path.as_str());
                            }
                        }
                    } else if idx > sep_idx {
                        let entry_idx = idx - sep_idx - 1;
                        if let Some(entry) = self.dir_menu_entries.get(entry_idx).copied() {
                            if entry.is_dir {
                                if self.stats.live_system {
                                    self.panel_io.request_dir_menu(entry.path, None);
                                } else {
                                    self.load_dir_menu(entry.path.as_str());
                                }
                            } else {
                                let _ = Command::new("xdg-open")
                                    .arg(entry.path.as_str())
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .spawn();
                                self.popup_state = PanelPopupState::None;
                                return false;
                            }
                        }
                    }
                }
                true
            }
            PanelPopupState::Keyboard {
                len,
                selected,
                failed,
            } => {
                if input.key_escape {
                    return false;
                }
                canvas.fill_rect(full, ColorRgba::rgb(32, 33, 35));
                let fg = ColorRgba::rgb(245, 245, 245);
                for (i, row) in self.keyboard_rows.iter().take(*len).enumerate() {
                    let rect = UiRect::new(0.0, 4.0 + i as f32 * 60.0, w, 60.0);
                    let hovered = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if i == *selected || hovered {
                        canvas.fill_rect(
                            rect,
                            if i == *selected {
                                ColorRgba::rgb(0, 103, 184)
                            } else {
                                ColorRgba::rgb(55, 55, 55)
                            },
                        );
                    }
                    let code = match row.code.as_str() {
                        "es" | "latam" => "ESP",
                        "us" | "gb" => "ENG",
                        other => other,
                    };
                    canvas.draw_text_aligned(
                        text,
                        code,
                        UiRect::new(14.0, rect.y + 10.0, 46.0, 24.0),
                        fg,
                        14.0,
                        20.0,
                        TextAlign::Left,
                    );
                    let (language, keyboard) = match row.code.as_str() {
                        "latam" => ("Español (Latinoamérica)", "Teclado Latinoamérica"),
                        "es" => ("Español (España)", "Teclado Español"),
                        "us" => ("Inglés (Estados Unidos)", "Teclado Estados Unidos"),
                        "gb" => ("Inglés (Reino Unido)", "Teclado Reino Unido"),
                        _ => (row.name.as_str(), row.code.as_str()),
                    };
                    for (label, y) in [(language, rect.y + 10.0), (keyboard, rect.y + 30.0)] {
                        canvas.draw_text_aligned(
                            text,
                            label,
                            UiRect::new(74.0, y, w - 86.0, 22.0),
                            fg,
                            14.0,
                            20.0,
                            TextAlign::Left,
                        );
                    }
                    if hovered && input.pointer_just_released {
                        if self.stats.live_system {
                            self.panel_io.request_select_keyboard_layout(
                                i,
                                InlineStr::from_str_truncate(row.code.as_str()),
                            );
                        } else {
                            self.stats.kb_layout = InlineStr::from_str_truncate(row.code.as_str());
                            return false;
                        }
                    }
                }
                let prefs = UiRect::new(0.0, h - 60.0, w, 60.0);
                canvas.fill_rect(
                    UiRect::new(12.0, prefs.y, w - 24.0, 1.0),
                    ColorRgba::rgb(65, 65, 65),
                );
                if prefs.contains(input.pointer_pos.0, input.pointer_pos.1) {
                    canvas.fill_rect(prefs, ColorRgba::rgb(55, 55, 55));
                    if input.pointer_just_released {
                        spawn_sibling_args("rx-settings", &["--keyboard"]);
                        return false;
                    }
                }
                if !self.icon_cache.draw_icon(
                    canvas,
                    "preferences-desktop-locale",
                    UiRect::new(20.0, prefs.y + 20.0, 24.0, 24.0),
                    fg,
                ) {
                    canvas.draw_text_aligned(
                        text,
                        "A",
                        UiRect::new(20.0, prefs.y + 20.0, 24.0, 24.0),
                        fg,
                        20.0,
                        24.0,
                        TextAlign::Center,
                    );
                }
                canvas.draw_text_aligned(
                    text,
                    if *failed {
                        "Configurar idiomas en Preferencias"
                    } else {
                        "Preferencias de idioma"
                    },
                    UiRect::new(74.0, prefs.y + 4.0, w - 86.0, prefs.h - 4.0),
                    fg,
                    14.0,
                    20.0,
                    TextAlign::Left,
                );
                true
            }
            PanelPopupState::SysStat => {
                RectWidget::bordered(full, theme.bg_panel, theme.border).draw(canvas, theme);
                let inner = full.inset(10.0);
                let (r1, rest) = inner.split_top(22.0);
                let (r2, r3) = rest.split_top(22.0);
                let cpu_s =
                    CycleArena::alloc_fmt(bump, format_args!("CPU: {}%", self.stats.cpu_pct));
                let temp_s = match self.stats.temp_c {
                    Some(t) => CycleArena::alloc_fmt(bump, format_args!("Temp: {t} °C")),
                    None => "Temp: -- °C",
                };
                let mem_s = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "RAM: {}/{} MiB",
                        self.stats.mem_used_mb, self.stats.mem_total_mb
                    ),
                );
                canvas.draw_text_mono(
                    text,
                    cpu_s,
                    r1,
                    theme.text_primary,
                    theme.font_size - 1.0,
                    theme.line_height,
                    TextAlign::Left,
                );
                canvas.draw_text_mono(
                    text,
                    temp_s,
                    r2,
                    theme.text_primary,
                    theme.font_size - 1.0,
                    theme.line_height,
                    TextAlign::Left,
                );
                canvas.draw_text_mono(
                    text,
                    mem_s,
                    r3,
                    theme.text_secondary,
                    theme.font_size - 1.0,
                    theme.line_height,
                    TextAlign::Left,
                );
                true
            }
            PanelPopupState::Tooltip { text: tip } => {
                RectWidget::bordered(full, theme.bg_tooltip, theme.border).draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    tip.as_str(),
                    full.inset(4.0),
                    theme.text_tooltip,
                    (theme.font_size - 1.5).max(10.0),
                    theme.line_height,
                    TextAlign::Center,
                );
                true
            }
        }
    }

    fn on_workspace_state(&mut self, current: usize, count: usize) {
        self.has_ext_workspace = true;
        self.desktop_count = count.clamp(1, MAX_WINDOW_DESKTOPS);
        self.current_desktop = current.min(self.desktop_count - 1);
        self.update_desktop_flyout_layout();
    }

    fn take_workspace_activation(&mut self) -> Option<usize> {
        self.pending_workspace.take()
    }

    fn on_toplevel_capture_handle(&mut self, id: &str, handle: &str) {
        if let Some((_, win)) = self.toplevels.iter_mut().find(|(_, w)| w.id.as_str() == id) {
            win.capture_handle = InlineStr::from_str_truncate(handle);
        }
        self.prime_active_preview();
    }

    fn on_toplevel_desktop_ids(
        &mut self,
        id: &str,
        desktops: &[InlineStr<64>; MAX_WINDOW_DESKTOPS],
    ) {
        if let Some((_, win)) = self.toplevels.iter_mut().find(|(_, w)| w.id.as_str() == id) {
            win.desktop_ids = Some(*desktops);
        }
    }

    fn on_toplevel_event(&mut self, event: ToplevelEvent<'_>) {
        match event {
            ToplevelEvent::Opened { id, app_id, title }
            | ToplevelEvent::Updated { id, app_id, title } => {
                let new_key = task_icon_key(app_id, title);
                // Title/state updates must not re-read desktop files or reset an icon,
                // unless a VM console transitions to a different VM name.
                let existing_icon_changed = self
                    .toplevels
                    .iter_mut()
                    .find(|(_, slot)| slot.id.as_str() == id && slot.app_id.as_str() == app_id)
                    .map(|(_, slot)| {
                        let old_key = slot.icon_key();
                        slot.title = InlineStr::from_str_truncate(title);
                        old_key != new_key
                    });
                if let Some(icon_changed) = existing_icon_changed {
                    if icon_changed {
                        self.task_icons
                            .request(self.toplevels.iter().map(|(_, window)| window.icon_key()));
                    }
                    return;
                }
                let icon_name = self
                    .toplevels
                    .iter()
                    .find(|(_, slot)| !new_key.is_empty() && slot.icon_key() == new_key)
                    .map(|(_, slot)| slot.icon_name)
                    .unwrap_or_else(|| {
                        InlineStr::from_str_truncate(
                            if app_id.eq_ignore_ascii_case(BURP_BROWSER_CLASS) {
                                "chromium"
                            } else if app_id.is_empty() {
                                if title == "KDE Wayland Compositor"
                                    || title.starts_with("KDE Wayland Compositor - ")
                                {
                                    "kwin"
                                } else {
                                    "application-x-executable"
                                }
                            } else {
                                app_id
                            },
                        )
                    });
                let mut updated = false;
                for (_, slot) in self.toplevels.iter_mut() {
                    if slot.id.as_str() == id {
                        slot.app_id = InlineStr::from_str_truncate(app_id);
                        slot.title = InlineStr::from_str_truncate(title);
                        slot.icon_name = icon_name;
                        updated = true;
                        break;
                    }
                }
                if updated {
                    self.task_icons
                        .request(self.toplevels.iter().map(|(_, window)| window.icon_key()));
                    return;
                }
                let _ = self.toplevels.insert(ToplevelSlot {
                    capture_handle: InlineStr::new(),
                    id: InlineStr::from_str_truncate(id),
                    app_id: InlineStr::from_str_truncate(app_id),
                    title: InlineStr::from_str_truncate(title),
                    icon_name,
                    desktop: None,
                    desktop_ids: None,
                    active: false,
                    minimized: false,
                    urgent: false,
                });
                self.task_icons
                    .request(self.toplevels.iter().map(|(_, window)| window.icon_key()));
            }
            ToplevelEvent::Desktop { id, desktop } => {
                for (_, slot) in self.toplevels.iter_mut() {
                    if slot.id.as_str() == id {
                        slot.desktop = desktop;
                        return;
                    }
                }
            }
            ToplevelEvent::State {
                id,
                active,
                minimized,
                urgent,
            } => {
                let mut clear_show_desktop = false;
                for (_, slot) in self.toplevels.iter_mut() {
                    if slot.id.as_str() == id {
                        if (!slot.active && active && !minimized) || (slot.minimized && !minimized)
                        {
                            clear_show_desktop = true;
                        }
                        slot.active = active;
                        slot.minimized = minimized;
                        slot.urgent = urgent;
                        break;
                    }
                }
                if clear_show_desktop {
                    self.show_desktop_active = false;
                }
                self.prime_active_preview();
            }
            ToplevelEvent::Closed { id } => {
                self.previews.forget(id);
                if self
                    .dnd_hover_task
                    .is_some_and(|(tid, _, _)| tid.as_str() == id)
                {
                    self.dnd_hover_task = None;
                }
                if matches!(&self.popup_state, PanelPopupState::TaskContext { win_id } if win_id.as_str() == id)
                {
                    self.popup_state = PanelPopupState::None;
                    self.pending_popup = Some(PopupCommand::Close);
                }
                let found = self
                    .toplevels
                    .iter()
                    .find(|(_, slot)| slot.id.as_str() == id)
                    .map(|(sid, _)| sid);
                if let Some(sid) = found {
                    let _ = self.toplevels.remove(sid);
                    self.task_icons
                        .request(self.toplevels.iter().map(|(_, window)| window.icon_key()));
                }
                self.update_preview_layout();
            }
        }
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        self.secondary_handled = false;
        self.drain_tray_events();
        let _ = self.poll_stats();

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        // The bar uses the same prepared material and opacity as native windows.
        // No screenshot, fixed alpha or independent gradient overrides the theme.
        RectWidget::bordered(UiRect::new(0.0, 0.0, w, h), theme.bg_panel, theme.border)
            .draw_surface(canvas, theme);

        self.task_rects_len = 0;
        let pad = 4.0;
        let is_vertical = matches!(self.panel_position.as_str(), "left" | "right");
        let item_h = (h - pad * 2.0).max(20.0);
        let item_w = (w - pad * 2.0).max(20.0);
        let gravity = self.popup_gravity();

        self.peek_hovered = false;
        self.desktop_switch_hovered = None;
        let mut start_cur = pad;
        let mut frame_hover: Option<(UiRect, InlineStr<64>)> = None;

        let mut app_slots =
            ArenaVec::with_capacity_in(self.quicklaunch_len + self.toplevels.len(), bump);
        let mut status_slots = ArenaVec::new_in(bump);
        let mut filtered_input = input.clone();
        if self.tray.is_dragging() {
            filtered_input.pointer_just_released = false;
            filtered_input.secondary_just_released = false;
        }
        if let Some(drag) = &mut self.app_drag {
            let (x, y) = input.pointer_pos;
            drag.active |= (x - drag.origin.0).hypot(y - drag.origin.1) >= 6.0;
            if drag.active {
                filtered_input.pointer_just_released = false;
                filtered_input.secondary_just_released = false;
            }
        }

        let plugins_len = self.plugins_len;
        let taskbar_idx = (0..plugins_len)
            .find(|&i| self.plugins[i] == PanelPlugin::Taskbar)
            .unwrap_or(plugins_len);
        let end_inset = if taskbar_idx + 1 < plugins_len
            && self.plugins[plugins_len - 1] == PanelPlugin::ShowDesktop
        {
            0.0
        } else {
            pad
        };
        let mut end_cur = if is_vertical { h } else { w } - end_inset;

        // 1. Plugins before Taskbar (left/top anchored).
        for i in 0..plugins_len {
            if is_vertical || self.plugins[i] != PanelPlugin::CpuLoad {
                continue;
            }
            self.render_plugin_item(
                i,
                false,
                &mut start_cur,
                &mut end_cur,
                0.0,
                is_vertical,
                pad,
                item_w,
                item_h,
                gravity,
                canvas,
                text,
                &filtered_input,
                theme,
                bump,
                &mut frame_hover,
                &mut app_slots,
                &mut status_slots,
            );
        }

        // 2. Plugins after Taskbar (laid out from right/bottom edge in reverse order).
        for i in (taskbar_idx + 1..plugins_len).rev() {
            if !is_vertical && self.plugins[i] == PanelPlugin::CpuLoad {
                continue;
            }
            let min_bound = start_cur + 48.0;
            self.render_plugin_item(
                i,
                true,
                &mut start_cur,
                &mut end_cur,
                min_bound,
                is_vertical,
                pad,
                item_w,
                item_h,
                gravity,
                canvas,
                text,
                &filtered_input,
                theme,
                bump,
                &mut frame_hover,
                &mut app_slots,
                &mut status_slots,
            );
        }

        // Reserve the system edges, then center the menu, launchers and running apps.
        if !is_vertical && taskbar_idx < plugins_len {
            let mut width = 4.0;
            for plugin in &self.plugins[..taskbar_idx] {
                width += match plugin {
                    PanelPlugin::CpuLoad => 0.0,
                    PanelPlugin::MainMenu => {
                        if self.panel_menu_show_text {
                            88.0
                        } else {
                            48.0
                        }
                    }
                    PanelPlugin::QuickLaunch => {
                        self.quicklaunch_len as f32
                            * (if self.panel_small_buttons { 34.0 } else { 48.0 })
                    }
                    PanelPlugin::DesktopSwitch => 44.0,
                    PanelPlugin::SearchBox | PanelPlugin::Address => 136.0,
                    _ => 32.0,
                };
            }
            for (_, win) in self.toplevels.iter() {
                if self.taskbar_current_desktop
                    && !win.on_desktop(self.current_desktop, &self.desktop_ids)
                {
                    continue;
                }
                let combined = self.panel_taskbar_grouping != TaskbarGrouping::Never;
                if combined
                    && (self.quicklaunch[..self.quicklaunch_len]
                        .iter()
                        .any(|pin| pinned_matches(pin, win))
                        || self
                            .toplevels
                            .iter()
                            .any(|(_, other)| win.app_group().matches(other) && other.id < win.id))
                {
                    continue;
                }
                width += if self.panel_small_buttons {
                    34.0
                } else if combined {
                    52.0
                } else {
                    152.0
                };
            }
            start_cur = ((w - width) * 0.5).min(end_cur - width).max(start_cur);
        }
        for i in 0..taskbar_idx {
            if !is_vertical && self.plugins[i] == PanelPlugin::CpuLoad {
                continue;
            }
            self.render_plugin_item(
                i,
                false,
                &mut start_cur,
                &mut end_cur,
                0.0,
                is_vertical,
                pad,
                item_w,
                item_h,
                gravity,
                canvas,
                text,
                &filtered_input,
                theme,
                bump,
                &mut frame_hover,
                &mut app_slots,
                &mut status_slots,
            );
        }

        if !self.peek_hovered {
            self.peek_hover_since = None;
        }
        if self.peek_active && self.peek_hover_since.is_none() {
            self.peek_active = false;
            self.pending_show_desktop = Some(false);
        }

        // 3. Taskbar in the middle space (with app icons + active/minimized/urgent indicators).
        let mut task_cur = start_cur + 4.0;
        let max_task_end = (end_cur - 4.0).max(task_cur);
        let current_desktop_only = self.taskbar_current_desktop;
        let desktop = self.current_desktop;
        let desktop_ids = self.desktop_ids;
        let visible = |candidate: &ToplevelSlot| {
            !current_desktop_only || candidate.on_desktop(desktop, &desktop_ids)
        };
        let task_count = self
            .toplevels
            .iter()
            .filter(|(_, win)| visible(win))
            .count();
        let avail = (max_task_end - task_cur).max(0.0);
        let compact_span = if self.panel_small_buttons { 28.0 } else { 44.0 };
        let combine = match self.panel_taskbar_grouping {
            TaskbarGrouping::Always => true,
            TaskbarGrouping::WhenFull => avail < task_count as f32 * (compact_span + pad),
            TaskbarGrouping::Never => false,
        };
        if combine != self.combine_tasks {
            self.combine_tasks = combine;
            self.app_order.fill(None);
            self.app_positions.fill(None);
            self.app_drag = None;
            if matches!(self.popup_state, PanelPopupState::Previews { .. }) {
                self.on_popup_closed();
                self.pending_popup = Some(PopupCommand::Close);
            }
        }
        let max_span = if self.panel_small_buttons {
            30.0
        } else if is_vertical {
            44.0
        } else if combine {
            48.0
        } else {
            148.0
        };
        let task_count = task_count.max(1) as f32;
        let task_span = (avail / task_count - pad).clamp(28.0, max_span);
        let task_group = |win: &ToplevelSlot| {
            let mut group = win.app_group();
            if !combine {
                group.app_id = InlineStr::new();
            }
            group
        };

        for (_, win) in self.toplevels.iter() {
            let pinned = combine
                && self.plugins[..self.plugins_len].contains(&PanelPlugin::QuickLaunch)
                && self.quicklaunch[..self.quicklaunch_len]
                    .iter()
                    .any(|pin| pinned_matches(pin, win));
            if pinned || !visible(win) {
                continue;
            }
            let group = task_group(win);
            let Some(first) = self
                .toplevels
                .iter()
                .find(|(_, candidate)| visible(candidate) && group.matches(candidate))
            else {
                continue;
            };
            if first.1.id != win.id {
                continue;
            }
            let mut window_count = 0;
            let (win_slot, _) = self
                .toplevels
                .iter()
                .filter(|(_, candidate)| visible(candidate) && group.matches(candidate))
                .inspect(|_| window_count += 1)
                .max_by_key(|(_, candidate)| candidate.active)
                .unwrap_or(first);
            if task_cur + 28.0 > max_task_end {
                break;
            }
            let draw_span = task_span.min(max_task_end - task_cur);
            let task_r = if is_vertical {
                UiRect::new(pad, task_cur, item_w, draw_span)
            } else {
                UiRect::new(task_cur, pad, draw_span, item_h)
            };
            app_slots.push((AppButton::Running(group, window_count, win_slot), task_r));
            task_cur += draw_span + pad;
        }

        let axis = |(x, y)| if is_vertical { y } else { x };
        let start = |rect: UiRect| axis((rect.x, rect.y));
        let length = |rect: UiRect| axis((rect.w, rect.h));
        let set_start = |rect: &mut UiRect, position| {
            if is_vertical {
                rect.y = position;
            } else {
                rect.x = position;
            }
        };
        let by_position = |(_, a): &(AppButton, UiRect), (_, b): &(AppButton, UiRect)| {
            start(*a).total_cmp(&start(*b))
        };
        app_slots.sort_unstable_by(by_position);
        status_slots.sort_unstable_by(by_position);

        // The application strip is independent. Gaps occupied by fixed panel controls
        // divide status items into separate strips with stable outer edges.
        let mut groups = ArenaVec::new_in(bump);
        let apps_len = app_slots.len();
        if apps_len != 0 {
            groups.push(0..apps_len);
        }
        let mut first = apps_len;
        for (previous, next) in status_slots.windows(2).enumerate() {
            let left = next[0].1;
            if start(next[1].1) - start(left) - length(left) > pad + 0.5
                || matches!(next[0].0, AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS))
                || matches!(next[1].0, AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS))
                || matches!(next[0].0, AppButton::Status(PanelPlugin::Tray, i) if i == MAX_PLUGINS + 1)
                || matches!(next[1].0, AppButton::Status(PanelPlugin::Tray, i) if i == MAX_PLUGINS + 1)
            {
                let split = apps_len + previous + 1;
                groups.push(first..split);
                first = split;
            }
        }
        app_slots.extend(status_slots.iter().copied());
        if first < app_slots.len() {
            groups.push(first..app_slots.len());
        }

        let mut buttons = ArenaVec::with_capacity_in(app_slots.len(), bump);
        buttons.extend(app_slots.iter().enumerate().map(|(index, (button, rect))| {
            let rank = self
                .app_order
                .iter()
                .position(|key| key.is_some_and(|key| key.matches(button.key())))
                .unwrap_or(MAX_MOVABLE_ITEMS);
            ((rank, index), *button, *rect)
        }));
        let place = |items: &mut [((usize, usize), AppButton, UiRect)], first: usize| {
            let mut position = start(app_slots[first].1);
            for (offset, (_, _, rect)) in items.iter_mut().enumerate() {
                if first < apps_len {
                    *rect = app_slots[first + offset].1;
                } else {
                    set_start(rect, position);
                    position += length(*rect) + pad;
                }
            }
        };
        for group in &groups {
            buttons[group.clone()].sort_unstable_by_key(|(rank, _, _)| *rank);
            place(&mut buttons[group.clone()], group.start);
        }

        let pointer = axis(input.pointer_pos);
        let hovered_slot = input
            .valid_pointer_pos()
            .and_then(|(x, y)| buttons.iter().position(|(_, _, rect)| rect.contains(x, y)));
        let arrow = buttons.iter().find_map(|(_, button, rect)| {
            matches!(button, AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS)).then_some(*rect)
        });
        self.tray.geometry(w, h, arrow);
        if input.pointer_just_pressed {
            let press = input.primary_press_pos.unwrap_or(input.pointer_pos);
            let pressed_slot = buttons
                .iter()
                .position(|(_, _, rect)| rect.contains(press.0, press.1));
            if let Some(AppButton::Tray(_, slot)) = pressed_slot.map(|i| buttons[i].1) {
                if matches!(
                    self.popup_state,
                    PanelPopupState::Previews { .. }
                        | PanelPopupState::DesktopFlyout { .. }
                        | PanelPopupState::Tooltip { .. }
                ) {
                    self.on_popup_closed();
                    self.pending_popup = Some(PopupCommand::Close);
                }
                self.tray.begin(tray::Surface::Bar, slot, press);
            } else if !self.panel_locked {
                self.app_drag = pressed_slot
                    .filter(|i| {
                        !matches!(
                            buttons[*i].1,
                            AppButton::Status(
                                PanelPlugin::Tray | PanelPlugin::KbIndicator | PanelPlugin::Clock,
                                _
                            )
                        )
                    })
                    .map(|i| AppDrag {
                        key: buttons[i].1.key(),
                        origin: press,
                        grab_offset: axis(press) - start(buttons[i].2),
                        active: false,
                    });
            }
        }
        let outcome = self.tray.update(tray::Surface::Bar, input);
        self.apply_tray_outcome(outcome);
        if outcome.suppress_click || self.tray.is_dragging() {
            filtered_input.pointer_just_released = false;
            filtered_input.secondary_just_released = false;
        }
        if self.tray.wants_popup() {
            if let Some(rect) = arrow {
                let request = self.hidden_tray_request(rect, false);
                self.tray.open(request);
                self.popup_state = PanelPopupState::HiddenTray;
                self.pending_popup = Some(PopupCommand::Open(request));
            }
        }
        let dragging = self.app_drag.as_ref().is_some_and(|d| d.active)
            || self.tray.is_dragging()
            || outcome.suppress_click;
        let drag_index = self
            .app_drag
            .as_ref()
            .filter(|d| d.active)
            .and_then(|d| {
                buttons
                    .iter()
                    .position(|(_, button, _)| d.key.matches(button.key()))
            })
            .or_else(|| {
                self.tray.dragged_from(tray::Surface::Bar).and_then(|slot| {
                    buttons.iter().position(
                        |(_, button, _)| matches!(button, AppButton::Tray(_, id) if *id == slot),
                    )
                })
            });
        let drag_group =
            drag_index.and_then(|index| groups.iter().find(|group| group.contains(&index)));
        if let Some((from, to, group)) = drag_index
            .zip(hovered_slot)
            .zip(drag_group)
            .map(|((from, to), group)| (from, to, group))
            .filter(|(_, to, group)| {
                group.contains(to)
                    && !matches!(
                        buttons[*to].1,
                        AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS)
                    )
            })
        {
            let rect = buttons[to].2;
            let center = start(rect) + length(rect) * 0.5;
            let moved = if from < to && pointer >= center {
                buttons[from..=to].rotate_left(1);
                true
            } else if from > to && pointer <= center {
                buttons[to..=from].rotate_right(1);
                true
            } else {
                false
            };
            if moved {
                place(&mut buttons[group.clone()], group.start);
                self.app_order.fill(None);
                for (slot, (_, button, _)) in self.app_order.iter_mut().zip(buttons.iter()) {
                    *slot = Some(button.key());
                }
            }
        }
        let now = Instant::now();
        let elapsed = self
            .app_animation_frame
            .map_or(APP_ANIMATION_FRAME, |last| now.duration_since(last));
        let progress = 1.0 - (-elapsed.as_secs_f32() / 0.035).exp();
        let animate = dragging || self.app_animation_frame.is_some();
        let held = self.app_drag.as_ref().filter(|drag| {
            drag.active && input.pointer_pressed && input.valid_pointer_pos().is_some()
        });
        let mut positions = [None; MAX_MOVABLE_ITEMS];
        let mut layouts = ArenaVec::with_capacity_in(buttons.len(), bump);
        let mut unsettled = false;
        for (index, (_, button, slot)) in buttons.iter().copied().enumerate() {
            let target = start(slot);
            let key = button.key();
            let lifted = held.filter(|drag| drag.key.matches(key)).zip(drag_group);
            let position = if let Some((drag, group)) = lifted {
                let first = start(app_slots[group.start].1);
                let last = app_slots[group.end - 1].1;
                let end = start(last) + length(last) - length(slot);
                (pointer - drag.grab_offset).clamp(first, end.max(first))
            } else if animate {
                let previous = self
                    .app_positions
                    .iter()
                    .flatten()
                    .find_map(|(old, position)| old.matches(key).then_some(*position))
                    .unwrap_or(target);
                if (target - previous).abs() <= 0.5 {
                    target
                } else {
                    unsettled = true;
                    previous + (target - previous) * progress
                }
            } else {
                target
            };
            if let Some(entry) = positions.get_mut(index) {
                *entry = Some((key, position));
            }
            let mut rect = slot;
            set_start(&mut rect, position);
            let tray_ghost = match button {
                AppButton::Tray(_, slot) => self
                    .tray
                    .ghost(tray::Surface::Bar)
                    .filter(|(id, _)| *id == slot),
                _ => None,
            };
            if let Some((_, (x, y))) = tray_ghost {
                rect.x = x - rect.w * 0.5;
                rect.y = y - rect.h * 0.5;
            }
            layouts.push((button, slot, rect, lifted.is_some() || tray_ghost.is_some()));
        }
        self.app_positions = positions;
        self.app_animation_frame = unsettled.then_some(now);
        self.app_animation_redraw_requested = false;
        let forward =
            held.is_some_and(|drag| pointer >= axis(drag.origin)) || self.tray.forward(is_vertical);
        if !input.pointer_pressed {
            self.app_drag = None;
        }
        let input = &filtered_input;

        let mut lifted_rect = None;
        for (button, task_r, visual, lifted) in layouts
            .iter()
            .copied()
            .filter(|item| !item.3)
            .chain(layouts.iter().copied().filter(|item| item.3))
        {
            if lifted {
                let accent = with_alpha(theme.accent, 255);
                let marker = if is_vertical {
                    let y = if forward {
                        task_r.y + task_r.h
                    } else {
                        task_r.y
                    };
                    UiRect::new(task_r.x + 5.0, y - 1.5, task_r.w - 10.0, 3.0)
                } else {
                    let x = if forward {
                        task_r.x + task_r.w
                    } else {
                        task_r.x
                    };
                    UiRect::new(x - 1.5, task_r.y + 5.0, 3.0, task_r.h - 10.0)
                };
                canvas.fill_rounded_rect(marker, 1.5, accent);
                canvas.fill_rounded_rect(visual, 5.0, with_alpha(theme.bg_panel, 255));
                lifted_rect = Some(visual);
            }
            let (window_count, win) = match button {
                AppButton::Status(..) | AppButton::Tray(..) => {
                    let mut status_input = input.clone();
                    let (x, y) = input.pointer_pos;
                    status_input.pointer_pos = if task_r.contains(x, y) {
                        (x + visual.x - task_r.x, y + visual.y - task_r.y)
                    } else {
                        (f32::NAN, f32::NAN)
                    };
                    self.render_status_item(
                        button,
                        visual,
                        gravity,
                        canvas,
                        text,
                        &status_input,
                        theme,
                        bump,
                        &mut frame_hover,
                    );
                    continue;
                }
                AppButton::Pinned(q_idx) => {
                    let r = visual;
                    let ql = self.quicklaunch[q_idx];
                    let mut window_count = 0;
                    let running = self
                        .toplevels
                        .iter()
                        .filter(|(_, win)| combine && pinned_matches(&ql, win))
                        .inspect(|_| window_count += 1)
                        .max_by_key(|(_, win)| win.active)
                        .map(|(_, win)| *win);
                    if let Some(win) = running {
                        if self.task_rects_len < self.task_rects.len() {
                            self.task_rects[self.task_rects_len] = (win.id, task_r);
                            self.task_rects_len += 1;
                        }
                    }
                    self.draw_icon_button(
                        canvas,
                        text,
                        input,
                        theme,
                        r,
                        ql.icon.as_str(),
                        ql.label.as_str(),
                        false,
                        false,
                        running.map(|win| (window_count, win.active)),
                    );
                    let hovered = task_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hovered {
                        frame_hover = Some((r, InlineStr::from_str_truncate(ql.label.as_str())));
                    }
                    if hovered && input.secondary_just_released {
                        self.popup_state = PanelPopupState::QuickLaunchContext { idx: q_idx };
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect: task_r,
                            width: 220,
                            height: 142,
                            gravity,
                            grab: true,
                        }));
                    } else if hovered && input.pointer_just_released {
                        if let Some(win) = running {
                            self.pending_action = Some(ToplevelActionRequest {
                                id: win.id,
                                action: if win.active && !win.minimized {
                                    ToplevelAction::ToggleMinimize
                                } else {
                                    ToplevelAction::Activate
                                },
                            });
                        } else {
                            spawn_sibling(ql.cmd.as_str());
                        }
                    }
                    continue;
                }
                AppButton::Running(_, count, slot) => {
                    let Some(win) = self.toplevels.get(slot).copied() else {
                        continue;
                    };
                    (count, win)
                }
            };
            if self.task_rects_len < self.task_rects.len() {
                self.task_rects[self.task_rects_len] = (win.id, task_r);
                self.task_rects_len += 1;
            }

            let pointer_hovered = self.dnd_hover_pos.is_none()
                && task_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let dnd_hovered = self
                .dnd_hover_pos
                .is_some_and(|(dx, dy)| task_r.contains(dx, dy));
            let hovered = pointer_hovered || dnd_hovered;
            let fill = if win.urgent {
                theme.danger
            } else if win.active {
                theme.bg_active
            } else if hovered {
                theme.bg_hover
            } else {
                theme.bg_widget
            };
            draw_running_task(canvas, theme, visual, fill, window_count);
            if dnd_hovered {
                RectWidget::bordered(
                    visual,
                    ColorRgba::rgba(theme.accent.r, theme.accent.g, theme.accent.b, 85),
                    theme.accent,
                )
                .draw(canvas, theme);
            }

            let show_title = !combine && !is_vertical && visual.w >= 76.0;
            let button_icon_size = if self.panel_small_buttons { 20.0 } else { 32.0 };
            let icon_sz = (self.panel_icon_size as f32)
                .min(visual.h.min(visual.w) - 6.0)
                .min(button_icon_size);
            let icon_r = UiRect::new(
                if show_title {
                    visual.x + 5.0
                } else {
                    visual.x + (visual.w - icon_sz) * 0.5
                },
                visual.y + (visual.h - icon_sz) * 0.5,
                icon_sz,
                icon_sz,
            );
            let fg = if win.minimized {
                theme.text_secondary
            } else {
                theme.text_primary
            };
            let icon_key = if !win.icon_name.is_empty() {
                win.icon_name.as_str()
            } else {
                win.app_id.as_str()
            };
            let _drew_icon = (!icon_key.is_empty()
                && self.icon_cache.draw_icon(canvas, icon_key, icon_r, fg))
                || self
                    .icon_cache
                    .draw_icon(canvas, "application-x-executable", icon_r, fg);

            if show_title {
                let title = if win.title.is_empty() {
                    win.app_id.as_str()
                } else {
                    win.title.as_str()
                };
                canvas.draw_text(
                    text,
                    title,
                    UiRect::new(
                        icon_r.x + icon_sz + 5.0,
                        visual.y,
                        visual.w - icon_sz - 14.0,
                        visual.h,
                    ),
                    fg,
                    theme.font_size,
                );
            }
            if pointer_hovered {
                let tip_str = if !win.title.is_empty() {
                    win.title.as_str()
                } else {
                    win.app_id.as_str()
                };
                frame_hover = Some((task_r, InlineStr::from_str_truncate(tip_str)));
            }
            if pointer_hovered && input.secondary_just_released {
                self.popup_state = PanelPopupState::TaskContext { win_id: win.id };
                self.tooltip_open = false;
                self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                    anchor_rect: task_r,
                    width: 156,
                    height: 100,
                    gravity,
                    grab: true,
                }));
            } else if pointer_hovered && input.pointer_just_released {
                let action = if win.active && !win.minimized {
                    ToplevelAction::ToggleMinimize
                } else {
                    ToplevelAction::Activate
                };
                self.pending_action = Some(ToplevelActionRequest { id: win.id, action });
            }
        }

        self.update_preview_layout();
        if let Some(rect) = lifted_rect {
            canvas.stroke_rounded_rect(rect, 5.0, 2.0, with_alpha(theme.accent, 255));
        }
        if let Some((slot, (gx, gy))) = self.tray.ghost(tray::Surface::Bar) {
            if self.tray.dragged_from(tray::Surface::Popup) == Some(slot) {
                if self.tray.bar_drop_zone().contains(gx, gy) {
                    if let Some(arrow_r) = arrow {
                        let drop_r = UiRect::new(
                            (gx - 18.0).clamp(4.0, (w - 40.0).max(4.0)),
                            if is_vertical {
                                (gy - 18.0).clamp(4.0, (h - 40.0).max(4.0))
                            } else {
                                arrow_r.y
                            },
                            36.0,
                            if is_vertical { 36.0 } else { arrow_r.h },
                        );
                        canvas.fill_rounded_rect(drop_r, 6.0, with_alpha(theme.accent, 64));
                        canvas.stroke_rounded_rect(drop_r, 6.0, 1.5, with_alpha(theme.accent, 220));
                    }
                }
                let idle = InputState {
                    pointer_pos: (f32::NAN, f32::NAN),
                    ..InputState::new()
                };
                self.render_status_item(
                    AppButton::Tray(MAX_PLUGINS, slot),
                    UiRect::new(gx - 16.0, gy - 16.0, 32.0, 32.0),
                    gravity,
                    canvas,
                    text,
                    &idle,
                    theme,
                    bump,
                    &mut None,
                );
            }
        }

        let (x, y) = input.pointer_pos;
        if filtered_input.secondary_just_released
            && self.pending_popup.is_none()
            && !self.secondary_handled
            && UiRect::new(0.0, 0.0, w, h).contains(x, y)
        {
            let anchor_rect = match self.panel_position.as_str() {
                "left" => UiRect::new(w - 1.0, y.floor(), 1.0, 1.0),
                "right" => UiRect::new(0.0, y.floor(), 1.0, 1.0),
                _ => UiRect::new(x.floor(), 0.0, 1.0, h),
            };
            let width = if is_vertical {
                context::WIDTH
            } else {
                context::WIDTH.min(canvas.width())
            };
            let child_left = match self.panel_position.as_str() {
                "right" => true,
                "left" => false,
                _ => x + width as f32 > w && x >= w * 0.5,
            };
            let gravity = match (self.panel_position.as_str(), child_left) {
                ("bottom", false) => PopupGravity::TopRight,
                ("bottom", true) => PopupGravity::TopLeft,
                (_, false) => PopupGravity::BottomRight,
                (_, true) => PopupGravity::BottomLeft,
            };
            self.popup_state = PanelPopupState::SettingsMenu(context::MenuState::new(child_left));
            self.tooltip_open = false;
            self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                anchor_rect,
                width,
                height: context::HEIGHT,
                gravity,
                grab: true,
            }));
        }

        if let Some((dx, dy)) = self.dnd_hover_pos {
            self.update_dnd_hover_task(dx, dy);
            let _ = self.check_dnd_hover_timer();
        }

        let preview_group = if !dragging && self.dnd_hover_pos.is_none() {
            self.hit_test_taskbar(input.pointer_pos.0, input.pointer_pos.1)
                .and_then(|id| {
                    let group = self
                        .toplevels
                        .iter()
                        .find(|(_, w)| w.id == id)
                        .map(|(_, w)| task_group(w))?;
                    let rect = self.task_rects[..self.task_rects_len]
                        .iter()
                        .find(|(key, _)| *key == id)?
                        .1;
                    Some((group, rect))
                })
        } else {
            None
        };
        let span = if is_vertical { 480 } else { canvas.width() };
        if self.pending_popup.is_none()
            && matches!(
                self.popup_state,
                PanelPopupState::None
                    | PanelPopupState::Tooltip { .. }
                    | PanelPopupState::Previews { .. }
                    | PanelPopupState::DesktopFlyout { .. }
            )
        {
            if let Some((group, rect)) = preview_group {
                self.preview_exit = None;
                self.preview_entered = false;
                let already = matches!(self.popup_state, PanelPopupState::Previews { group: current, .. } if current.matches_group(group));
                let since = match self.preview_hover {
                    Some((id, since)) if id == group.id => since,
                    _ => Instant::now(),
                };
                self.preview_hover = Some((group.id, since));
                if !already {
                    let multiple = self
                        .toplevels
                        .iter()
                        .filter(|(_, w)| group.matches(w))
                        .nth(1)
                        .is_some();
                    if (input.pointer_just_released && multiple)
                        || (!input.pointer_pressed && since.elapsed() >= Duration::from_millis(350))
                    {
                        if input.pointer_just_released && multiple {
                            self.pending_action = None;
                        }
                        self.open_previews(group, rect, span);
                    }
                } else if input.pointer_just_released {
                    let multiple = self
                        .toplevels
                        .iter()
                        .filter(|(_, w)| group.matches(w))
                        .nth(1)
                        .is_some();
                    if multiple {
                        self.pending_action = None;
                    }
                }
                frame_hover = None;
            } else {
                let left_icon = self.preview_hover.take().is_some();
                if matches!(self.popup_state, PanelPopupState::Previews { .. })
                    && (left_icon || !input.pointer_left)
                {
                    self.preview_exit.get_or_insert_with(Instant::now);
                }
            }
            if matches!(self.popup_state, PanelPopupState::Previews { .. })
                && self
                    .preview_exit
                    .is_some_and(|since| since.elapsed() >= Duration::from_millis(260))
            {
                self.on_popup_closed();
                self.pending_popup = Some(PopupCommand::Close);
            }
        }
        if self.pending_popup.is_none()
            && matches!(
                self.popup_state,
                PanelPopupState::None
                    | PanelPopupState::Tooltip { .. }
                    | PanelPopupState::Previews { .. }
                    | PanelPopupState::DesktopFlyout { .. }
            )
        {
            if !dragging && self.dnd_hover_pos.is_none() {
                if let Some(rect) = self.desktop_switch_hovered {
                    self.desktop_flyout_exit = None;
                    self.desktop_flyout_entered = false;
                    let since = *self.desktop_hover.get_or_insert_with(Instant::now);
                    if !matches!(self.popup_state, PanelPopupState::DesktopFlyout { .. })
                        && !input.pointer_pressed
                        && since.elapsed() >= DESKTOP_FLYOUT_HOVER_DELAY
                    {
                        self.open_desktop_flyout(rect, span);
                    }
                    frame_hover = None;
                } else {
                    let left_btn = self.desktop_hover.take().is_some();
                    if matches!(self.popup_state, PanelPopupState::DesktopFlyout { .. })
                        && (left_btn || !input.pointer_left)
                    {
                        self.desktop_flyout_exit.get_or_insert_with(Instant::now);
                    }
                }
            } else {
                self.desktop_hover = None;
            }
            if matches!(self.popup_state, PanelPopupState::DesktopFlyout { .. })
                && self
                    .desktop_flyout_exit
                    .is_some_and(|since| since.elapsed() >= DESKTOP_FLYOUT_EXIT_DELAY)
            {
                self.on_popup_closed();
                self.pending_popup = Some(PopupCommand::Close);
            }
        }
        if dragging || self.dnd_hover_pos.is_some() {
            if self.tooltip_open {
                self.pending_popup = Some(PopupCommand::Close);
                self.popup_state = PanelPopupState::None;
                self.tooltip_open = false;
            }
            self.hover_target = None;
            self.hover_since = None;
        } else if matches!(
            self.popup_state,
            PanelPopupState::None | PanelPopupState::Tooltip { .. }
        ) && self.pending_popup.is_none()
        {
            if let Some((rect, tip)) = frame_hover {
                if tip.is_empty() {
                    if self.tooltip_open {
                        self.pending_popup = Some(PopupCommand::Close);
                        self.popup_state = PanelPopupState::None;
                        self.tooltip_open = false;
                    }
                    self.hover_target = None;
                    self.hover_since = None;
                } else if self
                    .hover_target
                    .as_ref()
                    .is_some_and(|(r, t)| *r == rect && *t == tip)
                {
                    if !self.tooltip_open
                        && !input.pointer_pressed
                        && self
                            .hover_since
                            .is_some_and(|since| since.elapsed() >= Duration::from_millis(450))
                    {
                        let est_w = ((tip.as_str().chars().count() as f32 * 7.5) + 20.0)
                            .clamp(64.0, 260.0) as u32;
                        self.tooltip_open = true;
                        self.popup_state = PanelPopupState::Tooltip { text: tip };
                        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
                            anchor_rect: rect,
                            width: est_w,
                            height: 26,
                            gravity: self.bubble_gravity(),
                            grab: false,
                        }));
                    }
                } else {
                    if self.tooltip_open {
                        self.pending_popup = Some(PopupCommand::Close);
                        self.popup_state = PanelPopupState::None;
                        self.tooltip_open = false;
                    }
                    self.hover_target = Some((rect, tip));
                    self.hover_since = Some(Instant::now());
                }
            } else {
                if self.tooltip_open {
                    self.pending_popup = Some(PopupCommand::Close);
                    self.popup_state = PanelPopupState::None;
                    self.tooltip_open = false;
                }
                self.hover_target = None;
                self.hover_since = None;
            }
        }

        if self.previews.is_active()
            && !matches!(
                self.popup_state,
                PanelPopupState::Previews { .. } | PanelPopupState::Overview { .. }
            )
        {
            self.previews.clear();
            self.preview_exit = None;
        }

        let _ = SeparatorWidget::horizontal;
        true
    }
}

struct CachedTrayEntry {
    service: String,
    item_id: InlineStr<32>,
    title: InlineStr<48>,
    icon_name: IconRef,
    menu_path: InlineStr<96>,
}

fn strip_dbusmenu_mnemonic(raw: &str) -> InlineStr<64> {
    let mut out = InlineStr::<64>::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if let Some(&next) = chars.peek() {
                if next == '_' {
                    out.push_char('_');
                    chars.next();
                }
                continue;
            }
        }
        out.push_char(c);
    }
    out
}

fn parse_dbusmenu_children(
    children: &[OwnedValue],
    out: &mut [DbusMenuEntry; MAX_DBUSMENU_ITEMS],
) -> usize {
    let mut len = 0usize;
    for child in children {
        if len >= MAX_DBUSMENU_ITEMS {
            break;
        }
        let Ok((id, props, _sub)) =
            <(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>::try_from(child.clone())
        else {
            continue;
        };
        let visible = props
            .get("visible")
            .and_then(|v| bool::try_from(v.clone()).ok())
            .unwrap_or(true);
        if !visible {
            continue;
        }
        let is_sep = props
            .get("type")
            .and_then(|v| <&str>::try_from(v).ok())
            .is_some_and(|t| t == "separator");
        let enabled = props
            .get("enabled")
            .and_then(|v| bool::try_from(v.clone()).ok())
            .unwrap_or(true);
        let label_raw = props
            .get("label")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("");
        let icon_raw = props
            .get("icon-name")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("");
        let toggle_type = props
            .get("toggle-type")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("");
        let checked = if toggle_type == "checkmark" || toggle_type == "radio" {
            let state = props
                .get("toggle-state")
                .and_then(|v| i32::try_from(v.clone()).ok())
                .unwrap_or(0);
            Some(state == 1)
        } else {
            None
        };
        if !is_sep && label_raw.trim().is_empty() {
            continue;
        }
        out[len] = DbusMenuEntry {
            id,
            label: strip_dbusmenu_mnemonic(label_raw.trim()),
            icon_name: InlineStr::from_str_truncate(icon_raw),
            enabled,
            is_separator: is_sep,
            checked,
        };
        len += 1;
    }
    len
}

fn run_dbusmenu_worker(cmd_rx: mpsc::Receiver<DbusMenuCmd>, tx: WakingSender<TrayWatcherEvent>) {
    let conn = match zbus::blocking::Connection::session() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-panel: sin conexión D-Bus en worker dbusmenu: {err}");
            return;
        }
    };
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            DbusMenuCmd::SaveHiddenTray { id, hidden } => {
                let mut cfg = ArenaConfig::load_or_default();
                if id.is_empty() {
                    cfg.panel_hidden_tray_icons = InlineStr::new();
                } else {
                    settings::toggle_list(
                        &mut cfg.panel_hidden_tray_icons,
                        |entry| entry == id.as_str(),
                        id.as_str(),
                        hidden,
                    );
                }
                let _ = cfg.save();
            }
            DbusMenuCmd::FetchMenu {
                bus_name,
                menu_path,
                anchor_rect,
                slot,
                service,
                item_id,
                open_fallback_menu,
            } => {
                let mut items = Box::new([DbusMenuEntry::default(); MAX_DBUSMENU_ITEMS]);
                let mut len = 0usize;
                if let Ok(proxy) = zbus::blocking::Proxy::new(
                    &conn,
                    bus_name.as_str(),
                    menu_path.as_str(),
                    "com.canonical.dbusmenu",
                ) {
                    let _ = proxy.call::<_, _, bool>("AboutToShow", &(0i32,));
                    let empty_props: &[&str] = &[];
                    if let Ok((_rev, (_root_id, _root_props, children))) =
                        proxy.call::<_, _, (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>))>(
                            "GetLayout",
                            &(0i32, 1i32, empty_props),
                        )
                    {
                        len = parse_dbusmenu_children(&children, &mut items);
                    }
                }
                if len > 0 || open_fallback_menu {
                    let _ = tx.send(TrayWatcherEvent::DbusMenuReady {
                        bus_name,
                        menu_path,
                        anchor_rect,
                        slot,
                        service,
                        item_id,
                        open_fallback_menu,
                        items,
                        len,
                    });
                } else {
                    let (act_bus, obj_path) = parse_sni_target(service.as_str());
                    if let Ok(proxy) = zbus::blocking::Proxy::new(
                        &conn,
                        act_bus,
                        obj_path,
                        "org.kde.StatusNotifierItem",
                    ) {
                        let _ = proxy.call::<_, _, ()>("Activate", &(0i32, 0i32));
                    }
                }
            }
            DbusMenuCmd::ClickItem {
                bus_name,
                menu_path,
                item_id,
            } => {
                if let Ok(proxy) = zbus::blocking::Proxy::new(
                    &conn,
                    bus_name.as_str(),
                    menu_path.as_str(),
                    "com.canonical.dbusmenu",
                ) {
                    let _ =
                        proxy.call::<_, _, ()>("Event", &(item_id, "clicked", Value::I32(0), 0u32));
                }
            }
            DbusMenuCmd::ActivateSni { service } => {
                let (bus_name, obj_path) = parse_sni_target(service.as_str());
                if let Ok(proxy) = zbus::blocking::Proxy::new(
                    &conn,
                    bus_name,
                    obj_path,
                    "org.kde.StatusNotifierItem",
                ) {
                    let _ = proxy.call::<_, _, ()>("Activate", &(0i32, 0i32));
                }
            }
        }
    }
}

fn uncached_blocking_proxy<'a>(
    conn: &zbus::blocking::Connection,
    destination: &'a str,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<zbus::blocking::Proxy<'a>> {
    zbus::blocking::proxy::Builder::<zbus::blocking::Proxy<'a>>::new(conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .build()
}

fn run_sni_poller(
    notify_rx: mpsc::Receiver<()>,
    items: Arc<Mutex<Vec<String>>>,
    tx: WakingSender<TrayWatcherEvent>,
    host_fallback: bool,
) {
    let conn = match zbus::blocking::Connection::session() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-panel: sin conexión D-Bus en poller SNI: {err}");
            return;
        }
    };
    let (wake_tx, wake_rx) = mpsc::channel();
    // Subscribe to targeted D-Bus signals before initial discovery so nothing is missed.
    let Ok(dbus_match) = uncached_blocking_proxy(
        &conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    ) else {
        return;
    };
    for rule in [
        "type='signal',interface='org.kde.StatusNotifierWatcher'",
        "type='signal',interface='org.kde.StatusNotifierItem'",
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'",
        "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.kde.StatusNotifierItem'",
        "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.kde.StatusNotifierWatcher'",
    ] {
        if let Err(err) = dbus_match.call::<_, _, ()>("AddMatch", &(rule,)) {
            eprintln!("rx-panel: AddMatch falló en poller SNI ({rule}): {err}");
            return;
        }
    }
    let mut signals = zbus::blocking::MessageIterator::from(&conn);
    let signal_tx = wake_tx.clone();
    let signal_items = Arc::clone(&items);
    std::thread::spawn(move || {
        for message in &mut signals {
            let Ok(message) = message else {
                break;
            };
            if message.message_type() != zbus::message::Type::Signal {
                continue;
            }
            let header = message.header();
            let interface = header.interface().map(|v| v.as_str()).unwrap_or("");
            if interface == "org.freedesktop.DBus" {
                let Ok((name, _, owner)) = message.body().deserialize::<(String, String, String)>()
                else {
                    continue;
                };
                if name.starts_with("org.kde.StatusNotifierItem-") && !owner.is_empty() {
                    if let Ok(mut list) = signal_items.lock() {
                        if !list.contains(&name) {
                            list.push(name);
                        }
                    }
                    if signal_tx.send(()).is_err() {
                        break;
                    }
                    continue;
                }
                let known_service = signal_items
                    .lock()
                    .ok()
                    .is_some_and(|list| list.iter().any(|entry| parse_sni_target(entry).0 == name));
                if known_service && signal_tx.send(()).is_err() {
                    break;
                }
                continue;
            }
            if matches!(
                interface,
                "org.kde.StatusNotifierWatcher"
                    | "org.kde.StatusNotifierItem"
                    | "org.freedesktop.DBus.Properties"
            ) && signal_tx.send(()).is_err()
            {
                break;
            }
        }
    });
    let initial_tx = wake_tx.clone();
    std::thread::spawn(move || {
        while notify_rx.recv().is_ok() {
            if wake_tx.send(()).is_err() {
                break;
            }
        }
    });
    let _ = initial_tx.send(());
    let mut host_registered = false;
    let mut discovered_names = false;
    let mut cache: Vec<CachedTrayEntry> = Vec::new();
    loop {
        if wake_rx.recv().is_err() {
            break;
        }
        while wake_rx.try_recv().is_ok() {}

        if host_fallback {
            if let Ok(watcher) = uncached_blocking_proxy(
                &conn,
                "org.kde.StatusNotifierWatcher",
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
            ) {
                if !host_registered {
                    let host_name = format!("org.kde.StatusNotifierHost-{}", std::process::id());
                    if let Err(err) =
                        watcher.call::<_, _, ()>("RegisterStatusNotifierHost", &(host_name,))
                    {
                        eprintln!("rx-panel: aviso RegisterStatusNotifierHost fallback: {err}");
                    } else {
                        host_registered = true;
                    }
                }
                if let Ok(reg_items) =
                    watcher.get_property::<Vec<String>>("RegisteredStatusNotifierItems")
                {
                    if let Ok(mut list) = items.lock() {
                        for name in reg_items {
                            if !list.contains(&name) {
                                list.push(name);
                            }
                        }
                    }
                }
            }
        }

        let dbus_proxy = uncached_blocking_proxy(
            &conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        );

        if let Ok(ref dbus) = dbus_proxy {
            if !discovered_names {
                discovered_names = true;
                if let Ok(names) = dbus.call::<_, _, Vec<String>>("ListNames", &()) {
                    if let Ok(mut list) = items.lock() {
                        for name in names {
                            if name.starts_with("org.kde.StatusNotifierItem-")
                                && !list.contains(&name)
                            {
                                list.push(name);
                            }
                        }
                    }
                }
            }
        }

        let snapshot: Vec<String> = items.lock().map(|g| g.clone()).unwrap_or_default();
        if snapshot.is_empty() && cache.is_empty() {
            continue;
        }

        for full in &snapshot {
            let (bus_name, obj_path) = parse_sni_target(full);
            if let Ok(ref dbus) = dbus_proxy {
                if matches!(
                    dbus.call::<_, _, bool>("NameHasOwner", &(bus_name,)),
                    Ok(false)
                ) {
                    if let Ok(mut list) = items.lock() {
                        list.retain(|entry| entry != full);
                    }
                    cache.retain(|c| c.service != *full);
                    let _ = tx.send(TrayWatcherEvent::Remove(InlineStr::from_str_truncate(full)));
                    continue;
                }
            }

            let Ok(item_proxy) =
                uncached_blocking_proxy(&conn, bus_name, obj_path, "org.kde.StatusNotifierItem")
            else {
                continue;
            };

            let id_prop: String = item_proxy.get_property("Id").unwrap_or_default();
            let title_prop: String = item_proxy.get_property("Title").unwrap_or_default();
            let icon_prop: String = item_proxy.get_property("IconName").unwrap_or_default();
            let menu_prop: String = item_proxy
                .get_property::<OwnedObjectPath>("Menu")
                .map(|p| p.as_str().to_string())
                .unwrap_or_default();

            let item_id = InlineStr::from_str_truncate(&id_prop);
            let label = format_compact_tray_label(full, &id_prop, &title_prop, &icon_prop);
            // Chromium-based applications can share this SNI ID. Resolve the
            // bus owner before assigning ChatGPT's icon.
            let icon_name = if id_prop == "chrome_status_icon_1"
                && icon_prop.is_empty()
                && dbus_proxy
                    .as_ref()
                    .ok()
                    .and_then(|proxy| {
                        proxy
                            .call::<_, _, u32>("GetConnectionUnixProcessID", &(bus_name,))
                            .ok()
                    })
                    .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).ok())
                    .is_some_and(|path| path == std::path::Path::new("/usr/lib/chatgpt/ChatGPT"))
            {
                InlineStr::from_str_truncate(CHATGPT_TRAY_ICON)
            } else {
                InlineStr::from_str_truncate(&icon_prop)
            };
            let menu_path = InlineStr::from_str_truncate(&menu_prop);

            let unchanged = cache.iter().find(|c| c.service == *full).is_some_and(|c| {
                c.item_id == item_id
                    && c.title == label
                    && c.icon_name == icon_name
                    && c.menu_path == menu_path
            });
            if unchanged {
                continue;
            }

            if let Ok(pixmaps) = item_proxy.get_property::<Vec<(i32, i32, Vec<u8>)>>("IconPixmap") {
                if let Some((pw, ph, bytes)) = pixmaps.into_iter().max_by_key(|(w, h, _)| w * h) {
                    if pw > 0 && ph > 0 && !bytes.is_empty() {
                        let _ = tx.send(TrayWatcherEvent::UpsertPixmap {
                            service: InlineStr::from_str_truncate(full),
                            width: pw,
                            height: ph,
                            argb_be: bytes,
                        });
                    }
                }
            }

            if let Some(existing) = cache.iter_mut().find(|c| c.service == *full) {
                existing.item_id = item_id;
                existing.title = label;
                existing.icon_name = icon_name;
                existing.menu_path = menu_path;
            } else {
                cache.push(CachedTrayEntry {
                    service: full.clone(),
                    item_id,
                    title: label,
                    icon_name,
                    menu_path,
                });
            }

            let _ = tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
                service: InlineStr::from_str_truncate(full),
                item_id,
                title: label,
                icon_name,
                menu_path,
            })));
        }
    }
}

fn sync_kwin_desktops(vdm: &zbus::blocking::Proxy<'_>) -> (Vec<String>, usize) {
    // KWin's position field can arrive unsigned even when introspection advertises it as signed.
    let mut desktops = vdm
        .get_property::<Vec<(u32, String, String)>>("desktops")
        .unwrap_or_else(|_| {
            vdm.get_property::<Vec<(i32, String, String)>>("desktops")
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(position, id, name)| {
                    u32::try_from(position)
                        .ok()
                        .map(|position| (position, id, name))
                })
                .collect()
        });
    desktops.sort_by_key(|(pos, _, _)| *pos);
    let current_uuid: String = vdm.get_property("current").unwrap_or_default();
    let uuids: Vec<String> = desktops.iter().map(|(_, uuid, _)| uuid.clone()).collect();
    let current_idx = uuids.iter().position(|u| u == &current_uuid).unwrap_or(0);
    (uuids, current_idx)
}

fn run_kwin_pager_worker(desktop_rx: mpsc::Receiver<usize>, tx: WakingSender<TrayWatcherEvent>) {
    if desktops::labwc_session() {
        desktops::run_labwc_worker(desktop_rx);
        return;
    }
    let conn = match zbus::blocking::Connection::session() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-panel: sin conexión D-Bus para KWin VirtualDesktopManager: {err}");
            return;
        }
    };
    let Ok(rule) = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path("/VirtualDesktopManager")
        .map(|b| b.build())
    else {
        return;
    };
    let Ok(mut signals) = zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(64))
    else {
        return;
    };
    let (wake_tx, wake_rx) = mpsc::channel();
    let signal_tx = wake_tx.clone();
    std::thread::spawn(move || {
        for message in &mut signals {
            let Ok(message) = message else {
                break;
            };
            let header = message.header();
            if header
                .path()
                .is_some_and(|p| p.as_str() == "/VirtualDesktopManager")
                && signal_tx.send(usize::MAX).is_err()
            {
                break;
            }
        }
    });
    let _ = wake_tx.send(usize::MAX);
    std::thread::spawn(move || {
        while let Ok(index) = desktop_rx.recv() {
            if wake_tx.send(index).is_err() {
                break;
            }
        }
    });
    let mut logged_kwin = false;
    let mut last_state = None;
    while let Ok(mut idx) = wake_rx.recv() {
        while let Ok(newer) = wake_rx.try_recv() {
            if newer != usize::MAX {
                idx = newer;
            }
        }
        let requested_idx = (idx != usize::MAX).then_some(idx);

        let Ok(vdm) = uncached_blocking_proxy(
            &conn,
            "org.kde.KWin",
            "/VirtualDesktopManager",
            "org.kde.KWin.VirtualDesktopManager",
        ) else {
            continue;
        };

        let (mut uuids, mut cur_idx) = sync_kwin_desktops(&vdm);
        if !uuids.is_empty() && !logged_kwin {
            logged_kwin = true;
            eprintln!(
                "rx-panel: org.kde.KWin.VirtualDesktopManager activo ({} escritorios, actual={})",
                uuids.len(),
                cur_idx + 1
            );
        }
        if requested_idx == Some(CREATE_KWIN_DESKTOP)
            && !uuids.is_empty()
            && uuids.len() < MAX_WINDOW_DESKTOPS
        {
            let position = uuids.len();
            let name = format!("Escritorio {}", position + 1);
            match vdm.call::<_, _, ()>("createDesktop", &(position as u32, name.as_str())) {
                Ok(()) => (uuids, cur_idx) = sync_kwin_desktops(&vdm),
                Err(err) => eprintln!("rx-panel: error al crear escritorio KWin: {err}"),
            }
        } else if let Some(target_idx) = requested_idx {
            if let Some(target_uuid) = uuids.get(target_idx) {
                match vdm.set_property("current", target_uuid.as_str()) {
                    Ok(()) => cur_idx = target_idx,
                    Err(err) => eprintln!(
                        "rx-panel: error al cambiar escritorio KWin a {}: {err}",
                        target_idx + 1
                    ),
                }
            }
        }
        let count = uuids.len().clamp(1, MAX_WINDOW_DESKTOPS);
        let ids = std::array::from_fn(|idx| {
            uuids
                .get(idx)
                .map_or_else(InlineStr::new, |id| InlineStr::from_str_truncate(id))
        });
        if !uuids.is_empty() && last_state != Some((cur_idx, count, ids)) {
            last_state = Some((cur_idx, count, ids));
            let _ = tx.send(TrayWatcherEvent::DesktopState {
                current: cur_idx,
                count,
                ids: Box::new(ids),
            });
        }
    }
}

fn start_sni_watcher(
    tx: WakingSender<TrayWatcherEvent>,
    desktop_rx: mpsc::Receiver<usize>,
) -> Option<zbus::blocking::Connection> {
    let items = Arc::new(Mutex::new(Vec::new()));
    let (notify_tx, notify_rx) = mpsc::channel();
    let tx_sni = tx.clone();
    let tx_pager = tx.clone();
    let iface = StatusNotifierWatcherIface {
        tx: tx.clone(),
        notify_tx: notify_tx.clone(),
        items: Arc::clone(&items),
    };
    let (conn, host_fallback) = match ConnBuilder::session()
        .and_then(|b| b.name("org.kde.StatusNotifierWatcher"))
        .and_then(|b| b.serve_at("/StatusNotifierWatcher", iface))
        .and_then(|b| b.build())
    {
        Ok(c) => {
            eprintln!("rx-panel: propietario de org.kde.StatusNotifierWatcher en D-Bus");
            (Some(c), false)
        }
        Err(err) => {
            eprintln!(
                "rx-panel: org.kde.StatusNotifierWatcher no disponible ({err}); usando modo host fallback"
            );
            let fallback_iface = StatusNotifierWatcherIface {
                tx,
                notify_tx,
                items: Arc::clone(&items),
            };
            let fallback_conn = ConnBuilder::session()
                .and_then(|b| b.name("org.arenade.Panel"))
                .and_then(|b| b.serve_at("/StatusNotifierWatcher", fallback_iface))
                .and_then(|b| b.build())
                .map_err(|fb_err| {
                    eprintln!("rx-panel: aviso al abrir conexión D-Bus fallback: {fb_err}");
                })
                .ok();
            (fallback_conn, true)
        }
    };
    let _ = std::thread::Builder::new()
        .name("kwin-pager".into())
        .spawn(move || run_kwin_pager_worker(desktop_rx, tx_pager));
    if conn.is_some() {
        let _ = std::thread::Builder::new()
            .name("sni-poll".into())
            .spawn(move || run_sni_poller(notify_rx, items, tx_sni, host_fallback));
    } else {
        eprintln!("rx-panel: sin conexión D-Bus de sesión; bandeja SNI deshabilitada");
    }
    conn
}

fn audit_100_frames_zero_growth() {
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
        service: InlineStr::from_str_truncate("org.kde.StatusNotifierItem-4120-1"),
        item_id: InlineStr::from_str_truncate("rx-net"),
        title: InlineStr::from_str_truncate("WiFi"),
        icon_name: InlineStr::new(),
        menu_path: InlineStr::new(),
    })));
    let mut app = PanelLayerApp::new(rx);
    app.on_toplevel_event(ToplevelEvent::Opened {
        id: "win-1",
        app_id: "kitty",
        title: "kitty — zsh",
    });
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();

    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    assert_eq!(app.toplevels.len(), 1);
    assert_eq!(app.tray_items.len(), 1);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    println!("rx-panel self-test ok");
}

pub fn run_main() {
    let mut args = core_arena::applet_args();
    while let Some(arg) = args.next() {
        if arg == "--set-target" {
            let value = args.collect::<Vec<_>>().join(" ");
            if let Err(error) = network::write_target(&value) {
                eprintln!("target: {error}");
                std::process::exit(1);
            }
            return;
        }
        if arg == "--toolbar-settings" {
            context::run_toolbar_settings();
            return;
        }
        if arg == "--panel-settings" {
            settings::run_settings();
            return;
        }
        if arg == "--clock-settings" {
            clock::run_settings();
            return;
        }
        if arg == "--self-test" {
            run_self_test();
            return;
        }
        if arg == "--output" {
            if let Some(out_name) = args.next() {
                std::env::set_var("ARENADE_PANEL_OUTPUT", out_name);
            }
        }
    }

    let (raw_tx, rx) = mpsc::channel();
    let tray_waker = Arc::new(OnceLock::<WakeHandle>::new());
    let tx = WakingSender {
        tx: raw_tx,
        waker: Arc::clone(&tray_waker),
    };
    let (desktop_tx, desktop_rx) = mpsc::channel();
    let (dbus_cmd_tx, dbus_cmd_rx) = mpsc::channel();
    let tx_menu = tx.clone();
    let _ = std::thread::Builder::new()
        .name("dbusmenu-worker".into())
        .spawn(move || run_dbusmenu_worker(dbus_cmd_rx, tx_menu));
    let _watcher_conn = start_sni_watcher(tx, desktop_rx);
    let arena_cfg = ArenaConfig::load_or_default();
    let height = arena_cfg.panel_height.max(PANEL_HEIGHT);
    let (anchor, width, surf_height, exclusive) = match arena_cfg.panel_position.as_str() {
        "top" => (
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            1280,
            height,
            height as i32,
        ),
        "left" => (
            Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
            height.max(36),
            720,
            height.max(36) as i32,
        ),
        "right" => (
            Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
            height.max(36),
            720,
            height.max(36) as i32,
        ),
        _ => (
            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            1280,
            height,
            height as i32,
        ),
    };

    let cfg = LayerSurfaceConfig {
        namespace: "rx-panel",
        layer: Layer::Top,
        anchor,
        width,
        height: surf_height,
        exclusive_zone: exclusive,
        keyboard_interactivity: KeyboardInteractivity::None,
        margin: (0, 0, 0, 0),
        tick_interval: Duration::from_secs(60),
    };

    if let Err(err) = run_layer_app(
        cfg,
        PanelLayerApp::with_workers(
            rx,
            tray_waker,
            desktop_tx,
            Some(dbus_cmd_tx),
            &arena_cfg,
            true,
        ),
    ) {
        eprintln!("rx-panel: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_brightness_uses_quick_settings_without_duplicate_tray() {
        for alias in ["backlight", "brightness"] {
            let (plugins, len) =
                super::parse_plugins(&format!("taskbar,{alias},cpuload,tray,clock"));
            assert_eq!(
                &plugins[..len],
                &[
                    super::PanelPlugin::Taskbar,
                    super::PanelPlugin::CpuLoad,
                    super::PanelPlugin::Tray,
                    super::PanelPlugin::Clock
                ]
            );
            let (plugins, len) = super::parse_plugins(alias);
            assert_eq!(&plugins[..len], &[super::PanelPlugin::Tray]);
        }
    }

    use super::*;

    #[test]
    fn toplevel_events_update_and_close_slots() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);

        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "100",
            app_id: "firefox",
            title: "Mozilla Firefox",
        });
        assert_eq!(app.toplevels.len(), 1);

        app.on_toplevel_event(ToplevelEvent::Updated {
            id: "100",
            app_id: "firefox",
            title: "ArenaDE Docs",
        });
        assert_eq!(app.toplevels.len(), 1);
        assert_eq!(
            app.toplevels.iter().next().unwrap().1.title.as_str(),
            "ArenaDE Docs"
        );

        app.on_toplevel_event(ToplevelEvent::Closed { id: "100" });
        assert!(app.toplevels.is_empty());
    }

    #[test]
    fn panel_background_matches_shared_material_without_bright_overlay() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.plugins_len = 0;
        app.quicklaunch_len = 0;
        let mut cfg = ArenaConfig::default();
        cfg.wallpaper_png.clear();
        cfg.window_material.kind = core_ui::MaterialKind::Mica;
        cfg.window_material.opacity = 70;
        let mut canvas = SurfaceCanvas::new(256, 48).unwrap();
        let mut reference = SurfaceCanvas::new(256, 48).unwrap();
        canvas.configure_material(&cfg);
        reference.configure_material(&cfg);
        reference.clear(ColorRgba::rgba(0, 0, 0, 0));
        RectWidget::bordered(
            UiRect::new(0.0, 0.0, 256.0, 48.0),
            cfg.theme.bg_panel,
            cfg.theme.border,
        )
        .draw_surface(&mut reference, &cfg.theme);
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        assert!(arena.scope(|b| app.frame(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &cfg.theme,
            b
        )));
        assert_eq!(canvas.pixmap().data(), reference.pixmap().data());
    }

    #[test]
    fn clock_and_panel_render_1280x32_headless() {
        let (tx, rx) = mpsc::channel();
        tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
            service: InlineStr::from_str_truncate("org.kde.StatusNotifierItem-1-1"),
            item_id: InlineStr::from_str_truncate("rx-net"),
            title: InlineStr::from_str_truncate("WiFi"),
            icon_name: InlineStr::new(),
            menu_path: InlineStr::new(),
        })))
        .unwrap();

        let mut app = PanelLayerApp::new(rx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();

        arena.scope(|bump| {
            let clk = format_local_clock(bump, &app.clock_timezones[app.clock_zone]);
            assert_eq!(clk.len(), 8);
            assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
        });
        assert_eq!(app.tray_items.len(), 1);
    }

    #[test]
    fn compact_tray_labels_never_expose_raw_org_kde_bus_names() {
        assert_eq!(
            parse_sni_target("org.kde.StatusNotifierItem-4120-1"),
            ("org.kde.StatusNotifierItem-4120-1", "/StatusNotifierItem")
        );
        assert_eq!(
            parse_sni_target(":1.42/org/ayatana/NotificationItem/foo"),
            (":1.42", "/org/ayatana/NotificationItem/foo")
        );

        assert_eq!(
            format_compact_tray_label("org.kde.StatusNotifierItem-4120-1", "", "", "").as_str(),
            "Tray"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4120-1",
                "rx-net",
                "Connected: Corp-WiFi (802-11-wireless)",
                "network-wireless-signal-excellent-symbolic",
            )
            .as_str(),
            "WiFi: OK"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4120-1",
                "rx-net",
                "Connected: eth0 (802-3-ethernet)",
                "network-wired-symbolic",
            )
            .as_str(),
            "Eth: OK"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4120-1",
                "rx-net",
                "Network: Disconnected",
                "network-offline-symbolic",
            )
            .as_str(),
            "Net: Off"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4125-1",
                "rx-audio",
                "Audio: 80%",
                "audio-volume-high-symbolic",
            )
            .as_str(),
            "Vol: 80%"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4125-1",
                "rx-audio",
                "Audio: Silenciado (65%)",
                "audio-volume-muted-symbolic",
            )
            .as_str(),
            "Vol: Mute"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4126-1",
                "rx-power",
                "Battery: 85% (discharging)",
                "battery-good-symbolic",
            )
            .as_str(),
            "Bat: 85%"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4126-1",
                "rx-power",
                "Battery: AC",
                "ac-adapter-symbolic",
            )
            .as_str(),
            "Bat: AC"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4127-1",
                "rx-mount",
                "USB: PENDRIVE (Montado)",
                "drive-removable-media-usb-symbolic",
            )
            .as_str(),
            "USB: OK"
        );
        assert_eq!(
            format_compact_tray_label(
                "org.kde.StatusNotifierItem-4127-1",
                "rx-mount",
                "USB: Sin dispositivos",
                "drive-removable-media-usb-symbolic",
            )
            .as_str(),
            "USB"
        );
    }

    #[test]
    fn taskbar_right_click_opens_context_actions_for_window() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "plasma-7",
            app_id: "rx-settings",
            title: "Terminal",
        });

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        // Unpinned task follows the three pinned applications.
        let mut rc_input = InputState::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let rect = app.task_rects[0].1;
        rc_input.pointer_pos = (rect.x + rect.w * 0.5, 24.0);
        rc_input.secondary_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &rc_input, &theme, bump)));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));

        // Clicking row 0 ("Minimizar") inside the xdg_popup canvas queues ToggleMinimize.
        let mut pop_canvas = SurfaceCanvas::new(156, 100).unwrap();
        let mut min_input = InputState::new();
        min_input.pointer_pos = (40.0, 16.0);
        min_input.pointer_just_released = true;
        let keep_open = arena
            .scope(|bump| app.popup_frame(&mut pop_canvas, &mut text, &min_input, &theme, bump));
        assert!(!keep_open);
        let req = app.take_toplevel_action().expect("minimize action queued");
        assert_eq!(req.id.as_str(), "plasma-7");
        assert_eq!(req.action, ToplevelAction::ToggleMinimize);
    }

    #[test]
    fn overview_button_scroll_switches_virtual_desktop() {
        let (_tx, rx) = mpsc::channel();
        let (d_tx, d_rx) = mpsc::channel();
        let mut app = PanelLayerApp::with_pager(rx, d_tx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut scroll_input = InputState::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let pinned = app
            .app_positions
            .iter()
            .flatten()
            .find(|(key, _)| matches!(key, AppButtonKey::Pinned(0)))
            .unwrap()
            .1;
        scroll_input.pointer_pos = (pinned - 22.0, 24.0);
        scroll_input.scroll_delta_y = -1.0;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &scroll_input, &theme, bump)));
        assert_eq!(app.current_desktop, 3);
        assert_eq!(d_rx.try_recv().unwrap(), 3);
    }

    #[test]
    fn tray_upsert_updates_slot_in_place_without_growing_arena() {
        let (tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);

        tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
            service: InlineStr::from_str_truncate("org.kde.StatusNotifierItem-4125-1"),
            item_id: InlineStr::new(),
            title: InlineStr::from_str_truncate("Tray"),
            icon_name: InlineStr::new(),
            menu_path: InlineStr::new(),
        })))
        .unwrap();
        app.drain_tray_events();
        assert_eq!(app.tray_items.len(), 1);
        assert_eq!(
            app.tray_items.iter().next().unwrap().1.title.as_str(),
            "Tray"
        );

        tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
            service: InlineStr::from_str_truncate("org.kde.StatusNotifierItem-4125-1"),
            item_id: InlineStr::from_str_truncate("rx-audio"),
            title: InlineStr::from_str_truncate("Vol: 80%"),
            icon_name: InlineStr::new(),
            menu_path: InlineStr::new(),
        })))
        .unwrap();
        app.drain_tray_events();
        assert_eq!(app.tray_items.len(), 1);
        assert_eq!(
            app.tray_items.iter().next().unwrap().1.title.as_str(),
            "Vol: 80%"
        );

        tx.send(TrayWatcherEvent::Remove(InlineStr::from_str_truncate(
            "org.kde.StatusNotifierItem-4125-1",
        )))
        .unwrap();
        app.drain_tray_events();
        assert!(app.tray_items.is_empty());
    }

    #[test]
    fn audio_tray_fallback_and_dynamic_icon_updates() {
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: Mute", "audio-volume-muted-symbolic"),
            "audio-volume-muted"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 20%", "audio-volume-low-symbolic"),
            "audio-volume-low"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 50%", "audio-volume-medium-symbolic"),
            "audio-volume-medium"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 85%", "audio-volume-high-symbolic"),
            "audio-volume-high"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 0%", ""),
            "audio-volume-muted"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 20%", ""),
            "audio-volume-low"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 50%", ""),
            "audio-volume-medium"
        );
        assert_eq!(
            tray_fallback_icon("rx-audio", "Vol: 85%", ""),
            "audio-volume-high"
        );

        let (tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let stages = [
            ("Vol: Mute", "audio-volume-muted-symbolic"),
            ("Vol: 20%", "audio-volume-low-symbolic"),
            ("Vol: 50%", "audio-volume-medium-symbolic"),
            ("Vol: 85%", "audio-volume-high-symbolic"),
        ];
        for (title, icon) in stages {
            tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
                service: InlineStr::from_str_truncate("org.kde.StatusNotifierItem-3030-3"),
                item_id: InlineStr::from_str_truncate("rx-audio"),
                title: InlineStr::from_str_truncate(title),
                icon_name: InlineStr::from_str_truncate(icon),
                menu_path: InlineStr::from_str_truncate("/MenuBar"),
            })))
            .unwrap();
            assert!(app.on_tick());
            assert_eq!(app.tray_items.len(), 1);
            let slot = app.tray_items.iter().next().unwrap().1;
            assert_eq!(slot.title.as_str(), title);
            assert_eq!(slot.icon_name.as_str(), icon);
        }
    }

    #[test]
    fn taskbar_left_click_minimizes_active_window_and_activates_inactive_or_minimized() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "wlr-1",
            app_id: "antigravity",
            title: "Antigravity",
        });
        app.on_toplevel_event(ToplevelEvent::State {
            id: "wlr-1",
            active: true,
            minimized: false,
            urgent: false,
        });

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut click = InputState::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let rect = app.task_rects[0].1;
        click.pointer_pos = (rect.x + rect.w * 0.5, 24.0);
        click.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &click, &theme, bump)));
        let req = app.take_toplevel_action().expect("toggle minimize queued");
        assert_eq!(req.id.as_str(), "wlr-1");
        assert_eq!(req.action, ToplevelAction::ToggleMinimize);

        // Once minimized, clicking again requests Activate to restore & focus.
        app.on_toplevel_event(ToplevelEvent::State {
            id: "wlr-1",
            active: false,
            minimized: true,
            urgent: false,
        });
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &click, &theme, bump)));
        let req2 = app.take_toplevel_action().expect("activate queued");
        assert_eq!(req2.id.as_str(), "wlr-1");
        assert_eq!(req2.action, ToplevelAction::Activate);
    }

    #[test]
    fn dragging_reorders_pinned_and_running_buttons_without_activating_them() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        for (id, app_id) in [("running", "example"), ("pinned", "firefox")] {
            app.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id,
                title: id,
            });
        }

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut frame = |app: &mut PanelLayerApp, input| {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        };
        let button = |app: &PanelLayerApp, id: &str| {
            let (_, rect) = app.task_rects[..app.task_rects_len]
                .iter()
                .find(|(key, _)| key.as_str() == id)
                .unwrap();
            (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
        };

        frame(&mut app, InputState::new());
        let running = button(&app, "running");
        let pinned = button(&app, "pinned");
        assert!(pinned.0 < running.0);

        let mut input = InputState::new();
        input.pointer_pos = running;
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        frame(&mut app, input.clone());

        input.pointer_pos = pinned;
        input.pointer_just_pressed = false;
        frame(&mut app, input.clone());
        assert_eq!(button(&app, "running"), pinned);
        assert_eq!(button(&app, "pinned"), running);

        input.pointer_pressed = false;
        input.pointer_just_released = true;
        frame(&mut app, input.clone());
        assert!(app.take_toplevel_action().is_none());

        frame(&mut app, input);
        let req = app.take_toplevel_action().unwrap();
        assert_eq!(req.id.as_str(), "running");
        assert_eq!(req.action, ToplevelAction::Activate);
    }

    #[test]
    fn left_indicator_menu_configures_cpu_ip_target_without_arena_growth() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.on_config_reload(&ArenaConfig {
            panel_plugins: InlineStr::from_str_truncate("cpuload,mainmenu,taskbar,tray,clock"),
            ..ArenaConfig::default()
        });
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let rect = app
            .app_positions
            .iter()
            .flatten()
            .find(|(button, _)| matches!(button, AppButtonKey::Status(0)))
            .unwrap()
            .1;
        let mut input = InputState::new();
        input.pointer_pos = (rect + 26.0, 24.0);
        input.secondary_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        assert!(matches!(app.popup_state, PanelPopupState::WidgetBoard));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(PopupRequest { grab: true, .. }))
        ));
        app.open_widget_catalogue(network::DisplayMode::Cpu);
        let _ = app.take_popup_command();
        let mut popup = SurfaceCanvas::new(catalogue::WIDTH, catalogue::HEIGHT).unwrap();
        let idle = InputState::new();
        arena.scope(|b| app.popup_frame(&mut popup, &mut text, &idle, &theme, b));
        let before = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &idle, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), before);
        input = InputState::new();
        input.pointer_pos = (90.0, 106.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
        assert_eq!(app.catalogue_mode, network::DisplayMode::Ip);
        assert_eq!(app.left_mode, network::DisplayMode::Cpu);
        input.pointer_pos = (90.0, 148.0);
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
        assert_eq!(app.catalogue_mode, network::DisplayMode::Target);
        input = InputState::new();
        input.typed_text = InlineStr::from_str_truncate("10.10.10.1");
        app.catalogue_target = InlineStr::new();
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
        assert_eq!(app.catalogue_target.as_str(), "10.10.10.1");
        let idle = InputState::new();
        arena.scope(|b| app.popup_frame(&mut popup, &mut text, &idle, &theme, b));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &idle, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        input = InputState::new();
        input.key_escape = true;
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
        assert!(matches!(app.popup_state, PanelPopupState::WidgetBoard));
    }

    #[test]
    fn power_and_screenshot_hide_left_of_fixed_keyboard_and_network() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let cfg = ArenaConfig {
            panel_plugins: InlineStr::from_str_truncate(
                "mainmenu,taskbar,tray,kbindicator,screenshot,clock",
            ),
            ..ArenaConfig::default()
        };
        app.on_config_reload(&cfg);
        let power = app
            .tray_items
            .insert(TrayItemSlot {
                service: InlineStr::from_str_truncate("rx-power"),
                item_id: InlineStr::from_str_truncate("rx-power"),
                title: InlineStr::from_str_truncate("Bat: 80%"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })
            .unwrap();
        let shot = app
            .tray_items
            .iter()
            .find(|(_, item)| item.item_id.as_str() == "rx-shot")
            .unwrap()
            .0;
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        let mut render = |app: &mut PanelLayerApp| {
            arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        };
        let position = |app: &PanelLayerApp, key: AppButtonKey| {
            app.app_positions
                .iter()
                .flatten()
                .find(|(candidate, _)| key.matches(*candidate))
                .map(|(_, x)| *x)
        };
        render(&mut app);
        let arrow = position(&app, AppButtonKey::Status(MAX_PLUGINS)).unwrap();
        let keyboard = position(&app, AppButtonKey::Status(3)).unwrap();
        let network = position(&app, AppButtonKey::Status(MAX_PLUGINS + 1)).unwrap();
        for slot in [power, shot] {
            assert!(position(&app, AppButtonKey::Tray(2, slot)).unwrap() < arrow);
            app.set_tray_hidden(slot, true);
        }
        assert!(arrow < keyboard && keyboard < network);
        render(&mut app);
        for slot in [power, shot] {
            assert!(position(&app, AppButtonKey::Tray(2, slot)).is_none());
        }
        assert_eq!(position(&app, AppButtonKey::Status(3)), Some(keyboard));
        app.on_config_reload(&cfg);
        assert_eq!(
            app.tray_items
                .iter()
                .filter(|(_, item)| item.item_id.as_str() == "rx-shot")
                .count(),
            1
        );
        for slot in [power, shot] {
            app.set_tray_hidden(slot, false);
        }
        render(&mut app);
        for slot in [power, shot] {
            assert!(position(&app, AppButtonKey::Tray(2, slot)).unwrap() < arrow);
        }
    }

    #[test]
    fn status_drag_preserves_widths_and_reorders_tray_icons_individually() {
        let (tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let cfg = ArenaConfig {
            panel_plugins: InlineStr::from_str_truncate(
                "mainmenu,desktopswitch,taskbar,cpuload,tray,kbindicator,clock,showdesktop",
            ),
            ..ArenaConfig::default()
        };
        app.on_config_reload(&cfg);
        for service in ["one", "two"] {
            tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
                service: InlineStr::from_str_truncate(service),
                item_id: InlineStr::from_str_truncate(service),
                title: InlineStr::from_str_truncate(service),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })))
            .unwrap();
        }

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut render = |app: &mut PanelLayerApp, input: &InputState| {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, input, &theme, bump)));
        };
        let position = |app: &PanelLayerApp, key: AppButtonKey| {
            app.app_positions
                .iter()
                .flatten()
                .find(|(candidate, _)| key.matches(*candidate))
                .unwrap()
                .1
        };
        let mut input = InputState::new();
        render(&mut app, &input);
        let cpu = AppButtonKey::Status(3);
        let keyboard = AppButtonKey::Status(5);
        let (first_tray, second_tray) = {
            let mut slots = app
                .tray_items
                .iter()
                .map(|(slot, _)| AppButtonKey::Tray(4, slot));
            let a = slots.next().unwrap();
            let b = slots.next().unwrap();
            if position(&app, a) < position(&app, b) {
                (a, b)
            } else {
                (b, a)
            }
        };
        let left = position(&app, cpu);
        assert!(position(&app, keyboard) > position(&app, cpu));
        let mut drag_to = |app: &mut PanelLayerApp, from, to| {
            let mut input = InputState::new();
            input.pointer_pos = (from, 24.0);
            input.pointer_pressed = true;
            input.pointer_just_pressed = true;
            render(app, &input);
            input.pointer_pos = (to, 24.0);
            input.pointer_just_pressed = false;
            render(app, &input);
            input.pointer_pressed = false;
            input.pointer_just_released = true;
            render(app, &input);
            assert!(matches!(
                app.take_popup_command(),
                None | Some(PopupCommand::Close)
            ));
            app.app_animation_frame = Some(Instant::now() - Duration::from_secs(1));
            render(app, &InputState::new());
        };

        assert!(left < 80.0, "CPU stays at the left edge");
        let first = position(&app, first_tray);
        let second = position(&app, second_tray);
        drag_to(&mut app, first + 14.0, second + 22.0);
        assert_eq!(position(&app, first_tray), second);
        assert_eq!(position(&app, second_tray), first);
        assert_eq!(position(&app, cpu), left);

        let arrow = position(&app, AppButtonKey::Status(MAX_PLUGINS));
        let first = position(&app, first_tray);
        drag_to(&mut app, first + 14.0, arrow + 14.0);
        assert_eq!(app.panel_hidden_tray_icons.as_str(), "two");
        input.pointer_pos = (left + 26.0, 24.0);
        input.pointer_just_released = true;
        render(&mut app, &input);
        assert!(matches!(app.popup_state, PanelPopupState::SysStat));
        app.on_popup_closed();
        let _ = app.take_popup_command();

        render(&mut app, &InputState::new());
        assert!(!app
            .app_positions
            .iter()
            .flatten()
            .any(|(key, _)| first_tray.matches(*key)));
        input.pointer_pos = (arrow + 14.0, 24.0);
        render(&mut app, &input);
        assert!(matches!(app.popup_state, PanelPopupState::HiddenTray));
        let mut popup = SurfaceCanvas::new(192, 264).unwrap();
        let mut arena = CycleArena::new();
        let mut text = TextEngine::new();
        let empty = InputState::new();
        arena.scope(|b| app.popup_frame(&mut popup, &mut text, &empty, &theme, b));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|b| app.popup_frame(&mut popup, &mut text, &empty, &theme, b));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        input.pointer_pos = (50.0, 205.0);
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
        assert!(app.panel_hidden_tray_icons.is_empty());
        input.key_escape = true;
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
    }

    #[test]
    fn tray_drag_can_travel_above_panel_and_drop_inside_overflow() {
        for popup_receives_release in [false, true] {
            let (tx, rx) = mpsc::channel();
            let mut app = PanelLayerApp::new(rx);
            tx.send(TrayWatcherEvent::Upsert(Box::new(TrayItemSlot {
                service: InlineStr::from_str_truncate("test-tray"),
                item_id: InlineStr::from_str_truncate("test-tray"),
                title: InlineStr::from_str_truncate("Test"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })))
            .unwrap();
            let mut arena = CycleArena::new();
            let mut canvas = SurfaceCanvas::new(1280, 48).unwrap();
            let mut text = TextEngine::new();
            let theme = Theme::lxqt_dark();
            let mut render = |app: &mut PanelLayerApp, input: &InputState| {
                arena.scope(|b| app.frame(&mut canvas, &mut text, input, &theme, b));
            };
            let mut input = InputState::new();
            render(&mut app, &input);
            let pos = |app: &PanelLayerApp, tray: bool| {
                app.app_positions
                    .iter()
                    .flatten()
                    .find(|(key, _)| {
                        if tray {
                            matches!(key, AppButtonKey::Tray(..))
                        } else {
                            matches!(key, AppButtonKey::Status(MAX_PLUGINS))
                        }
                    })
                    .unwrap()
                    .1
            };
            let arrow = pos(&app, false);
            input.pointer_pos = (pos(&app, true) + 14.0, 24.0);
            input.pointer_pressed = true;
            input.pointer_just_pressed = true;
            render(&mut app, &input);
            input.pointer_just_pressed = false;
            input.pointer_pos = (arrow - 30.0, -80.0);
            render(&mut app, &input);
            input.pointer_pos = (arrow + 14.0, 24.0);
            render(&mut app, &input);
            let Some(PopupCommand::Open(request)) = app.take_popup_command() else {
                panic!("hovering overflow during drag must open it");
            };
            assert!(!request.grab);
            assert_eq!(request.gravity, PopupGravity::Top);
            assert_eq!(pos(&app, false), arrow, "drop target cannot move");
            let bounds = tray::popup_bounds(request);
            input.pointer_pos = (bounds.x + bounds.w * 0.5, bounds.y + bounds.h * 0.5);
            render(&mut app, &input);
            input.pointer_pressed = false;
            if popup_receives_release {
                input.pointer_left = true;
                input.pointer_pos = (f32::NAN, f32::NAN);
                render(&mut app, &input);
                assert!(app.tray.popup().is_some());
                assert!(app.tray.is_dragging());
                let mut popup = SurfaceCanvas::new(192, 264).unwrap();
                let mut popup_arena = CycleArena::new();
                let mut popup_text = TextEngine::new();
                let release = InputState {
                    pointer_pos: (80.0, 90.0),
                    pointer_just_released: true,
                    ..InputState::new()
                };
                assert!(popup_arena.scope(|b| app.popup_frame(
                    &mut popup,
                    &mut popup_text,
                    &release,
                    &theme,
                    b
                )));
            } else {
                input.pointer_just_released = true;
                render(&mut app, &input);
            }
            assert_eq!(app.panel_hidden_tray_icons.as_str(), "test-tray");
            assert!(app.take_popup_command().is_none());
            assert!(app.tray.popup().is_some());
            assert!(matches!(app.popup_state, PanelPopupState::HiddenTray));
            assert!(app.take_toplevel_action().is_none());
        }
    }

    #[test]
    fn hidden_icons_drag_back_to_panel_without_hover_timeout_or_activation() {
        for release_on_parent in [false, true] {
            for leave_after_release in [false, true] {
                let (_tx, rx) = mpsc::channel();
                let mut app = PanelLayerApp::new(rx);
                app.tray_items
                    .insert(TrayItemSlot {
                        service: InlineStr::from_str_truncate("restore-test"),
                        item_id: InlineStr::from_str_truncate("restore-test"),
                        title: InlineStr::from_str_truncate("Restore test"),
                        icon_name: InlineStr::new(),
                        menu_path: InlineStr::new(),
                    })
                    .unwrap();
                app.panel_hidden_tray_icons = InlineStr::from_str_truncate("restore-test");
                app.popup_state = PanelPopupState::HiddenTray;
                app.tray
                    .open(app.hidden_tray_request(UiRect::new(900.0, 4.0, 28.0, 40.0), true));
                let mut popup = SurfaceCanvas::new(192, 264).unwrap();
                let mut text = TextEngine::new();
                let theme = Theme::lxqt_dark();
                let mut arena = CycleArena::new();
                let mut input = InputState {
                    pointer_pos: (20.0, 20.0),
                    pointer_pressed: true,
                    pointer_just_pressed: true,
                    ..InputState::new()
                };
                assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
                input.pointer_just_pressed = false;
                input.pointer_pos = (30.0, 296.0);
                assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b)));
                let baseline = arena.allocated_bytes();
                for _ in 0..100 {
                    assert!(
                        arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b))
                    );
                }
                assert_eq!(arena.allocated_bytes(), baseline);
                assert!(app.tray.is_dragging());
                input.pointer_pressed = false;
                input.pointer_just_released = true;
                if release_on_parent {
                    input.pointer_pos = (900.0, 24.0);
                    if leave_after_release {
                        input.primary_release_pos = Some(input.pointer_pos);
                        input.pointer_pos = (f32::NAN, f32::NAN);
                        input.pointer_left = true;
                    }
                    let mut panel = SurfaceCanvas::new(1280, 48).unwrap();
                    arena.scope(|b| app.frame(&mut panel, &mut text, &input, &theme, b));
                } else {
                    if leave_after_release {
                        input.primary_release_pos = Some(input.pointer_pos);
                        input.pointer_pos = (f32::NAN, f32::NAN);
                        input.pointer_left = true;
                    }
                    assert!(
                        !arena.scope(|b| app.popup_frame(&mut popup, &mut text, &input, &theme, b))
                    );
                }
                assert!(app.panel_hidden_tray_icons.is_empty());
                assert!(app.take_toplevel_action().is_none());
                assert!(!app.tray.is_dragging());
            }
        }
    }

    #[test]
    fn tray_restore_accepts_press_motion_release_leave_in_one_native_frame() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.tray_items
            .insert(TrayItemSlot {
                service: InlineStr::from_str_truncate("batched"),
                item_id: InlineStr::from_str_truncate("batched"),
                title: InlineStr::new(),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })
            .unwrap();
        app.panel_hidden_tray_icons = InlineStr::from_str_truncate("batched");
        app.popup_state = PanelPopupState::HiddenTray;
        app.tray
            .open(app.hidden_tray_request(UiRect::new(900.0, 4.0, 28.0, 40.0), true));
        let input = InputState {
            pointer_pos: (f32::NAN, f32::NAN),
            pointer_left: true,
            pointer_just_pressed: true,
            primary_press_pos: Some((20.0, 20.0)),
            pointer_just_released: true,
            primary_release_pos: Some((30.0, 296.0)),
            ..InputState::new()
        };
        let mut canvas = SurfaceCanvas::new(192, 264).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        assert!(!arena.scope(|b| app.popup_frame(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            b
        )));
        assert!(app.panel_hidden_tray_icons.is_empty());
        assert!(app.take_toplevel_action().is_none());
    }

    #[test]
    fn hidden_tray_click_anchors_dbusmenu_in_parent_coords_and_unhides() {
        let (tx, rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.dbus_cmd_tx = Some(cmd_tx);
        let slot = app
            .tray_items
            .insert(TrayItemSlot {
                service: InlineStr::from_str_truncate(":1.41/org/ayatana/NotificationItem/app"),
                item_id: InlineStr::from_str_truncate("forti-test"),
                title: InlineStr::from_str_truncate("FortiClient"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::from_str_truncate("/Menu"),
            })
            .unwrap();
        app.panel_hidden_tray_icons = InlineStr::from_str_truncate("forti-test");
        app.popup_state = PanelPopupState::HiddenTray;
        app.tray.geometry(1280.0, 48.0, None);
        app.tray
            .open(app.hidden_tray_request(UiRect::new(1100.0, 4.0, 28.0, 40.0), true));
        app.on_popup_geometry(UiRect::new(1004.0, -272.0, 192.0, 264.0));

        let mut popup = SurfaceCanvas::new(192, 264).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let press = InputState {
            pointer_pos: (20.0, 20.0),
            pointer_pressed: true,
            pointer_just_pressed: true,
            ..InputState::new()
        };
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &press, &theme, b)));
        let release = InputState {
            pointer_pos: (20.0, 20.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &release, &theme, b)));

        let DbusMenuCmd::FetchMenu {
            anchor_rect,
            slot: fetched_slot,
            open_fallback_menu,
            ..
        } = cmd_rx.try_recv().expect("click must fetch dbusmenu")
        else {
            panic!("expected FetchMenu");
        };
        assert_eq!(fetched_slot, slot);
        assert!(open_fallback_menu);
        assert!(
            anchor_rect.x >= 1000.0,
            "anchor must be translated to parent panel coordinates, got {}",
            anchor_rect.x
        );

        let mut items = Box::new([DbusMenuEntry::default(); MAX_DBUSMENU_ITEMS]);
        items[0] = DbusMenuEntry {
            id: 2,
            label: InlineStr::from_str_truncate("FortiClient"),
            icon_name: InlineStr::new(),
            enabled: true,
            is_separator: false,
            checked: None,
        };
        tx.send(TrayWatcherEvent::DbusMenuReady {
            bus_name: InlineStr::from_str_truncate(":1.41"),
            menu_path: InlineStr::from_str_truncate("/Menu"),
            anchor_rect,
            slot,
            service: InlineStr::from_str_truncate(":1.41/org/ayatana/NotificationItem/app"),
            item_id: InlineStr::from_str_truncate("forti-test"),
            open_fallback_menu: true,
            items,
            len: 1,
        })
        .unwrap();
        app.drain_tray_events();
        assert!(matches!(app.popup_state, PanelPopupState::TrayDbusMenu { .. }));
        assert!(matches!(app.take_popup_command(), Some(PopupCommand::Open(_))));

        // PopupMenuWidget: 11px top offset, row 0 = FortiClient (28px), row 1 = sep (8px), row 2 = Mostrar (28px).
        let mut menu_canvas = SurfaceCanvas::new(280, 122).unwrap();
        let click_show = InputState {
            pointer_pos: (80.0, 11.0 + 28.0 + 8.0 + 14.0),
            pointer_just_released: true,
            ..InputState::new()
        };
        assert!(!arena.scope(|b| app.popup_frame(&mut menu_canvas, &mut text, &click_show, &theme, b)));
        assert!(app.panel_hidden_tray_icons.is_empty());
    }

    #[test]
    fn hidden_tray_right_click_on_menuless_icon_opens_fallback_menu() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.tray_items
            .insert(TrayItemSlot {
                service: InlineStr::from_str_truncate("rx-shot"),
                item_id: InlineStr::from_str_truncate("rx-shot"),
                title: InlineStr::from_str_truncate("Recortes"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })
            .unwrap();
        app.panel_hidden_tray_icons = InlineStr::from_str_truncate("rx-shot");
        app.popup_state = PanelPopupState::HiddenTray;
        app.tray.geometry(1280.0, 48.0, None);
        app.tray
            .open(app.hidden_tray_request(UiRect::new(1100.0, 4.0, 28.0, 40.0), true));

        let mut popup = SurfaceCanvas::new(192, 264).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let rclick = InputState {
            pointer_pos: (20.0, 20.0),
            secondary_just_released: true,
            ..InputState::new()
        };
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &rclick, &theme, b)));
        assert!(matches!(app.popup_state, PanelPopupState::TrayDbusMenu { len: 0, .. }));
        assert!(matches!(app.take_popup_command(), Some(PopupCommand::Open(_))));
    }

    #[test]
    fn on_popup_closed_commits_restore_when_dragged_over_bar() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.tray_items
            .insert(TrayItemSlot {
                service: InlineStr::from_str_truncate("dismiss-test"),
                item_id: InlineStr::from_str_truncate("dismiss-test"),
                title: InlineStr::from_str_truncate("Dismiss"),
                icon_name: InlineStr::new(),
                menu_path: InlineStr::new(),
            })
            .unwrap();
        app.panel_hidden_tray_icons = InlineStr::from_str_truncate("dismiss-test");
        app.popup_state = PanelPopupState::HiddenTray;
        app.tray.geometry(1280.0, 48.0, None);
        app.tray
            .open(app.hidden_tray_request(UiRect::new(900.0, 4.0, 28.0, 40.0), true));
        app.on_popup_geometry(UiRect::new(818.0, -272.0, 192.0, 264.0));

        let mut popup = SurfaceCanvas::new(192, 264).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        let press = InputState {
            pointer_pos: (20.0, 20.0),
            pointer_pressed: true,
            pointer_just_pressed: true,
            ..InputState::new()
        };
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &press, &theme, b)));
        let drag = InputState {
            pointer_pos: (30.0, 296.0),
            pointer_pressed: true,
            ..InputState::new()
        };
        assert!(arena.scope(|b| app.popup_frame(&mut popup, &mut text, &drag, &theme, b)));
        app.on_popup_closed();
        assert!(app.panel_hidden_tray_icons.is_empty());
        assert!(!app.tray.is_dragging());
    }

    #[test]
    fn overflow_arrow_keeps_panel_background_when_idle() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(48, 48).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState {
            pointer_pos: (f32::NAN, f32::NAN),
            ..InputState::new()
        };
        canvas.clear(theme.bg_panel);
        let before = canvas.pixmap().data()[4..8].to_vec();
        arena.scope(|b| {
            app.render_status_item(
                AppButton::Status(PanelPlugin::Tray, MAX_PLUGINS),
                UiRect::new(0.0, 0.0, 28.0, 48.0),
                PopupGravity::Top,
                &mut canvas,
                &mut text,
                &input,
                &theme,
                b,
                &mut None,
            )
        });
        assert_eq!(&canvas.pixmap().data()[4..8], before);
    }

    #[test]
    fn show_desktop_button_toggles_minimize_and_restore() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "wlr-1",
            app_id: "antigravity",
            title: "Antigravity",
        });
        app.on_toplevel_event(ToplevelEvent::State {
            id: "wlr-1",
            active: true,
            minimized: false,
            urgent: false,
        });

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        // The rightmost pixel of the panel is part of the ShowDesktop button.
        let mut click = InputState::new();
        click.pointer_pos = (1279.0, 24.0);
        click.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &click, &theme, bump)));
        assert_eq!(app.take_show_desktop_request(), Some(true));
        assert!(app.show_desktop_active);

        // Second click restores all windows.
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &click, &theme, bump)));
        assert_eq!(app.take_show_desktop_request(), Some(false));
        assert!(!app.show_desktop_active);
    }

    #[test]
    fn clock_clicks_open_grabbed_popups_touching_panel_edge() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.plugins[0] = PanelPlugin::Clock;
        app.plugins_len = 1;
        let mut canvas = SurfaceCanvas::new(1280, 48).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (30.0, 24.0);
        input.pointer_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        assert!(app.take_popup_command().is_none());
        assert!(matches!(app.popup_state, PanelPopupState::None));
        app.on_popup_closed();
        input.pointer_just_released = false;
        input.secondary_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        let Some(PopupCommand::Open(request)) = app.take_popup_command() else {
            panic!("clock context missing")
        };
        assert!(request.grab);
        assert!(matches!(app.popup_state, PanelPopupState::ClockContext));
    }

    #[test]
    fn calendar_navigation_and_render_without_growth() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.popup_state = PanelPopupState::Calendar {
            year: 2026,
            month: 1,
        };
        let mut canvas = SurfaceCanvas::new(440, 284).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        input.pointer_pos = (20.0, 55.0);
        input.pointer_just_released = true;
        arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b));
        assert!(matches!(
            app.popup_state,
            PanelPopupState::Calendar {
                year: 2025,
                month: 12
            }
        ));
        input.pointer_pos = (225.0, 55.0);
        arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b));
        assert!(matches!(
            app.popup_state,
            PanelPopupState::Calendar {
                year: 2026,
                month: 1
            }
        ));
        app.on_popup_closed();
        assert!(matches!(app.popup_state, PanelPopupState::None));
    }

    #[test]
    fn keyboard_popup_selects_configured_layout_and_renders_without_growth() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.keyboard_rows[0] = KeyboardLayout {
            code: InlineStr::from_str_truncate("latam"),
            name: InlineStr::from_str_truncate("Español — Teclado Latinoamérica"),
        };
        app.keyboard_rows[1] = KeyboardLayout {
            code: InlineStr::from_str_truncate("us"),
            name: InlineStr::from_str_truncate("Inglés — Teclado Estados Unidos"),
        };
        app.popup_state = PanelPopupState::Keyboard {
            len: 2,
            selected: 0,
            failed: false,
        };
        let mut canvas = SurfaceCanvas::new(340, 176).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        input.pointer_pos = (100.0, 80.0);
        input.pointer_just_released = true;
        assert!(!arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        assert_eq!(app.stats.kb_layout.as_str(), "us");
    }

    #[test]
    fn pinned_windows_reuse_launcher_and_closed_unpinned_windows_disappear() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        for (id, app_id) in [
            ("pin", "rx-fm"),
            ("extra", "rx-settings"),
            ("pin2", "rx-fm"),
        ] {
            app.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id,
                title: app_id,
            });
        }
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        assert_eq!(app.task_rects_len, 2);
        let pinned = app.task_rects[..app.task_rects_len]
            .iter()
            .find(|(id, _)| id.as_str() == "pin2")
            .unwrap()
            .1;
        assert!(pinned.x > 1280.0 * 0.25 && pinned.x < 1280.0 * 0.75);
        let mut click = InputState::new();
        click.pointer_pos = (pinned.x + pinned.w * 0.5, pinned.y + pinned.h * 0.5);
        click.pointer_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &click, &theme, b));
        assert!(app.take_toplevel_action().is_none());
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));
        let mut popup = SurfaceCanvas::new(472, 164).unwrap();
        click.pointer_pos = (260.0, 72.0);
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &click, &theme, b)));
        assert_eq!(app.take_toplevel_action().unwrap().id.as_str(), "pin2");
        app.on_popup_closed();
        app.on_toplevel_event(ToplevelEvent::Closed { id: "extra" });
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        assert_eq!(app.task_rects_len, 1);
        assert_eq!(app.quicklaunch_len, 3);
    }

    #[test]
    fn labwc_single_desktop_offers_creation_and_tracks_more_than_four() {
        let (_tx, rx) = mpsc::channel();
        let (d_tx, d_rx) = mpsc::channel();
        let mut app = PanelLayerApp::with_pager(rx, d_tx);
        app.labwc_desktops = true;
        app.on_workspace_state(0, 1);
        assert_eq!(app.desktop_flyout_tiles(), (2, true));
        app.request_desktop_creation();
        assert_eq!(d_rx.try_recv().unwrap(), MAX_WINDOW_DESKTOPS + 2);
        app.on_workspace_state(4, 5);
        assert_eq!(app.current_desktop, 4);
        assert_eq!(app.desktop_count, 5);
        app.on_workspace_state(7, MAX_WINDOW_DESKTOPS);
        assert_eq!(app.desktop_flyout_tiles(), (MAX_WINDOW_DESKTOPS, false));
    }

    #[test]
    fn overview_fallback_opens_and_switches_desktops_without_arena_growth() {
        let (_tx, rx) = mpsc::channel();
        let (d_tx, d_rx) = mpsc::channel();
        let mut app = PanelLayerApp::with_pager(rx, d_tx);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut click = InputState::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let pinned = app
            .app_positions
            .iter()
            .flatten()
            .find(|(key, _)| matches!(key, AppButtonKey::Pinned(0)))
            .unwrap()
            .1;
        click.pointer_pos = (pinned - 22.0, 24.0);
        click.pointer_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &click, &theme, b));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));
        assert!(matches!(app.popup_state, PanelPopupState::Overview { .. }));
        let mut popup = SurfaceCanvas::new(640, 420).unwrap();
        arena.scope(|b| app.popup_frame(&mut popup, &mut text, &InputState::new(), &theme, b));
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|b| app.popup_frame(&mut popup, &mut text, &InputState::new(), &theme, b));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
        click.pointer_pos = (250.0, 370.0);
        assert!(!arena.scope(|b| app.popup_frame(&mut popup, &mut text, &click, &theme, b)));
        assert_eq!(d_rx.try_recv().unwrap(), 1);
    }

    #[test]
    fn language_indicator_has_no_idle_tile_in_light_or_dark_theme() {
        for theme in [Theme::lxqt_dark(), Theme::lxqt_light()] {
            let (_tx, rx) = mpsc::channel();
            let mut app = PanelLayerApp::new(rx);
            let mut arena = CycleArena::new();
            let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
            let mut text = TextEngine::new();
            app.plugins[0] = PanelPlugin::Taskbar;
            app.plugins_len = 1;
            arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
            let offset = (8 * 1280 + 8) * 4;
            let background: [u8; 4] = canvas.pixmap().data()[offset..offset + 4]
                .try_into()
                .unwrap();
            app.plugins[0] = PanelPlugin::KbIndicator;
            app.plugins[1] = PanelPlugin::Taskbar;
            app.plugins_len = 2;
            let mut input = InputState::new();
            input.pointer_pos = (1000.0, 0.0);
            arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
            assert_eq!(&canvas.pixmap().data()[offset..offset + 4], &background);
        }
    }

    #[test]
    fn grouped_preview_closes_only_the_window_under_the_close_button() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        for id in ["first", "second"] {
            app.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id: "test",
                title: id,
            });
        }
        let group = app.toplevels.iter().next().unwrap().1.app_group();
        app.open_previews(group, UiRect::new(0.0, 0.0, 40.0, 40.0), 640);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(2 * previews::CARD_WIDTH, 164).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (previews::CARD_WIDTH as f32 + 216.0, 16.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        let action = app.take_toplevel_action().unwrap();
        assert_eq!(action.id.as_str(), "second");
        assert_eq!(action.action, ToplevelAction::Close);

        app.on_toplevel_event(ToplevelEvent::Closed { id: "second" });
        let Some(PopupCommand::Open(resized)) = app.take_popup_command() else {
            panic!("remaining preview must resize its native popup");
        };
        assert_eq!(resized.width, previews::CARD_WIDTH);
        assert_eq!(resized.gravity, PopupGravity::Top);
        input.pointer_pos = (100.0, 80.0);
        assert!(!arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &input, &theme, b)));
        let action = app.take_toplevel_action().unwrap();
        assert_eq!(action.id.as_str(), "first");
        assert_eq!(action.action, ToplevelAction::Activate);
    }

    #[test]
    fn overview_paginates_to_windows_beyond_the_first_page() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        for idx in 0..32 {
            let id = format!("window-{idx}");
            app.on_toplevel_event(ToplevelEvent::Opened {
                id: &id,
                app_id: "test",
                title: &id,
            });
        }
        app.popup_state = PanelPopupState::Overview { page: 7 };
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(640, 420).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let idle = InputState::new();
        assert!(arena.scope(|b| app.popup_frame(&mut canvas, &mut text, &idle, &theme, b)));
        let mut panel = SurfaceCanvas::new(640, PANEL_HEIGHT).unwrap();
        arena.scope(|b| app.frame(&mut panel, &mut text, &idle, &theme, b));
        assert!(app.previews.is_active());
        let mut input = InputState::new();
        input.pointer_pos = (160.0, 65.0);
        input.pointer_just_released = true;
        assert!(!arena.scope(|b| app.popup_frame(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            b
        )));
        let action = app.take_toplevel_action().unwrap();
        assert_eq!(action.id.as_str(), "window-28");
        assert_eq!(action.action, ToplevelAction::Activate);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }

    #[test]
    fn dnd_hover_on_taskbar_activates_window_once_after_400ms_and_never_consumes_drop() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        assert!(!app.accepts_dnd_drop());

        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "plasma-1",
            app_id: "kitty",
            title: "Ventana Uno",
        });
        app.on_toplevel_event(ToplevelEvent::Opened {
            id: "plasma-2",
            app_id: "firefox",
            title: "Ventana Dos",
        });

        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        assert!(arena
            .scope(|bump| { app.frame(&mut canvas, &mut text, &InputState::new(), &theme, bump) }));
        assert_eq!(app.task_rects_len, 2);
        // Pinned launchers can change the visual order of these windows.
        let task_rect = |id: &str| {
            app.task_rects[..app.task_rects_len]
                .iter()
                .find(|(key, _)| key.as_str() == id)
                .expect("window has a taskbar button")
                .1
        };
        let btn1 = task_rect("plasma-1");
        let btn2 = task_rect("plasma-2");
        let pt1 = (btn1.x + btn1.w * 0.5, btn1.y + btn1.h * 0.5);
        let pt2 = (btn2.x + btn2.w * 0.5, btn2.y + btn2.h * 0.5);

        // Entering button 1 arms the 400 ms activation timer without activating early.
        app.on_dnd_motion(pt1.0, pt1.1);
        assert!(app.next_timer_timeout().is_some_and(|d| !d.is_zero()));
        assert!(app.take_toplevel_action().is_none());

        // Reaching 400 ms triggers Activate exactly once and clears remaining timer.
        app.dnd_hover_task = Some((
            InlineStr::from_str_truncate("plasma-1"),
            Instant::now() - Duration::from_millis(410),
            false,
        ));
        assert_eq!(app.next_timer_timeout(), Some(Duration::ZERO));
        assert!(app.on_timer_ready());
        let act1 = app.take_toplevel_action().expect("activate window 1");
        assert_eq!(act1.id.as_str(), "plasma-1");
        assert_eq!(act1.action, ToplevelAction::Activate);
        assert!(app.next_timer_timeout().is_none());

        // Subsequent timer checks or frames do not repeat Activate for the same hover.
        assert!(!app.on_timer_ready());
        assert!(arena
            .scope(|bump| { app.frame(&mut canvas, &mut text, &InputState::new(), &theme, bump) }));
        assert!(app.take_toplevel_action().is_none());

        // Moving onto button 2 resets the timer for window 2.
        app.on_dnd_motion(pt2.0, pt2.1);
        assert!(app.next_timer_timeout().is_some_and(|d| !d.is_zero()));
        assert_eq!(
            app.dnd_hover_task.map(|(id, _, _)| id),
            Some(InlineStr::from_str_truncate("plasma-2"))
        );

        // Leaving clears hover and timer.
        app.on_dnd_leave();
        assert!(app.dnd_hover_pos.is_none());
        assert!(app.dnd_hover_task.is_none());
        assert!(app.next_timer_timeout().is_none());

        // Dropping onto panel clears hover without triggering window actions.
        app.on_dnd_motion(pt1.0, pt1.1);
        app.on_dnd_drop(DropEvent {
            x: pt1.0,
            y: pt1.1,
            paths: vec![std::path::PathBuf::from("/tmp/archivo.txt")],
            is_move: false,
        });
        assert!(app.dnd_hover_pos.is_none());
        assert!(app.dnd_hover_task.is_none());
        assert!(app.take_toplevel_action().is_none());
    }

    #[test]
    fn vm_windows_keep_independent_tasks_with_grouping_and_pinned_launcher() {
        for app_id in [
            "VirtualBoxVM",
            "VirtualBox Machine",
            "VirtualBox",
            "vmware-vmx",
            "virt-viewer",
            "qemu-system-x86_64",
        ] {
            let (_tx, rx) = mpsc::channel();
            let mut app = PanelLayerApp::new(rx);
            app.plugins[0] = PanelPlugin::QuickLaunch;
            app.plugins[1] = PanelPlugin::Taskbar;
            app.plugins_len = 2;
            app.panel_taskbar_grouping = TaskbarGrouping::Always;
            app.quicklaunch[0] = QuickLaunchEntry {
                desktop_source: InlineStr::new(),
                desktop_id: InlineStr::new(),
                startup_wm_class: InlineStr::new(),
                label: InlineStr::from_str_truncate("VM"),
                cmd: InlineStr::from_str_truncate(app_id),
                icon: InlineStr::from_str_truncate("computer"),
            };
            app.quicklaunch_len = 1;
            for id in ["vm-one", "vm-two"] {
                app.on_toplevel_event(ToplevelEvent::Opened {
                    id,
                    app_id,
                    title: "Kali [Running] - Oracle VirtualBox",
                });
            }
            let mut arena = CycleArena::new();
            let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
            let mut text = TextEngine::new();
            let theme = Theme::lxqt_dark();
            arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
            assert_eq!(app.task_rects_len, 2, "{app_id}");
            let group = app.toplevels.iter().next().unwrap().1.app_group();
            assert_eq!(
                app.toplevels
                    .iter()
                    .filter(|(_, win)| group.matches(win))
                    .count(),
                1
            );
            app.on_toplevel_event(ToplevelEvent::Closed { id: "vm-one" });
            arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
            assert_eq!(app.task_rects_len, 1, "{app_id}");
        }
        assert!(!separate_vm_task("org.example.editor", "Editor"));
    }

    #[test]
    fn desktop_launcher_identity_survives_reload_and_manager_lifecycle() {
        let directory =
            std::env::temp_dir().join(format!("rx-panel-launcher-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("virtualbox.desktop");
        std::fs::write(&path, "[Desktop Entry]\nName=VirtualBox\nExec=VirtualBox\nIcon=virtualbox\nStartupWMClass=VirtualBox Manager\n[Desktop Action Other]\nStartupWMClass=Wrong\n").unwrap();
        let pin = parse_desktop_quicklaunch(path.to_str().unwrap()).unwrap();
        assert_eq!(pin.desktop_id.as_str(), "virtualbox");
        assert_eq!(pin.startup_wm_class.as_str(), "VirtualBox Manager");
        let serialized = serialize_quicklaunch(&[pin]);
        let (pins, count) = parse_quicklaunch(serialized.as_str());
        assert_eq!(count, 1);
        assert_eq!(pins[0], pin);
        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        panel.plugins[0] = PanelPlugin::QuickLaunch;
        panel.plugins[1] = PanelPlugin::Taskbar;
        panel.plugins_len = 2;
        panel.panel_taskbar_grouping = TaskbarGrouping::Always;
        panel.quicklaunch[0] = pin;
        panel.quicklaunch_len = 1;
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(1280, PANEL_HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        arena.scope(|b| panel.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        // Preserve the same pinned ordering key through open/minimize/close/reopen.
        panel.app_order[0] = Some(AppButtonKey::Pinned(0));
        for id in ["manager-first", "manager-reopened"] {
            panel.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id: "VirtualBox Manager",
                title: "Oracle VirtualBox Manager",
            });
            for minimized in [false, true, false] {
                panel.on_toplevel_event(ToplevelEvent::State {
                    id,
                    active: !minimized,
                    minimized,
                    urgent: false,
                });
                arena.scope(|b| panel.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
                assert_eq!(panel.task_rects_len, 1);
                assert!(panel
                    .app_order
                    .iter()
                    .flatten()
                    .all(|key| matches!(key, AppButtonKey::Pinned(0))));
            }
            panel.on_toplevel_event(ToplevelEvent::Closed { id });
            arena.scope(|b| panel.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
            assert_eq!(panel.task_rects_len, 0);
            assert!(panel
                .app_order
                .iter()
                .flatten()
                .any(|key| matches!(key, AppButtonKey::Pinned(0))));
        }
        for id in ["vm-one", "vm-two"] {
            panel.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id: "VirtualBoxVM",
                title: "VM [Running] - Oracle VirtualBox",
            });
        }
        arena.scope(|b| panel.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        assert_eq!(panel.task_rects_len, 2);
        assert!(panel
            .toplevels
            .iter()
            .all(|(_, win)| !pinned_matches(&pin, win)));
        // The association comes from desktop metadata, not a VirtualBox special case.
        let generic = directory.join("org.example.launcher.desktop");
        std::fs::write(&generic, "[Desktop Entry]\nName=Example\nExec=unrelated-command\nStartupWMClass=Example Window\n").unwrap();
        let generic_pin = parse_desktop_quicklaunch(generic.to_str().unwrap()).unwrap();
        let mut window = *panel.toplevels.iter().next().unwrap().1;
        for app_id in ["Example Window", "org.example.launcher.desktop"] {
            window.app_id = InlineStr::from_str_truncate(app_id);
            window.title = InlineStr::from_str_truncate("Example");
            assert!(pinned_matches(&generic_pin, &window));
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn vm_managers_keep_normal_grouping_and_pinned_matching() {
        for (app_id, title) in [
            ("VirtualBox", "Oracle VirtualBox Manager"),
            ("VirtualBox Manager", "Oracle VirtualBox Manager"),
            ("virtualbox-manager", "VirtualBox"),
            ("org.virtualbox.VirtualBox", "VirtualBox"),
            ("vmware", "VMware Workstation"),
            ("virt-manager", "Virtual Machine Manager"),
            ("org.gnome.Boxes", "Boxes"),
        ] {
            let (_tx, rx) = mpsc::channel();
            let mut panel = PanelLayerApp::new(rx);
            let pin = QuickLaunchEntry {
                desktop_source: InlineStr::new(),
                desktop_id: InlineStr::new(),
                startup_wm_class: InlineStr::from_str_truncate(app_id),
                label: InlineStr::from_str_truncate("Manager"),
                cmd: InlineStr::from_str_truncate(app_id),
                icon: InlineStr::from_str_truncate("computer"),
            };
            for id in ["manager-one", "manager-two"] {
                panel.on_toplevel_event(ToplevelEvent::Opened { id, app_id, title });
            }
            let group = panel.toplevels.iter().next().unwrap().1.app_group();
            assert!(panel.toplevels.iter().all(|(_, win)| group.matches(win)));
            assert!(panel
                .toplevels
                .iter()
                .all(|(_, win)| pinned_matches(&pin, win)));
            assert!(!separate_vm_task(app_id, title));
        }
    }

    #[test]
    fn ubuntu_launchers_match_desktop_ids_and_snap_firefox() {
        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        for (command, app_id, expected) in [
            (
                "/usr/share/applications/sublime_text.desktop",
                "sublime_text",
                true,
            ),
            ("firefox", "firefox_firefox", true),
            ("firefox-esr", "firefox", true),
            ("firefox", "org.other.browser", false),
        ] {
            let pin = QuickLaunchEntry {
                desktop_source: InlineStr::new(),
                desktop_id: InlineStr::new(),
                startup_wm_class: InlineStr::new(),
                label: InlineStr::from_str_truncate("Test"),
                cmd: InlineStr::from_str_truncate(command),
                icon: InlineStr::from_str_truncate("test"),
            };
            panel.on_toplevel_event(ToplevelEvent::Updated {
                id: "ubuntu-test",
                app_id,
                title: "Test",
            });
            let (_, window) = panel.toplevels.iter().next().unwrap();
            assert_eq!(pinned_matches(&pin, window), expected);
        }
    }

    #[test]
    fn burp_launcher_matches_only_the_suite_window() {
        let (pins, len) = parse_quicklaunch(
            "Burp Suite|/opt/BurpSuitePro/install4j_x89cqd-BurpSuite.desktop|arenade-cobre-burpsuite",
        );
        assert_eq!(len, 1);
        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        for (app_id, expected) in [(BURP_WINDOW_CLASS, true), (BURP_BROWSER_CLASS, false)] {
            panel.on_toplevel_event(ToplevelEvent::Updated {
                id: "burp-test",
                app_id,
                title: "Burp",
            });
            let (_, win) = panel.toplevels.iter().next().unwrap();
            assert_eq!(pinned_matches(&pins[0], win), expected);
        }
        assert_eq!(resolve_app_icon(BURP_BROWSER_CLASS).as_str(), "chromium");
    }

    #[test]
    fn title_updates_preserve_resolved_task_icons() {
        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        panel.on_toplevel_event(ToplevelEvent::Opened {
            id: "chat-window",
            app_id: "chatgpt",
            title: "Initial",
        });
        let icon = InlineStr::from_str_truncate("/home/user/.local/share/icons/chatgpt.png");
        for (_, window) in panel.toplevels.iter_mut() {
            window.icon_name = icon;
        }
        panel.on_toplevel_event(ToplevelEvent::Updated {
            id: "chat-window",
            app_id: "chatgpt",
            title: "New conversation",
        });
        let (_, window) = panel.toplevels.iter().next().unwrap();
        assert_eq!(window.icon_name, icon);
        assert_eq!(window.title.as_str(), "New conversation");
        panel.on_toplevel_event(ToplevelEvent::Opened {
            id: "second-chat-window",
            app_id: "chatgpt",
            title: "Second",
        });
        assert!(panel
            .toplevels
            .iter()
            .all(|(_, window)| window.icon_name == icon));
    }

    #[test]
    fn taskbar_preserves_absolute_icon_paths_longer_than_48_bytes() {
        let icon = "/home/isg/.local/share/icons/hicolor/256x256/apps/chatgpt.png";
        let desktop = format!("[Desktop Entry]\nIcon={icon}\n");
        let slot = ToplevelSlot {
            icon_name: parse_desktop_icon(&desktop, None).unwrap(),
            capture_handle: InlineStr::new(),
            id: InlineStr::new(),
            app_id: InlineStr::new(),
            title: InlineStr::new(),
            desktop: None,
            desktop_ids: None,
            active: false,
            minimized: false,
            urgent: false,
        };
        assert_eq!(slot.icon_name.as_str(), icon);
    }

    #[test]
    fn parse_desktop_icon_matches_startup_wm_class_case_insensitively() {
        let desktop = "[Desktop Entry]\nName=ghidra\nExec=ghidra\nIcon=kali-ghidra\nStartupWMClass=ghidra-Ghidra\n";
        assert_eq!(
            parse_desktop_icon(desktop, Some("ghidra-Ghidra"))
                .as_ref()
                .map(|s| s.as_str()),
            Some("kali-ghidra")
        );
        assert_eq!(
            parse_desktop_icon(desktop, Some("GHIDRA-GHIDRA"))
                .as_ref()
                .map(|s| s.as_str()),
            Some("kali-ghidra")
        );
        assert!(parse_desktop_icon(desktop, Some("other-app")).is_none());
    }

    #[test]
    fn right_click_network_button_does_not_open_taskbar_settings_menu() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.plugins[0] = PanelPlugin::Tray;
        app.plugins_len = 1;
        let mut canvas = SurfaceCanvas::new(1280, 48).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();

        arena.scope(|b| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, b));
        let net_rect = app
            .app_positions
            .iter()
            .flatten()
            .find(|(key, _)| matches!(key, AppButtonKey::Status(i) if *i == MAX_PLUGINS + 1))
            .unwrap()
            .1;

        let mut input = InputState::new();
        input.pointer_pos = (net_rect + 14.0, 24.0);
        input.secondary_just_released = true;
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        assert!(app.secondary_handled);
        assert!(matches!(app.popup_state, PanelPopupState::NetMenu));
        assert!(matches!(
            app.take_popup_command(),
            Some(PopupCommand::Open(_))
        ));
    }

    #[test]
    fn clock_config_shows_seconds_tracks_flag_and_manual_pattern() {
        let mut cfg = super::clock::ClockConfig::default();
        assert!(!cfg.shows_seconds());
        cfg.flags[super::clock::SECONDS] = true;
        assert!(cfg.shows_seconds());
        cfg.flags[super::clock::MANUAL] = true;
        cfg.pattern = InlineStr::from_str_truncate("%H:%M");
        assert!(!cfg.shows_seconds());
        cfg.pattern = InlineStr::from_str_truncate("%H:%M:%S");
        assert!(cfg.shows_seconds());
    }

    #[test]
    fn tooltip_hover_uses_next_timer_timeout_instead_of_idle_tick_redraw() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        app.last_clock = app.clock_timezones[app.clock_zone].now_local_hms();
        app.last_clock.2 = 0;
        app.hover_since = Some(Instant::now());
        assert!(app.next_timer_timeout().is_some());
        assert!(!app.on_tick());
        app.tooltip_open = true;
        assert!(app.next_timer_timeout().is_none());
    }

    #[test]
    fn stats_update_detects_network_and_target_changes() {
        let (_tx, rx) = mpsc::channel();
        let mut app = PanelLayerApp::new(rx);
        let mut snapshot = SysStatsState::new(false);
        snapshot.target = InlineStr::from_str_truncate("10.10.10.5");
        assert!(app.apply_stats_update(StatsUpdate {
            stats: snapshot.clone(),
            clock_config: None,
        }));
        assert!(!app.apply_stats_update(StatsUpdate {
            stats: snapshot.clone(),
            clock_config: None,
        }));
        snapshot.networks.len = 1;
        snapshot.networks.rows[0] = network::Row {
            name: InlineStr::from_str_truncate("eth0"),
            address: InlineStr::from_str_truncate("192.168.1.10"),
            wired: true,
        };
        assert!(app.apply_stats_update(StatsUpdate {
            stats: snapshot,
            clock_config: None,
        }));
    }

    fn temp_vbox_dir(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("arenade-rx-panel-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_vbox_fixture(config_dir: &std::path::Path, machines: &[(&str, &str, &str)]) {
        let mut entries = String::new();
        for (idx, (name, rel_path, os_type)) in machines.iter().enumerate() {
            let vbox_path = config_dir.join(rel_path);
            if let Some(parent) = vbox_path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            let vbox_xml = format!(
                "<?xml version=\"1.0\"?>\n<VirtualBox>\n  <Machine uuid=\"{{00000000-0000-0000-0000-{idx:012}}}\" name=\"{name}\" OSType=\"{os_type}\"/>\n</VirtualBox>\n"
            );
            std::fs::write(&vbox_path, vbox_xml).unwrap();
            entries.push_str(&format!(
                "      <MachineEntry uuid=\"{{00000000-0000-0000-0000-{idx:012}}}\" src=\"{rel_path}\"/>\n"
            ));
        }
        let global_xml = format!(
            "<?xml version=\"1.0\"?>\n<VirtualBox>\n  <Global>\n    <MachineRegistry>\n{entries}    </MachineRegistry>\n  </Global>\n</VirtualBox>\n"
        );
        std::fs::write(config_dir.join("VirtualBox.xml"), global_xml).unwrap();
    }

    #[test]
    fn virtualbox_console_variants_resolve_each_guest_icon() {
        for app_id in [
            "",
            "VirtualBox",
            "virtualbox",
            "VirtualBox Manager",
            "org.virtualbox.VirtualBox",
            "org.virtualbox.VirtualBoxVM.desktop",
            "VirtualBoxVM (/home/user/.config/profile)",
        ] {
            for (guest, expected) in [
                ("Debian", "vbox-debian"),
                ("Ubuntu", "vbox-ubuntu"),
                ("Fedora", "vbox-fedora"),
                ("Arch", "vbox-arch"),
                ("OpenSUSE", "vbox-opensuse"),
                ("Windows", "vbox-windows"),
                ("Kali", "vbox-kali"),
            ] {
                for suffix in [" - Oracle VirtualBox", " - Oracle VM VirtualBox"] {
                    for state in ["", " [Running]", " [Corriendo]", " [Pausada]"] {
                        let title = format!("{guest}{state}{suffix}");
                        let key = task_icon_key(app_id, &title);
                        assert!(key.is_vm, "{app_id}: {title}");
                        assert_eq!(key.vm_name.as_str(), guest);
                        assert_eq!(
                            resolve_vm_icon_with_config(key.vm_name.as_str(), None).as_str(),
                            expected
                        );
                    }
                }
            }
        }
        for title in [
            "VirtualBox",
            "Oracle VirtualBox Manager",
            "Oracle VM VirtualBox Manager",
        ] {
            assert!(!separate_vm_task("VirtualBox", title));
        }
        assert!(separate_vm_task(
            "org.virtualbox.VirtualBoxVM.desktop",
            "Debian"
        ));
    }

    #[test]
    fn shared_virtualbox_identity_applies_guest_icons_to_panel_slots() {
        let dir = temp_vbox_dir("shared-vbox-identity");
        write_vbox_fixture(
            &dir,
            &[
                ("Lab1", "VMs/Lab1/Lab1.vbox", "Debian_64"),
                ("Lab2", "VMs/Lab2/Lab2.vbox", "Ubuntu_64"),
                ("Lab3", "VMs/Lab3/Lab3.vbox", "Fedora_64"),
            ],
        );
        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        for (id, title) in [
            ("debian", "Lab1 - Oracle VM VirtualBox"),
            ("ubuntu", "Lab2 [Running] - Oracle VirtualBox"),
            ("fedora", "Lab3 [Pausada] - Oracle VirtualBox"),
        ] {
            panel.on_toplevel_event(ToplevelEvent::Opened {
                id,
                app_id: "VirtualBox Manager",
                title,
            });
        }
        panel.task_icons.resolve_current_for_test(|key| {
            assert!(key.is_vm);
            resolve_vm_icon_with_config(key.vm_name.as_str(), Some(&dir))
        });
        assert!(panel.poll_background());
        let pin = QuickLaunchEntry {
            desktop_id: InlineStr::from_str_truncate("virtualbox"),
            cmd: InlineStr::from_str_truncate("VirtualBox"),
            ..QuickLaunchEntry::default()
        };
        for (id, expected) in [
            ("debian", "vbox-debian"),
            ("ubuntu", "vbox-ubuntu"),
            ("fedora", "vbox-fedora"),
        ] {
            let window = panel
                .toplevels
                .iter()
                .find(|(_, w)| w.id.as_str() == id)
                .unwrap()
                .1;
            assert_eq!(window.icon_name.as_str(), expected);
            assert!(!pinned_matches(&pin, window));
            assert_eq!(
                panel
                    .toplevels
                    .iter()
                    .filter(|(_, other)| window.app_group().matches(other))
                    .count(),
                1
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn simultaneous_vms_keep_distinct_guest_os_icons() {
        let dir = temp_vbox_dir("simultaneous-vms");
        write_vbox_fixture(
            &dir,
            &[
                ("KALI-LINUX", "VMs/KALI-LINUX/KALI-LINUX.vbox", "Debian_64"),
                ("WINDOWS", "VMs/WINDOWS/WINDOWS.vbox", "Windows10_64"),
            ],
        );

        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        panel.on_toplevel_event(ToplevelEvent::Opened {
            id: "vm-kali",
            app_id: "VirtualBox Machine",
            title: "KALI-LINUX [Corriendo] - Oracle VirtualBox",
        });
        panel.on_toplevel_event(ToplevelEvent::Opened {
            id: "vm-win",
            app_id: "VirtualBox Machine",
            title: "WINDOWS [Running] - Oracle VirtualBox",
        });

        panel.task_icons.resolve_current_for_test(|key| {
            if key.is_vm {
                resolve_vm_icon_with_config(key.vm_name.as_str(), Some(&dir))
            } else {
                resolve_app_icon(key.app_id.as_str())
            }
        });
        assert!(panel.poll_background());

        let kali = panel
            .toplevels
            .iter()
            .find(|(_, w)| w.id.as_str() == "vm-kali")
            .unwrap()
            .1;
        let win = panel
            .toplevels
            .iter()
            .find(|(_, w)| w.id.as_str() == "vm-win")
            .unwrap()
            .1;
        assert_eq!(kali.icon_name.as_str(), "vbox-kali");
        assert_eq!(win.icon_name.as_str(), "vbox-windows");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vm_title_transition_recalculates_icon_and_state_change_preserves_it() {
        let dir = temp_vbox_dir("vm-title-transition");
        write_vbox_fixture(&dir, &[("Debian", "VMs/Debian/Debian.vbox", "Debian_64")]);

        let (_tx, rx) = mpsc::channel();
        let mut panel = PanelLayerApp::new(rx);
        panel.on_toplevel_event(ToplevelEvent::Opened {
            id: "vm-deb",
            app_id: "VirtualBoxVM",
            title: "VirtualBoxVM",
        });
        let gen_initial = panel.task_icons.generation_for_test();

        panel.on_toplevel_event(ToplevelEvent::Updated {
            id: "vm-deb",
            app_id: "VirtualBoxVM",
            title: "Debian [Corriendo] - Oracle VirtualBox",
        });
        let gen_after_vm_name = panel.task_icons.generation_for_test();
        assert!(gen_after_vm_name > gen_initial);

        panel.task_icons.resolve_current_for_test(|key| {
            resolve_vm_icon_with_config(key.vm_name.as_str(), Some(&dir))
        });
        assert!(panel.poll_background());

        let deb = panel
            .toplevels
            .iter()
            .find(|(_, w)| w.id.as_str() == "vm-deb")
            .unwrap()
            .1;
        assert_eq!(deb.icon_name.as_str(), "vbox-debian");

        panel.on_toplevel_event(ToplevelEvent::Updated {
            id: "vm-deb",
            app_id: "VirtualBoxVM",
            title: "Debian [Pausada] - Oracle VirtualBox",
        });
        assert_eq!(panel.task_icons.generation_for_test(), gen_after_vm_name);
        let deb_paused = panel
            .toplevels
            .iter()
            .find(|(_, w)| w.id.as_str() == "vm-deb")
            .unwrap()
            .1;
        assert_eq!(deb_paused.icon_name.as_str(), "vbox-debian");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vm_os_type_mapping_keyword_fallback_and_symlink_safety() {
        let dir = temp_vbox_dir("vm-mapping");
        write_vbox_fixture(
            &dir,
            &[
                ("Box1", "VMs/Box1/Box1.vbox", "Windows11_64"),
                ("Box2", "VMs/Box2/Box2.vbox", "Ubuntu_64"),
                ("Box3", "VMs/Box3/Box3.vbox", "Debian_64"),
                ("Box4", "VMs/Box4/Box4.vbox", "Fedora_64"),
                ("Box5", "VMs/Box5/Box5.vbox", "ArchLinux_64"),
                ("Box6", "VMs/Box6/Box6.vbox", "OpenSUSE_64"),
                ("Box7", "VMs/Box7/Box7.vbox", "Oracle_64"),
                ("KaliCustom", "VMs/KaliCustom/KaliCustom.vbox", "Debian_64"),
            ],
        );

        assert_eq!(
            resolve_vm_icon_with_config("Box1", Some(&dir)).as_str(),
            "vbox-windows"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box2", Some(&dir)).as_str(),
            "vbox-ubuntu"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box3", Some(&dir)).as_str(),
            "vbox-debian"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box4", Some(&dir)).as_str(),
            "vbox-fedora"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box5", Some(&dir)).as_str(),
            "vbox-arch"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box6", Some(&dir)).as_str(),
            "vbox-opensuse"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Box7", Some(&dir)).as_str(),
            "vbox-linux"
        );
        assert_eq!(
            resolve_vm_icon_with_config("KaliCustom", Some(&dir)).as_str(),
            "vbox-kali"
        );

        // Symlinked .vbox files must be ignored by bounded regular-file reader.
        #[cfg(unix)]
        {
            let target = dir.join("VMs/Box1/Box1.vbox");
            let link = dir.join("VMs/SymlinkBox.vbox");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(read_bounded_regular_file(&link, 64 * 1024).is_none());
        }

        // Without VirtualBox.xml, fallback to keywords and finally virtualbox.
        assert_eq!(
            resolve_vm_icon_with_config("Win11-Lab", None).as_str(),
            "vbox-windows"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Arch Workstation", None).as_str(),
            "vbox-arch"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Research-VM", None).as_str(),
            "virtualbox"
        );
        assert_eq!(
            resolve_vm_icon_with_config("Custom Appliance", None).as_str(),
            "virtualbox"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quicklaunch_and_taskbar_preserve_long_paths_and_autorepair_truncated_pins() {
        let dir = std::env::temp_dir().join(format!("rx-panel-long-ql-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let icon_dir =
            dir.join("home/usuario_muy_largo_ubuntu/.local/share/icons/hicolor/256x256/apps");
        std::fs::create_dir_all(&icon_dir).unwrap();
        let long_icon = icon_dir.join("antigravity.png");
        let long_icon_str = long_icon.to_str().unwrap();
        assert!(long_icon_str.len() > 80);
        std::fs::write(&long_icon, b"png").unwrap();

        let desktop = dir.join("antigravity.desktop");
        std::fs::write(
            &desktop,
            format!(
                "[Desktop Entry]\nName=Antigravity\nExec=antigravity\nIcon={long_icon_str}\nStartupWMClass=antigravity-app\n"
            ),
        )
        .unwrap();

        let pin = parse_desktop_quicklaunch(desktop.to_str().unwrap()).unwrap();
        assert_eq!(pin.icon.as_str(), long_icon_str);
        let serialized = serialize_quicklaunch(&[pin]);
        let (roundtrip, count) = parse_quicklaunch(serialized.as_str());
        assert_eq!(count, 1);
        assert_eq!(roundtrip[0].icon.as_str(), long_icon_str);

        // Truncated absolute paths (both nonexistent file and existing directory prefix) self-repair.
        let truncated_file = &long_icon_str[..long_icon_str.len() - 4];
        let existing_dir_prefix = icon_dir.to_str().unwrap();
        for broken in [truncated_file, existing_dir_prefix] {
            let raw = format!(
                "Antigravity|antigravity|{broken}|{}",
                desktop.to_str().unwrap()
            );
            let (repaired, repaired_len) = parse_quicklaunch(&raw);
            assert_eq!(repaired_len, 1);
            assert_eq!(repaired[0].icon.as_str(), long_icon_str);
        }

        // Valid existing file or theme name is preserved.
        let theme_raw = format!(
            "Antigravity|antigravity|antigravity|{}",
            desktop.to_str().unwrap()
        );
        let (kept, kept_len) = parse_quicklaunch(&theme_raw);
        assert_eq!(kept_len, 1);
        assert_eq!(kept[0].icon.as_str(), "antigravity");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_app_icon_and_pinned_matches_handle_app_suffix_and_reverse_dns() {
        let dir = std::env::temp_dir().join(format!("rx-panel-variants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("antigravity.desktop"),
            "[Desktop Entry]\nName=Antigravity\nExec=antigravity\nIcon=antigravity\nStartupWMClass=antigravity\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("chatgpt.desktop"),
            "[Desktop Entry]\nName=ChatGPT\nExec=chatgpt\nIcon=chatgpt\nStartupWMClass=ChatGPT\n",
        )
        .unwrap();

        let dirs = [dir.clone()];
        for app_id in ["antigravity-app", "com.google.antigravity"] {
            assert_eq!(
                resolve_app_icon_in_dirs(app_id, &dirs).as_str(),
                "antigravity"
            );
        }
        for app_id in [
            "com.openai.chatgpt",
            "openai-codex-electron",
            "chatgpt (/home/luis/.config/Codex)",
            "chatgpt-app.desktop (/home/luis/.config/Codex)",
        ] {
            assert_eq!(resolve_app_icon_in_dirs(app_id, &dirs).as_str(), "chatgpt");
        }

        // Even without any .desktop file, fallback normalizes -app, reverse-DNS, and aliases.
        assert_eq!(
            resolve_app_icon_in_dirs("antigravity-app", &[]).as_str(),
            "antigravity"
        );
        assert_eq!(
            resolve_app_icon_in_dirs("com.google.antigravity", &[]).as_str(),
            "antigravity"
        );
        assert_eq!(
            resolve_app_icon_in_dirs("com.openai.chatgpt", &[]).as_str(),
            "chatgpt"
        );
        assert_eq!(
            resolve_app_icon_in_dirs("openai-codex-electron", &[]).as_str(),
            "chatgpt"
        );

        let antigravity_pin =
            parse_desktop_quicklaunch(dir.join("antigravity.desktop").to_str().unwrap()).unwrap();
        let chatgpt_pin =
            parse_desktop_quicklaunch(dir.join("chatgpt.desktop").to_str().unwrap()).unwrap();
        let mut win = ToplevelSlot {
            capture_handle: InlineStr::new(),
            id: InlineStr::from_str_truncate("w1"),
            app_id: InlineStr::new(),
            title: InlineStr::from_str_truncate("App"),
            icon_name: IconRef::new(),
            desktop: None,
            desktop_ids: None,
            active: false,
            minimized: false,
            urgent: false,
        };
        for app_id in ["antigravity-app", "com.google.antigravity"] {
            win.app_id = InlineStr::from_str_truncate(app_id);
            assert!(pinned_matches(&antigravity_pin, &win));
            assert!(!pinned_matches(&chatgpt_pin, &win));
        }
        for app_id in [
            "com.openai.chatgpt",
            "openai-codex-electron",
            "chatgpt (/home/luis/.config/Codex)",
            "chatgpt-app.desktop (/home/luis/.config/Codex)",
        ] {
            win.app_id = InlineStr::from_str_truncate(app_id);
            assert!(pinned_matches(&chatgpt_pin, &win));
            assert!(!pinned_matches(&antigravity_pin, &win));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
