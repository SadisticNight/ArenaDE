#![forbid(unsafe_code)]

//! `rx-settings`: LXQt-style graphical configuration center (`lxqt-config` parity) for ArenaDE
//! with Hub grid + icon Sidebar, native widgets (Slider, Checkbox, Dropdown), and live Wayland sync.

mod backends;
mod background;
mod context_menu;
mod shortcut_runtime;

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::lock_appearance::{LockBackground, LockColor};
use core_ui::{
    run_xdg_app, ArenaConfig, ButtonVariant, ButtonWidget, CheckboxWidget, ColorRgba,
    DropdownWidget, IconCache, InputState, ListItem, ListScrollState, ListWidget, RectWidget,
    SliderWidget, SurfaceCanvas, TabBarWidget, TextAlign, TextEngine, TextInputWidget, Theme,
    TooltipWidget, UiRect, XdgAppHandler, XdgWindowConfig,
};
use shortcut_runtime::{ApplySnapshot, ApplyWorker, ShortcutEdit, ShortcutRows};
use zbus::blocking::{Connection, Proxy};

use backends::{
    default_shortcuts, load_backlights, set_backlight_device_pct, DesktopAppInfo, MimeAssocItem,
    ShortcutItem, UserDirsConfig, XdgAutostartItem,
};

const WIN_W: u32 = 1040;
const WIN_H: u32 = 640;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SettingsCategory {
    Appearance,
    Panel,
    Input,
    Display,
    Brightness,
    Notify,
    Shortcuts,
    Power,
    Session,
    Associations,
    Locale,
}

impl SettingsCategory {
    const ALL: [Self; 11] = [
        Self::Appearance,
        Self::Panel,
        Self::Input,
        Self::Display,
        Self::Brightness,
        Self::Notify,
        Self::Shortcuts,
        Self::Power,
        Self::Session,
        Self::Associations,
        Self::Locale,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Apariencia",
            Self::Panel => "Panel",
            Self::Input => "Teclado y Ratón",
            Self::Display => "Monitor",
            Self::Brightness => "Brillo",
            Self::Notify => "Notificaciones",
            Self::Shortcuts => "Teclas de acceso rápido",
            Self::Power => "Energía",
            Self::Session => "Sesión y Arranque",
            Self::Associations => "Asociaciones de Archivos",
            Self::Locale => "Idioma y Región",
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Appearance => "Apariencia",
            Self::Panel => "Panel",
            Self::Input => "Input",
            Self::Display => "Monitor",
            Self::Brightness => "Brillo",
            Self::Notify => "Avisos",
            Self::Shortcuts => "Teclas rápidas",
            Self::Power => "Energía",
            Self::Session => "Sesión",
            Self::Associations => "Archivos",
            Self::Locale => "Región",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Temas, colores, fuentes e iconos",
            Self::Panel => "Posición, tamaño y plugins del panel",
            Self::Input => "Teclado, ratón y touchpad (KWin/labwc)",
            Self::Display => "Salidas y monitores (rx-display)",
            Self::Brightness => "Ajuste de retroiluminación y brillo",
            Self::Notify => "Posición, duración y No Molestar",
            Self::Shortcuts => "Atajos de teclado y comandos globales (labwc + KWin)",
            Self::Power => "Suspensión y gestión de energía",
            Self::Session => "Apps por defecto y autoarranque",
            Self::Associations => "Tipos MIME y apps por defecto",
            Self::Locale => "Idioma (LANG) y formato regional",
        }
    }

    fn icon_name(self) -> &'static str {
        match self {
            Self::Appearance => "preferences-desktop-theme",
            Self::Panel => "configure",
            Self::Input => "preferences-desktop-peripherals",
            Self::Display => "preferences-desktop-display",
            Self::Brightness => "brightnesssettings",
            Self::Notify => "preferences-desktop-notification",
            Self::Shortcuts => "preferences-desktop-keyboard",
            Self::Power => "preferences-system-power-management",
            Self::Session => "preferences-system-session-services",
            Self::Associations => "preferences-desktop-filetype-association",
            Self::Locale => "preferences-desktop-locale",
        }
    }

    fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&c| c == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    fn search_keywords(self) -> &'static str {
        match self {
            Self::Appearance => "tema colores fuente iconos fondo wallpaper material",
            Self::Panel => "barra tareas plugins reloj bandeja",
            Self::Input => "teclado raton mouse touchpad puntero",
            Self::Display => "pantalla resolucion monitor hdmi",
            Self::Brightness => "luz pantalla backlight",
            Self::Notify => "avisos alertas no molestar",
            Self::Shortcuts => {
                "shortcut shortcuts shortcut keys teclas de acceso rapido atajos teclado combinaciones keybind globalkeys"
            }
            Self::Power => "bateria suspension apagado tapa",
            Self::Session => "inicio arranque autostart",
            Self::Associations => "mime programas abrir con predeterminados",
            Self::Locale => "idioma region formato lenguaje",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ViewMode {
    Hub,
    Category(SettingsCategory),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ShortcutEditorMode {
    List,
    Add,
    Edit(usize),
}

#[derive(Copy, Clone)]
struct PalettePreset {
    preset_id: &'static str,
    wallpaper_top: ColorRgba,
    wallpaper_bottom: ColorRgba,
}

const PRESETS: [PalettePreset; 8] = [
    PalettePreset {
        preset_id: "arena-dark",
        wallpaper_top: ColorRgba::rgb(0x1E, 0x29, 0x3B),
        wallpaper_bottom: ColorRgba::rgb(0x33, 0x41, 0x55),
    },
    PalettePreset {
        preset_id: "arena-light",
        wallpaper_top: ColorRgba::rgb(0xD8, 0xE2, 0xEC),
        wallpaper_bottom: ColorRgba::rgb(0xF3, 0xF5, 0xF8),
    },
    PalettePreset {
        preset_id: "dark",
        wallpaper_top: ColorRgba::rgb(0x0B, 0x13, 0x2B),
        wallpaper_bottom: ColorRgba::rgb(0x1C, 0x25, 0x41),
    },
    PalettePreset {
        preset_id: "light",
        wallpaper_top: ColorRgba::rgb(0x34, 0x49, 0x5E),
        wallpaper_bottom: ColorRgba::rgb(0x5D, 0x6D, 0x7E),
    },
    PalettePreset {
        preset_id: "breeze",
        wallpaper_top: ColorRgba::rgb(0x29, 0x80, 0xB9),
        wallpaper_bottom: ColorRgba::rgb(0x6D, 0xB3, 0xDF),
    },
    PalettePreset {
        preset_id: "breeze-dark",
        wallpaper_top: ColorRgba::rgb(0x1B, 0x28, 0x38),
        wallpaper_bottom: ColorRgba::rgb(0x2A, 0x47, 0x5E),
    },
    PalettePreset {
        preset_id: "frost",
        wallpaper_top: ColorRgba::rgb(0x1E, 0x3A, 0x8A),
        wallpaper_bottom: ColorRgba::rgb(0x3B, 0x82, 0xF6),
    },
    PalettePreset {
        preset_id: "system",
        wallpaper_top: ColorRgba::rgb(0x1E, 0x29, 0x3B),
        wallpaper_bottom: ColorRgba::rgb(0x33, 0x41, 0x55),
    },
];

const PRESET_LABELS: [&str; 8] = [
    "Arena Dark (Win11)",
    "Arena Light (Win11)",
    "LXQt Dark",
    "LXQt Light",
    "Breeze",
    "Breeze Dark",
    "Frost",
    "System",
];
const PANEL_TABS: [&str; 3] = ["Geometría y Opciones", "Plugins", "Quicklaunch"];
const PANEL_POS_OPTIONS: [&str; 4] = ["bottom", "top", "left", "right"];
const INPUT_TABS: [&str; 3] = ["Ratón", "Teclado", "Touchpad"];
const ACCEL_PROFILE_OPTIONS: [&str; 2] = ["adaptive", "flat"];
const KB_TOGGLE_OPTIONS: [&str; 5] = [
    "(Ninguno)",
    "grp:alt_shift_toggle",
    "grp:ctrl_shift_toggle",
    "grp:win_space_toggle",
    "grp:caps_toggle",
];
const TOUCHPAD_SCROLL_OPTIONS: [&str; 3] = ["twofinger", "edge", "none"];
const NOTIFY_TABS: [&str; 2] = ["Básico / Diseño", "Avanzado"];
const NOTIFY_POS_OPTIONS: [&str; 6] = [
    "top-right",
    "top-left",
    "top-center",
    "bottom-right",
    "bottom-left",
    "bottom-center",
];
const QT_PLATFORM_OPTIONS: [&str; 4] = ["qt6ct:qt5ct", "qt5ct", "qt6ct", "kde"];
const FONT_HINTING_OPTIONS: [&str; 4] = ["none", "slight", "medium", "full"];
const WALLPAPER_MODE_OPTIONS: [&str; 4] = ["zoom", "fit", "stretch", "center"];
const APPEARANCE_TABS: [&str; 12] = [
    "Paleta de colores",
    "Estilo GTK/Qt",
    "Tema de iconos",
    "Fuente",
    "Fondo de pantalla",
    "Cursor",
    "Tema de ArenaDE",
    "Adicionales",
    "Bloqueador",
    "Menú de aplicaciones",
    "Menú contextual",
    "Navegadores",
];
const APPEARANCE_ORDER: [usize; 12] = [0, 2, 6, 3, 5, 1, 9, 10, 4, 8, 7, 11];
#[derive(Clone, Copy)]
enum ImagePickerTarget {
    Desktop,
    LockLogo,
    LockBackground,
}

const DBUS_PRESET_LABELS: [&str; 4] = [
    "Lanzador (rx-runner)",
    "Menú principal (rx-menu)",
    "Mostrar escritorio",
    "(Personalizado)",
];
const DBUS_PRESET_PATHS: [&str; 4] = [
    "/runner/show_hide_dialog",
    "/panel/mainmenu/show_hide",
    "/panel/showdesktop",
    "",
];
const POWER_TABS: [&str; 4] = ["Batería", "Tapa (Lid)", "Inactividad AC", "Bat / Botones"];
const POWER_CRITICAL_ACTIONS: [&str; 4] = ["nothing", "suspend", "hibernate", "poweroff"];
const POWER_LID_ACTIONS: [&str; 5] = ["nothing", "lock", "suspend", "hibernate", "screenoff"];
const POWER_BUTTON_ACTIONS: [&str; 6] =
    ["ask", "nothing", "lock", "suspend", "hibernate", "poweroff"];
const POWER_SUSPEND_KEY_ACTIONS: [&str; 4] = ["nothing", "lock", "suspend", "hibernate"];
const SESSION_TABS: [&str; 5] = [
    "Básico / Apps",
    "Módulos",
    "Autostart XDG",
    "Entorno",
    "Carpetas XDG",
];
const WM_OPTIONS: [&str; 5] = ["labwc", "kwin_wayland", "cosmic-comp", "sway", "hyprland"];
const LOCKER_OPTIONS: [&str; 4] = ["rx-dm", "rx-lock", "swaylock", "hyprlock"];
const SESSION_MODULES_LIST: [&str; 9] = [
    "rx-bg",
    "rx-panel",
    "rx-notify",
    "rx-globalkeys",
    "rx-power",
    "rx-mount",
    "rx-clip",
    "rx-polkit",
    "rx-net",
];
const ASSOC_TABS: [&str; 2] = ["Por tipo MIME", "Apps por defecto"];
const KNOWN_PLUGINS: [&str; 11] = [
    "mainmenu",
    "quicklaunch",
    "desktopswitch",
    "taskbar",
    "directorymenu",
    "kbindicator",
    "cpuload",
    "tray",
    "clock",
    "showdesktop",
    "leave",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActiveDropdown {
    None,
    GtkTheme,
    QtPlatform,
    FontFamily,
    FontHinting,
    WallpaperMode,
    PanelPos,
    MouseAccelProfile,
    KbLayout,
    KbToggleOption,
    TouchpadDevice,
    TouchpadScrollMethod,
    BacklightDevice,
    NotifyPos,
    DbusPreset,
    PowerCriticalAction,
    PowerLidAc,
    PowerLidBat,
    PowerButtonAction,
    PowerSuspendKeyAction,
    WindowManager,
    ScreenLocker,
    LocaleLang,
    LocaleTime,
    LocaleNumeric,
    LocaleMonetary,
    LocaleMeasurement,
    LocaleCollate,
}

fn apply_preset_to_config(cfg: &mut ArenaConfig, preset: &PalettePreset) {
    if let Some(mut next_theme) = Theme::from_preset_name(preset.preset_id)
        .or_else(|| core_ui::theme_loader::load_theme_by_spec(preset.preset_id))
    {
        next_theme.font_size = cfg.theme.font_size;
        next_theme.line_height = cfg.theme.line_height;
        cfg.theme = next_theme;
    }
    cfg.theme_preset = InlineStr::from_str_truncate(preset.preset_id);
    if preset.preset_id == "arena-dark" {
        cfg.gtk_theme = InlineStr::from_str_truncate("Arena-Dark");
    } else if preset.preset_id == "arena-light" {
        cfg.gtk_theme = InlineStr::from_str_truncate("Arena-Light");
    }
    cfg.wallpaper_top = preset.wallpaper_top;
    cfg.wallpaper_bottom = preset.wallpaper_bottom;
}

fn fold_search_char(c: char) -> char {
    match c {
        'á' | 'Á' | 'à' | 'À' => 'a',
        'é' | 'É' | 'è' | 'È' => 'e',
        'í' | 'Í' | 'ì' | 'Ì' => 'i',
        'ó' | 'Ó' | 'ò' | 'Ò' => 'o',
        'ú' | 'Ú' | 'ü' | 'Ü' | 'ù' | 'Ù' => 'u',
        'ñ' | 'Ñ' => 'n',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

fn settings_search_matches(label: &str, query: &str) -> bool {
    query.is_empty()
        || label.char_indices().any(|(offset, _)| {
            let mut remaining = label[offset..].chars().map(fold_search_char);
            query
                .chars()
                .map(fold_search_char)
                .all(|c| remaining.next() == Some(c))
        })
}

fn valid_menu_icon_spec(spec: &str) -> bool {
    let spec = spec.trim();
    if spec.is_empty() || spec.len() > 127 {
        return false;
    }
    let path = Path::new(spec);
    if path.is_absolute() {
        path.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("svg")
                })
    } else {
        !spec.contains(['/', '\\'])
    }
}

fn sibling_command(bin: &str) -> Command {
    let resolved = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin)))
        .filter(|path| path.is_file());
    match resolved {
        Some(path) => Command::new(path),
        None => Command::new(bin),
    }
}

fn spawn_sibling(bin: &str, args: &[&str]) {
    let _ = sibling_command(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn proc_handles_sighup(status_text: &str) -> bool {
    let mut sig_ign = 0u64;
    let mut sig_cgt = 0u64;
    for line in status_text.lines() {
        if let Some(val) = line.strip_prefix("SigIgn:") {
            sig_ign = u64::from_str_radix(val.trim(), 16).unwrap_or(0);
        } else if let Some(val) = line.strip_prefix("SigCgt:") {
            sig_cgt = u64::from_str_radix(val.trim(), 16).unwrap_or(0);
        }
    }
    ((sig_ign | sig_cgt) & 1) != 0
}

fn notify_daemons_sighup() -> usize {
    let mut signaled = 0usize;
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return 0;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid_str = name.to_string_lossy();
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let comm_path = Path::new("/proc").join(pid_str.as_ref()).join("comm");
        let Ok(comm) = std::fs::read_to_string(comm_path) else {
            continue;
        };
        let proc_name = comm.trim();
        if !matches!(
            proc_name,
            "rx-panel" | "rx-bg" | "rx-power" | "rx-session" | "rx-notify"
        ) {
            continue;
        }
        let status_path = Path::new("/proc").join(pid_str.as_ref()).join("status");
        let Ok(status) = std::fs::read_to_string(status_path) else {
            continue;
        };
        if proc_handles_sighup(&status)
            && Command::new("kill")
                .args(["-HUP", pid_str.as_ref()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        {
            signaled += 1;
        }
    }
    signaled
}

fn notify_daemons_dbus() -> bool {
    let Ok(conn) = Connection::session() else {
        return false;
    };
    let mut ok = false;
    if let Ok(watcher) = Proxy::new(
        &conn,
        "org.kde.StatusNotifierWatcher",
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
    ) {
        if watcher.call::<_, _, ()>("ReloadConfig", &()).is_ok() {
            ok = true;
        }
    }
    if conn
        .emit_signal(
            None::<&str>,
            "/org/arenade/Settings",
            "org.arenade.Settings",
            "ConfigReloaded",
            &(),
        )
        .is_ok()
    {
        ok = true;
    }
    ok
}

fn has_plugin(panel_plugins: &str, name: &str) -> bool {
    panel_plugins.split(',').any(|p| p.trim() == name)
}

fn toggle_plugin(panel_plugins: &mut InlineStr<192>, name: &str, enable: bool) {
    let mut buf = InlineStr::<192>::new();
    let mut found = false;
    for part in panel_plugins.as_str().split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == name {
            found = true;
            if !enable {
                continue;
            }
        }
        if !buf.is_empty() {
            buf.push_str_truncate(",");
        }
        buf.push_str_truncate(trimmed);
    }
    if enable && !found {
        if !buf.is_empty() {
            buf.push_str_truncate(",");
        }
        buf.push_str_truncate(name);
    }
    *panel_plugins = buf;
}

fn move_plugin(panel_plugins: &mut InlineStr<192>, idx: usize, delta: isize) -> usize {
    let mut parts: [InlineStr<32>; 16] = [InlineStr::new(); 16];
    let mut count = 0usize;
    for part in panel_plugins.as_str().split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && count < parts.len() {
            parts[count] = InlineStr::from_str_truncate(trimmed);
            count += 1;
        }
    }
    if count == 0 || idx >= count {
        return idx.min(count.saturating_sub(1));
    }
    let target = (idx as isize + delta).clamp(0, count as isize - 1) as usize;
    parts.swap(idx, target);
    let mut buf = InlineStr::<192>::new();
    for (i, item) in parts.iter().take(count).enumerate() {
        if i > 0 {
            buf.push_str_truncate(",");
        }
        buf.push_str_truncate(item.as_str());
    }
    *panel_plugins = buf;
    target
}

fn find_option_idx(options: &[&str], value: &str) -> usize {
    options.iter().position(|&o| o == value).unwrap_or(0)
}

fn find_inline_idx(options: &[InlineStr<64>], value: &str) -> usize {
    options
        .iter()
        .position(|o| o.as_str() == value)
        .unwrap_or(0)
}

fn inline_slice_to_arena<'a>(bump: &'a Bump, items: &'a [InlineStr<64>]) -> ArenaVec<'a, &'a str> {
    let mut out = ArenaVec::new_in(bump);
    for item in items {
        out.push(item.as_str());
    }
    out
}

fn keyboard_options_to_arena<'a>(
    bump: &'a Bump,
    items: &'a [InlineStr<64>],
) -> ArenaVec<'a, &'a str> {
    let mut out = ArenaVec::new_in(bump);
    for item in items {
        out.push(match item.as_str() {
            "latam" => "Español (Latinoamérica)",
            "es" => "Español (España)",
            "us" => "Inglés (Estados Unidos)",
            "gb" => "Inglés (Reino Unido)",
            other => other,
        });
    }
    out
}

struct SettingsApp {
    cfg: ArenaConfig,
    view: ViewMode,
    appearance_tab: usize,
    context_menu: core_ui::context_menu::ContextMenu,
    context_page: context_menu::ContextMenuPage,
    background_blur: bool,
    search_query: InlineStr<96>,
    search_focused: bool,
    repaint_pending: bool,
    lock_color_index: usize,
    lock_color_input: InlineStr<16>,
    lock_opacity_drag: bool,
    sidebar_scroll: ListScrollState,
    appearance_scroll: ListScrollState,
    dropdown_scroll: ListScrollState,
    dropdown_scroll_owner: ActiveDropdown,
    appearance_previews: [Theme; 8],
    panel_tab: usize,
    input_tab: usize,
    notify_tab: usize,
    power_tab: usize,
    session_tab: usize,
    assoc_tab: usize,
    icons: IconCache,
    material: Option<std::sync::Arc<core_ui::materials::PreparedMaterial>>,
    prepared_material: core_ui::Material,
    material_dirty: bool,
    material_canvas_dirty: bool,
    material_opacity_drag: bool,
    material_radius_drag: bool,
    material_wallpaper: InlineStr<128>,
    material_gradient: (ColorRgba, ColorRgba),
    preview_key: Option<background::PreviewKey>,
    preview_worker: Option<background::Worker<ArenaConfig, background::Preview>>,
    backlight_pending: Option<(InlineStr<64>, u32)>,
    backlight_worker: Option<background::BacklightWorker>,
    backlight_generation: u64,
    backlight_busy: bool,
    autostart_pending: Option<background::AutostartEdit>,
    autostart_busy: bool,
    autostart_worker:
        Option<background::Worker<background::AutostartEdit, background::AutostartResult>>,
    cached_wallpaper_colors: Option<core_ui::gtk_theme::WallpaperColors>,
    user_display_name: InlineStr<64>,
    color_input: InlineStr<16>,
    wallpaper_input: InlineStr<128>,
    notify_screen_input: InlineStr<32>,
    notify_blacklist_input: InlineStr<192>,
    terminal_input: InlineStr<64>,
    browser_input: InlineStr<64>,
    file_manager_input: InlineStr<64>,
    image_viewer_input: InlineStr<64>,
    kb_layouts_input: InlineStr<32>,
    kb_variant_input: InlineStr<32>,
    xdg_autostart: Vec<XdgAutostartItem>,
    xdg_autostart_selected: usize,
    xdg_autostart_scroll: ListScrollState,
    xdg_as_name_input: InlineStr<64>,
    xdg_as_exec_input: InlineStr<128>,
    xdg_as_need_tray: bool,
    env_selected: usize,
    env_scroll: ListScrollState,
    env_key_input: InlineStr<64>,
    env_val_input: InlineStr<128>,
    user_dirs: UserDirsConfig,
    // Discovered system appearance themes, fonts & input devices
    gtk_themes: Vec<InlineStr<64>>,
    icon_themes: Vec<InlineStr<64>>,
    cursor_themes: Vec<InlineStr<64>>,
    font_families: Vec<InlineStr<64>>,
    xkb_layouts: Vec<InlineStr<64>>,
    touchpad_devices: Vec<InlineStr<64>>,
    // Backlight & Display
    backlight_devices: Vec<InlineStr<64>>,
    backlight_selected: usize,
    backlight_pct: f32,
    has_backlight: bool,
    outputs_summary: InlineStr<128>,
    // Shortcuts
    shortcuts: Vec<ShortcutItem>,
    shortcut_rows: ShortcutRows,
    shortcut_generation: u64,
    applying_shortcut_generation: u64,
    pending_shortcut_edit: Option<ShortcutEdit>,
    apply_requested: bool,
    apply_busy: bool,
    close_after_apply: bool,
    apply_worker: Option<ApplyWorker>,
    waker: Option<core_ui::WakeHandle>,
    shortcut_selected: usize,
    shortcut_scroll: ListScrollState,
    shortcut_editor: ShortcutEditorMode,
    shortcut_last_click: Option<(std::time::Instant, usize)>,
    sc_combo_input: InlineStr<40>,
    sc_comment_input: InlineStr<64>,
    sc_cmd_input: InlineStr<96>,
    sc_is_dbus: bool,
    sc_enabled: bool,
    capturing_shortcut: bool,
    // Panel plugins reorder & quicklaunch
    panel_output_input: InlineStr<64>,
    panel_menu_icon_input: core_ui::IconRef,
    panel_plugin_selected: usize,
    panel_plugin_scroll: ListScrollState,
    ql_selected: usize,
    ql_scroll: ListScrollState,
    ql_label_input: InlineStr<48>,
    ql_cmd_input: InlineStr<96>,
    ql_icon_input: core_ui::IconRef,
    // MIME associations & installed .desktop apps
    mime_rows: Vec<MimeAssocItem>,
    mime_selected: usize,
    mime_list_pos: usize,
    mime_indices: Vec<usize>,
    mime_cached_filter: InlineStr<48>,
    mime_cached_len: usize,
    mime_pending_add: Option<InlineStr<64>>,
    mime_pending_delete: Option<usize>,
    mime_scroll: ListScrollState,
    mime_filter_input: InlineStr<48>,
    new_mime_input: InlineStr<64>,
    mime_app_input: InlineStr<64>,
    desktop_apps: Vec<DesktopAppInfo>,
    desktop_app_selected: usize,
    desktop_app_scroll: ListScrollState,
    system_locales: Vec<InlineStr<64>>,
    image_picker_target: ImagePickerTarget,
    image_picker_pending: Option<ImagePickerTarget>,
    menu_icon_picker_pending: bool,
    wallpaper_picker_rx: Option<std::sync::mpsc::Receiver<String>>,
    menu_icon_picker_rx: Option<std::sync::mpsc::Receiver<String>>,
    // Sliders & Dropdowns state
    drag_font: bool,
    drag_font_dpi: bool,
    drag_cursor_size: bool,
    drag_panel_h: bool,
    drag_panel_icon: bool,
    drag_mouse_accel: bool,
    drag_double_click: bool,
    drag_scroll_lines: bool,
    drag_kb_delay: bool,
    drag_kb_rate: bool,
    drag_backlight: bool,
    drag_notify_secs: bool,
    drag_notify_width: bool,
    drag_notify_spacing: bool,
    drag_notify_icon_size: bool,
    drag_notify_unattended: bool,
    drag_suspend: bool,
    drag_power_low: bool,
    drag_power_crit: bool,
    drag_idle_ac_dim: bool,
    drag_idle_ac_off: bool,
    drag_idle_ac_lock: bool,
    drag_idle_ac_susp: bool,
    drag_idle_bat_dim: bool,
    drag_idle_bat_off: bool,
    drag_idle_bat_lock: bool,
    open_dropdown: ActiveDropdown,
    dropdown_rect: UiRect,
    focus_field: usize,
    status: InlineStr<80>,
    live_system: bool,
    discovery_pending: bool,
    discovery_busy: bool,
    discovery_worker: Option<background::Worker<(), background::Discovery>>,
    locale_install_pending: bool,
    locale_install_busy: bool,
    locale_install_worker: Option<background::LocaleInstallWorker>,
    backlight_refresh_pending: bool,
    backlight_refresh_worker: Option<background::BacklightReadWorker>,
}

const WIN11_SWATCHES: [ColorRgba; 24] = [
    ColorRgba::rgb(0xff, 0xb9, 0x00),
    ColorRgba::rgb(0xff, 0x8c, 0x00),
    ColorRgba::rgb(0xf7, 0x63, 0x0c),
    ColorRgba::rgb(0xca, 0x50, 0x10),
    ColorRgba::rgb(0xda, 0x3b, 0x01),
    ColorRgba::rgb(0xef, 0x69, 0x50),
    ColorRgba::rgb(0xd1, 0x34, 0x38),
    ColorRgba::rgb(0xff, 0x43, 0x43),
    ColorRgba::rgb(0xe7, 0x48, 0x56),
    ColorRgba::rgb(0xe8, 0x11, 0x23),
    ColorRgba::rgb(0xea, 0x00, 0x5e),
    ColorRgba::rgb(0xed, 0x91, 0xaa),
    ColorRgba::rgb(0xc3, 0x00, 0x52),
    ColorRgba::rgb(0xe3, 0x00, 0x8c),
    ColorRgba::rgb(0xbf, 0x00, 0x77),
    ColorRgba::rgb(0x9a, 0x00, 0x89),
    ColorRgba::rgb(0x00, 0x78, 0xd4),
    ColorRgba::rgb(0x00, 0x63, 0xb1),
    ColorRgba::rgb(0x8e, 0x8c, 0xd8),
    ColorRgba::rgb(0x6b, 0x69, 0xd6),
    ColorRgba::rgb(0x00, 0xb7, 0xc3),
    ColorRgba::rgb(0x00, 0x82, 0x72),
    ColorRgba::rgb(0x10, 0x89, 0x3e),
    ColorRgba::rgb(0x7a, 0x75, 0x74),
];

fn draw_win11_card(canvas: &mut SurfaceCanvas, theme: &Theme, rect: UiRect, hovered: bool) {
    let fill = if hovered {
        theme.bg_hover
    } else {
        theme.bg_widget
    };
    let border = if theme.is_dark {
        ColorRgba::rgba(255, 255, 255, 16)
    } else {
        ColorRgba::rgba(0, 0, 0, 18)
    };
    RectWidget::rounded_bordered(rect, fill, border, 8.0).draw(canvas, theme);
}

fn draw_win11_switch(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    rect: UiRect,
    checked: &mut bool,
) -> bool {
    let switch_w = 40.0;
    let switch_h = 20.0;
    let switch_r = UiRect::new(
        rect.x + rect.w - switch_w,
        rect.y + (rect.h - switch_h) * 0.5,
        switch_w,
        switch_h,
    );
    let hit_r = UiRect::new(rect.x, rect.y, rect.w, rect.h);
    let hovered = hit_r.contains(input.pointer_pos.0, input.pointer_pos.1);
    let toggled = hovered && input.pointer_just_released;
    if toggled {
        *checked = !*checked;
    }

    let state_lbl = if *checked { "Activado" } else { "Desactivado" };
    let lbl_r = UiRect::new(rect.x, rect.y, (rect.w - switch_w - 12.0).max(40.0), rect.h);
    canvas.draw_text_aligned(
        text,
        state_lbl,
        lbl_r,
        theme.text_secondary,
        12.5,
        theme.line_height,
        TextAlign::Right,
    );

    if *checked {
        RectWidget::rounded(switch_r, theme.accent, 10.0).draw(canvas, theme);
        let knob_r = UiRect::new(switch_r.x + switch_w - 16.0, switch_r.y + 4.0, 12.0, 12.0);
        RectWidget::rounded(knob_r, theme.text_on_accent, 6.0).draw(canvas, theme);
    } else {
        let track_fill = if hovered {
            theme.bg_hover
        } else {
            ColorRgba::rgba(0, 0, 0, 0)
        };
        let border = if theme.is_dark {
            ColorRgba::rgba(255, 255, 255, 145)
        } else {
            ColorRgba::rgba(0, 0, 0, 120)
        };
        RectWidget::rounded_bordered(switch_r, track_fill, border, 10.0).draw(canvas, theme);
        let knob_color = if theme.is_dark {
            ColorRgba::rgba(255, 255, 255, 200)
        } else {
            ColorRgba::rgba(0, 0, 0, 160)
        };
        let knob_r = UiRect::new(switch_r.x + 4.0, switch_r.y + 4.0, 12.0, 12.0);
        RectWidget::rounded(knob_r, knob_color, 6.0).draw(canvas, theme);
    }

    toggled
}

#[allow(clippy::too_many_arguments)]
fn draw_dropdown_ctl(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    input: &InputState,
    theme: &Theme,
    rect: UiRect,
    options: &[&str],
    selected: usize,
    kind: ActiveDropdown,
    open_dropdown: &mut ActiveDropdown,
    dropdown_rect: &mut UiRect,
) {
    let mut is_open = *open_dropdown == kind;
    DropdownWidget::new(rect, options).show(canvas, text, input, theme, selected, &mut is_open);
    if is_open {
        *open_dropdown = kind;
        *dropdown_rect = rect;
    } else if *open_dropdown == kind {
        *open_dropdown = ActiveDropdown::None;
    }
}

