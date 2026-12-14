#![forbid(unsafe_code)]

use core_arena::InlineStr;

use crate::{ColorRgba, Theme};

#[derive(Clone, Copy)]
pub enum LockColor {
    Card,
    User,
    Password,
    Cancel,
    Submit,
    CardText,
    ButtonText,
    Error,
    Selection,
    Bar,
    BarText,
    BarButton,
    Menu,
    Background,
}

impl LockColor {
    pub const ALL: [Self; 14] = [
        Self::Card,
        Self::User,
        Self::Password,
        Self::Cancel,
        Self::Submit,
        Self::CardText,
        Self::ButtonText,
        Self::Error,
        Self::Selection,
        Self::Bar,
        Self::BarText,
        Self::BarButton,
        Self::Menu,
        Self::Background,
    ];

    fn details(self) -> (&'static str, &'static str, Option<ColorRgba>) {
        match self {
            Self::Card => ("lock_panel", "Panel de desbloqueo", None),
            Self::User => (
                "lock_user",
                "Campo de usuario",
                Some(ColorRgba::rgba(42, 48, 59, 255)),
            ),
            Self::Password => (
                "lock_password",
                "Campo de contraseña",
                Some(ColorRgba::rgba(42, 48, 59, 255)),
            ),
            Self::Cancel => (
                "lock_cancel",
                "Botón Cancelar",
                Some(ColorRgba::rgba(45, 51, 63, 255)),
            ),
            Self::Submit => (
                "lock_submit",
                "Botón Desbloquear",
                Some(ColorRgba::rgba(37, 99, 235, 255)),
            ),
            Self::CardText => (
                "lock_text",
                "Texto de los campos",
                Some(ColorRgba::rgba(240, 244, 250, 255)),
            ),
            Self::ButtonText => (
                "lock_button_text",
                "Texto de los botones",
                Some(ColorRgba::rgba(255, 255, 255, 255)),
            ),
            Self::Error => (
                "lock_error",
                "Mensaje de error",
                Some(ColorRgba::rgba(255, 110, 110, 255)),
            ),
            Self::Selection => (
                "lock_selection",
                "Selección de contraseña",
                Some(ColorRgba::rgba(36, 83, 155, 255)),
            ),
            Self::Bar => (
                "lock_bar",
                "Barra superior",
                Some(ColorRgba::rgba(20, 23, 28, 235)),
            ),
            Self::BarText => (
                "lock_bar_text",
                "Texto e iconos superiores",
                Some(ColorRgba::rgba(210, 216, 226, 255)),
            ),
            Self::BarButton => (
                "lock_bar_button",
                "Botones superiores",
                Some(ColorRgba::rgba(45, 55, 72, 255)),
            ),
            Self::Menu => (
                "lock_menu",
                "Menús superiores",
                Some(ColorRgba::rgba(27, 31, 39, 245)),
            ),
            Self::Background => (
                "lock_background",
                "Color del fondo",
                Some(ColorRgba::rgba(5, 7, 14, 255)),
            ),
        }
    }

    pub fn label(self) -> &'static str {
        self.details().1
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LockBackground {
    Static,
    #[default]
    Stars,
    Gif,
}

impl LockBackground {
    pub const ALL: [Self; 3] = [Self::Static, Self::Stars, Self::Gif];

    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Estático",
            Self::Stars => "Estrellas en movimiento",
            Self::Gif => "GIF animado",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Stars => "stars",
            Self::Gif => "gif",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockAppearance {
    pub logo: InlineStr<512>,
    pub image: InlineStr<512>,
    pub background: LockBackground,
    colors: [Option<ColorRgba>; LockColor::ALL.len()],
}

impl LockAppearance {
    pub fn color(&self, entry: LockColor, theme: &Theme) -> ColorRgba {
        self.colors[entry as usize]
            .or(entry.details().2)
            .unwrap_or(ColorRgba {
                a: 204,
                ..theme.bg_panel
            })
    }

    pub fn set_color(&mut self, entry: LockColor, color: Option<ColorRgba>) {
        self.colors[entry as usize] = color;
    }

    pub(crate) fn parse_setting(&mut self, key: &str, value: &str) {
        match key {
            "lock_logo" => self.logo = parse_path(value),
            "lock_image" => self.image = parse_path(value),
            "lock_background_mode" => {
                self.background = LockBackground::ALL
                    .into_iter()
                    .find(|mode| mode.key() == value)
                    .unwrap_or_default();
            }
            _ => {
                if let Some(entry) = LockColor::ALL
                    .into_iter()
                    .find(|entry| entry.details().0 == key)
                {
                    let value = value.trim_start_matches('#');
                    if value.len() == 8 {
                        if let Ok(number) = u32::from_str_radix(value, 16) {
                            let [r, g, b, a] = number.to_be_bytes();
                            self.set_color(entry, Some(ColorRgba::rgba(r, g, b, a)));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn write_settings(&self, out: &mut String) {
        use std::fmt::Write as _;

        let _ = writeln!(out, "[lock_appearance]");
        let _ = writeln!(out, "lock_background_mode = \"{}\"", self.background.key());
        write_path(out, "lock_logo", self.logo.as_str());
        write_path(out, "lock_image", self.image.as_str());
        for entry in LockColor::ALL {
            if let Some(ColorRgba { r, g, b, a }) = self.colors[entry as usize] {
                let _ = writeln!(
                    out,
                    "{} = \"#{r:02x}{g:02x}{b:02x}{a:02x}\"",
                    entry.details().0
                );
            }
        }
        out.push('\n');
    }
}

fn parse_path(value: &str) -> InlineStr<512> {
    let mut out = InlineStr::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        let ch = if ch == '\\' {
            match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some(next @ ('"' | '\\')) => next,
                Some(next) => {
                    out.push_char('\\');
                    next
                }
                None => '\\',
            }
        } else {
            ch
        };
        if !out.push_char(ch) {
            break;
        }
    }
    out
}

fn write_path(out: &mut String, key: &str, path: &str) {
    out.push_str(key);
    out.push_str(" = \"");
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push_str("\"\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ArenaConfig;

    #[test]
    fn lock_appearance_preserves_colors_alpha_and_paths() {
        let mut cfg = ArenaConfig::default();
        let lock = &mut cfg.lock_appearance;
        lock.background = LockBackground::Gif;
        lock.logo = InlineStr::from_str_truncate("/tmp/a\"#b/c\\d.png");
        lock.image = InlineStr::from_str_truncate("/tmp/animated.gif");
        lock.set_color(LockColor::Password, Some(ColorRgba::rgba(40, 70, 90, 127)));

        let parsed = ArenaConfig::parse_toml(&cfg.to_toml_string());
        assert_eq!(parsed.lock_appearance, cfg.lock_appearance);
        assert_eq!(
            parsed.lock_appearance.color(LockColor::Card, &parsed.theme),
            ColorRgba {
                a: 204,
                ..parsed.theme.bg_panel
            }
        );
    }
}
