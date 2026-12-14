#![forbid(unsafe_code)]

use core_arena::{FixedSlotArena, InlineStr};
use std::path::PathBuf;

pub const LABELS: [&str; 11] = [
    "Enviar a",
    "Imprimir",
    "Crear acceso directo",
    "Copiar como ruta de acceso",
    "Girar imagen",
    "Extensiones de aplicaciones",
    "Organizar las acciones principales insertadas",
    "Mantener las acciones de almacenamiento en la nube en su propia sección",
    "Mostrar “Personalizar menú” en el menú contextual",
    "Mostrar más opciones",
    "Mover propiedades a la parte inferior del menú contextual",
];
pub const DESCRIPTIONS: [&str; 11] = [
    "", "Requiere el comando lpr del sistema.", "", "",
    "Para los archivos de imagen, muestra Girar a la izquierda y Girar a la derecha en el menú contextual.",
    "Elegir qué extensiones de aplicación aparecen en el menú contextual principal en lugar de en un submenú",
    "Mostrar cortar, copiar, pegar, cambiar el nombre, compartir, comprimir y eliminar insertados en el menú",
    "Cuando está activado, las acciones de almacenamiento en la nube se muestran en una sección independiente cuando se encuentran en una carpeta administrada por el proveedor de almacenamiento en la nube. Cuando está desactivado, las acciones de almacenamiento en la nube se muestran con otras extensiones de aplicaciones. Sin proveedor de nube integrado en ArenaDE.",
    "Agrega un acceso directo a esta página en la parte inferior del menú contextual.",
    "Mostrar menú contextual heredado", "",
];

pub struct Extension {
    pub id: InlineStr<256>,
    pub label: InlineStr<256>,
    pub exec: InlineStr<512>,
    pub app_name: InlineStr<128>,
    pub desktop_path: InlineStr<1024>,
    pub promoted: bool,
}

pub struct ContextMenu {
    pub flags: [bool; 11],
    pub submenu: bool,
    pub extensions: FixedSlotArena<Extension, 64>,
    path: Option<PathBuf>,
    pub print_available: bool,
    pub extension_page: usize,
    pub main_extension_page: usize,
    checked_at: std::time::Instant,
    modified: Option<std::time::SystemTime>,
}

impl ContextMenu {
    pub fn new(home: &std::path::Path, live: bool) -> Self {
        let mut menu = Self {
            flags: [
                false, false, false, true, false, false, false, true, true, false, false,
            ],
            submenu: true,
            extensions: FixedSlotArena::new(),
            path: None,
            extension_page: 0,
            main_extension_page: 0,
            checked_at: std::time::Instant::now(),
            modified: None,
            print_available: crate::config::find_executable("lpr").is_some(),
        };
        if live {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            menu.path = Some(config.join("arenade/rx-fm-context-menu"));
            menu.discover();
            menu.load();
            menu.modified = menu
                .path
                .as_ref()
                .and_then(|p| std::fs::metadata(p).ok())
                .and_then(|m| m.modified().ok());
        }
        menu
    }

    pub fn reload_if_changed(&mut self) -> bool {
        if self.path.is_none() || self.checked_at.elapsed() < std::time::Duration::from_millis(500)
        {
            return false;
        }
        self.checked_at = std::time::Instant::now();
        let modified = self
            .path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        if modified == self.modified {
            return false;
        }
        self.modified = modified;
        self.load();
        self.extension_page = 0;
        self.main_extension_page = 0;
        true
    }

