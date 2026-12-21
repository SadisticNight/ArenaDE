#![forbid(unsafe_code)]

//! `rx-session`: lightweight ArenaDE session supervisor with exponential-backoff restarts.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use core_arena::{CycleArena, FixedSlotArena, InlineStr};

const MIN_BACKOFF_MS: u64 = 250;
const MAX_BACKOFF_MS: u64 = 5000;
const STABLE_UPTIME_SECS: u64 = 30;
const SUPERVISE_TICK: Duration = Duration::from_millis(250);
const MAX_AUTOSTART: usize = 8;

#[derive(Debug)]
struct DaemonSlot {
    name: InlineStr<32>,
    bin: InlineStr<128>,
    child: Option<Child>,
    started_at: Option<Instant>,
    restarts: u32,
    backoff_ms: u64,
    next_restart_at: Option<Instant>,
    enabled: bool,
}

impl DaemonSlot {
    fn new(name: &str, bin: &str) -> Self {
        Self {
            name: InlineStr::from_str_truncate(name),
            bin: InlineStr::from_str_truncate(bin),
            child: None,
            started_at: None,
            restarts: 0,
            backoff_ms: MIN_BACKOFF_MS,
            next_restart_at: None,
            enabled: true,
        }
    }
}

fn next_backoff_ms(current: u64) -> u64 {
    current
        .saturating_mul(2)
        .clamp(MIN_BACKOFF_MS, MAX_BACKOFF_MS)
}

fn resolve_sibling_binary(bin: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(bin)
}

// Startup-only work: keep audio assets and playback outside the render loop.
fn play_startup_sound() {
    let _ = std::thread::Builder::new()
        .name("startup-sound".into())
        .spawn(|| {
            let base = std::env::var_os("XDG_DATA_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
                });
            let Some(base) = base else { return };
            let mut random = [0u8; 1];
            if std::fs::File::open("/dev/urandom")
                .and_then(|mut file| file.read_exact(&mut random))
                .is_err()
            {
                return;
            }
            let sound = base
                .join("arenade/sounds/startup")
                .join(format!("Retro_1990s_{}.wav", random[0] % 4 + 1));
            if !sound.is_file() {
                eprintln!("rx-session: startup sound missing: {}", sound.display());
                return;
            }
            // Let the desktop appear and the user audio server settle first.
            std::thread::sleep(Duration::from_secs(1));
            for player in ["pw-play", "paplay", "aplay"] {
                if Command::new(player)
                    .arg(&sound)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
                {
                    return;
                }
            }
            eprintln!("rx-session: could not play startup sound (pw-play/paplay/aplay)");
        });
}

fn connect_compositor_watch() -> Option<UnixStream> {
    let display = std::env::var_os("WAYLAND_DISPLAY")?;
    if display.is_empty() {
        return None;
    }
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sock = PathBuf::from(&runtime_dir).join(&display);
    let stream = UnixStream::connect(sock).ok()?;
    let _ = stream.set_read_timeout(Some(SUPERVISE_TICK));
    Some(stream)
}

fn stop_flag_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
            PathBuf::from(home).join(".cache")
        });
    let _ = std::fs::create_dir_all(&base);
    base.join("arenade-session.stop")
}

fn compositor_socket_open(watch: &mut Option<UnixStream>) -> bool {
    let Some(stream) = watch.as_mut() else {
        std::thread::sleep(SUPERVISE_TICK);
        return true;
    };
    let mut buf = [0u8; 1];
    match stream.read(&mut buf) {
        Ok(0) => false,
        Ok(_) => true,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
            ) =>
        {
            true
        }
        Err(_) => false,
    }
}

fn config_file_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/arenade/config.toml"))
}

fn config_file_mtime() -> Option<SystemTime> {
    let p = config_file_path()?;
    std::fs::metadata(p).ok()?.modified().ok()
}

fn strip_quotes(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn parse_bool_val(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("true") || raw == "1" {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") || raw == "0" {
        Some(false)
    } else {
        None
    }
}

fn xdg_config_home() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
}

#[derive(Clone, Debug, PartialEq)]
struct SessionSettings {
    startup_sound_enabled: bool,
    cursor_theme: InlineStr<64>,
    cursor_size: u32,
    gtk_theme: InlineStr<64>,
    qt_platform_theme: InlineStr<64>,
    browser: InlineStr<64>,
    terminal: InlineStr<64>,
    window_manager: InlineStr<32>,
    window_manager_explicit: bool,
    gtk_csd: bool,
    gtk_overlay_scrolling: bool,
    mouse_left_handed: bool,
    mouse_accel: f32,
    touchpad_tapping: bool,
    touchpad_natural_scroll: bool,
    touchpad_disable_while_typing: bool,
    kb_layout: InlineStr<32>,
    kb_variant: InlineStr<32>,
    locale_lang: InlineStr<32>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            startup_sound_enabled: true,
            cursor_theme: InlineStr::from_str_truncate("capitaine-cursors"),
            cursor_size: 24,
            gtk_theme: InlineStr::from_str_truncate("Arena-Dark"),
            qt_platform_theme: InlineStr::from_str_truncate("qt6ct:qt5ct"),
            browser: InlineStr::from_str_truncate("firefox"),
            terminal: InlineStr::from_str_truncate("rx-terminal"),
            window_manager: InlineStr::from_str_truncate("kwin_wayland"),
            window_manager_explicit: false,
            gtk_csd: true,
            gtk_overlay_scrolling: false,
            mouse_left_handed: false,
            mouse_accel: 0.0,
            touchpad_tapping: true,
            touchpad_natural_scroll: false,
            touchpad_disable_while_typing: true,
            kb_layout: InlineStr::from_str_truncate("us"),
            kb_variant: InlineStr::new(),
            locale_lang: InlineStr::new(),
        }
    }
}

