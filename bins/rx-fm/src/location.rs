use std::io::Write;
use std::process::{Command, Stdio};

use core_arena::InlineStr;
use core_ui::{InputState, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect};

use crate::theme_win11::{draw_input_box_fluent, FmPalette};

/// Persistent, bounded UTF-8 location editor. Indices count characters.
pub(crate) struct LocationBar {
    pub value: InlineStr<4096>,
    pub focused: bool,
    cursor: usize,
    anchor: usize,
    offset: usize,
    rect: UiRect,
    cell: f32,
    dragging: bool,
}

impl Default for LocationBar {
    fn default() -> Self {
        Self {
            value: InlineStr::new(),
            focused: false,
            cursor: 0,
            anchor: 0,
            offset: 0,
            rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
            cell: 8.0,
            dragging: false,
        }
    }
}

impl LocationBar {
    pub fn set_rect_for_hit(&mut self, rect: UiRect) {
        self.rect = rect;
    }

    pub fn activate_with_cwd(&mut self, cwd: &str) {
        self.value = InlineStr::from_str_truncate(cwd);
        self.cursor = self.value.as_str().chars().count();
        self.anchor = 0;
        self.offset = 0;
        self.focused = true;
        self.dragging = false;
    }

    fn byte(&self, index: usize) -> usize {
        self.value
            .as_str()
            .char_indices()
            .nth(index)
            .map_or(self.value.len(), |(i, _)| i)
    }

    fn replace(&mut self, text: &str) {
        let start = self.cursor.min(self.anchor);
        let end = self.cursor.max(self.anchor);
        let mut next = InlineStr::<4096>::new();
        next.push_str_truncate(&self.value.as_str()[..self.byte(start)]);
        let tail = &self.value.as_str()[self.byte(end)..];
        let available = 4096 - next.len() - tail.len();
        let mut used = 0;
        let mut count = 0;
        for ch in text.chars().filter(|c| !c.is_control()) {
            if used + ch.len_utf8() > available {
                break;
            }
            next.push_char(ch);
            used += ch.len_utf8();
            count += 1;
        }
        next.push_str_truncate(tail);
        self.value = next;
        self.cursor = start + count;
        self.anchor = self.cursor;
        self.offset = 0;
    }

    fn hit(&self, x: f32) -> usize {
        (self.offset + ((x - self.rect.x - 8.0) / self.cell).round().max(0.0) as usize)
            .min(self.value.as_str().chars().count())
    }