impl SettingsApp {
    fn new(cfg: ArenaConfig, view: ViewMode, live_system: bool) -> Self {
        let color_input = ArenaConfig::format_hex_color(cfg.theme.accent);
        let wallpaper_input = cfg.wallpaper_png;
        let panel_output_input = cfg.panel_output;
        let panel_menu_icon_input = cfg.panel_menu_icon;
        let notify_screen_input = cfg.notify_screen;
        let notify_blacklist_input = cfg.notify_blacklist;
        let terminal_input = cfg.terminal_cmd;
        let browser_input = cfg.browser_cmd;
        let file_manager_input = cfg.file_manager_cmd;
        let image_viewer_input = cfg.image_viewer_cmd;
        let kb_layouts_input = cfg.kb_layout;
        let kb_variant_input = cfg.kb_variant;
        let icons = IconCache::new(cfg.icon_theme.as_str());
        let user_display_name = InlineStr::from_str_truncate(
            &std::env::var("USER").unwrap_or_else(|_| "Usuario".to_string()),
        );
        // Show the gradient immediately; image decoding is done by the preview worker.
        let cached_wallpaper_colors = Some(core_ui::gtk_theme::WallpaperColors::from_gradient(
            cfg.wallpaper_top,
            cfg.wallpaper_bottom,
        ));
        let material = core_ui::materials::PreparedMaterial::cached(&cfg).map(std::sync::Arc::new);
        let prepared_material = cfg.window_material;
        let material_wallpaper = cfg.wallpaper_png;
        let material_gradient = (cfg.wallpaper_top, cfg.wallpaper_bottom);

        let (gtk_themes, icon_themes, cursor_themes, font_families, xkb_layouts, touchpad_devices) = {
            (
                vec![
                    InlineStr::from_str_truncate("Adwaita:dark"),
                    InlineStr::from_str_truncate("Adwaita"),
                ],
                vec![
                    InlineStr::from_str_truncate("Adwaita"),
                    InlineStr::from_str_truncate("breeze-dark"),
                ],
                vec![
                    InlineStr::from_str_truncate("Adwaita"),
                    InlineStr::from_str_truncate("breeze_cursors"),
                ],
                vec![
                    InlineStr::from_str_truncate("Hack Nerd Font"),
                    InlineStr::from_str_truncate("JetBrainsMono Nerd Font"),
                    InlineStr::from_str_truncate("Noto Sans"),
                ],
                vec![
                    InlineStr::from_str_truncate("us"),
                    InlineStr::from_str_truncate("es"),
                    InlineStr::from_str_truncate("latam"),
                ],
                vec![InlineStr::from_str_truncate("Predeterminado (todos)")],
            )
        };

        let (backlight_devices, backlight_pct, has_backlight) = {
            (
                vec![
                    InlineStr::from_str_truncate("intel_backlight"),
                    InlineStr::from_str_truncate("acpi_video0"),
                ],
                80.0,
                true,
            )
        };

        let outputs_summary = { InlineStr::from_str_truncate("eDP-1") };

        let shortcuts = { Vec::new() };
        let xdg_autostart = { Vec::new() };
        let user_dirs = { UserDirsConfig::default() };

        let mime_rows: Vec<MimeAssocItem> = {
            backends::DEFAULT_MIMES
                .iter()
                .map(|(m, l, a)| MimeAssocItem {
                    mime: InlineStr::from_str_truncate(m),
                    label: InlineStr::from_str_truncate(l),
                    desktop_app: InlineStr::from_str_truncate(a),
                    added_apps: InlineStr::new(),
                })
                .collect()
        };

        let desktop_apps = {
            vec![
                DesktopAppInfo {
                    desktop_id: InlineStr::from_str_truncate("firefox.desktop"),
                    name: InlineStr::from_str_truncate("Firefox"),
                    icon: InlineStr::from_str_truncate("firefox"),
                },
                DesktopAppInfo {
                    desktop_id: InlineStr::from_str_truncate("rx-fm.desktop"),
                    name: InlineStr::from_str_truncate("ArenaDE Files"),
                    icon: InlineStr::from_str_truncate("system-file-manager"),
                },
            ]
        };
        let system_locales = vec![InlineStr::from_str_truncate("(Sistema)")];

        let mime_indices = (0..mime_rows.len()).collect();
        let mime_cached_len = mime_rows.len();
        let preview_key = if live_system || !cfg.wallpaper_png.is_empty() {
            None
        } else {
            Some(background::PreviewKey::of(&cfg))
        };
        let mut app = Self {
            cfg,
            view,
            appearance_tab: 0,
            context_menu: core_ui::context_menu::ContextMenu::new(
                &std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("/")),
                live_system,
            ),
            context_page: context_menu::ContextMenuPage::default(),
            background_blur: false,
            search_query: InlineStr::new(),
            search_focused: false,
            repaint_pending: false,
            lock_color_index: 0,
            lock_color_input: InlineStr::new(),
            lock_opacity_drag: false,
            sidebar_scroll: ListScrollState::default(),
            appearance_scroll: ListScrollState::default(),
            dropdown_scroll: ListScrollState::default(),
            dropdown_scroll_owner: ActiveDropdown::None,
            appearance_previews: std::array::from_fn(|idx| {
                Theme::from_preset_name(PRESETS[idx].preset_id).unwrap_or_default()
            }),
            panel_tab: 0,
            input_tab: 0,
            notify_tab: 0,
            power_tab: 0,
            session_tab: 0,
            assoc_tab: 0,
            icons,
            material,
            prepared_material,
            material_wallpaper,
            material_gradient,
            material_dirty: false,
            material_canvas_dirty: true,
            material_opacity_drag: false,
            material_radius_drag: false,
            preview_key,
            preview_worker: None,
            backlight_pending: None,
            backlight_worker: None,
            backlight_generation: 0,
            backlight_busy: false,
            autostart_pending: None,
            autostart_busy: false,
            autostart_worker: None,
            cached_wallpaper_colors,
            user_display_name,
            color_input,
            wallpaper_input,
            notify_screen_input,
            notify_blacklist_input,
            terminal_input,
            browser_input,
            file_manager_input,
            image_viewer_input,
            kb_layouts_input,
            kb_variant_input,
            xdg_autostart,
            xdg_autostart_selected: 0,
            xdg_autostart_scroll: ListScrollState::default(),
            xdg_as_name_input: InlineStr::new(),
            xdg_as_exec_input: InlineStr::new(),
            xdg_as_need_tray: false,
            env_selected: 0,
            env_scroll: ListScrollState::default(),
            env_key_input: InlineStr::new(),
            env_val_input: InlineStr::new(),
            user_dirs,
            gtk_themes,
            icon_themes,
            cursor_themes,
            font_families,
            xkb_layouts,
            touchpad_devices,
            backlight_devices,
            backlight_selected: 0,
            backlight_pct,
            has_backlight,
            outputs_summary,
            shortcuts,
            shortcut_rows: ShortcutRows::default(),
            shortcut_generation: 0,
            applying_shortcut_generation: 0,
            pending_shortcut_edit: None,
            apply_requested: false,
            apply_busy: false,
            close_after_apply: false,
            apply_worker: None,
            waker: None,
            shortcut_selected: 0,
            shortcut_scroll: ListScrollState::default(),
            shortcut_editor: ShortcutEditorMode::List,
            shortcut_last_click: None,
            sc_combo_input: InlineStr::new(),
            sc_comment_input: InlineStr::new(),
            sc_cmd_input: InlineStr::new(),
            sc_is_dbus: false,
            sc_enabled: true,
            capturing_shortcut: false,
            panel_output_input,
            panel_menu_icon_input,
            panel_plugin_selected: 0,
            panel_plugin_scroll: ListScrollState::default(),
            ql_selected: 0,
            ql_scroll: ListScrollState::default(),
            ql_label_input: InlineStr::new(),
            ql_cmd_input: InlineStr::new(),
            ql_icon_input: InlineStr::new(),
            mime_rows,
            mime_selected: 0,
            mime_list_pos: 0,
            mime_indices,
            mime_cached_filter: InlineStr::new(),
            mime_cached_len,
            mime_pending_add: None,
            mime_pending_delete: None,
            mime_scroll: ListScrollState::default(),
            mime_filter_input: InlineStr::new(),
            new_mime_input: InlineStr::new(),
            mime_app_input: InlineStr::new(),
            desktop_apps,
            desktop_app_selected: 0,
            desktop_app_scroll: ListScrollState::default(),
            system_locales,
            image_picker_target: ImagePickerTarget::Desktop,
            image_picker_pending: None,
            menu_icon_picker_pending: false,
            wallpaper_picker_rx: None,
            menu_icon_picker_rx: None,
            drag_font: false,
            drag_font_dpi: false,
            drag_cursor_size: false,
            drag_panel_h: false,
            drag_panel_icon: false,
            drag_mouse_accel: false,
            drag_double_click: false,
            drag_scroll_lines: false,
            drag_kb_delay: false,
            drag_kb_rate: false,
            drag_backlight: false,
            drag_notify_secs: false,
            drag_notify_width: false,
            drag_notify_spacing: false,
            drag_notify_icon_size: false,
            drag_notify_unattended: false,
            drag_suspend: false,
            drag_power_low: false,
            drag_power_crit: false,
            drag_idle_ac_dim: false,
            drag_idle_ac_off: false,
            drag_idle_ac_lock: false,
            drag_idle_ac_susp: false,
            drag_idle_bat_dim: false,
            drag_idle_bat_off: false,
            drag_idle_bat_lock: false,
            open_dropdown: ActiveDropdown::None,
            dropdown_rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
            focus_field: 0,
            status: InlineStr::from_str_truncate(
                "Listo — configura cualquier módulo y aplica en vivo",
            ),
            live_system,
            discovery_pending: live_system,
            discovery_busy: live_system,
            discovery_worker: None,
            locale_install_pending: false,
            locale_install_busy: false,
            locale_install_worker: None,
            backlight_refresh_pending: false,
            backlight_refresh_worker: None,
        };
        app.sync_shortcut_inputs();
        app.sync_mime_input();
        app
    }

    fn install_discovery(&mut self, data: background::Discovery) {
        self.gtk_themes = data.gtk_themes;
        self.icon_themes = data.icon_themes;
        self.cursor_themes = data.cursor_themes;
        self.font_families = data.font_families;
        self.xkb_layouts = data.xkb_layouts;
        // Discovery must preserve edits made while the catalogue was loading.
        self.cfg.kb_layout = self.kb_layouts_input;
        self.cfg.kb_variant = self.kb_variant_input;
        core_ui::keyboard::include_system_keyboard(&mut self.cfg, &data.system_keyboard);
        self.kb_layouts_input = self.cfg.kb_layout;
        self.kb_variant_input = self.cfg.kb_variant;
        self.touchpad_devices = data.touchpad_devices;
        self.has_backlight = !data.backlights.is_empty();
        self.backlight_pct = data.backlights.first().map_or(80.0, |(_, pct)| *pct as f32);
        self.backlight_devices = data
            .backlights
            .into_iter()
            .map(|(device, _)| device)
            .collect();
        self.outputs_summary = data.outputs;
        self.shortcuts = data.shortcuts;
        self.xdg_autostart = data.autostart;
        self.user_dirs = data.user_dirs;
        self.mime_rows = data.mime_rows;
        self.desktop_apps = data.desktop_apps;
        self.system_locales = data.locales;
        self.discovery_busy = false;
        self.sync_shortcut_inputs();
        self.sync_mime_input();
        self.mime_cached_len = usize::MAX;
    }

    fn poll_settings_workers(&mut self) -> bool {
        let mut changed = false;
        if std::mem::take(&mut self.locale_install_pending) {
            if self.live_system {
                if self.locale_install_worker.is_none() {
                    self.locale_install_worker = background::Worker::start(
                        "settings-locales",
                        self.waker.clone(),
                        backends::install_system_locales,
                    )
                    .ok();
                }
                self.locale_install_busy = self.locale_install_worker.is_some();
                if let Some(worker) = &self.locale_install_worker {
                    worker.submit(());
                } else {
                    self.status = InlineStr::from_str_truncate("No se pudo iniciar la instalación");
                }
            }
            changed = true;
        }
        if let Some(result) = self
            .locale_install_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            self.locale_install_busy = false;
            match result {
                Ok(locales) => {
                    self.system_locales = locales;
                    self.status = InlineStr::from_str_truncate(
                        "Formatos regionales instalados; selecciona el idioma y aplica",
                    );
                }
                Err(message) => self.status = InlineStr::from_str_truncate(message),
            }
            changed = true;
        }
        if std::mem::take(&mut self.discovery_pending) {
            self.discovery_worker = background::Worker::start(
                "settings-discovery",
                self.waker.clone(),
                background::Discovery::load,
            )
            .ok();
            if let Some(worker) = &self.discovery_worker {
                worker.submit(());
            } else {
                self.status =
                    InlineStr::from_str_truncate("No se pudieron cargar los catálogos del sistema");
            }
            changed = true;
        }
        if let Some(data) = self
            .discovery_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            self.install_discovery(data);
            changed = true;
        }
        if std::mem::take(&mut self.backlight_refresh_pending) {
            if self.backlight_refresh_worker.is_none() {
                self.backlight_refresh_worker = background::Worker::start(
                    "settings-backlight-read",
                    self.waker.clone(),
                    |generation| (generation, load_backlights()),
                )
                .ok();
            }
            if let Some(worker) = &self.backlight_refresh_worker {
                worker.submit(self.backlight_generation);
            }
        }
        if let Some((generation, devices)) = self
            .backlight_refresh_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            if generation == self.backlight_generation
                && !self.drag_backlight
                && !self.backlight_busy
                && self.backlight_pending.is_none()
            {
                if let Some(selected) = self.backlight_devices.get(self.backlight_selected) {
                    if let Some((_, pct)) = devices.iter().find(|(device, _)| device == selected) {
                        self.backlight_pct = *pct as f32;
                        changed = true;
                    }
                }
            }
        }

        let mut mime_changed = false;
        if let Some(index) = self.mime_pending_delete.take() {
            if index < self.mime_rows.len() {
                self.mime_rows.remove(index);
                self.mime_selected = self
                    .mime_selected
                    .min(self.mime_rows.len().saturating_sub(1));
                self.sync_mime_input();
                mime_changed = true;
            }
        }
        if let Some(mime) = self.mime_pending_add.take() {
            if !self.mime_rows.iter().any(|row| row.mime == mime) {
                self.mime_rows.insert(
                    0,
                    MimeAssocItem {
                        mime,
                        label: mime,
                        desktop_app: InlineStr::new(),
                        added_apps: InlineStr::new(),
                    },
                );
                self.mime_selected = 0;
                self.new_mime_input.clear();
                self.sync_mime_input();
                mime_changed = true;
            }
        }
        if mime_changed
            || self.mime_cached_filter != self.mime_filter_input
            || self.mime_cached_len != self.mime_rows.len()
        {
            let query = self.mime_filter_input.as_str().trim();
            self.mime_indices.clear();
            self.mime_indices
                .extend(
                    self.mime_rows
                        .iter()
                        .enumerate()
                        .filter_map(|(index, row)| {
                            (query.is_empty()
                                || row.mime.as_str().contains(query)
                                || row.label.as_str().contains(query))
                            .then_some(index)
                        }),
                );
            self.mime_cached_filter = self.mime_filter_input;
            self.mime_cached_len = self.mime_rows.len();
            self.mime_list_pos = self
                .mime_indices
                .iter()
                .position(|&index| index == self.mime_selected)
                .unwrap_or(0);
            self.mime_scroll.reset();
            changed = true;
        }
        if let Some(target) = self.image_picker_pending.take() {
            self.start_image_picker(target);
            changed = true;
        }
        if std::mem::take(&mut self.menu_icon_picker_pending) {
            self.start_menu_icon_picker();
            changed = true;
        }
        let picker_pending = (
            self.wallpaper_picker_rx.is_some(),
            self.menu_icon_picker_rx.is_some(),
        );
        self.poll_wallpaper_picker();
        self.poll_menu_icon_picker();
        changed |= picker_pending
            != (
                self.wallpaper_picker_rx.is_some(),
                self.menu_icon_picker_rx.is_some(),
            );

        let key = background::PreviewKey::of(&self.cfg);
        if !self.material_radius_drag && self.preview_key != Some(key) {
            self.preview_key = Some(key);
            if self.preview_worker.is_none() {
                let mut builder = background::PreviewBuilder::default();
                self.preview_worker =
                    background::Worker::start("settings-preview", self.waker.clone(), move |cfg| {
                        builder.prepare(cfg)
                    })
                    .ok();
            }
            if let Some(worker) = &self.preview_worker {
                worker.submit(self.cfg.clone());
            } else {
                self.status = InlineStr::from_str_truncate("No se pudo preparar la vista previa");
            }
        }
        if let Some(preview) = self
            .preview_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            if preview.key == key {
                self.material = preview.material;
                self.cached_wallpaper_colors = Some(preview.colors);
                self.refresh_wallpaper_colors_if_needed();
                self.color_input = ArenaConfig::format_hex_color(self.cfg.theme.accent);
                self.material_canvas_dirty = true;
                changed = true;
            }
        }
        if self.material_dirty && !self.material_radius_drag {
            self.prepared_material = self.cfg.window_material;
            self.material_wallpaper = self.cfg.wallpaper_png;
            self.material_gradient = (self.cfg.wallpaper_top, self.cfg.wallpaper_bottom);
            self.material_canvas_dirty = true;
            self.material_dirty = false;
            changed = true;
        }
        if let Some((device, pct)) = self.backlight_pending.take() {
            if self.backlight_worker.is_none() {
                self.backlight_worker = background::Worker::start(
                    "settings-backlight",
                    self.waker.clone(),
                    |(generation, device, pct): (u64, InlineStr<64>, u32)| {
                        (generation, set_backlight_device_pct(device.as_str(), pct))
                    },
                )
                .ok();
            }
            self.backlight_generation = self.backlight_generation.wrapping_add(1);
            self.backlight_busy = self.backlight_worker.is_some();
            if let Some(worker) = &self.backlight_worker {
                worker.submit((self.backlight_generation, device, pct));
            } else {
                self.status =
                    InlineStr::from_str_truncate("No se pudo iniciar el ajuste de brillo");
            }
            changed = true;
        }
        if let Some((generation, ok)) = self
            .backlight_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            if generation == self.backlight_generation {
                self.backlight_busy = false;
                if ok {
                    self.status =
                        InlineStr::from_str_truncate("Nivel de brillo aplicado al hardware");
                } else {
                    self.close_after_apply = false;
                    self.status = InlineStr::from_str_truncate("No se pudo ajustar el brillo");
                }
                changed = true;
            }
        }
        if !self.live_system {
            if let Some(edit) = self.autostart_pending.take() {
                match edit {
                    background::AutostartEdit::Save(item) => self.xdg_autostart.push(item),
                    background::AutostartEdit::Delete(_) => {}
                }
                changed = true;
            }
        }
        if let Some(edit) = self.autostart_pending.take() {
            if self.autostart_worker.is_none() {
                self.autostart_worker = background::Worker::start(
                    "settings-autostart",
                    self.waker.clone(),
                    background::edit_autostart,
                )
                .ok();
            }
            self.autostart_busy = self.autostart_worker.is_some();
            if let Some(worker) = &self.autostart_worker {
                worker.submit(edit);
            } else {
                self.close_after_apply = false;
                self.status = InlineStr::from_str_truncate("No se pudo iniciar el guardado");
            }
            changed = true;
        }
        if let Some(result) = self
            .autostart_worker
            .as_ref()
            .and_then(background::Worker::take_result)
        {
            self.autostart_busy = false;
            match result {
                Ok(rows) => {
                    self.xdg_autostart = rows;
                    self.xdg_autostart_selected = self
                        .xdg_autostart_selected
                        .min(self.xdg_autostart.len().saturating_sub(1));
                    self.status = InlineStr::from_str_truncate("Autoarranque actualizado");
                }
                Err(message) => {
                    self.close_after_apply = false;
                    self.status = InlineStr::from_str_truncate(message);
                }
            }
            changed = true;
        }
        changed
    }

    fn refresh_wallpaper_colors_if_needed(&mut self) {
        if self.cfg.auto_accent_from_wallpaper {
            if let Some(wp) = self.cached_wallpaper_colors {
                background::apply_accent(&mut self.cfg, wp);
            }
        }
    }

    fn sync_inputs_from_cfg(&mut self) {
        self.color_input = ArenaConfig::format_hex_color(self.cfg.theme.accent);
        self.wallpaper_input = self.cfg.wallpaper_png;
        self.panel_output_input = self.cfg.panel_output;
        self.panel_menu_icon_input = self.cfg.panel_menu_icon;
        self.notify_screen_input = self.cfg.notify_screen;
        self.notify_blacklist_input = self.cfg.notify_blacklist;
        self.terminal_input = self.cfg.terminal_cmd;
        self.browser_input = self.cfg.browser_cmd;
        self.file_manager_input = self.cfg.file_manager_cmd;
        self.image_viewer_input = self.cfg.image_viewer_cmd;
        self.kb_layouts_input = self.cfg.kb_layout;
        self.kb_variant_input = self.cfg.kb_variant;
        self.icons.set_theme(self.cfg.icon_theme.as_str());
    }

    fn sync_shortcut_inputs(&mut self) {
        if let Some(s) = self.shortcuts.get(self.shortcut_selected).copied() {
            self.sc_combo_input = s.combo;
            self.sc_comment_input = s.comment;
            self.sc_cmd_input = s.command;
            self.sc_is_dbus = s.is_dbus_path;
            self.sc_enabled = s.enabled;
        }
    }

    fn find_shortcut_conflict(&self, combo: &str, ignore_idx: Option<usize>) -> Option<usize> {
        let needle = combo.trim();
        if needle.is_empty() {
            return None;
        }
        self.shortcuts.iter().enumerate().find_map(|(i, s)| {
            if Some(i) == ignore_idx {
                return None;
            }
            if core_ui::commands::shortcut_combos_equal(s.combo.as_str(), needle) {
                Some(i)
            } else {
                None
            }
        })
    }

    fn commit_shortcut_draft(&mut self) -> bool {
        if self.sc_combo_input.is_empty() || self.sc_cmd_input.is_empty() {
            self.status =
                InlineStr::from_str_truncate("Indica una tecla de acceso rápido y un comando");
            return false;
        }
        let ignore_idx = match self.shortcut_editor {
            ShortcutEditorMode::Edit(idx) => Some(idx),
            ShortcutEditorMode::Add => None,
            ShortcutEditorMode::List => return false,
        };
        if let Some(conf) = self.find_shortcut_conflict(self.sc_combo_input.as_str(), ignore_idx) {
            let other = self.shortcuts[conf].comment;
            self.status.clear();
            let _ = write!(
                self.status,
                "Conflicto: '{}' ya asignado a {}",
                self.sc_combo_input.as_str(),
                if other.is_empty() {
                    self.shortcuts[conf].command.as_str()
                } else {
                    other.as_str()
                }
            );
            return false;
        }
        let item = ShortcutItem {
            combo: self.sc_combo_input,
            comment: self.sc_comment_input,
            command: self.sc_cmd_input,
            is_dbus_path: self.sc_is_dbus,
            enabled: self.sc_enabled,
        };
        match self.shortcut_editor {
            ShortcutEditorMode::Edit(idx) => {
                if idx < self.shortcuts.len() {
                    if self.shortcuts[idx] != item {
                        self.shortcut_generation = self.shortcut_generation.wrapping_add(1);
                        self.shortcuts[idx] = item;
                        if self.live_system {
                            self.apply_requested = true;
                        }
                    }
                    self.shortcut_selected = idx;
                }
                self.status = InlineStr::from_str_truncate(if self.live_system {
                    "Tecla rápida actualizada; aplicando…"
                } else {
                    "Tecla rápida actualizada (pulsa Aplicar para guardar)"
                });
            }
            ShortcutEditorMode::Add => {
                self.pending_shortcut_edit = Some(ShortcutEdit::add(item));
                self.status = InlineStr::from_str_truncate(if self.live_system {
                    "Tecla rápida añadida; aplicando…"
                } else {
                    "Tecla rápida añadida (pulsa Aplicar para guardar)"
                });
            }
            ShortcutEditorMode::List => {}
        }
        self.shortcut_editor = ShortcutEditorMode::List;
        self.capturing_shortcut = false;
        self.open_dropdown = ActiveDropdown::None;
        true
    }

    fn sync_mime_input(&mut self) {
        if let Some(row) = self.mime_rows.get(self.mime_selected) {
            self.mime_app_input = row.desktop_app;
        }
    }

    fn adjust_font_size(&mut self, next_size: f32) {
        let clamped = next_size.clamp(9.0, 28.0);
        self.cfg.theme.font_size = clamped;
        self.cfg.theme.line_height = ArenaConfig::compute_line_height(clamped);
    }

    fn adjust_panel_height(&mut self, next_h: u32) {
        self.cfg.panel_height = next_h.clamp(20, 64);
    }

    fn adjust_suspend_timeout(&mut self, next_mins: u32) {
        self.cfg.suspend_timeout_mins = next_mins.min(240);
    }

    fn prepare_apply_snapshot(&mut self) -> Option<ApplySnapshot> {
        if self.discovery_busy {
            return None;
        }
        if self.view == ViewMode::Category(SettingsCategory::Appearance)
            && self.appearance_tab == 8
            && self.focus_field == 1
            && !self.commit_lock_color()
        {
            return None;
        }
        if !self.terminal_input.as_str().trim().is_empty() {
            self.cfg.terminal_cmd =
                InlineStr::from_str_truncate(self.terminal_input.as_str().trim());
        }
        if !self.browser_input.as_str().trim().is_empty() {
            self.cfg.browser_cmd = InlineStr::from_str_truncate(self.browser_input.as_str().trim());
        }
        if !self.file_manager_input.as_str().trim().is_empty() {
            self.cfg.file_manager_cmd =
                InlineStr::from_str_truncate(self.file_manager_input.as_str().trim());
        }
        if !self.image_viewer_input.as_str().trim().is_empty() {
            self.cfg.image_viewer_cmd =
                InlineStr::from_str_truncate(self.image_viewer_input.as_str().trim());
        }
        self.cfg.wallpaper_png = InlineStr::from_str_truncate(self.wallpaper_input.as_str().trim());
        self.refresh_wallpaper_colors_if_needed();
        self.cfg.panel_output =
            InlineStr::from_str_truncate(self.panel_output_input.as_str().trim());
        if !self.panel_menu_icon_input.as_str().trim().is_empty() {
            self.cfg.panel_menu_icon =
                InlineStr::from_str_truncate(self.panel_menu_icon_input.as_str().trim());
        }
        self.cfg.notify_screen =
            InlineStr::from_str_truncate(self.notify_screen_input.as_str().trim());
        self.cfg.notify_blacklist =
            InlineStr::from_str_truncate(self.notify_blacklist_input.as_str().trim());
        if !self.kb_layouts_input.as_str().trim().is_empty() {
            self.cfg.kb_layout =
                InlineStr::from_str_truncate(self.kb_layouts_input.as_str().trim());
        }
        self.cfg.kb_variant = InlineStr::from_str_truncate(self.kb_variant_input.as_str().trim());

        Some(ApplySnapshot {
            cfg: self.cfg.clone(),
            live_system: self.live_system,
            user_dirs: self.user_dirs,
            mime_rows: self.mime_rows.clone(),
            shortcuts: self.shortcuts.clone(),
        })
    }

    fn apply_config_live(&mut self) {
        // CLI --apply has no event loop; load the same real models synchronously.
        if self.discovery_pending {
            self.discovery_pending = false;
            self.install_discovery(background::Discovery::load(()));
        }
        if let Some(snapshot) = self.prepare_apply_snapshot() {
            self.status = snapshot.run().unwrap_or_else(|status| status);
        }
    }

    fn draw_search_results(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) {
        let w = canvas.width() as f32;
        canvas.draw_text(
            text,
            "Resultados de búsqueda",
            UiRect::new(28.0, 70.0, w - 56.0, 36.0),
            theme.text_primary,
            24.0,
        );
        let mut count = 0;
        for idx in 0..SettingsCategory::ALL.len() + APPEARANCE_TABS.len() {
            let (label, matches) = if idx < SettingsCategory::ALL.len() {
                let cat = SettingsCategory::ALL[idx];
                let q = self.search_query.as_str();
                (
                    cat.label(),
                    settings_search_matches(cat.label(), q)
                        || settings_search_matches(cat.subtitle(), q)
                        || settings_search_matches(cat.search_keywords(), q),
                )
            } else {
                let tab = APPEARANCE_TABS[idx - SettingsCategory::ALL.len()];
                (
                    tab,
                    settings_search_matches(tab, self.search_query.as_str()),
                )
            };
            if !matches {
                continue;
            }
            let width = (w - 64.0) * 0.5;
            let row = UiRect::new(
                28.0 + (count % 2) as f32 * (width + 8.0),
                118.0 + (count / 2) as f32 * 40.0,
                width,
                34.0,
            );
            count += 1;
            let hovered = row.contains(input.pointer_pos.0, input.pointer_pos.1);
            RectWidget::rounded(
                row,
                if hovered {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                },
                6.0,
            )
            .draw(canvas, theme);
            canvas.draw_text(text, label, row.inset(8.0), theme.text_primary, 13.0);
            if hovered && input.pointer_just_released {
                if idx < SettingsCategory::ALL.len() {
                    self.view = ViewMode::Category(SettingsCategory::ALL[idx]);
                } else {
                    self.view = ViewMode::Category(SettingsCategory::Appearance);
                    self.appearance_tab = idx - SettingsCategory::ALL.len();
                }
                self.search_query = InlineStr::new();
                self.search_focused = false;
                self.open_dropdown = ActiveDropdown::None;
                self.focus_field = 0;
                break;
            }
        }
        if count == 0 {
            canvas.draw_text(
                text,
                "No hay opciones que coincidan. Prueba con colores, fuente o panel.",
                UiRect::new(28.0, 122.0, w - 56.0, 28.0),
                theme.text_secondary,
                14.0,
            );
        }
    }

    fn draw_hub(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let content_r = UiRect::new(28.0, 126.0, w - 56.0, h - 180.0);

        canvas.draw_text(
            text,
            "Haz tuyo tu espacio",
            UiRect::new(28.0, 66.0, w - 56.0, 34.0),
            theme.text_primary,
            26.0,
        );
        canvas.draw_text(
            text,
            "Personaliza ArenaDE y administra tus preferencias",
            UiRect::new(28.0, 100.0, w - 56.0, 24.0),
            theme.text_secondary,
            13.0,
        );
        let cols = 3usize;
        let rows = SettingsCategory::ALL.len().div_ceil(cols);
        let gap = 12.0;
        let card_w = (content_r.w - gap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = (content_r.h - gap * (rows as f32 - 1.0)) / rows as f32;

        for (idx, &cat) in SettingsCategory::ALL.iter().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            let card_r = UiRect::new(
                content_r.x + col as f32 * (card_w + gap),
                content_r.y + row as f32 * (card_h + gap),
                card_w,
                card_h,
            );
            let hovered = card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            let fill = if hovered {
                theme.bg_hover
            } else {
                theme.bg_panel
            };
            let border = if hovered {
                theme.border_focus
            } else {
                theme.border
            };
            RectWidget::rounded_bordered(card_r, fill, border, 10.0).draw(canvas, theme);

            let icon_sz = 36.0;
            let icon_r = UiRect::new(
                card_r.x + 14.0,
                card_r.y + (card_r.h - icon_sz) * 0.5,
                icon_sz,
                icon_sz,
            );
            let drew_icon =
                self.icons
                    .draw_icon(canvas, cat.icon_name(), icon_r, theme.text_primary);
            if !drew_icon {
                RectWidget::bordered(icon_r, theme.accent, theme.border).draw(canvas, theme);
                let abbr = &cat.short_label()[..cat.short_label().len().min(2)];
                canvas.draw_text_aligned(
                    text,
                    abbr,
                    icon_r,
                    theme.text_on_accent,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Center,
                );
            }

            let text_x = icon_r.x + icon_sz + 12.0;
            let text_w = (card_r.x + card_r.w - 10.0 - text_x).max(40.0);
            let title_r = UiRect::new(text_x, card_r.y + 18.0, text_w, 22.0);
            let sub_r = UiRect::new(text_x, card_r.y + 42.0, text_w, 36.0);
            canvas.draw_text(
                text,
                cat.label(),
                title_r,
                theme.text_primary,
                theme.font_size + 0.5,
            );
            canvas.draw_text(
                text,
                cat.subtitle(),
                sub_r,
                theme.text_secondary,
                theme.font_size - 2.0,
            );

            if hovered && input.pointer_just_released {
                self.view = ViewMode::Category(cat);
                self.open_dropdown = ActiveDropdown::None;
                self.focus_field = 0;
            }
        }
    }

    fn draw_sidebar_user_header(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        area: UiRect,
    ) {
        let avatar_r = UiRect::new(area.x + 6.0, area.y + 4.0, 34.0, 34.0);
        RectWidget::rounded(avatar_r, theme.bg_widget, 17.0).draw(canvas, theme);
        let mut initial = InlineStr::<4>::new();
        let _ = write!(
            initial,
            "{}",
            self.user_display_name
                .as_str()
                .chars()
                .next()
                .unwrap_or('U')
                .to_ascii_uppercase()
        );
        canvas.draw_text_aligned(
            text,
            initial.as_str(),
            avatar_r,
            theme.text_primary,
            14.0,
            theme.line_height,
            TextAlign::Center,
        );
        canvas.draw_text(
            text,
            self.user_display_name.as_str(),
            UiRect::new(area.x + 48.0, area.y + 4.0, area.w - 52.0, 18.0),
            theme.text_primary,
            13.0,
        );
        canvas.draw_text(
            text,
            "ArenaDE",
            UiRect::new(area.x + 48.0, area.y + 22.0, area.w - 52.0, 16.0),
            theme.text_secondary,
            11.0,
        );
    }

    fn draw_sidebar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        sidebar_r: UiRect,
        active: SettingsCategory,
    ) {
        let (user_r, rest) = sidebar_r.inset(4.0).split_top(44.0);
        self.draw_sidebar_user_header(canvas, text, theme, user_r);
        let (_, mut rest) = rest.split_top(6.0);

        let (hub_r, r2) = rest.split_top(32.0);
        rest = r2;
        if ButtonWidget::new(hub_r, "← Inicio")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.view = ViewMode::Hub;
            self.open_dropdown = ActiveDropdown::None;
            return;
        }
        let (_, r3) = rest.split_top(6.0);
        rest = r3;

        let viewport = rest;
        let content_height = SettingsCategory::ALL.len() as f32 * 36.0;
        let track = self
            .sidebar_scroll
            .viewport(viewport, content_height, 36.0, input);
        for (index, &cat) in SettingsCategory::ALL.iter().enumerate() {
            let row_r = UiRect::new(
                viewport.x,
                viewport.y + index as f32 * 36.0 - self.sidebar_scroll.offset(),
                viewport.w - if track.is_some() { 20.0 } else { 0.0 },
                36.0,
            );
            if row_r.y < viewport.y || row_r.y + row_r.h > viewport.y + viewport.h + 0.5 {
                continue;
            }
            let is_sel = cat == active;
            let hovered = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if is_sel || hovered {
                let bg = if is_sel {
                    theme.bg_active
                } else {
                    theme.bg_hover
                };
                RectWidget::rounded(row_r.inset(2.0), bg, 4.0).draw(canvas, theme);
            }
            if is_sel {
                RectWidget::rounded(
                    UiRect::new(row_r.x + 2.0, row_r.y + 10.0, 3.0, 16.0),
                    theme.accent,
                    1.5,
                )
                .draw(canvas, theme);
            }

            let icon_r = UiRect::new(row_r.x + 6.0, row_r.y + 6.0, 20.0, 20.0);
            let fg = theme.text_primary;
            let _ = self.icons.draw_icon(canvas, cat.icon_name(), icon_r, fg);
            let lbl_r = UiRect::new(row_r.x + 32.0, row_r.y + 4.0, row_r.w - 36.0, 24.0);
            canvas.draw_text_aligned(
                text,
                cat.short_label(),
                lbl_r,
                fg,
                theme.font_size - 0.5,
                theme.line_height,
                TextAlign::Left,
            );
            if hovered && input.pointer_just_released {
                self.view = ViewMode::Category(cat);
                self.open_dropdown = ActiveDropdown::None;
                self.focus_field = 0;
            }
        }
        if let Some(track) = track {
            self.sidebar_scroll.draw_scrollbar(
                canvas,
                input,
                theme,
                track,
                viewport.h,
                content_height,
            );
        }
    }

    fn draw_appearance_overview(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        canvas.draw_text(
            text,
            "Selecciona un tema para empezar",
            UiRect::new(area.x, area.y, area.w, 26.0),
            theme.text_secondary,
            14.0,
        );
        let count = PRESETS.len() as f32;
        let tile_w = (area.w - 8.0 * (count - 1.0)) / count;
        for (idx, preset) in PRESETS.iter().enumerate() {
            let preview = self.appearance_previews[idx];
            let tile = UiRect::new(
                area.x + idx as f32 * (tile_w + 8.0),
                area.y + 34.0,
                tile_w,
                78.0,
            );
            let selected = self.cfg.theme_preset.as_str() == preset.preset_id;
            RectWidget::rounded_bordered(
                tile,
                preview.bg_window,
                if selected { theme.accent } else { theme.border },
                8.0,
            )
            .draw(canvas, theme);
            RectWidget::rounded(
                UiRect::new(tile.x + 12.0, tile.y + 12.0, tile.w - 24.0, 42.0),
                preview.bg_widget,
                4.0,
            )
            .draw(canvas, theme);
            RectWidget::rounded(
                UiRect::new(tile.x + tile.w - 34.0, tile.y + 42.0, 22.0, 6.0),
                preview.accent,
                2.0,
            )
            .draw(canvas, theme);
            canvas.draw_text(
                text,
                PRESET_LABELS[idx],
                UiRect::new(tile.x + 6.0, tile.y + 57.0, tile.w - 12.0, 20.0),
                preview.text_primary,
                11.0,
            );
            if tile.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_released
            {
                apply_preset_to_config(&mut self.cfg, preset);
                self.sync_inputs_from_cfg();
            }
        }
        let descriptions = [
            "Acento y colores de la interfaz",
            "Aplicaciones externas",
            "Estilo de los iconos",
            "Familia y tamaño del texto",
            "Imagen del escritorio",
            "Tema y tamaño del puntero",
            "Paletas completas del escritorio",
            "Más opciones de personalización",
            "Fondo de la pantalla de bloqueo",
            "Icono y aspecto del menú",
            "Opciones del menú contextual del explorador",
            "Mica y temas propios del navegador",
        ];
        let gap = 8.0;
        let columns = 3;
        let card_w = (area.w - gap * (columns - 1) as f32) / columns as f32;
        let card_h =
            ((area.h - 136.0) / APPEARANCE_TABS.len().div_ceil(columns) as f32 - gap).min(62.0);
        for (row, idx) in APPEARANCE_ORDER.into_iter().enumerate() {
            let card = UiRect::new(
                area.x + (row % columns) as f32 * (card_w + gap),
                area.y + 136.0 + (row / columns) as f32 * (card_h + gap),
                card_w,
                card_h,
            );
            let hovered = card.contains(input.pointer_pos.0, input.pointer_pos.1);
            RectWidget::rounded_bordered(
                card,
                if hovered {
                    theme.bg_hover
                } else {
                    theme.bg_widget
                },
                theme.border,
                8.0,
            )
            .draw(canvas, theme);
            canvas.draw_text(
                text,
                APPEARANCE_TABS[idx],
                UiRect::new(card.x + 14.0, card.y + 8.0, card.w - 40.0, 22.0),
                theme.text_primary,
                14.0,
            );
            canvas.draw_text(
                text,
                descriptions[idx],
                UiRect::new(card.x + 14.0, card.y + 30.0, card.w - 40.0, 20.0),
                theme.text_secondary,
                11.0,
            );
            canvas.draw_text(
                text,
                "›",
                UiRect::new(card.x + card.w - 24.0, card.y + 14.0, 18.0, 26.0),
                theme.text_secondary,
                20.0,
            );
            if hovered && input.pointer_just_released {
                self.appearance_tab = idx;
                self.appearance_scroll.reset();
                self.open_dropdown = ActiveDropdown::None;
                self.focus_field = 0;
            }
        }
    }

    fn draw_appearance_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        if self.appearance_tab == APPEARANCE_TABS.len() {
            self.draw_appearance_overview(canvas, text, input, theme, area);
            return;
        }
        let (heading, rest) = area.split_top(34.0);
        canvas.draw_text(
            text,
            APPEARANCE_TABS[self.appearance_tab],
            heading,
            theme.text_primary,
            theme.font_size + 1.0,
        );
        let body = rest.inset(6.0);
        match self.appearance_tab {
            0 => self.draw_appearance_theme_tab(canvas, text, input, theme, bump, body),
            1 => self.draw_appearance_gtk_qt_tab(canvas, text, input, theme, bump, body),
            2 | 5 => self.draw_appearance_icons_cursor_tab(canvas, text, input, theme, bump, body),
            3 => self.draw_appearance_font_tab(canvas, text, input, theme, bump, body),
            6 => self.draw_appearance_presets(canvas, text, input, theme, body),
            7 => self.draw_appearance_extras(canvas, text, input, theme, bump, body),
            8 => self.draw_lock_appearance(canvas, text, input, theme, bump, body),
            9 => self.draw_menu_appearance(canvas, text, input, theme, bump, body),
            10 => self.draw_context_menu_page(canvas, text, input, theme, bump, body),
            11 => self.draw_browser_appearance(canvas, text, input, theme, body),
            _ => self.draw_appearance_wallpaper_tab(canvas, text, input, theme, bump, body),
        }
    }

    fn draw_appearance_sidebar(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        let (user_r, rest) = area.inset(4.0).split_top(44.0);
        self.draw_sidebar_user_header(canvas, text, theme, user_r);
        let (_, rest) = rest.split_top(6.0);
        let (back, rest) = rest.split_top(32.0);
        if ButtonWidget::new(
            back,
            if self.appearance_tab == APPEARANCE_TABS.len() {
                "← Todas las categorías"
            } else {
                "← Personalización"
            },
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            if self.appearance_tab == APPEARANCE_TABS.len() {
                self.view = ViewMode::Hub;
            } else {
                self.appearance_tab = APPEARANCE_TABS.len();
            }
            self.open_dropdown = ActiveDropdown::None;
        }
        let icons = [
            "preferences-desktop-color",
            "preferences-desktop-theme",
            "preferences-desktop-icons",
            "preferences-desktop-font",
            "preferences-desktop-wallpaper",
            "input-mouse",
            "preferences-desktop-theme",
            "preferences-other",
            "system-lock-screen",
            "applications-other",
            "preferences-system",
            "internet-web-browser",
        ];
        let order = APPEARANCE_ORDER;
        let viewport = UiRect::new(rest.x, rest.y + 6.0, rest.w, (rest.h - 8.0).max(1.0));
        let height = ((rest.h - 8.0) / order.len() as f32).clamp(36.0, 40.0);
        let content_height = order.len() as f32 * height;
        let track = self
            .sidebar_scroll
            .viewport(viewport, content_height, height, input);
        for (row, idx) in order.into_iter().enumerate() {
            let rect = UiRect::new(
                viewport.x,
                viewport.y + row as f32 * height - self.sidebar_scroll.offset(),
                viewport.w - if track.is_some() { 20.0 } else { 0.0 },
                height,
            );
            if rect.y < viewport.y || rect.y + rect.h > viewport.y + viewport.h + 0.5 {
                continue;
            }
            let selected = self.appearance_tab == idx;
            let hovered = rect.contains(input.pointer_pos.0, input.pointer_pos.1);
            let fg = theme.text_primary;
            if selected || hovered {
                let fill = if selected {
                    theme.bg_active
                } else {
                    theme.bg_hover
                };
                RectWidget::rounded(rect.inset(2.0), fill, 4.0).draw(canvas, theme);
            }
            if selected {
                RectWidget::rounded(
                    UiRect::new(rect.x + 2.0, rect.y + 10.0, 3.0, 16.0),
                    theme.accent,
                    1.5,
                )
                .draw(canvas, theme);
            }
            let icon = UiRect::new(rect.x + 12.0, rect.y + 10.0, 22.0, 22.0);
            if !self.icons.draw_icon(canvas, icons[idx], icon, fg) {
                RectWidget::bordered(icon, theme.bg_hover, theme.border).draw(canvas, theme);
                canvas.draw_text_aligned(
                    text,
                    ["P", "G", "I", "Aa", "F", "C", "T", "A", "B", "M", "M", "N"][idx],
                    icon,
                    theme.text_primary,
                    16.0,
                    theme.line_height,
                    TextAlign::Center,
                );
            }
            canvas.draw_text_aligned(
                text,
                APPEARANCE_TABS[idx],
                UiRect::new(rect.x + 44.0, rect.y + 10.0, rect.w - 50.0, 24.0),
                fg,
                theme.font_size.min(14.0),
                theme.line_height,
                TextAlign::Left,
            );
            if hovered && input.pointer_just_released {
                self.appearance_tab = idx;
                self.appearance_scroll.reset();
                self.open_dropdown = ActiveDropdown::None;
                self.focus_field = 0;
            }
        }
        if let Some(track) = track {
            self.sidebar_scroll.draw_scrollbar(
                canvas,
                input,
                theme,
                track,
                viewport.h,
                content_height,
            );
        }
    }

    fn draw_appearance_extras(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        canvas.draw_text(
            text,
            "Logo del menú: icono del tema o imagen PNG/SVG.",
            UiRect::new(area.x, area.y, area.w, 28.0),
            theme.text_secondary,
            theme.font_size,
        );
        let row = UiRect::new(area.x, area.y + 42.0, area.w, 32.0);
        let (label, controls) = row.split_left(150.0);
        canvas.draw_text(
            text,
            "Icono o imagen:",
            label,
            theme.text_primary,
            theme.font_size,
        );
        let field = UiRect::new(controls.x, controls.y, (controls.w - 108.0).max(80.0), 28.0);
        if (TextInputWidget {
            rect: field,
            placeholder: "start-here o /ruta/logo.png",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.panel_menu_icon_input,
        )
        .clicked
        {
            self.focus_field = 0;
        }
        if ButtonWidget::new(
            UiRect::new(field.x + field.w + 8.0, row.y, 100.0, 28.0),
            "Buscar...",
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            self.open_menu_icon_picker();
        }
        let preview = UiRect::new(area.x, area.y + 96.0, area.w, 112.0);
        RectWidget::bordered(preview, theme.bg_panel, theme.border).draw(canvas, theme);
        let icon = UiRect::new(preview.x + 20.0, preview.y + 24.0, 64.0, 64.0);
        let spec = self.panel_menu_icon_input.as_str().trim();
        let drawn = self.icons.draw_icon(canvas, spec, icon, theme.text_primary);
        if !drawn {
            RectWidget::bordered(icon, theme.bg_hover, theme.border).draw(canvas, theme);
            canvas.draw_text_aligned(
                text,
                "?",
                icon,
                theme.text_secondary,
                28.0,
                theme.line_height,
                TextAlign::Center,
            );
        }
        canvas.draw_text(
            text,
            if drawn {
                "Vista previa del logo"
            } else {
                "No se pudo cargar el icono"
            },
            UiRect::new(preview.x + 104.0, preview.y + 28.0, preview.w - 120.0, 28.0),
            theme.text_primary,
            theme.font_size,
        );
        canvas.draw_text(
            text,
            "Pulsa Aplicar para actualizar el menú del panel.",
            UiRect::new(preview.x + 104.0, preview.y + 60.0, preview.w - 120.0, 28.0),
            theme.text_secondary,
            theme.font_size - 1.0,
        );
        if ButtonWidget::new(
            UiRect::new(area.x, area.y + 228.0, 160.0, 28.0),
            "Restablecer",
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            self.panel_menu_icon_input = InlineStr::from_str_truncate("start-here");
        }
        CheckboxWidget::new(
            UiRect::new(area.x, area.y + 284.0, area.w, 28.0),
            "Reproducir sonido de inicio",
        )
        .show(
            canvas,
            text,
            input,
            theme,
            &mut self.cfg.startup_sound_enabled,
        );
        canvas.draw_text(
            text,
            "El cambio de sonido se aplicará en la próxima sesión.",
            UiRect::new(area.x, area.y + 320.0, area.w, 26.0),
            theme.text_secondary,
            theme.font_size - 1.0,
        );
    }

    fn open_menu_icon_picker(&mut self) {
        if self.menu_icon_picker_rx.is_none() {
            self.menu_icon_picker_pending = true;
        }
    }

    fn start_menu_icon_picker(&mut self) {
        if self.menu_icon_picker_rx.is_some() {
            return;
        }
        let current = self.panel_menu_icon_input;
        let (tx, rx) = std::sync::mpsc::channel();
        self.menu_icon_picker_rx = Some(rx);
        self.status = InlineStr::from_str_truncate("Selecciona una imagen PNG o SVG para el logo");
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let mut command = core_ui::applet_command("rx-fm");
            command.arg("--pick-image");
            if Path::new(current.as_str()).is_absolute() {
                command.arg(current.as_str());
            }
            if let Ok(output) = command.output() {
                if output.status.success() {
                    let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
                    if !chosen.is_empty() {
                        let _ = tx.send(chosen);
                    }
                }
            }
            drop(tx);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn poll_menu_icon_picker(&mut self) {
        let Some(ref rx) = self.menu_icon_picker_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(chosen) => {
                if valid_menu_icon_spec(&chosen) && Path::new(&chosen).is_absolute() {
                    self.panel_menu_icon_input = InlineStr::from_str_truncate(&chosen);
                    self.status = InlineStr::from_str_truncate(
                        "Logo seleccionado (pulsa Aplicar para guardar)",
                    );
                } else {
                    self.status = InlineStr::from_str_truncate(
                        "Elige un PNG/SVG existente con una ruta de hasta 127 bytes",
                    );
                }
                self.menu_icon_picker_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.menu_icon_picker_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn draw_appearance_presets(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        if input.key_up || input.key_down {
            let current = PRESETS
                .iter()
                .position(|preset| preset.preset_id == self.cfg.theme_preset.as_str())
                .unwrap_or(0);
            let next = if input.key_down {
                (current + 1).min(PRESETS.len() - 1)
            } else {
                current.saturating_sub(1)
            };
            if next != current {
                apply_preset_to_config(&mut self.cfg, &PRESETS[next]);
                self.sync_inputs_from_cfg();
            }
        }
        let height = (area.h / PRESETS.len() as f32).min(56.0);
        for (idx, preset) in PRESETS.iter().enumerate() {
            let row = UiRect::new(area.x, area.y + idx as f32 * height, area.w, height - 4.0);
            let selected = self.cfg.theme_preset.as_str() == preset.preset_id;
            let hovered = row.contains(input.pointer_pos.0, input.pointer_pos.1);
            draw_win11_card(canvas, theme, row, hovered || selected);
            if selected {
                RectWidget::rounded(
                    UiRect::new(row.x + 2.0, row.y + (row.h - 20.0) * 0.5, 3.0, 20.0),
                    theme.accent,
                    1.5,
                )
                .draw(canvas, theme);
            }
            let preview = self.appearance_previews[idx];
            let panel = UiRect::new(row.x + 12.0, row.y + 8.0, 108.0, row.h - 16.0);
            RectWidget::rounded_bordered(panel, preview.bg_panel, preview.border, 6.0)
                .draw(canvas, theme);
            RectWidget::rounded(
                UiRect::new(panel.x + 4.0, panel.y + 4.0, 22.0, panel.h - 8.0),
                preview.accent,
                3.0,
            )
            .draw(canvas, theme);
            canvas.draw_text(
                text,
                "1   2",
                UiRect::new(panel.x + 32.0, panel.y + 4.0, 70.0, 24.0),
                preview.text_primary,
                theme.font_size,
            );
            canvas.draw_text(
                text,
                PRESET_LABELS[idx],
                UiRect::new(
                    row.x + 134.0,
                    row.y + (row.h - 24.0) * 0.5,
                    row.w - 144.0,
                    24.0,
                ),
                theme.text_primary,
                theme.font_size,
            );
            if hovered && input.pointer_just_released {
                apply_preset_to_config(&mut self.cfg, preset);
                self.sync_inputs_from_cfg();
            }
        }
    }

    fn draw_appearance_theme_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let mut y = area.y;

        // Card 1: Elige tu modo (Oscuro / Claro / Acrylic)
        let card1 = UiRect::new(area.x, y, area.w, 60.0);
        draw_win11_card(canvas, theme, card1, false);
        canvas.draw_text(
            text,
            "Elige tu modo",
            UiRect::new(card1.x + 16.0, card1.y + 10.0, 260.0, 20.0),
            theme.text_primary,
            13.5,
        );
        canvas.draw_text(
            text,
            "Cambiar los colores de ArenaDE y aplicaciones GTK",
            UiRect::new(card1.x + 16.0, card1.y + 32.0, 320.0, 18.0),
            theme.text_secondary,
            11.5,
        );
        let modes = [
            ("Oscuro", "Arena-Dark", true),
            ("Claro", "Arena-Light", false),
            ("Acrylic", "Arena-Acrylic", true),
        ];
        let btn_w = 82.0;
        let start_x = card1.x + card1.w - (btn_w * 3.0 + 12.0 + 14.0);
        for (i, (label, gtk_name, is_dark)) in modes.into_iter().enumerate() {
            let r = UiRect::new(
                start_x + i as f32 * (btn_w + 6.0),
                card1.y + 15.0,
                btn_w,
                30.0,
            );
            let active = self.cfg.gtk_theme.as_str().eq_ignore_ascii_case(gtk_name);
            let variant = if active {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            };
            let mut btn = ButtonWidget::new(r, label);
            btn.variant = variant;
            if btn.show(canvas, text, input, theme).clicked {
                self.cfg.theme.is_dark = is_dark;
                self.cfg.gtk_theme = InlineStr::from_str_truncate(gtk_name);
                if !self.cfg.auto_accent_from_wallpaper {
                    let def_acc = if is_dark {
                        ColorRgba::rgb(0xed, 0x91, 0xaa)
                    } else {
                        ColorRgba::rgb(0xb8, 0x32, 0x5a)
                    };
                    if self.cfg.theme.accent == Theme::lxqt_dark().accent {
                        self.cfg.theme.accent = def_acc;
                        self.cfg.theme.text_on_accent = core_ui::gtk_theme::contrast_fg(def_acc);
                    }
                }
                self.status.clear();
                let _ = write!(
                    self.status,
                    "Modo {label} seleccionado (pulsa Aplicar para guardar)"
                );
            }
        }
        y += 66.0;

        // Card 2: Color de énfasis (Automático desde wallpaper + grilla Win11 + Hex)
        let card2 = UiRect::new(area.x, y, area.w, 232.0);
        draw_win11_card(canvas, theme, card2, false);
        canvas.draw_text(
            text,
            "Color de énfasis",
            UiRect::new(card2.x + 16.0, card2.y + 10.0, 260.0, 20.0),
            theme.text_primary,
            13.5,
        );
        canvas.draw_text(
            text,
            "Automático desde fondo de pantalla o manual",
            UiRect::new(card2.x + 16.0, card2.y + 30.0, 320.0, 18.0),
            theme.text_secondary,
            11.5,
        );
        let auto_sw_r = UiRect::new(card2.x + card2.w - 170.0, card2.y + 14.0, 154.0, 28.0);
        let mut auto_acc = self.cfg.auto_accent_from_wallpaper;
        if draw_win11_switch(canvas, text, input, theme, auto_sw_r, &mut auto_acc) {
            self.cfg.auto_accent_from_wallpaper = auto_acc;
            if auto_acc {
                self.refresh_wallpaper_colors_if_needed();
                self.color_input = ArenaConfig::format_hex_color(self.cfg.theme.accent);
                self.status =
                    InlineStr::from_str_truncate("Acento automático desde wallpaper activado");
            }
        }

        // 24-color Win11 swatch grid (8x3)
        let sw_sz = 28.0;
        let sw_gap = 6.0;
        let gx = card2.x + 16.0;
        let gy = card2.y + 62.0;
        for (idx, swatch_c) in WIN11_SWATCHES.into_iter().enumerate() {
            let col = idx % 8;
            let row = idx / 8;
            let sr = UiRect::new(
                gx + col as f32 * (sw_sz + sw_gap),
                gy + row as f32 * (sw_sz + sw_gap),
                sw_sz,
                sw_sz,
            );
            let is_sel = !self.cfg.auto_accent_from_wallpaper && self.cfg.theme.accent == swatch_c;
            let border = if is_sel {
                ColorRgba::rgb(255, 255, 255)
            } else {
                ColorRgba::rgba(255, 255, 255, 30)
            };
            RectWidget::rounded_bordered(sr, swatch_c, border, 4.0).draw(canvas, theme);
            if sr.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_released
            {
                self.cfg.auto_accent_from_wallpaper = false;
                self.cfg.theme.accent = swatch_c;
                self.cfg.theme.border_focus = swatch_c;
                self.cfg.theme.text_on_accent = core_ui::gtk_theme::contrast_fg(swatch_c);
                self.color_input = ArenaConfig::format_hex_color(swatch_c);
                self.status =
                    InlineStr::from_str_truncate("Color de énfasis actualizado (pulsa Aplicar)");
            }
        }

        // Custom Hex input row inside Card 2
        let hex_y = card2.y + 184.0;
        let preview_r = UiRect::new(card2.x + 16.0, hex_y + 2.0, 26.0, 26.0);
        RectWidget::rounded_bordered(preview_r, self.cfg.theme.accent, theme.border, 4.0)
            .draw(canvas, theme);
        let hex_r = UiRect::new(card2.x + 50.0, hex_y, 112.0, 30.0);
        let hex_res = TextInputWidget {
            rect: hex_r,
            placeholder: "#ED91AA",
            password_mode: false,
            focused: self.focus_field == 0,
        }
        .show(canvas, text, input, theme, bump, &mut self.color_input);
        if hex_res.clicked {
            self.focus_field = 0;
        }
        let apply_hex_r = UiRect::new(hex_r.x + hex_r.w + 8.0, hex_y, 108.0, 30.0);
        if ButtonWidget::new(apply_hex_r, "Aplicar Hex")
            .show(canvas, text, input, theme)
            .clicked
            || hex_res.submitted
        {
            if let Some(c) = ArenaConfig::parse_hex_color_str(self.color_input.as_str()) {
                self.cfg.auto_accent_from_wallpaper = false;
                self.cfg.theme.accent = c;
                self.cfg.theme.border_focus = c;
                self.cfg.theme.text_on_accent = core_ui::gtk_theme::contrast_fg(c);
                self.color_input = ArenaConfig::format_hex_color(c);
                self.status =
                    InlineStr::from_str_truncate("Color actualizado (pulsa Aplicar para guardar)");
            } else {
                self.status = InlineStr::from_str_truncate("Hex inválido (usa #RRGGBB)");
            }
        }
        if area.w >= 470.0 {
            if let Some(wp) = self.cached_wallpaper_colors {
                let len = (wp.palette_len as usize).min(4);
                if len > 0 {
                    let wp_x = apply_hex_r.x + apply_hex_r.w + 16.0;
                    canvas.draw_text(
                        text,
                        "Fondo:",
                        UiRect::new(wp_x, hex_y + 5.0, 44.0, 20.0),
                        theme.text_secondary,
                        11.5,
                    );
                    for (idx, &raw_c) in wp.palette[..len].iter().enumerate() {
                        let c = core_ui::gtk_theme::adapt_accent_for_mode(
                            raw_c,
                            self.cfg.theme.is_dark,
                        );
                        let sr =
                            UiRect::new(wp_x + 46.0 + idx as f32 * 30.0, hex_y + 2.0, 26.0, 26.0);
                        let is_sel = self.cfg.theme.accent == c;
                        let border = if is_sel {
                            ColorRgba::rgb(255, 255, 255)
                        } else {
                            ColorRgba::rgba(255, 255, 255, 36)
                        };
                        RectWidget::rounded_bordered(sr, c, border, 4.0).draw(canvas, theme);
                        if sr.contains(input.pointer_pos.0, input.pointer_pos.1)
                            && input.pointer_just_released
                        {
                            self.cfg.auto_accent_from_wallpaper = false;
                            self.cfg.theme.accent = c;
                            self.cfg.theme.border_focus = c;
                            self.cfg.theme.text_on_accent = core_ui::gtk_theme::contrast_fg(c);
                            self.color_input = ArenaConfig::format_hex_color(c);
                            self.status = InlineStr::from_str_truncate(
                                "Color del fondo seleccionado (pulsa Aplicar)",
                            );
                        }
                    }
                }
            }
        }
        y += 238.0;

        // Card 3: Mostrar color de énfasis en bordes de ventana
        let card3 = UiRect::new(area.x, y, area.w, 58.0);
        draw_win11_card(canvas, theme, card3, false);
        canvas.draw_text(
            text,
            "Mostrar color de énfasis en bordes de ventana",
            UiRect::new(card3.x + 16.0, card3.y + 10.0, 380.0, 20.0),
            theme.text_primary,
            13.5,
        );
        canvas.draw_text(
            text,
            "Pinta el borde de las ventanas GTK activas con el color de énfasis",
            UiRect::new(card3.x + 16.0, card3.y + 30.0, 420.0, 18.0),
            theme.text_secondary,
            11.5,
        );
        let border_sw_r = UiRect::new(card3.x + card3.w - 170.0, card3.y + 14.0, 154.0, 28.0);
        let mut accent_border = self.cfg.accent_window_border;
        if draw_win11_switch(canvas, text, input, theme, border_sw_r, &mut accent_border) {
            self.cfg.accent_window_border = accent_border;
            self.status =
                InlineStr::from_str_truncate("Borde de ventana actualizado (pulsa Aplicar)");
        }
    }

    fn draw_appearance_gtk_qt_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(150.0);
        canvas.draw_text(text, "Tema GTK:", lbl1, theme.text_primary, theme.font_size);
        let gtk_idx = find_inline_idx(&self.gtk_themes, self.cfg.gtk_theme.as_str());
        {
            let gtk_opts = inline_slice_to_arena(bump, &self.gtk_themes);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(ctrl1.x, ctrl1.y, ctrl1.w, 28.0),
                gtk_opts.as_slice(),
                gtk_idx,
                ActiveDropdown::GtkTheme,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(150.0);
        canvas.draw_text(
            text,
            "Plataforma Qt:",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        let qt_idx = find_option_idx(&QT_PLATFORM_OPTIONS, self.cfg.qt_platform_theme.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl2.x, ctrl2.y, ctrl2.w, 28.0),
            &QT_PLATFORM_OPTIONS,
            qt_idx,
            ActiveDropdown::QtPlatform,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (row3, rest) = rest.split_top(28.0);
        let mut csd = self.cfg.gtk_csd;
        if CheckboxWidget::new(
            UiRect::new(row3.x, row3.y, 320.0, 26.0),
            "Usar decoraciones GTK CSD",
        )
        .show(canvas, text, input, theme, &mut csd)
        .toggled
        {
            self.cfg.gtk_csd = csd;
        }

        let (_, rest) = rest.split_top(6.0);
        let (row4, _) = rest.split_top(28.0);
        let mut overlay = self.cfg.gtk_overlay_scrolling;
        if CheckboxWidget::new(
            UiRect::new(row4.x, row4.y, 380.0, 26.0),
            "Desplazamiento superpuesto GTK (overlay scrolling)",
        )
        .show(canvas, text, input, theme, &mut overlay)
        .toggled
        {
            self.cfg.gtk_overlay_scrolling = overlay;
        }
        let mut y = row4.y + row4.h + 24.0;
        canvas.draw_text(
            text,
            "Material de las ventanas Arena y GTK",
            UiRect::new(area.x, y, area.w, 30.0),
            theme.text_primary,
            theme.font_size + 2.0,
        );
        y += 38.0;
        for (index, (kind, label)) in [
            (core_ui::MaterialKind::Solid, "Sólido"),
            (core_ui::MaterialKind::Glass, "Transparente"),
            (core_ui::MaterialKind::Mica, "Mica · blur CPU"),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = UiRect::new(
                area.x + index as f32 * (area.w / 3.0),
                y,
                area.w / 3.0 - 8.0,
                34.0,
            );
            let mut button = ButtonWidget::new(rect, label);
            if self.cfg.window_material.kind == kind {
                button.variant = ButtonVariant::Accent;
            }
            if button.show(canvas, text, input, theme).clicked {
                self.cfg.window_material.kind = kind;
                self.material_dirty = true;
            }
        }
        y += 48.0;
        for (caption, value, maximum, dragging) in [
            (
                "Opacidad",
                &mut self.cfg.window_material.opacity,
                100.0,
                &mut self.material_opacity_drag,
            ),
            (
                "Desenfoque",
                &mut self.cfg.window_material.blur_radius,
                48.0,
                &mut self.material_radius_drag,
            ),
        ] {
            let label = CycleArena::alloc_fmt(bump, format_args!("{}: {}", caption, *value));
            canvas.draw_text(
                text,
                label,
                UiRect::new(area.x, y, 180.0, 34.0),
                theme.text_primary,
                theme.font_size,
            );
            let mut v = f32::from(*value);
            let mut slider = SliderWidget::new(
                UiRect::new(area.x + 185.0, y, area.w - 195.0, 30.0),
                0.0,
                maximum,
            );
            slider.step = 1.0;
            if slider.show(canvas, input, theme, &mut v, dragging).changed {
                *value = v.round() as u8;
                self.material_dirty = true;
            }
            y += 44.0;
        }
        canvas.draw_text(
            text,
            "Mica usa el fondo desenfocado. Aplicar actualiza también el tema GTK.",
            UiRect::new(area.x, y, area.w, 36.0),
            theme.text_secondary,
            theme.font_size - 1.0,
        );
    }

    fn draw_browser_appearance(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        use core_ui::config::BrowserAppearance;
        canvas.draw_text(
            text,
            "Apariencia del navegador",
            UiRect::new(area.x, area.y, area.w, 30.0),
            theme.text_primary,
            theme.font_size + 2.0,
        );
        for (index, (mode, label)) in [
            (BrowserAppearance::Automatic, "Automática"),
            (BrowserAppearance::Arena, "ArenaDE"),
            (BrowserAppearance::Own, "Propia"),
        ]
        .into_iter()
        .enumerate()
        {
            let width = area.w / 3.0;
            let rect = UiRect::new(
                area.x + index as f32 * width,
                area.y + 42.0,
                width - 8.0,
                34.0,
            );
            let mut button = ButtonWidget::new(rect, label);
            if self.cfg.browser_appearance == mode {
                button.variant = ButtonVariant::Accent;
            }
            if button.show(canvas, text, input, theme).clicked {
                self.cfg.browser_appearance = mode;
            }
        }
        for (index, label) in [
            "Automática: Firefox usa Mica con el tema predeterminado.",
            "Al elegir un tema personalizado, su apariencia tiene prioridad.",
            "ArenaDE: Firefox mantiene el material y los controles de ArenaDE.",
            "Propia: Firefox conserva tu CSS y deja de aplicar el estilo ArenaDE.",
            "Brave conserva sus temas; ArenaDE respeta su marco propio.",
            "Brave y Firefox gestionan su propia barra de título y botones de ventana.",
            "Pulsa Aplicar y reinicia los navegadores para cargar estos ajustes.",
        ]
        .into_iter()
        .enumerate()
        {
            canvas.draw_text(
                text,
                label,
                UiRect::new(area.x, area.y + 98.0 + index as f32 * 30.0, area.w, 28.0),
                theme.text_secondary,
                theme.font_size - 1.0,
            );
        }
    }

    fn draw_appearance_icons_cursor_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let cursor = self.appearance_tab == 5;
        let choices = if cursor {
            &self.cursor_themes
        } else {
            &self.icon_themes
        };
        let current = if cursor {
            self.cfg.cursor_theme.as_str()
        } else {
            self.cfg.icon_theme.as_str()
        };
        let mut selected = find_inline_idx(choices, current);
        let list = UiRect::new(area.x, area.y, area.w, area.h - 76.0);
        let mut widget = ListWidget::new(list, &[]);
        widget.row_height = 40.0;
        widget.focused = true;
        let list_res = widget.show_scrolled_with(
            canvas,
            text,
            input,
            theme,
            choices.len(),
            |index| ListItem {
                primary: choices[index].as_str(),
                secondary: None,
            },
            &mut selected,
            &mut self.appearance_scroll,
        );
        if list_res.selection_changed || list_res.activated_index.is_some() {
            if let Some(choice) = choices.get(selected).copied() {
                if cursor {
                    if choice != self.cfg.cursor_theme {
                        self.cfg.cursor_theme = choice;
                        self.status = InlineStr::from_str_truncate(
                            "Cursor seleccionado (pulsa Aplicar para guardar)",
                        );
                    }
                } else {
                    self.cfg.icon_theme = choice;
                    self.icons.set_theme(choice.as_str());
                }
            }
        }
        if cursor {
            let label = CycleArena::alloc_fmt(
                bump,
                format_args!("Tamaño del cursor: {} px", self.cfg.cursor_size),
            );
            canvas.draw_text(
                text,
                label,
                UiRect::new(area.x, list.y + list.h + 12.0, 230.0, 28.0),
                theme.text_primary,
                theme.font_size,
            );
            let mut size = self.cfg.cursor_size as f32;
            let mut slider = SliderWidget::new(
                UiRect::new(
                    area.x + 240.0,
                    list.y + list.h + 12.0,
                    (area.w - 240.0).max(60.0),
                    26.0,
                ),
                16.0,
                48.0,
            );
            slider.step = 4.0;
            if slider
                .show(canvas, input, theme, &mut size, &mut self.drag_cursor_size)
                .changed
            {
                let next_size = (size.round() as u32).clamp(16, 48);
                if next_size != self.cfg.cursor_size {
                    self.cfg.cursor_size = next_size;
                    self.status = InlineStr::from_str_truncate(
                        "Tamaño del cursor actualizado (pulsa Aplicar)",
                    );
                }
            }
        } else {
            for (idx, name) in [
                "folder",
                "document-new",
                "edit-undo",
                "media-playback-start",
            ]
            .iter()
            .enumerate()
            {
                self.icons.draw_icon(
                    canvas,
                    name,
                    UiRect::new(
                        area.x + idx as f32 * 56.0,
                        list.y + list.h + 16.0,
                        32.0,
                        32.0,
                    ),
                    theme.text_primary,
                );
            }
        }
    }

    fn draw_appearance_font_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(150.0);
        canvas.draw_text(text, "Familia:", lbl1, theme.text_primary, theme.font_size);
        let fam_idx = find_inline_idx(&self.font_families, self.cfg.font_family.as_str());
        {
            let fam_opts = inline_slice_to_arena(bump, &self.font_families);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(ctrl1.x, ctrl1.y, ctrl1.w, 28.0),
                fam_opts.as_slice(),
                fam_idx,
                ActiveDropdown::FontFamily,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(30.0);
        let (lbl2, ctrl2) = row2.split_left(150.0);
        let fs_label = CycleArena::alloc_fmt(
            bump,
            format_args!("Tamaño ({:.0} px):", self.cfg.theme.font_size),
        );
        canvas.draw_text(text, fs_label, lbl2, theme.text_primary, theme.font_size);
        let mut fs = self.cfg.theme.font_size;
        let mut sl = SliderWidget::new(UiRect::new(ctrl2.x, ctrl2.y, ctrl2.w, 26.0), 9.0, 24.0);
        sl.step = 1.0;
        if sl
            .show(canvas, input, theme, &mut fs, &mut self.drag_font)
            .changed
        {
            self.adjust_font_size(fs);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row3, rest) = rest.split_top(30.0);
        let (lbl3, ctrl3) = row3.split_left(150.0);
        let dpi_label = CycleArena::alloc_fmt(bump, format_args!("DPI ({}):", self.cfg.font_dpi));
        canvas.draw_text(text, dpi_label, lbl3, theme.text_primary, theme.font_size);
        let mut dpi = self.cfg.font_dpi as f32;
        let mut sl_dpi =
            SliderWidget::new(UiRect::new(ctrl3.x, ctrl3.y, ctrl3.w, 26.0), 72.0, 192.0);
        sl_dpi.step = 6.0;
        if sl_dpi
            .show(canvas, input, theme, &mut dpi, &mut self.drag_font_dpi)
            .changed
        {
            self.cfg.font_dpi = (dpi.round() as u32).clamp(72, 192);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row4, rest) = rest.split_top(38.0);
        let (lbl4, ctrl4) = row4.split_left(150.0);
        canvas.draw_text(text, "Hinting:", lbl4, theme.text_primary, theme.font_size);
        let hint_idx = find_option_idx(&FONT_HINTING_OPTIONS, self.cfg.font_hinting.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl4.x, ctrl4.y, ctrl4.w, 28.0),
            &FONT_HINTING_OPTIONS,
            hint_idx,
            ActiveDropdown::FontHinting,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(10.0);
        let (row5, _) = rest.split_top(28.0);
        let mut aa = self.cfg.font_antialias;
        if CheckboxWidget::new(
            UiRect::new(row5.x, row5.y, row5.w, 26.0),
            "Suavizado de fuentes (Antialiasing)",
        )
        .show(canvas, text, input, theme, &mut aa)
        .toggled
        {
            self.cfg.font_antialias = aa;
        }
        let sample = UiRect::new(area.x, area.y + 226.0, area.w, 94.0);
        RectWidget::bordered(sample, theme.bg_panel, theme.border).draw(canvas, theme);
        canvas.draw_text(
            text,
            "Vista previa",
            sample.inset(10.0),
            theme.text_secondary,
            13.0,
        );
        canvas.draw_text(
            text,
            "Aa Bb Cc — 0123456789",
            UiRect::new(sample.x + 12.0, sample.y + 40.0, sample.w - 24.0, 42.0),
            theme.text_primary,
            self.cfg.theme.font_size,
        );
    }

    fn commit_lock_color(&mut self) -> bool {
        let raw = self.lock_color_input.as_str();
        let Some(mut color) = raw
            .is_ascii()
            .then(|| ArenaConfig::parse_hex_color_str(raw))
            .flatten()
        else {
            self.status = InlineStr::from_str_truncate("Usa un color con formato #RRGGBB");
            return false;
        };
        let entry = LockColor::ALL[self.lock_color_index];
        color.a = self.cfg.lock_appearance.color(entry, &self.cfg.theme).a;
        self.cfg.lock_appearance.set_color(entry, Some(color));
        self.focus_field = 0;
        true
    }

    fn draw_menu_appearance(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row, rest) = area.split_top(42.0);
        let mut enabled = self.cfg.menu_transparency != 0;
        if CheckboxWidget::new(row, "Activar transparencia del menú")
            .show(canvas, text, input, theme, &mut enabled)
            .toggled
        {
            self.cfg.set_menu_opacity(if enabled { 80 } else { 100 });
        }
        let (row, rest) = rest.split_top(44.0);
        let (label, slider) = row.split_left(210.0);
        let caption = CycleArena::alloc_fmt(
            bump,
            format_args!("Opacidad: {} %", self.cfg.menu_opacity()),
        );
        canvas.draw_text(text, caption, label, theme.text_primary, theme.font_size);
        let mut value = f32::from(self.cfg.menu_opacity());
        let mut widget = SliderWidget::new(slider.inset(5.0), 0.0, 100.0);
        widget.step = 1.0;
        if widget
            .show(
                canvas,
                input,
                theme,
                &mut value,
                &mut self.lock_opacity_drag,
            )
            .changed
        {
            self.cfg.set_menu_opacity(value.round() as u8);
        }
        let (row, rest) = rest.split_top(42.0);
        CheckboxWidget::new(row, "Desenfocar el fondo del menú (blur)").show(
            canvas,
            text,
            input,
            theme,
            &mut self.cfg.menu_blur,
        );
        let (row, rest) = rest.split_top(42.0);
        CheckboxWidget::new(row, "Seguir el tema GTK elegido en Estilo GTK/Qt").show(
            canvas,
            text,
            input,
            theme,
            &mut self.cfg.menu_follow_gtk,
        );
        let (row, rest) = rest.split_top(42.0);
        let (field, buttons) = row.split_left(150.0);
        if self.focus_field != 1 {
            self.lock_color_input =
                ArenaConfig::format_hex_color(self.cfg.menu_color.unwrap_or(theme.bg_window));
        }
        if field.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_pressed {
            self.focus_field = 1;
        }
        if self.focus_field == 1
            && matches!(input.captured_shortcut.as_str(), "Control+A" | "Control+E")
        {
            self.lock_color_input.clear();
        }
        let result = TextInputWidget {
            rect: field.inset(3.0),
            placeholder: "#RRGGBB",
            password_mode: false,
            focused: self.focus_field == 1,
        }
        .show(canvas, text, input, theme, bump, &mut self.lock_color_input);
        let (apply, reset) = buttons.split_left(160.0);
        if ButtonWidget::new(apply.inset(3.0), "Cambiar color")
            .show(canvas, text, input, theme)
            .clicked
            || result.submitted
        {
            if let Some(color) = ArenaConfig::parse_hex_color_str(self.lock_color_input.as_str()) {
                self.cfg.menu_color = Some(color);
                self.focus_field = 0;
            } else {
                self.status = InlineStr::from_str_truncate("Usa #RRGGBB");
            }
        }
        if ButtonWidget::new(reset.inset(3.0), "Color del tema")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.cfg.menu_color = None;
            self.focus_field = 0;
        }
        canvas.draw_text(
            text,
            "Blur por CPU al abrir el menú. 100 % de opacidad = fondo sólido.",
            rest.inset(6.0),
            theme.text_secondary,
            theme.font_size,
        );
    }

    fn draw_lock_appearance(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row, rest) = area.split_top(38.0);
        let (prev, controls) = row.split_left(40.0);
        let (label, next) = controls.split_left((controls.w - 40.0).max(0.0));
        let count = LockColor::ALL.len();
        let previous = ButtonWidget::new(prev, "←")
            .show(canvas, text, input, theme)
            .clicked;
        let following = ButtonWidget::new(next, "→")
            .show(canvas, text, input, theme)
            .clicked;
        if previous || following {
            self.lock_color_index =
                (self.lock_color_index + if previous { count - 1 } else { 1 }) % count;
            self.focus_field = 0;
        }
        let entry = LockColor::ALL[self.lock_color_index];
        let color = self.cfg.lock_appearance.color(entry, &self.cfg.theme);
        canvas.draw_text_aligned(
            text,
            entry.label(),
            label,
            theme.text_primary,
            theme.font_size,
            theme.line_height,
            TextAlign::Center,
        );

        let (row, rest) = rest.split_top(38.0);
        let (label, controls) = row.split_left(152.0);
        canvas.draw_text(
            text,
            "Color (#RRGGBB)",
            label,
            theme.text_primary,
            theme.font_size,
        );
        let (field, controls) = controls.split_left(130.0);
        let (swatch, controls) = controls.split_left(40.0);
        let (apply, reset) = controls.split_left(104.0);
        RectWidget::bordered(swatch.inset(5.0), color, theme.border).draw(canvas, theme);
        if self.focus_field != 1 {
            self.lock_color_input = ArenaConfig::format_hex_color(color);
        }
        if field.contains(input.pointer_pos.0, input.pointer_pos.1) && input.pointer_just_pressed {
            self.focus_field = 1;
        }
        if self.focus_field == 1
            && matches!(input.captured_shortcut.as_str(), "Control+A" | "Control+E")
        {
            self.lock_color_input.clear();
        }
        let response = TextInputWidget {
            rect: field.inset(2.0),
            placeholder: "#RRGGBB",
            password_mode: false,
            focused: self.focus_field == 1,
        }
        .show(canvas, text, input, theme, bump, &mut self.lock_color_input);
        if ButtonWidget::new(apply.inset(2.0), "Cambiar")
            .show(canvas, text, input, theme)
            .clicked
            || response.submitted
        {
            self.commit_lock_color();
        }
        if ButtonWidget::new(reset.inset(2.0), "Predeterminado")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.cfg.lock_appearance.set_color(entry, None);
            self.focus_field = 0;
        }

        let (row, rest) = rest.split_top(42.0);
        let (label, control) = row.split_left(152.0);
        let color = self.cfg.lock_appearance.color(entry, &self.cfg.theme);
        let mut opacity = (f32::from(color.a) * 100.0 / 255.0).round();
        let caption = CycleArena::alloc_fmt(bump, format_args!("Opacidad ({opacity:.0} %)"));
        canvas.draw_text(text, caption, label, theme.text_primary, theme.font_size);
        let mut slider = SliderWidget::new(control.inset(4.0), 0.0, 100.0);
        slider.step = 1.0;
        if slider
            .show(
                canvas,
                input,
                theme,
                &mut opacity,
                &mut self.lock_opacity_drag,
            )
            .changed
        {
            let a = (opacity * 255.0 / 100.0).round() as u8;
            self.cfg
                .lock_appearance
                .set_color(entry, Some(ColorRgba { a, ..color }));
        }

        let (row, mut rest) = rest.split_top(42.0);
        let (label, control) = row.split_left(152.0);
        canvas.draw_text(
            text,
            "Tipo de fondo",
            label,
            theme.text_primary,
            theme.font_size,
        );
        let labels = LockBackground::ALL.map(LockBackground::label);
        let mut mode = self.cfg.lock_appearance.background as usize;
        if TabBarWidget::new(control.inset(2.0), &labels)
            .show(canvas, text, input, theme, &mut mode)
            .changed
        {
            self.cfg.lock_appearance.background = LockBackground::ALL[mode];
            self.focus_field = 0;
        }
        for (caption, target, focus) in [
            ("Logo", ImagePickerTarget::LockLogo, 2),
            ("Imagen de fondo", ImagePickerTarget::LockBackground, 3),
        ] {
            if focus == 3 && !self.cfg.lock_appearance.background.needs_image() {
                continue;
            }
            let (row, next) = rest.split_top(40.0);
            rest = next;
            let (label, controls) = row.split_left(152.0);
            let (field, buttons) = controls.split_left((controls.w - 170.0).max(0.0));
            let (browse, clear) = buttons.split_left(85.0);
            canvas.draw_text(text, caption, label, theme.text_primary, theme.font_size);
            let value = if focus == 2 {
                &mut self.cfg.lock_appearance.logo
            } else {
                &mut self.cfg.lock_appearance.image
            };
            if field.contains(input.pointer_pos.0, input.pointer_pos.1)
                && input.pointer_just_pressed
            {
                self.focus_field = focus;
            }
            TextInputWidget {
                rect: field.inset(2.0),
                placeholder: if focus == 2 {
                    "Logo del sistema"
                } else {
                    "Ruta de la imagen"
                },
                password_mode: false,
                focused: self.focus_field == focus,
            }
            .show(canvas, text, input, theme, bump, value);
            if ButtonWidget::new(clear.inset(2.0), "Limpiar")
                .show(canvas, text, input, theme)
                .clicked
            {
                value.clear();
            }
            if ButtonWidget::new(browse.inset(2.0), "Buscar…")
                .show(canvas, text, input, theme)
                .clicked
            {
                self.open_image_picker(target);
            }
        }
    }

    fn draw_appearance_wallpaper_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(140.0);
        canvas.draw_text(
            text,
            "Imagen de fondo:",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );
        let wp_in_r = UiRect::new(ctrl1.x, ctrl1.y, (ctrl1.w - 184.0).max(120.0), 28.0);
        let wp_res = TextInputWidget {
            rect: wp_in_r,
            placeholder: "/ruta/al/fondo.png (vacío = gradiente)",
            password_mode: false,
            focused: self.focus_field == 0,
        }
        .show(canvas, text, input, theme, bump, &mut self.wallpaper_input);
        if wp_res.clicked {
            self.focus_field = 0;
        }
        let browse_r = UiRect::new(wp_in_r.x + wp_in_r.w + 8.0, ctrl1.y, 84.0, 28.0);
        if ButtonWidget::new(browse_r, "Buscar...")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.open_image_picker(ImagePickerTarget::Desktop);
        }
        let clr_r = UiRect::new(browse_r.x + 84.0 + 8.0, ctrl1.y, 84.0, 28.0);
        if ButtonWidget::new(clr_r, "Limpiar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.wallpaper_input.clear();
            self.cfg.wallpaper_png.clear();
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(140.0);
        canvas.draw_text(
            text,
            "Modo de ajuste:",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        let mode_idx = find_option_idx(&WALLPAPER_MODE_OPTIONS, self.cfg.wallpaper_mode.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl2.x, ctrl2.y, ctrl2.w, 28.0),
            &WALLPAPER_MODE_OPTIONS,
            mode_idx,
            ActiveDropdown::WallpaperMode,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (row3, _) = rest.split_top(26.0);
        canvas.draw_text(
            text,
            "Si la ruta está vacía, rx-bg dibuja el gradiente Fondo Sup → Fondo Inf.",
            row3,
            theme.text_secondary,
            theme.font_size - 0.5,
        );
    }

    fn open_image_picker(&mut self, target: ImagePickerTarget) {
        if self.wallpaper_picker_rx.is_none() {
            self.image_picker_pending = Some(target);
        }
    }

    fn start_image_picker(&mut self, target: ImagePickerTarget) {
        if self.wallpaper_picker_rx.is_some() {
            return;
        }
        self.image_picker_target = target;
        let current = match target {
            ImagePickerTarget::Desktop => self.wallpaper_input.as_str(),
            ImagePickerTarget::LockLogo => self.cfg.lock_appearance.logo.as_str(),
            ImagePickerTarget::LockBackground => self.cfg.lock_appearance.image.as_str(),
        }
        .trim()
        .to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        self.wallpaper_picker_rx = Some(rx);
        self.status = InlineStr::from_str_truncate("Abriendo selector de archivos (rx-fm)...");
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let exe = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("rx-fm")))
                .filter(|p| p.is_file());
            let mut cmd = match exe {
                Some(path) => Command::new(path),
                None => Command::new("rx-fm"),
            };
            cmd.arg("--pick-image");
            if !current.is_empty() {
                cmd.arg(&current);
            }
            if let Ok(out) = cmd.output() {
                if out.status.success() {
                    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !chosen.is_empty() {
                        let _ = tx.send(chosen);
                    }
                }
            }
            drop(tx);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn poll_wallpaper_picker(&mut self) {
        let Some(ref rx) = self.wallpaper_picker_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(chosen) => {
                let max_len = match self.image_picker_target {
                    ImagePickerTarget::Desktop => {
                        self.wallpaper_input = InlineStr::from_str_truncate(&chosen);
                        self.cfg.wallpaper_png = self.wallpaper_input;
                        127
                    }
                    ImagePickerTarget::LockLogo => {
                        self.cfg.lock_appearance.logo = InlineStr::from_str_truncate(&chosen);
                        511
                    }
                    ImagePickerTarget::LockBackground => {
                        self.cfg.lock_appearance.image = InlineStr::from_str_truncate(&chosen);
                        511
                    }
                };
                self.status = if chosen.len() > max_len {
                    InlineStr::from_str_truncate("La ruta seleccionada es demasiado larga")
                } else {
                    InlineStr::from_str_truncate("Imagen seleccionada (pulsa Aplicar para guardar)")
                };
                self.wallpaper_picker_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.wallpaper_picker_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn draw_panel_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &PANEL_TABS)
            .show(canvas, text, input, theme, &mut self.panel_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(10.0);

        match self.panel_tab {
            0 => self.draw_panel_geometry_tab(canvas, text, input, theme, bump, body),
            1 => self.draw_panel_plugins_tab(canvas, text, input, theme, bump, body),
            _ => self.draw_panel_quicklaunch_tab(canvas, text, input, theme, bump, body),
        }
    }

    fn draw_panel_geometry_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(140.0);
        canvas.draw_text(text, "Posición:", lbl1, theme.text_primary, theme.font_size);
        let pos_idx = find_option_idx(&PANEL_POS_OPTIONS, self.cfg.panel_position.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl1.x, ctrl1.y, 130.0, 28.0),
            &PANEL_POS_OPTIONS,
            pos_idx,
            ActiveDropdown::PanelPos,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        canvas.draw_text(
            text,
            "Monitor:",
            UiRect::new(ctrl1.x + 144.0, ctrl1.y + 4.0, 66.0, 24.0),
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ctrl1.x + 214.0, ctrl1.y, 130.0, 28.0),
            placeholder: "Auto (ej. eDP-1)",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.panel_output_input,
        )
        .clicked
        {
            self.focus_field = 0;
        }

        let (_, rest) = rest.split_top(8.0);
        let (row2, rest) = rest.split_top(30.0);
        let (lbl2, ctrl2) = row2.split_left(140.0);
        let h_lbl =
            CycleArena::alloc_fmt(bump, format_args!("Altura ({} px):", self.cfg.panel_height));
        canvas.draw_text(text, h_lbl, lbl2, theme.text_primary, theme.font_size);
        let mut ph = self.cfg.panel_height as f32;
        let mut sl_h = SliderWidget::new(UiRect::new(ctrl2.x, ctrl2.y, 240.0, 26.0), 20.0, 64.0);
        sl_h.step = 2.0;
        if sl_h
            .show(canvas, input, theme, &mut ph, &mut self.drag_panel_h)
            .changed
        {
            self.adjust_panel_height(ph.round() as u32);
        }

        let (_, rest) = rest.split_top(8.0);
        let (row3, rest) = rest.split_top(30.0);
        let (lbl3, ctrl3) = row3.split_left(140.0);
        let ic_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Iconos ({} px):", self.cfg.panel_icon_size),
        );
        canvas.draw_text(text, ic_lbl, lbl3, theme.text_primary, theme.font_size);
        let mut pi = self.cfg.panel_icon_size as f32;
        let mut sl_i = SliderWidget::new(UiRect::new(ctrl3.x, ctrl3.y, 240.0, 26.0), 14.0, 36.0);
        sl_i.step = 2.0;
        if sl_i
            .show(canvas, input, theme, &mut pi, &mut self.drag_panel_icon)
            .changed
        {
            self.cfg.panel_icon_size = (pi.round() as u32).clamp(14, 36);
        }

        let (_, rest) = rest.split_top(8.0);
        let (row4, rest) = rest.split_top(30.0);
        let (lbl4, ctrl4) = row4.split_left(140.0);
        canvas.draw_text(
            text,
            "Icono del menú:",
            lbl4,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ctrl4.x, ctrl4.y, 200.0, 28.0),
            placeholder: "start-here",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.panel_menu_icon_input,
        )
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(8.0);
        let (cb1, rest) = rest.split_top(26.0);
        let mut hid = self.cfg.panel_hidable;
        if CheckboxWidget::new(
            UiRect::new(cb1.x, cb1.y, 340.0, 24.0),
            "Auto-ocultar panel cuando no está en uso",
        )
        .show(canvas, text, input, theme, &mut hid)
        .toggled
        {
            self.cfg.panel_hidable = hid;
        }

        let (cb2, rest) = rest.split_top(26.0);
        let mut cur_desk = self.cfg.panel_taskbar_current_desktop;
        if CheckboxWidget::new(
            UiRect::new(cb2.x, cb2.y, 360.0, 24.0),
            "Barra de tareas: mostrar solo escritorio actual",
        )
        .show(canvas, text, input, theme, &mut cur_desk)
        .toggled
        {
            self.cfg.panel_taskbar_current_desktop = cur_desk;
        }

        let (cb3, rest) = rest.split_top(26.0);
        let mut show_date = self.cfg.panel_clock_show_date;
        if CheckboxWidget::new(
            UiRect::new(cb3.x, cb3.y, 340.0, 24.0),
            "Reloj: mostrar fecha junto a la hora",
        )
        .show(canvas, text, input, theme, &mut show_date)
        .toggled
        {
            self.cfg.panel_clock_show_date = show_date;
        }

        let (cb4, _) = rest.split_top(26.0);
        let mut menu_txt = self.cfg.panel_menu_show_text;
        if CheckboxWidget::new(
            UiRect::new(cb4.x, cb4.y, 340.0, 24.0),
            "Menú principal: mostrar texto junto al icono",
        )
        .show(canvas, text, input, theme, &mut menu_txt)
        .toggled
        {
            self.cfg.panel_menu_show_text = menu_txt;
        }
    }

    fn draw_panel_plugins_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (hdr, rest) = area.split_top(22.0);
        canvas.draw_text(
            text,
            "Plugins activos del panel:",
            hdr,
            theme.text_primary,
            theme.font_size,
        );

        let (grid_r, order_area) = rest.split_top(120.0);
        let col_w = (grid_r.w / 3.0).floor();
        for (idx, &plugin) in KNOWN_PLUGINS.iter().enumerate() {
            let col = idx % 3;
            let row = idx / 3;
            let r = UiRect::new(
                grid_r.x + col as f32 * col_w,
                grid_r.y + row as f32 * 28.0,
                col_w - 6.0,
                24.0,
            );
            let mut active = has_plugin(self.cfg.panel_plugins.as_str(), plugin);
            if CheckboxWidget::new(r, plugin)
                .show(canvas, text, input, theme, &mut active)
                .toggled
            {
                toggle_plugin(&mut self.cfg.panel_plugins, plugin, active);
            }
        }

        let (ord_hdr, ord_body) = order_area.split_top(22.0);
        canvas.draw_text(
            text,
            "Orden en el panel:",
            ord_hdr,
            theme.text_primary,
            theme.font_size - 0.5,
        );
        let (ord_list_r, ord_btns_r) = ord_body.split_left((ord_body.w - 116.0).max(160.0));
        let plugins_snapshot = self.cfg.panel_plugins;
        let mut active_items = ArenaVec::<ListItem<'_>>::new_in(bump);
        for part in plugins_snapshot.as_str().split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                active_items.push(ListItem {
                    primary: trimmed,
                    secondary: None,
                });
            }
        }
        ListWidget::new(ord_list_r, active_items.as_slice()).show_scrolled(
            canvas,
            text,
            input,
            theme,
            &mut self.panel_plugin_selected,
            &mut self.panel_plugin_scroll,
        );
        let up_r = UiRect::new(ord_btns_r.x + 8.0, ord_btns_r.y, 100.0, 28.0);
        let down_r = UiRect::new(ord_btns_r.x + 8.0, ord_btns_r.y + 34.0, 100.0, 28.0);
        if ButtonWidget::new(up_r, "↑ Subir")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.panel_plugin_selected =
                move_plugin(&mut self.cfg.panel_plugins, self.panel_plugin_selected, -1);
        }
        if ButtonWidget::new(down_r, "↓ Bajar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.panel_plugin_selected =
                move_plugin(&mut self.cfg.panel_plugins, self.panel_plugin_selected, 1);
        }
    }

    fn draw_panel_quicklaunch_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (list_r, rest) = area.split_top(165.0);
        let ql_snap = self.cfg.quicklaunch;
        let mut items = ArenaVec::<ListItem<'_>>::new_in(bump);
        let mut count = 0usize;
        for entry in ql_snap.as_str().split(';') {
            let t = entry.trim();
            if t.is_empty() {
                continue;
            }
            let mut parts = t.split('|');
            let lbl = parts.next().unwrap_or("");
            let cmd = parts.next().unwrap_or("");
            let icon = parts.next().unwrap_or("");
            let primary = CycleArena::alloc_fmt(bump, format_args!("{lbl} → {cmd}"));
            items.push(ListItem {
                primary,
                secondary: if icon.is_empty() { None } else { Some(icon) },
            });
            count += 1;
        }
        if ListWidget::new(list_r, items.as_slice())
            .show_scrolled(
                canvas,
                text,
                input,
                theme,
                &mut self.ql_selected,
                &mut self.ql_scroll,
            )
            .selection_changed
        {
            if let Some(entry) = ql_snap
                .as_str()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .nth(self.ql_selected)
            {
                let mut parts = entry.split('|');
                self.ql_label_input = InlineStr::from_str_truncate(parts.next().unwrap_or(""));
                self.ql_cmd_input = InlineStr::from_str_truncate(parts.next().unwrap_or(""));
                self.ql_icon_input = InlineStr::from_str_truncate(parts.next().unwrap_or(""));
            }
        }

        let (_, rest) = rest.split_top(10.0);
        let (r1, rest) = rest.split_top(30.0);
        if (TextInputWidget {
            rect: UiRect::new(r1.x, r1.y, 130.0, 28.0),
            placeholder: "Nombre",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.ql_label_input)
        .clicked
        {
            self.focus_field = 0;
        }
        if (TextInputWidget {
            rect: UiRect::new(r1.x + 136.0, r1.y, 180.0, 28.0),
            placeholder: "Comando (ej. rx-terminal)",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(canvas, text, input, theme, bump, &mut self.ql_cmd_input)
        .clicked
        {
            self.focus_field = 1;
        }
        if (TextInputWidget {
            rect: UiRect::new(r1.x + 322.0, r1.y, (r1.w - 322.0).max(110.0), 28.0),
            placeholder: "Icono",
            password_mode: false,
            focused: self.focus_field == 2,
        })
        .show(canvas, text, input, theme, bump, &mut self.ql_icon_input)
        .clicked
        {
            self.focus_field = 2;
        }

        let (_, r2) = rest.split_top(10.0);
        if ButtonWidget::new(UiRect::new(r2.x, r2.y, 110.0, 28.0), "Añadir")
            .show(canvas, text, input, theme)
            .clicked
            && !self.ql_label_input.as_str().trim().is_empty()
            && !self.ql_cmd_input.as_str().trim().is_empty()
        {
            let mut next = self.cfg.quicklaunch;
            if !next.is_empty() {
                next.push_str_truncate(";");
            }
            next.push_str_truncate(self.ql_label_input.as_str().trim());
            next.push_str_truncate("|");
            next.push_str_truncate(self.ql_cmd_input.as_str().trim());
            next.push_str_truncate("|");
            next.push_str_truncate(self.ql_icon_input.as_str().trim());
            self.cfg.quicklaunch = next;
            self.ql_label_input.clear();
            self.ql_cmd_input.clear();
            self.ql_icon_input.clear();
        }
        if ButtonWidget::new(UiRect::new(r2.x + 118.0, r2.y, 110.0, 28.0), "Quitar")
            .show(canvas, text, input, theme)
            .clicked
            && self.ql_selected < count
        {
            let mut next = InlineStr::<4096>::new();
            for (idx, entry) in ql_snap
                .as_str()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .enumerate()
            {
                if idx == self.ql_selected {
                    continue;
                }
                if !next.is_empty() {
                    next.push_str_truncate(";");
                }
                next.push_str_truncate(entry);
            }
            self.cfg.quicklaunch = next;
            if self.ql_selected > 0 && self.ql_selected >= count - 1 {
                self.ql_selected -= 1;
            }
        }
    }

    fn draw_input_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &INPUT_TABS)
            .show(canvas, text, input, theme, &mut self.input_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(12.0);

        match self.input_tab {
            0 => self.draw_input_mouse_tab(canvas, text, input, theme, bump, body),
            1 => self.draw_input_keyboard_tab(canvas, text, input, theme, bump, body),
            _ => self.draw_input_touchpad_tab(canvas, text, input, theme, bump, body),
        }
    }

    fn draw_input_mouse_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(30.0);
        let (lbl1, ctrl1) = row1.split_left(170.0);
        let ma_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Velocidad ({:.2}):", self.cfg.mouse_accel),
        );
        canvas.draw_text(text, ma_lbl, lbl1, theme.text_primary, theme.font_size);
        let mut accel = self.cfg.mouse_accel;
        let mut sl_ma = SliderWidget::new(UiRect::new(ctrl1.x, ctrl1.y, 240.0, 26.0), -1.0, 1.0);
        sl_ma.step = 0.05;
        if sl_ma
            .show(canvas, input, theme, &mut accel, &mut self.drag_mouse_accel)
            .changed
        {
            self.cfg.mouse_accel = accel.clamp(-1.0, 1.0);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(170.0);
        canvas.draw_text(
            text,
            "Perfil aceleración:",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        let prof_idx = find_option_idx(
            &ACCEL_PROFILE_OPTIONS,
            self.cfg.mouse_accel_profile.as_str(),
        );
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl2.x, ctrl2.y, 170.0, 28.0),
            &ACCEL_PROFILE_OPTIONS,
            prof_idx,
            ActiveDropdown::MouseAccelProfile,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(10.0);
        let (row3, rest) = rest.split_top(30.0);
        let (lbl3, ctrl3) = row3.split_left(170.0);
        let dc_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Doble clic ({} ms):", self.cfg.mouse_double_click_ms),
        );
        canvas.draw_text(text, dc_lbl, lbl3, theme.text_primary, theme.font_size);
        let mut dc = self.cfg.mouse_double_click_ms as f32;
        let mut sl_dc =
            SliderWidget::new(UiRect::new(ctrl3.x, ctrl3.y, 240.0, 26.0), 100.0, 1000.0);
        sl_dc.step = 50.0;
        if sl_dc
            .show(canvas, input, theme, &mut dc, &mut self.drag_double_click)
            .changed
        {
            self.cfg.mouse_double_click_ms = (dc.round() as u32).clamp(100, 1000);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row4, rest) = rest.split_top(30.0);
        let (lbl4, ctrl4) = row4.split_left(170.0);
        let sc_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Líneas de rueda ({}):", self.cfg.mouse_scroll_lines),
        );
        canvas.draw_text(text, sc_lbl, lbl4, theme.text_primary, theme.font_size);
        let mut lines = self.cfg.mouse_scroll_lines as f32;
        let mut sl_sc = SliderWidget::new(UiRect::new(ctrl4.x, ctrl4.y, 240.0, 26.0), 1.0, 20.0);
        sl_sc.step = 1.0;
        if sl_sc
            .show(
                canvas,
                input,
                theme,
                &mut lines,
                &mut self.drag_scroll_lines,
            )
            .changed
        {
            self.cfg.mouse_scroll_lines = (lines.round() as u32).clamp(1, 20);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row5, rest) = rest.split_top(28.0);
        let mut lh = self.cfg.mouse_left_handed;
        if CheckboxWidget::new(
            UiRect::new(row5.x, row5.y, 330.0, 26.0),
            "Ratón para zurdos (intercambiar botones)",
        )
        .show(canvas, text, input, theme, &mut lh)
        .toggled
        {
            self.cfg.mouse_left_handed = lh;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row6, _) = rest.split_top(30.0);
        if ButtonWidget::new(
            UiRect::new(row6.x, row6.y, 240.0, 28.0),
            "Tema y tamaño de cursor →",
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            self.view = ViewMode::Category(SettingsCategory::Appearance);
            self.appearance_tab = 2;
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
    }

    fn draw_input_keyboard_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(160.0);
        canvas.draw_text(
            text,
            "Añadir teclado:",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );
        let primary_layout = self
            .kb_layouts_input
            .as_str()
            .split(',')
            .next()
            .unwrap_or("us")
            .trim();
        let kb_idx = find_inline_idx(&self.xkb_layouts, primary_layout);
        {
            let xkb_opts = keyboard_options_to_arena(bump, &self.xkb_layouts);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(ctrl1.x, ctrl1.y, 210.0, 28.0),
                xkb_opts.as_slice(),
                kb_idx,
                ActiveDropdown::KbLayout,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let var_lbl_r = UiRect::new(ctrl1.x + 222.0, ctrl1.y + 4.0, 66.0, 24.0);
        canvas.draw_text(
            text,
            "Variante:",
            var_lbl_r,
            theme.text_secondary,
            theme.font_size,
        );
        let var_r = UiRect::new(var_lbl_r.x + 68.0, ctrl1.y, 130.0, 28.0);
        if (TextInputWidget {
            rect: var_r,
            placeholder: "ej. deadtilde",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(canvas, text, input, theme, bump, &mut self.kb_variant_input)
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(160.0);
        canvas.draw_text(
            text,
            "Teclados activos:",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ctrl2.x, ctrl2.y, 260.0, 28.0),
            placeholder: "latam,us (separados por coma)",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.kb_layouts_input)
        .clicked
        {
            self.focus_field = 0;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row3, rest) = rest.split_top(38.0);
        let (lbl3, ctrl3) = row3.split_left(160.0);
        canvas.draw_text(
            text,
            "Alternar layout:",
            lbl3,
            theme.text_primary,
            theme.font_size,
        );
        let tog_idx = if self.cfg.kb_toggle_option.is_empty() {
            0
        } else {
            find_option_idx(&KB_TOGGLE_OPTIONS, self.cfg.kb_toggle_option.as_str())
        };
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl3.x, ctrl3.y, 210.0, 28.0),
            &KB_TOGGLE_OPTIONS,
            tog_idx,
            ActiveDropdown::KbToggleOption,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(10.0);
        let (row4, rest) = rest.split_top(30.0);
        let (lbl4, ctrl4) = row4.split_left(160.0);
        let rd_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Retardo ({} ms):", self.cfg.kb_repeat_delay),
        );
        canvas.draw_text(text, rd_lbl, lbl4, theme.text_primary, theme.font_size);
        let mut rdelay = self.cfg.kb_repeat_delay as f32;
        let mut sl_rd =
            SliderWidget::new(UiRect::new(ctrl4.x, ctrl4.y, 240.0, 26.0), 150.0, 1200.0);
        sl_rd.step = 50.0;
        if sl_rd
            .show(canvas, input, theme, &mut rdelay, &mut self.drag_kb_delay)
            .changed
        {
            self.cfg.kb_repeat_delay = rdelay.round() as u32;
        }

        let (_, rest) = rest.split_top(8.0);
        let (row5, rest) = rest.split_top(30.0);
        let (lbl5, ctrl5) = row5.split_left(160.0);
        let rr_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Repetición ({}/s):", self.cfg.kb_repeat_rate),
        );
        canvas.draw_text(text, rr_lbl, lbl5, theme.text_primary, theme.font_size);
        let mut rrate = self.cfg.kb_repeat_rate as f32;
        let mut sl_rr = SliderWidget::new(UiRect::new(ctrl5.x, ctrl5.y, 240.0, 26.0), 10.0, 80.0);
        sl_rr.step = 5.0;
        if sl_rr
            .show(canvas, input, theme, &mut rrate, &mut self.drag_kb_rate)
            .changed
        {
            self.cfg.kb_repeat_rate = rrate.round() as u32;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row6, _) = rest.split_top(28.0);
        let mut numlock = self.cfg.kb_numlock;
        if CheckboxWidget::new(
            UiRect::new(row6.x, row6.y, 320.0, 26.0),
            "Activar Bloq Num (NumLock) al iniciar",
        )
        .show(canvas, text, input, theme, &mut numlock)
        .toggled
        {
            self.cfg.kb_numlock = numlock;
        }
        if ButtonWidget::new(
            UiRect::new(row6.x, row6.y + 40.0, 250.0, 30.0),
            "Idiomas y formatos regionales",
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            self.view = ViewMode::Category(SettingsCategory::Locale);
        }
    }

    fn draw_input_touchpad_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(165.0);
        canvas.draw_text(
            text,
            "Dispositivo libinput:",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );
        let dev_idx = if self.cfg.touchpad_device.is_empty() {
            0
        } else {
            find_inline_idx(&self.touchpad_devices, self.cfg.touchpad_device.as_str())
        };
        {
            let dev_opts = inline_slice_to_arena(bump, &self.touchpad_devices);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(ctrl1.x, ctrl1.y, 280.0, 28.0),
                dev_opts.as_slice(),
                dev_idx,
                ActiveDropdown::TouchpadDevice,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(165.0);
        canvas.draw_text(
            text,
            "Método desplazamiento:",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        let sm_idx = find_option_idx(
            &TOUCHPAD_SCROLL_OPTIONS,
            self.cfg.touchpad_scroll_method.as_str(),
        );
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl2.x, ctrl2.y, 180.0, 28.0),
            &TOUCHPAD_SCROLL_OPTIONS,
            sm_idx,
            ActiveDropdown::TouchpadScrollMethod,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (cb1, rest) = rest.split_top(28.0);
        let mut tap = self.cfg.touchpad_tapping;
        if CheckboxWidget::new(
            UiRect::new(cb1.x, cb1.y, 340.0, 26.0),
            "Tocar para hacer clic (tap-to-click)",
        )
        .show(canvas, text, input, theme, &mut tap)
        .toggled
        {
            self.cfg.touchpad_tapping = tap;
        }

        let (cb2, rest) = rest.split_top(28.0);
        let mut nat = self.cfg.touchpad_natural_scroll;
        if CheckboxWidget::new(
            UiRect::new(cb2.x, cb2.y, 340.0, 26.0),
            "Desplazamiento natural",
        )
        .show(canvas, text, input, theme, &mut nat)
        .toggled
        {
            self.cfg.touchpad_natural_scroll = nat;
        }

        let (cb3, rest) = rest.split_top(28.0);
        let mut horiz = self.cfg.touchpad_horiz_scroll;
        if CheckboxWidget::new(
            UiRect::new(cb3.x, cb3.y, 340.0, 26.0),
            "Desplazamiento horizontal",
        )
        .show(canvas, text, input, theme, &mut horiz)
        .toggled
        {
            self.cfg.touchpad_horiz_scroll = horiz;
        }

        let (cb4, rest) = rest.split_top(28.0);
        let mut mid = self.cfg.touchpad_middle_emulation;
        if CheckboxWidget::new(
            UiRect::new(cb4.x, cb4.y, 340.0, 26.0),
            "Emulación de clic central (2 dedos / esquinas)",
        )
        .show(canvas, text, input, theme, &mut mid)
        .toggled
        {
            self.cfg.touchpad_middle_emulation = mid;
        }

        let (cb5, _) = rest.split_top(28.0);
        let mut dwt = self.cfg.touchpad_disable_while_typing;
        if CheckboxWidget::new(
            UiRect::new(cb5.x, cb5.y, 340.0, 26.0),
            "Desactivar touchpad al escribir",
        )
        .show(canvas, text, input, theme, &mut dwt)
        .toggled
        {
            self.cfg.touchpad_disable_while_typing = dwt;
        }
    }

    fn draw_display_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(28.0);
        let dev_line = CycleArena::alloc_fmt(
            bump,
            format_args!("Salidas conectadas: {}", self.outputs_summary.as_str()),
        );
        canvas.draw_text(text, dev_line, row1, theme.text_primary, theme.font_size);

        let (_, rest) = rest.split_top(8.0);
        let (row2, rest) = rest.split_top(26.0);
        canvas.draw_text(
            text,
            "Configura resolución, tasa de refresco, rotación y disposición multi-monitor.",
            row2,
            theme.text_secondary,
            theme.font_size - 0.5,
        );

        let (_, rest) = rest.split_top(14.0);
        let (row3, _) = rest.split_top(34.0);
        let btn_r = UiRect::new(row3.x, row3.y, 240.0, 32.0);
        if (ButtonWidget {
            rect: btn_r,
            label: "Abrir Gestor de Pantallas (rx-display)",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if self.live_system {
                spawn_sibling("rx-display", &[]);
            }
            self.status = InlineStr::from_str_truncate("rx-display lanzado");
        }

        let br_btn = UiRect::new(btn_r.x + btn_r.w + 10.0, row3.y, 140.0, 32.0);
        if ButtonWidget::new(br_btn, "Ajustar Brillo →")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.view = ViewMode::Category(SettingsCategory::Brightness);
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }

        let prof_btn = UiRect::new(row3.x, row3.y + 42.0, 240.0, 30.0);
        if ButtonWidget::new(prof_btn, "Aplicar perfil guardado (-l)")
            .show(canvas, text, input, theme)
            .clicked
        {
            if self.live_system {
                spawn_sibling("rx-display", &["-l"]);
            }
            self.status = InlineStr::from_str_truncate("Perfil de monitores aplicado (-l)");
        }
    }

    fn apply_backlight_pct(&mut self, next_pct: u32) {
        let clamped = next_pct.clamp(1, 100);
        self.backlight_pct = clamped as f32;
        if self.live_system {
            let dev = self
                .backlight_devices
                .get(self.backlight_selected)
                .map(|d| d.as_str())
                .unwrap_or("");
            self.backlight_pending = Some((InlineStr::from_str_truncate(dev), clamped));
        }
    }

    fn draw_brightness_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row0, rest) = area.split_top(32.0);
        let (lbl0, ctrl0) = row0.split_left(170.0);
        canvas.draw_text(
            text,
            "Dispositivo backlight:",
            lbl0,
            theme.text_primary,
            theme.font_size,
        );
        {
            let dev_opts = inline_slice_to_arena(bump, &self.backlight_devices);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(ctrl0.x, ctrl0.y, 240.0, 28.0),
                dev_opts.as_slice(),
                self.backlight_selected
                    .min(self.backlight_devices.len().saturating_sub(1)),
                ActiveDropdown::BacklightDevice,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (_, rest) = rest.split_top(10.0);
        let (row1, rest) = rest.split_top(38.0);
        let (lbl1, ctrl1) = row1.split_left(170.0);
        let bl_lbl =
            CycleArena::alloc_fmt(bump, format_args!("Brillo ({:.0}%):", self.backlight_pct));
        canvas.draw_text(text, bl_lbl, lbl1, theme.text_primary, theme.font_size);

        let minus_r = UiRect::new(ctrl1.x, ctrl1.y, 38.0, 26.0);
        if (ButtonWidget {
            rect: minus_r,
            label: "-1%",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !self.has_backlight,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            let next = (self.backlight_pct.round() as u32).saturating_sub(1).max(1);
            self.apply_backlight_pct(next);
        }

        let sl_r = UiRect::new(minus_r.x + 44.0, ctrl1.y, 210.0, 26.0);
        let mut sl = SliderWidget::new(sl_r, 1.0, 100.0);
        sl.step = 1.0;
        sl.disabled = !self.has_backlight;
        if sl
            .show(
                canvas,
                input,
                theme,
                &mut self.backlight_pct,
                &mut self.drag_backlight,
            )
            .changed
        {
            self.apply_backlight_pct(self.backlight_pct.round() as u32);
        }

        let plus_r = UiRect::new(sl_r.x + sl_r.w + 6.0, ctrl1.y, 38.0, 26.0);
        if (ButtonWidget {
            rect: plus_r,
            label: "+1%",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !self.has_backlight,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            let next = (self.backlight_pct.round() as u32 + 1).min(100);
            self.apply_backlight_pct(next);
        }

        let (_, rest) = rest.split_top(12.0);
        let (row2, rest) = rest.split_top(30.0);
        canvas.draw_text(
            text,
            "Niveles rápidos:",
            UiRect::new(row2.x, row2.y + 4.0, 120.0, 22.0),
            theme.text_primary,
            theme.font_size,
        );
        for (idx, pct) in [25u32, 50, 75, 100].iter().enumerate() {
            let btn_r = UiRect::new(row2.x + 128.0 + idx as f32 * 64.0, row2.y, 56.0, 28.0);
            let lbl = CycleArena::alloc_fmt(bump, format_args!("{pct}%"));
            if (ButtonWidget {
                rect: btn_r,
                label: lbl,
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: !self.has_backlight,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.apply_backlight_pct(*pct);
            }
        }

        let (_, rest) = rest.split_top(12.0);
        let (row3, rest) = rest.split_top(30.0);
        if (ButtonWidget {
            rect: UiRect::new(row3.x, row3.y, 160.0, 28.0),
            label: "Probar brillo actual",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: !self.has_backlight,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.apply_backlight_pct(self.backlight_pct.round() as u32);
            self.status = InlineStr::from_str_truncate("Aplicando nivel de brillo…");
        }

        let (_, rest) = rest.split_top(10.0);
        let (row4, _) = rest.split_top(24.0);
        let msg = if self.has_backlight {
            "Ajuste fino 1%..100% directo sobre /sys/class/backlight."
        } else {
            "No se detectó dispositivo en /sys/class/backlight."
        };
        canvas.draw_text(text, msg, row4, theme.text_secondary, theme.font_size - 0.5);
    }

    fn draw_notify_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &NOTIFY_TABS)
            .show(canvas, text, input, theme, &mut self.notify_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(12.0);

        if self.notify_tab == 0 {
            self.draw_notify_basic_tab(canvas, text, input, theme, bump, body);
        } else {
            self.draw_notify_advanced_tab(canvas, text, input, theme, bump, body);
        }
    }

    fn draw_notify_basic_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(160.0);
        canvas.draw_text(
            text,
            "Posición en pantalla:",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );
        let pos_idx = find_option_idx(&NOTIFY_POS_OPTIONS, self.cfg.notify_position.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl1.x, ctrl1.y, 160.0, 28.0),
            &NOTIFY_POS_OPTIONS,
            pos_idx,
            ActiveDropdown::NotifyPos,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        canvas.draw_text(
            text,
            "Monitor:",
            UiRect::new(ctrl1.x + 172.0, ctrl1.y + 4.0, 62.0, 24.0),
            theme.text_secondary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ctrl1.x + 236.0, ctrl1.y, 110.0, 28.0),
            placeholder: "Auto",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.notify_screen_input,
        )
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(30.0);
        let (lbl2, ctrl2) = row2.split_left(160.0);
        let w_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Ancho máximo ({} px):", self.cfg.notify_width),
        );
        canvas.draw_text(text, w_lbl, lbl2, theme.text_primary, theme.font_size);
        let mut nw = self.cfg.notify_width as f32;
        let mut sl_w = SliderWidget::new(UiRect::new(ctrl2.x, ctrl2.y, 240.0, 26.0), 240.0, 600.0);
        sl_w.step = 10.0;
        if sl_w
            .show(canvas, input, theme, &mut nw, &mut self.drag_notify_width)
            .changed
        {
            self.cfg.notify_width = (nw.round() as u32).clamp(240, 600);
        }

        let (_, rest) = rest.split_top(8.0);
        let (row3, rest) = rest.split_top(30.0);
        let (lbl3, ctrl3) = row3.split_left(160.0);
        let sp_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Espaciado ({} px):", self.cfg.notify_spacing),
        );
        canvas.draw_text(text, sp_lbl, lbl3, theme.text_primary, theme.font_size);
        let mut nsp = self.cfg.notify_spacing as f32;
        let mut sl_sp = SliderWidget::new(UiRect::new(ctrl3.x, ctrl3.y, 240.0, 26.0), 2.0, 32.0);
        sl_sp.step = 2.0;
        if sl_sp
            .show(
                canvas,
                input,
                theme,
                &mut nsp,
                &mut self.drag_notify_spacing,
            )
            .changed
        {
            self.cfg.notify_spacing = (nsp.round() as u32).clamp(2, 32);
        }

        let (_, rest) = rest.split_top(8.0);
        let (row4, rest) = rest.split_top(30.0);
        let (lbl4, ctrl4) = row4.split_left(160.0);
        let secs = (self.cfg.notify_timeout_ms / 1000).max(1);
        let dur_lbl = CycleArena::alloc_fmt(bump, format_args!("Duración ({secs} s):"));
        canvas.draw_text(text, dur_lbl, lbl4, theme.text_primary, theme.font_size);
        let mut secs_f = secs as f32;
        let mut sl = SliderWidget::new(UiRect::new(ctrl4.x, ctrl4.y, 240.0, 26.0), 1.0, 30.0);
        sl.step = 1.0;
        if sl
            .show(
                canvas,
                input,
                theme,
                &mut secs_f,
                &mut self.drag_notify_secs,
            )
            .changed
        {
            self.cfg.notify_timeout_ms = (secs_f.round() as u32).clamp(1, 30) * 1000;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row5, rest) = rest.split_top(28.0);
        let mut dnd = self.cfg.notify_dnd;
        if CheckboxWidget::new(
            UiRect::new(row5.x, row5.y, 320.0, 26.0),
            "Modo No Molestar (silenciar notificaciones)",
        )
        .show(canvas, text, input, theme, &mut dnd)
        .toggled
        {
            self.cfg.notify_dnd = dnd;
        }

        let (_, rest) = rest.split_top(12.0);
        let (row6, _) = rest.split_top(38.0);
        if ButtonWidget::new(
            UiRect::new(row6.x, row6.y, 200.0, 30.0),
            "Enviar notificación de prueba",
        )
        .show(canvas, text, input, theme)
        .clicked
        {
            if self.live_system {
                let _ = Command::new("notify-send")
                    .args(["ArenaDE", "Prueba de configuración de rx-notify"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
            self.status = InlineStr::from_str_truncate("Notificación de prueba enviada");
        }
    }

    fn draw_notify_advanced_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(30.0);
        let (lbl1, ctrl1) = row1.split_left(180.0);
        let ic_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Tamaño de icono ({} px):", self.cfg.notify_icon_size),
        );
        canvas.draw_text(text, ic_lbl, lbl1, theme.text_primary, theme.font_size);
        let mut ic = self.cfg.notify_icon_size as f32;
        let mut sl_ic = SliderWidget::new(UiRect::new(ctrl1.x, ctrl1.y, 230.0, 26.0), 16.0, 64.0);
        sl_ic.step = 4.0;
        if sl_ic
            .show(
                canvas,
                input,
                theme,
                &mut ic,
                &mut self.drag_notify_icon_size,
            )
            .changed
        {
            self.cfg.notify_icon_size = (ic.round() as u32).clamp(16, 64);
        }

        let (_, rest) = rest.split_top(8.0);
        let (row2, rest) = rest.split_top(30.0);
        let (lbl2, ctrl2) = row2.split_left(180.0);
        let un_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Historial sin atender ({}):",
                self.cfg.notify_unattended_max
            ),
        );
        canvas.draw_text(text, un_lbl, lbl2, theme.text_primary, theme.font_size);
        let mut un = self.cfg.notify_unattended_max as f32;
        let mut sl_un = SliderWidget::new(UiRect::new(ctrl2.x, ctrl2.y, 230.0, 26.0), 0.0, 64.0);
        sl_un.step = 4.0;
        if sl_un
            .show(
                canvas,
                input,
                theme,
                &mut un,
                &mut self.drag_notify_unattended,
            )
            .changed
        {
            self.cfg.notify_unattended_max = (un.round() as u32).clamp(0, 64);
        }

        let (_, rest) = rest.split_top(10.0);
        let (cb1, rest) = rest.split_top(28.0);
        let mut acts = self.cfg.notify_show_actions;
        if CheckboxWidget::new(
            UiRect::new(cb1.x, cb1.y, 350.0, 26.0),
            "Mostrar acciones de notificación",
        )
        .show(canvas, text, input, theme, &mut acts)
        .toggled
        {
            self.cfg.notify_show_actions = acts;
        }

        let (cb2, rest) = rest.split_top(28.0);
        let mut mk = self.cfg.notify_allow_markup;
        if CheckboxWidget::new(
            UiRect::new(cb2.x, cb2.y, 350.0, 26.0),
            "Permitir formato HTML/markup en el cuerpo",
        )
        .show(canvas, text, input, theme, &mut mk)
        .toggled
        {
            self.cfg.notify_allow_markup = mk;
        }

        let (cb3, rest) = rest.split_top(28.0);
        let mut crit = self.cfg.notify_critical_persist;
        if CheckboxWidget::new(
            UiRect::new(cb3.x, cb3.y, 380.0, 26.0),
            "Mantener notificaciones críticas hasta cerrarlas",
        )
        .show(canvas, text, input, theme, &mut crit)
        .toggled
        {
            self.cfg.notify_critical_persist = crit;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row6, _) = rest.split_top(38.0);
        let (lbl6, ctrl6) = row6.split_left(180.0);
        canvas.draw_text(
            text,
            "Lista negra (apps):",
            lbl6,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ctrl6.x, ctrl6.y, (ctrl6.w - 8.0).max(180.0), 28.0),
            placeholder: "ej. Spotify,Discord (separadas por coma)",
            password_mode: false,
            focused: self.focus_field == 2,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.notify_blacklist_input,
        )
        .clicked
        {
            self.focus_field = 2;
        }
    }

    fn draw_shortcuts_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        match self.shortcut_editor {
            ShortcutEditorMode::List => {
                self.draw_shortcuts_list(canvas, text, input, theme, bump, area);
            }
            ShortcutEditorMode::Add | ShortcutEditorMode::Edit(_) => {
                self.draw_shortcuts_editor(canvas, text, input, theme, bump, area);
            }
        }
    }

    fn draw_shortcuts_list(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (toolbar_r, rest) = area.split_top(30.0);
        let add_btn = UiRect::new(toolbar_r.x, toolbar_r.y, 106.0, 28.0);
        let edit_btn = UiRect::new(add_btn.x + add_btn.w + 8.0, toolbar_r.y, 112.0, 28.0);
        let del_btn = UiRect::new(edit_btn.x + edit_btn.w + 8.0, toolbar_r.y, 94.0, 28.0);
        let rst_btn = UiRect::new(
            (toolbar_r.x + toolbar_r.w - 196.0).max(del_btn.x + del_btn.w + 8.0),
            toolbar_r.y,
            196.0,
            28.0,
        );

        if (ButtonWidget {
            rect: add_btn,
            label: "Añadir…",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.sc_combo_input = InlineStr::new();
            self.sc_comment_input = InlineStr::new();
            self.sc_cmd_input = InlineStr::new();
            self.sc_is_dbus = false;
            self.sc_enabled = true;
            self.capturing_shortcut = false;
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
            self.shortcut_editor = ShortcutEditorMode::Add;
            return;
        }
        if (ButtonWidget {
            rect: edit_btn,
            label: "Modificar…",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: self.shortcuts.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.shortcut_selected < self.shortcuts.len()
        {
            self.sync_shortcut_inputs();
            self.capturing_shortcut = false;
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
            self.shortcut_editor = ShortcutEditorMode::Edit(self.shortcut_selected);
            return;
        }
        if (ButtonWidget {
            rect: del_btn,
            label: "Eliminar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: self.shortcuts.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked
            && self.shortcut_selected < self.shortcuts.len()
        {
            self.shortcut_generation = self.shortcut_generation.wrapping_add(1);
            self.shortcuts.remove(self.shortcut_selected);
            if self.shortcut_selected >= self.shortcuts.len() && !self.shortcuts.is_empty() {
                self.shortcut_selected = self.shortcuts.len() - 1;
            }
            self.sync_shortcut_inputs();
            if self.live_system {
                self.apply_requested = true;
            }
            self.status = InlineStr::from_str_truncate(if self.live_system {
                "Tecla rápida eliminada; aplicando…"
            } else {
                "Tecla rápida eliminada (pulsa Aplicar para guardar)"
            });
        }
        if ButtonWidget::new(rst_btn, "Restaurar predeterminados")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.pending_shortcut_edit = Some(ShortcutEdit::restore());
        }

        let (_, rest) = rest.split_top(8.0);
        let (header_r, rest) = rest.split_top(26.0);
        RectWidget::rounded(header_r, theme.bg_widget, 4.0).draw(canvas, theme);
        let col_x_combo = header_r.x + 64.0;
        let col_x_desc = header_r.x + 244.0;
        let col_x_cmd = header_r.x + 448.0;
        let hdr_sz = (theme.font_size - 1.0).max(11.0);
        canvas.draw_text(
            text,
            "Activo",
            UiRect::new(header_r.x + 8.0, header_r.y + 4.0, 52.0, 18.0),
            theme.text_secondary,
            hdr_sz,
        );
        canvas.draw_text(
            text,
            "Atajo",
            UiRect::new(col_x_combo, header_r.y + 4.0, 170.0, 18.0),
            theme.text_secondary,
            hdr_sz,
        );
        canvas.draw_text(
            text,
            "Descripción",
            UiRect::new(col_x_desc, header_r.y + 4.0, 194.0, 18.0),
            theme.text_secondary,
            hdr_sz,
        );
        canvas.draw_text(
            text,
            "Acción / Comando",
            UiRect::new(
                col_x_cmd,
                header_r.y + 4.0,
                (header_r.x + header_r.w - col_x_cmd - 8.0).max(80.0),
                18.0,
            ),
            theme.text_secondary,
            hdr_sz,
        );

        let (_, rest) = rest.split_top(4.0);
        let table_h = (rest.h - 26.0).max(96.0);
        let (table_r, rest) = rest.split_top(table_h);
        let (_, hint_r) = rest.split_top(4.0);

        if !self.shortcuts.is_empty() && self.shortcut_selected >= self.shortcuts.len() {
            self.shortcut_selected = self.shortcuts.len() - 1;
        }
        if !self.shortcuts.is_empty() && self.open_dropdown == ActiveDropdown::None {
            if input.key_up && self.shortcut_selected > 0 {
                self.shortcut_selected -= 1;
                self.sync_shortcut_inputs();
            } else if input.key_down && self.shortcut_selected + 1 < self.shortcuts.len() {
                self.shortcut_selected += 1;
                self.sync_shortcut_inputs();
            } else if input.key_enter && self.shortcut_selected < self.shortcuts.len() {
                self.sync_shortcut_inputs();
                self.capturing_shortcut = false;
                self.shortcut_editor = ShortcutEditorMode::Edit(self.shortcut_selected);
                return;
            } else if input.key_delete && self.shortcut_selected < self.shortcuts.len() {
                self.shortcut_generation = self.shortcut_generation.wrapping_add(1);
                self.shortcuts.remove(self.shortcut_selected);
                if self.shortcut_selected >= self.shortcuts.len() && !self.shortcuts.is_empty() {
                    self.shortcut_selected = self.shortcuts.len() - 1;
                }
                self.sync_shortcut_inputs();
                if self.live_system {
                    self.apply_requested = true;
                }
            }
        }

        let row_h = 34.0;
        let content_height = self.shortcuts.len() as f32 * row_h;
        let track = self
            .shortcut_scroll
            .viewport(table_r, content_height, row_h, input);
        let row_w = table_r.w - if track.is_some() { 20.0 } else { 0.0 };
        let scroll_y = self.shortcut_scroll.offset();
        let first = (scroll_y / row_h).floor().max(0.0) as usize;
        let visible_count = (table_r.h / row_h).ceil().max(1.0) as usize + 1;
        let end = (first + visible_count).min(self.shortcuts.len());

        for idx in first..end {
            let y = table_r.y + idx as f32 * row_h - scroll_y;
            if y < table_r.y - 0.5 || y + row_h > table_r.y + table_r.h + 0.5 {
                continue;
            }
            let row_r = UiRect::new(table_r.x, y, row_w, row_h);
            let is_sel = idx == self.shortcut_selected;
            let hovered = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if is_sel || hovered {
                let bg = if is_sel {
                    theme.bg_active
                } else {
                    theme.bg_hover
                };
                RectWidget::rounded(row_r.inset(1.0), bg, 4.0).draw(canvas, theme);
            }
            if is_sel {
                RectWidget::rounded(
                    UiRect::new(row_r.x + 2.0, row_r.y + 8.0, 3.0, 18.0),
                    theme.accent,
                    1.5,
                )
                .draw(canvas, theme);
            }

            let cb_r = UiRect::new(row_r.x + 14.0, row_r.y + 5.0, 24.0, 24.0);
            let mut enabled = self.shortcuts[idx].enabled;
            if CheckboxWidget::new(cb_r, "")
                .show(canvas, text, input, theme, &mut enabled)
                .toggled
            {
                self.shortcuts[idx].enabled = enabled;
                self.shortcut_generation = self.shortcut_generation.wrapping_add(1);
                self.shortcut_selected = idx;
                self.sync_shortcut_inputs();
                if self.live_system {
                    self.apply_requested = true;
                }
                self.status = InlineStr::from_str_truncate(if enabled {
                    "Tecla rápida activada"
                } else {
                    "Tecla rápida desactivada"
                });
            }

            let item = self.shortcuts[idx];
            let fg = if item.enabled {
                theme.text_primary
            } else {
                theme.text_secondary
            };

            let pill_r = UiRect::new(row_r.x + 64.0, row_r.y + 4.0, 168.0, 26.0);
            RectWidget {
                rect: pill_r,
                fill: Some(theme.bg_widget),
                fill_bottom: None,
                border: Some(theme.border),
                radius: 5.0,
            }
            .draw(canvas, theme);
            canvas.draw_text(
                text,
                item.combo.as_str(),
                UiRect::new(pill_r.x + 8.0, pill_r.y + 4.0, pill_r.w - 14.0, 18.0),
                fg,
                (theme.font_size - 0.5).max(11.0),
            );

            let (desc_str, desc_fg) = if item.comment.is_empty() {
                ("(Sin descripción)", theme.text_secondary)
            } else {
                (item.comment.as_str(), fg)
            };
            canvas.draw_text(
                text,
                desc_str,
                UiRect::new(row_r.x + 244.0, row_r.y + 7.0, 194.0, 20.0),
                desc_fg,
                theme.font_size,
            );

            let action_str = self.shortcut_rows.action_label(idx, item, bump);
            let action_w = (row_w - 456.0).max(80.0);
            canvas.draw_text(
                text,
                action_str,
                UiRect::new(row_r.x + 448.0, row_r.y + 7.0, action_w, 20.0),
                theme.text_secondary,
                (theme.font_size - 0.5).max(11.0),
            );

            if hovered
                && input.pointer_just_released
                && !cb_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                self.shortcut_selected = idx;
                self.sync_shortcut_inputs();
                let now = std::time::Instant::now();
                let is_double = self.shortcut_last_click.is_some_and(|(t, prev_idx)| {
                    prev_idx == idx
                        && t.elapsed().as_millis() <= u128::from(self.cfg.mouse_double_click_ms)
                });
                if is_double {
                    self.shortcut_last_click = None;
                    self.capturing_shortcut = false;
                    self.open_dropdown = ActiveDropdown::None;
                    self.focus_field = 0;
                    self.shortcut_editor = ShortcutEditorMode::Edit(idx);
                    return;
                }
                self.shortcut_last_click = Some((now, idx));
            }
        }

        if let Some(track) = track {
            self.shortcut_scroll.draw_scrollbar(
                canvas,
                input,
                theme,
                track,
                table_r.h,
                content_height,
            );
        }

        canvas.draw_text(
            text,
            "Doble clic en un atajo para editar · Clic en la casilla para activar o desactivar",
            UiRect::new(hint_r.x, hint_r.y + 2.0, hint_r.w, 20.0),
            theme.text_secondary,
            (theme.font_size - 1.0).max(11.0),
        );
    }

    fn draw_shortcuts_editor(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        RectWidget {
            rect: area,
            fill: Some(theme.bg_widget),
            fill_bottom: None,
            border: Some(theme.border),
            radius: 8.0,
        }
        .draw(canvas, theme);

        let card = area.inset(16.0);
        let title = match self.shortcut_editor {
            ShortcutEditorMode::Add => "Añadir tecla de acceso rápido",
            ShortcutEditorMode::Edit(_) => "Modificar tecla de acceso rápido",
            ShortcutEditorMode::List => return,
        };
        let (title_r, rest) = card.split_top(28.0);
        canvas.draw_text(text, title, title_r, theme.text_primary, 16.0);

        let (_, rest) = rest.split_top(10.0);
        let (lbl_key_r, rest) = rest.split_top(22.0);
        canvas.draw_text(
            text,
            "Tecla de acceso rápido:",
            lbl_key_r,
            theme.text_secondary,
            theme.font_size,
        );

        let (_, rest) = rest.split_top(4.0);
        let (grab_row, rest) = rest.split_top(34.0);
        let grab_w = (grab_row.w - 108.0).max(200.0);
        let grab_r = UiRect::new(grab_row.x, grab_row.y, grab_w, 34.0);
        let clear_r = UiRect::new(grab_r.x + grab_r.w + 8.0, grab_row.y, 100.0, 34.0);
        let grab_label = if self.capturing_shortcut {
            "Pulsa la combinación de teclas… (Esc cancela)"
        } else if self.sc_combo_input.is_empty() {
            "Haz clic aquí para grabar una combinación…"
        } else {
            self.sc_combo_input.as_str()
        };
        if (ButtonWidget {
            rect: grab_r,
            label: grab_label,
            variant: if self.capturing_shortcut {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: self.capturing_shortcut,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.capturing_shortcut = !self.capturing_shortcut;
            self.focus_field = 0;
            self.status = InlineStr::from_str_truncate(if self.capturing_shortcut {
                "Presiona la combinación de teclas (Esc para cancelar)"
            } else {
                "Captura cancelada"
            });
        }
        if ButtonWidget::new(clear_r, "Limpiar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.sc_combo_input = InlineStr::new();
            self.capturing_shortcut = false;
        }

        let (_, rest) = rest.split_top(8.0);
        let (manual_r, rest) = rest.split_top(28.0);
        canvas.draw_text(
            text,
            "Escribir manualmente:",
            UiRect::new(manual_r.x, manual_r.y + 4.0, 146.0, 22.0),
            theme.text_secondary,
            (theme.font_size - 0.5).max(11.0),
        );
        let combo_input_r = UiRect::new(
            manual_r.x + 150.0,
            manual_r.y,
            (manual_r.w - 150.0).max(160.0),
            28.0,
        );
        if (TextInputWidget {
            rect: combo_input_r,
            placeholder: "Ej. Meta, Control+Alt+T o XF86AudioRaiseVolume",
            password_mode: false,
            focused: !self.capturing_shortcut && self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.sc_combo_input)
        .clicked
        {
            self.capturing_shortcut = false;
            self.focus_field = 0;
        }

        let ignore_idx = match self.shortcut_editor {
            ShortcutEditorMode::Edit(idx) => Some(idx),
            _ => None,
        };
        let conflict = self.find_shortcut_conflict(self.sc_combo_input.as_str(), ignore_idx);
        let (_, rest) = rest.split_top(6.0);
        let (warn_r, rest) = rest.split_top(22.0);
        if let Some(conf) = conflict {
            let mut warn = InlineStr::<128>::new();
            let other = self.shortcuts[conf].comment;
            let _ = write!(
                warn,
                "Conflicto: '{}' ya está asignado a {}",
                self.sc_combo_input.as_str(),
                if other.is_empty() {
                    self.shortcuts[conf].command.as_str()
                } else {
                    other.as_str()
                }
            );
            canvas.draw_text(
                text,
                warn.as_str(),
                warn_r,
                ColorRgba::rgb(0xFF, 0x7A, 0x7A),
                (theme.font_size - 0.5).max(11.0),
            );
        }

        let (_, rest) = rest.split_top(8.0);
        let (desc_row, rest) = rest.split_top(28.0);
        canvas.draw_text(
            text,
            "Descripción:",
            UiRect::new(desc_row.x, desc_row.y + 4.0, 146.0, 22.0),
            theme.text_primary,
            theme.font_size,
        );
        let desc_r = UiRect::new(
            desc_row.x + 150.0,
            desc_row.y,
            (desc_row.w - 150.0).max(160.0),
            28.0,
        );
        if (TextInputWidget {
            rect: desc_r,
            placeholder: "Ej. Abrir terminal",
            password_mode: false,
            focused: !self.capturing_shortcut && self.focus_field == 1,
        })
        .show(canvas, text, input, theme, bump, &mut self.sc_comment_input)
        .clicked
        {
            self.capturing_shortcut = false;
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(10.0);
        let (type_row, rest) = rest.split_top(28.0);
        canvas.draw_text(
            text,
            "Tipo de acción:",
            UiRect::new(type_row.x, type_row.y + 4.0, 146.0, 22.0),
            theme.text_primary,
            theme.font_size,
        );
        let cmd_type_r = UiRect::new(type_row.x + 150.0, type_row.y, 104.0, 28.0);
        let dbus_type_r = UiRect::new(cmd_type_r.x + 112.0, type_row.y, 174.0, 28.0);
        if (ButtonWidget {
            rect: cmd_type_r,
            label: "Comando",
            variant: if !self.sc_is_dbus {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.sc_is_dbus = false;
            self.open_dropdown = ActiveDropdown::None;
        }
        if (ButtonWidget {
            rect: dbus_type_r,
            label: "Acción del sistema (D-Bus)",
            variant: if self.sc_is_dbus {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.sc_is_dbus = true;
            if self.sc_cmd_input.is_empty() {
                self.sc_cmd_input = InlineStr::from_str_truncate(DBUS_PRESET_PATHS[0]);
            }
        }
        if self.sc_is_dbus {
            let preset_r = UiRect::new(
                dbus_type_r.x + dbus_type_r.w + 8.0,
                type_row.y,
                (type_row.x + type_row.w - (dbus_type_r.x + dbus_type_r.w + 8.0)).max(140.0),
                28.0,
            );
            let p_idx = DBUS_PRESET_PATHS
                .iter()
                .position(|&p| !p.is_empty() && p == self.sc_cmd_input.as_str())
                .unwrap_or(DBUS_PRESET_PATHS.len() - 1);
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                preset_r,
                &DBUS_PRESET_LABELS,
                p_idx,
                ActiveDropdown::DbusPreset,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (_, rest) = rest.split_top(10.0);
        let (cmd_row, rest) = rest.split_top(28.0);
        let cmd_lbl = if self.sc_is_dbus {
            "Ruta D-Bus:"
        } else {
            "Comando:"
        };
        canvas.draw_text(
            text,
            cmd_lbl,
            UiRect::new(cmd_row.x, cmd_row.y + 4.0, 146.0, 22.0),
            theme.text_primary,
            theme.font_size,
        );
        let cmd_r = UiRect::new(
            cmd_row.x + 150.0,
            cmd_row.y,
            (cmd_row.w - 150.0).max(160.0),
            28.0,
        );
        let ph = if self.sc_is_dbus {
            "/runner/show_hide_dialog"
        } else {
            "rx-terminal o rx-shot"
        };
        if (TextInputWidget {
            rect: cmd_r,
            placeholder: ph,
            password_mode: false,
            focused: !self.capturing_shortcut && self.focus_field == 2,
        })
        .show(canvas, text, input, theme, bump, &mut self.sc_cmd_input)
        .clicked
        {
            self.capturing_shortcut = false;
            self.focus_field = 2;
        }

        let (_, rest) = rest.split_top(10.0);
        let (en_row, rest) = rest.split_top(28.0);
        CheckboxWidget::new(
            UiRect::new(en_row.x + 150.0, en_row.y, 160.0, 28.0),
            "Atajo activo",
        )
        .show(canvas, text, input, theme, &mut self.sc_enabled);

        let (_, btn_area) = rest.split_top(14.0);
        let save_disabled =
            self.sc_combo_input.is_empty() || self.sc_cmd_input.is_empty() || conflict.is_some();
        let save_r = UiRect::new(btn_area.x + btn_area.w - 218.0, btn_area.y, 106.0, 30.0);
        let cancel_r = UiRect::new(btn_area.x + btn_area.w - 104.0, btn_area.y, 104.0, 30.0);

        if (ButtonWidget {
            rect: save_r,
            label: "Guardar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: save_disabled,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            let _ = self.commit_shortcut_draft();
        }
        if ButtonWidget::new(cancel_r, "Cancelar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.shortcut_editor = ShortcutEditorMode::List;
            self.capturing_shortcut = false;
            self.open_dropdown = ActiveDropdown::None;
            self.status = InlineStr::from_str_truncate("Edición cancelada");
        }
    }

    fn draw_power_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &POWER_TABS)
            .show(canvas, text, input, theme, &mut self.power_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(12.0);

        match self.power_tab {
            0 => self.draw_power_battery_tab(canvas, text, input, theme, bump, body),
            1 => self.draw_power_lid_tab(canvas, text, input, theme, body),
            2 => self.draw_power_idle_ac_tab(canvas, text, input, theme, bump, body),
            _ => self.draw_power_idle_bat_keys_tab(canvas, text, input, theme, bump, body),
        }
    }

    fn draw_power_battery_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(30.0);
        let (lbl1, ctrl1) = row1.split_left(200.0);
        let low_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Batería baja ({}%):", self.cfg.power_low_level),
        );
        canvas.draw_text(text, low_lbl, lbl1, theme.text_primary, theme.font_size);
        let mut low = self.cfg.power_low_level as f32;
        let mut sl_low = SliderWidget::new(UiRect::new(ctrl1.x, ctrl1.y, 240.0, 26.0), 5.0, 50.0);
        sl_low.step = 5.0;
        if sl_low
            .show(canvas, input, theme, &mut low, &mut self.drag_power_low)
            .changed
        {
            self.cfg.power_low_level = (low.round() as u32).clamp(5, 50);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(30.0);
        let (lbl2, ctrl2) = row2.split_left(200.0);
        let crit_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("Batería crítica ({}%):", self.cfg.power_critical_level),
        );
        canvas.draw_text(text, crit_lbl, lbl2, theme.text_primary, theme.font_size);
        let mut crit = self.cfg.power_critical_level as f32;
        let mut sl_crit = SliderWidget::new(UiRect::new(ctrl2.x, ctrl2.y, 240.0, 26.0), 2.0, 20.0);
        sl_crit.step = 1.0;
        if sl_crit
            .show(canvas, input, theme, &mut crit, &mut self.drag_power_crit)
            .changed
        {
            self.cfg.power_critical_level = (crit.round() as u32).clamp(2, 20);
        }

        let (_, rest) = rest.split_top(10.0);
        let (row3, rest) = rest.split_top(38.0);
        let (lbl3, ctrl3) = row3.split_left(200.0);
        canvas.draw_text(
            text,
            "Acción batería crítica:",
            lbl3,
            theme.text_primary,
            theme.font_size,
        );
        let act_idx = find_option_idx(
            &POWER_CRITICAL_ACTIONS,
            self.cfg.power_critical_action.as_str(),
        );
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl3.x, ctrl3.y, 180.0, 28.0),
            &POWER_CRITICAL_ACTIONS,
            act_idx,
            ActiveDropdown::PowerCriticalAction,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (row4, rest) = rest.split_top(28.0);
        let mut notif = self.cfg.power_notify_low;
        if CheckboxWidget::new(
            UiRect::new(row4.x, row4.y, row4.w.min(520.0), 26.0),
            "Mostrar aviso en pantalla al alcanzar batería baja",
        )
        .show(canvas, text, input, theme, &mut notif)
        .toggled
        {
            self.cfg.power_notify_low = notif;
        }

        let (_, rest) = rest.split_top(10.0);
        let (row5, _) = rest.split_top(38.0);
        if (ButtonWidget {
            rect: UiRect::new(row5.x, row5.y, row5.w.min(280.0), 30.0),
            label: "Probar aviso de batería baja",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            spawn_sibling("rx-power", &["--low-battery-alert"]);
        }
    }

    fn draw_power_lid_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        let (row1, rest) = area.split_top(32.0);
        let (lbl1, ctrl1) = row1.split_left(210.0);
        canvas.draw_text(
            text,
            "Al cerrar tapa (AC):",
            lbl1,
            theme.text_primary,
            theme.font_size,
        );
        let ac_idx = find_option_idx(&POWER_LID_ACTIONS, self.cfg.power_lid_ac_action.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl1.x, ctrl1.y, 180.0, 28.0),
            &POWER_LID_ACTIONS,
            ac_idx,
            ActiveDropdown::PowerLidAc,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(10.0);
        let (row2, rest) = rest.split_top(38.0);
        let (lbl2, ctrl2) = row2.split_left(210.0);
        canvas.draw_text(
            text,
            "Al cerrar tapa (Batería):",
            lbl2,
            theme.text_primary,
            theme.font_size,
        );
        let bat_idx = find_option_idx(&POWER_LID_ACTIONS, self.cfg.power_lid_bat_action.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(ctrl2.x, ctrl2.y, 180.0, 28.0),
            &POWER_LID_ACTIONS,
            bat_idx,
            ActiveDropdown::PowerLidBat,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (row3, _) = rest.split_top(28.0);
        let mut ext = self.cfg.power_lid_ignore_external;
        if CheckboxWidget::new(
            UiRect::new(row3.x, row3.y, 380.0, 26.0),
            "No actuar si hay monitor externo conectado",
        )
        .show(canvas, text, input, theme, &mut ext)
        .toggled
        {
            self.cfg.power_lid_ignore_external = ext;
        }
    }

    fn draw_power_idle_ac_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let rows: [(&str, u32, usize); 4] = [
            ("Atenuar brillo", self.cfg.power_idle_ac_dim_mins, 0),
            ("Apagar pantalla", self.cfg.power_idle_ac_off_mins, 1),
            ("Bloquear sesión", self.cfg.power_idle_ac_lock_mins, 2),
            ("Suspender equipo", self.cfg.power_idle_ac_suspend_mins, 3),
        ];
        let mut rest = area;
        for (title, val, idx) in rows {
            let (row, next) = rest.split_top(30.0);
            let (_, next2) = next.split_top(8.0);
            rest = next2;
            let (lbl_r, ctrl_r) = row.split_left(210.0);
            let txt = CycleArena::alloc_fmt(bump, format_args!("{title} ({val} min):"));
            canvas.draw_text(text, txt, lbl_r, theme.text_primary, theme.font_size);
            let mut f = val as f32;
            let mut sl =
                SliderWidget::new(UiRect::new(ctrl_r.x, ctrl_r.y, 240.0, 26.0), 0.0, 120.0);
            sl.step = 5.0;
            let drag = match idx {
                0 => &mut self.drag_idle_ac_dim,
                1 => &mut self.drag_idle_ac_off,
                2 => &mut self.drag_idle_ac_lock,
                _ => &mut self.drag_idle_ac_susp,
            };
            if sl.show(canvas, input, theme, &mut f, drag).changed {
                let next_v = (f.round() as u32).min(240);
                match idx {
                    0 => self.cfg.power_idle_ac_dim_mins = next_v,
                    1 => self.cfg.power_idle_ac_off_mins = next_v,
                    2 => self.cfg.power_idle_ac_lock_mins = next_v,
                    _ => self.cfg.power_idle_ac_suspend_mins = next_v,
                }
            }
        }
        canvas.draw_text(
            text,
            "0 min desactiva la acción (en corriente alterna AC).",
            rest.split_top(24.0).0,
            theme.text_secondary,
            theme.font_size - 0.5,
        );
    }

    fn draw_power_idle_bat_keys_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let rows: [(&str, u32, usize); 4] = [
            ("Atenuar brillo (Bat)", self.cfg.power_idle_bat_dim_mins, 0),
            ("Apagar pantalla (Bat)", self.cfg.power_idle_bat_off_mins, 1),
            (
                "Bloquear sesión (Bat)",
                self.cfg.power_idle_bat_lock_mins,
                2,
            ),
            ("Suspender (Bat)", self.cfg.suspend_timeout_mins, 3),
        ];
        let mut rest = area;
        for (title, val, idx) in rows {
            let (row, next) = rest.split_top(30.0);
            let (_, next2) = next.split_top(6.0);
            rest = next2;
            let (lbl_r, ctrl_r) = row.split_left(210.0);
            let txt = CycleArena::alloc_fmt(bump, format_args!("{title} ({val} min):"));
            canvas.draw_text(text, txt, lbl_r, theme.text_primary, theme.font_size);
            let mut f = val as f32;
            let mut sl =
                SliderWidget::new(UiRect::new(ctrl_r.x, ctrl_r.y, 240.0, 26.0), 0.0, 120.0);
            sl.step = 5.0;
            let drag = match idx {
                0 => &mut self.drag_idle_bat_dim,
                1 => &mut self.drag_idle_bat_off,
                2 => &mut self.drag_idle_bat_lock,
                _ => &mut self.drag_suspend,
            };
            if sl.show(canvas, input, theme, &mut f, drag).changed {
                let next_v = (f.round() as u32).min(240);
                match idx {
                    0 => self.cfg.power_idle_bat_dim_mins = next_v,
                    1 => self.cfg.power_idle_bat_off_mins = next_v,
                    2 => self.cfg.power_idle_bat_lock_mins = next_v,
                    _ => self.adjust_suspend_timeout(next_v),
                }
            }
        }

        let (_, rest) = rest.split_top(6.0);
        let (k1, rest) = rest.split_top(38.0);
        let (kl1, kc1) = k1.split_left(210.0);
        canvas.draw_text(
            text,
            "Botón de encendido:",
            kl1,
            theme.text_primary,
            theme.font_size,
        );
        let pb_idx = find_option_idx(&POWER_BUTTON_ACTIONS, self.cfg.power_button_action.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(kc1.x, kc1.y, 170.0, 28.0),
            &POWER_BUTTON_ACTIONS,
            pb_idx,
            ActiveDropdown::PowerButtonAction,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(8.0);
        let (k2, _) = rest.split_top(38.0);
        let (kl2, kc2) = k2.split_left(210.0);
        canvas.draw_text(
            text,
            "Tecla de suspensión:",
            kl2,
            theme.text_primary,
            theme.font_size,
        );
        let sk_idx = find_option_idx(
            &POWER_SUSPEND_KEY_ACTIONS,
            self.cfg.power_suspend_key_action.as_str(),
        );
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(kc2.x, kc2.y, 170.0, 28.0),
            &POWER_SUSPEND_KEY_ACTIONS,
            sk_idx,
            ActiveDropdown::PowerSuspendKeyAction,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );
    }

    fn draw_session_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &SESSION_TABS)
            .show(canvas, text, input, theme, &mut self.session_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(10.0);

        match self.session_tab {
            0 => self.draw_session_basic_tab(canvas, text, input, theme, bump, body),
            1 => self.draw_session_modules_tab(canvas, text, input, theme, body),
            2 => self.draw_session_autostart_tab(canvas, text, input, theme, bump, body),
            3 => self.draw_session_env_tab(canvas, text, input, theme, bump, body),
            _ => self.draw_session_user_dirs_tab(canvas, text, input, theme, bump, body),
        }
    }

    fn draw_session_basic_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (r0, rest) = area.split_top(32.0);
        let (l0, c0) = r0.split_left(160.0);
        canvas.draw_text(
            text,
            "Gestor de ventanas:",
            l0,
            theme.text_primary,
            theme.font_size,
        );
        let wm_idx = find_option_idx(&WM_OPTIONS, self.cfg.window_manager.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(c0.x, c0.y, 180.0, 28.0),
            &WM_OPTIONS,
            wm_idx,
            ActiveDropdown::WindowManager,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(8.0);
        let (r1, rest) = rest.split_top(38.0);
        let (l1, c1) = r1.split_left(160.0);
        canvas.draw_text(
            text,
            "Bloqueador pantalla:",
            l1,
            theme.text_primary,
            theme.font_size,
        );
        let lk_idx = find_option_idx(&LOCKER_OPTIONS, self.cfg.screen_locker.as_str());
        draw_dropdown_ctl(
            canvas,
            text,
            input,
            theme,
            UiRect::new(c1.x, c1.y, 180.0, 28.0),
            &LOCKER_OPTIONS,
            lk_idx,
            ActiveDropdown::ScreenLocker,
            &mut self.open_dropdown,
            &mut self.dropdown_rect,
        );

        let (_, rest) = rest.split_top(12.0);
        let (r2, rest) = rest.split_top(30.0);
        let (l2, c2) = r2.split_left(160.0);
        canvas.draw_text(text, "Terminal:", l2, theme.text_primary, theme.font_size);
        if (TextInputWidget {
            rect: UiRect::new(c2.x, c2.y, 190.0, 28.0),
            placeholder: "rx-terminal",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.terminal_input)
        .clicked
        {
            self.focus_field = 0;
        }

        let (_, rest) = rest.split_top(8.0);
        let (r3, rest) = rest.split_top(30.0);
        let (l3, c3) = r3.split_left(160.0);
        canvas.draw_text(
            text,
            "Navegador web:",
            l3,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(c3.x, c3.y, 190.0, 28.0),
            placeholder: "firefox",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(canvas, text, input, theme, bump, &mut self.browser_input)
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(8.0);
        let (r4, rest) = rest.split_top(30.0);
        let (l4, c4) = r4.split_left(160.0);
        canvas.draw_text(
            text,
            "Gestor de archivos:",
            l4,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(c4.x, c4.y, 190.0, 28.0),
            placeholder: "rx-fm",
            password_mode: false,
            focused: self.focus_field == 2,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.file_manager_input,
        )
        .clicked
        {
            self.focus_field = 2;
        }

        let (_, rest) = rest.split_top(8.0);
        let (r5, _) = rest.split_top(30.0);
        let (l5, c5) = r5.split_left(160.0);
        canvas.draw_text(
            text,
            "Visor de imágenes:",
            l5,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(c5.x, c5.y, 190.0, 28.0),
            placeholder: "rx-image",
            password_mode: false,
            focused: self.focus_field == 3,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.image_viewer_input,
        )
        .clicked
        {
            self.focus_field = 3;
        }
    }

    fn draw_session_modules_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        area: UiRect,
    ) {
        let (hdr, rest) = area.split_top(24.0);
        canvas.draw_text(
            text,
            "Módulos supervisados por rx-session:",
            hdr,
            theme.text_primary,
            theme.font_size,
        );
        let (_, grid) = rest.split_top(8.0);
        let col_w = (grid.w / 3.0).floor();
        for (idx, &module) in SESSION_MODULES_LIST.iter().enumerate() {
            let col = idx % 3;
            let row = idx / 3;
            let r = UiRect::new(
                grid.x + col as f32 * col_w,
                grid.y + row as f32 * 32.0,
                col_w - 8.0,
                26.0,
            );
            let mut active = has_plugin(self.cfg.session_modules.as_str(), module);
            if CheckboxWidget::new(r, module)
                .show(canvas, text, input, theme, &mut active)
                .toggled
            {
                toggle_plugin(&mut self.cfg.session_modules, module, active);
            }
        }
    }

    fn draw_session_autostart_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (list_r, rest) = area.split_top(140.0);
        if ListWidget::new(list_r, &[])
            .show_scrolled_with(
                canvas,
                text,
                input,
                theme,
                self.xdg_autostart.len(),
                |index| {
                    let item = &self.xdg_autostart[index];
                    let mark = if item.enabled { "✓" } else { "✗" };
                    let tray = if item.need_tray { " [tray]" } else { "" };
                    ListItem {
                        primary: CycleArena::alloc_fmt(
                            bump,
                            format_args!(
                                "[{}] {}{} → {}",
                                mark,
                                item.name.as_str(),
                                tray,
                                item.exec.as_str()
                            ),
                        ),
                        secondary: None,
                    }
                },
                &mut self.xdg_autostart_selected,
                &mut self.xdg_autostart_scroll,
            )
            .selection_changed
        {
            if let Some(sel) = self.xdg_autostart.get(self.xdg_autostart_selected) {
                self.xdg_as_name_input = sel.name;
                self.xdg_as_exec_input = sel.exec;
                self.xdg_as_need_tray = sel.need_tray;
            }
        }

        let (_, rest) = rest.split_top(8.0);
        let (r1, rest) = rest.split_top(30.0);
        canvas.draw_text(
            text,
            "Nombre:",
            UiRect::new(r1.x, r1.y + 4.0, 62.0, 24.0),
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(r1.x + 64.0, r1.y, 150.0, 28.0),
            placeholder: "Mi App",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.xdg_as_name_input,
        )
        .clicked
        {
            self.focus_field = 0;
        }
        canvas.draw_text(
            text,
            "Exec:",
            UiRect::new(r1.x + 224.0, r1.y + 4.0, 44.0, 24.0),
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(r1.x + 270.0, r1.y, (r1.w - 270.0).max(120.0), 28.0),
            placeholder: "rx-display -l",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.xdg_as_exec_input,
        )
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, rest) = rest.split_top(8.0);
        let (r2, rest) = rest.split_top(28.0);
        CheckboxWidget::new(
            UiRect::new(r2.x, r2.y, 260.0, 26.0),
            "Esperar bandeja (X-LXQt-Need-Tray)",
        )
        .show(canvas, text, input, theme, &mut self.xdg_as_need_tray);

        let (_, r3) = rest.split_top(8.0);
        if ButtonWidget::new(UiRect::new(r3.x, r3.y, 130.0, 28.0), "Guardar .desktop")
            .show(canvas, text, input, theme)
            .clicked
            && !self.xdg_as_name_input.as_str().trim().is_empty()
            && !self.xdg_as_exec_input.as_str().trim().is_empty()
            && !self.autostart_busy
            && self.autostart_pending.is_none()
        {
            let item = XdgAutostartItem {
                filename: self
                    .xdg_autostart
                    .get(self.xdg_autostart_selected)
                    .filter(|s| s.name == self.xdg_as_name_input)
                    .map(|s| s.filename)
                    .unwrap_or_default(),
                name: self.xdg_as_name_input,
                exec: self.xdg_as_exec_input,
                enabled: true,
                need_tray: self.xdg_as_need_tray,
            };
            self.autostart_pending = Some(background::AutostartEdit::Save(item));
            self.status = InlineStr::from_str_truncate(if self.live_system {
                "Guardando autoarranque…"
            } else {
                "Autostart XDG guardado"
            });
        }
        if ButtonWidget::new(
            UiRect::new(r3.x + 138.0, r3.y, 118.0, 28.0),
            "Alternar On/Off",
        )
        .show(canvas, text, input, theme)
        .clicked
            && self.xdg_autostart_selected < self.xdg_autostart.len()
            && !self.autostart_busy
            && self.autostart_pending.is_none()
        {
            let mut item = self.xdg_autostart[self.xdg_autostart_selected];
            item.enabled = !item.enabled;
            if self.live_system {
                self.autostart_pending = Some(background::AutostartEdit::Save(item));
            } else {
                self.xdg_autostart[self.xdg_autostart_selected] = item;
            }
        }
        if ButtonWidget::new(UiRect::new(r3.x + 264.0, r3.y, 100.0, 28.0), "Eliminar")
            .show(canvas, text, input, theme)
            .clicked
            && self.xdg_autostart_selected < self.xdg_autostart.len()
            && !self.autostart_busy
            && self.autostart_pending.is_none()
        {
            let fname = self.xdg_autostart[self.xdg_autostart_selected].filename;
            if self.live_system {
                self.autostart_pending = Some(background::AutostartEdit::Delete(fname));
            } else {
                self.xdg_autostart.remove(self.xdg_autostart_selected);
            }
            if self.xdg_autostart_selected >= self.xdg_autostart.len()
                && !self.xdg_autostart.is_empty()
            {
                self.xdg_autostart_selected = self.xdg_autostart.len() - 1;
            }
        }
    }

    fn draw_session_env_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (list_r, rest) = area.split_top(160.0);
        let env_snap = self.cfg.session_env;
        let mut items = ArenaVec::<ListItem<'_>>::new_in(bump);
        let mut count = 0usize;
        for pair in env_snap.as_str().split(';') {
            let trimmed = pair.trim();
            if trimmed.is_empty() {
                continue;
            }
            items.push(ListItem {
                primary: trimmed,
                secondary: None,
            });
            count += 1;
        }
        if ListWidget::new(list_r, items.as_slice())
            .show_scrolled(
                canvas,
                text,
                input,
                theme,
                &mut self.env_selected,
                &mut self.env_scroll,
            )
            .selection_changed
        {
            if let Some(pair) = env_snap
                .as_str()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .nth(self.env_selected)
            {
                if let Some((k, v)) = pair.split_once('=') {
                    self.env_key_input = InlineStr::from_str_truncate(k.trim());
                    self.env_val_input = InlineStr::from_str_truncate(v.trim());
                }
            }
        }

        let (_, rest) = rest.split_top(10.0);
        let (r1, rest) = rest.split_top(30.0);
        if (TextInputWidget {
            rect: UiRect::new(r1.x, r1.y, 190.0, 28.0),
            placeholder: "VARIABLE",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.env_key_input)
        .clicked
        {
            self.focus_field = 0;
        }
        if (TextInputWidget {
            rect: UiRect::new(r1.x + 198.0, r1.y, (r1.w - 198.0).max(140.0), 28.0),
            placeholder: "valor",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(canvas, text, input, theme, bump, &mut self.env_val_input)
        .clicked
        {
            self.focus_field = 1;
        }

        let (_, r2) = rest.split_top(10.0);
        if ButtonWidget::new(UiRect::new(r2.x, r2.y, 150.0, 28.0), "Añadir / Actualizar")
            .show(canvas, text, input, theme)
            .clicked
            && !self.env_key_input.as_str().trim().is_empty()
        {
            let key = self.env_key_input.as_str().trim();
            let val = self.env_val_input.as_str().trim();
            let mut next = InlineStr::<256>::new();
            let mut replaced = false;
            for pair in env_snap
                .as_str()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !next.is_empty() {
                    next.push_str_truncate(";");
                }
                if let Some((k, _)) = pair.split_once('=') {
                    if k.trim() == key {
                        next.push_str_truncate(key);
                        next.push_str_truncate("=");
                        next.push_str_truncate(val);
                        replaced = true;
                        continue;
                    }
                }
                next.push_str_truncate(pair);
            }
            if !replaced {
                if !next.is_empty() {
                    next.push_str_truncate(";");
                }
                next.push_str_truncate(key);
                next.push_str_truncate("=");
                next.push_str_truncate(val);
            }
            self.cfg.session_env = next;
        }
        if ButtonWidget::new(UiRect::new(r2.x + 158.0, r2.y, 100.0, 28.0), "Quitar")
            .show(canvas, text, input, theme)
            .clicked
            && self.env_selected < count
        {
            let mut next = InlineStr::<256>::new();
            for (idx, pair) in env_snap
                .as_str()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .enumerate()
            {
                if idx == self.env_selected {
                    continue;
                }
                if !next.is_empty() {
                    next.push_str_truncate(";");
                }
                next.push_str_truncate(pair);
            }
            self.cfg.session_env = next;
            if self.env_selected > 0 && self.env_selected >= count - 1 {
                self.env_selected -= 1;
            }
        }
    }

    fn draw_session_user_dirs_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let mut rest = area;
        let rows: [(&str, usize); 6] = [
            ("Escritorio:", 0),
            ("Descargas:", 1),
            ("Documentos:", 2),
            ("Música:", 3),
            ("Imágenes:", 4),
            ("Vídeos:", 5),
        ];
        for (lbl, idx) in rows {
            let (row, next) = rest.split_top(30.0);
            let (_, next2) = next.split_top(6.0);
            rest = next2;
            let (lr, cr) = row.split_left(130.0);
            canvas.draw_text(text, lbl, lr, theme.text_primary, theme.font_size);
            let field = match idx {
                0 => &mut self.user_dirs.desktop,
                1 => &mut self.user_dirs.downloads,
                2 => &mut self.user_dirs.documents,
                3 => &mut self.user_dirs.music,
                4 => &mut self.user_dirs.pictures,
                _ => &mut self.user_dirs.videos,
            };
            if (TextInputWidget {
                rect: UiRect::new(cr.x, cr.y, (cr.w - 8.0).max(200.0), 28.0),
                placeholder: "$HOME/...",
                password_mode: false,
                focused: self.focus_field == idx,
            })
            .show(canvas, text, input, theme, bump, field)
            .clicked
            {
                self.focus_field = idx;
            }
        }
    }

    fn draw_associations_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (tab_r, rest) = area.split_top(30.0);
        if TabBarWidget::new(tab_r, &ASSOC_TABS)
            .show(canvas, text, input, theme, &mut self.assoc_tab)
            .changed
        {
            self.open_dropdown = ActiveDropdown::None;
            self.focus_field = 0;
        }
        let (_, body) = rest.split_top(10.0);
        if self.assoc_tab == 0 {
            self.draw_associations_mime_tab(canvas, text, input, theme, bump, body);
        } else {
            self.draw_associations_defaults_tab(canvas, text, input, theme, bump, body);
        }
    }

    fn draw_associations_mime_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let (filter_r, rest) = area.split_top(28.0);
        let filter_in_r = UiRect::new(filter_r.x, filter_r.y, 175.0, 26.0);
        if (TextInputWidget {
            rect: filter_in_r,
            placeholder: "Filtrar MIME",
            password_mode: false,
            focused: self.focus_field == 1,
        })
        .show(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.mime_filter_input,
        )
        .clicked
        {
            self.focus_field = 1;
        }
        let new_in_r = UiRect::new(filter_in_r.x + 181.0, filter_r.y, 130.0, 26.0);
        if (TextInputWidget {
            rect: new_in_r,
            placeholder: "nuevo/mime",
            password_mode: false,
            focused: self.focus_field == 2,
        })
        .show(canvas, text, input, theme, bump, &mut self.new_mime_input)
        .clicked
        {
            self.focus_field = 2;
        }
        let add_m_r = UiRect::new(new_in_r.x + 134.0, filter_r.y, 70.0, 26.0);
        if ButtonWidget::new(add_m_r, "+ MIME")
            .show(canvas, text, input, theme)
            .clicked
        {
            let m = self.new_mime_input.as_str().trim();
            if !m.is_empty() {
                self.mime_pending_add = Some(InlineStr::from_str_truncate(m));
            }
        }
        let del_m_r = UiRect::new(add_m_r.x + 74.0, filter_r.y, 70.0, 26.0);
        if ButtonWidget::new(del_m_r, "- MIME")
            .show(canvas, text, input, theme)
            .clicked
            && self.mime_selected < self.mime_rows.len()
        {
            self.mime_pending_delete = Some(self.mime_selected);
        }

        let (_, rest) = rest.split_top(6.0);
        let (lists_r, rest) = rest.split_top(190.0);
        let (mime_list_r, apps_list_r) = lists_r.split_left((lists_r.w * 0.54).floor());
        let apps_list_r = UiRect::new(
            apps_list_r.x + 8.0,
            apps_list_r.y,
            (apps_list_r.w - 8.0).max(100.0),
            apps_list_r.h,
        );

        let mime_sel_changed = ListWidget::new(mime_list_r, &[])
            .show_scrolled_with(
                canvas,
                text,
                input,
                theme,
                self.mime_indices.len(),
                |index| {
                    let row = &self.mime_rows[self.mime_indices[index]];
                    let app = if row.desktop_app.is_empty() {
                        "(sin asignar)"
                    } else {
                        row.desktop_app.as_str()
                    };
                    ListItem {
                        primary: CycleArena::alloc_fmt(
                            bump,
                            format_args!("{} → {}", row.label.as_str(), app),
                        ),
                        secondary: Some(if row.added_apps.is_empty() {
                            row.mime.as_str()
                        } else {
                            CycleArena::alloc_fmt(
                                bump,
                                format_args!(
                                    "{}  (+{})",
                                    row.mime.as_str(),
                                    row.added_apps.as_str()
                                ),
                            )
                        }),
                    }
                },
                &mut self.mime_list_pos,
                &mut self.mime_scroll,
            )
            .selection_changed;
        if mime_sel_changed {
            if let Some(&index) = self.mime_indices.get(self.mime_list_pos) {
                self.mime_selected = index;
                self.sync_mime_input();
            }
        }

        if ListWidget::new(apps_list_r, &[])
            .show_scrolled_with(
                canvas,
                text,
                input,
                theme,
                self.desktop_apps.len(),
                |index| ListItem {
                    primary: self.desktop_apps[index].name.as_str(),
                    secondary: Some(self.desktop_apps[index].desktop_id.as_str()),
                },
                &mut self.desktop_app_selected,
                &mut self.desktop_app_scroll,
            )
            .selection_changed
            && self.desktop_app_selected < self.desktop_apps.len()
        {
            self.mime_app_input = self.desktop_apps[self.desktop_app_selected].desktop_id;
        }

        let (_, edit_r) = rest.split_top(8.0);
        let mut icon_offset = 0.0;
        if let Some(app_info) = self.desktop_apps.get(self.desktop_app_selected) {
            if !app_info.icon.is_empty() {
                let ic_r = UiRect::new(edit_r.x, edit_r.y + 2.0, 24.0, 24.0);
                if self
                    .icons
                    .draw_icon(canvas, app_info.icon.as_str(), ic_r, theme.text_primary)
                {
                    icon_offset = 30.0;
                }
            }
        }
        let app_in_r = UiRect::new(edit_r.x + icon_offset, edit_r.y, 195.0, 28.0);
        let res = TextInputWidget {
            rect: app_in_r,
            placeholder: "aplicacion.desktop",
            password_mode: false,
            focused: self.focus_field == 0,
        }
        .show(canvas, text, input, theme, bump, &mut self.mime_app_input);
        if res.clicked {
            self.focus_field = 0;
        }
        let set_r = UiRect::new(app_in_r.x + 201.0, edit_r.y, 114.0, 28.0);
        if (ButtonWidget::new(set_r, "Fijar Default")
            .show(canvas, text, input, theme)
            .clicked
            || res.submitted)
            && self.mime_selected < self.mime_rows.len()
            && !self.mime_app_input.as_str().trim().is_empty()
        {
            self.mime_rows[self.mime_selected].desktop_app =
                InlineStr::from_str_truncate(self.mime_app_input.as_str().trim());
            self.status = InlineStr::from_str_truncate("Default actualizado (pulsa Aplicar)");
        }
        let add_pri_r = UiRect::new(set_r.x + 120.0, edit_r.y, 128.0, 28.0);
        if ButtonWidget::new(add_pri_r, "+ Añadir prioridad")
            .show(canvas, text, input, theme)
            .clicked
            && self.mime_selected < self.mime_rows.len()
            && !self.mime_app_input.as_str().trim().is_empty()
        {
            let app_id = self.mime_app_input.as_str().trim();
            let row = &mut self.mime_rows[self.mime_selected];
            if !row
                .added_apps
                .as_str()
                .split(';')
                .any(|p| p.trim() == app_id)
            {
                if !row.added_apps.is_empty() {
                    row.added_apps.push_str_truncate(";");
                }
                row.added_apps.push_str_truncate(app_id);
                self.status = InlineStr::from_str_truncate("App añadida a Added Associations");
            }
        }
    }

    fn draw_associations_defaults_tab(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let cats: [(&str, &str); 4] = [
            ("Navegador Web:", "x-scheme-handler/http"),
            ("Cliente de Correo:", "x-scheme-handler/mailto"),
            ("Gestor de Archivos:", "inode/directory"),
            ("Editor de Texto:", "text/plain"),
        ];
        let mut rest = area;
        for (title, mime) in cats {
            let (row, next) = rest.split_top(38.0);
            let (_, next2) = next.split_top(8.0);
            rest = next2;
            let (lbl_r, ctrl_r) = row.split_left(160.0);
            canvas.draw_text(text, title, lbl_r, theme.text_primary, theme.font_size);
            let current = self
                .mime_rows
                .iter()
                .find(|r| r.mime.as_str() == mime)
                .map(|r| r.desktop_app.as_str())
                .unwrap_or("(sin asignar)");
            let cur_r = UiRect::new(ctrl_r.x, ctrl_r.y + 4.0, 220.0, 24.0);
            canvas.draw_text(text, current, cur_r, theme.text_secondary, theme.font_size);
            let btn_r = UiRect::new(ctrl_r.x + 230.0, ctrl_r.y, 160.0, 28.0);
            if ButtonWidget::new(btn_r, "Usar app escrita")
                .show(canvas, text, input, theme)
                .clicked
                && !self.mime_app_input.as_str().trim().is_empty()
            {
                let app = InlineStr::from_str_truncate(self.mime_app_input.as_str().trim());
                let targets: &[&str] = if mime == "x-scheme-handler/http" {
                    &[
                        "x-scheme-handler/http",
                        "x-scheme-handler/https",
                        "text/html",
                    ]
                } else {
                    &[mime]
                };
                for &t in targets {
                    if let Some(r) = self.mime_rows.iter_mut().find(|r| r.mime.as_str() == t) {
                        r.desktop_app = app;
                    }
                }
                self.status = InlineStr::from_str_truncate("Categoría actualizada (pulsa Aplicar)");
            }
        }

        let (term_r, rest) = rest.split_top(38.0);
        let (tl, tc) = term_r.split_left(160.0);
        canvas.draw_text(text, "Terminal:", tl, theme.text_primary, theme.font_size);
        let t_lbl = CycleArena::alloc_fmt(
            bump,
            format_args!("{} (desde Sesión)", self.cfg.terminal_cmd.as_str()),
        );
        canvas.draw_text(text, t_lbl, tc, theme.text_secondary, theme.font_size);

        let (_, edit_r) = rest.split_top(12.0);
        let (el, ec) = edit_r.split_left(160.0);
        canvas.draw_text(
            text,
            "App (.desktop):",
            el,
            theme.text_primary,
            theme.font_size,
        );
        if (TextInputWidget {
            rect: UiRect::new(ec.x, ec.y, 240.0, 28.0),
            placeholder: "firefox.desktop",
            password_mode: false,
            focused: self.focus_field == 0,
        })
        .show(canvas, text, input, theme, bump, &mut self.mime_app_input)
        .clicked
        {
            self.focus_field = 0;
        }
    }

    fn draw_locale_body(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
        area: UiRect,
    ) {
        let loc_opts = inline_slice_to_arena(bump, &self.system_locales);
        let rows: [(&str, ActiveDropdown, InlineStr<32>); 6] = [
            (
                "Idioma (LANG):",
                ActiveDropdown::LocaleLang,
                self.cfg.locale_lang,
            ),
            (
                "Hora (LC_TIME):",
                ActiveDropdown::LocaleTime,
                self.cfg.locale_time,
            ),
            (
                "Números (LC_NUMERIC):",
                ActiveDropdown::LocaleNumeric,
                self.cfg.locale_numeric,
            ),
            (
                "Moneda (LC_MONETARY):",
                ActiveDropdown::LocaleMonetary,
                self.cfg.locale_monetary,
            ),
            (
                "Unidades (LC_MEASUREMENT):",
                ActiveDropdown::LocaleMeasurement,
                self.cfg.locale_measurement,
            ),
            (
                "Ordenación (LC_COLLATE):",
                ActiveDropdown::LocaleCollate,
                self.cfg.locale_collate,
            ),
        ];
        let mut rest = area;
        for (title, dd_kind, val) in rows {
            let (row, next) = rest.split_top(38.0);
            let (_, next2) = next.split_top(8.0);
            rest = next2;
            let (lr, cr) = row.split_left(220.0);
            canvas.draw_text(text, title, lr, theme.text_primary, theme.font_size);
            let sel_idx = if val.is_empty() {
                0
            } else {
                find_inline_idx(&self.system_locales, val.as_str())
            };
            draw_dropdown_ctl(
                canvas,
                text,
                input,
                theme,
                UiRect::new(cr.x, cr.y, 220.0, 28.0),
                loc_opts.as_slice(),
                sel_idx,
                dd_kind,
                &mut self.open_dropdown,
                &mut self.dropdown_rect,
            );
        }

        let (note_r, _) = rest.split_top(26.0);
        canvas.draw_text(
            text,
            "Idiomas instalados: idioma y formatos regionales del sistema.",
            note_r,
            theme.text_secondary,
            theme.font_size - 0.5,
        );
        let button = UiRect::new(note_r.x, note_r.y + 32.0, 310.0, 30.0);
        if ButtonWidget::new(
            button,
            if self.locale_install_busy {
                "Instalando formatos regionales…"
            } else {
                "Descargar todos los formatos regionales"
            },
        )
        .show(canvas, text, input, theme)
        .clicked
            && !self.locale_install_busy
            && !self.locale_install_pending
            && !self.discovery_busy
        {
            self.locale_install_pending = true;
            self.status = InlineStr::from_str_truncate(
                "Se solicitará autenticación para descargar los idiomas",
            );
        }
        canvas.draw_text(
            text,
            "La interfaz de ArenaDE admite español, inglés, interlingua y esperanto.",
            UiRect::new(note_r.x, button.y + 38.0, area.w, 26.0),
            theme.text_secondary,
            theme.font_size - 0.5,
        );
    }

    fn draw_open_dropdown_overlay(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) {
        if self.open_dropdown != self.dropdown_scroll_owner {
            self.dropdown_scroll.reset();
            self.dropdown_scroll_owner = self.open_dropdown;
        }
        match self.open_dropdown {
            ActiveDropdown::None => {}
            ActiveDropdown::GtkTheme => {
                let mut sel = find_inline_idx(&self.gtk_themes, self.cfg.gtk_theme.as_str());
                let opts = inline_slice_to_arena(bump, &self.gtk_themes);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.gtk_theme = self.gtk_themes[sel];
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::QtPlatform => {
                let mut sel =
                    find_option_idx(&QT_PLATFORM_OPTIONS, self.cfg.qt_platform_theme.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &QT_PLATFORM_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.qt_platform_theme =
                        InlineStr::from_str_truncate(QT_PLATFORM_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::FontFamily => {
                let mut sel = find_inline_idx(&self.font_families, self.cfg.font_family.as_str());
                let opts = inline_slice_to_arena(bump, &self.font_families);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.font_family = self.font_families[sel];
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::FontHinting => {
                let mut sel =
                    find_option_idx(&FONT_HINTING_OPTIONS, self.cfg.font_hinting.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &FONT_HINTING_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.font_hinting = InlineStr::from_str_truncate(FONT_HINTING_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::WallpaperMode => {
                let mut sel =
                    find_option_idx(&WALLPAPER_MODE_OPTIONS, self.cfg.wallpaper_mode.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &WALLPAPER_MODE_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.wallpaper_mode =
                        InlineStr::from_str_truncate(WALLPAPER_MODE_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PanelPos => {
                let mut sel = find_option_idx(&PANEL_POS_OPTIONS, self.cfg.panel_position.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &PANEL_POS_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.panel_position = InlineStr::from_str_truncate(PANEL_POS_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::MouseAccelProfile => {
                let mut sel = find_option_idx(
                    &ACCEL_PROFILE_OPTIONS,
                    self.cfg.mouse_accel_profile.as_str(),
                );
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &ACCEL_PROFILE_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.mouse_accel_profile =
                        InlineStr::from_str_truncate(ACCEL_PROFILE_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::KbLayout => {
                let primary = self
                    .kb_layouts_input
                    .as_str()
                    .split(',')
                    .next()
                    .unwrap_or("us")
                    .trim();
                let mut sel = find_inline_idx(&self.xkb_layouts, primary);
                let opts = keyboard_options_to_arena(bump, &self.xkb_layouts);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    let chosen = self.xkb_layouts[sel].as_str();
                    let cur = self.kb_layouts_input.as_str().trim();
                    if cur.is_empty() {
                        self.kb_layouts_input = InlineStr::from_str_truncate(chosen);
                    } else if !cur.split(',').any(|part| part.trim() == chosen) {
                        self.kb_layouts_input.push_str_truncate(",");
                        self.kb_layouts_input.push_str_truncate(chosen);
                    }
                    self.cfg.kb_layout = self.kb_layouts_input;
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::KbToggleOption => {
                let mut sel = if self.cfg.kb_toggle_option.is_empty() {
                    0
                } else {
                    find_option_idx(&KB_TOGGLE_OPTIONS, self.cfg.kb_toggle_option.as_str())
                };
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &KB_TOGGLE_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.kb_toggle_option = if sel == 0 {
                        InlineStr::new()
                    } else {
                        InlineStr::from_str_truncate(KB_TOGGLE_OPTIONS[sel])
                    };
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::TouchpadDevice => {
                let mut sel = if self.cfg.touchpad_device.is_empty() {
                    0
                } else {
                    find_inline_idx(&self.touchpad_devices, self.cfg.touchpad_device.as_str())
                };
                let opts = inline_slice_to_arena(bump, &self.touchpad_devices);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.touchpad_device = if sel == 0 {
                        InlineStr::new()
                    } else {
                        self.touchpad_devices[sel]
                    };
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::TouchpadScrollMethod => {
                let mut sel = find_option_idx(
                    &TOUCHPAD_SCROLL_OPTIONS,
                    self.cfg.touchpad_scroll_method.as_str(),
                );
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &TOUCHPAD_SCROLL_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.touchpad_scroll_method =
                        InlineStr::from_str_truncate(TOUCHPAD_SCROLL_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::BacklightDevice => {
                let mut sel = self
                    .backlight_selected
                    .min(self.backlight_devices.len().saturating_sub(1));
                let opts = inline_slice_to_arena(bump, &self.backlight_devices);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.backlight_selected = sel;
                    if self.live_system {
                        self.backlight_refresh_pending = true;
                    }
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::NotifyPos => {
                let mut sel =
                    find_option_idx(&NOTIFY_POS_OPTIONS, self.cfg.notify_position.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &NOTIFY_POS_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.notify_position =
                        InlineStr::from_str_truncate(NOTIFY_POS_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::DbusPreset => {
                let mut sel = DBUS_PRESET_PATHS
                    .iter()
                    .position(|&p| !p.is_empty() && p == self.sc_cmd_input.as_str())
                    .unwrap_or(DBUS_PRESET_PATHS.len() - 1);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &DBUS_PRESET_LABELS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                    && !DBUS_PRESET_PATHS[sel].is_empty()
                {
                    self.sc_cmd_input = InlineStr::from_str_truncate(DBUS_PRESET_PATHS[sel]);
                    self.sc_is_dbus = true;
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PowerCriticalAction => {
                let mut sel = find_option_idx(
                    &POWER_CRITICAL_ACTIONS,
                    self.cfg.power_critical_action.as_str(),
                );
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &POWER_CRITICAL_ACTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.power_critical_action =
                        InlineStr::from_str_truncate(POWER_CRITICAL_ACTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PowerLidAc => {
                let mut sel =
                    find_option_idx(&POWER_LID_ACTIONS, self.cfg.power_lid_ac_action.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &POWER_LID_ACTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.power_lid_ac_action =
                        InlineStr::from_str_truncate(POWER_LID_ACTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PowerLidBat => {
                let mut sel =
                    find_option_idx(&POWER_LID_ACTIONS, self.cfg.power_lid_bat_action.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &POWER_LID_ACTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.power_lid_bat_action =
                        InlineStr::from_str_truncate(POWER_LID_ACTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PowerButtonAction => {
                let mut sel =
                    find_option_idx(&POWER_BUTTON_ACTIONS, self.cfg.power_button_action.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &POWER_BUTTON_ACTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.power_button_action =
                        InlineStr::from_str_truncate(POWER_BUTTON_ACTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::PowerSuspendKeyAction => {
                let mut sel = find_option_idx(
                    &POWER_SUSPEND_KEY_ACTIONS,
                    self.cfg.power_suspend_key_action.as_str(),
                );
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &POWER_SUSPEND_KEY_ACTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.power_suspend_key_action =
                        InlineStr::from_str_truncate(POWER_SUSPEND_KEY_ACTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::WindowManager => {
                let mut sel = find_option_idx(&WM_OPTIONS, self.cfg.window_manager.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &WM_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.window_manager = InlineStr::from_str_truncate(WM_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::ScreenLocker => {
                let mut sel = find_option_idx(&LOCKER_OPTIONS, self.cfg.screen_locker.as_str());
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, &LOCKER_OPTIONS)
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    self.cfg.screen_locker = InlineStr::from_str_truncate(LOCKER_OPTIONS[sel]);
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
            ActiveDropdown::LocaleLang
            | ActiveDropdown::LocaleTime
            | ActiveDropdown::LocaleNumeric
            | ActiveDropdown::LocaleMonetary
            | ActiveDropdown::LocaleMeasurement
            | ActiveDropdown::LocaleCollate => {
                let kind = self.open_dropdown;
                let current = match kind {
                    ActiveDropdown::LocaleLang => self.cfg.locale_lang,
                    ActiveDropdown::LocaleTime => self.cfg.locale_time,
                    ActiveDropdown::LocaleNumeric => self.cfg.locale_numeric,
                    ActiveDropdown::LocaleMonetary => self.cfg.locale_monetary,
                    ActiveDropdown::LocaleMeasurement => self.cfg.locale_measurement,
                    _ => self.cfg.locale_collate,
                };
                let mut sel = if current.is_empty() {
                    0
                } else {
                    find_inline_idx(&self.system_locales, current.as_str())
                };
                let opts = inline_slice_to_arena(bump, &self.system_locales);
                let mut open = true;
                if DropdownWidget::new(self.dropdown_rect, opts.as_slice())
                    .show_popup_scrolled(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut sel,
                        &mut open,
                        &mut self.dropdown_scroll,
                    )
                    .changed
                {
                    let next = if sel == 0 {
                        InlineStr::new()
                    } else {
                        InlineStr::from_str_truncate(self.system_locales[sel].as_str())
                    };
                    match kind {
                        ActiveDropdown::LocaleLang => self.cfg.locale_lang = next,
                        ActiveDropdown::LocaleTime => self.cfg.locale_time = next,
                        ActiveDropdown::LocaleNumeric => self.cfg.locale_numeric = next,
                        ActiveDropdown::LocaleMonetary => self.cfg.locale_monetary = next,
                        ActiveDropdown::LocaleMeasurement => self.cfg.locale_measurement = next,
                        _ => self.cfg.locale_collate = next,
                    }
                }
                if !open {
                    self.open_dropdown = ActiveDropdown::None;
                }
            }
        }
    }
}

impl XdgAppHandler for SettingsApp {
    fn set_waker(&mut self, waker: core_ui::WakeHandle) {
        self.waker = Some(waker);
    }

    fn close_requested(&mut self) -> bool {
        self.capturing_shortcut = false;
        if self.apply_busy
            || self.autostart_busy
            || self.autostart_pending.is_some()
            || self.backlight_pending.is_some()
        {
            self.close_after_apply = true;
            self.status = InlineStr::from_str_truncate("Terminando de guardar antes de cerrar…");
            false
        } else {
            self.apply_requested = false;
            true
        }
    }

    fn poll_background(&mut self) -> bool {
        let mut changed = self.poll_settings_workers();
        if let Some(edit) = self.pending_shortcut_edit.take() {
            self.shortcut_generation = self.shortcut_generation.wrapping_add(1);
            match edit.item {
                Some(item) => {
                    self.shortcuts.push(item);
                    self.shortcut_selected = self.shortcuts.len() - 1;
                    self.shortcut_scroll.reset();
                }
                None => {
                    self.shortcuts = default_shortcuts();
                    self.shortcut_selected = 0;
                    self.shortcut_scroll.reset();
                    self.status = InlineStr::from_str_truncate(
                        "Teclas rápidas restauradas (pulsa Aplicar para guardar)",
                    );
                }
            }
            if self.live_system {
                self.apply_requested = true;
            }
            self.sync_shortcut_inputs();
            changed = true;
        }
        if let Some(result) = self
            .apply_worker
            .as_ref()
            .filter(|_| self.apply_busy)
            .and_then(ApplyWorker::try_result)
        {
            if result.is_err() {
                self.close_after_apply = false;
            }
            self.status = result.unwrap_or_else(|status| status);
            if self.shortcut_generation != self.applying_shortcut_generation {
                self.close_after_apply = false;
                let _ = write!(self.status, "; hay cambios sin guardar");
            }
            self.apply_busy = false;
            changed = true;
        }
        if self.apply_requested && !self.apply_busy {
            self.apply_requested = false;
            if let Some(snapshot) = self.prepare_apply_snapshot() {
                self.applying_shortcut_generation = self.shortcut_generation;
                if self.apply_worker.is_none() {
                    self.apply_worker = ApplyWorker::start(self.waker.clone()).ok();
                }
                self.apply_busy = self
                    .apply_worker
                    .as_ref()
                    .is_some_and(|worker| worker.submit(snapshot));
                if !self.apply_busy {
                    self.status = InlineStr::from_str_truncate("No se pudo iniciar el guardado");
                }
            }
            changed = true;
        }
        changed
    }

    fn capturing_global_shortcut(&self) -> bool {
        self.capturing_shortcut
    }

    fn on_focus_change(&mut self, focused: bool) -> bool {
        let was_capturing = self.capturing_shortcut;
        if !focused {
            self.capturing_shortcut = false;
        }
        was_capturing && !focused
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        if self.apply_busy
            || (self.cfg.theme == cfg.theme
                && self.cfg.window_material == cfg.window_material
                && self.cfg.gtk_theme == cfg.gtk_theme
                && self.cfg.icon_theme == cfg.icon_theme
                && self.material_wallpaper == cfg.wallpaper_png
                && self.material_gradient == (cfg.wallpaper_top, cfg.wallpaper_bottom))
        {
            return;
        }
        self.cfg.theme = cfg.theme;
        self.cfg.window_material = cfg.window_material;
        self.cfg.gtk_theme = cfg.gtk_theme;
        self.cfg.icon_theme = cfg.icon_theme;
        self.cfg.wallpaper_png = cfg.wallpaper_png;
        self.cfg.wallpaper_top = cfg.wallpaper_top;
        self.cfg.wallpaper_bottom = cfg.wallpaper_bottom;
        self.icons.set_theme(cfg.icon_theme.as_str());
        self.material_dirty = true;
        self.prepared_material = cfg.window_material;
        self.material_wallpaper = cfg.wallpaper_png;
        self.material_gradient = (cfg.wallpaper_top, cfg.wallpaper_bottom);
        self.material_canvas_dirty = true;
    }
    fn prepare_canvas(&mut self, canvas: &mut SurfaceCanvas) {
        if self.material_canvas_dirty {
            canvas.configure_material_source(&self.cfg, self.material.clone());
            self.material_canvas_dirty = false;
        }
    }
    fn uses_window_material(&self) -> bool {
        false
    }
    fn wants_background_blur(&self) -> bool {
        true
    }

    fn set_background_blur_available(&mut self, available: bool) {
        self.background_blur = available;
    }

    fn next_timer_timeout(&self) -> Option<std::time::Duration> {
        if self.discovery_pending
            || self.backlight_refresh_pending
            || self.image_picker_pending.is_some()
            || self.menu_icon_picker_pending
            || self.mime_pending_add.is_some()
            || self.mime_pending_delete.is_some()
            || self.mime_cached_filter != self.mime_filter_input
            || self.backlight_pending.is_some()
            || self.autostart_pending.is_some()
            || (!self.material_radius_drag
                && self.preview_key != Some(background::PreviewKey::of(&self.cfg)))
            || self.apply_requested
            || self.pending_shortcut_edit.is_some()
            || self.repaint_pending
            || (self.material_dirty && !self.material_radius_drag)
        {
            return Some(std::time::Duration::ZERO);
        }
        [
            &self.sidebar_scroll,
            &self.appearance_scroll,
            &self.xdg_autostart_scroll,
            &self.env_scroll,
            &self.shortcut_scroll,
            &self.panel_plugin_scroll,
            &self.ql_scroll,
            &self.mime_scroll,
            &self.desktop_app_scroll,
            &self.dropdown_scroll,
        ]
        .into_iter()
        .filter_map(ListScrollState::next_frame_in)
        .min()
    }

    fn on_timer_ready(&mut self) -> bool {
        // Expensive preparation is submitted by poll_background, never by the timer.
        self.repaint_pending = false;
        for scroll in [
            &mut self.sidebar_scroll,
            &mut self.appearance_scroll,
            &mut self.xdg_autostart_scroll,
            &mut self.env_scroll,
            &mut self.shortcut_scroll,
            &mut self.panel_plugin_scroll,
            &mut self.ql_scroll,
            &mut self.mime_scroll,
            &mut self.desktop_app_scroll,
            &mut self.dropdown_scroll,
        ] {
            scroll.advance_animation();
        }
        true
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        _theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if self.close_after_apply
            && !self.apply_busy
            && !self.autostart_busy
            && self.autostart_pending.is_none()
            && self.backlight_pending.is_none()
        {
            return false;
        }
        let previous_page = (
            self.view,
            self.appearance_tab,
            self.search_query,
            self.cfg.theme,
        );
        let mut capture_consumed = false;
        if self.capturing_shortcut {
            if input.key_escape {
                self.capturing_shortcut = false;
                capture_consumed = true;
                self.status = InlineStr::from_str_truncate("Captura de atajo cancelada");
            } else if !input.captured_shortcut.is_empty() {
                self.sc_combo_input = input.captured_shortcut;
                self.capturing_shortcut = false;
                capture_consumed = true;
                let ignore_idx = match self.shortcut_editor {
                    ShortcutEditorMode::Edit(idx) => Some(idx),
                    ShortcutEditorMode::Add => None,
                    ShortcutEditorMode::List => {
                        if self.shortcut_selected < self.shortcuts.len() {
                            Some(self.shortcut_selected)
                        } else {
                            None
                        }
                    }
                };
                if let Some(conf) =
                    self.find_shortcut_conflict(self.sc_combo_input.as_str(), ignore_idx)
                {
                    self.status.clear();
                    let _ = write!(
                        self.status,
                        "Conflicto: '{}' ya usado por '{}'",
                        self.sc_combo_input.as_str(),
                        self.shortcuts[conf].comment.as_str()
                    );
                } else {
                    self.status = InlineStr::from_str_truncate("Tecla rápida capturada");
                }
            }
        } else {
            if input.key_escape {
                if self.search_focused || !self.search_query.is_empty() {
                    self.search_query = InlineStr::new();
                    self.search_focused = false;
                } else if self.open_dropdown != ActiveDropdown::None {
                    self.open_dropdown = ActiveDropdown::None;
                } else if self.view == ViewMode::Category(SettingsCategory::Shortcuts)
                    && self.shortcut_editor != ShortcutEditorMode::List
                {
                    self.shortcut_editor = ShortcutEditorMode::List;
                    self.capturing_shortcut = false;
                    self.status = InlineStr::from_str_truncate("Edición cancelada");
                } else if self.close_requested() {
                    return false;
                }
            }
            if input.key_tab && !self.search_focused {
                self.open_dropdown = ActiveDropdown::None;
                self.view = match self.view {
                    ViewMode::Hub => ViewMode::Category(SettingsCategory::Appearance),
                    ViewMode::Category(c) => ViewMode::Category(c.next()),
                };
            }
        }

        if self.view == ViewMode::Category(SettingsCategory::Appearance)
            && self.open_dropdown == ActiveDropdown::None
            && (input.key_left || input.key_right)
            && input.mod_alt
        {
            let order = APPEARANCE_ORDER;
            let current = order
                .iter()
                .position(|&page| page == self.appearance_tab)
                .unwrap_or(0);
            let next = if input.key_right {
                (current + 1) % order.len()
            } else {
                (current + order.len() - 1) % order.len()
            };
            self.appearance_tab = order[next];
            self.appearance_scroll.reset();
        }

        let scrollbar_release = input.pointer_just_released
            && [
                &self.sidebar_scroll,
                &self.appearance_scroll,
                &self.xdg_autostart_scroll,
                &self.env_scroll,
                &self.shortcut_scroll,
                &self.panel_plugin_scroll,
                &self.ql_scroll,
                &self.mime_scroll,
                &self.desktop_app_scroll,
                &self.dropdown_scroll,
            ]
            .into_iter()
            .any(ListScrollState::pointer_captured);
        let mut content_input = input.clone();
        if scrollbar_release {
            content_input.pointer_just_released = false;
        }
        let blocked_input = InputState::new();
        let bg_input = if self.open_dropdown == ActiveDropdown::None {
            &content_input
        } else {
            &blocked_input
        };

        self.refresh_wallpaper_colors_if_needed();
        let mut live_theme = self.cfg.theme;
        live_theme.border_radius = 6.0;
        live_theme.widget_gradient = None;
        live_theme.panel_gradient = None;
        if let Some(wp) = self.cached_wallpaper_colors {
            core_ui::gtk_theme::apply_mica_to_theme(&mut live_theme, wp.mica_tint);
        } else if live_theme.is_dark {
            let defaults = Theme::lxqt_dark();
            if live_theme.bg_window == defaults.bg_window {
                live_theme.bg_window = ColorRgba::rgb(32, 32, 34);
            }
            if live_theme.bg_panel == defaults.bg_panel {
                live_theme.bg_panel = ColorRgba::rgb(39, 39, 42);
            }
            if live_theme.bg_widget == defaults.bg_widget {
                live_theme.bg_widget = ColorRgba::rgb(48, 48, 51);
            }
            if live_theme.bg_hover == defaults.bg_hover {
                live_theme.bg_hover = ColorRgba::rgb(58, 58, 62);
            }
            if live_theme.bg_active == defaults.bg_active {
                live_theme.bg_active = ColorRgba::rgb(64, 61, 65);
            }
            if live_theme.border == defaults.border {
                live_theme.border = ColorRgba::rgb(63, 63, 67);
            }
            if live_theme.text_primary == defaults.text_primary {
                live_theme.text_primary = ColorRgba::rgb(246, 246, 248);
            }
            if live_theme.text_secondary == defaults.text_secondary {
                live_theme.text_secondary = ColorRgba::rgb(191, 191, 198);
            }
        }
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        // Match rx-fm: prepared window material on the chrome, opaque content below.
        // clear_window copies the cached material; it never decodes or blurs per frame.
        let mut chrome_bg = live_theme.bg_window;
        chrome_bg.a = if self.background_blur
            && self.cfg.window_material.kind == core_ui::MaterialKind::Glass
        {
            (u16::from(self.cfg.window_material.opacity.min(100)) * 255 / 100) as u8
        } else {
            255
        };
        canvas.clear_window(chrome_bg);
        live_theme.bg_window.a = 255;
        live_theme.bg_panel.a = 255;
        canvas.fill_rect(
            UiRect::new(0.0, 54.0, w, (h - 102.0).max(0.0)),
            live_theme.bg_window,
        );
        self.material_dirty = self.material_dirty
            || self.prepared_material.opacity != self.cfg.window_material.opacity
            || self.prepared_material.kind != self.cfg.window_material.kind
            || self.prepared_material.blur_radius != self.cfg.window_material.blur_radius
            || self.material_wallpaper != self.cfg.wallpaper_png
            || self.material_gradient != (self.cfg.wallpaper_top, self.cfg.wallpaper_bottom);

        // Unified Win11 Mica header: back button + title on left, centered pill search bar
        if self.view != ViewMode::Hub {
            let back_r = UiRect::new(14.0, 11.0, 32.0, 28.0);
            if ButtonWidget::new(back_r, "←")
                .show(canvas, text, input, &live_theme)
                .clicked
            {
                if self.view == ViewMode::Category(SettingsCategory::Appearance)
                    && self.appearance_tab != APPEARANCE_TABS.len()
                {
                    self.appearance_tab = APPEARANCE_TABS.len();
                } else {
                    self.view = ViewMode::Hub;
                }
                self.open_dropdown = ActiveDropdown::None;
            }
        }
        canvas.draw_text(
            text,
            "Configuración",
            UiRect::new(54.0, 15.0, 180.0, 24.0),
            live_theme.text_primary,
            13.5,
        );
        let search_w = 380.0_f32.min((w - 360.0).max(200.0));
        let search_rect = UiRect::new((w - search_w) * 0.5, 10.0, search_w, 32.0);
        if input.pointer_just_released
            && !search_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.search_focused = false;
        }
        if (TextInputWidget {
            rect: search_rect,
            placeholder: "Buscar una opción de configuración",
            password_mode: false,
            focused: self.search_focused,
        })
        .show(
            canvas,
            text,
            input,
            &live_theme,
            bump,
            &mut self.search_query,
        )
        .clicked
        {
            self.search_focused = true;
            self.open_dropdown = ActiveDropdown::None;
        }
        let search_blocked = InputState::new();
        let bg_input = if self.search_focused {
            &search_blocked
        } else {
            bg_input
        };
        if !self.search_query.is_empty() {
            self.draw_search_results(canvas, text, input, &live_theme);
        } else {
            match self.view {
                ViewMode::Hub => self.draw_hub(canvas, text, bg_input, &live_theme),
                ViewMode::Category(cat) => {
                    let sidebar_r = UiRect::new(14.0, 66.0, 210.0, h - 114.0);
                    let body_r = UiRect::new(240.0, 66.0, w - 254.0, h - 114.0);
                    if cat == SettingsCategory::Appearance {
                        self.draw_appearance_sidebar(
                            canvas,
                            text,
                            bg_input,
                            &live_theme,
                            sidebar_r,
                        );
                    } else {
                        self.draw_sidebar(canvas, text, bg_input, &live_theme, sidebar_r, cat);
                    }
                    let title_text = if cat == SettingsCategory::Appearance
                        && self.appearance_tab < APPEARANCE_TABS.len()
                    {
                        let mut title = InlineStr::<128>::new();
                        let _ = write!(
                            title,
                            "Personalización  ›  {}",
                            APPEARANCE_TABS[self.appearance_tab]
                        );
                        title
                    } else {
                        InlineStr::<128>::from_str_truncate(cat.label())
                    };
                    canvas.draw_text(
                        text,
                        title_text.as_str(),
                        UiRect::new(body_r.x + 14.0, body_r.y, body_r.w - 28.0, 36.0),
                        live_theme.text_primary,
                        24.0,
                    );
                    let inner = UiRect::new(
                        body_r.x + 14.0,
                        body_r.y + 48.0,
                        body_r.w - 28.0,
                        body_r.h - 48.0,
                    );
                    if self.discovery_busy {
                        canvas.draw_text(
                            text,
                            "Cargando opciones del sistema…",
                            inner,
                            live_theme.text_secondary,
                            live_theme.font_size,
                        );
                    } else {
                        match cat {
                            SettingsCategory::Appearance => {
                                self.draw_appearance_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Panel => {
                                self.draw_panel_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Input => {
                                self.draw_input_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Display => {
                                self.draw_display_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Brightness => {
                                self.draw_brightness_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Notify => {
                                self.draw_notify_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Shortcuts => {
                                let mut masked;
                                let shortcut_input = if self.capturing_shortcut || capture_consumed
                                {
                                    masked = bg_input.clone();
                                    masked.typed_text.clear();
                                    masked.key_backspace = false;
                                    masked.key_enter = false;
                                    masked.key_escape = false;
                                    masked.key_up = false;
                                    masked.key_down = false;
                                    masked.key_left = false;
                                    masked.key_right = false;
                                    masked.key_tab = false;
                                    masked.key_space = false;
                                    masked.key_delete = false;
                                    masked.key_f2 = false;
                                    masked.captured_shortcut.clear();
                                    &masked
                                } else {
                                    bg_input
                                };
                                self.draw_shortcuts_body(
                                    canvas,
                                    text,
                                    shortcut_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Power => {
                                self.draw_power_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Session => {
                                self.draw_session_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Associations => {
                                self.draw_associations_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                            SettingsCategory::Locale => {
                                self.draw_locale_body(
                                    canvas,
                                    text,
                                    bg_input,
                                    &live_theme,
                                    bump,
                                    inner,
                                );
                            }
                        }
                    }
                }
            }
        }
        // Bottom footer: status + Aplicar + Cerrar
        let footer_r = UiRect::new(16.0, h - 40.0, w - 32.0, 30.0);
        let status_r = UiRect::new(footer_r.x, footer_r.y + 4.0, footer_r.w - 230.0, 22.0);
        canvas.draw_text(
            text,
            self.status.as_str(),
            status_r,
            live_theme.text_secondary,
            live_theme.font_size - 1.0,
        );

        let close_r = UiRect::new(footer_r.x + footer_r.w - 96.0, footer_r.y, 96.0, 28.0);
        let apply_r = UiRect::new(close_r.x - 118.0, footer_r.y, 110.0, 28.0);
        let apply_res = (ButtonWidget {
            rect: apply_r,
            label: "Aplicar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.discovery_busy
                || self.apply_requested
                || self.apply_busy
                || self.close_after_apply,
        })
        .show(canvas, text, bg_input, &live_theme);
        if apply_res.clicked {
            let can_apply = if self.view == ViewMode::Category(SettingsCategory::Shortcuts)
                && self.shortcut_editor != ShortcutEditorMode::List
                && !self.sc_combo_input.is_empty()
                && !self.sc_cmd_input.is_empty()
            {
                self.commit_shortcut_draft()
            } else {
                true
            };
            if can_apply {
                self.apply_requested = true;
                self.status = InlineStr::from_str_truncate("Aplicando cambios…");
            }
        }
        let close_res =
            ButtonWidget::new(close_r, "Cerrar").show(canvas, text, bg_input, &live_theme);
        if close_res.clicked && self.close_requested() {
            return false;
        }

        // Render open dropdown popup last so it appears above all controls.
        self.draw_open_dropdown_overlay(canvas, text, input, &live_theme, bump);

        if apply_res.hovered {
            TooltipWidget::new(apply_r, "Guardar config.toml y recargar Wayland", (w, h)).draw(
                canvas,
                text,
                &live_theme,
            );
        } else if close_res.hovered {
            TooltipWidget::new(close_r, "Cerrar Centro de Configuración", (w, h)).draw(
                canvas,
                text,
                &live_theme,
            );
        }

        if scrollbar_release {
            for scroll in [
                &mut self.sidebar_scroll,
                &mut self.appearance_scroll,
                &mut self.xdg_autostart_scroll,
                &mut self.env_scroll,
                &mut self.shortcut_scroll,
                &mut self.panel_plugin_scroll,
                &mut self.ql_scroll,
                &mut self.mime_scroll,
                &mut self.desktop_app_scroll,
                &mut self.dropdown_scroll,
            ] {
                scroll.finish_pointer_release();
            }
        }
        if previous_page.0 != self.view
            && previous_page.0 == ViewMode::Category(SettingsCategory::Shortcuts)
        {
            self.shortcut_editor = ShortcutEditorMode::List;
            self.capturing_shortcut = false;
        }
        if previous_page.0 != self.view
            && (previous_page.0 == ViewMode::Category(SettingsCategory::Appearance)
                || self.view == ViewMode::Category(SettingsCategory::Appearance))
        {
            self.sidebar_scroll.reset();
            self.repaint_pending = true;
        }
        self.repaint_pending |= previous_page
            != (
                self.view,
                self.appearance_tab,
                self.search_query,
                self.cfg.theme,
            );
        true
    }
}

fn parse_tab_arg(raw: &str) -> ViewMode {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "appearance" | "apariencia" | "context-menu" | "context-extensions" => {
            ViewMode::Category(SettingsCategory::Appearance)
        }
        "panel" => ViewMode::Category(SettingsCategory::Panel),
        "input" | "mouse" | "keyboard" => ViewMode::Category(SettingsCategory::Input),
        "display" | "monitor" | "pantalla" => ViewMode::Category(SettingsCategory::Display),
        "brightness" | "brillo" | "backlight" => ViewMode::Category(SettingsCategory::Brightness),
        "notify" | "notifications" => ViewMode::Category(SettingsCategory::Notify),
        "shortcuts" | "shortcut-keys" | "atajos" | "teclas" | "teclas-rapidas" => {
            ViewMode::Category(SettingsCategory::Shortcuts)
        }
        "power" | "energia" => ViewMode::Category(SettingsCategory::Power),
        "session" | "autostart" | "autoarranque" => ViewMode::Category(SettingsCategory::Session),
        "associations" | "mime" | "file-associations" => {
            ViewMode::Category(SettingsCategory::Associations)
        }
        "locale" | "region" | "idioma" => ViewMode::Category(SettingsCategory::Locale),
        _ => ViewMode::Hub,
    }
}

fn audit_100_frames_zero_growth() {
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
    let mut text = TextEngine::new();
    let theme = Theme::lxqt_dark();
    let input = InputState::new();
    let mut app = SettingsApp::new(ArenaConfig::default(), ViewMode::Hub, false);

    app.view = ViewMode::Category(SettingsCategory::Appearance);
    for page in 0..=APPEARANCE_TABS.len() {
        app.appearance_tab = page;
        for _ in 0..3 {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
            assert_eq!(arena.allocated_bytes(), baseline, "appearance page {page}");
        }
    }
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    println!("rx-settings self-test ok");
}

pub fn run_main() {
    let mut apply_only = false;
    let mut keyboard_tab = false;
    let mut context_page_arg = None;
    let mut initial_view = ViewMode::Category(SettingsCategory::Appearance);
    let mut args = core_arena::applet_args();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--apply" => apply_only = true,
            "--tab" => {
                if let Some(val) = args.next() {
                    initial_view = parse_tab_arg(&val);
                    if val == "context-menu" || val == "context-extensions" {
                        context_page_arg = Some(val == "context-extensions");
                    }
                }
            }
            "--keyboard" => {
                keyboard_tab = true;
                initial_view = ViewMode::Category(SettingsCategory::Input);
            }
            "--brightness" => initial_view = ViewMode::Category(SettingsCategory::Brightness),
            "--locale" => initial_view = ViewMode::Category(SettingsCategory::Locale),
            _ => {}
        }
    }

    let cfg = ArenaConfig::load_or_default();
    if apply_only {
        let mut app = SettingsApp::new(cfg, initial_view, true);
        app.apply_config_live();
        println!("{}", app.status.as_str());
        return;
    }

    let win_cfg = XdgWindowConfig {
        title: "Preferencias — ArenaDE",
        app_id: "rx-settings",
        width: WIN_W,
        height: WIN_H,
        resizable: true,
    };
    let mut app = SettingsApp::new(cfg, initial_view, true);
    if initial_view == ViewMode::Category(SettingsCategory::Appearance) {
        app.appearance_tab = APPEARANCE_TABS.len();
    }
    if keyboard_tab {
        app.input_tab = 1;
    }
    if let Some(expanded) = context_page_arg {
        app.appearance_tab = 10;
        app.context_page.expanded = expanded;
        app.context_page.scroll = if expanded { 6 } else { 0 };
    }
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-settings: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_filter_includes_results_beyond_128_and_updates_after_edits() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Associations),
            false,
        );
        app.mime_rows.clear();
        for index in 0..512 {
            let mut mime = InlineStr::new();
            let _ = write!(mime, "application/example-{index}");
            app.mime_rows.push(MimeAssocItem {
                mime,
                label: mime,
                desktop_app: InlineStr::new(),
                added_apps: InlineStr::new(),
            });
        }
        assert!(app.poll_settings_workers());
        assert_eq!(app.mime_indices.len(), 512);
        app.mime_filter_input = InlineStr::from_str_truncate("example-511");
        assert!(app.poll_settings_workers());
        assert_eq!(app.mime_indices, [511]);
        assert!(!app.poll_settings_workers());
        app.mime_pending_delete = Some(511);
        assert!(app.poll_settings_workers());
        assert!(app.mime_indices.is_empty());
        app.mime_pending_add = Some(InlineStr::from_str_truncate("application/example-511"));
        assert!(app.poll_settings_workers());
        assert_eq!(app.mime_indices, [0]);
    }

    #[test]
    fn shortcut_idle_has_no_timer_or_background_redraw_and_close_is_nonblocking() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        app.repaint_pending = false;
        app.material_dirty = false;
        assert!(app.next_timer_timeout().is_none());
        assert!(!app.poll_background());
        app.apply_busy = true;
        assert!(!app.close_requested());
        assert!(app.close_after_apply);
        assert!(app.next_timer_timeout().is_none());
        app.apply_busy = false;
        assert!(app.close_requested());
    }

    #[test]
    fn shortcut_add_and_restore_are_prepared_outside_frame() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        let before = app.shortcuts.len();
        app.pending_shortcut_edit = Some(ShortcutEdit::add(ShortcutItem::default()));
        assert_eq!(app.shortcuts.len(), before);
        assert!(app.poll_background());
        assert_eq!(app.shortcuts.len(), before + 1);
        assert_eq!(app.shortcut_selected, before);
        app.pending_shortcut_edit = Some(ShortcutEdit::restore());
        assert!(app.poll_background());
        assert_eq!(app.shortcuts, default_shortcuts());
        assert!(!app.poll_background());
    }

    #[test]
    fn large_shortcut_list_keeps_frame_arena_stable_after_warmup() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        let item = ShortcutItem {
            combo: InlineStr::from_str_truncate("Super+F9"),
            command: InlineStr::from_str_truncate("custom-action"),
            ..ShortcutItem::default()
        };
        app.shortcuts.resize(20_000, item);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(760, 460).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        let area = UiRect::new(0.0, 0.0, 760.0, 460.0);
        for _ in 0..6 {
            arena.scope(|bump| {
                app.draw_shortcuts_body(&mut canvas, &mut text, &input, &theme, bump, area)
            });
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                app.draw_shortcuts_body(&mut canvas, &mut text, &input, &theme, bump, area)
            });
            assert_eq!(arena.allocated_bytes(), baseline);
        }
    }

    #[test]
    fn context_menu_is_a_native_appearance_page_and_responds_to_input() {
        assert_eq!(
            parse_tab_arg("context-menu"),
            ViewMode::Category(SettingsCategory::Appearance)
        );
        assert_eq!(
            parse_tab_arg("context-extensions"),
            ViewMode::Category(SettingsCategory::Appearance)
        );
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        app.appearance_tab = 10;
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let area = UiRect::new(0.0, 0.0, 700.0, 420.0);
        let mut input = InputState::new();
        input.pointer_pos = (660.0, 330.0);
        input.pointer_just_released = true;
        arena.scope(|bump| {
            app.draw_context_menu_page(&mut canvas, &mut text, &input, &theme, bump, area)
        });
        assert!(!app.context_menu.flags[3]);
        arena.scope(|bump| app.frame(&mut canvas, &mut text, &InputState::new(), &theme, bump));
        assert!(app.repaint_pending);
        app.on_timer_ready();
        input.pointer_just_released = false;
        input.scroll_delta_y = 1.0;
        arena.scope(|bump| {
            app.draw_context_menu_page(&mut canvas, &mut text, &input, &theme, bump, area)
        });
        assert_eq!(app.context_page.scroll, 1);
        assert_eq!(app.appearance_tab, 10);
    }

    #[test]
    fn hub_to_category_via_tab_and_preset_update() {
        let mut app = SettingsApp::new(ArenaConfig::default(), ViewMode::Hub, false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut tab_input = InputState::new();
        tab_input.key_tab = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &tab_input, &theme, bump)));
        assert_eq!(app.view, ViewMode::Category(SettingsCategory::Appearance));

        let breeze = PRESETS.iter().find(|p| p.preset_id == "breeze").unwrap();
        apply_preset_to_config(&mut app.cfg, breeze);
        app.sync_inputs_from_cfg();
        assert_eq!(app.cfg.theme.accent, ColorRgba::rgb(0x3D, 0xAE, 0xE9));
    }

    #[test]
    fn panel_plugin_toggle_adds_and_removes() {
        let mut plugins = InlineStr::<192>::from_str_truncate("mainmenu,taskbar,clock");
        toggle_plugin(&mut plugins, "taskbar", false);
        assert_eq!(plugins.as_str(), "mainmenu,clock");
        toggle_plugin(&mut plugins, "backlight", true);
        assert_eq!(plugins.as_str(), "mainmenu,clock,backlight");
    }

    #[test]
    fn panel_plugin_reorder_moves_up_and_down() {
        let mut plugins = InlineStr::<192>::from_str_truncate("mainmenu,taskbar,clock");
        let idx = move_plugin(&mut plugins, 1, -1);
        assert_eq!(idx, 0);
        assert_eq!(plugins.as_str(), "taskbar,mainmenu,clock");
        let idx2 = move_plugin(&mut plugins, 0, 1);
        assert_eq!(idx2, 1);
        assert_eq!(plugins.as_str(), "mainmenu,taskbar,clock");
    }

    #[test]
    fn shortcut_capture_populates_combo() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        app.shortcut_editor = ShortcutEditorMode::Add;
        app.focus_field = 0;
        app.capturing_shortcut = true;
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.captured_shortcut = InlineStr::from_str_truncate("Super+E");
        input.typed_text = InlineStr::from_str_truncate("e");
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.capturing_shortcut);
        assert_eq!(app.sc_combo_input.as_str(), "Super+E");
    }

    #[test]
    fn shortcuts_category_uses_spanish_shortcut_keys_and_matches_search() {
        let cat = SettingsCategory::Shortcuts;
        assert_eq!(cat.label(), "Teclas de acceso rápido");
        assert_eq!(parse_tab_arg("shortcut-keys"), ViewMode::Category(cat));
        assert_eq!(parse_tab_arg("teclas-rapidas"), ViewMode::Category(cat));
        for query in [
            "shortcut",
            "shortcut keys",
            "teclas",
            "acceso rapido",
            "atajos",
        ] {
            assert!(
                settings_search_matches(cat.label(), query)
                    || settings_search_matches(cat.subtitle(), query)
                    || settings_search_matches(cat.search_keywords(), query),
                "expected search query {query:?} to match Shortcuts"
            );
        }
    }

    #[test]
    fn shortcut_editor_add_edit_toggle_and_conflict() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        app.shortcuts = default_shortcuts();
        let original_first = app.shortcuts[0];
        let initial_len = app.shortcuts.len();

        // Add mode must not overwrite the selected row and must queue an add.
        app.shortcut_selected = 0;
        app.shortcut_editor = ShortcutEditorMode::Add;
        app.sc_combo_input = InlineStr::from_str_truncate("Super+F8");
        app.sc_comment_input = InlineStr::from_str_truncate("Mi acción");
        app.sc_cmd_input = InlineStr::from_str_truncate("rx-terminal");
        app.sc_is_dbus = false;
        app.sc_enabled = true;
        assert!(app.commit_shortcut_draft());
        assert_eq!(app.shortcut_editor, ShortcutEditorMode::List);
        assert!(app.poll_background());
        assert_eq!(app.shortcuts.len(), initial_len + 1);
        assert_eq!(app.shortcuts[0], original_first);

        // Edit mode updates in-place and blocks conflicts with other rows.
        app.shortcut_editor = ShortcutEditorMode::Edit(initial_len);
        app.sc_combo_input = original_first.combo;
        assert!(!app.commit_shortcut_draft());
        assert_eq!(app.shortcut_editor, ShortcutEditorMode::Edit(initial_len));

        app.sc_combo_input = InlineStr::from_str_truncate("Super+F9");
        app.sc_enabled = false;
        assert!(app.commit_shortcut_draft());
        assert_eq!(app.shortcut_editor, ShortcutEditorMode::List);
        assert_eq!(app.shortcuts[initial_len].combo.as_str(), "Super+F9");
        assert!(!app.shortcuts[initial_len].enabled);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }

    #[test]
    fn lxqt_config_1to1_module_mapping_and_cli_tabs() {
        assert_eq!(SettingsCategory::ALL.len(), 11);
        assert_eq!(
            parse_tab_arg("monitor"),
            ViewMode::Category(SettingsCategory::Display)
        );
        assert_eq!(
            parse_tab_arg("brightness"),
            ViewMode::Category(SettingsCategory::Brightness)
        );
        assert_eq!(
            parse_tab_arg("file-associations"),
            ViewMode::Category(SettingsCategory::Associations)
        );
        assert_eq!(
            parse_tab_arg("locale"),
            ViewMode::Category(SettingsCategory::Locale)
        );
    }

    #[test]
    fn appearance_tabs_render_and_font_config_roundtrips() {
        let cfg = ArenaConfig {
            font_family: InlineStr::from_str_truncate("Noto Sans"),
            font_antialias: false,
            font_hinting: InlineStr::from_str_truncate("full"),
            font_dpi: 120,
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.font_family.as_str(), "Noto Sans");
        assert!(!parsed.font_antialias);
        assert_eq!(parsed.font_hinting.as_str(), "full");
        assert_eq!(parsed.font_dpi, 120);

        let mut app = SettingsApp::new(
            parsed,
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..APPEARANCE_TABS.len() {
            app.appearance_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn search_selection_schedules_the_destination_frame() {
        let mut app = SettingsApp::new(ArenaConfig::default(), ViewMode::Hub, false);
        app.search_query = InlineStr::from_str_truncate("fuente");
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let mut input = InputState::new();
        input.pointer_pos = (560.0, 132.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(
            &mut canvas,
            &mut text,
            &input,
            &Theme::lxqt_dark(),
            bump
        )));
        assert_eq!(app.view, ViewMode::Category(SettingsCategory::Appearance));
        assert_eq!(app.appearance_tab, 3);
        assert!(app.search_query.is_empty());
        assert_eq!(app.next_timer_timeout(), Some(std::time::Duration::ZERO));
        assert!(app.on_timer_ready());
        assert_eq!(app.next_timer_timeout(), None);
    }

    #[test]
    fn settings_search_handles_unicode_case_and_missing_results() {
        assert!(settings_search_matches("Configuración", "CONFIGURACIÓN"));
        assert!(settings_search_matches("Paleta de colores", "colores"));
        assert!(!settings_search_matches("Fuente", "panel"));
    }

    #[test]
    fn appearance_overview_opens_color_settings_and_renders_preview() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        app.appearance_tab = APPEARANCE_TABS.len();
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        if let Ok(path) = std::env::var("ARENADE_SETTINGS_PREVIEW") {
            canvas.pixmap().save_png(path).unwrap();
        }
        input.pointer_pos = (300.0, 270.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.appearance_tab, 0);
        assert!(app.wants_background_blur());
        assert!(!app.background_blur);
        app.set_background_blur_available(true);
        assert!(app.background_blur);
    }

    #[test]
    fn appearance_navigation_and_theme_selection() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.mod_alt = true;
        input.key_right = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.appearance_tab, 2);
        input = InputState::new();
        input.pointer_pos = (70.0, 255.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.appearance_tab, 6);
        input.pointer_pos = (430.0, 338.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.cfg.theme_preset.as_str(), "light");
    }

    #[test]
    fn compact_sidebar_scrolls_and_captures_release_outside_navigation() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(760, 480).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (204.0, 170.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(app.sidebar_scroll.pointer_captured());
        input.pointer_just_pressed = false;
        input.pointer_pos.1 = 350.0;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(app.sidebar_scroll.offset() > 100.0);
        input.pointer_pressed = false;
        input.pointer_just_released = true;
        input.pointer_pos = (700.0, 454.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.sidebar_scroll.pointer_captured());
        assert_eq!(app.appearance_tab, 0);
        assert_eq!(app.next_timer_timeout(), None);
    }

    #[test]
    fn scrollbar_release_over_close_does_not_close_the_window() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        app.appearance_tab = 2;
        app.icon_themes = vec![InlineStr::from_str_truncate("Example"); 40];
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (1000.0, 181.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(app.appearance_scroll.pointer_captured());
        input = InputState::new();
        input.pointer_pos = (980.0, 614.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.appearance_scroll.pointer_captured());
    }

    #[test]
    fn input_tabs_and_config_roundtrip() {
        let cfg = ArenaConfig {
            mouse_accel_profile: InlineStr::from_str_truncate("flat"),
            mouse_double_click_ms: 300,
            mouse_scroll_lines: 6,
            touchpad_device: InlineStr::from_str_truncate("ELAN1200:00 Touchpad"),
            touchpad_scroll_method: InlineStr::from_str_truncate("edge"),
            touchpad_horiz_scroll: false,
            touchpad_middle_emulation: true,
            kb_layout: InlineStr::from_str_truncate("us,es"),
            kb_toggle_option: InlineStr::from_str_truncate("grp:alt_shift_toggle"),
            kb_numlock: true,
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.mouse_accel_profile.as_str(), "flat");
        assert_eq!(parsed.mouse_double_click_ms, 300);
        assert_eq!(parsed.mouse_scroll_lines, 6);
        assert_eq!(parsed.touchpad_device.as_str(), "ELAN1200:00 Touchpad");
        assert_eq!(parsed.touchpad_scroll_method.as_str(), "edge");
        assert!(!parsed.touchpad_horiz_scroll);
        assert!(parsed.touchpad_middle_emulation);
        assert_eq!(parsed.kb_layout.as_str(), "us,es");
        assert_eq!(parsed.kb_toggle_option.as_str(), "grp:alt_shift_toggle");
        assert!(parsed.kb_numlock);

        let mut app = SettingsApp::new(parsed, ViewMode::Category(SettingsCategory::Input), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..INPUT_TABS.len() {
            app.input_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn notify_tabs_and_config_roundtrip() {
        let cfg = ArenaConfig {
            notify_position: InlineStr::from_str_truncate("bottom-center"),
            notify_width: 420,
            notify_spacing: 14,
            notify_screen: InlineStr::from_str_truncate("HDMI-A-1"),
            notify_icon_size: 48,
            notify_show_actions: false,
            notify_allow_markup: false,
            notify_critical_persist: false,
            notify_blacklist: InlineStr::from_str_truncate("Spotify,Discord"),
            notify_unattended_max: 24,
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.notify_position.as_str(), "bottom-center");
        assert_eq!(parsed.notify_width, 420);
        assert_eq!(parsed.notify_spacing, 14);
        assert_eq!(parsed.notify_screen.as_str(), "HDMI-A-1");
        assert_eq!(parsed.notify_icon_size, 48);
        assert!(!parsed.notify_show_actions);
        assert!(!parsed.notify_allow_markup);
        assert!(!parsed.notify_critical_persist);
        assert_eq!(parsed.notify_blacklist.as_str(), "Spotify,Discord");
        assert_eq!(parsed.notify_unattended_max, 24);

        let mut app = SettingsApp::new(parsed, ViewMode::Category(SettingsCategory::Notify), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..NOTIFY_TABS.len() {
            app.notify_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn shortcuts_conflict_dbus_unlimited_and_defaults_work() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Shortcuts),
            false,
        );
        app.shortcuts = default_shortcuts();
        assert!(!app.shortcuts.is_empty());
        for key in ["XF86AudioRaiseVolume", "XF86MonBrightnessDown"] {
            assert!(app.shortcuts.iter().any(|item| item.combo.as_str() == key));
        }
        app.capturing_shortcut = true;
        assert!(app.capturing_global_shortcut());
        assert!(app.on_focus_change(false));
        assert!(!app.capturing_global_shortcut());
        assert!(app.find_shortcut_conflict("control+alt+t", None).is_some());
        assert!(app
            .find_shortcut_conflict("Control+Alt+T", Some(0))
            .is_none());

        // Supports > 32 shortcuts cleanly
        for i in 0..40 {
            app.shortcuts.push(ShortcutItem {
                combo: InlineStr::from_str_truncate(&format!("Super+F{i}")),
                comment: InlineStr::from_str_truncate("Extra"),
                command: InlineStr::from_str_truncate("true"),
                is_dbus_path: false,
                enabled: true,
            });
        }
        assert!(app.shortcuts.len() > 32);
    }

    #[test]
    fn power_tabs_and_config_roundtrip() {
        let cfg = ArenaConfig {
            power_low_level: 25,
            power_critical_level: 8,
            power_critical_action: InlineStr::from_str_truncate("hibernate"),
            power_notify_low: false,
            power_lid_ac_action: InlineStr::from_str_truncate("lock"),
            power_lid_bat_action: InlineStr::from_str_truncate("suspend"),
            power_lid_ignore_external: false,
            power_idle_ac_dim_mins: 5,
            power_idle_ac_off_mins: 15,
            power_idle_ac_lock_mins: 20,
            power_idle_ac_suspend_mins: 45,
            power_idle_bat_dim_mins: 2,
            power_idle_bat_off_mins: 4,
            power_idle_bat_lock_mins: 6,
            power_button_action: InlineStr::from_str_truncate("poweroff"),
            power_suspend_key_action: InlineStr::from_str_truncate("hibernate"),
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.power_low_level, 25);
        assert_eq!(parsed.power_critical_level, 8);
        assert_eq!(parsed.power_critical_action.as_str(), "hibernate");
        assert!(!parsed.power_notify_low);
        assert_eq!(parsed.power_lid_ac_action.as_str(), "lock");
        assert!(!parsed.power_lid_ignore_external);
        assert_eq!(parsed.power_idle_ac_suspend_mins, 45);
        assert_eq!(parsed.power_button_action.as_str(), "poweroff");
        assert_eq!(parsed.power_suspend_key_action.as_str(), "hibernate");

        let mut app = SettingsApp::new(parsed, ViewMode::Category(SettingsCategory::Power), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..POWER_TABS.len() {
            app.power_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn session_tabs_and_config_roundtrip() {
        let cfg = ArenaConfig {
            window_manager: InlineStr::from_str_truncate("labwc"),
            screen_locker: InlineStr::from_str_truncate("swaylock"),
            file_manager_cmd: InlineStr::from_str_truncate("pcmanfm-qt"),
            image_viewer_cmd: InlineStr::from_str_truncate("imv"),
            session_modules: InlineStr::from_str_truncate("rx-bg,rx-panel,rx-notify"),
            session_env: InlineStr::from_str_truncate("MOZ_ENABLE_WAYLAND=1;XCURSOR_SIZE=32"),
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.window_manager.as_str(), "labwc");
        assert_eq!(parsed.screen_locker.as_str(), "swaylock");
        assert_eq!(parsed.file_manager_cmd.as_str(), "pcmanfm-qt");
        assert_eq!(parsed.image_viewer_cmd.as_str(), "imv");
        assert_eq!(parsed.session_modules.as_str(), "rx-bg,rx-panel,rx-notify");
        assert_eq!(
            parsed.session_env.as_str(),
            "MOZ_ENABLE_WAYLAND=1;XCURSOR_SIZE=32"
        );

        let mut app =
            SettingsApp::new(parsed, ViewMode::Category(SettingsCategory::Session), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..SESSION_TABS.len() {
            app.session_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn locale_download_click_is_queued_once_and_does_not_block_navigation() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Locale),
            false,
        );
        let mut canvas = SurfaceCanvas::new(800, 500).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (30.0, 320.0);
        input.pointer_just_released = true;
        arena.scope(|b| {
            app.draw_locale_body(
                &mut canvas,
                &mut text,
                &input,
                &theme,
                b,
                UiRect::new(0.0, 0.0, 800.0, 500.0),
            )
        });
        assert!(app.locale_install_pending);
        assert!(!app.locale_install_busy);
        app.poll_settings_workers(); // Test mode never invokes the package manager.
        assert!(!app.locale_install_pending);
        app.view = ViewMode::Category(SettingsCategory::Input);
        assert_eq!(app.view, ViewMode::Category(SettingsCategory::Input));
    }

    #[test]
    fn keyboard_options_distinguish_spain_from_latin_america() {
        let arena = Bump::new();
        let items = [
            InlineStr::from_str_truncate("es"),
            InlineStr::from_str_truncate("latam"),
        ];
        let labels = keyboard_options_to_arena(&arena, &items);
        assert_eq!(labels[0], "Español (España)");
        assert_eq!(labels[1], "Español (Latinoamérica)");
    }

    #[test]
    fn associations_and_locale_1to1_roundtrip() {
        let cfg = ArenaConfig {
            locale_lang: InlineStr::from_str_truncate("es_ES.UTF-8"),
            locale_time: InlineStr::from_str_truncate("es_AR.UTF-8"),
            locale_numeric: InlineStr::from_str_truncate("en_US.UTF-8"),
            locale_monetary: InlineStr::from_str_truncate("es_ES.UTF-8"),
            locale_measurement: InlineStr::from_str_truncate("es_ES.UTF-8"),
            locale_collate: InlineStr::from_str_truncate("C.UTF-8"),
            ..ArenaConfig::default()
        };
        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.locale_numeric.as_str(), "en_US.UTF-8");
        assert_eq!(parsed.locale_monetary.as_str(), "es_ES.UTF-8");
        assert_eq!(parsed.locale_measurement.as_str(), "es_ES.UTF-8");
        assert_eq!(parsed.locale_collate.as_str(), "C.UTF-8");

        let mut app = SettingsApp::new(
            parsed,
            ViewMode::Category(SettingsCategory::Associations),
            false,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..ASSOC_TABS.len() {
            app.assoc_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
        app.view = ViewMode::Category(SettingsCategory::Locale);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }

    #[test]
    fn panel_tabs_and_quicklaunch_render_cleanly() {
        let cfg = ArenaConfig {
            panel_output: InlineStr::from_str_truncate("eDP-1"),
            panel_hidable: true,
            panel_taskbar_current_desktop: true,
            panel_clock_show_date: true,
            panel_menu_icon: InlineStr::from_str_truncate("arenade"),
            panel_menu_show_text: false,
            ..ArenaConfig::default()
        };
        let mut app = SettingsApp::new(cfg, ViewMode::Category(SettingsCategory::Panel), false);
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..PANEL_TABS.len() {
            app.panel_tab = tab;
            assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        }
    }

    #[test]
    fn menu_logo_page_picker_and_config_roundtrip() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut input = InputState::new();
        input.pointer_pos = (70.0, 536.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.appearance_tab, 7);
        assert_eq!(&APPEARANCE_ORDER[6..], &[9, 10, 4, 8, 7, 11]);
        assert_eq!(APPEARANCE_TABS[7], "Adicionales");
        input.pointer_pos = (300.0, 450.0);
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert!(!app.cfg.startup_sound_enabled);
        let saved = ArenaConfig::parse_toml(&app.cfg.to_toml_string());
        assert!(!saved.startup_sound_enabled);
        let path =
            std::env::temp_dir().join(format!("arenade-menu-logo-{}.svg", std::process::id()));
        std::fs::write(
            &path,
            r##"<svg width="16" height="16"><rect width="16" height="16" fill="#00aaff"/></svg>"##,
        )
        .unwrap();
        let chosen = path.to_str().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        app.menu_icon_picker_rx = Some(rx);
        tx.send(chosen.to_string()).unwrap();
        app.poll_menu_icon_picker();
        assert_eq!(app.panel_menu_icon_input.as_str(), chosen);
        app.cfg.panel_menu_icon = app.panel_menu_icon_input;
        let parsed = ArenaConfig::parse_toml(&app.cfg.to_toml_string());
        assert_eq!(parsed.panel_menu_icon.as_str(), chosen);
        let (tx, rx) = std::sync::mpsc::channel();
        app.menu_icon_picker_rx = Some(rx);
        drop(tx);
        app.poll_menu_icon_picker();
        assert!(app.menu_icon_picker_rx.is_none());
        assert_eq!(app.panel_menu_icon_input.as_str(), chosen);
        assert!(!valid_menu_icon_spec("/no-such-logo.png"));
        assert!(!valid_menu_icon_spec("relative/logo.svg"));
        assert!(!valid_menu_icon_spec(&"a".repeat(128)));
        assert!(valid_menu_icon_spec("start-here"));
        input = InputState::new();
        input.pointer_pos = (300.0, 390.0);
        input.pointer_just_released = true;
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
        assert_eq!(app.panel_menu_icon_input.as_str(), "start-here");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn wallpaper_picker_channel_updates_input_and_config() {
        let mut app = SettingsApp::new(
            ArenaConfig::default(),
            ViewMode::Category(SettingsCategory::Appearance),
            false,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        app.wallpaper_picker_rx = Some(rx);
        tx.send("/home/demo/Imágenes/mountain.jpg".to_string())
            .unwrap();
        app.poll_wallpaper_picker();
        assert_eq!(
            app.wallpaper_input.as_str(),
            "/home/demo/Imágenes/mountain.jpg"
        );
        assert_eq!(
            app.cfg.wallpaper_png.as_str(),
            "/home/demo/Imágenes/mountain.jpg"
        );
        assert!(app.wallpaper_picker_rx.is_none());
    }
}