impl SessionSettings {
    fn load_or_migrate() -> Self {
        if let Some(path) = config_file_path() {
            if let Ok(raw) = std::fs::read_to_string(path) {
                return Self::parse_toml(&raw);
            }
        }
        let mut s = Self::default();
        if let Some(home) = std::env::var_os("HOME") {
            let base = PathBuf::from(home).join(".config");
            if let Ok(gtk) = std::fs::read_to_string(base.join("gtk-3.0/settings.ini")) {
                for line in gtk.lines() {
                    let Some((k, v)) = line.trim().split_once('=') else {
                        continue;
                    };
                    let (key, val) = (k.trim(), v.trim());
                    match key {
                        "gtk-theme-name" if !val.is_empty() => {
                            s.gtk_theme = InlineStr::from_str_truncate(val);
                        }
                        "gtk-cursor-theme-name"
                            if s.cursor_theme.as_str() == "capitaine-cursors"
                                && !val.is_empty() =>
                        {
                            s.cursor_theme = InlineStr::from_str_truncate(val);
                        }
                        "gtk-cursor-theme-size" => {
                            if let Ok(sz) = val.parse::<u32>() {
                                s.cursor_size = sz.clamp(12, 96);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        s
    }

    fn parse_toml(content: &str) -> Self {
        let mut s = Self::default();
        for raw_line in content.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = strip_quotes(raw_val);
            match key {
                "startup_sound_enabled" => {
                    if let Some(enabled) = parse_bool_val(val) {
                        s.startup_sound_enabled = enabled;
                    }
                }

                "cursor_theme" if !val.is_empty() => {
                    s.cursor_theme = InlineStr::from_str_truncate(val);
                }
                "cursor_size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        s.cursor_size = sz.clamp(12, 96);
                    }
                }
                "gtk_theme" if !val.is_empty() => {
                    s.gtk_theme = InlineStr::from_str_truncate(val);
                }
                "qt_platform_theme" if !val.is_empty() => {
                    s.qt_platform_theme = InlineStr::from_str_truncate(val);
                }
                "browser" if !val.is_empty() => {
                    s.browser = InlineStr::from_str_truncate(val);
                }
                "terminal" if !val.is_empty() => {
                    s.terminal = InlineStr::from_str_truncate(val);
                }
                "window_manager" if !val.is_empty() => {
                    s.window_manager = InlineStr::from_str_truncate(val);
                    s.window_manager_explicit = true;
                }
                "gtk_csd" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.gtk_csd = b;
                    }
                }
                "gtk_overlay_scrolling" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.gtk_overlay_scrolling = b;
                    }
                }
                "mouse_left_handed" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.mouse_left_handed = b;
                    }
                }
                "mouse_accel" => {
                    if let Ok(a) = val.parse::<f32>() {
                        s.mouse_accel = a.clamp(-1.0, 1.0);
                    }
                }
                "touchpad_tapping" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.touchpad_tapping = b;
                    }
                }
                "touchpad_natural_scroll" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.touchpad_natural_scroll = b;
                    }
                }
                "touchpad_disable_while_typing" => {
                    if let Some(b) = parse_bool_val(val) {
                        s.touchpad_disable_while_typing = b;
                    }
                }
                "kb_layout" => {
                    if !val.is_empty() {
                        s.kb_layout = InlineStr::from_str_truncate(val);
                    }
                }
                "kb_variant" => {
                    s.kb_variant = InlineStr::from_str_truncate(val);
                }
                "locale_lang" => {
                    s.locale_lang = InlineStr::from_str_truncate(val);
                }
                _ => {}
            }
        }
        s
    }

    fn render_shell_exports(&self, existing_wm: Option<&str>) -> String {
        use core::fmt::Write as _;

        let mut out = String::new();
        let pairs = [
            ("XCURSOR_THEME", self.cursor_theme.as_str().to_string()),
            ("XCURSOR_SIZE", self.cursor_size.to_string()),
            ("GTK_THEME", self.gtk_theme.as_str().to_string()),
            (
                "QT_QPA_PLATFORMTHEME",
                self.qt_platform_theme.as_str().to_string(),
            ),
            ("BROWSER", self.browser.as_str().to_string()),
            ("TERM", self.terminal.as_str().to_string()),
            ("TERMINAL", self.terminal.as_str().to_string()),
            ("MOZ_ENABLE_WAYLAND", "1".to_string()),
            ("MOZ_GTK_TITLEBAR_DECORATION", "client".to_string()),
            ("GTK_CSD", if self.gtk_csd { "1" } else { "0" }.to_string()),
            (
                "GTK_OVERLAY_SCROLLING",
                if self.gtk_overlay_scrolling { "1" } else { "0" }.to_string(),
            ),
        ];
        for (k, v) in pairs {
            let escaped = v.replace('\'', "'\\''");
            let _ = writeln!(out, "export {k}='{escaped}'");
        }
        if existing_wm.is_none_or(str::is_empty) && self.window_manager_explicit {
            let escaped = self.window_manager.as_str().replace('\'', "'\\''");
            let _ = writeln!(out, "export ARENADE_WM='{escaped}'");
        }
        out
    }

    fn print_shell_exports(&self) {
        let existing_wm = std::env::var("ARENADE_WM").ok();
        print!("{}", self.render_shell_exports(existing_wm.as_deref()));
    }

    fn apply_environment(&self) {
        let size_str = self.cursor_size.to_string();
        let csd = if self.gtk_csd { "1" } else { "0" };
        let overlay = if self.gtk_overlay_scrolling { "1" } else { "0" };
        std::env::set_var("XCURSOR_THEME", self.cursor_theme.as_str());
        std::env::set_var("XCURSOR_SIZE", &size_str);
        std::env::set_var("GTK_THEME", self.gtk_theme.as_str());
        std::env::set_var("QT_QPA_PLATFORMTHEME", self.qt_platform_theme.as_str());
        std::env::set_var("BROWSER", self.browser.as_str());
        std::env::set_var("TERM", self.terminal.as_str());
        std::env::set_var("TERMINAL", self.terminal.as_str());
        std::env::set_var("GTK_CSD", csd);
        std::env::set_var("GTK_OVERLAY_SCROLLING", overlay);
        // Browser CSD is independent of the GTK CSD preference for other apps.
        std::env::set_var("MOZ_ENABLE_WAYLAND", "1");
        std::env::set_var("MOZ_GTK_TITLEBAR_DECORATION", "client");
        std::env::set_var("XKB_DEFAULT_LAYOUT", self.kb_layout.as_str());
        if !self.kb_variant.is_empty() {
            std::env::set_var("XKB_DEFAULT_VARIANT", self.kb_variant.as_str());
        }
        if !self.locale_lang.is_empty() {
            std::env::set_var("LANG", self.locale_lang.as_str());
        }

        let vars = [
            "WAYLAND_DISPLAY",
            "XDG_CURRENT_DESKTOP",
            "XDG_SESSION_TYPE",
            "XCURSOR_THEME",
            "XCURSOR_SIZE",
            "GTK_THEME",
            "QT_QPA_PLATFORMTHEME",
            "BROWSER",
            "TERM",
            "GTK_CSD",
            "GTK_OVERLAY_SCROLLING",
            "MOZ_ENABLE_WAYLAND",
            "MOZ_GTK_TITLEBAR_DECORATION",
        ];
        let _ = Command::new("dbus-update-activation-environment")
            .args(vars)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new("systemctl")
            .arg("--user")
            .arg("import-environment")
            .args(vars)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    fn apply_compositor_input(&self) {
        let Some(cfg_dir) = xdg_config_home() else {
            return;
        };
        let _ = std::fs::create_dir_all(&cfg_dir);

        // KWin Wayland: update kcminputrc and trigger KWin reconfigure if active.
        let kcminput_path = cfg_dir.join("kcminputrc");
        let existing_kcm = std::fs::read_to_string(&kcminput_path).unwrap_or_default();
        let updated_kcm = render_kcminputrc(&existing_kcm, self);
        if updated_kcm != existing_kcm {
            let _ = std::fs::write(&kcminput_path, updated_kcm);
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

        // labwc: update <libinput> block in rc.xml and run labwc --reconfigure if active.
        let labwc_dir = cfg_dir.join("labwc");
        let rc_path = labwc_dir.join("rc.xml");
        if rc_path.is_file() || executable_exists("labwc") {
            let _ = std::fs::create_dir_all(&labwc_dir);
            let existing_rc = std::fs::read_to_string(&rc_path).unwrap_or_default();
            let updated_rc = render_labwc_libinput_xml(&existing_rc, self);
            if updated_rc != existing_rc {
                let _ = std::fs::write(&rc_path, updated_rc);
            }
            let _ = Command::new("labwc")
                .arg("--reconfigure")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn render_kcminputrc(existing: &str, s: &SessionSettings) -> String {
    let mut out = String::new();
    let mut in_mouse = false;
    let mut saw_mouse = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_mouse {
                write_kcm_mouse_keys(&mut out, s);
            }
            in_mouse = trimmed == "[Mouse]";
            if in_mouse {
                saw_mouse = true;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_mouse {
            let key = trimmed.split_once('=').map(|(k, _)| k.trim()).unwrap_or("");
            if matches!(
                key,
                "XLbInptLeftHanded"
                    | "XLbInptPointerAcceleration"
                    | "XLbInptNaturalScroll"
                    | "XLbInptTapToClick"
                    | "XLbInptDisableWhileTyping"
            ) {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_mouse {
        write_kcm_mouse_keys(&mut out, s);
    } else if !saw_mouse {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[Mouse]\n");
        write_kcm_mouse_keys(&mut out, s);
    }
    out
}

fn write_kcm_mouse_keys(out: &mut String, s: &SessionSettings) {
    use std::fmt::Write as _;
    let _ = writeln!(out, "XLbInptLeftHanded={}", s.mouse_left_handed);
    let _ = writeln!(out, "XLbInptPointerAcceleration={:.2}", s.mouse_accel);
    let _ = writeln!(out, "XLbInptTapToClick={}", s.touchpad_tapping);
    let _ = writeln!(out, "XLbInptNaturalScroll={}", s.touchpad_natural_scroll);
    let _ = writeln!(
        out,
        "XLbInptDisableWhileTyping={}",
        s.touchpad_disable_while_typing
    );
}

fn render_labwc_libinput_xml(existing: &str, s: &SessionSettings) -> String {
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    let libinput_block = format!(
        "  <libinput>\n    <device category=\"default\">\n      <leftHanded>{}</leftHanded>\n      <pointerSpeed>{:.2}</pointerSpeed>\n      <tap>{}</tap>\n      <naturalScroll>{}</naturalScroll>\n      <disableWhileTyping>{}</disableWhileTyping>\n    </device>\n  </libinput>\n",
        yes_no(s.mouse_left_handed),
        s.mouse_accel,
        yes_no(s.touchpad_tapping),
        yes_no(s.touchpad_natural_scroll),
        yes_no(s.touchpad_disable_while_typing),
    );
    let desktops_block =
        "  <desktops>\n    <number>4</number>\n    <popupTime>600</popupTime>\n  </desktops>\n";

    let mut xml = if existing.trim().is_empty() {
        format!(
            "<?xml version=\"1.0\"?>\n<labwc_config>\n{desktops_block}{libinput_block}</labwc_config>\n"
        )
    } else if let (Some(start), Some(end_rel)) =
        (existing.find("<libinput>"), existing.find("</libinput>"))
    {
        let end = end_rel + "</libinput>".len();
        let mut out = String::with_capacity(existing.len() + libinput_block.len());
        out.push_str(&existing[..start]);
        out.push_str(libinput_block.trim_end_matches('\n'));
        out.push_str(&existing[end..]);
        out
    } else if let Some(close_idx) = existing
        .rfind("</labwc_config>")
        .or_else(|| existing.rfind("</openbox_config>"))
    {
        let mut out = String::with_capacity(existing.len() + libinput_block.len());
        out.push_str(&existing[..close_idx]);
        out.push_str(&libinput_block);
        out.push_str(&existing[close_idx..]);
        out
    } else {
        existing.to_string()
    };

    if !xml.contains("<desktops") {
        if let Some(close_idx) = xml
            .rfind("</labwc_config>")
            .or_else(|| xml.rfind("</openbox_config>"))
        {
            xml.insert_str(close_idx, desktops_block);
        }
    }
    xml
}

fn parse_autostart_commands(content: &str) -> ([InlineStr<128>; MAX_AUTOSTART], usize) {
    let mut cmds = [InlineStr::new(); MAX_AUTOSTART];
    let mut len = 0usize;
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = strip_quotes(raw_val);
        match key {
            "autostart" | "autostart_apps" => {
                len = 0;
                for slot in &mut cmds {
                    slot.clear();
                }
                let trimmed = val.trim();
                let inner =
                    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
                        &trimmed[1..trimmed.len() - 1]
                    } else {
                        trimmed
                    };
                for part in inner.split([',', ';']) {
                    let item = strip_quotes(part).trim();
                    if !item.is_empty() && len < MAX_AUTOSTART {
                        let cand = InlineStr::from_str_truncate(item);
                        if !cmds[..len].contains(&cand) {
                            cmds[len] = cand;
                            len += 1;
                        }
                    }
                }
            }
            "autostart_item" => {
                let item = val.trim();
                if !item.is_empty() && len < MAX_AUTOSTART {
                    let cand = InlineStr::from_str_truncate(item);
                    if !cmds[..len].contains(&cand) {
                        cmds[len] = cand;
                        len += 1;
                    }
                }
            }
            _ => {}
        }
    }
    (cmds, len)
}

fn current_desktops() -> Vec<String> {
    let raw = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "ArenaDE".into());
    let list: Vec<String> = raw
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if list.is_empty() {
        vec!["ArenaDE".to_string()]
    } else {
        list
    }
}

fn xdg_autostart_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(cfg_home) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(cfg_home).join("autostart"));
    } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(home).join(".config/autostart"));
    }
    let cfg_dirs = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "/etc/xdg".to_string());
    for base in cfg_dirs.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push(Path::new(base).join("autostart"));
    }
    dirs
}

