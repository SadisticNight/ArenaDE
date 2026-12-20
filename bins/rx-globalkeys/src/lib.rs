#![forbid(unsafe_code)]

//! `rx-globalkeys`: LXQt-compatible global shortcut daemon & Wayland compositor sync
//! (`kglobalaccel` / `kglobalshortcutsrc` for KWin Wayland + `<keyboard>` in `labwc/rc.xml`).

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use core_ui::config::{is_menu_shortcut_command, shortcuts_with_menu_default};
use zbus::blocking::{connection::Builder as ConnBuilder, Connection, Proxy};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShortcutEntry {
    section: String,
    combo: String,
    comment: String,
    enabled: bool,
    exec: String,
    dbus_path: String,
}

fn xdg_config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn decode_section_combo(section: &str) -> String {
    let base = section
        .rsplit_once('.')
        .filter(|(_, suffix)| suffix.chars().all(|c| c.is_ascii_digit()))
        .map(|(head, _)| head)
        .unwrap_or(section);
    base.replace("%2B", "+").replace("%2b", "+")
}

fn parse_shortcuts_conf(content: &str) -> Vec<ShortcutEntry> {
    let mut entries = Vec::new();
    let mut current: Option<ShortcutEntry> = None;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() > 2 {
            if let Some(prev) = current.take() {
                if !prev.combo.is_empty() && (!prev.exec.is_empty() || !prev.dbus_path.is_empty()) {
                    entries.push(prev);
                }
            }
            let sec = &line[1..line.len() - 1];
            if sec.eq_ignore_ascii_case("General") {
                continue;
            }
            current = Some(ShortcutEntry {
                section: sec.to_string(),
                combo: decode_section_combo(sec),
                comment: String::new(),
                enabled: true,
                exec: String::new(),
                dbus_path: String::new(),
            });
            continue;
        }

        let Some(ref mut cur) = current else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Comment" => cur.comment = val.to_string(),
            "Enabled" => cur.enabled = val.eq_ignore_ascii_case("true") || val == "1",
            "Exec" => {
                // LXQt stores `Exec=cmd, arg1, arg2`
                cur.exec = val
                    .split(',')
                    .map(|p| p.trim())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            "path" => cur.dbus_path = val.to_string(),
            _ => {}
        }
    }

    if let Some(prev) = current {
        if !prev.combo.is_empty() && (!prev.exec.is_empty() || !prev.dbus_path.is_empty()) {
            entries.push(prev);
        }
    }

    entries
}

fn combo_to_labwc_key(combo: &str) -> String {
    let mut parts = Vec::new();
    for raw in combo.split('+') {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
        let mapped = match p.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => "C".to_string(),
            "alt" => "A".to_string(),
            "shift" => "S".to_string(),
            "super" | "meta" | "win" => "W".to_string(),
            "esc" | "escape" => "Escape".to_string(),
            "space" => "space".to_string(),
            "return" | "enter" => "Return".to_string(),
            "backspace" => "BackSpace".to_string(),
            "delete" | "del" => "Delete".to_string(),
            "tab" => "Tab".to_string(),
            "pageup" | "page_up" => "Page_Up".to_string(),
            "pagedown" | "page_down" => "Page_Down".to_string(),
            other if other.len() == 1 => other.to_string(),
            other => p.to_string().replace(other, p), // keep key name like F1, Return, Tab
        };
        parts.push(mapped);
    }
    parts.join("-")
}

fn resolve_locker_command() -> String {
    if let Some(home) = std::env::var_os("HOME") {
        for bin in ["rx-dm", "kruel-dm"] {
            let local = PathBuf::from(&home).join(".local/bin").join(bin);
            if local.is_file() {
                return local.to_string_lossy().into_owned();
            }
        }
    }
    for sys_path in [
        "/usr/local/bin/rx-dm",
        "/usr/bin/rx-dm",
        "/usr/local/bin/kruel-dm",
        "/usr/bin/kruel-dm",
    ] {
        if std::path::Path::new(sys_path).is_file() {
            return sys_path.to_string();
        }
    }
    "rx-leave --lock".to_string()
}

fn resolve_command_for_entry(entry: &ShortcutEntry) -> Option<String> {
    if !entry.exec.is_empty() {
        let trimmed = entry.exec.trim();
        if let Some(resolved) = trimmed
            .strip_prefix("cmd:")
            .and_then(core_ui::commands::resolve_command_exec)
        {
            if resolved == "rx-dm" {
                return Some(resolve_locker_command());
            }
            return Some(resolved.to_string());
        }
        if trimmed == "rx-lock" || trimmed == "rx-dm" || trimmed == "kruel-dm" {
            return Some(resolve_locker_command());
        }
        return Some(entry.exec.clone());
    }
    match entry.dbus_path.as_str() {
        "/runner/show_hide_dialog" => Some("rx-runner".to_string()),
        "/panel/volume/up" => Some("rx-audio --vol-up".to_string()),
        "/panel/volume/down" => Some("rx-audio --vol-down".to_string()),
        "/panel/volume/mute" => Some("rx-audio --toggle-mute".to_string()),
        p if p.starts_with('/') && p.ends_with("/rx-menu") => Some(p.to_string()),
        p if p.contains("mainmenu") || p.contains("fancymenu") => Some("rx-menu".to_string()),
        p if p.contains("rx-dm")
            || p.contains("kruel-dm")
            || p == "/lock"
            || p.contains("screenlocker")
            || p.contains("LockSession") =>
        {
            Some(resolve_locker_command())
        }
        p if p.contains("showdesktop") => None,
        _ => None,
    }
}

