//! System & compositor backends for `rx-settings` (KWin, labwc, backlight, DRM,
//! globalkeyshortcuts.conf, mimeapps.list, locale.conf).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use core_arena::InlineStr;
use core_ui::config::{shortcuts_with_menu_default, MENU_SHORTCUT_SAVED};
use core_ui::ArenaConfig;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ShortcutItem {
    pub combo: InlineStr<40>,
    pub comment: InlineStr<64>,
    pub command: InlineStr<96>,
    pub is_dbus_path: bool,
    pub enabled: bool,
}

impl Default for ShortcutItem {
    fn default() -> Self {
        Self {
            combo: InlineStr::new(),
            comment: InlineStr::new(),
            command: InlineStr::new(),
            is_dbus_path: false,
            enabled: true,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MimeAssocItem {
    pub mime: InlineStr<64>,
    pub label: InlineStr<64>,
    pub desktop_app: InlineStr<64>,
    pub added_apps: InlineStr<128>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DesktopAppInfo {
    pub desktop_id: InlineStr<64>,
    pub name: InlineStr<64>,
    pub icon: core_ui::IconRef,
}

pub const DEFAULT_MIMES: [(&str, &str, &str); 10] = [
    ("text/html", "Navegador Web (HTML)", "firefox.desktop"),
    ("x-scheme-handler/http", "Enlaces HTTP", "firefox.desktop"),
    ("x-scheme-handler/https", "Enlaces HTTPS", "firefox.desktop"),
    (
        "x-scheme-handler/mailto",
        "Cliente de Correo",
        "thunderbird.desktop",
    ),
    ("text/plain", "Texto plano", "featherpad.desktop"),
    ("application/pdf", "Documentos PDF", "qpdfview.desktop"),
    ("inode/directory", "Gestor de archivos", "rx-fm.desktop"),
    ("image/png", "Imágenes (PNG)", "rx-image.desktop"),
    ("video/mp4", "Videos (MP4)", "vlc.desktop"),
    ("audio/mpeg", "Audio (MP3)", "vlc.desktop"),
];

pub fn xdg_config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn executable_exists(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file()))
        .unwrap_or(false)
}

/// Applies keyboard, mouse, and touchpad settings to KWin Wayland and labwc.
pub fn apply_input_to_compositors(cfg: &ArenaConfig) {
    if core_ui::keyboard::cosmic_session() {
        if let Err(err) = core_ui::keyboard::apply_cosmic_keyboard(cfg) {
            eprintln!("rx-settings: COSMIC keyboard: {err}");
        }
        return;
    }
    let Some(cfg_dir) = xdg_config_home() else {
        return;
    };
    let _ = std::fs::create_dir_all(&cfg_dir);

    // 1. KWin Mouse/Touchpad (kcminputrc)
    let kcminput_path = cfg_dir.join("kcminputrc");
    let existing_kcm = std::fs::read_to_string(&kcminput_path).unwrap_or_default();
    let updated_kcm = render_kcminputrc(&existing_kcm, cfg);
    if updated_kcm != existing_kcm {
        let _ = std::fs::write(&kcminput_path, updated_kcm);
    }

    // 2. KWin Keyboard Layout (kxkbrc)
    let kxkb_path = cfg_dir.join("kxkbrc");
    let existing_kxkb = std::fs::read_to_string(&kxkb_path).unwrap_or_default();
    let updated_kxkb = render_kxkbrc(&existing_kxkb, cfg);
    if updated_kxkb != existing_kxkb {
        let _ = std::fs::write(&kxkb_path, updated_kxkb);
    }

    let _ = Command::new("dbus-send")
        .args([
            "--session",
            "--type=method_call",
            "--dest=org.kde.KWin",
            "/KWin",
            "org.kde.KWin.reconfigure",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    // 3. labwc (<libinput> in rc.xml + environment XKB_DEFAULT_LAYOUT)
    let labwc_dir = cfg_dir.join("labwc");
    let rc_path = labwc_dir.join("rc.xml");
    if rc_path.is_file() || executable_exists("labwc") {
        let _ = std::fs::create_dir_all(&labwc_dir);
        let existing_rc = std::fs::read_to_string(&rc_path).unwrap_or_default();
        let updated_rc = render_labwc_libinput_xml(&existing_rc, cfg);
        if updated_rc != existing_rc {
            let _ = std::fs::write(&rc_path, updated_rc);
        }
        let env_path = labwc_dir.join("environment");
        let existing_env = std::fs::read_to_string(&env_path).unwrap_or_default();
        let updated_env = render_labwc_environment(&existing_env, cfg);
        if updated_env != existing_env {
            let _ = std::fs::write(&env_path, updated_env);
        }
        let _ = Command::new("labwc")
            .arg("--reconfigure")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn render_labwc_environment(existing: &str, cfg: &ArenaConfig) -> String {
    let mut out = String::new();
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("XKB_DEFAULT_LAYOUT=")
            || trimmed.starts_with("XKB_DEFAULT_VARIANT=")
            || trimmed.starts_with("XKB_DEFAULT_OPTIONS=")
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    let _ = writeln!(out, "XKB_DEFAULT_LAYOUT={}", cfg.kb_layout.as_str());
    if !cfg.kb_variant.is_empty() {
        let _ = writeln!(out, "XKB_DEFAULT_VARIANT={}", cfg.kb_variant.as_str());
    }
    if !cfg.kb_toggle_option.is_empty() {
        let _ = writeln!(out, "XKB_DEFAULT_OPTIONS={}", cfg.kb_toggle_option.as_str());
    }
    out
}

fn render_kcminputrc(existing: &str, cfg: &ArenaConfig) -> String {
    let mut out = String::new();
    let mut section = "";
    let mut saw_mouse = false;
    let mut saw_keyboard = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            match section {
                "[Mouse]" => write_kcm_mouse_keys(&mut out, cfg),
                "[Keyboard]" => write_kcm_keyboard_keys(&mut out, cfg),
                _ => {}
            }
            section = trimmed;
            if section == "[Mouse]" {
                saw_mouse = true;
            } else if section == "[Keyboard]" {
                saw_keyboard = true;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let key = trimmed.split_once('=').map(|(k, _)| k.trim()).unwrap_or("");
        if section == "[Mouse]"
            && matches!(
                key,
                "XLbInptLeftHanded"
                    | "XLbInptPointerAcceleration"
                    | "XLbInptAccelProfileFlat"
                    | "XLbInptNaturalScroll"
                    | "XLbInptTapToClick"
                    | "XLbInptDisableWhileTyping"
                    | "XLbInptMiddleEmulation"
                    | "XLbInptHorizontalScroll"
                    | "XLbInptScrollMethod"
            )
        {
            continue;
        }
        if section == "[Keyboard]" && matches!(key, "NumLock" | "RepeatDelay" | "RepeatRate") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    match section {
        "[Mouse]" => write_kcm_mouse_keys(&mut out, cfg),
        "[Keyboard]" => write_kcm_keyboard_keys(&mut out, cfg),
        _ => {}
    }
    if !saw_mouse {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[Mouse]\n");
        write_kcm_mouse_keys(&mut out, cfg);
    }
    if !saw_keyboard {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[Keyboard]\n");
        write_kcm_keyboard_keys(&mut out, cfg);
    }
    out
}

fn write_kcm_mouse_keys(out: &mut String, cfg: &ArenaConfig) {
    let _ = writeln!(out, "XLbInptLeftHanded={}", cfg.mouse_left_handed);
    let _ = writeln!(out, "XLbInptPointerAcceleration={:.2}", cfg.mouse_accel);
    let _ = writeln!(
        out,
        "XLbInptAccelProfileFlat={}",
        cfg.mouse_accel_profile.as_str() == "flat"
    );
    let _ = writeln!(out, "XLbInptTapToClick={}", cfg.touchpad_tapping);
    let _ = writeln!(out, "XLbInptNaturalScroll={}", cfg.touchpad_natural_scroll);
    let _ = writeln!(
        out,
        "XLbInptDisableWhileTyping={}",
        cfg.touchpad_disable_while_typing
    );
    let _ = writeln!(
        out,
        "XLbInptMiddleEmulation={}",
        cfg.touchpad_middle_emulation
    );
    let _ = writeln!(out, "XLbInptHorizontalScroll={}", cfg.touchpad_horiz_scroll);
    let scroll_method = match cfg.touchpad_scroll_method.as_str() {
        "edge" => "Edge",
        "none" => "NoScroll",
        _ => "TwoFinger",
    };
    let _ = writeln!(out, "XLbInptScrollMethod={scroll_method}");
}

fn write_kcm_keyboard_keys(out: &mut String, cfg: &ArenaConfig) {
    let numlock_val = if cfg.kb_numlock { 0 } else { 2 };
    let _ = writeln!(out, "NumLock={numlock_val}");
    let _ = writeln!(out, "RepeatDelay={}", cfg.kb_repeat_delay);
    let _ = writeln!(out, "RepeatRate={}", cfg.kb_repeat_rate);
}

fn write_kxkb_layout_keys(out: &mut String, cfg: &ArenaConfig) {
    let _ = writeln!(out, "LayoutList={}", cfg.kb_layout.as_str());
    let _ = writeln!(out, "VariantList={}", cfg.kb_variant.as_str());
    if !cfg.kb_toggle_option.is_empty() {
        let _ = writeln!(out, "Options={}", cfg.kb_toggle_option.as_str());
    }
    let _ = writeln!(out, "Use=true");
}

fn render_kxkbrc(existing: &str, cfg: &ArenaConfig) -> String {
    let mut out = String::new();
    let mut in_layout = false;
    let mut saw_layout = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_layout {
                write_kxkb_layout_keys(&mut out, cfg);
            }
            in_layout = trimmed == "[Layout]";
            if in_layout {
                saw_layout = true;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_layout {
            let key = trimmed.split_once('=').map(|(k, _)| k.trim()).unwrap_or("");
            if matches!(key, "LayoutList" | "VariantList" | "Options" | "Use") {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_layout {
        write_kxkb_layout_keys(&mut out, cfg);
    } else if !saw_layout {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[Layout]\n");
        write_kxkb_layout_keys(&mut out, cfg);
    }
    out
}

fn render_labwc_libinput_xml(existing: &str, cfg: &ArenaConfig) -> String {
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    let category = if cfg.touchpad_device.is_empty()
        || cfg.touchpad_device.as_str().starts_with("Predeterminado")
    {
        "default"
    } else {
        cfg.touchpad_device.as_str()
    };
    let accel_profile = if cfg.mouse_accel_profile.as_str() == "flat" {
        "flat"
    } else {
        "adaptive"
    };
    let scroll_method = match cfg.touchpad_scroll_method.as_str() {
        "edge" => "edge",
        "none" => "none",
        _ => "twofinger",
    };
    let block = format!(
        "  <libinput>\n    <device category=\"{category}\">\n      <leftHanded>{}</leftHanded>\n      <pointerSpeed>{:.2}</pointerSpeed>\n      <accelProfile>{accel_profile}</accelProfile>\n      <tap>{}</tap>\n      <naturalScroll>{}</naturalScroll>\n      <scrollMethod>{scroll_method}</scrollMethod>\n      <horizScroll>{}</horizScroll>\n      <middleEmulation>{}</middleEmulation>\n      <disableWhileTyping>{}</disableWhileTyping>\n    </device>\n  </libinput>\n",
        yes_no(cfg.mouse_left_handed),
        cfg.mouse_accel,
        yes_no(cfg.touchpad_tapping),
        yes_no(cfg.touchpad_natural_scroll),
        yes_no(cfg.touchpad_horiz_scroll),
        yes_no(cfg.touchpad_middle_emulation),
        yes_no(cfg.touchpad_disable_while_typing),
    );
    if existing.trim().is_empty() {
        return format!(
            "<?xml version=\"1.0\"?>\n<openbox_config xmlns=\"http://openbox.org/3.4/rc\">\n{block}</openbox_config>\n"
        );
    }
    if let (Some(start), Some(end_rel)) =
        (existing.find("<libinput>"), existing.find("</libinput>"))
    {
        let end = end_rel + "</libinput>".len();
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(block.trim_end_matches('\n'));
        out.push_str(&existing[end..]);
        return out;
    }
    if let Some(close_idx) = existing.rfind("</openbox_config>") {
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..close_idx]);
        out.push_str(&block);
        out.push_str(&existing[close_idx..]);
        return out;
    }
    existing.to_string()
}

/// Lists all backlight devices and their current percentage (`1..=100`) from `/sys/class/backlight`.
pub fn load_backlights() -> Vec<(InlineStr<64>, u32)> {
    let mut list = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/backlight") else {
        return list;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(cur) = std::fs::read_to_string(dir.join("brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .ok_or(())
        else {
            continue;
        };
        let Ok(max) = std::fs::read_to_string(dir.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .ok_or(())
        else {
            continue;
        };
        if max == 0 {
            continue;
        }
        let pct = ((cur as u64 * 100) / max as u64).clamp(1, 100) as u32;
        let name = InlineStr::from_str_truncate(&entry.file_name().to_string_lossy());
        list.push((name, pct));
    }
    list.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    list
}

/// Sets backlight brightness percentage (`1..=100`) for a specific device via sysfs or `brightnessctl`.
pub fn set_backlight_device_pct(dev: &str, pct: u32) -> bool {
    let clamped = pct.clamp(1, 100);
    if !dev.is_empty() && dev != "N/A" {
        let dir = std::path::Path::new("/sys/class/backlight").join(dev);
        if let Ok(max_str) = std::fs::read_to_string(dir.join("max_brightness")) {
            if let Ok(max) = max_str.trim().parse::<u64>() {
                let target = ((max * u64::from(clamped)) / 100).max(1);
                if std::fs::write(dir.join("brightness"), target.to_string()).is_ok() {
                    return true;
                }
            }
        }
        if Command::new("brightnessctl")
            .args(["-d", dev, "set", &format!("{clamped}%")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return true;
        }
    }
    Command::new("brightnessctl")
        .args(["set", &format!("{clamped}%")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Reads connected DRM display outputs into a compact inline summary.
pub fn read_connected_outputs() -> InlineStr<128> {
    let mut out = InlineStr::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        out.push_str_truncate("Sin información DRM");
        return out;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if !name_s.contains('-') {
            continue;
        }
        let status_path = entry.path().join("status");
        if let Ok(status) = std::fs::read_to_string(status_path) {
            if status.trim() == "connected" {
                let short = name_s
                    .split_once('-')
                    .map(|(_, rest)| rest)
                    .unwrap_or(&name_s);
                if count > 0 {
                    out.push_str_truncate(", ");
                }
                out.push_str_truncate(short);
                count += 1;
            }
        }
    }
    if count == 0 {
        out.push_str_truncate("Ninguna salida conectada");
    }
    out
}

/// Returns the native ArenaDE global shortcuts set.
pub fn default_shortcuts() -> Vec<ShortcutItem> {
    let mut items = vec![
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Control+Alt+T"),
            comment: InlineStr::from_str_truncate("TArena"),
            command: InlineStr::from_str_truncate("rx-terminal"),
            is_dbus_path: false,
            enabled: true,
        },
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Alt+F2"),
            comment: InlineStr::from_str_truncate("Lanzador de aplicaciones"),
            command: InlineStr::from_str_truncate("/runner/show_hide_dialog"),
            is_dbus_path: true,
            enabled: true,
        },
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Meta"),
            comment: InlineStr::from_str_truncate("Menú principal"),
            command: InlineStr::from_str_truncate("rx-menu"),
            is_dbus_path: false,
            enabled: true,
        },
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Print"),
            comment: InlineStr::from_str_truncate("Captura de pantalla"),
            command: InlineStr::from_str_truncate("rx-shot"),
            is_dbus_path: false,
            enabled: true,
        },
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Control+Alt+L"),
            comment: InlineStr::from_str_truncate("Bloquear pantalla"),
            command: InlineStr::from_str_truncate("rx-dm"),
            is_dbus_path: false,
            enabled: true,
        },
        ShortcutItem {
            combo: InlineStr::from_str_truncate("Control+Alt+Delete"),
            comment: InlineStr::from_str_truncate("Salir / Apagar"),
            command: InlineStr::from_str_truncate("rx-leave"),
            is_dbus_path: false,
            enabled: true,
        },
    ];
    for (combo, command, label) in core_ui::config::HARDWARE_SHORTCUTS {
        if !items.iter().any(|item| {
            core_ui::commands::normalize_shortcut_combo(item.combo.as_str())
                == core_ui::commands::normalize_shortcut_combo(combo)
        }) {
            items.push(ShortcutItem {
                combo: InlineStr::from_str_truncate(combo),
                comment: InlineStr::from_str_truncate(label),
                command: InlineStr::from_str_truncate(command),
                is_dbus_path: false,
                enabled: true,
            });
        }
    }
    items
}

pub fn load_shortcuts() -> Vec<ShortcutItem> {
    let mut items = Vec::new();
    let Some(config_dir) = xdg_config_home() else {
        return default_shortcuts();
    };
    let content = core_ui::config::shortcuts_with_hardware_defaults(shortcuts_with_menu_default(
        core_ui::config::load_shortcut_config(&config_dir).unwrap_or_default(),
    ));

    let mut cur: Option<ShortcutItem> = None;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() > 2 {
            if let Some(prev) = cur.take() {
                if !prev.combo.is_empty() && !prev.command.is_empty() {
                    items.push(prev);
                }
            }
            let sec = &line[1..line.len() - 1];
            if sec.eq_ignore_ascii_case("General") {
                continue;
            }
            let base = sec
                .rsplit_once('.')
                .filter(|(_, s)| s.chars().all(|c| c.is_ascii_digit()))
                .map(|(h, _)| h)
                .unwrap_or(sec)
                .replace("%2B", "+")
                .replace("%2b", "+");
            cur = Some(ShortcutItem {
                combo: InlineStr::from_str_truncate(&base),
                comment: InlineStr::new(),
                command: InlineStr::new(),
                is_dbus_path: false,
                enabled: true,
            });
            continue;
        }
        let Some(ref mut item) = cur else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "Comment" => item.comment = InlineStr::from_str_truncate(v.trim()),
            "Enabled" => item.enabled = v.trim().eq_ignore_ascii_case("true") || v.trim() == "1",
            "Exec" => {
                let cmd = v
                    .trim()
                    .split(',')
                    .map(|p| p.trim())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                item.command = InlineStr::from_str_truncate(&cmd);
                item.is_dbus_path = false;
            }
            "path" => {
                item.command = InlineStr::from_str_truncate(v.trim());
                item.is_dbus_path = true;
            }
            _ => {}
        }
    }
    if let Some(prev) = cur {
        if !prev.combo.is_empty() && !prev.command.is_empty() {
            items.push(prev);
        }
    }
    items
}

pub fn save_shortcuts(items: &[ShortcutItem]) -> bool {
    let Some(dir) = xdg_config_home().map(|d| d.join("arenade")) else {
        return false;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let path = dir.join("globalkeyshortcuts.conf");
    std::fs::write(path, render_shortcuts(items)).is_ok()
}

fn render_shortcuts(items: &[ShortcutItem]) -> String {
    let mut out = String::from("[General]\nAllowGrabBaseKeypad=true\nAllowGrabBaseSpecial=false\n");
    let _ = writeln!(out, "{MENU_SHORTCUT_SAVED}");
    let _ = writeln!(out, "{}", core_ui::config::HARDWARE_SHORTCUTS_SAVED);
    for (idx, item) in items.iter().enumerate() {
        if item.combo.is_empty() || item.command.is_empty() {
            continue;
        }
        let encoded = item.combo.as_str().replace('+', "%2B");
        let _ = writeln!(out, "\n[{encoded}.{}]", idx + 1);
        let _ = writeln!(out, "Comment={}", item.comment.as_str());
        let _ = writeln!(out, "Enabled={}", item.enabled);
        if item.is_dbus_path {
            let _ = writeln!(out, "path={}", item.command.as_str());
        } else {
            let _ = writeln!(out, "Exec={}", item.command.as_str());
        }
    }
    out
}

#[cfg(test)]
mod shortcut_persistence_tests {
    use super::*;

    #[test]
    fn absolute_commands_and_removed_defaults_survive_saving() {
        let item = ShortcutItem {
            combo: InlineStr::from_str_truncate("Super+F9"),
            command: InlineStr::from_str_truncate("/usr/bin/example --flag"),
            ..ShortcutItem::default()
        };
        let saved = render_shortcuts(&[item]);
        assert!(saved.contains("Exec=/usr/bin/example --flag"));
        assert!(!saved.contains("path="));
        assert_eq!(
            core_ui::config::shortcuts_with_hardware_defaults(saved.clone()),
            saved
        );
    }
}

pub fn load_mime_associations() -> Vec<MimeAssocItem> {
    let mut rows: Vec<MimeAssocItem> = DEFAULT_MIMES
        .iter()
        .map(|(m, l, a)| MimeAssocItem {
            mime: InlineStr::from_str_truncate(m),
            label: InlineStr::from_str_truncate(l),
            desktop_app: InlineStr::from_str_truncate(a),
            added_apps: InlineStr::new(),
        })
        .collect();

    if let Some(path) = xdg_config_home().map(|d| d.join("mimeapps.list")) {
        if let Ok(content) = std::fs::read_to_string(path) {
            let mut section = "";
            for raw in content.lines() {
                let line = raw.trim();
                if line.starts_with('[') && line.ends_with(']') {
                    section = line;
                    continue;
                }
                if section != "[Default Applications]" && section != "[Added Associations]" {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let mime = k.trim();
                    let val = v.trim();
                    if mime.is_empty() || val.is_empty() {
                        continue;
                    }
                    if section == "[Default Applications]" {
                        let app = val.split(';').next().unwrap_or("").trim();
                        if app.is_empty() {
                            continue;
                        }
                        if let Some(row) = rows.iter_mut().find(|r| r.mime.as_str() == mime) {
                            row.desktop_app = InlineStr::from_str_truncate(app);
                        } else {
                            rows.push(MimeAssocItem {
                                mime: InlineStr::from_str_truncate(mime),
                                label: InlineStr::from_str_truncate(mime),
                                desktop_app: InlineStr::from_str_truncate(app),
                                added_apps: InlineStr::new(),
                            });
                        }
                    } else if let Some(row) = rows.iter_mut().find(|r| r.mime.as_str() == mime) {
                        row.added_apps = InlineStr::from_str_truncate(val.trim_end_matches(';'));
                    } else {
                        rows.push(MimeAssocItem {
                            mime: InlineStr::from_str_truncate(mime),
                            label: InlineStr::from_str_truncate(mime),
                            desktop_app: InlineStr::new(),
                            added_apps: InlineStr::from_str_truncate(val.trim_end_matches(';')),
                        });
                    }
                }
            }
        }
    }

    if let Ok(sys_mimes) = std::fs::read_to_string("/usr/share/mime/types") {
        for raw in sys_mimes.lines() {
            let mime = raw.trim();
            if mime.is_empty() || mime.starts_with('#') {
                continue;
            }
            if !rows.iter().any(|r| r.mime.as_str() == mime) {
                rows.push(MimeAssocItem {
                    mime: InlineStr::from_str_truncate(mime),
                    label: InlineStr::from_str_truncate(mime),
                    desktop_app: InlineStr::new(),
                    added_apps: InlineStr::new(),
                });
            }
        }
    }
    rows
}

pub fn save_mime_associations(rows: &[MimeAssocItem]) -> bool {
    let Some(cfg_dir) = xdg_config_home() else {
        return false;
    };
    let _ = std::fs::create_dir_all(&cfg_dir);
    let path = cfg_dir.join("mimeapps.list");
    let mut out = String::from("[Default Applications]\n");
    for row in rows {
        if !row.desktop_app.is_empty() {
            let _ = writeln!(out, "{}={}", row.mime.as_str(), row.desktop_app.as_str());
        }
    }
    out.push_str("\n[Added Associations]\n");
    for row in rows {
        if !row.added_apps.is_empty() {
            let _ = writeln!(
                out,
                "{}={};",
                row.mime.as_str(),
                row.added_apps.as_str().trim_end_matches(';')
            );
        }
    }
    std::fs::write(path, out).is_ok()
}

pub fn save_locale_conf_full(cfg: &ArenaConfig) {
    let Some(dir) = xdg_config_home().map(|d| d.join("arenade")) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let mut out = String::new();
    for (var, val) in [
        ("LANG", cfg.locale_lang.as_str()),
        ("LC_TIME", cfg.locale_time.as_str()),
        ("LC_NUMERIC", cfg.locale_numeric.as_str()),
        ("LC_MONETARY", cfg.locale_monetary.as_str()),
        ("LC_MEASUREMENT", cfg.locale_measurement.as_str()),
        ("LC_COLLATE", cfg.locale_collate.as_str()),
    ] {
        if !val.is_empty() {
            let _ = writeln!(out, "{var}={val}");
        }
    }
    let _ = std::fs::write(dir.join("locale.conf"), out);
}

/// Discovers installed system locales via `locale -a`, keeping `(Sistema)` at index 0.
pub fn load_system_locales() -> Vec<InlineStr<64>> {
    let raw = Command::new("locale")
        .arg("-a")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    parse_system_locales(&raw)
}

fn parse_system_locales(raw: &str) -> Vec<InlineStr<64>> {
    let mut locales: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "C" && *line != "POSIX")
        .map(|line| {
            line.strip_suffix(".utf8")
                .map_or_else(|| line.to_string(), |prefix| format!("{prefix}.UTF-8"))
        })
        .collect();
    locales.sort();
    locales.dedup();
    let mut out = Vec::with_capacity(locales.len() + 1);
    out.push(InlineStr::from_str_truncate("(Sistema)"));
    out.extend(
        locales
            .iter()
            .map(|locale| InlineStr::from_str_truncate(locale)),
    );
    out
}

fn xdg_data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

fn scan_theme_dirs(
    sub: &str,
    pred: impl Fn(&std::path::Path) -> bool,
    fallback: &[&str],
) -> Vec<InlineStr<64>> {
    let mut names: Vec<String> = Vec::new();
    let mut roots = Vec::new();
    if let Some(data_home) = xdg_data_home() {
        roots.push(data_home.join(sub));
    }
    if let Some(home) = std::env::var_os("HOME") {
        if sub == "icons" {
            roots.push(PathBuf::from(&home).join(".icons"));
        } else if sub == "themes" {
            roots.push(PathBuf::from(&home).join(".themes"));
        }
    }
    roots.push(PathBuf::from("/usr/share").join(sub));

    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() || !pred(&p) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && !names.iter().any(|x| x == &name) {
                names.push(name);
            }
        }
    }
    for &fb in fallback {
        if !names.iter().any(|x| x == fb) {
            names.push(fb.to_string());
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|n| InlineStr::from_str_truncate(&n))
        .collect()
}

/// Discovers installed icon themes in `~/.local/share/icons`, `~/.icons`, and `/usr/share/icons`.
pub fn load_icon_themes() -> Vec<InlineStr<64>> {
    scan_theme_dirs(
        "icons",
        |p| {
            let idx = p.join("index.theme");
            idx.is_file()
                && core_ui::security::read_text(&idx, core_ui::security::THEME_LIMIT)
                    .map(|raw| raw.contains("Directories="))
                    .unwrap_or(false)
        },
        &["Adwaita", "breeze", "breeze-dark"],
    )
}

/// Discovers installed cursor themes containing a `cursors/` directory.
pub fn load_cursor_themes() -> Vec<InlineStr<64>> {
    scan_theme_dirs(
        "icons",
        |p| p.join("cursors").is_dir(),
        &["Adwaita", "breeze_cursors"],
    )
}

/// Discovers installed GTK3/GTK4 themes in `~/.local/share/themes`, `~/.themes`, and `/usr/share/themes`.
pub fn load_gtk_themes() -> Vec<InlineStr<64>> {
    scan_theme_dirs(
        "themes",
        |p| p.join("gtk-3.0").is_dir() || p.join("gtk-4.0").is_dir(),
        &["Adwaita", "Adwaita:dark", "Breeze", "Breeze-Dark"],
    )
}

/// Discovers installed font families via `fc-list`, with a curated fallback.
pub fn load_font_families() -> Vec<InlineStr<64>> {
    let mut fams: Vec<String> = Vec::new();
    if let Ok(out) = Command::new("fc-list").args([":", "family"]).output() {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines() {
                for part in line.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() && !fams.iter().any(|f| f == trimmed) {
                        fams.push(trimmed.to_string());
                    }
                }
            }
        }
    }
    let preferred = [
        "Hack Nerd Font",
        "Hack",
        "JetBrainsMono Nerd Font",
        "Noto Sans",
        "Inter",
        "DejaVu Sans",
        "DejaVu Sans Mono",
        "Sans",
        "Monospace",
    ];
    for fb in preferred {
        if !fams.iter().any(|f| f == fb) {
            fams.push(fb.to_string());
        }
    }
    fams.sort_by(|a, b| {
        let pa = preferred.iter().position(|p| p == a);
        let pb = preferred.iter().position(|p| p == b);
        match (pa, pb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.cmp(b),
        }
    });
    fams.truncate(64);
    fams.into_iter()
        .map(|f| InlineStr::from_str_truncate(&f))
        .collect()
}

/// Discovers XKB keyboard layouts from `/usr/share/X11/xkb/rules/base.lst`.
pub fn load_xkb_layouts() -> Vec<InlineStr<64>> {
    let mut layouts: Vec<String> = Vec::new();
    if let Ok(raw) = std::fs::read_to_string("/usr/share/X11/xkb/rules/base.lst") {
        let mut in_layout = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('!') {
                in_layout = trimmed == "! layout";
                continue;
            }
            if !in_layout {
                continue;
            }
            if let Some(code) = trimmed.split_whitespace().next() {
                if !code.is_empty() && !layouts.iter().any(|l| l == code) {
                    layouts.push(code.to_string());
                }
            }
        }
    }
    for fb in ["us", "es", "latam", "gb", "de", "fr", "pt", "br", "it"] {
        if !layouts.iter().any(|l| l == fb) {
            layouts.push(fb.to_string());
        }
    }
    layouts.sort();
    layouts
        .into_iter()
        .map(|l| InlineStr::from_str_truncate(&l))
        .collect()
}

/// Discovers touchpad/trackpad input devices from `/sys/class/input/event*/device/name`.
pub fn load_touchpad_devices() -> Vec<InlineStr<64>> {
    let mut devs: Vec<InlineStr<64>> = vec![InlineStr::from_str_truncate("Predeterminado (todos)")];
    if let Ok(entries) = std::fs::read_dir("/sys/class/input") {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let s = fname.to_string_lossy();
            if !s.starts_with("event") {
                continue;
            }
            let Ok(name) = std::fs::read_to_string(entry.path().join("device/name")) else {
                continue;
            };
            let trimmed = name.trim();
            let lower = trimmed.to_ascii_lowercase();
            if (lower.contains("touchpad")
                || lower.contains("trackpad")
                || lower.contains("synaptics")
                || lower.contains("elan")
                || lower.contains("alps")
                || lower.contains("focaltech"))
                && !devs.iter().any(|d| d.as_str() == trimmed)
            {
                devs.push(InlineStr::from_str_truncate(trimmed));
            }
        }
    }
    devs
}

/// Scans XDG application directories for installed `.desktop` entries with Name and Icon.
pub fn load_installed_desktop_apps_info() -> Vec<DesktopAppInfo> {
    let mut list: Vec<DesktopAppInfo> = Vec::new();
    let mut dirs = Vec::new();
    if let Some(data_home) = xdg_data_home() {
        dirs.push(data_home.join("applications"));
    }
    dirs.push(PathBuf::from("/usr/share/applications"));

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let s = fname.to_string_lossy();
            if !s.ends_with(".desktop")
                || list
                    .iter()
                    .any(|existing| existing.desktop_id.as_str() == s.as_ref())
            {
                continue;
            }
            let mut app_name = InlineStr::<64>::from_str_truncate(s.trim_end_matches(".desktop"));
            let mut app_icon = core_ui::IconRef::new();
            if let Ok(raw) =
                core_ui::security::read_text(entry.path(), core_ui::security::DESKTOP_LIMIT)
            {
                let mut in_entry = false;
                for line in raw.lines() {
                    let t = line.trim();
                    if t.starts_with('[') && t.ends_with(']') {
                        in_entry = t == "[Desktop Entry]";
                        continue;
                    }
                    if !in_entry {
                        continue;
                    }
                    if let Some((k, v)) = t.split_once('=') {
                        match k.trim() {
                            "Name" if !v.trim().is_empty() => {
                                app_name = InlineStr::from_str_truncate(v.trim());
                            }
                            "Icon" if !v.trim().is_empty() => {
                                app_icon = InlineStr::from_str_truncate(v.trim());
                            }
                            _ => {}
                        }
                    }
                }
            }
            list.push(DesktopAppInfo {
                desktop_id: InlineStr::from_str_truncate(&s),
                name: app_name,
                icon: app_icon,
            });
        }
    }
    list.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    list
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct XdgAutostartItem {
    pub filename: InlineStr<64>,
    pub name: InlineStr<64>,
    pub exec: InlineStr<128>,
    pub enabled: bool,
    pub need_tray: bool,
}

