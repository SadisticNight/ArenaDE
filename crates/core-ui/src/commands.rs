#![forbid(unsafe_code)]

//! Unified desktop command catalog and shortcut conflict checker for ArenaDE.

/// Canonical desktop command metadata shared across `rx-runner`, `rx-globalkeys`, and `rx-daemon`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub default_shortcut: Option<&'static str>,
    pub exec: &'static str,
}

/// Built-in desktop commands exposed to launchers, global shortcuts, and the control socket.
pub const DESKTOP_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        id: "menu.open",
        label: "Menú principal",
        description: "Abrir menú de aplicaciones ArenaDE",
        default_shortcut: Some("Meta+0"),
        exec: "rx-menu",
    },
    CommandSpec {
        id: "runner.open",
        label: "Ejecutar comando",
        description: "Abrir lanzador rápido de aplicaciones y comandos",
        default_shortcut: Some("Alt+F2"),
        exec: "rx-runner",
    },
    CommandSpec {
        id: "files.open",
        label: "Gestor de archivos",
        description: "Abrir explorador de archivos nativo (rx-fm)",
        default_shortcut: Some("Meta+E"),
        exec: "rx-fm",
    },
    CommandSpec {
        id: "terminal.open",
        label: "Terminal",
        description: "Abrir emulador de terminal (rx-terminal)",
        default_shortcut: Some("Ctrl+Alt+T"),
        exec: "rx-terminal",
    },
    CommandSpec {
        id: "shot.area",
        label: "Captura de área",
        description: "Seleccionar región de pantalla y anotar (rx-shot)",
        default_shortcut: Some("Print"),
        exec: "rx-shot",
    },
    CommandSpec {
        id: "shot.full",
        label: "Captura de pantalla completa",
        description: "Capturar toda la pantalla en PNG",
        default_shortcut: Some("Shift+Print"),
        exec: "rx-shot --full",
    },
    CommandSpec {
        id: "settings.open",
        label: "Configuración de ArenaDE",
        description: "Abrir centro de configuración del escritorio",
        default_shortcut: None,
        exec: "rx-settings",
    },
    CommandSpec {
        id: "display.open",
        label: "Pantallas y resolución",
        description: "Configurar monitores, escala y tasa de refresco",
        default_shortcut: None,
        exec: "rx-display",
    },
    CommandSpec {
        id: "audio.up",
        label: "Subir volumen",
        description: "Incrementar volumen de salida",
        default_shortcut: Some("XF86AudioRaiseVolume"),
        exec: "rx-audio --vol-up",
    },
    CommandSpec {
        id: "audio.down",
        label: "Bajar volumen",
        description: "Reducir volumen de salida",
        default_shortcut: Some("XF86AudioLowerVolume"),
        exec: "rx-audio --vol-down",
    },
    CommandSpec {
        id: "audio.mute",
        label: "Silenciar audio",
        description: "Alternar silencio del dispositivo de salida",
        default_shortcut: Some("XF86AudioMute"),
        exec: "rx-audio --toggle-mute",
    },
    CommandSpec {
        id: "clip.open",
        label: "Historial del portapapeles",
        description: "Abrir selector de portapapeles (rx-clip)",
        default_shortcut: Some("Meta+V"),
        exec: "rx-clip",
    },
    CommandSpec {
        id: "tasks.open",
        label: "Monitor de procesos",
        description: "Abrir visor de tareas y recursos (rx-tasks)",
        default_shortcut: Some("Ctrl+Shift+Escape"),
        exec: "rx-tasks",
    },
    CommandSpec {
        id: "calc.open",
        label: "Calculadora",
        description: "Abrir calculadora nativa (rx-calc)",
        default_shortcut: None,
        exec: "rx-calc",
    },
    CommandSpec {
        id: "leave.open",
        label: "Salir / Energía",
        description: "Cerrar sesión, suspender, reiniciar o apagar",
        default_shortcut: Some("Ctrl+Alt+Delete"),
        exec: "rx-leave",
    },
    CommandSpec {
        id: "session.lock",
        label: "Bloquear pantalla",
        description: "Bloquear la sesión activa",
        default_shortcut: Some("Meta+L"),
        exec: "rx-dm",
    },
    CommandSpec {
        id: "config.open",
        label: "Editor de tema y config.toml",
        description: "Inspeccionar configuración y previsualizar tema",
        default_shortcut: None,
        exec: "rx-config",
    },
    CommandSpec {
        id: "about.open",
        label: "Acerca de ArenaDE",
        description: "Información del entorno y versión",
        default_shortcut: None,
        exec: "rx-about",
    },
];

/// Looks up a command in [`DESKTOP_COMMANDS`] by its canonical `id`.
#[must_use]
pub fn find_command(id: &str) -> Option<&'static CommandSpec> {
    let trimmed = id.trim();
    DESKTOP_COMMANDS.iter().find(|c| c.id == trimmed)
}

