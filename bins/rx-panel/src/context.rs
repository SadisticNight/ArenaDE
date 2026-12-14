#![forbid(unsafe_code)]

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use core_ui::{
    ArenaConfig, ColorRgba, ContextMenuItem, IconCache, InputState, SurfaceCanvas, TextAlign,
    TextEngine, Theme, UiRect,
};

use super::{settings::toggle_list, spawn_sibling, spawn_sibling_args, PanelLayerApp, PanelPlugin};

const MAIN_WIDTH: u32 = 350;
const CHILD_WIDTH: u32 = 280;
pub(super) const WIDTH: u32 = MAIN_WIDTH + CHILD_WIDTH;
const ROW_HEIGHT: u32 = 32;
const DIVIDER_HEIGHT: u32 = 8;
const PADDING: u32 = 6;
pub(super) const HEIGHT: u32 = 12 * ROW_HEIGHT + 3 * DIVIDER_HEIGHT + 4 * PADDING;

#[derive(Clone, Copy)]
enum Menu {
    Main,
    Toolbars,
    Search,
}

#[derive(Clone, Copy)]
pub(super) struct MenuState {
    child_left: bool,
    child: Option<Menu>,
}

impl MenuState {
    pub(super) fn new(child_left: bool) -> Self {
        Self {
            child_left,
            child: None,
        }
    }
}

const TOOLBARS: [(&str, &str, PanelPlugin); 3] = [
    ("Dirección", "address", PanelPlugin::Address),
    ("Vínculos", "quicklaunch", PanelPlugin::QuickLaunch),
    ("Escritorio", "desktopfiles", PanelPlugin::DesktopFiles),
];

const SEARCH: [(&str, Option<(&str, PanelPlugin)>); 3] = [
    ("Oculto", None),
    (
        "Mostrar icono de búsqueda",
        Some(("searchicon", PanelPlugin::SearchIcon)),
    ),
    (
        "Mostrar cuadro de búsqueda",
        Some(("searchbox", PanelPlugin::SearchBox)),
    ),
];

impl PanelLayerApp {
    fn update_context_config(&self, update: impl FnOnce(&mut ArenaConfig) -> bool) -> bool {
        let mut cfg = ArenaConfig::load_or_default();
        if !update(&mut cfg) {
            eprintln!("rx-panel: la lista de complementos está llena");
        } else if let Err(err) = cfg.save() {
            eprintln!("rx-panel: error al guardar los ajustes del menú: {err}");
        }
        false
    }

    fn toggle_context_plugin(&self, key: &str, plugin: PanelPlugin) -> bool {
        let enabled = self.plugins[..self.plugins_len].contains(&plugin);
        self.update_context_config(|cfg| {
            toggle_list(
                &mut cfg.panel_plugins,
                |value| PanelPlugin::from_name(value) == Some(plugin),
                key,
                !enabled,
            )
        })
    }

    fn toggle_start_button(&self, key: &str, plugin: PanelPlugin, anchors: &[PanelPlugin]) -> bool {
        let enabled = self.plugins[..self.plugins_len].contains(&plugin);
        self.update_context_config(|cfg| {
            let mut plugins = cfg.panel_plugins;
            if !toggle_list(
                &mut plugins,
                |value| PanelPlugin::from_name(value) == Some(plugin),
                key,
                false,
            ) {
                return false;
            }
            if !enabled {
                let mut entries: [&str; super::MAX_PLUGINS] = [""; super::MAX_PLUGINS];
                let mut count = 0;
                for entry in plugins
                    .as_str()
                    .split(',')
                    .filter(|entry| !entry.is_empty())
                {
                    if count == entries.len() - 1 {
                        return false;
                    }
                    entries[count] = entry;
                    count += 1;
                }
                let insertion = anchors
                    .iter()
                    .find_map(|anchor| {
                        entries[..count]
                            .iter()
                            .position(|entry| PanelPlugin::from_name(entry) == Some(*anchor))
                    })
                    .map_or(0, |index| index + 1);
                let size = plugins.as_str().len() + key.len() + usize::from(count > 0);
                if size > 192 {
                    return false;
                }
                let mut updated = core_arena::InlineStr::new();
                let ordered = entries[..insertion]
                    .iter()
                    .copied()
                    .chain(std::iter::once(key))
                    .chain(entries[insertion..count].iter().copied());
                for entry in ordered {
                    if !updated.is_empty() {
                        updated.push_str_truncate(",");
                    }
                    updated.push_str_truncate(entry);
                }
                plugins = updated;
            }
            cfg.panel_plugins = plugins;
            true
        })
    }