fn is_menu(entry: &ShortcutEntry) -> bool {
    let command = if entry.exec.is_empty() {
        &entry.dbus_path
    } else {
        &entry.exec
    };
    is_menu_shortcut_command(command)
}

fn is_meta(combo: &str) -> bool {
    ["Meta", "Super", "Win"]
        .iter()
        .any(|key| combo.eq_ignore_ascii_case(key))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn is_legacy_x11_screenshot_cmd(cmd: &str) -> bool {
    let first = cmd.split_whitespace().next().unwrap_or("");
    let bin = first.rsplit('/').next().unwrap_or(first);
    matches!(
        bin,
        "screengrab"
            | "lximage-qt"
            | "xfce4-screenshooter"
            | "scrot"
            | "flameshot"
            | "gnome-screenshot"
            | "spectacle"
    )
}

fn render_labwc_keyboard_xml(existing: &str, entries: &[ShortcutEntry]) -> String {
    let mut block = String::from("  <keyboard>\n    <default/>\n");
    for entry in entries {
        if !entry.enabled {
            continue;
        }
        let Some(mut cmd) = resolve_command_for_entry(entry) else {
            continue;
        };
        if is_meta(&entry.combo) {
            for key in ["Super_L", "Super_R"] {
                block.push_str(&format!(
                    "    <keybind key=\"{key}\" onRelease=\"yes\">\n      <action name=\"Execute\" command=\"{}\"/>\n    </keybind>\n",
                    xml_escape(&cmd),
                ));
            }
            continue;
        }
        let key = combo_to_labwc_key(&entry.combo);
        if key.is_empty() {
            continue;
        }
        if key == "Print" && is_legacy_x11_screenshot_cmd(&cmd) {
            cmd = "rx-shot".to_string();
        }
        block.push_str(&format!(
            "    <keybind key=\"{}\">\n      <action name=\"Execute\" command=\"{}\"/>\n    </keybind>\n",
            xml_escape(&key),
            xml_escape(&cmd),
        ));
    }
    if !block.contains("key=\"Print\"") {
        block.push_str(
            "    <keybind key=\"Print\">\n      <action name=\"Execute\" command=\"rx-shot\"/>\n    </keybind>\n",
        );
    }
    if !block.contains("key=\"W-z\"") {
        block.push_str(
            "    <keybind key=\"W-z\">\n      <action name=\"Execute\" command=\"rx-snap\"/>\n    </keybind>\n",
        );
    }
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<keybind key=\"C-A-S-W-") {
            if let Some(after_key) = trimmed.strip_prefix("<keybind key=\"") {
                if let Some((key, _)) = after_key.split_once('"') {
                    if let Some(start) = existing.find(trimmed) {
                        if let Some(rel_end) = existing[start..].find("</keybind>") {
                            let end = start + rel_end + "</keybind>".len();
                            if !block.contains(&format!("key=\"{key}\"")) {
                                block.push_str("    ");
                                block.push_str(existing[start..end].trim());
                                block.push('\n');
                            }
                        }
                    }
                }
            }
        }
    }
    block.push_str("  </keyboard>\n");

    if existing.trim().is_empty() {
        return format!("<?xml version=\"1.0\"?>\n<labwc_config>\n{block}</labwc_config>\n");
    }
    if let (Some(start), Some(end_rel)) =
        (existing.find("<keyboard>"), existing.find("</keyboard>"))
    {
        if start < end_rel {
            let end = end_rel + "</keyboard>".len();
            let mut out = String::with_capacity(existing.len() + block.len());
            out.push_str(&existing[..start]);
            out.push_str(block.trim_start_matches(' ').trim_end_matches('\n'));
            out.push_str(&existing[end..]);
            return out;
        }
    }
    if !existing.contains("<keyboard>") {
        if let Some(close_idx) = existing
            .rfind("</labwc_config>")
            .or_else(|| existing.rfind("</openbox_config>"))
        {
            let mut out = String::with_capacity(existing.len() + block.len());
            out.push_str(&existing[..close_idx]);
            out.push_str(&block);
            out.push_str(&existing[close_idx..]);
            return out;
        }
    }
    format!("<?xml version=\"1.0\"?>\n<labwc_config>\n{block}</labwc_config>\n")
}

fn render_kglobalshortcutsrc(existing: &str, entries: &[ShortcutEntry]) -> String {
    let mut out = String::new();
    let mut in_section = false;
    let mut saw_section = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == "[arenade-globalkeys]";
            if in_section {
                saw_section = true;
                out.push_str("[arenade-globalkeys]\n");
                write_kglobal_entries(&mut out, entries);
                continue;
            }
        }
        if !in_section || trimmed.starts_with("OpenMenu=") {
            out.push_str(line);
            out.push('\n');
        }
    }

    if !saw_section {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[arenade-globalkeys]\n");
        write_kglobal_entries(&mut out, entries);
    }
    out
}