/// Reads `~/.config/autostart/*.desktop` entries.
pub fn load_xdg_autostart() -> Vec<XdgAutostartItem> {
    let mut list = Vec::new();
    let Some(dir) = xdg_config_home().map(|d| d.join("autostart")) else {
        return list;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return list;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().into_owned();
        if !fname.ends_with(".desktop") {
            continue;
        }
        let Ok(raw) = core_ui::security::read_text(entry.path(), core_ui::security::DESKTOP_LIMIT)
        else {
            continue;
        };
        let mut name = InlineStr::<64>::from_str_truncate(fname.trim_end_matches(".desktop"));
        let mut exec = InlineStr::<128>::new();
        let mut enabled = true;
        let mut need_tray = false;
        let mut in_entry = false;
        for line in raw.lines() {
            let t = line.trim();
            if t.starts_with('[') && t.ends_with(']') {
                in_entry = t == "[Desktop Entry]";
                continue;
            }
            if !in_entry {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                match k.trim() {
                    "Name" if !v.trim().is_empty() => name = InlineStr::from_str_truncate(v.trim()),
                    "Exec" => exec = InlineStr::from_str_truncate(v.trim()),
                    "Hidden" => enabled = !v.trim().eq_ignore_ascii_case("true"),
                    "X-LXQt-Need-Tray" => need_tray = v.trim().eq_ignore_ascii_case("true"),
                    _ => {}
                }
            }
        }
        if !exec.is_empty() {
            list.push(XdgAutostartItem {
                filename: InlineStr::from_str_truncate(&fname),
                name,
                exec,
                enabled,
                need_tray,
            });
        }
    }
    list.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    list
}

