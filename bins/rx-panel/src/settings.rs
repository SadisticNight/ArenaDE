#![forbid(unsafe_code)]

use std::sync::mpsc;

use core_arena::{Bump, FixedSlotArena, InlineStr};
use core_ui::config::TaskbarGrouping;
use core_ui::wayland::WakeHandle;
use core_ui::{
    run_xdg_app, ArenaConfig, ButtonVariant, ButtonWidget, CheckboxWidget, DropdownWidget,
    InputState, SurfaceCanvas, TabBarWidget, TextEngine, Theme, UiRect, XdgAppHandler,
    XdgWindowConfig,
};

use super::{parse_sni_target, uncached_blocking_proxy, PanelPlugin, PANEL_POSITIONS};

const GROUPING: [(&str, TaskbarGrouping); 3] = [
    ("Siempre, ocultar etiquetas", TaskbarGrouping::Always),
    ("Cuando se llene la barra", TaskbarGrouping::WhenFull),
    ("Nunca", TaskbarGrouping::Never),
];

const SYSTEM_ICONS: [(&str, &str, PanelPlugin); 7] = [
    (
        "Reloj y campana de notificaciones",
        "clock",
        PanelPlugin::Clock,
    ),
    (
        "Distribución del teclado",
        "kbindicator",
        PanelPlugin::KbIndicator,
    ),
    ("Brillo de pantalla", "backlight", PanelPlugin::Backlight),
    ("Medidor de CPU", "cpuload", PanelPlugin::CpuLoad),
    ("Sensores", "sensors", PanelPlugin::Sensors),
    ("Estado del sistema", "sysstat", PanelPlugin::SysStat),
    ("Unidades extraíbles", "mount", PanelPlugin::Mount),
];

pub(super) fn tray_icon_hidden(list: &str, id: &str) -> bool {
    !id.is_empty() && list.split(',').any(|entry| entry == id)
}

pub(super) fn toggle_list<const N: usize>(
    list: &mut InlineStr<N>,
    matches: impl Fn(&str) -> bool,
    value: &str,
    add: bool,
) -> bool {
    let mut updated = InlineStr::new();
    let entries = list
        .as_str()
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty() && !matches(entry))
        .chain(add.then_some(value));
    for entry in entries {
        let separator_size = usize::from(!updated.is_empty());
        if updated.as_str().len() + separator_size + entry.len() > N {
            return false;
        }
        if separator_size != 0 {
            updated.push_str_truncate(",");
        }
        updated.push_str_truncate(entry);
    }
    *list = updated;
    true
}

#[derive(Clone, Copy)]
struct TrayIcon {
    id: InlineStr<32>,
    label: InlineStr<64>,
}

type TrayIcons = FixedSlotArena<TrayIcon, 32>;
type TrayResult = zbus::Result<TrayIcons>;

fn list_tray_icons() -> TrayResult {
    let conn = zbus::blocking::Connection::session()?;
    let watcher = uncached_blocking_proxy(
        &conn,
        "org.kde.StatusNotifierWatcher",
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
    )?;
    let registered: Vec<String> = watcher.get_property("RegisteredStatusNotifierItems")?;
    let mut icons = TrayIcons::new();
    for target in registered {
        let (bus, path) = parse_sni_target(&target);
        let Ok(item) = uncached_blocking_proxy(&conn, bus, path, "org.kde.StatusNotifierItem")
        else {
            continue;
        };
        let id: String = item.get_property("Id").unwrap_or_default();
        if id.is_empty()
            || id.len() > 32
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            || icons.iter().any(|(_, icon)| icon.id.as_str() == id)
        {
            continue;
        }
        let title: String = item.get_property("Title").unwrap_or_default();
        if icons
            .insert(TrayIcon {
                id: InlineStr::from_str_truncate(&id),
                label: InlineStr::from_str_truncate(if title.is_empty() { &id } else { &title }),
            })
            .is_none()
        {
            break;
        }
    }
    Ok(icons)
}

