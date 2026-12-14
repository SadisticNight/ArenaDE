#![forbid(unsafe_code)]

use super::{InputState, Keysym};

use super::chrome::MenuAction;

use MenuAction::*;

const DEFAULTS: &[(&str, MenuAction, &str)] = &[
    ("new_window", NewWindow, "Ctrl+Shift+N"),
    ("new_tab", NewTab, "Ctrl+Shift+T"),
    ("new_tab_profile_0", NewTabProfile(0), "Ctrl+Shift+1"),
    ("new_tab_profile_1", NewTabProfile(1), "Ctrl+Shift+2"),
    ("new_tab_profile_2", NewTabProfile(2), "Ctrl+Shift+3"),
    ("new_tab_profile_3", NewTabProfile(3), "Ctrl+Shift+4"),
    ("new_tab_profile_4", NewTabProfile(4), "Ctrl+Shift+5"),
    ("new_tab_profile_5", NewTabProfile(5), "Ctrl+Shift+6"),
    ("new_tab_profile_6", NewTabProfile(6), "Ctrl+Shift+7"),
    ("new_tab_profile_7", NewTabProfile(7), "Ctrl+Shift+8"),
    ("new_tab_profile_8", NewTabProfile(8), "Ctrl+Shift+9"),
    ("duplicate_tab", DuplicateTab, "Ctrl+Shift+D"),
    ("close_tab", CloseTab, ""),
    ("close_pane", CollapsePane, "Ctrl+Shift+W"),
    ("quit", Quit, "Ctrl+Shift+Q"),
    ("reload_config", ReloadConfig, "Ctrl+Shift+F5"),
    ("open_settings", OpenSettings, "Ctrl+comma"),
    ("open_settings_json", OpenSettingsJson, "Ctrl+Shift+comma"),
    ("command_palette", ToggleCommandPalette, "Ctrl+Shift+P"),
    ("split_auto", SplitAuto, "Alt+Shift+D"),
    (
        "split_vertical",
        SplitVertical,
        "Alt+Shift+plus, Alt+Shift+equal, Alt+Shift+KP_Add, Ctrl+Shift+E",
    ),
    (
        "split_horizontal",
        SplitHorizontal,
        "Alt+Shift+minus, Alt+Shift+underscore, Alt+Shift+KP_Subtract, Ctrl+Shift+O",
    ),
    ("reset_dividers", ResetDividers, ""),
    ("next_pane", NextPane, ""),
    ("prev_pane", PrevPane, "Ctrl+Alt+Left"),
    ("focus_left", FocusLeft, "Alt+Left"),
    ("focus_right", FocusRight, "Alt+Right"),
    ("focus_up", FocusUp, "Alt+Up"),
    ("focus_down", FocusDown, "Alt+Down"),
    (
        "resize_left",
        ResizePane(super::layout_tree::MoveDir::Left),
        "Alt+Shift+Left",
    ),
    (
        "resize_right",
        ResizePane(super::layout_tree::MoveDir::Right),
        "Alt+Shift+Right",
    ),
    (
        "resize_up",
        ResizePane(super::layout_tree::MoveDir::Up),
        "Alt+Shift+Up",
    ),
    (
        "resize_down",
        ResizePane(super::layout_tree::MoveDir::Down),
        "Alt+Shift+Down",
    ),
    ("next_tab", NextTab, "Ctrl+Tab, Ctrl+PageDown"),
    ("prev_tab", PrevTab, "Ctrl+Shift+Tab, Ctrl+PageUp"),
    ("tab_1", SelectTab(0), "Ctrl+Alt+1, Alt+1"),
    ("tab_2", SelectTab(1), "Ctrl+Alt+2, Alt+2"),
    ("tab_3", SelectTab(2), "Ctrl+Alt+3, Alt+3"),
    ("tab_4", SelectTab(3), "Ctrl+Alt+4, Alt+4"),
    ("tab_5", SelectTab(4), "Ctrl+Alt+5, Alt+5"),
    ("tab_6", SelectTab(5), "Ctrl+Alt+6, Alt+6"),
    ("tab_7", SelectTab(6), "Ctrl+Alt+7, Alt+7"),
    ("tab_8", SelectTab(7), "Ctrl+Alt+8, Alt+8"),
    ("tab_9", SelectTab(8), "Ctrl+Alt+9, Alt+9"),
    (
        "clear_terminal",
        ClearTerminal,
        "Ctrl+Shift+K, Ctrl+Shift+L",
    ),
    ("copy", Copy, "Ctrl+Shift+C, Ctrl+Insert"),
    ("paste", Paste, "Ctrl+Shift+V, Shift+Insert"),
    ("select_all", SelectAll, "Ctrl+Shift+A"),
    ("find", Find, "Ctrl+Shift+F"),
    ("prev_prompt", PrevPrompt, "Ctrl+Shift+Z"),
    ("next_prompt", NextPrompt, "Ctrl+Shift+X"),
    ("scroll_up", ScrollUp, "Ctrl+Shift+Up"),
    ("scroll_down", ScrollDown, "Ctrl+Shift+Down"),
    (
        "scroll_up_page",
        ScrollUpPage,
        "Shift+PageUp, Ctrl+Shift+PageUp",
    ),
    (
        "scroll_down_page",
        ScrollDownPage,
        "Shift+PageDown, Ctrl+Shift+PageDown",
    ),
    ("scroll_to_top", ScrollToTop, "Ctrl+Shift+Home"),
    ("scroll_to_bottom", ScrollToBottom, "Ctrl+Shift+End"),
    (
        "zoom_in",
        ZoomIn,
        "Ctrl+equal, Ctrl+plus, Ctrl+Shift+plus, Ctrl+KP_Add, Ctrl+Shift+equal",
    ),
    ("zoom_out", ZoomOut, "Ctrl+minus, Ctrl+KP_Subtract"),
    ("reset_zoom", ResetZoom, "Ctrl+0, Ctrl+KP_0"),
    ("switch_theme", SwitchTheme, "Ctrl+Shift+F6"),
    ("switch_language", SwitchLanguage, "Ctrl+Shift+F7"),
    ("toggle_acrylic", ToggleAcrylic, ""),
    ("toggle_fullscreen", ToggleFullscreen, "F11, Alt+Return"),
    ("show_shortcuts", ShowShortcuts, ""),
    ("show_about", ShowAbout, ""),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    key: Keysym,
    modifiers: u8,
}