/// Writes or updates a `.desktop` entry inside `~/.config/autostart/`.
pub fn save_xdg_autostart_item(item: &XdgAutostartItem) -> bool {
    let Some(dir) = xdg_config_home().map(|d| d.join("autostart")) else {
        return false;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let fname = if item.filename.is_empty() {
        let slug: String = item
            .name
            .as_str()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        format!("{}.desktop", slug.trim_matches('-'))
    } else {
        item.filename.as_str().to_string()
    };
    let content = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nHidden={}\nX-LXQt-Need-Tray={}\n",
        item.name.as_str(),
        item.exec.as_str(),
        !item.enabled,
        item.need_tray
    );
    std::fs::write(dir.join(fname), content).is_ok()
}

/// Removes an autostart `.desktop` file from `~/.config/autostart/`.
pub fn delete_xdg_autostart_item(filename: &str) -> bool {
    let Some(dir) = xdg_config_home().map(|d| d.join("autostart")) else {
        return false;
    };
    std::fs::remove_file(dir.join(filename)).is_ok()
}

/// Writes session environment variables (`KEY=VAL;...`) to `~/.config/environment.d/arenade.conf`.
pub fn save_session_env_d(env_str: &str) {
    let Some(dir) = xdg_config_home().map(|d| d.join("environment.d")) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let mut out = String::new();
    for pair in env_str.split(';') {
        let trimmed = pair.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                let _ = writeln!(out, "{key}={}", v.trim());
            }
        }
    }
    let _ = std::fs::write(dir.join("arenade.conf"), out);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UserDirsConfig {
    pub desktop: InlineStr<128>,
    pub downloads: InlineStr<128>,
    pub documents: InlineStr<128>,
    pub music: InlineStr<128>,
    pub pictures: InlineStr<128>,
    pub videos: InlineStr<128>,
}