struct Settings {
    cfg: ArenaConfig,
    tray_icons: TrayIcons,
    tray_result: Option<mpsc::Receiver<TrayResult>>,
    tray_status: &'static str,
    tray_page: usize,
    tab: usize,
    dropdown: Option<usize>,
    notice: &'static str,
    plugins_edited: bool,
    tray_edited: bool,
}

impl Settings {
    fn save(&mut self) {
        let mut live = ArenaConfig::load_or_default();
        live.panel_locked = self.cfg.panel_locked;
        live.panel_position = self.cfg.panel_position;
        live.panel_hidable = self.cfg.panel_hidable;
        live.panel_small_buttons = self.cfg.panel_small_buttons;
        live.panel_peek = self.cfg.panel_peek;
        live.panel_badges = self.cfg.panel_badges;
        live.panel_taskbar_grouping = self.cfg.panel_taskbar_grouping;
        if self.plugins_edited {
            live.panel_plugins = self.cfg.panel_plugins;
        }
        if self.tray_edited {
            live.panel_hidden_tray_icons = self.cfg.panel_hidden_tray_icons;
        }
        self.notice = match live.save() {
            Ok(_) => {
                self.cfg = live;
                self.plugins_edited = false;
                self.tray_edited = false;
                "Configuración guardada"
            }
            Err(_) => "No se pudo guardar la configuración",
        };
    }
}