    fn load(&mut self) {
        if let Some(saved) = self
            .path
            .as_ref()
            .and_then(|p| crate::security::read_text(p, 65536).ok())
        {
            for line in saved.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    if let Ok(index) = key.parse::<usize>() {
                        if let Some(flag) = self.flags.get_mut(index) {
                            *flag = value == "1";
                        }
                    } else if key == "submenu" {
                        self.submenu = value == "1";
                    } else if let Some(extension) = self
                        .extensions
                        .iter_mut()
                        .map(|(_, e)| e)
                        .find(|e| e.id.as_str() == key)
                    {
                        extension.promoted = value == "1";
                    }
                }
            }
        }
    }

    fn discover(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for dir in crate::applications::application_dirs() {
            let Ok(files) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut files: Vec<_> = files.flatten().collect();
            files.sort_by_key(|file| file.path());
            for file in files {
                let path = file.path();
                if path.extension().is_none_or(|e| e != "desktop") {
                    continue;
                }
                let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !seen.insert(filename.to_owned()) {
                    continue;
                }
                let Ok(source) = crate::security::read_text(&path, 131072) else {
                    continue;
                };
                let mut section = "";
                let mut app_name = "";
                let mut hidden = false;
                let mut actions = "";
                for line in source.lines() {
                    if line.starts_with('[') {
                        section = line;
                    } else if section == "[Desktop Entry]" {
                        if let Some(v) = line.strip_prefix("Name=") {
                            app_name = v;
                        }
                        if line == "Hidden=true" {
                            hidden = true;
                        }
                        if let Some(v) = line.strip_prefix("Actions=") {
                            actions = v;
                        }
                    }
                }
                if hidden {
                    continue;
                }
                for action in actions.split(';').filter(|s| !s.is_empty()) {
                    let wanted = format!("[Desktop Action {action}]");
                    let mut name = "";
                    let mut exec = "";
                    let mut active = false;
                    for line in source.lines() {
                        if line.starts_with('[') {
                            active = line == wanted;
                        } else if active {
                            if let Some(v) = line.strip_prefix("Name=") {
                                name = v;
                            }
                            if let Some(v) = line.strip_prefix("Exec=") {
                                exec = v;
                            }
                        }
                    }
                    // File-dependent actions need a separate MIME-aware service-menu adapter.
                    if ["%f", "%F", "%u", "%U"]
                        .iter()
                        .any(|code| exec.contains(code))
                    {
                        continue;
                    }
                    if name.is_empty() {
                        continue;
                    }
                    let Some(argv) =
                        crate::applications::desktop_exec(exec, app_name, "", Some(&path))
                    else {
                        continue;
                    };
                    if argv
                        .first()
                        .is_none_or(|cmd| crate::config::find_executable(cmd).is_none())
                    {
                        continue;
                    }
                    let id = format!("{filename}/{action}");
                    let Some(desktop_path) = path.to_str() else {
                        continue;
                    };
                    if id.len() > 256
                        || exec.len() > 512
                        || app_name.len() > 128
                        || desktop_path.len() > 1024
                    {
                        continue;
                    }
                    let _ = self.extensions.insert(Extension {
                        id: InlineStr::from_str_truncate(&id),
                        label: InlineStr::from_str_truncate(&format!("{app_name}: {name}")),
                        exec: InlineStr::from_str_truncate(exec),
                        app_name: InlineStr::from_str_truncate(app_name),
                        desktop_path: InlineStr::from_str_truncate(desktop_path),
                        promoted: false,
                    });
                    if self.extensions.len() >= 64 {
                        return;
                    }
                }
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        use std::io::Write;
        let Some(path) = &self.path else {
            return Ok(());
        };
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("ruta sin directorio"))?;
        std::fs::create_dir_all(parent)?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        for (i, enabled) in self.flags.iter().enumerate() {
            writeln!(pending, "{i}={}", u8::from(*enabled))?;
        }
        writeln!(pending, "submenu={}", u8::from(self.submenu))?;
        for (_, extension) in self.extensions.iter() {
            writeln!(
                pending,
                "{}={}",
                extension.id.as_str(),
                u8::from(extension.promoted)
            )?;
        }
        pending.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn running_explorer_reloads_preferences_written_by_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu");
        let mut settings = ContextMenu::new(dir.path(), false);
        settings.path = Some(path.clone());
        settings.flags[8] = false;
        settings.submenu = false;
        settings.save().unwrap();
        let mut explorer = ContextMenu::new(dir.path(), false);
        explorer.path = Some(path);
        explorer.checked_at = std::time::Instant::now() - std::time::Duration::from_secs(1);
        assert!(explorer.reload_if_changed());
        assert!(!explorer.flags[8]);
        assert!(!explorer.submenu);
        assert!(!explorer.reload_if_changed());
    }

    #[test]
    fn settings_and_extension_placement_survive_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu");
        let mut menu = ContextMenu::new(dir.path(), false);
        menu.path = Some(path.clone());
        menu.flags[3] = false;
        menu.flags[8] = false;
        menu.flags[9] = true;
        menu.submenu = false;
        let _ = menu.extensions.insert(Extension {
            id: InlineStr::from_str_truncate("example.desktop/new"),
            label: InlineStr::from_str_truncate("Ejemplo"),
            exec: InlineStr::from_str_truncate("true"),
            app_name: InlineStr::from_str_truncate("Ejemplo"),
            desktop_path: InlineStr::new(),
            promoted: true,
        });
        menu.save().unwrap();
        let mut restored = ContextMenu::new(dir.path(), false);
        restored.path = Some(path);
        let _ = restored.extensions.insert(Extension {
            id: InlineStr::from_str_truncate("example.desktop/new"),
            label: InlineStr::from_str_truncate("Ejemplo"),
            exec: InlineStr::from_str_truncate("true"),
            app_name: InlineStr::from_str_truncate("Ejemplo"),
            desktop_path: InlineStr::new(),
            promoted: false,
        });
        restored.load();
        assert_eq!(restored.flags, menu.flags);
        assert!(!restored.submenu);
        assert!(restored.extensions.iter().next().unwrap().1.promoted);
    }
}