fn write_kglobal_entries(out: &mut String, entries: &[ShortcutEntry]) {
    use std::fmt::Write as _;
    let _ = writeln!(out, "_k_friendly_name=ArenaDE Atajos Globales");
    for entry in entries {
        if !entry.enabled || is_menu(entry) {
            continue;
        }
        let desc = if entry.comment.is_empty() {
            entry.section.as_str()
        } else {
            entry.comment.as_str()
        };
        let key_kwin = entry.combo.replace("Control+", "Ctrl+");
        let _ = writeln!(out, "{}={},{},{}", entry.section, key_kwin, key_kwin, desc);
    }
}

fn executable_exists(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file()))
        .unwrap_or(false)
}

fn upsert_delimited_block(existing: &str, begin: &str, end: &str, body: &str) -> String {
    let block = format!("{begin}\n{body}{end}\n");
    if let (Some(s), Some(e_rel)) = (existing.find(begin), existing.find(end)) {
        if e_rel >= s {
            let e = e_rel + end.len();
            let tail = existing[e..].strip_prefix('\n').unwrap_or(&existing[e..]);
            let mut out = String::with_capacity(existing.len() + block.len());
            out.push_str(&existing[..s]);
            out.push_str(&block);
            out.push_str(tail);
            return out;
        }
    }
    let mut out = existing.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&block);
    out
}