    pub(super) fn draw_context_menu(
        &mut self,
        mut state: MenuState,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
    ) -> bool {
        let has_plugin = |plugin| self.plugins[..self.plugins_len].contains(&plugin);
        let checked = |label, value| ContextMenuItem {
            checked: Some(value),
            ..ContextMenuItem::item(label)
        };
        let disabled = |label| ContextMenuItem {
            enabled: false,
            ..ContextMenuItem::item(label)
        };
        let layout = |label| ContextMenuItem {
            enabled: self.stats.kwin_overview,
            ..ContextMenuItem::item(label)
        };
        let kwin = self.stats.kwin_overview;
        let root = [
            ContextMenuItem::item("Barras de herramientas"),
            ContextMenuItem::item("Búsqueda"),
            checked(
                "Mostrar botón de Escritorios y Ventanas",
                has_plugin(PanelPlugin::DesktopSwitch),
            ),
            checked(
                "Mostrar botón de Recortes",
                has_plugin(PanelPlugin::Screenshot),
            ),
            disabled("Mostrar el botón del teclado táctil"),
            ContextMenuItem::separator(),
            layout("Mostrar ventanas en cascada"),
            layout("Mostrar ventanas apiladas"),
            layout("Mostrar ventanas en paralelo"),
            checked("Mostrar el escritorio", self.show_desktop_active),
            ContextMenuItem::separator(),
            ContextMenuItem::item("Administrador de tareas"),
            ContextMenuItem::separator(),
            checked("Bloquear la barra de tareas", self.panel_locked),
            ContextMenuItem::item("Configuración de la barra de tareas…"),
        ];
        let toolbars = [
            checked(TOOLBARS[0].0, has_plugin(TOOLBARS[0].2)),
            checked(TOOLBARS[1].0, has_plugin(TOOLBARS[1].2)),
            checked(TOOLBARS[2].0, has_plugin(TOOLBARS[2].2)),
            ContextMenuItem::separator(),
            checked(
                "Mostrar barra de carpetas",
                has_plugin(PanelPlugin::DirectoryMenu),
            ),
            ContextMenuItem::item("Nueva barra de herramientas…"),
        ];
        let selected_search = if has_plugin(PanelPlugin::SearchBox) {
            2
        } else if has_plugin(PanelPlugin::SearchIcon) {
            1
        } else {
            0
        };
        let search = [
            checked(SEARCH[0].0, selected_search == 0),
            checked(SEARCH[1].0, selected_search == 1),
            checked(SEARCH[2].0, selected_search == 2),
        ];
        let pad = PADDING as f32;
        let full_width = canvas.width() as f32;
        let main_width = full_width * MAIN_WIDTH as f32 / WIDTH as f32;
        let child_width = full_width - main_width;
        let (main_x, child_x) = if state.child_left {
            (child_width, 0.0)
        } else {
            (0.0, main_width)
        };
        let root_height = menu_height(&root);
        let main_y = if self.panel_position.as_str() == "bottom" {
            canvas.height() as f32 - root_height - pad
        } else {
            pad
        };
        let main_rect = UiRect::new(
            main_x + if state.child_left { 0.0 } else { pad },
            main_y,
            main_width - pad,
            root_height,
        );
        let child_rect = |page| {
            let (offset, height) = match page {
                Menu::Toolbars => (0, menu_height(&toolbars)),
                Menu::Search => (ROW_HEIGHT, menu_height(&search)),
                Menu::Main => unreachable!(),
            };
            UiRect::new(
                child_x + if state.child_left { pad } else { 0.0 },
                main_y + pad + offset as f32,
                child_width - pad,
                height,
            )
        };
        let point = input.valid_pointer_pos();
        let inside_child = state
            .child
            .is_some_and(|page| point.is_some_and(|(x, y)| child_rect(page).contains(x, y)));
        if !inside_child {
            let trigger = point.and_then(|(x, y)| {
                let inner = main_rect.inset(pad);
                (0..2).find(|&row| {
                    UiRect::new(
                        inner.x,
                        inner.y + row as f32 * ROW_HEIGHT as f32,
                        inner.w,
                        ROW_HEIGHT as f32,
                    )
                    .contains(x, y)
                })
            });
            state.child = match trigger {
                Some(0) => Some(Menu::Toolbars),
                Some(1) => Some(Menu::Search),
                _ => state.child.filter(|&page| {
                    let rect = child_rect(page);
                    let seam = if state.child_left {
                        rect.right()
                    } else {
                        rect.x
                    };
                    point.is_some_and(|(x, y)| {
                        (x - seam).abs() <= pad && y >= rect.y && y < rect.bottom()
                    })
                }),
            };
        }
        self.popup_state = super::PanelPopupState::SettingsMenu(state);

        let active_row = state
            .child
            .map(|page| usize::from(matches!(page, Menu::Search)));
        let mut activated = paint_menu(
            Menu::Main,
            &root,
            main_rect,
            input,
            (active_row, state.child_left),
            canvas,
            text,
            &mut self.icon_cache,
        )
        .map(|index| (Menu::Main, index));
        if let Some(page) = state.child {
            let items = match page {
                Menu::Toolbars => toolbars.as_slice(),
                Menu::Search => search.as_slice(),
                Menu::Main => unreachable!(),
            };
            activated = paint_menu(
                page,
                items,
                child_rect(page),
                input,
                (None, false),
                canvas,
                text,
                &mut self.icon_cache,
            )
            .map(|index| (page, index))
            .or(activated);
        }
        let Some((menu, index)) = activated else {
            return !input.pointer_just_released
                || point.is_some_and(|(x, y)| {
                    main_rect.contains(x, y)
                        || state
                            .child
                            .is_some_and(|page| child_rect(page).contains(x, y))
                });
        };
        match (menu, index) {
            (Menu::Main, 0 | 1) => true,
            (Menu::Main, 2) => self.toggle_start_button(
                "desktopswitch",
                PanelPlugin::DesktopSwitch,
                &[PanelPlugin::MainMenu],
            ),
            (Menu::Main, 3) => self.toggle_context_plugin("screenshot", PanelPlugin::Screenshot),
            (Menu::Main, 6..=8) if kwin => {
                let mode = ["cascade", "stack", "side"][index - 6];
                std::thread::spawn(move || {
                    if let Err(err) = arrange_windows(mode) {
                        eprintln!("rx-panel: {err}");
                    }
                });
                false
            }
            (Menu::Main, 9) => {
                self.show_desktop_active = !self.show_desktop_active;
                self.pending_show_desktop = Some(self.show_desktop_active);
                false
            }
            (Menu::Main, 11) => {
                spawn_sibling("rx-tasks");
                false
            }
            (Menu::Main, 13) => self.update_context_config(|cfg| {
                cfg.panel_locked = !cfg.panel_locked;
                true
            }),
            (Menu::Main, 14) => {
                spawn_sibling_args("rx-panel", &["--panel-settings"]);
                false
            }
            (Menu::Toolbars, 0..=2) => {
                let (_, key, plugin) = TOOLBARS[index];
                self.toggle_context_plugin(key, plugin)
            }
            (Menu::Toolbars, 4) => {
                self.toggle_context_plugin("directorymenu", PanelPlugin::DirectoryMenu)
            }
            (Menu::Toolbars, 5) => {
                spawn_sibling_args("rx-panel", &["--toolbar-settings"]);
                false
            }
            (Menu::Search, 0..=2) if index != selected_search => {
                self.update_context_config(|cfg| {
                    let search_plugin = |value: &str| {
                        matches!(
                            PanelPlugin::from_name(value),
                            Some(PanelPlugin::SearchIcon | PanelPlugin::SearchBox)
                        )
                    };
                    let choice = SEARCH[index].1;
                    toggle_list(
                        &mut cfg.panel_plugins,
                        search_plugin,
                        choice.map_or("", |(key, _)| key),
                        choice.is_some(),
                    )
                })
            }
            _ => false,
        }
    }
}