impl Default for UserDirsConfig {
    fn default() -> Self {
        Self {
            desktop: InlineStr::from_str_truncate("$HOME/Desktop"),
            downloads: InlineStr::from_str_truncate("$HOME/Downloads"),
            documents: InlineStr::from_str_truncate("$HOME/Documents"),
            music: InlineStr::from_str_truncate("$HOME/Music"),
            pictures: InlineStr::from_str_truncate("$HOME/Pictures"),
            videos: InlineStr::from_str_truncate("$HOME/Videos"),
        }
    }
}

pub fn load_user_dirs() -> UserDirsConfig {
    let mut cfg = UserDirsConfig::default();
    let Some(path) = xdg_config_home().map(|d| d.join("user-dirs.dirs")) else {
        return cfg;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return cfg;
    };
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let val = v.trim().trim_matches('"');
        match k.trim() {
            "XDG_DESKTOP_DIR" => cfg.desktop = InlineStr::from_str_truncate(val),
            "XDG_DOWNLOAD_DIR" => cfg.downloads = InlineStr::from_str_truncate(val),
            "XDG_DOCUMENTS_DIR" => cfg.documents = InlineStr::from_str_truncate(val),
            "XDG_MUSIC_DIR" => cfg.music = InlineStr::from_str_truncate(val),
            "XDG_PICTURES_DIR" => cfg.pictures = InlineStr::from_str_truncate(val),
            "XDG_VIDEOS_DIR" => cfg.videos = InlineStr::from_str_truncate(val),
            _ => {}
        }
    }
    cfg
}