fn combo_to_sway(combo: &str) -> String {
    combo
        .split('+')
        .map(|p| match p.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => "Ctrl".to_string(),
            "alt" => "Mod1".to_string(),
            "shift" => "Shift".to_string(),
            "super" | "meta" | "win" => "Mod4".to_string(),
            other => {
                if other.len() == 1 {
                    other.to_string()
                } else {
                    p.trim().to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn render_sway_config(existing: &str, entries: &[ShortcutEntry]) -> String {
    use std::fmt::Write as _;
    let mut body = String::new();
    for entry in entries {
        if !entry.enabled || is_meta(&entry.combo) {
            continue;
        }
        let Some(cmd) = resolve_command_for_entry(entry) else {
            continue;
        };
        let key = combo_to_sway(&entry.combo);
        if !key.is_empty() {
            let _ = writeln!(body, "bindsym {key} exec {cmd}");
        }
    }
    upsert_delimited_block(
        existing,
        "# BEGIN ARENADE GLOBALKEYS",
        "# END ARENADE GLOBALKEYS",
        &body,
    )
}

fn render_hyprland_conf(existing: &str, entries: &[ShortcutEntry]) -> String {
    use std::fmt::Write as _;
    let mut body = String::new();
    for entry in entries {
        if !entry.enabled || is_meta(&entry.combo) {
            continue;
        }
        let Some(cmd) = resolve_command_for_entry(entry) else {
            continue;
        };
        let parts: Vec<&str> = entry.combo.split('+').map(str::trim).collect();
        if let Some((key, mods)) = parts.split_last() {
            let mod_str = mods
                .iter()
                .map(|m| match m.to_ascii_lowercase().as_str() {
                    "control" | "ctrl" => "CTRL",
                    "alt" => "ALT",
                    "shift" => "SHIFT",
                    "super" | "meta" | "win" => "SUPER",
                    _ => "",
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(body, "bind = {mod_str}, {key}, exec, {cmd}");
        }
    }
    upsert_delimited_block(
        existing,
        "# BEGIN ARENADE GLOBALKEYS",
        "# END ARENADE GLOBALKEYS",
        &body,
    )
}

fn render_niri_kdl(existing: &str, entries: &[ShortcutEntry]) -> String {
    use std::fmt::Write as _;
    let mut body = String::from("binds {\n");
    for entry in entries {
        if !entry.enabled || is_meta(&entry.combo) {
            continue;
        }
        let Some(cmd) = resolve_command_for_entry(entry) else {
            continue;
        };
        let niri_combo = entry
            .combo
            .split('+')
            .map(|p| match p.trim().to_ascii_lowercase().as_str() {
                "control" | "ctrl" => "Ctrl",
                "alt" => "Alt",
                "shift" => "Shift",
                "super" | "meta" | "win" => "Mod",
                _ => p.trim(),
            })
            .collect::<Vec<_>>()
            .join("+");
        let escaped_cmd = cmd.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(
            body,
            "    {niri_combo} {{ spawn \"sh\" \"-c\" \"{escaped_cmd}\"; }}"
        );
    }
    body.push_str("}\n");
    upsert_delimited_block(
        existing,
        "// BEGIN ARENADE GLOBALKEYS",
        "// END ARENADE GLOBALKEYS",
        &body,
    )
}

fn apply_shortcuts_to_compositors(entries: &[ShortcutEntry]) {
    let Some(cfg_dir) = xdg_config_home() else {
        return;
    };
    let _ = std::fs::create_dir_all(&cfg_dir);

    // 1. KWin Wayland: update kglobalshortcutsrc + reconfigure KWin + notify kglobalaccel if active.
    let kglobal_path = cfg_dir.join("kglobalshortcutsrc");
    let existing_kglobal = std::fs::read_to_string(&kglobal_path).unwrap_or_default();
    let updated_kglobal = render_kglobalshortcutsrc(&existing_kglobal, entries);
    let mut kwin_changed = false;
    if updated_kglobal != existing_kglobal {
        kwin_changed = std::fs::write(&kglobal_path, updated_kglobal).is_ok();
    }
    let legacy_meta = "org.kde.kglobalaccel,/component/arenade_menu_desktop,org.kde.kglobalaccel.Component,invokeShortcut,_launch";
    let kwin_path = cfg_dir.join("kwinrc");
    if let Ok(config) = std::fs::read_to_string(&kwin_path) {
        let mut modifier_group = false;
        let mut updated = String::with_capacity(config.len());
        for line in config.split_inclusive('\n') {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                modifier_group = trimmed == "[ModifierOnlyShortcuts]";
            }
            if !modifier_group || trimmed.strip_prefix("Meta=") != Some(legacy_meta) {
                updated.push_str(line);
            }
        }
        if updated != config {
            kwin_changed |= std::fs::write(kwin_path, updated).is_ok();
        }
    }
    if kwin_changed {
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
    }

    // 2. labwc: update <keyboard> block in rc.xml and run labwc --reconfigure.
    let labwc_dir = cfg_dir.join("labwc");
    let rc_path = labwc_dir.join("rc.xml");
    if rc_path.is_file() || executable_exists("labwc") {
        let _ = std::fs::create_dir_all(&labwc_dir);
        let existing_rc = std::fs::read_to_string(&rc_path).unwrap_or_default();
        let updated_rc = render_labwc_keyboard_xml(&existing_rc, entries);
        if updated_rc != existing_rc {
            match std::fs::write(&rc_path, updated_rc) {
                Ok(()) => {
                    let _ = Command::new("labwc")
                        .arg("--reconfigure")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                Err(error) => eprintln!("rx-globalkeys: no se pudo guardar rc.xml: {error}"),
            }
        }
    }

    // 3. Sway: update delimited block in ~/.config/sway/config + swaymsg reload.
    let sway_cfg = cfg_dir.join("sway").join("config");
    if sway_cfg.is_file() || std::env::var_os("SWAYSOCK").is_some() {
        if let Some(parent) = sway_cfg.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let existing = std::fs::read_to_string(&sway_cfg).unwrap_or_default();
        let updated = render_sway_config(&existing, entries);
        if updated != existing {
            let _ = std::fs::write(&sway_cfg, updated);
        }
        let _ = Command::new("swaymsg")
            .arg("reload")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    // 4. Hyprland: update delimited block in ~/.config/hypr/hyprland.conf + hyprctl reload.
    let hypr_cfg = cfg_dir.join("hypr").join("hyprland.conf");
    if hypr_cfg.is_file() || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        if let Some(parent) = hypr_cfg.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let existing = std::fs::read_to_string(&hypr_cfg).unwrap_or_default();
        let updated = render_hyprland_conf(&existing, entries);
        if updated != existing {
            let _ = std::fs::write(&hypr_cfg, updated);
        }
        let _ = Command::new("hyprctl")
            .arg("reload")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    // 5. Niri: update delimited block in ~/.config/niri/config.kdl (live-reloaded by Niri).
    let niri_cfg = cfg_dir.join("niri").join("config.kdl");
    if niri_cfg.is_file() || std::env::var_os("NIRI_SOCKET").is_some() {
        if let Some(parent) = niri_cfg.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let existing = std::fs::read_to_string(&niri_cfg).unwrap_or_default();
        let updated = render_niri_kdl(&existing, entries);
        if updated != existing {
            let _ = std::fs::write(&niri_cfg, updated);
        }
    }

    let cosmic_shortcuts = cfg_dir.join("cosmic/com.system76.CosmicSettings.Shortcuts/v1");
    if (cosmic_shortcuts.is_dir() || executable_exists("cosmic-comp"))
        && entries
            .iter()
            .any(|entry| entry.enabled && entry.exec == DISPLAY_RECOVERY_COMMAND)
        && std::fs::create_dir_all(&cosmic_shortcuts).is_ok()
    {
        let binding = format!(
            r#"{{ (modifiers: [Super, Ctrl, Shift], key: "b"): Spawn("{DISPLAY_RECOVERY_COMMAND}"), }}"#
        );
        let path = cosmic_shortcuts.join("custom");
        match std::fs::read_to_string(&path) {
            Ok(existing) if existing.trim() == "{}" => {
                let _ = std::fs::write(path, binding);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                {
                    let _ = file.write_all(binding.as_bytes());
                }
            }
            _ => {}
        }
    }
}

fn load_entries() -> Vec<ShortcutEntry> {
    let Some(config_dir) = xdg_config_home() else {
        return Vec::new();
    };
    let content = shortcuts_with_menu_default(
        core_ui::config::load_shortcut_config(&config_dir).unwrap_or_default(),
    );
    let entries = with_snap_default(with_task_manager_default(with_display_recovery(
        parse_shortcuts_conf(&core_ui::config::shortcuts_with_hardware_defaults(content)),
    )));
    let enabled_pairs = entries.iter().filter(|e| e.enabled).map(|e| {
        let target = if e.exec.is_empty() {
            e.dbus_path.as_str()
        } else {
            e.exec.as_str()
        };
        (e.combo.as_str(), target)
    });
    for (combo, a, b) in core_ui::commands::find_shortcut_conflicts(enabled_pairs) {
        eprintln!("rx-globalkeys: shortcut conflict for '{combo}': '{a}' vs '{b}'");
    }
    entries
}

const DISPLAY_RECOVERY_COMMAND: &str = "arenade-refresh-display";
const TASK_MANAGER_COMMAND: &str = "rx-tasks";

fn with_snap_default(mut entries: Vec<ShortcutEntry>) -> Vec<ShortcutEntry> {
    let key = qt_key("Meta+Z");
    if !entries.iter().any(|entry| qt_key(&entry.combo) == key) {
        entries.push(ShortcutEntry {
            section: "Meta%2BZ.902".into(),
            combo: "Meta+Z".into(),
            comment: "Distribuir ventana".into(),
            enabled: true,
            exec: "rx-snap".into(),
            dbus_path: String::new(),
        });
    }
    entries
}

fn with_task_manager_default(mut entries: Vec<ShortcutEntry>) -> Vec<ShortcutEntry> {
    const TASK_MANAGER_KEY: i32 = 0x0700_0000;
    if !entries
        .iter()
        .any(|entry| qt_key(&entry.combo) == Some(TASK_MANAGER_KEY))
    {
        entries.push(ShortcutEntry {
            section: "Control%2BShift%2BEscape.901".into(),
            combo: "Control+Shift+Escape".into(),
            comment: "Administrador de tareas".into(),
            enabled: true,
            exec: TASK_MANAGER_COMMAND.into(),
            dbus_path: String::new(),
        });
    }
    entries
}

fn with_display_recovery(mut entries: Vec<ShortcutEntry>) -> Vec<ShortcutEntry> {
    const RECOVERY_KEY: i32 = 0x1600_0042;
    if let Some(entry) = entries
        .iter_mut()
        .find(|entry| qt_key(&entry.combo) == Some(RECOVERY_KEY))
    {
        if entry.exec == r#"sh -c "killall -9 kwin_x11; sleep 0.2; kwin_x11 --replace""# {
            entry.comment = "Recuperar pantalla".into();
            entry.exec = DISPLAY_RECOVERY_COMMAND.into();
        }
    } else {
        entries.push(ShortcutEntry {
            section: "Shift%2BControl%2BMeta%2BB.900".into(),
            combo: "Shift+Control+Meta+B".into(),
            comment: "Recuperar pantalla".into(),
            enabled: true,
            exec: DISPLAY_RECOVERY_COMMAND.into(),
            dbus_path: String::new(),
        });
    }
    entries
}

fn spawn_shortcut_action(entry: &ShortcutEntry) -> Option<Child> {
    let args = resolve_command_for_entry(entry)
        .and_then(|command| core_ui::security::split_command(&command))?;
    Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

enum GlobalKeysEvent {
    Pressed(String),
    Reload,
}

struct GlobalKeysDbus {
    events: mpsc::SyncSender<GlobalKeysEvent>,
}

#[zbus::interface(name = "org.arenade.GlobalKeys")]
impl GlobalKeysDbus {
    async fn reload(
        &self,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        core_ui::security::require_session_user(bus, &header).await?;
        self.events
            .try_send(GlobalKeysEvent::Reload)
            .map_err(|_| zbus::fdo::Error::Failed("No se pudo encolar la recarga".into()))
    }
}

fn qt_key(combo: &str) -> Option<i32> {
    const SPECIAL: i32 = 0x0100_0000;
    if is_meta(combo) {
        return Some(SPECIAL + 0x22);
    }
    let mut parts = combo.split('+').map(str::trim);
    let key = parts.next_back()?;
    let key_lower = key.to_ascii_lowercase();
    let mut code = match key_lower.as_str() {
        "escape" | "esc" => SPECIAL,
        "tab" => SPECIAL + 1,
        "backspace" => SPECIAL + 3,
        "return" | "enter" => SPECIAL + 4,
        "insert" => SPECIAL + 6,
        "delete" => SPECIAL + 7,
        "print" => SPECIAL + 9,
        "home" => SPECIAL + 0x10,
        "end" => SPECIAL + 0x11,
        "left" => SPECIAL + 0x12,
        "up" => SPECIAL + 0x13,
        "right" => SPECIAL + 0x14,
        "down" => SPECIAL + 0x15,
        "page_up" | "pageup" => SPECIAL + 0x16,
        "page_down" | "pagedown" => SPECIAL + 0x17,
        "space" => i32::from(b' '),
        _ if key.chars().count() == 1 => key.chars().next()?.to_uppercase().next()? as i32,
        _ => {
            let number = key_lower.strip_prefix('f')?.parse::<i32>().ok()?;
            if !(1..=35).contains(&number) {
                return None;
            }
            SPECIAL + 0x2f + number
        }
    };
    for modifier in parts {
        code |= match modifier.to_ascii_lowercase().as_str() {
            "shift" => 0x0200_0000,
            "control" | "ctrl" => 0x0400_0000,
            "alt" => 0x0800_0000,
            _ if is_meta(modifier) => 0x1000_0000,
            _ => return None,
        };
    }
    Some(code)
}

const MENU_ACTION: &str = "OpenMenu";

fn register_kwin_menu(proxy: &Proxy<'_>, entries: &[ShortcutEntry]) {
    const SET_PRESENT: u32 = 2;
    const NO_AUTOLOADING: u32 = 4;
    const IS_DEFAULT: u32 = 8;
    let action = [
        "arenade-globalkeys",
        MENU_ACTION,
        "ArenaDE",
        "Menú principal",
    ];
    let legacy = ["arenade-menu.desktop", "_launch", "", ""];
    // Replace the older desktop-file binding so it cannot claim Meta as well.
    let _ = proxy.call::<_, _, ()>("setForeignShortcut", &(&legacy[..], Vec::<i32>::new()));
    let _ = proxy.call::<_, _, ()>("doRegister", &(&action[..],));
    let _ = proxy.call::<_, _, Vec<i32>>(
        "setShortcut",
        &(&action[..], [0x0100_0022_i32].as_slice(), IS_DEFAULT),
    );
    let keys: Vec<i32> = entries
        .iter()
        .filter(|entry| entry.enabled && is_menu(entry))
        .filter_map(|entry| qt_key(&entry.combo))
        .collect();
    let _ = proxy.call::<_, _, Vec<i32>>(
        "setShortcut",
        &(&action[..], keys, SET_PRESENT | NO_AUTOLOADING),
    );
}

fn register_with_kglobalaccel(conn: &Connection, entries: &[ShortcutEntry]) {
    let Ok(proxy) = Proxy::new(
        conn,
        "org.kde.kglobalaccel",
        "/kglobalaccel",
        "org.kde.KGlobalAccel",
    ) else {
        return;
    };
    register_kwin_menu(&proxy, entries);
    for entry in entries {
        if !entry.enabled || is_menu(entry) {
            continue;
        }
        let desc = if entry.comment.is_empty() {
            entry.section.as_str()
        } else {
            entry.comment.as_str()
        };
        let action_id = [
            "arenade-globalkeys",
            entry.section.as_str(),
            "ArenaDE",
            desc,
        ];
        let _ = proxy.call::<_, _, ()>("doRegister", &(action_id.as_slice(),));
        if entry.exec == DISPLAY_RECOVERY_COMMAND || entry.exec == TASK_MANAGER_COMMAND {
            let keys: Vec<i32> = qt_key(&entry.combo).into_iter().collect();
            let _ = proxy.call::<_, _, Vec<i32>>("setShortcut", &(&action_id[..], keys, 2_u32 | 4));
        }
    }
}

pub fn run_on_session_bus(conn: &Connection) {
    let (event_tx, events) = mpsc::sync_channel(64);
    let iface = GlobalKeysDbus {
        events: event_tx.clone(),
    };
    if let Err(err) = conn.object_server().at("/GlobalKeys", iface) {
        eprintln!("rx-globalkeys: no se pudo exportar /GlobalKeys ({err})");
        return;
    }
    if let Err(err) = conn.request_name("org.arenade.GlobalKeys") {
        eprintln!("rx-globalkeys: no se pudo registrar nombre D-Bus ({err})");
    }

    run_loop(conn, event_tx, events);
}

fn run_loop(
    conn: &Connection,
    pressed: mpsc::SyncSender<GlobalKeysEvent>,
    events: mpsc::Receiver<GlobalKeysEvent>,
) {
    let mut entries = load_entries();
    apply_shortcuts_to_compositors(&entries);
    register_with_kglobalaccel(conn, &entries);

    let signal_conn = conn.clone();
    std::thread::spawn(move || {
        let Ok(proxy) = Proxy::new(
            &signal_conn,
            "org.kde.kglobalaccel",
            "/component/arenade_globalkeys",
            "org.kde.kglobalaccel.Component",
        ) else {
            return;
        };
        let Ok(signals) = proxy.receive_signal("globalShortcutPressed") else {
            return;
        };
        for msg in signals {
            if let Ok((_, action, _)) = msg.body().deserialize::<(String, String, i64)>() {
                if pressed.send(GlobalKeysEvent::Pressed(action)).is_err() {
                    break;
                }
            }
        }
    });

    let mut children = Vec::<Child>::new();
    loop {
        children.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        // No timer in idle labwc sessions. Only live KWin action children need reaping.
        let event = if children.is_empty() {
            events
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            events.recv_timeout(Duration::from_millis(250))
        };
        match event {
            Ok(GlobalKeysEvent::Reload) => {
                entries = load_entries();
                apply_shortcuts_to_compositors(&entries);
                register_with_kglobalaccel(conn, &entries);
            }
            Ok(GlobalKeysEvent::Pressed(action)) => {
                let entry = entries.iter().find(|entry| {
                    entry.enabled
                        && if action == MENU_ACTION {
                            is_menu(entry)
                        } else {
                            entry.section == action
                        }
                });
                if let Some(child) = entry.and_then(spawn_shortcut_action) {
                    children.push(child);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn run_daemon() {
    let (event_tx, events) = mpsc::sync_channel(64);
    let iface = GlobalKeysDbus {
        events: event_tx.clone(),
    };
    let conn = match ConnBuilder::session()
        .and_then(|b| b.name("org.arenade.GlobalKeys"))
        .map(|b| b.allow_name_replacements(true).replace_existing_names(true))
        .and_then(|b| b.serve_at("/GlobalKeys", iface))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-globalkeys: no se pudo conectar a D-Bus ({err})");
            std::process::exit(0);
        }
    };

    run_loop(&conn, event_tx, events);
}

pub fn run_main() {
    let args: Vec<String> = core_arena::applet_args().collect();
    if args.iter().any(|a| a == "--self-test") {
        let sample = "[Control%2BAlt%2BT.10]\nComment=Terminal\nEnabled=true\nExec=kitty\n";
        let entries = parse_shortcuts_conf(sample);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].combo, "Control+Alt+T");
        assert_eq!(combo_to_labwc_key(&entries[0].combo), "C-A-t");
        let xml = render_labwc_keyboard_xml("", &entries);
        assert!(xml.contains("key=\"C-A-t\""));
        assert!(xml.contains("command=\"kitty\""));
        let legacy = r#"[Shift%2BControl%2BMeta%2BB.37]
Exec=sh -c "killall -9 kwin_x11; sleep 0.2; kwin_x11 --replace"
"#;
        let legacy = with_display_recovery(parse_shortcuts_conf(legacy));
        assert_eq!(legacy[0].exec, DISPLAY_RECOVERY_COMMAND);
        let defaults = with_display_recovery(Vec::new());
        assert_eq!(defaults[0].exec, DISPLAY_RECOVERY_COMMAND);
        assert_eq!(qt_key(&defaults[0].combo), Some(0x1600_0042));
        println!("rx-globalkeys self-test ok");
        return;
    }

    if args.iter().any(|a| a == "--apply") {
        if let Ok(conn) = Connection::session() {
            if let Ok(proxy) = Proxy::new(
                &conn,
                "org.arenade.GlobalKeys",
                "/GlobalKeys",
                "org.arenade.GlobalKeys",
            ) {
                if proxy.call::<_, _, ()>("Reload", &()).is_ok() {
                    return;
                }
            }
        }
        apply_shortcuts_to_compositors(&load_entries());
        return;
    }

    run_daemon();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_labwc_bindings_do_not_accumulate_indentation_or_trigger_reload() {
        let entries = parse_shortcuts_conf("[XF86AudioMute.1]\nExec=rx-audio --toggle-mute\n");
        let first = render_labwc_keyboard_xml("", &entries);
        assert_eq!(render_labwc_keyboard_xml(&first, &entries), first);
        let inline = "<labwc_config><keyboard><default/></keyboard><theme/></labwc_config>";
        let updated = render_labwc_keyboard_xml(inline, &entries);
        assert_eq!(render_labwc_keyboard_xml(&updated, &entries), updated);
        assert!(updated.contains("<theme/>"));
    }

    #[test]
    fn hardware_defaults_work_without_lxqt_and_preserve_user_choices() {
        let content = core_ui::config::shortcuts_with_hardware_defaults(String::new());
        let defaults = parse_shortcuts_conf(&content);
        assert_eq!(
            core_ui::config::shortcuts_with_hardware_defaults(content.clone()),
            content
        );
        let xml = render_labwc_keyboard_xml("", &defaults);
        for command in [
            "rx-audio --vol-up",
            "rx-audio --vol-down",
            "rx-audio --toggle-mute",
            "rx-power --brightness-up",
            "rx-power --brightness-down",
            "rx-runner",
            "rx-terminal",
        ] {
            assert!(xml.contains(command));
        }
        let raw = "[XF86AudioMute.1]\nEnabled=false\nExec=custom-mute\n[Ctrl%2BAlt%2BT.2]\nExec=custom-terminal\n";
        let saved = parse_shortcuts_conf(raw);
        let entries = parse_shortcuts_conf(&core_ui::config::shortcuts_with_hardware_defaults(
            raw.into(),
        ));
        assert_eq!(&entries[..2], saved.as_slice());
        let xml = render_labwc_keyboard_xml("", &entries);
        assert!(!xml.contains("rx-audio --toggle-mute"));
        assert!(!xml.contains("rx-terminal"));
        assert!(xml.contains("custom-terminal"));
    }

    #[test]
    fn saved_hardware_removals_are_not_recreated() {
        let saved = format!("[General]\n{}\n", core_ui::config::HARDWARE_SHORTCUTS_SAVED);
        assert_eq!(
            core_ui::config::shortcuts_with_hardware_defaults(saved.clone()),
            saved
        );
    }

    #[test]
    fn menu_defaults_to_meta_and_honors_saved_shortcuts() {
        let legacy = "[General]\n[Alt%2BF1.1]\npath=/panel/mainmenu/show_hide\n";
        let entries = parse_shortcuts_conf(&shortcuts_with_menu_default(legacy.into()));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].combo, "Meta");
        assert!(is_menu(&entries[0]));
        assert_eq!(qt_key("Meta"), Some(0x0100_0022));
        let labwc = render_labwc_keyboard_xml("<labwc_config><theme/></labwc_config>", &entries);
        assert!(labwc.contains("<theme/>"));
        assert!(labwc.contains(r#"key="Super_L" onRelease="yes""#));
        assert!(labwc.contains(r#"key="Super_R" onRelease="yes""#));

        let edited = "[Super%2BM.1]\nExec=rx-menu\n";
        let entries = parse_shortcuts_conf(&shortcuts_with_menu_default(edited.into()));
        assert_eq!(entries.len(), 1);
        assert_eq!(qt_key(&entries[0].combo), Some(0x1000_004d));
        assert!(!render_labwc_keyboard_xml("", &entries).contains("onRelease"));

        let removed = format!("[General]\n{}\n", core_ui::config::MENU_SHORTCUT_SAVED);
        assert!(parse_shortcuts_conf(&shortcuts_with_menu_default(removed)).is_empty());
    }

    #[test]
    fn parses_lxqt_globalkeys_and_renders_labwc() {
        let raw = "[General]\nAllowGrabBaseKeypad=true\n\n[Control%2BAlt%2BT.10]\nComment=Terminal\nEnabled=true\nExec=kitty\n\n[Alt%2BF2.5]\nComment=Runner\nEnabled=true\npath=/runner/show_hide_dialog\n";
        let entries = parse_shortcuts_conf(raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].combo, "Control+Alt+T");
        assert_eq!(entries[1].combo, "Alt+F2");
        let xml = render_labwc_keyboard_xml("", &entries);
        assert!(xml.contains("command=\"kitty\""));
        assert!(xml.contains("command=\"rx-runner\""));

        let sway = render_sway_config("", &entries);
        assert!(sway.contains("bindsym Ctrl+Mod1+t exec kitty"));

        let hypr = render_hyprland_conf("", &entries);
        assert!(hypr.contains("bind = CTRL ALT, T, exec, kitty"));

        let niri = render_niri_kdl("", &entries);
        assert!(niri.contains("Ctrl+Alt+T { spawn \"sh\" \"-c\" \"kitty\"; }"));
    }

    #[test]
    fn maps_lxqt_volume_paths_to_rx_audio_commands() {
        let raw = "[XF86AudioRaiseVolume.1]\nComment=Increase sound volume\nEnabled=true\npath=/panel/volume/up\n\n[XF86AudioLowerVolume.2]\nComment=Decrease sound volume\nEnabled=true\npath=/panel/volume/down\n\n[XF86AudioMute.3]\nComment=Mute/unmute sound volume\nEnabled=true\npath=/panel/volume/mute\n";
        let entries = parse_shortcuts_conf(raw);
        assert_eq!(entries.len(), 3);
        let xml = render_labwc_keyboard_xml("", &entries);
        assert!(xml.contains("key=\"XF86AudioRaiseVolume\""));
        assert!(xml.contains("command=\"rx-audio --vol-up\""));
        assert!(xml.contains("key=\"XF86AudioLowerVolume\""));
        assert!(xml.contains("command=\"rx-audio --vol-down\""));
        assert!(xml.contains("key=\"XF86AudioMute\""));
        assert!(xml.contains("command=\"rx-audio --toggle-mute\""));
    }

    #[test]
    fn resolves_unified_cmd_id_and_detects_shortcut_conflicts() {
        let raw = "[Print.1]\nComment=Shot\nEnabled=true\nExec=cmd:shot.area\n\n[Ctrl%2BShift%2BT.2]\nComment=Term A\nEnabled=true\nExec=rx-terminal\n\n[Shift%2BControl%2Bt.3]\nComment=Term B\nEnabled=true\nExec=kitty\n";
        let entries = parse_shortcuts_conf(raw);
        assert_eq!(
            resolve_command_for_entry(&entries[0]).as_deref(),
            Some("rx-shot")
        );
        let conflicts = core_ui::commands::find_shortcut_conflicts(
            entries
                .iter()
                .filter(|e| e.enabled)
                .map(|e| (e.combo.as_str(), e.exec.as_str())),
        );
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].0, "ctrl+shift+t");
    }

    #[test]
    fn snap_defaults_to_meta_z_without_replacing_saved_binding() {
        let defaults = with_snap_default(Vec::new());
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0].exec, "rx-snap");
        assert_eq!(with_snap_default(defaults).len(), 1);
        for enabled in ["true", "false"] {
            let saved = parse_shortcuts_conf(&format!(
                "[Super%2BZ.1]\nEnabled={enabled}\nExec=custom-layouts\n"
            ));
            assert_eq!(with_snap_default(saved.clone()), saved);
        }
    }

    #[test]
    fn task_manager_defaults_to_ctrl_shift_escape() {
        assert_eq!(qt_key("Control+Shift+Escape"), Some(0x0700_0000));
        assert_eq!(qt_key("Ctrl+Shift+Esc"), Some(0x0700_0000));
        let entries = with_task_manager_default(Vec::new());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].exec, TASK_MANAGER_COMMAND);
        let xml = render_labwc_keyboard_xml("", &entries);
        assert!(xml.contains(r#"key="C-S-Escape""#));
        assert!(xml.contains(r#"command="rx-tasks""#));
    }

    #[test]
    fn remaps_legacy_x11_print_tool_to_rx_shot_and_recovers_broken_xml() {
        let entries = parse_shortcuts_conf("[Print.1]\nEnabled=true\nExec=screengrab -f\n");
        let xml = render_labwc_keyboard_xml("<labwc_config><keyboard><broken", &entries);
        assert!(xml.contains("</labwc_config>"));
        assert!(xml.contains("</keyboard>"));
        assert!(xml.contains(r#"key="Print""#));
        assert!(xml.contains(r#"command="rx-shot""#));
        assert!(!xml.contains("screengrab"));
    }

    #[test]
    fn normalizes_special_keysyms_for_labwc_xkb() {
        assert_eq!(combo_to_labwc_key("Super+Space"), "W-space");
        assert_eq!(combo_to_labwc_key("Control+Enter"), "C-Return");
        assert_eq!(combo_to_labwc_key("Alt+Backspace"), "A-BackSpace");
        assert_eq!(combo_to_labwc_key("Control+Alt+Del"), "C-A-Delete");
        assert_eq!(combo_to_labwc_key("Alt+Tab"), "A-Tab");
        assert_eq!(combo_to_labwc_key("Control+PageUp"), "C-Page_Up");
        assert_eq!(combo_to_labwc_key("Control+Page_Down"), "C-Page_Down");
    }
}