/// Resolves `"cmd:<id>"` or `"<id>"` to its underlying executable command line.
#[must_use]
pub fn resolve_command_exec(id_or_cmd: &str) -> Option<&'static str> {
    let trimmed = id_or_cmd.trim();
    let id = trimmed.strip_prefix("cmd:").unwrap_or(trimmed).trim();
    find_command(id).map(|c| c.exec)
}

fn shortcut_parts(combo: &str) -> (u8, Option<&str>) {
    let mut modifiers = 0;
    let mut key = None;
    for part in combo
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if ["ctrl", "control"]
            .iter()
            .any(|name| part.eq_ignore_ascii_case(name))
        {
            modifiers |= 1;
        } else if ["alt", "opt", "option"]
            .iter()
            .any(|name| part.eq_ignore_ascii_case(name))
        {
            modifiers |= 2;
        } else if part.eq_ignore_ascii_case("shift") {
            modifiers |= 4;
        } else if ["super", "meta", "win", "cmd", "command"]
            .iter()
            .any(|name| part.eq_ignore_ascii_case(name))
        {
            modifiers |= 8;
        } else {
            key = Some(part);
        }
    }
    (modifiers, key)
}

/// Compares shortcut aliases, modifier order and key case without heap allocation.
#[must_use]
pub fn shortcut_combos_equal(left: &str, right: &str) -> bool {
    let (left_modifiers, left_key) = shortcut_parts(left);
    let (right_modifiers, right_key) = shortcut_parts(right);
    left_modifiers == right_modifiers
        && match (left_key, right_key) {
            (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
            (None, None) => true,
            _ => false,
        }
}

/// Normalizes a shortcut combo (e.g. `"Control+Shift+t"` -> `"ctrl+shift+t"`).
#[must_use]
pub fn normalize_shortcut_combo(combo: &str) -> String {
    let (modifiers, key) = shortcut_parts(combo);
    let mut result = String::with_capacity(combo.len());
    for (bit, name) in [(1, "ctrl"), (2, "alt"), (4, "shift"), (8, "super")] {
        if modifiers & bit != 0 {
            if !result.is_empty() {
                result.push('+');
            }
            result.push_str(name);
        }
    }
    if let Some(key) = key {
        if !result.is_empty() {
            result.push('+');
        }
        result.extend(key.chars().map(|ch| ch.to_ascii_lowercase()));
    }
    result
}

/// Detects duplicate shortcut combos after normalization, returning `(combo, target_a, target_b)`.
#[must_use]
pub fn find_shortcut_conflicts<'a, I>(entries: I) -> Vec<(String, String, String)>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut conflicts = Vec::new();
    for (combo, target) in entries {
        let norm = normalize_shortcut_combo(combo);
        if norm.is_empty() {
            continue;
        }
        if let Some((_, first_target)) = seen.iter().find(|(c, _)| *c == norm) {
            conflicts.push((norm, first_target.clone(), target.to_string()));
        } else {
            seen.push((norm, target.to_string()));
        }
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_comparison_matches_normalization_without_allocating_strings() {
        for (left, right, equal) in [
            ("Control+Shift+T", "shift+ctrl+t", true),
            ("Meta+XF86AudioMute", "SUPER+xf86audiomute", true),
            ("Ctrl+T", "Ctrl+Shift+T", false),
            ("Control+T", "Alt+T", false),
            ("Meta", "Super", true),
        ] {
            assert_eq!(shortcut_combos_equal(left, right), equal);
            assert_eq!(
                normalize_shortcut_combo(left) == normalize_shortcut_combo(right),
                equal
            );
        }
    }

    #[test]
    fn desktop_commands_have_unique_ids_and_no_default_shortcut_collisions() {
        for (i, a) in DESKTOP_COMMANDS.iter().enumerate() {
            assert!(!a.id.is_empty());
            assert!(!a.exec.is_empty());
            for b in &DESKTOP_COMMANDS[i + 1..] {
                assert_ne!(a.id, b.id, "duplicate command id: {}", a.id);
            }
        }
        let defaults = DESKTOP_COMMANDS
            .iter()
            .filter_map(|c| c.default_shortcut.map(|s| (s, c.id)));
        let conflicts = find_shortcut_conflicts(defaults);
        assert!(
            conflicts.is_empty(),
            "unexpected default shortcut conflicts: {conflicts:?}"
        );
        assert_eq!(resolve_command_exec("cmd:shot.area"), Some("rx-shot"));
        assert_eq!(resolve_command_exec("session.lock"), Some("rx-dm"));
    }

    #[test]
    fn find_shortcut_conflicts_detects_case_and_alias_duplicates() {
        let pairs = [
            ("Control+Shift+T", "rx-terminal"),
            ("Shift+Ctrl+t", "kitty"),
            ("Meta+L", "rx-dm"),
        ];
        let conflicts = find_shortcut_conflicts(pairs);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].0, "ctrl+shift+t");
        assert_eq!(conflicts[0].1, "rx-terminal");
        assert_eq!(conflicts[0].2, "kitty");
    }
}