fn executable_exists(try_exec: &str) -> bool {
    let cmd = try_exec.trim();
    if cmd.is_empty() {
        return false;
    }
    let path = Path::new(cmd);
    if path.is_absolute() || cmd.contains('/') {
        return path.is_file();
    }
    let Some(path_env) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_env).any(|dir| dir.join(cmd).is_file())
}

fn parse_xdg_desktop_entry(
    content: &str,
    desktops: &[String],
    path: Option<&Path>,
) -> Option<Vec<String>> {
    let mut in_desktop_entry = false;
    let mut name = "";
    let mut icon = "";
    let mut entry_type: Option<&str> = None;
    let mut hidden = false;
    let mut terminal = false;
    let mut only_show_in: Option<&str> = None;
    let mut not_show_in: Option<&str> = None;
    let mut try_exec: Option<&str> = None;
    let mut exec: Option<&str> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line == "[Desktop Entry]" {
                in_desktop_entry = true;
                continue;
            }
            if in_desktop_entry {
                break;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Type" => entry_type = Some(val),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            "OnlyShowIn" => only_show_in = Some(val),
            "NotShowIn" => not_show_in = Some(val),
            "TryExec" => try_exec = Some(val),
            "Exec" => exec = Some(val),
            "Name" => name = val,
            "Icon" => icon = val,
            _ => {}
        }
    }

    if hidden || terminal {
        return None;
    }
    if let Some(t) = entry_type {
        if t != "Application" {
            return None;
        }
    }
    if let Some(only) = only_show_in {
        let allowed: Vec<&str> = only
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !allowed.is_empty() && !desktops.iter().any(|d| allowed.contains(&d.as_str())) {
            return None;
        }
    }
    if let Some(not_in) = not_show_in {
        let denied: Vec<&str> = not_in
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if desktops.iter().any(|d| denied.contains(&d.as_str())) {
            return None;
        }
    }
    if let Some(te) = try_exec {
        if !executable_exists(te) {
            return None;
        }
    }
    core_ui::applications::desktop_exec(exec?, name, icon, path)
}