impl XdgAppHandler for Settings {
    fn set_waker(&mut self, waker: WakeHandle) {
        let (tx, rx) = mpsc::channel();
        self.tray_result = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(list_tray_icons());
            waker.wake();
        });
    }

    fn poll_background(&mut self) -> bool {
        let Some(result) = self.tray_result.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.tray_result = None;
        match result {
            Ok(icons) => {
                self.tray_icons = icons;
                self.tray_status = "No hay aplicaciones registradas en la bandeja.";
            }
            Err(_) => self.tray_status = "No se pudo consultar la bandeja.",
        }
        true
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        _: &Bump,
    ) -> bool {
        if input.key_escape && self.dropdown.take().is_none() {
            return false;
        }
        canvas.clear_window(theme.bg_window);
        let width = canvas.width() as f32;
        let footer = canvas.height() as f32 - 48.0;
        let mut tabs = TabBarWidget::new(
            UiRect::new(16.0, 12.0, width - 32.0, 32.0),
            &["General", "Área de notificación", "Varias pantallas"],
        );
        tabs.focused = self.dropdown.is_none();
        if tabs.show(canvas, text, input, theme, &mut self.tab).changed {
            self.dropdown = None;
        }

        match self.tab {
            0 => {
                let mut controls_input = input.clone();
                if self.dropdown.is_some() {
                    controls_input.pointer_just_released = false;
                }
                for (row, (label, value)) in [
                    ("Bloquear la barra de tareas", &mut self.cfg.panel_locked),
                    (
                        "Ocultar automáticamente la barra",
                        &mut self.cfg.panel_hidable,
                    ),
                    ("Usar botones pequeños", &mut self.cfg.panel_small_buttons),
                    (
                        "Previsualizar al pasar por Mostrar escritorio",
                        &mut self.cfg.panel_peek,
                    ),
                    (
                        "Mostrar distintivos de notificaciones",
                        &mut self.cfg.panel_badges,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    CheckboxWidget::new(
                        UiRect::new(20.0, 62.0 + 35.0 * row as f32, width - 40.0, 30.0),
                        label,
                    )
                    .show(canvas, text, &controls_input, theme, value);
                }

                let mut tablet = CheckboxWidget::new(
                    UiRect::new(20.0, 237.0, width - 40.0, 30.0),
                    "Ocultar en modo tableta (no disponible)",
                );
                tablet.disabled = true;
                tablet.show(canvas, text, input, theme, &mut false);

                let edge_labels = PANEL_POSITIONS.map(|(_, label)| label);
                let group_labels = GROUPING.map(|(label, _)| label);
                let mut edge = PANEL_POSITIONS
                    .iter()
                    .position(|(value, _)| *value == self.cfg.panel_position.as_str())
                    .unwrap_or(0);
                let mut grouping = GROUPING
                    .iter()
                    .position(|(_, value)| *value == self.cfg.panel_taskbar_grouping)
                    .unwrap_or(0);
                for (i, (label, options, selected, disabled)) in [
                    (
                        "Ubicación de la barra en pantalla",
                        edge_labels.as_slice(),
                        &mut edge,
                        self.cfg.panel_locked,
                    ),
                    (
                        "Combinar los botones de la barra de tareas",
                        group_labels.as_slice(),
                        &mut grouping,
                        false,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let y = 280.0 + i as f32 * 70.0;
                    canvas.draw_text(
                        text,
                        label,
                        UiRect::new(20.0, y, width - 40.0, 24.0),
                        theme.text_primary,
                        theme.font_size,
                    );
                    let mut dropdown = DropdownWidget::new(
                        UiRect::new(20.0, y + 25.0, width - 40.0, 30.0),
                        options,
                    );
                    dropdown.disabled = disabled;
                    let was_open = self.dropdown == Some(i);
                    let mut open = was_open;
                    let header_input = if self.dropdown.is_none() || was_open {
                        input
                    } else {
                        &controls_input
                    };
                    dropdown.show(canvas, text, header_input, theme, *selected, &mut open);
                    if open && !was_open {
                        self.dropdown = Some(i);
                    } else if !open && was_open {
                        self.dropdown = None;
                    }
                }
                if let Some(i) = self.dropdown {
                    let (options, selected) = if i == 0 {
                        (edge_labels.as_slice(), &mut edge)
                    } else {
                        (group_labels.as_slice(), &mut grouping)
                    };
                    let dropdown = DropdownWidget::new(
                        UiRect::new(20.0, 305.0 + i as f32 * 70.0, width - 40.0, 30.0),
                        options,
                    );
                    let mut open = true;
                    dropdown.show_popup(canvas, text, input, theme, selected, &mut open);
                    if !open {
                        self.dropdown = None;
                    }
                }
                self.cfg.panel_position = InlineStr::from_str_truncate(PANEL_POSITIONS[edge].0);
                self.cfg.panel_taskbar_grouping = GROUPING[grouping].1;
            }
            1 => {
                canvas.draw_text(
                    text,
                    "Iconos del sistema",
                    UiRect::new(20.0, 58.0, width - 40.0, 28.0),
                    theme.text_primary,
                    theme.font_size,
                );
                for (i, (label, key, plugin)) in SYSTEM_ICONS.into_iter().enumerate() {
                    let same_plugin = |value: &str| PanelPlugin::from_name(value) == Some(plugin);
                    let mut enabled = self.cfg.panel_plugins.as_str().split(',').any(same_plugin);
                    let column = i % 2;
                    let row = i / 2;
                    let rect = UiRect::new(
                        20.0 + column as f32 * width / 2.0,
                        90.0 + row as f32 * 30.0,
                        width / 2.0 - 32.0,
                        28.0,
                    );
                    if CheckboxWidget::new(rect, label)
                        .show(canvas, text, input, theme, &mut enabled)
                        .toggled
                    {
                        if toggle_list(&mut self.cfg.panel_plugins, same_plugin, key, enabled) {
                            self.plugins_edited = true;
                        } else {
                            self.notice = "La lista de iconos del sistema está llena";
                        }
                    }
                }

                canvas.draw_text(
                    text,
                    "Iconos de aplicaciones",
                    UiRect::new(20.0, 222.0, width - 40.0, 28.0),
                    theme.text_primary,
                    theme.font_size,
                );
                if self.tray_icons.is_empty() {
                    canvas.draw_text(
                        text,
                        self.tray_status,
                        UiRect::new(20.0, 256.0, width - 40.0, 32.0),
                        theme.text_secondary,
                        theme.font_size,
                    );
                }
                for (i, (_, icon)) in self
                    .tray_icons
                    .iter()
                    .skip(self.tray_page * 6)
                    .take(6)
                    .enumerate()
                {
                    let id = icon.id.as_str();
                    let mut visible =
                        !tray_icon_hidden(self.cfg.panel_hidden_tray_icons.as_str(), id);
                    let rect = UiRect::new(20.0, 255.0 + i as f32 * 29.0, width - 40.0, 28.0);
                    if CheckboxWidget::new(rect, icon.label.as_str())
                        .show(canvas, text, input, theme, &mut visible)
                        .toggled
                    {
                        if toggle_list(
                            &mut self.cfg.panel_hidden_tray_icons,
                            |value| value == id,
                            id,
                            !visible,
                        ) {
                            self.tray_edited = true;
                        } else {
                            self.notice = "La lista de iconos ocultos está llena";
                        }
                    }
                }
                if self.tray_page > 0
                    && ButtonWidget::new(UiRect::new(20.0, 435.0, 96.0, 28.0), "Anterior")
                        .show(canvas, text, input, theme)
                        .clicked
                {
                    self.tray_page -= 1;
                }
                if (self.tray_page + 1) * 6 < self.tray_icons.len()
                    && ButtonWidget::new(UiRect::new(124.0, 435.0, 96.0, 28.0), "Siguiente")
                        .show(canvas, text, input, theme)
                        .clicked
                {
                    self.tray_page += 1;
                }
            }
            _ => {
                canvas.draw_text(
                    text,
                    "ArenaDE muestra la barra en un solo monitor.",
                    UiRect::new(20.0, 62.0, width - 40.0, 28.0),
                    theme.text_secondary,
                    theme.font_size,
                );
                let mut all = CheckboxWidget::new(
                    UiRect::new(20.0, 102.0, width - 40.0, 30.0),
                    "Mostrar la barra de tareas en todas las pantallas",
                );
                all.disabled = true;
                all.show(canvas, text, input, theme, &mut false);
                for (i, (label, value)) in [
                    (
                        "Mostrar botones en otras barras",
                        "Todas las barras de tareas",
                    ),
                    (
                        "Combinar botones en otras barras",
                        "Siempre, ocultar etiquetas",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let y = 153.0 + 75.0 * i as f32;
                    canvas.draw_text(
                        text,
                        label,
                        UiRect::new(20.0, y, width - 40.0, 24.0),
                        theme.text_secondary,
                        theme.font_size,
                    );
                    let options = [value];
                    let mut dropdown = DropdownWidget::new(
                        UiRect::new(20.0, y + 25.0, width - 40.0, 30.0),
                        &options,
                    );
                    dropdown.disabled = true;
                    dropdown.show(canvas, text, input, theme, 0, &mut false);
                }
                if ButtonWidget::new(
                    UiRect::new(20.0, 317.0, 230.0, 32.0),
                    "Elegir monitor del panel…",
                )
                .show(canvas, text, input, theme)
                .clicked
                {
                    super::spawn_sibling_args("rx-settings", &["--tab", "panel"]);
                }
            }
        }

        canvas.draw_text(
            text,
            self.notice,
            UiRect::new(20.0, footer, width - 250.0, 30.0),
            theme.text_secondary,
            theme.font_size,
        );
        let mut apply =
            ButtonWidget::new(UiRect::new(width - 226.0, footer, 100.0, 30.0), "Aplicar");
        apply.variant = ButtonVariant::Accent;
        apply.disabled = self.dropdown.is_some();
        if apply.show(canvas, text, input, theme).clicked {
            self.save();
        }
        !ButtonWidget::new(UiRect::new(width - 116.0, footer, 96.0, 30.0), "Cerrar")
            .show(canvas, text, input, theme)
            .clicked
    }
}

pub(super) fn run_settings() {
    let config = XdgWindowConfig {
        title: "Configuración de la barra de tareas — ArenaDE",
        app_id: "rx-panel-settings",
        width: 660,
        height: 550,
        resizable: false,
    };
    let app = Settings {
        cfg: ArenaConfig::load_or_default(),
        tray_icons: TrayIcons::new(),
        tray_result: None,
        tray_status: "Consultando las aplicaciones de la bandeja…",
        tray_page: 0,
        tab: 0,
        dropdown: None,
        notice: "",
        plugins_edited: false,
        tray_edited: false,
    };
    if let Err(err) = run_xdg_app(config, app) {
        eprintln!("rx-panel settings: {err}");
    }
}
