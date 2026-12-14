#![forbid(unsafe_code)]

//! Windows Terminal-style Command Palette (`Ctrl+Shift+P`) with fuzzy search,
//! key-chord pill badges, and `>` command-line mode (`> split-pane -H`, `> new-tab`, etc.).

use core_arena::InlineStr;
use core_ui::{InputState, Language, SurfaceCanvas, TextAlign, TextEngine, UiRect};

use super::chrome::MenuAction;
use super::settings::{ProfileIcon, WtSettings};
use super::theme_wt::{draw_profile_icon, draw_wt_icon, WtIcon, WtPalette};

#[derive(Clone, Debug)]
pub(crate) struct PaletteCommand {
    pub label: InlineStr<64>,
    pub shortcut: InlineStr<24>,
    pub action: MenuAction,
    pub profile_icon: Option<ProfileIcon>,
    pub wt_icon: Option<WtIcon>,
}

#[derive(Default)]
pub(crate) struct CommandPaletteState {
    pub open: bool,
    pub query: InlineStr<128>,
    pub selected: usize,
    pub scroll: usize,
    pub commands: Vec<PaletteCommand>,
    pub filtered: Vec<usize>,
}

impl CommandPaletteState {
    pub fn open(&mut self, settings: &WtSettings) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.scroll = 0;
        self.rebuild_commands(settings);
        self.refilter();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
    }

    pub fn rebuild_commands(&mut self, settings: &WtSettings) {
        self.commands.clear();
        let es = matches!(settings.language, Language::Es);
        let items: &[(&str, &str, &str, MenuAction, Option<WtIcon>)] = &[
            (
                "Nueva pestaña",
                "New Tab",
                "Ctrl+Shift+T",
                MenuAction::NewTab,
                Some(WtIcon::Plus),
            ),
            (
                "Duplicar pestaña",
                "Duplicate Tab",
                "Ctrl+Shift+D",
                MenuAction::DuplicateTab,
                None,
            ),
            (
                "Dividir panel (automático)",
                "Split Pane (Auto)",
                "Alt+Shift+D",
                MenuAction::SplitAuto,
                Some(WtIcon::SplitRight),
            ),
            (
                "Dividir panel a la derecha",
                "Split Pane Right",
                "Alt+Shift++",
                MenuAction::SplitVertical,
                Some(WtIcon::SplitRight),
            ),
            (
                "Dividir panel abajo",
                "Split Pane Down",
                "Alt+Shift+-",
                MenuAction::SplitHorizontal,
                Some(WtIcon::SplitDown),
            ),
            (
                "Cerrar panel",
                "Close Pane",
                "Ctrl+Shift+W",
                MenuAction::CollapsePane,
                Some(WtIcon::Close),
            ),
            (
                "Cerrar pestaña",
                "Close Tab",
                "",
                MenuAction::CloseTab,
                Some(WtIcon::Close),
            ),
            (
                "Nueva ventana",
                "New Window",
                "Ctrl+Shift+N",
                MenuAction::NewWindow,
                None,
            ),
            (
                "Buscar",
                "Find",
                "Ctrl+Shift+F",
                MenuAction::Find,
                Some(WtIcon::Search),
            ),
            ("Copiar", "Copy", "Ctrl+Shift+C", MenuAction::Copy, None),
            ("Pegar", "Paste", "Ctrl+Shift+V", MenuAction::Paste, None),
            (
                "Seleccionar todo",
                "Select All",
                "Ctrl+Shift+A",
                MenuAction::SelectAll,
                None,
            ),
            (
                "Limpiar búfer",
                "Clear Buffer",
                "Ctrl+Shift+K",
                MenuAction::ClearTerminal,
                None,
            ),
            (
                "Configuración",
                "Open Settings",
                "Ctrl+,",
                MenuAction::OpenSettings,
                Some(WtIcon::SettingsGear),
            ),
            (
                "Abrir archivo settings.json",
                "Open Settings JSON",
                "Ctrl+Shift+,",
                MenuAction::OpenSettingsJson,
                Some(WtIcon::SettingsGear),
            ),
            (
                "Recargar configuración",
                "Reload Settings",
                "Ctrl+Shift+F5",
                MenuAction::ReloadConfig,
                None,
            ),
            (
                "Alternar tema (Oscuro / Claro)",
                "Toggle Theme (Dark / Light)",
                "Ctrl+Shift+F6",
                MenuAction::SwitchTheme,
                None,
            ),
            (
                "Alternar Acrylic",
                "Toggle Acrylic",
                "",
                MenuAction::ToggleAcrylic,
                None,
            ),
            (
                "Pantalla completa / Maximizar",
                "Toggle Fullscreen",
                "F11",
                MenuAction::ToggleFullscreen,
                None,
            ),
            (
                "Aumentar tamaño de fuente",
                "Increase Font Size",
                "Ctrl++",
                MenuAction::ZoomIn,
                None,
            ),
            (
                "Reducir tamaño de fuente",
                "Decrease Font Size",
                "Ctrl+-",
                MenuAction::ZoomOut,
                None,
            ),
            (
                "Restablecer tamaño de fuente",
                "Reset Font Size",
                "Ctrl+0",
                MenuAction::ResetZoom,
                None,
            ),
            (
                "Prompt anterior",
                "Previous Prompt",
                "Ctrl+Shift+Z",
                MenuAction::PrevPrompt,
                None,
            ),
            (
                "Prompt siguiente",
                "Next Prompt",
                "Ctrl+Shift+X",
                MenuAction::NextPrompt,
                None,
            ),
            (
                "Restablecer divisiones",
                "Reset Pane Dividers",
                "",
                MenuAction::ResetDividers,
                None,
            ),
            (
                "Acerca de rx-terminal",
                "About rx-terminal",
                "",
                MenuAction::ShowAbout,
                Some(WtIcon::Info),
            ),
        ];
        for &(es_lbl, en_lbl, sc, action, wt_icon) in items {
            self.commands.push(PaletteCommand {
                label: InlineStr::from_str_truncate(if es { es_lbl } else { en_lbl }),
                shortcut: InlineStr::from_str_truncate(sc),
                action,
                profile_icon: None,
                wt_icon,
            });
        }
        for (idx, profile) in settings.visible_profiles().take(9) {
            let mut label = InlineStr::<64>::new();
            label.push_str_truncate(if es { "Nueva pestaña: " } else { "New Tab: " });
            label.push_str_truncate(profile.name.as_str());
            let mut sc = InlineStr::<24>::new();
            use std::fmt::Write as _;
            let _ = write!(sc, "Ctrl+Shift+{}", idx + 1);
            self.commands.push(PaletteCommand {
                label,
                shortcut: sc,
                action: MenuAction::NewTabProfile(idx),
                profile_icon: Some(profile.icon),
                wt_icon: None,
            });
        }
    }

    pub fn refilter(&mut self) {
        self.filtered.clear();
        let raw = self.query.as_str().trim();
        if raw.starts_with('>') {
            self.selected = 0;
            self.scroll = 0;
            return;
        }
        let mut scored: Vec<(i32, usize)> = Vec::new();
        for (idx, cmd) in self.commands.iter().enumerate() {
            if raw.is_empty() {
                scored.push((0, idx));
            } else if let Some(score) = fuzzy_score(raw, cmd.label.as_str()) {
                scored.push((score, idx));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.filtered.extend(scored.into_iter().map(|(_, i)| i));
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let cur = self.selected as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.selected = next;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + 10 {
            self.scroll = self.selected - 9;
        }
    }

    pub fn execute_selected(&mut self) -> Option<MenuAction> {
        let raw = self.query.as_str().trim();
        if let Some(cmd_text) = raw.strip_prefix('>') {
            let action = parse_wt_cmdline(cmd_text.trim());
            self.close();
            return action;
        }
        let cmd_idx = *self.filtered.get(self.selected)?;
        let action = self.commands.get(cmd_idx).map(|c| c.action);
        self.close();
        action
    }
}

pub(crate) fn parse_wt_cmdline(cmdline: &str) -> Option<MenuAction> {
    let mut parts = cmdline.split_whitespace();
    let cmd = parts.next()?.to_ascii_lowercase();
    match cmd.as_str() {
        "new-tab" | "nt" => Some(MenuAction::NewTab),
        "split-pane" | "sp" => {
            let mut axis = None;
            for arg in parts {
                match arg {
                    "-H" | "--horizontal" => axis = Some(MenuAction::SplitHorizontal),
                    "-V" | "--vertical" => axis = Some(MenuAction::SplitVertical),
                    _ => {}
                }
            }
            Some(axis.unwrap_or(MenuAction::SplitAuto))
        }
        "close-pane" => Some(MenuAction::CollapsePane),
        "close-tab" => Some(MenuAction::CloseTab),
        "duplicate-tab" | "dup" => Some(MenuAction::DuplicateTab),
        "focus-tab" | "ft" => {
            let n = parts.next().and_then(|s| s.parse::<usize>().ok())?;
            Some(MenuAction::SelectTab(n.saturating_sub(1)))
        }
        "settings" => Some(MenuAction::OpenSettings),
        "find" => Some(MenuAction::Find),
        "clear" => Some(MenuAction::ClearTerminal),
        _ => None,
    }
}

fn fuzzy_score(needle: &str, haystack: &str) -> Option<i32> {
    let n_lower = needle.to_ascii_lowercase();
    let h_lower = haystack.to_ascii_lowercase();
    if let Some(pos) = h_lower.find(&n_lower) {
        return Some(1000 - (pos as i32 * 4));
    }
    let mut score = 0i32;
    let mut h_chars = h_lower.char_indices().peekable();
    let mut prev_match = None;
    for nc in n_lower.chars() {
        let mut found = None;
        for (idx, hc) in h_chars.by_ref() {
            if hc == nc {
                found = Some(idx);
                break;
            }
        }
        let idx = found?;
        score += 10;
        if prev_match.is_some_and(|p| p + 1 == idx) {
            score += 15;
        }
        prev_match = Some(idx);
    }
    Some(score)
}

pub(crate) fn palette_rect(win_w: f32, win_h: f32, item_count: usize) -> UiRect {
    let w = 560.0_f32.min((win_w - 32.0).max(280.0));
    let rows = item_count.clamp(1, 10) as f32;
    let h = (56.0 + rows * 34.0 + 8.0).min((win_h - 64.0).max(120.0));
    let x = ((win_w - w) * 0.5).round();
    let y = 48.0;
    UiRect::new(x, y, w, h)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_command_palette(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    palette: &WtPalette,
    state: &CommandPaletteState,
    input: &InputState,
    win_w: f32,
    win_h: f32,
    lang: Language,
) -> (UiRect, Option<usize>) {
    let is_cmdline = state.query.as_str().trim_start().starts_with('>');
    let visible_count = if is_cmdline {
        1
    } else {
        state.filtered.len().min(10)
    };
    let rect = palette_rect(win_w, win_h, visible_count);

    canvas.draw_drop_shadow(rect, 8.0, 14.0, 110);
    canvas.fill_rounded_rect(rect, 8.0, palette.flyout_bg);
    canvas.stroke_rounded_rect(rect, 8.0, 1.0, palette.flyout_border);

    let input_r = UiRect::new(rect.x + 12.0, rect.y + 10.0, rect.w - 24.0, 34.0);
    canvas.fill_rounded_rect(input_r, 4.0, palette.control_bg);
    canvas.stroke_rounded_rect(input_r, 4.0, 1.0, palette.control_border);
    canvas.fill_rect(
        UiRect::new(
            input_r.x + 2.0,
            input_r.bottom() - 2.0,
            input_r.w - 4.0,
            2.0,
        ),
        palette.accent,
    );

    let placeholder = match lang {
        Language::Es => "Escriba un nombre de comando (o '>' para línea de comandos)...",
        Language::En => "Type a command name (or '>' for command-line mode)...",
        Language::Ia => "Scribe un nomine de commando...",
        Language::Eo => "Tajpu komandnomon...",
    };
    let (txt, fg) = if state.query.is_empty() {
        (placeholder, palette.text_muted)
    } else {
        (state.query.as_str(), palette.text_primary)
    };
    let in_txt_r = UiRect::new(input_r.x + 10.0, input_r.y, input_r.w - 20.0, input_r.h);
    canvas.draw_text_aligned_clipped(
        text,
        txt,
        in_txt_r,
        in_txt_r,
        fg,
        13.0,
        18.0,
        TextAlign::Left,
    );

    let mut hovered_row = None;
    let (px, py) = input.pointer_pos;

    if is_cmdline {
        let row_r = UiRect::new(rect.x + 8.0, rect.y + 52.0, rect.w - 16.0, 34.0);
        canvas.fill_rounded_rect(row_r, 4.0, palette.row_selected_bg);
        let hint = if matches!(lang, Language::Es) {
            "Ejecutar acción WT (ej: new-tab, split-pane -H, split-pane -V, focus-tab 1)"
        } else {
            "Execute WT action (e.g. new-tab, split-pane -H, split-pane -V, focus-tab 1)"
        };
        let hint_r = UiRect::new(row_r.x + 12.0, row_r.y, row_r.w - 24.0, row_r.h);
        canvas.draw_text_aligned_clipped(
            text,
            hint,
            hint_r,
            hint_r,
            palette.text_secondary,
            12.5,
            17.0,
            TextAlign::Left,
        );
        return (rect, hovered_row);
    }

    let mut ry = rect.y + 52.0;
    for (vis_idx, &cmd_idx) in state
        .filtered
        .iter()
        .skip(state.scroll)
        .take(10)
        .enumerate()
    {
        let list_idx = state.scroll + vis_idx;
        let cmd = &state.commands[cmd_idx];
        let row_r = UiRect::new(rect.x + 8.0, ry, rect.w - 16.0, 32.0);
        let hov = row_r.contains(px, py);
        if hov {
            hovered_row = Some(list_idx);
        }
        if list_idx == state.selected {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_selected_bg);
            canvas.fill_rect(
                UiRect::new(row_r.x + 1.0, row_r.y + 6.0, 3.0, row_r.h - 12.0),
                palette.accent,
            );
        } else if hov {
            canvas.fill_rounded_rect(row_r, 4.0, palette.row_hover_bg);
        }

        let icon_r = UiRect::new(row_r.x + 12.0, row_r.y + 8.0, 16.0, 16.0);
        if let Some(p_icon) = cmd.profile_icon {
            draw_profile_icon(canvas, p_icon, icon_r, palette.text_primary);
        } else if let Some(w_icon) = cmd.wt_icon {
            draw_wt_icon(canvas, w_icon, icon_r, palette.text_primary);
        }

        let label_r = UiRect::new(row_r.x + 36.0, row_r.y, row_r.w - 140.0, row_r.h);
        canvas.draw_text_aligned_clipped(
            text,
            cmd.label.as_str(),
            label_r,
            label_r,
            palette.text_primary,
            13.0,
            18.0,
            TextAlign::Left,
        );

        if !cmd.shortcut.is_empty() {
            let badge_w = ((cmd.shortcut.len() as f32) * 7.2 + 14.0).clamp(44.0, 118.0);
            let badge_r = UiRect::new(row_r.right() - badge_w - 8.0, row_r.y + 5.0, badge_w, 22.0);
            canvas.fill_rounded_rect(badge_r, 4.0, palette.key_badge_bg);
            canvas.stroke_rounded_rect(badge_r, 4.0, 1.0, palette.key_badge_border);
            canvas.draw_text_aligned(
                text,
                cmd.shortcut.as_str(),
                badge_r,
                palette.text_secondary,
                11.0,
                15.0,
                TextAlign::Center,
            );
        }
        ry += 34.0;
    }

    (rect, hovered_row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_filter_and_cmdline_parse() {
        let settings = WtSettings::default();
        let mut pal = CommandPaletteState::default();
        pal.open(&settings);
        assert!(!pal.commands.is_empty());
        pal.query = InlineStr::from_str_truncate("dividir");
        pal.refilter();
        assert!(!pal.filtered.is_empty());

        assert_eq!(parse_wt_cmdline("new-tab"), Some(MenuAction::NewTab));
        assert_eq!(
            parse_wt_cmdline("split-pane -H"),
            Some(MenuAction::SplitHorizontal)
        );
        assert_eq!(
            parse_wt_cmdline("split-pane -V"),
            Some(MenuAction::SplitVertical)
        );
        assert_eq!(
            parse_wt_cmdline("focus-tab 2"),
            Some(MenuAction::SelectTab(1))
        );
    }
}