impl Chord {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.rsplit('+').map(str::trim);
        let key = parts.next()?;
        let lower = key.to_ascii_lowercase();
        let key = match lower.as_str() {
            "left" => Keysym::Left,
            "right" => Keysym::Right,
            "up" => Keysym::Up,
            "down" => Keysym::Down,
            "pageup" | "page_up" | "prior" => Keysym::Prior,
            "pagedown" | "page_down" | "next" => Keysym::Next,
            "home" => Keysym::Home,
            "end" => Keysym::End,
            "tab" => Keysym::Tab,
            "enter" | "return" => Keysym::Return,
            "escape" | "esc" => Keysym::Escape,
            "backspace" => Keysym::BackSpace,
            "insert" => Keysym::Insert,
            "delete" => Keysym::Delete,
            "space" => Keysym::space,
            "plus" => Keysym::plus,
            "equal" => Keysym::equal,
            "minus" => Keysym::minus,
            "underscore" => Keysym::underscore,
            "comma" => Keysym::comma,
            "kp_add" => Keysym::KP_Add,
            "kp_subtract" => Keysym::KP_Subtract,
            "kp_0" => Keysym::KP_0,
            _ if lower.starts_with('f') && lower.len() > 1 => {
                let n = lower[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=35).contains(n))?;
                Keysym::new(Keysym::F1.raw() + n - 1)
            }
            _ => {
                let mut chars = lower.chars();
                let ch = chars.next()?;
                if chars.next().is_some() || !ch.is_ascii_graphic() {
                    return None;
                }
                Keysym::new(u32::from(ch))
            }
        };

        let mut modifiers = 0;
        for part in parts {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => 1,
                "shift" => 2,
                "alt" | "opt" | "option" => 4,
                "super" | "cmd" | "command" => 8,
                _ => return None,
            };
            if modifiers & bit != 0 {
                return None;
            }
            modifiers |= bit;
        }
        Some(Self { key, modifiers })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shortcuts {
    bindings: [Option<(Chord, MenuAction)>; 96],
}

impl Default for Shortcuts {
    fn default() -> Self {
        let mut result = Self {
            bindings: [None; 96],
        };
        for &(name, action, defaults) in DEFAULTS {
            if !defaults.is_empty() {
                result
                    .replace(name, action, defaults)
                    .expect("valid default shortcut");
            }
        }
        result
    }
}

impl Shortcuts {
    pub fn configure(&mut self, name: &str, value: &str) -> Result<(), String> {
        let action = DEFAULTS
            .iter()
            .find(|entry| entry.0 == name)
            .map(|entry| entry.1)
            .ok_or_else(|| format!("Acción desconocida: {name}"))?;
        self.replace(name, action, value)
    }

    pub fn bind_chord(&mut self, combo: &str, action: MenuAction) -> Result<(), String> {
        let chord =
            Chord::parse(combo.trim()).ok_or_else(|| format!("map: atajo inválido {combo:?}"))?;
        let index = self
            .bindings
            .iter()
            .position(|slot| slot.is_some_and(|(key, _)| key == chord))
            .or_else(|| self.bindings.iter().position(Option::is_none))
            .ok_or_else(|| "terminal.conf admite hasta 96 atajos".to_string())?;
        self.bindings[index] = Some((chord, action));
        Ok(())
    }

    fn replace(&mut self, name: &str, action: MenuAction, value: &str) -> Result<(), String> {
        for slot in &mut self.bindings {
            if slot.is_some_and(|(_, bound)| bound == action) {
                *slot = None;
            }
        }
        if value == "none" {
            return Ok(());
        }
        for value in value.split(',') {
            let chord = Chord::parse(value.trim())
                .ok_or_else(|| format!("bind.{name}: atajo inválido {value:?}"))?;
            let index = self
                .bindings
                .iter()
                .position(|slot| slot.is_some_and(|(key, _)| key == chord))
                .or_else(|| self.bindings.iter().position(Option::is_none))
                .ok_or_else(|| "terminal.conf admite hasta 96 atajos".to_string())?;
            self.bindings[index] = Some((chord, action));
        }
        Ok(())
    }

    pub fn action(&self, key: Keysym, input: &InputState) -> Option<MenuAction> {
        let key = match key {
            Keysym::ISO_Left_Tab => Keysym::Tab,
            _ if (u32::from(b'A')..=u32::from(b'Z')).contains(&key.raw()) => {
                Keysym::new(key.raw() + 32)
            }
            _ => key,
        };
        let modifiers = u8::from(input.mod_ctrl)
            | (u8::from(input.mod_shift) << 1)
            | (u8::from(input.mod_alt) << 2)
            | (u8::from(input.mod_super) << 3);
        self.bindings
            .iter()
            .flatten()
            .find_map(|&(chord, action)| (chord == Chord { key, modifiers }).then_some(action))
    }
}