pub fn save_user_dirs(cfg: &UserDirsConfig) -> bool {
    let Some(dir) = xdg_config_home() else {
        return false;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let content = format!(
        "XDG_DESKTOP_DIR=\"{}\"\nXDG_DOWNLOAD_DIR=\"{}\"\nXDG_DOCUMENTS_DIR=\"{}\"\nXDG_MUSIC_DIR=\"{}\"\nXDG_PICTURES_DIR=\"{}\"\nXDG_VIDEOS_DIR=\"{}\"\n",
        cfg.desktop.as_str(),
        cfg.downloads.as_str(),
        cfg.documents.as_str(),
        cfg.music.as_str(),
        cfg.pictures.as_str(),
        cfg.videos.as_str()
    );
    std::fs::write(dir.join("user-dirs.dirs"), content).is_ok()
}

/// Installs the distribution's complete regional locale data off the UI thread.
/// Package installation remains an explicit, authenticated user action.
pub fn install_system_locales(_: ()) -> Result<Vec<InlineStr<64>>, &'static str> {
    let status = Command::new("pkexec")
        .args(["/usr/bin/apt-get", "install", "--yes", "locales-all"])
        .status()
        .map_err(|_| "No se pudo iniciar la instalación de idiomas")?;
    if !status.success() {
        return Err("Instalación cancelada o fallida; comprueba la red y los permisos");
    }
    Ok(load_system_locales())
}

#[cfg(test)]
mod locale_tests {
    use super::*;

    #[test]
    fn installed_locales_are_not_capped_and_do_not_invent_languages() {
        let mut raw = String::from("C\nPOSIX\nes_PY.utf8\nes_MX.utf8\nes_MX.UTF-8\n");
        for n in 0..150 {
            let _ = writeln!(raw, "language_{n}.utf8");
        }
        let locales = parse_system_locales(&raw);
        assert_eq!(locales.len(), 153);
        assert!(locales
            .iter()
            .any(|locale| locale.as_str() == "es_PY.UTF-8"));
        assert!(locales
            .iter()
            .any(|locale| locale.as_str() == "es_MX.UTF-8"));
        assert!(!locales
            .iter()
            .any(|locale| locale.as_str() == "es_ES.UTF-8"));
        assert_eq!(parse_system_locales("").len(), 1);
    }
}