fn collect_xdg_autostart_commands(
    dirs: &[PathBuf],
    desktops: &[String],
) -> Vec<(String, Vec<String>)> {
    // Earlier dirs (e.g. ~/.config/autostart) take precedence over later dirs (/etc/xdg/autostart).
    let mut by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                by_name.entry(name.to_string()).or_insert(path);
            }
        }
    }
    let mut result = Vec::new();
    for (name, path) in by_name {
        let Ok(raw) = core_ui::security::read_text(&path, core_ui::security::DESKTOP_LIMIT) else {
            continue;
        };
        if let Some(cmd) = parse_xdg_desktop_entry(&raw, desktops, Some(&path)) {
            result.push((name, cmd));
        }
    }
    result
}

fn has_bluetooth_adapter() -> bool {
    std::fs::read_dir("/sys/class/bluetooth")
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

// Match the executable as well as the desktop filename: distributions and users
// can rename launchers, and explicit ArenaDE autostart bypasses XDG filtering.
fn is_foreign_network_applet(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let basename = |value: &str| {
        Path::new(value)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_owned()
    };
    let mut command = first;
    if basename(first) == "env" {
        let Some(actual) = args
            .iter()
            .skip(1)
            .find(|arg| arg.as_str() != "--" && arg.as_str() != "-i" && !arg.contains('='))
        else {
            return false;
        };
        command = actual;
    }
    matches!(
        basename(command).as_str(),
        "nm-applet" | "nm-tray" | "connman-gtk" | "connman-ui" | "cmst"
    )
}

fn should_skip_xdg_autostart(
    file_name: &str,
    rx_daemon_enabled: bool,
    rx_notify_enabled: bool,
    rx_clip_enabled: bool,
    no_at_bridge: bool,
    has_bluetooth: bool,
) -> bool {
    // X11-only or foreign-desktop shell components incompatible with ArenaDE Wayland
    if matches!(
        file_name,
        "picom.desktop"
            | "xautoresize.desktop"
            | "xiccd.desktop"
            | "pulseaudio.desktop"
            | "org.kde.plasmashell.desktop"
            | "org.kde.plasma-fallback-session-restore.desktop"
    ) {
        return true;
    }
    if no_at_bridge && file_name == "at-spi-dbus-bus.desktop" {
        return true;
    }
    if !has_bluetooth && file_name == "blueman.desktop" {
        return true;
    }
    if rx_daemon_enabled
        && matches!(
            file_name,
            "nm-applet.desktop"
                | "pasystray.desktop"
                | "mate-volume-control-status-icon.desktop"
                | "polkit-gnome-authentication-agent-1.desktop"
                | "polkit-kde-authentication-agent-1.desktop"
                | "polkit-mate-authentication-agent-1.desktop"
                | "lxqt-policykit-agent.desktop"
                | "xfce4-power-manager.desktop"
                | "mate-power-manager.desktop"
                | "lxqt-powermanagement.desktop"
                | "powerdevil.desktop"
        )
    {
        return true;
    }
    if rx_notify_enabled
        && matches!(
            file_name,
            "xfce4-notifyd.desktop" | "lxqt-notifications.desktop"
        )
    {
        return true;
    }
    if rx_clip_enabled
        && matches!(
            file_name,
            "xfce4-clipman-plugin-autostart.desktop" | "lxqt-qlipper-autostart.desktop"
        )
    {
        return true;
    }
    false
}

struct SessionSupervisor {
    daemons: FixedSlotArena<DaemonSlot, 12>,
    launched_autostart: [InlineStr<128>; MAX_AUTOSTART],
    launched_autostart_len: usize,
    autostart_children: Vec<Child>,
    last_cfg_mtime: Option<SystemTime>,
    last_cfg_check: Instant,
    exited_by_stop_flag: bool,
}

impl SessionSupervisor {
    fn with_default_daemons() -> Self {
        let mut daemons = FixedSlotArena::new();
        for bin in ["rx-bg", "rx-daemon", "rx-notify", "rx-panel", "rx-clip"] {
            let resolved = resolve_sibling_binary(bin);
            let _ = daemons.insert(DaemonSlot::new(bin, &resolved.to_string_lossy()));
        }
        Self {
            daemons,
            launched_autostart: [InlineStr::new(); MAX_AUTOSTART],
            launched_autostart_len: 0,
            autostart_children: Vec::new(),
            last_cfg_mtime: None,
            last_cfg_check: Instant::now(),
            exited_by_stop_flag: false,
        }
    }

    fn exited_by_stop_flag(&self) -> bool {
        self.exited_by_stop_flag
    }

    fn sync_autostart_from_disk(&mut self) {
        let mtime = config_file_mtime();
        if self.last_cfg_mtime == mtime && self.launched_autostart_len > 0 {
            return;
        }
        self.last_cfg_mtime = mtime;
        let Some(path) = config_file_path() else {
            return;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let settings = SessionSettings::parse_toml(&raw);
        settings.apply_environment();
        settings.apply_compositor_input();
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == "session_modules" {
                    let mods = strip_quotes(v);
                    for (_, slot) in self.daemons.iter_mut() {
                        slot.enabled = mods.split(',').map(str::trim).any(|m| {
                            if slot.name.as_str() == "rx-daemon" {
                                matches!(
                                    m,
                                    "rx-daemon"
                                        | "rx-power"
                                        | "rx-net"
                                        | "rx-audio"
                                        | "rx-mount"
                                        | "rx-polkit"
                                        | "rx-globalkeys"
                                )
                            } else {
                                m == slot.name.as_str()
                            }
                        });
                    }
                    break;
                }
            }
        }
        let (cmds, len) = parse_autostart_commands(&raw);
        for cmd in &cmds[..len] {
            if self.launched_autostart[..self.launched_autostart_len].contains(cmd) {
                continue;
            }
            if self.launched_autostart_len < MAX_AUTOSTART {
                self.launched_autostart[self.launched_autostart_len] = *cmd;
                self.launched_autostart_len += 1;
            }
            let Some(args) = core_ui::security::split_command(cmd.as_str()) else {
                continue;
            };
            if self
                .daemons
                .iter()
                .any(|(_, slot)| slot.name.as_str() == "rx-daemon" && slot.enabled)
                && is_foreign_network_applet(&args)
            {
                eprintln!("rx-session: skipping redundant network applet from ArenaDE autostart");
                continue;
            }
            let sibling = resolve_sibling_binary(&args[0]);
            let executable = if sibling.is_file() {
                sibling
            } else {
                PathBuf::from(&args[0])
            };
            if let Ok(child) = Command::new(executable)
                .args(&args[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                self.autostart_children.push(child);
            }
        }
    }

    fn launch_xdg_autostart(&mut self) {
        let dirs = xdg_autostart_dirs();
        let desktops = current_desktops();
        let slot_enabled = |target: &str| {
            self.daemons
                .iter()
                .any(|(_, slot)| slot.name.as_str() == target && slot.enabled)
        };
        let rx_daemon_enabled = slot_enabled("rx-daemon");
        let rx_notify_enabled = slot_enabled("rx-notify");
        let rx_clip_enabled = slot_enabled("rx-clip");
        let no_at_bridge = std::env::var("NO_AT_BRIDGE").as_deref() == Ok("1");
        let has_bluetooth = has_bluetooth_adapter();

        for (name, cmd) in collect_xdg_autostart_commands(&dirs, &desktops) {
            if (rx_daemon_enabled && is_foreign_network_applet(&cmd))
                || should_skip_xdg_autostart(
                    &name,
                    rx_daemon_enabled,
                    rx_notify_enabled,
                    rx_clip_enabled,
                    no_at_bridge,
                    has_bluetooth,
                )
            {
                eprintln!("rx-session: skipping redundant XDG autostart {name}");
                continue;
            }
            eprintln!("rx-session: XDG autostart {name} -> {cmd:?}");
            if let Ok(child) = Command::new(&cmd[0])
                .args(&cmd[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                self.autostart_children.push(child);
            }
        }
    }

    fn spawn_slot(slot: &mut DaemonSlot, now: Instant) -> Result<(), std::io::Error> {
        let mut cmd = Command::new(slot.bin.as_str());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        // Launchers are session components too: allocator overrides here would
        // propagate to browsers, terminals and their children. Keep user defaults.
        let child = cmd.spawn()?;
        slot.child = Some(child);
        slot.started_at = Some(now);
        slot.next_restart_at = None;
        Ok(())
    }

    fn record_exit(slot: &mut DaemonSlot, now: Instant) {
        let stable = slot
            .started_at
            .map(|t| now.saturating_duration_since(t) >= Duration::from_secs(STABLE_UPTIME_SECS))
            .unwrap_or(false);
        if stable {
            slot.backoff_ms = MIN_BACKOFF_MS;
        }
        slot.next_restart_at = Some(now + Duration::from_millis(slot.backoff_ms));
        slot.backoff_ms = next_backoff_ms(slot.backoff_ms);
        slot.restarts = slot.restarts.saturating_add(1);
        slot.started_at = None;
    }

    fn step(&mut self, now: Instant, arena: &mut CycleArena) -> bool {
        self.autostart_children
            .retain_mut(|ch| matches!(ch.try_wait(), Ok(None)));
        let stop_flag = stop_flag_path();
        if stop_flag.exists() {
            let _ = std::fs::remove_file(stop_flag);
            self.exited_by_stop_flag = true;
            return false;
        }
        if now.saturating_duration_since(self.last_cfg_check) >= Duration::from_secs(1) {
            self.last_cfg_check = now;
            if config_file_mtime() != self.last_cfg_mtime {
                self.sync_autostart_from_disk();
            }
        }
        let mut keep_session = true;
        arena.scope(|bump| {
            for (_, slot) in self.daemons.iter_mut() {
                if !slot.enabled {
                    continue;
                }
                if let Some(child) = slot.child.as_mut() {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            slot.child = None;
                            if status.success() {
                                if matches!(slot.name.as_str(), "rx-panel" | "rx-bg") {
                                    keep_session = false;
                                } else {
                                    let msg = CycleArena::alloc_fmt(
                                        bump,
                                        format_args!(
                                            "rx-session: {} exited cleanly (0), skipping restart",
                                            slot.name.as_str(),
                                        ),
                                    );
                                    eprintln!("{msg}");
                                }
                                slot.enabled = false;
                            } else {
                                let msg = CycleArena::alloc_fmt(
                                    bump,
                                    format_args!(
                                        "rx-session: {} exited ({}), restarting in {}ms",
                                        slot.name.as_str(),
                                        status,
                                        slot.backoff_ms
                                    ),
                                );
                                eprintln!("{msg}");
                                Self::record_exit(slot, now);
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            eprintln!("rx-session: wait error for {}: {err}", slot.name.as_str());
                            slot.child = None;
                            Self::record_exit(slot, now);
                        }
                    }
                } else {
                    let due = slot.next_restart_at.map(|t| now >= t).unwrap_or(true);
                    if due {
                        if let Err(err) = Self::spawn_slot(slot, now) {
                            let msg = CycleArena::alloc_fmt(
                                bump,
                                format_args!(
                                    "rx-session: failed to spawn {}: {err} (retry in {}ms)",
                                    slot.bin.as_str(),
                                    slot.backoff_ms
                                ),
                            );
                            eprintln!("{msg}");
                            Self::record_exit(slot, now);
                        }
                    }
                }
            }
        });
        keep_session
    }

    fn terminate_all(&mut self) {
        for (_, slot) in self.daemons.iter_mut() {
            if let Some(child) = slot.child.as_mut() {
                if let Ok(None) = child.try_wait() {
                    let _ = child.kill();
                }
            }
        }
        for (_, slot) in self.daemons.iter_mut() {
            if let Some(mut child) = slot.child.take() {
                let _ = child.wait();
            }
        }
    }
}

impl Drop for SessionSupervisor {
    fn drop(&mut self) {
        self.terminate_all();
    }
}

fn run_self_test() {
    let sup = SessionSupervisor::with_default_daemons();
    assert_eq!(sup.daemons.len(), 5);
    assert_eq!(next_backoff_ms(250), 500);
    assert_eq!(next_backoff_ms(4000), 5000);
    assert_eq!(next_backoff_ms(5000), 5000);
    let (cmds, len) = parse_autostart_commands("autostart = \"kitty;rx-runner\"");
    assert_eq!(len, 2);
    assert_eq!(cmds[0].as_str(), "kitty");
    println!("rx-session self-test ok");
}

pub fn run_main() {
    let mut dry_run = false;
    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--print-env" => {
                SessionSettings::load_or_migrate().print_shell_exports();
                return;
            }
            "--dry-run" => dry_run = true,
            _ => {}
        }
    }

    let mut sup = SessionSupervisor::with_default_daemons();
    if dry_run {
        for (_, slot) in sup.daemons.iter() {
            println!(
                "would supervise: {} -> {}",
                slot.name.as_str(),
                slot.bin.as_str()
            );
        }
        return;
    }

    let _ = std::fs::remove_file(stop_flag_path());
    let initial_settings = SessionSettings::load_or_migrate();
    initial_settings.apply_environment();
    if std::env::var_os("ARENADE_SMOKE_LOG").is_none() {
        let rx_cfg = resolve_sibling_binary("rx-config");
        let result = Command::new(rx_cfg)
            .arg("--sync-theme")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status();
        if !result.is_ok_and(|status| status.success()) {
            eprintln!(
                "ArenaDE: no se pudo sincronizar la apariencia y los marcos de los navegadores"
            );
        }
    }
    initial_settings.apply_compositor_input();
    sup.sync_autostart_from_disk();
    sup.launch_xdg_autostart();
    if initial_settings.startup_sound_enabled && std::env::var_os("ARENADE_SMOKE_LOG").is_none() {
        play_startup_sound();
    }
    let mut arena = CycleArena::new();
    let mut watch = connect_compositor_watch();
    while sup.step(Instant::now(), &mut arena) {
        if !compositor_socket_open(&mut watch) {
            break;
        }
    }
    let explicit_logout = sup.exited_by_stop_flag();
    sup.terminate_all();
    if explicit_logout && std::env::var_os("LABWC_PID").is_some_and(|v| !v.is_empty()) {
        let _ = Command::new("labwc")
            .arg("--exit")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn browser_csd_exports_do_not_depend_on_gtk_csd() {
        for gtk_csd in [true, false] {
            let settings = SessionSettings {
                gtk_csd,
                ..SessionSettings::default()
            };
            let exports = settings.render_shell_exports(None);
            assert!(exports.contains("export MOZ_ENABLE_WAYLAND='1'"));
            assert!(exports.contains("export MOZ_GTK_TITLEBAR_DECORATION='client'"));
            assert!(exports.contains(if gtk_csd {
                "export GTK_CSD='1'"
            } else {
                "export GTK_CSD='0'"
            }));
        }
    }

    #[test]
    fn startup_sound_setting_defaults_on_and_can_be_disabled() {
        assert!(super::SessionSettings::parse_toml("[session]\n").startup_sound_enabled);
        assert!(
            !super::SessionSettings::parse_toml("[session]\nstartup_sound_enabled = false\n")
                .startup_sound_enabled
        );
        assert!(
            super::SessionSettings::parse_toml("startup_sound_enabled = true")
                .startup_sound_enabled
        );
        assert!(
            super::SessionSettings::parse_toml("startup_sound_enabled = invalid")
                .startup_sound_enabled
        );
    }

    use super::*;

    #[test]
    fn exponential_backoff_caps_at_max_and_resets_after_stable_uptime() {
        let mut slot = DaemonSlot::new("rx-panel", "/bin/true");
        let t0 = Instant::now();

        SessionSupervisor::record_exit(&mut slot, t0);
        assert_eq!(slot.restarts, 1);
        assert_eq!(slot.backoff_ms, 500);
        assert_eq!(
            slot.next_restart_at.unwrap(),
            t0 + Duration::from_millis(250)
        );

        SessionSupervisor::record_exit(&mut slot, t0 + Duration::from_secs(1));
        assert_eq!(slot.backoff_ms, 1000);

        // Simulate stable 40-second run before a crash -> resets backoff before scheduling.
        slot.started_at = Some(t0);
        SessionSupervisor::record_exit(&mut slot, t0 + Duration::from_secs(40));
        assert_eq!(slot.backoff_ms, 500);
        assert_eq!(
            slot.next_restart_at.unwrap(),
            t0 + Duration::from_secs(40) + Duration::from_millis(250)
        );
    }

    #[test]
    fn default_daemons_register_all_session_services() {
        let sup = SessionSupervisor::with_default_daemons();
        let names: Vec<&str> = sup.daemons.iter().map(|(_, s)| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["rx-bg", "rx-daemon", "rx-notify", "rx-panel", "rx-clip"]
        );
    }

    #[test]
    fn clean_exit_zero_disables_restart_loop() {
        let mut daemons = FixedSlotArena::new();
        let id = daemons
            .insert(DaemonSlot::new("rx-polkit", "/bin/true"))
            .unwrap();
        let mut sup = SessionSupervisor {
            daemons,
            launched_autostart: [InlineStr::new(); MAX_AUTOSTART],
            launched_autostart_len: 0,
            autostart_children: Vec::new(),
            last_cfg_mtime: None,
            last_cfg_check: Instant::now(),
            exited_by_stop_flag: false,
        };
        let mut arena = CycleArena::new();
        let t0 = Instant::now();

        assert!(sup.step(t0, &mut arena));
        std::thread::sleep(Duration::from_millis(50));
        assert!(sup.step(t0 + Duration::from_millis(50), &mut arena));

        let slot = sup.daemons.get(id).unwrap();
        assert!(!slot.enabled);
        assert_eq!(slot.restarts, 0);
        assert!(slot.child.is_none());
    }

    #[test]
    fn clean_panel_exit_signals_session_shutdown() {
        let mut daemons = FixedSlotArena::new();
        let _id = daemons
            .insert(DaemonSlot::new("rx-panel", "/bin/true"))
            .unwrap();
        let mut sup = SessionSupervisor {
            daemons,
            launched_autostart: [InlineStr::new(); MAX_AUTOSTART],
            launched_autostart_len: 0,
            autostart_children: Vec::new(),
            last_cfg_mtime: None,
            last_cfg_check: Instant::now(),
            exited_by_stop_flag: false,
        };
        let mut arena = CycleArena::new();
        let t0 = Instant::now();

        assert!(sup.step(t0, &mut arena));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!sup.step(t0 + Duration::from_millis(50), &mut arena));
    }

    #[test]
    fn compositor_watch_detects_peer_disconnect_immediately() {
        let (client, server) = UnixStream::pair().unwrap();
        let _ = client.set_read_timeout(Some(Duration::from_millis(10)));
        let mut watch = Some(client);
        assert!(compositor_socket_open(&mut watch));
        drop(server);
        assert!(!compositor_socket_open(&mut watch));
    }

    #[test]
    fn xdg_autostart_respects_hidden_only_show_in_not_show_in_and_user_override() {
        let desktops = vec!["ArenaDE".to_string()];
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nExec=nm-applet %U\n",
                &desktops,
                None
            ),
            Some(vec!["nm-applet".to_string()])
        );
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nHidden=true\nExec=nm-applet\n",
                &desktops,
                None
            ),
            None
        );
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nOnlyShowIn=GNOME;KDE;\nExec=foo\n",
                &desktops,
                None
            ),
            None
        );
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nOnlyShowIn=LXQt;ArenaDE;\nExec=foo %%bar\n",
                &desktops,
                None
            ),
            Some(vec!["foo".to_string(), "%bar".to_string()])
        );
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nNotShowIn=ArenaDE;\nExec=foo\n",
                &desktops,
                None
            ),
            None
        );
        assert_eq!(
            parse_xdg_desktop_entry(
                "[Desktop Entry]\nType=Application\nTryExec=/nonexistent/bin/xyz\nExec=foo\n",
                &desktops,
                None
            ),
            None
        );

        let base = std::env::temp_dir().join(format!("arenade-xdg-test-{}", std::process::id()));
        let user_dir = base.join("user/autostart");
        let sys_dir = base.join("sys/autostart");
        let _ = std::fs::create_dir_all(&user_dir);
        let _ = std::fs::create_dir_all(&sys_dir);
        std::fs::write(
            sys_dir.join("override.desktop"),
            "[Desktop Entry]\nType=Application\nExec=sys-app\n",
        )
        .unwrap();
        std::fs::write(
            user_dir.join("override.desktop"),
            "[Desktop Entry]\nType=Application\nHidden=true\nExec=sys-app\n",
        )
        .unwrap();
        std::fs::write(
            sys_dir.join("keep.desktop"),
            "[Desktop Entry]\nType=Application\nExec=keep-app %f\n",
        )
        .unwrap();

        let collected = collect_xdg_autostart_commands(&[user_dir, sys_dir], &desktops);
        assert_eq!(
            collected,
            vec![("keep.desktop".to_string(), vec!["keep-app".to_string()])]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn session_settings_and_compositor_input_generators_work() {
        let toml = "\
[session]
cursor_theme = \"Oxygen_Black\"
cursor_size = 32
gtk_theme = \"Breeze-Dark\"
qt_platform_theme = \"qt6ct\"
browser = \"firefox\"
gtk_csd = false
gtk_overlay_scrolling = true
[input]
mouse_left_handed = true
mouse_accel = 0.35
touchpad_tapping = false
touchpad_natural_scroll = true
touchpad_disable_while_typing = true
";
        let s = SessionSettings::parse_toml(toml);
        assert_eq!(s.cursor_theme.as_str(), "Oxygen_Black");
        assert_eq!(s.cursor_size, 32);
        assert_eq!(s.gtk_theme.as_str(), "Breeze-Dark");
        assert_eq!(s.qt_platform_theme.as_str(), "qt6ct");
        assert!(s.gtk_overlay_scrolling);
        assert!(s.mouse_left_handed);
        assert!(!s.touchpad_tapping);
        assert!(s.touchpad_natural_scroll);

        let kcm = render_kcminputrc("[Keyboard]\nRepeatRate=25\n", &s);
        assert!(kcm.contains("[Mouse]"));
        assert!(kcm.contains("XLbInptLeftHanded=true"));
        assert!(kcm.contains("XLbInptPointerAcceleration=0.35"));
        assert!(kcm.contains("XLbInptTapToClick=false"));
        assert!(kcm.contains("XLbInptNaturalScroll=true"));

        let xml = render_labwc_libinput_xml("", &s);
        assert!(xml.contains("<leftHanded>yes</leftHanded>"));
        assert!(xml.contains("<pointerSpeed>0.35</pointerSpeed>"));
        assert!(xml.contains("<tap>no</tap>"));
        assert!(xml.contains("<naturalScroll>yes</naturalScroll>"));
        assert!(xml.contains("<desktops>"));
        assert!(xml.contains("<number>4</number>"));

        let existing_labwc =
            "<?xml version=\"1.0\"?>\n<labwc_config>\n  <theme/>\n</labwc_config>\n";
        let updated = render_labwc_libinput_xml(existing_labwc, &s);
        assert!(updated.contains("<libinput>"));
        assert!(updated.contains("<desktops>"));
        assert!(updated.contains("<number>4</number>"));
    }

    #[test]
    fn network_applet_filter_uses_executable_independently_of_launcher_name() {
        for args in [
            vec!["nm-applet", "--indicator"],
            vec!["/usr/bin/nm-applet"],
            vec!["nm-tray"],
            vec!["connman-gtk"],
            vec!["connman-ui"],
            vec!["cmst"],
            vec!["/usr/bin/env", "GDK_BACKEND=x11", "/usr/bin/nm-applet"],
            vec!["env", "-i", "--", "nm-tray"],
        ] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            assert!(is_foreign_network_applet(&args), "{args:?}");
        }
        for args in [
            vec![],
            vec!["rx-net", "--popup"],
            vec!["NetworkManager"],
            vec!["nm-connection-editor"],
            vec!["notify-send", "nm-applet"],
            vec!["env", "NAME=nm-applet", "rx-net"],
        ] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            assert!(!is_foreign_network_applet(&args), "{args:?}");
        }
    }

    #[test]
    fn skips_redundant_and_x11_only_xdg_autostart_entries() {
        assert!(should_skip_xdg_autostart(
            "picom.desktop",
            false,
            false,
            false,
            false,
            true
        ));
        assert!(should_skip_xdg_autostart(
            "nm-applet.desktop",
            true,
            false,
            false,
            false,
            true
        ));
        assert!(!should_skip_xdg_autostart(
            "nm-applet.desktop",
            false,
            false,
            false,
            false,
            true
        ));
        assert!(should_skip_xdg_autostart(
            "pasystray.desktop",
            true,
            false,
            false,
            false,
            true
        ));
        assert!(should_skip_xdg_autostart(
            "blueman.desktop",
            true,
            true,
            true,
            true,
            false
        ));
        assert!(!should_skip_xdg_autostart(
            "blueman.desktop",
            true,
            true,
            true,
            true,
            true
        ));
        assert!(should_skip_xdg_autostart(
            "at-spi-dbus-bus.desktop",
            false,
            false,
            false,
            true,
            true
        ));
        assert!(!should_skip_xdg_autostart(
            "vboxclient.desktop",
            true,
            true,
            true,
            true,
            false
        ));

        let s = SessionSettings::parse_toml("[session]\nwindow_manager = \"labwc\"\n");
        assert_eq!(s.window_manager.as_str(), "labwc");
        assert!(s.window_manager_explicit);
    }

    #[test]
    fn print_env_respects_existing_arenade_wm_and_implicit_default() {
        let implicit = SessionSettings::default();
        assert!(!implicit.window_manager_explicit);
        assert!(!implicit.render_shell_exports(None).contains("ARENADE_WM"));

        let explicit =
            SessionSettings::parse_toml("[session]\nwindow_manager = \"kwin_wayland\"\n");
        assert!(explicit
            .render_shell_exports(None)
            .contains("export ARENADE_WM='kwin_wayland'"));
        assert!(explicit
            .render_shell_exports(Some(""))
            .contains("export ARENADE_WM='kwin_wayland'"));
        assert!(!explicit
            .render_shell_exports(Some("labwc"))
            .contains("ARENADE_WM"));
    }
}
