#![forbid(unsafe_code)]

use super::*;

pub(super) struct DesktopView {
    pub hidden: bool,
    pub size: f32,
    pub auto: bool,
    pub align: bool,
}

fn view_path() -> Option<std::path::PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
    Some(config.join("arenade/desktop-view.conf"))
}

impl DesktopView {
    pub fn load(live: bool) -> Self {
        let mut view = Self {
            hidden: false,
            size: 36.0,
            auto: false,
            align: true,
        };
        if live {
            if let Some(saved) = view_path().and_then(|p| std::fs::read_to_string(p).ok()) {
                for line in saved.lines() {
                    match line {
                        "hidden=1" => view.hidden = true,
                        "size=24" => view.size = 24.0,
                        "size=48" => view.size = 48.0,
                        "auto=1" => view.auto = true,
                        "align=0" => view.align = false,
                        _ => {}
                    }
                }
            }
        }
        view
    }

    fn save(&self, live: bool) {
        if !live {
            return;
        }
        if let Some(path) = view_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(
                path,
                format!(
                    "hidden={}\nsize={}\nauto={}\nalign={}\n",
                    u8::from(self.hidden),
                    self.size,
                    u8::from(self.auto),
                    u8::from(self.align)
                ),
            );
        }
    }
}

fn checked(label: &str, value: bool) -> ContextMenuItem<'_> {
    ContextMenuItem::item(label).with_checked(value)
}

fn radio(label: &str, value: bool) -> ContextMenuItem<'_> {
    ContextMenuItem::item(label).with_radio(value)
}