    pub fn update(&mut self, input: &InputState, cwd: &str) -> bool {
        let shortcut = input.captured_shortcut.as_str();
        let activate = matches!(shortcut, "Control+L" | "Alt+D");
        let clicked = input.pointer_just_pressed
            && self.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        // Breadcrumbs own pointer activation while the editor is inactive.
        // Only their empty-space hit target may call activate_with_cwd.
        if activate {
            self.activate_with_cwd(cwd);
            return true;
        }
        if !self.focused {
            return false;
        }
        if input.pointer_just_pressed {
            if !clicked {
                self.focused = false;
                return false;
            }
            self.cursor = self.hit(input.pointer_pos.0);
            if !input.mod_shift {
                self.anchor = self.cursor;
            }
            self.dragging = true;
        }
        if self.dragging && input.pointer_pressed {
            self.cursor = self.hit(input.pointer_pos.0);
        }
        if !input.pointer_pressed {
            self.dragging = false;
        }
        if input.key_escape || input.focus_lost {
            self.focused = false;
            return true;
        }
        match shortcut {
            "Control+A" => {
                self.anchor = 0;
                self.cursor = self.value.as_str().chars().count();
            }
            "Control+C" | "Control+X" => {
                if self.cursor != self.anchor {
                    let selected = &self.value.as_str()[self.byte(self.cursor.min(self.anchor))
                        ..self.byte(self.cursor.max(self.anchor))];
                    if let Ok(mut child) = Command::new("wl-copy")
                        .arg("--type")
                        .arg("text/plain;charset=utf-8")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        let success = child
                            .stdin
                            .take()
                            .is_some_and(|mut stdin| stdin.write_all(selected.as_bytes()).is_ok());
                        if success
                            && child.wait().is_ok_and(|s| s.success())
                            && shortcut == "Control+X"
                        {
                            self.replace("");
                        }
                    }
                }
            }
            "Control+V" => {
                if let Ok(out) = Command::new("wl-paste")
                    .args(["--no-newline", "--type", "text"])
                    .output()
                {
                    if out.status.success() {
                        if let Ok(s) = std::str::from_utf8(&out.stdout) {
                            self.replace(s);
                        }
                    }
                }
            }
            _ => {
                if input.key_left {
                    self.cursor = if !input.mod_shift && self.cursor != self.anchor {
                        self.cursor.min(self.anchor)
                    } else {
                        self.cursor.saturating_sub(1)
                    };
                } else if input.key_right {
                    self.cursor = if !input.mod_shift && self.cursor != self.anchor {
                        self.cursor.max(self.anchor)
                    } else {
                        (self.cursor + 1).min(self.value.as_str().chars().count())
                    };
                } else if matches!(shortcut, "Home" | "Shift+Home" | "Control+Home") {
                    self.cursor = 0;
                } else if matches!(shortcut, "End" | "Shift+End" | "Control+End") {
                    self.cursor = self.value.as_str().chars().count();
                }
                if (input.key_left
                    || input.key_right
                    || shortcut.ends_with("Home")
                    || shortcut.ends_with("End"))
                    && !input.mod_shift
                {
                    self.anchor = self.cursor;
                }
                if input.key_backspace || input.key_delete {
                    if self.cursor == self.anchor {
                        if input.key_backspace {
                            self.anchor = self.cursor.saturating_sub(1);
                        } else {
                            self.anchor =
                                (self.cursor + 1).min(self.value.as_str().chars().count());
                        }
                    }
                    self.replace("");
                }
                if !input.mod_ctrl && !input.mod_alt && !input.typed_text.is_empty() {
                    self.replace(input.typed_text.as_str());
                }
            }
        }
        true
    }

    pub fn draw_fluent(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        palette: &FmPalette,
        rect: UiRect,
        cwd: &str,
    ) {
        self.rect = rect;
        let font_sz = (theme.font_size - 1.5).clamp(11.0, 14.0);
        self.cell = font_sz * 0.65;
        let bg = if self.focused {
            palette.input_bg_focused
        } else {
            palette.input_bg
        };
        draw_input_box_fluent(
            canvas,
            rect,
            6.0,
            bg,
            palette.border_subtle,
            self.focused,
            palette.accent,
        );
        let cols = ((rect.w - 20.0) / self.cell).max(1.0) as usize;
        if self.focused {
            if self.cursor < self.offset {
                self.offset = self.cursor;
            }
            if self.cursor >= self.offset + cols {
                self.offset = self.cursor + 1 - cols;
            }
        } else {
            self.offset = 0;
        }
        let value = if self.focused {
            self.value.as_str()
        } else {
            cwd
        };
        for (i, ch) in value.chars().enumerate().skip(self.offset).take(cols) {
            let cell = UiRect::new(
                rect.x + 10.0 + (i - self.offset) as f32 * self.cell,
                rect.y + 2.0,
                self.cell,
                rect.h - 4.0,
            );
            let selected = self.focused
                && i >= self.cursor.min(self.anchor)
                && i < self.cursor.max(self.anchor);
            if selected {
                canvas.fill_rect(cell, palette.accent);
            }
            let mut buf = [0; 4];
            canvas.draw_text_mono(
                text,
                ch.encode_utf8(&mut buf),
                cell,
                if selected {
                    palette.text_on_accent
                } else {
                    palette.text_primary
                },
                font_sz,
                theme.line_height,
                TextAlign::Center,
            );
        }
        if self.focused {
            let x = rect.x + 10.0 + (self.cursor - self.offset) as f32 * self.cell;
            canvas.fill_rect(
                UiRect::new(x, rect.y + 6.0, 1.5, rect.h - 12.0),
                palette.text_primary,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_editor_leaves_pointer_clicks_to_breadcrumbs() {
        let mut bar = LocationBar::default();
        bar.set_rect_for_hit(UiRect::new(0.0, 0.0, 400.0, 32.0));
        let mut input = InputState {
            pointer_pos: (80.0, 16.0),
            pointer_just_pressed: true,
            pointer_pressed: true,
            ..InputState::default()
        };
        assert!(!bar.update(&input, "/tmp/parent/child"));
        assert!(!bar.focused);
        input.pointer_just_pressed = false;
        input.pointer_pressed = false;
        input.pointer_just_released = true;
        assert!(!bar.update(&input, "/tmp/parent/child"));
        assert!(!bar.focused);

        // Empty-space activation still opens the editor with the full path selected.
        bar.activate_with_cwd("/tmp/parent/child");
        assert!(bar.focused);
        assert_eq!(bar.value.as_str(), "/tmp/parent/child");
        assert_eq!(bar.anchor, 0);
        assert_eq!(bar.cursor, bar.value.len());
    }

    #[test]
    fn editing_preserves_utf8_and_replaces_selection() {
        let mut bar = LocationBar::default();
        let mut input = InputState {
            captured_shortcut: InlineStr::from_str_truncate("Control+L"),
            ..InputState::default()
        };
        assert!(bar.update(&input, "/tmp/ñ"));
        input.captured_shortcut.clear();
        bar.offset = 4;
        input.typed_text = InlineStr::from_str_truncate("/á");
        bar.update(&input, "/tmp/ñ");
        assert_eq!(bar.value.as_str(), "/á");
        assert_eq!(bar.offset, 0);
        input.typed_text.clear();
        input.key_backspace = true;
        bar.update(&input, "");
        assert_eq!(bar.value.as_str(), "/");
        assert!(bar.focused);
    }
}