fn menu_height(items: &[ContextMenuItem<'_>]) -> f32 {
    (2 * PADDING
        + items
            .iter()
            .map(|item| {
                if item.is_separator {
                    DIVIDER_HEIGHT
                } else {
                    ROW_HEIGHT
                }
            })
            .sum::<u32>()) as f32
}

#[allow(clippy::too_many_arguments)]
fn paint_menu(
    page: Menu,
    items: &[ContextMenuItem<'_>],
    card: UiRect,
    input: &InputState,
    (active_row, child_left): (Option<usize>, bool),
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    icons: &mut IconCache,
) -> Option<usize> {
    let pad = PADDING as f32;
    canvas.fill_rounded_rect(
        UiRect::new(card.x - 1.0, card.y + 3.0, card.w + 2.0, card.h + 5.0),
        10.0,
        ColorRgba::rgba(0, 0, 0, 14),
    );
    canvas.fill_rounded_rect(
        UiRect::new(card.x, card.y + 2.0, card.w, card.h + 2.0),
        9.0,
        ColorRgba::rgba(0, 0, 0, 28),
    );
    let surface = ColorRgba::rgb(249, 249, 251);
    canvas.draw_rounded_box_sdf(
        card,
        8.0,
        Some((surface, surface)),
        1.0,
        Some(ColorRgba::rgb(216, 219, 225)),
    );
    let inner = card.inset(pad);
    let mut y = inner.y;
    let mut activated = None;
    for (index, item) in items.iter().enumerate() {
        if item.is_separator {
            canvas.fill_rect(
                UiRect::new(
                    inner.x + 4.0,
                    y + DIVIDER_HEIGHT as f32 * 0.5,
                    inner.w - 8.0,
                    1.0,
                ),
                ColorRgba::rgb(225, 228, 233),
            );
            y += DIVIDER_HEIGHT as f32;
            continue;
        }
        let row = UiRect::new(inner.x, y, inner.w, ROW_HEIGHT as f32);
        y += row.h;
        let hovered = item.enabled
            && input
                .valid_pointer_pos()
                .is_some_and(|(x, y)| row.contains(x, y));
        if hovered || active_row == Some(index) {
            canvas.fill_rounded_rect(row, 4.0, ColorRgba::rgb(230, 236, 245));
        }
        if hovered && input.pointer_just_released {
            activated = Some(index);
        }
        let fg = if item.enabled {
            ColorRgba::rgb(31, 34, 41)
        } else {
            ColorRgba::rgb(119, 125, 136)
        };
        let middle = row.y + row.h * 0.5;
        let icon = match page {
            Menu::Main => [
                "view-grid-symbolic",
                "system-search-symbolic",
                "view-grid-symbolic",
                "edit-cut-symbolic",
                "input-keyboard-symbolic",
                "",
                "view-restore-symbolic",
                "view-list-symbolic",
                "view-dual-symbolic",
                "user-desktop-symbolic",
                "",
                "utilities-system-monitor",
                "",
                "system-lock-screen-symbolic",
                "preferences-system-symbolic",
            ][index],
            Menu::Toolbars => [
                "folder-open-symbolic",
                "insert-link-symbolic",
                "user-desktop-symbolic",
                "",
                "folder-symbolic",
                "list-add-symbolic",
            ][index],
            Menu::Search => [
                "view-hidden-symbolic",
                "system-search-symbolic",
                "edit-find-symbolic",
            ][index],
        };
        if !icon.is_empty() {
            icons.draw_monochrome_icon(
                canvas,
                icon,
                UiRect::new(row.x + 9.0, middle - 8.0, 16.0, 16.0),
                fg,
            );
        }
        canvas.draw_text_system_sans(
            text,
            item.label,
            UiRect::new(row.x + 34.0, row.y, row.w - 62.0, row.h),
            fg,
            13.0,
            17.0,
            TextAlign::Left,
        );
        let marker = ColorRgba::rgb(86, 91, 102);
        if matches!(page, Menu::Main) && index < 2 {
            let x = row.right() - 13.0;
            let direction = if child_left { -1.0 } else { 1.0 };
            canvas.draw_line(
                x - 2.0 * direction,
                middle - 3.0,
                x + direction,
                middle,
                1.2,
                marker,
            );
            canvas.draw_line(
                x + direction,
                middle,
                x - 2.0 * direction,
                middle + 3.0,
                1.2,
                marker,
            );
        } else if item.checked == Some(true) {
            let x = row.right() - 15.0;
            let accent = ColorRgba::rgb(38, 101, 170);
            canvas.draw_line(x - 4.0, middle, x - 1.0, middle + 3.0, 1.4, accent);
            canvas.draw_line(x - 1.0, middle + 3.0, x + 5.0, middle - 3.0, 1.4, accent);
        }
    }
    activated
}

fn arrange_windows(mode: &str) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = std::env::var("XDG_RUNTIME_DIR")?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let name = format!("arenade-panel-layout-{}-{time}", std::process::id());
    let path = format!("{runtime}/{name}.js");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let result = (|| {
        writeln!(file, "const layoutMode = '{mode}';")?;
        file.write_all(include_bytes!("window_layout.js"))?;
        drop(file);
        let conn = zbus::blocking::Connection::session()?;
        let manager = super::uncached_blocking_proxy(
            &conn,
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting",
        )?;
        let id: i32 = manager.call("loadScript", &(&path, &name))?;
        if id < 0 {
            return Err("KWin rechazó el script de organización de ventanas".into());
        }
        let script_path = format!("/Scripting/Script{id}");
        let run = super::uncached_blocking_proxy(
            &conn,
            "org.kde.KWin",
            &script_path,
            "org.kde.kwin.Script",
        )
        .and_then(|script| script.call::<_, _, ()>("run", &()));
        let _ = manager.call::<_, _, bool>("unloadScript", &(&name,));
        run?;
        Ok(())
    })();
    let _ = std::fs::remove_file(path);
    result
}

fn toolbar_path_file() -> Option<std::path::PathBuf> {
    Some(ArenaConfig::config_path()?.with_file_name("panel-toolbar.path"))
}

pub(super) fn toolbar_path() -> Option<core_arena::InlineStr<192>> {
    let file = toolbar_path_file()?;
    let content = core_ui::security::read_text(file, 192).ok()?;
    let path = content.trim();
    std::path::Path::new(path)
        .is_dir()
        .then(|| core_arena::InlineStr::from_str_truncate(path))
}

struct ToolbarSettings {
    folder: core_arena::InlineStr<192>,
    message: &'static str,
}

impl core_ui::XdgAppHandler for ToolbarSettings {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &core_arena::Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        canvas.clear_window(theme.bg_window);
        (core_ui::TextInputWidget {
            rect: UiRect::new(16.0, 18.0, 488.0, 34.0),
            placeholder: "Ruta absoluta de la carpeta",
            password_mode: false,
            focused: true,
        })
        .show(canvas, text, input, theme, bump, &mut self.folder);
        canvas.draw_text(
            text,
            self.message,
            UiRect::new(16.0, 62.0, 488.0, 24.0),
            theme.text_secondary,
            theme.font_size,
        );
        if core_ui::ButtonWidget::new(UiRect::new(374.0, 95.0, 130.0, 32.0), "Crear barra")
            .show(canvas, text, input, theme)
            .clicked
            || input.key_enter
        {
            let path = std::path::Path::new(self.folder.as_str().trim());
            if !path.is_absolute() || !path.is_dir() {
                self.message = "Ingresá la ruta absoluta de una carpeta existente.";
                return true;
            }
            let mut config = ArenaConfig::load_or_default();
            let already_enabled = config
                .panel_plugins
                .as_str()
                .split(',')
                .any(|value| PanelPlugin::from_name(value) == Some(PanelPlugin::DirectoryMenu));
            if !already_enabled
                && !toggle_list(&mut config.panel_plugins, |_| false, "directorymenu", true)
            {
                self.message = "La lista de complementos está llena.";
            } else if toolbar_path_file().is_some_and(|file| {
                file.parent()
                    .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok())
                    && std::fs::write(file, self.folder.as_str().trim()).is_ok()
            }) && (already_enabled || config.save().is_ok())
            {
                return false;
            } else {
                self.message = "No se pudo guardar la barra de herramientas.";
            }
        }
        true
    }
}

pub(super) fn run_toolbar_settings() {
    let config = core_ui::XdgWindowConfig {
        title: "Nueva barra de herramientas — ArenaDE",
        app_id: "rx-panel-toolbar",
        width: 520,
        height: 145,
        resizable: false,
    };
    let app = ToolbarSettings {
        folder: toolbar_path().unwrap_or_default(),
        message: "Elegí la carpeta que querés mostrar desde la barra.",
    };
    if let Err(err) = core_ui::run_xdg_app(config, app) {
        eprintln!("rx-panel: {err}");
    }
}