fn keyboard_input(
    input: &InputState,
    rows: &[ContextMenuItem<'_>],
    row: &mut Option<usize>,
    x: f32,
    y: f32,
) -> InputState {
    let mut adapted = input.clone();
    if input.key_down || input.key_up {
        let mut index = row.unwrap_or(if input.key_down { rows.len() - 1 } else { 0 });
        for _ in 0..rows.len() {
            index = if input.key_down {
                (index + 1) % rows.len()
            } else {
                (index + rows.len() - 1) % rows.len()
            };
            if rows[index].enabled && !rows[index].is_separator {
                *row = Some(index);
                break;
            }
        }
    }
    if input.key_down || input.key_up || input.key_enter || input.key_right {
        if let Some(index) = *row {
            let offset: f32 = rows[..index]
                .iter()
                .map(|item| if item.is_separator { 8.0 } else { 28.0 })
                .sum();
            adapted.pointer_pos = (x + 30.0, y + 20.0 + offset);
            adapted.pointer_just_released = input.key_enter || input.key_right;
        }
    }
    adapted
}

impl BgLayerApp {
    pub(super) fn open_desktop_menu(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.desktop_submenu = 0;
        self.desktop_extension_page = 0;
        self.desktop_key_row = None;
        self.desktop_key_submenu = false;
        self.desktop_extensions.reload_if_changed();
        self.popup_mode = BgPopupMode::DesktopMenu;
        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
            anchor_rect: UiRect::new(
                x.clamp(0.0, (w - 640.0).max(0.0)),
                y.clamp(0.0, (h - 450.0).max(0.0)),
                1.0,
                1.0,
            ),
            width: 640,
            height: 450,
            gravity: PopupGravity::BottomRight,
            grab: true,
        }));
    }

    pub(super) fn sort_desktop(&mut self, order: usize) {
        let mut slots = [None; 48];
        let mut len = 0;
        for (_, icon) in self.icons.iter() {
            slots[len] = Some(*icon);
            len += 1;
        }
        slots[..len].sort_unstable_by(|a, b| {
            let a = a.as_ref().expect("occupied slot");
            let b = b.as_ref().expect("occupied slot");
            let metadata = |icon: &DesktopIconSlot| std::fs::metadata(icon.file_path.as_str()).ok();
            let result = match order {
                1 => metadata(a)
                    .map(|m| m.len())
                    .cmp(&metadata(b).map(|m| m.len())),
                2 => Path::new(a.file_path.as_str())
                    .extension()
                    .cmp(&Path::new(b.file_path.as_str()).extension()),
                3 => metadata(a)
                    .and_then(|m| m.modified().ok())
                    .cmp(&metadata(b).and_then(|m| m.modified().ok())),
                _ => std::cmp::Ordering::Equal,
            };
            result.then_with(|| {
                a.label
                    .as_str()
                    .chars()
                    .flat_map(char::to_lowercase)
                    .cmp(b.label.as_str().chars().flat_map(char::to_lowercase))
            })
        });
        self.icons.clear();
        for mut icon in slots[..len].iter().flatten().copied() {
            icon.pos = None;
            let _ = self.icons.insert(icon);
        }
        if self.live_system {
            save_desktop_positions(&self.icons);
        }
    }

    fn settings_menu(&mut self, page: &str) {
        self.last_action = Some(InlineStr::from_str_truncate("rx-settings"));
        let cmd = format!("rx-settings --tab {page}");
        spawn_desktop_cmd(&cmd, false, self.live_system);
    }

    fn create_desktop_file(&mut self, extension: &str) {
        if !self.live_system {
            return;
        }
        let base = desktop_dir_path();
        let _ = std::fs::create_dir_all(&base);
        let mut path = base.join(format!("Nuevo archivo.{extension}"));
        let mut n = 2;
        while path.exists() {
            path = base.join(format!("Nuevo archivo ({n}).{extension}"));
            n += 1;
        }
        // A valid empty ZIP, Python source, or text document needs no external process.
        let contents: &[u8] = match extension {
            "zip" => b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
            "rar" => b"Rar!\x1a\x07\x00\xcf\x90\x73\x00\x00\x0d\x00\x00\x00\x00\x00\x00\x00\xc4\x3d\x7b\x00\x40\x07\x00",
            "py" => b"#!/usr/bin/env python3\n",
            // One white pixel in a 24-bit Windows BMP, including row padding.
            "bmp" => &[
                66, 77, 58, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0,
                1, 0, 24, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 255, 255, 255, 0,
            ],
            _ => b"",
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            use std::io::Write;
            let _ = file.write_all(contents);
        }
        load_desktop_icons(&mut self.icons);
        apply_saved_positions(&mut self.icons);
    }

    fn create_from_template(&mut self, index: usize) {
        if !self.live_system || self.desktop_templates[index].is_empty() {
            return;
        }
        let source = Path::new(self.desktop_templates[index].as_str());
        let Some(extension) = source.extension().and_then(|s| s.to_str()) else {
            return;
        };
        let base = desktop_dir_path();
        let _ = std::fs::create_dir_all(&base);
        let mut n = 1;
        loop {
            let path = base.join(format!("Nuevo documento ({n}).{extension}"));
            match std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)
            {
                Ok(mut target) => {
                    if let Ok(mut source) = std::fs::File::open(source) {
                        let _ = std::io::copy(&mut source, &mut target);
                    }
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(_) => break,
            }
        }
        load_desktop_icons(&mut self.icons);
        apply_saved_positions(&mut self.icons);
    }

    pub(super) fn desktop_menu_blur_rects(&self) -> ([UiRect; 2], usize) {
        let main_rect = UiRect::new(0.0, 0.0, 280.0, 446.0).inset(5.0);
        let sub_rect = match self.desktop_submenu {
            1 => Some(UiRect::new(275.0, 0.0, 365.0, 206.0).inset(5.0)),
            2 => Some(UiRect::new(275.0, 28.0, 365.0, 134.0).inset(5.0)),
            3 => Some(UiRect::new(275.0, 92.0, 365.0, 330.0).inset(5.0)),
            4 => {
                let mut count = 2usize;
                if self.desktop_extensions.submenu {
                    let rem = self
                        .desktop_extensions
                        .extensions
                        .len()
                        .saturating_sub(self.desktop_extension_page * 8);
                    count += rem.min(8) + usize::from(self.desktop_extensions.extensions.len() > 8);
                }
                let h = (22.0 + count as f32 * 28.0).max(34.0);
                Some(UiRect::new(275.0, 0.0, 365.0, h).inset(5.0))
            }
            _ => None,
        };
        match sub_rect {
            Some(sub) => ([main_rect, sub], 2),
            None => ([main_rect, UiRect::new(0.0, 0.0, 0.0, 0.0)], 1),
        }
    }

    pub(super) fn desktop_menu(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
    ) -> Option<usize> {
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        if input.key_escape {
            return Some(usize::MAX);
        }
        if input.key_left {
            self.desktop_key_submenu = false;
            self.desktop_key_row = None;
            self.desktop_submenu = 0;
        }
        let items = [
            ContextMenuItem::item("Ver")
                .with_icon(FluentIcon::ViewGrid)
                .with_submenu(),
            ContextMenuItem::item("Ordenar por")
                .with_icon(FluentIcon::Sort)
                .with_icon_tint(theme.accent)
                .with_submenu(),
            ContextMenuItem::item("Actualizar").with_icon(FluentIcon::Refresh),
            ContextMenuItem::separator(),
            ContextMenuItem::item("Nuevo")
                .with_icon(FluentIcon::NewCirclePlus)
                .with_submenu(),
            ContextMenuItem::separator(),
            ContextMenuItem::item("Configuración de pantalla").with_icon(FluentIcon::OptionsGear),
            ContextMenuItem::item("Personalizar").with_icon(FluentIcon::PropertiesWrench),
            ContextMenuItem::separator(),
            ContextMenuItem::item("Extensiones de aplicaciones")
                .with_icon(FluentIcon::Extensions)
                .with_submenu(),
            ContextMenuItem::item("Personalizar menú").with_icon(FluentIcon::OptionsGear),
            ContextMenuItem::separator(),
            ContextMenuItem::item(if self.desktop_view.hidden {
                "Mostrar elementos"
            } else {
                "Ocultar elementos"
            })
            .with_icon(FluentIcon::HiddenItems),
            ContextMenuItem::item("Pegar")
                .with_icon(FluentIcon::Paste)
                .with_enabled(self.clipboard_len > 0),
            ContextMenuItem::item("Seleccionar todo").with_icon(FluentIcon::SelectAll),
            ContextMenuItem::item("Abrir terminal").with_icon(FluentIcon::Terminal),
            ContextMenuItem::item("Gestor de archivos").with_icon(FluentIcon::Folder),
            ContextMenuItem::item("Bloquear pantalla").with_icon(FluentIcon::PropertiesWrench),
        ];
        let main_input = if self.desktop_key_submenu {
            let mut idle = InputState::new();
            idle.pointer_pos = (-1.0, -1.0);
            idle
        } else {
            keyboard_input(input, &items, &mut self.desktop_key_row, 0.0, 0.0)
        };
        let active_main = match self.desktop_submenu {
            1 => Some(0),
            2 => Some(1),
            3 => Some(4),
            4 => Some(9),
            _ => None,
        };
        let height = PopupMenuWidget::preferred_height(&items, 28.0);
        let res = PopupMenuWidget::new(UiRect::new(0.0, 0.0, 280.0, height), &items)
            .with_active(active_main)
            .show(canvas, text, &main_input, theme);
        if let Some(index) = res.hovered_index {
            self.desktop_submenu = match index {
                0 => 1,
                1 => 2,
                4 => 3,
                9 => 4,
                _ => 0,
            };
        }
        if let Some(index) = res.activated_index {
            match index {
                0 | 1 | 4 | 9 => {
                    if input.key_enter || input.key_right {
                        self.desktop_key_submenu = true;
                        self.desktop_key_row = None;
                    }
                }
                2 => return Some(11),
                6 => return Some(13),
                7 => return Some(14),
                10 => {
                    self.settings_menu("context-menu");
                    return Some(usize::MAX);
                }
                12 => {
                    self.desktop_view.hidden = !self.desktop_view.hidden;
                    self.drag_icon = None;
                    self.drag_start = None;
                    self.last_click_slot = None;
                    for (_, icon) in self.icons.iter_mut() {
                        icon.selected = false;
                    }
                    self.desktop_view.save(self.live_system);
                    return Some(usize::MAX);
                }
                13 => return Some(4),
                14 => return Some(5),
                15 => return Some(9),
                16 => return Some(10),
                17 => return Some(15),
                _ => {}
            }
        }
        let folder_tint = ColorRgba::rgb(149, 99, 23);
        let view = [
            radio("Iconos grandes", self.desktop_view.size == 48.0)
                .with_icon(FluentIcon::ViewTiles)
                .with_hint("Ctrl+Mayús+2"),
            radio("Iconos medianos", self.desktop_view.size == 36.0)
                .with_icon(FluentIcon::ViewDetails)
                .with_hint("Ctrl+Mayús+3"),
            radio("Iconos pequeños", self.desktop_view.size == 24.0)
                .with_icon(FluentIcon::ViewGrid)
                .with_hint("Ctrl+Mayús+4"),
            ContextMenuItem::separator(),
            checked("Organizar iconos automáticamente", self.desktop_view.auto)
                .with_icon(FluentIcon::ViewGrid),
            checked("Alinear iconos a la cuadrícula", self.desktop_view.align)
                .with_icon(FluentIcon::ViewDetails),
            ContextMenuItem::separator(),
            checked("Mostrar iconos del escritorio", !self.desktop_view.hidden)
                .with_icon(FluentIcon::HiddenItems),
        ];
        let sort = [
            "Nombre",
            "Tamaño",
            "Tipo de elemento",
            "Fecha de modificación",
        ]
        .map(ContextMenuItem::item);
        let new = [
            ContextMenuItem::item("Carpeta")
                .with_icon(FluentIcon::Folder)
                .with_icon_tint(folder_tint),
            ContextMenuItem::item("Acceso directo")
                .with_icon(FluentIcon::LinkArrow)
                .with_icon_tint(theme.accent),
            ContextMenuItem::item("Imagen de mapa de bits")
                .with_icon(FluentIcon::Image)
                .with_icon_tint(theme.accent),
            ContextMenuItem::item("Documento de texto (oficina)")
                .with_icon(FluentIcon::Document)
                .with_enabled(!self.desktop_templates[0].is_empty()),
            ContextMenuItem::item("Base de datos (Access)")
                .with_icon(FluentIcon::Document)
                .with_enabled(!self.desktop_templates[1].is_empty()),
            ContextMenuItem::item("Presentación")
                .with_icon(FluentIcon::Document)
                .with_enabled(!self.desktop_templates[2].is_empty()),
            ContextMenuItem::item("Archivo de origen Python").with_icon(FluentIcon::Document),
            ContextMenuItem::item("Archivo RAR")
                .with_icon(FluentIcon::FolderZip)
                .with_icon_tint(folder_tint),
            ContextMenuItem::item("Documento de texto").with_icon(FluentIcon::Document),
            ContextMenuItem::item("Hoja de cálculo")
                .with_icon(FluentIcon::Document)
                .with_enabled(!self.desktop_templates[3].is_empty()),
            ContextMenuItem::item("Archivo ZIP")
                .with_icon(FluentIcon::FolderZip)
                .with_icon_tint(folder_tint),
        ];
        let mut extensions = [ContextMenuItem::separator(); 12];
        extensions[0] = ContextMenuItem::item("Abrir en Terminal").with_icon(FluentIcon::Terminal);
        extensions[1] =
            ContextMenuItem::item("Administrar extensiones").with_icon(FluentIcon::Extensions);
        let mut extension_count = 2;
        if self.desktop_extensions.submenu {
            for (_, extension) in self
                .desktop_extensions
                .extensions
                .iter()
                .skip(self.desktop_extension_page * 8)
                .take(8)
            {
                extensions[extension_count] = ContextMenuItem::item(extension.label.as_str())
                    .with_icon(FluentIcon::Extensions);
                extension_count += 1;
            }
            if self.desktop_extensions.extensions.len() > 8 {
                extensions[extension_count] =
                    ContextMenuItem::item("Más extensiones").with_submenu();
                extension_count += 1;
            }
        }
        let (rows, y): (&[ContextMenuItem<'_>], f32) = match self.desktop_submenu {
            1 => (&view, 0.0),
            2 => (&sort, 28.0),
            3 => (&new, 92.0),
            4 => (&extensions[..extension_count], 0.0),
            _ => {
                return if input.pointer_just_released
                    && !UiRect::new(0.0, 0.0, 280.0, height)
                        .contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    Some(usize::MAX)
                } else {
                    None
                };
            }
        };
        let submenu_input = if self.desktop_key_submenu {
            keyboard_input(input, rows, &mut self.desktop_key_row, 275.0, y)
        } else {
            input.clone()
        };
        let h = PopupMenuWidget::preferred_height(rows, 28.0);
        let res = PopupMenuWidget::new(UiRect::new(275.0, y, 365.0, h), rows).show(
            canvas,
            text,
            &submenu_input,
            theme,
        );
        let Some(index) = res.activated_index else {
            if input.pointer_just_released
                && !UiRect::new(0.0, 0.0, 280.0, height)
                    .contains(input.pointer_pos.0, input.pointer_pos.1)
                && !UiRect::new(275.0, y, 365.0, h)
                    .contains(input.pointer_pos.0, input.pointer_pos.1)
            {
                return Some(usize::MAX);
            }
            return None;
        };
        match self.desktop_submenu {
            1 => {
                match index {
                    0..=2 => {
                        self.desktop_view.size = [48.0, 36.0, 24.0][index];
                        for (_, icon) in self.icons.iter_mut() {
                            icon.pos = None;
                        }
                    }
                    4 => {
                        self.desktop_view.auto = !self.desktop_view.auto;
                        if self.desktop_view.auto {
                            self.sort_desktop(0);
                        }
                    }
                    5 => {
                        self.desktop_view.align = !self.desktop_view.align;
                        if self.desktop_view.align {
                            for (_, icon) in self.icons.iter_mut() {
                                icon.pos = None;
                            }
                        }
                    }
                    7 => {
                        self.desktop_view.hidden = !self.desktop_view.hidden;
                        self.drag_icon = None;
                        self.drag_start = None;
                        for (_, icon) in self.icons.iter_mut() {
                            icon.selected = false;
                        }
                    }
                    _ => {}
                }
                self.desktop_view.save(self.live_system);
                if self.live_system {
                    save_desktop_positions(&self.icons);
                }
            }
            2 => self.sort_desktop(index),
            3 => match index {
                0 => return Some(0),
                1 => return Some(2),
                2 => self.create_desktop_file("bmp"),
                3 => self.create_from_template(0),
                4 => self.create_from_template(1),
                5 => self.create_from_template(2),
                6 => self.create_desktop_file("py"),
                7 => self.create_desktop_file("rar"),
                8 => return Some(1),
                9 => self.create_from_template(3),
                10 => self.create_desktop_file("zip"),
                _ => {}
            },
            4 => {
                if index == 0 {
                    return Some(9);
                }
                if index == 1 {
                    self.settings_menu("context-extensions");
                } else if index == extension_count - 1
                    && self.desktop_extensions.extensions.len() > 8
                {
                    self.desktop_extension_page = (self.desktop_extension_page + 1)
                        % self.desktop_extensions.extensions.len().div_ceil(8);
                    return None;
                } else if let Some((_, extension)) = self
                    .desktop_extensions
                    .extensions
                    .iter()
                    .nth(self.desktop_extension_page * 8 + index - 2)
                {
                    if self.live_system {
                        if let Some(argv) = core_ui::applications::desktop_exec(
                            extension.exec.as_str(),
                            extension.app_name.as_str(),
                            "",
                            Some(Path::new(extension.desktop_path.as_str())),
                        ) {
                            let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                            spawn_binary(&argv[0], &args);
                        }
                    }
                }
            }
            _ => {}
        }
        Some(usize::MAX)
    }
}

// Office formats are offered only with a real user template, never as empty corrupt documents.
pub(super) fn load_templates(live: bool) -> [InlineStr<512>; 4] {
    let mut templates = [InlineStr::new(); 4];
    if !live {
        return templates;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for name in ["Templates", "Plantillas"] {
        if let Ok(entries) = std::fs::read_dir(Path::new(&home).join(name)) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let index = match path.extension().and_then(|s| s.to_str()) {
                    Some("docx" | "doc" | "odt") => 0,
                    Some("accdb" | "mdb") => 1,
                    Some("pptx" | "ppt" | "odp") => 2,
                    Some("xlsx" | "xls" | "ods") => 3,
                    _ => continue,
                };
                if let Some(path) = path.to_str().filter(|p| p.len() <= 512) {
                    templates[index] = InlineStr::from_str_truncate(path);
                }
            }
        }
    }
    templates
}
