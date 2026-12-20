#![forbid(unsafe_code)]
use core_arena::{ArenaString, Bump, CycleArena, InlineStr};
use core_ui::{
    run_xdg_app, ArenaConfig, ButtonVariant, ButtonWidget, CheckboxWidget, InputState,
    LocalTimezone, SurfaceCanvas, TextEngine, TextInputWidget, Theme, UiRect, XdgAppHandler,
    XdgWindowConfig,
};
use std::fmt::Write;
use std::path::PathBuf;
const MONTHS: [&str; 12] = [
    "Enero",
    "Febrero",
    "Marzo",
    "Abril",
    "Mayo",
    "Junio",
    "Julio",
    "Agosto",
    "Septiembre",
    "Octubre",
    "Noviembre",
    "Diciembre",
];
const DAYS: [&str; 7] = [
    "Lunes",
    "Martes",
    "Miércoles",
    "Jueves",
    "Viernes",
    "Sábado",
    "Domingo",
];
const LABELS: [&str; 17] = [
    "Mostrar los segundos",
    "Rellenar la hora con ceros",
    "Usar formato de 12 horas",
    "Mostrar zona horaria",
    "Zona horaria arriba (desmarcado: abajo)",
    "Usar nombre personalizado de zona",
    "Mostrar fecha",
    "Fecha antes de la hora (desmarcado: después)",
    "Mostrar el año",
    "Mostrar el día de la semana",
    "Rellenar el día con ceros",
    "Nombres completos de meses y días de la semana",
    "Formato manual avanzado",
    "Rotar automáticamente cuando el panel esté vertical",
    "Mostrar números de semana en el calendario",
    "Mostrar descripciones emergentes",
    "Cambiar zona horaria con la rueda del ratón",
];
pub const SECONDS: usize = 0;
pub const PAD_HOUR: usize = 1;
pub const TWELVE: usize = 2;
pub const ZONE: usize = 3;
pub const ZONE_ABOVE: usize = 4;
pub const CUSTOM_NAME: usize = 5;
pub const DATE: usize = 6;
pub const DATE_BEFORE: usize = 7;
pub const YEAR: usize = 8;
pub const WEEKDAY: usize = 9;
pub const PAD_DAY: usize = 10;
pub const FULL: usize = 11;
pub const MANUAL: usize = 12;
pub const ROTATE: usize = 13;
pub const WEEKS: usize = 14;
pub const TOOLTIP: usize = 15;
pub const WHEEL: usize = 16;
#[derive(Clone, Debug, PartialEq)]
pub struct ClockConfig {
    pub flags: [bool; 17],
    pub pattern: InlineStr<128>,
    pub zones: [InlineStr<64>; 8],
    pub names: [InlineStr<64>; 8],
    pub len: usize,
    pub default: usize,
}
impl Default for ClockConfig {
    fn default() -> Self {
        let mut zones = [InlineStr::new(); 8];
        zones[0] = InlineStr::from_str_truncate("Local");
        Self {
            flags: [
                false, true, false, false, false, false, true, false, true, false, true, false,
                false, true, false, true, true,
            ],
            pattern: InlineStr::from_str_truncate("%H:%M:%S"),
            zones,
            names: [InlineStr::new(); 8],
            len: 1,
            default: 0,
        }
    }
}
fn valid_zone(s: &str) -> bool {
    s.len() < 64
        && !s.starts_with('/')
        && !s.split('/').any(|v| v == "..")
        && LocalTimezone::from_tz_env(s).is_some()
}
impl ClockConfig {
    pub fn path() -> Option<PathBuf> {
        Some(ArenaConfig::config_path()?.with_file_name("clock.conf"))
    }
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }
    fn parse(raw: &str) -> Self {
        let mut c = Self::default();
        for line in raw.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k {
                "flags" => {
                    for (i, f) in v.split(',').take(17).enumerate() {
                        c.flags[i] = f == "true"
                    }
                }
                "pattern" => c.pattern = InlineStr::from_str_truncate(v),
                "default" => c.default = v.parse().unwrap_or(0),
                "zones" => {
                    c.len = 0;
                    for z in v.split(';').take(8) {
                        if z == "Local" || valid_zone(z) {
                            c.zones[c.len] = InlineStr::from_str_truncate(z);
                            c.len += 1;
                        }
                    }
                }
                "names" => {
                    for (i, n) in v.split(';').take(8).enumerate() {
                        c.names[i] = InlineStr::from_str_truncate(n)
                    }
                }
                _ => {}
            }
        }
        if c.len == 0 {
            c.zones[0] = InlineStr::from_str_truncate("Local");
            c.len = 1;
        }
        c.default = c.default.min(c.len - 1);
        c
    }
    fn serialize(&self) -> String {
        let mut s = String::new();
        s.push_str("flags=");
        for (i, f) in self.flags.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{f}");
        }
        let _ = writeln!(
            s,
            "\npattern={}\ndefault={}",
            self.pattern.as_str(),
            self.default
        );
        for (k, values) in [("zones", &self.zones), ("names", &self.names)] {
            let _ = write!(s, "{k}=");
            for (i, v) in values[..self.len].iter().enumerate() {
                if i > 0 {
                    s.push(';');
                }
                s.push_str(v.as_str());
            }
            s.push('\n');
        }
        s
    }
    fn save(&self) -> bool {
        let Some(p) = Self::path() else { return false };
        let Some(parent) = p.parent() else {
            return false;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, self.serialize())
            .and_then(|()| std::fs::rename(tmp, p))
            .is_ok()
    }
    pub fn shows_seconds(&self) -> bool {
        if self.flags[MANUAL] {
            let p = self.pattern.as_str();
            ["%S", "%T", "%X", "%r", "%c", "%s"]
                .iter()
                .any(|token| p.contains(token))
        } else {
            self.flags[SECONDS]
        }
    }
    pub fn timezone(&self, i: usize) -> LocalTimezone {
        let z = self.zones[i.min(self.len - 1)].as_str();
        if z == "Local" {
            LocalTimezone::load_system()
        } else {
            LocalTimezone::from_tz_env(z).unwrap_or_default()
        }
    }
    pub fn label(&self, i: usize) -> &str {
        if self.flags[CUSTOM_NAME] && !self.names[i].is_empty() {
            self.names[i].as_str()
        } else {
            self.zones[i].as_str()
        }
    }
    pub fn time<'a>(&self, b: &'a Bump, tz: &LocalTimezone) -> &'a str {
        if self.flags[MANUAL] {
            return self.custom(b, tz);
        }
        let (h, m, s) = tz.now_local_hms();
        let hour = if self.flags[TWELVE] {
            (h + 11) % 12 + 1
        } else {
            h
        };
        let hs = if self.flags[PAD_HOUR] {
            CycleArena::alloc_fmt(b, format_args!("{hour:02}"))
        } else {
            CycleArena::alloc_fmt(b, format_args!("{hour}"))
        };
        let suffix = if self.flags[TWELVE] {
            if h < 12 {
                " AM"
            } else {
                " PM"
            }
        } else {
            ""
        };
        if self.flags[SECONDS] {
            CycleArena::alloc_fmt(b, format_args!("{hs}:{m:02}:{s:02}{suffix}"))
        } else {
            CycleArena::alloc_fmt(b, format_args!("{hs}:{m:02}{suffix}"))
        }
    }
    pub fn date_text<'a>(&self, b: &'a Bump, tz: &LocalTimezone) -> &'a str {
        let (y, m, d, wd) = tz.now_local_ymd();
        let day = if self.flags[PAD_DAY] {
            CycleArena::alloc_fmt(b, format_args!("{d:02}"))
        } else {
            CycleArena::alloc_fmt(b, format_args!("{d}"))
        };
        let weekday = if self.flags[WEEKDAY] {
            if self.flags[FULL] {
                DAYS[wd as usize]
            } else {
                &DAYS[wd as usize][..2]
            }
        } else {
            ""
        };
        let sep = if self.flags[WEEKDAY] { " " } else { "" };
        if self.flags[FULL] {
            let year = if self.flags[YEAR] {
                CycleArena::alloc_fmt(b, format_args!(" de {y}"))
            } else {
                ""
            };
            CycleArena::alloc_fmt(
                b,
                format_args!("{weekday}{sep}{day} de {}{year}", MONTHS[m as usize - 1]),
            )
        } else {
            let year = if self.flags[YEAR] {
                CycleArena::alloc_fmt(b, format_args!("/{y}"))
            } else {
                ""
            };
            CycleArena::alloc_fmt(b, format_args!("{weekday}{sep}{day}/{m:02}{year}"))
        }
    }
    fn custom<'a>(&self, b: &'a Bump, tz: &LocalTimezone) -> &'a str {
        let (h, m, s) = tz.now_local_hms();
        let (y, mo, d, wd) = tz.now_local_ymd();
        let mut out = ArenaString::new_in(b);
        let mut chars = self.pattern.as_str().chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                let _ = write!(out, "{c}");
                continue;
            }
            match chars.next() {
                Some('H') => {
                    let _ = write!(out, "{h:02}");
                }
                Some('I') => {
                    let _ = write!(out, "{:02}", (h + 11) % 12 + 1);
                }
                Some('M') => {
                    let _ = write!(out, "{m:02}");
                }
                Some('S') => {
                    let _ = write!(out, "{s:02}");
                }
                Some('p') => {
                    let _ = write!(out, "{}", if h < 12 { "AM" } else { "PM" });
                }
                Some('Y') => {
                    let _ = write!(out, "{y}");
                }
                Some('m') => {
                    let _ = write!(out, "{mo:02}");
                }
                Some('d') => {
                    let _ = write!(out, "{d:02}");
                }
                Some('A') => {
                    let _ = write!(out, "{}", DAYS[wd as usize]);
                }
                Some('B') => {
                    let _ = write!(out, "{}", MONTHS[mo as usize - 1]);
                }
                Some('%') => {
                    let _ = write!(out, "%");
                }
                Some(c) => {
                    let _ = write!(out, "%{c}");
                }
                None => {
                    let _ = write!(out, "%");
                }
            }
        }
        out.into_bump_str()
    }
}
struct Settings {
    cfg: ClockConfig,
    tab: usize,
    selected: usize,
    zone: InlineStr<64>,
    name: InlineStr<64>,
    focus: u8,
    notice: &'static str,
}
impl XdgAppHandler for Settings {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        b: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        canvas.clear_window(theme.bg_window);
        let w = canvas.width() as f32;
        for (i, label) in ["Formato de presentación", "Zonas horarias", "General"]
            .iter()
            .enumerate()
        {
            let r = UiRect::new(
                12.0 + i as f32 * (w - 24.0) / 3.0,
                12.0,
                (w - 24.0) / 3.0 - 4.0,
                30.0,
            );
            let mut button = ButtonWidget::new(r, label);
            if self.tab == i {
                button.variant = ButtonVariant::Accent;
            }
            if button.show(canvas, text, input, theme).clicked {
                self.tab = i;
            }
        }
        let mut y = 56.0;
        let range = match self.tab {
            0 => 0..13,
            2 => 13..16,
            _ => 16..16,
        };
        for i in range {
            CheckboxWidget::new(UiRect::new(20.0, y, w - 40.0, 25.0), LABELS[i]).show(
                canvas,
                text,
                input,
                theme,
                &mut self.cfg.flags[i],
            );
            y += 27.0;
        }
        if self.tab == 0 {
            TextInputWidget {
                rect: UiRect::new(20.0, y, w - 40.0, 30.0),
                placeholder: "%H:%M:%S",
                password_mode: false,
                focused: self.cfg.flags[MANUAL],
            }
            .show(canvas, text, input, theme, b, &mut self.cfg.pattern);
            canvas.draw_text(
                text,
                "%H %I %M %S %p · %d %m %Y · %A %B · %%",
                UiRect::new(20.0, y + 36.0, w - 40.0, 24.0),
                theme.text_secondary,
                theme.font_size - 1.0,
            );
        }
        if self.tab == 1 {
            canvas.draw_text(
                text,
                "Identificador IANA / nombre personalizado (* predeterminado)",
                UiRect::new(20.0, y, w - 40.0, 24.0),
                theme.text_secondary,
                theme.font_size,
            );
            y += 30.0;
            for i in 0..self.cfg.len {
                let label = CycleArena::alloc_fmt(
                    b,
                    format_args!(
                        "{}{}   {}",
                        if i == self.cfg.default { "* " } else { "" },
                        self.cfg.zones[i].as_str(),
                        self.cfg.names[i].as_str()
                    ),
                );
                let r = UiRect::new(20.0, y, w - 40.0, 28.0);
                let mut button = ButtonWidget::new(r, label);
                if self.selected == i {
                    button.variant = ButtonVariant::Accent;
                }
                if button.show(canvas, text, input, theme).clicked {
                    self.selected = i;
                    self.zone = self.cfg.zones[i];
                    self.name = self.cfg.names[i];
                }
                y += 30.0;
            }
            y = 340.0;
            for (field, placeholder, id) in [
                (&mut self.zone, "Zona IANA: America/Asuncion (o Local)", 0),
                (&mut self.name, "Nombre personalizado", 1),
            ] {
                let rect = UiRect::new(20.0, y, w - 40.0, 30.0);
                if input.pointer_just_released
                    && rect.contains(input.pointer_pos.0, input.pointer_pos.1)
                {
                    self.focus = id
                }
                TextInputWidget {
                    rect,
                    placeholder,
                    password_mode: false,
                    focused: self.focus == id,
                }
                .show(canvas, text, input, theme, b, field);
                y += 36.0;
            }
            for (i, label) in [
                "Añadir",
                "Editar",
                "Eliminar",
                "Predeterminado",
                "Subir",
                "Bajar",
            ]
            .iter()
            .enumerate()
            {
                let r = UiRect::new(
                    20.0 + (i % 3) as f32 * (w - 40.0) / 3.0,
                    y + (i / 3) as f32 * 34.0,
                    (w - 40.0) / 3.0 - 4.0,
                    28.0,
                );
                if ButtonWidget::new(r, label)
                    .show(canvas, text, input, theme)
                    .clicked
                {
                    let idx = self.selected;
                    match i {
                        0 | 1 => {
                            if self.name.as_str().contains([';', '\n', '\r'])
                                || !(self.zone.as_str() == "Local"
                                    || valid_zone(self.zone.as_str()))
                            {
                                self.notice = "Zona o nombre no válido"
                            } else if i == 0 && self.cfg.len == 8 {
                                self.notice = "Máximo: 8 zonas horarias"
                            } else {
                                let target = if i == 0 { self.cfg.len } else { idx };
                                self.cfg.zones[target] = self.zone;
                                self.cfg.names[target] = self.name;
                                if i == 0 {
                                    self.cfg.len += 1
                                }
                                self.selected = target;
                                self.notice = ""
                            }
                        }
                        2 if self.cfg.len > 1 => {
                            for j in idx..self.cfg.len - 1 {
                                self.cfg.zones[j] = self.cfg.zones[j + 1];
                                self.cfg.names[j] = self.cfg.names[j + 1];
                            }
                            self.cfg.len -= 1;
                            if self.cfg.default > idx {
                                self.cfg.default -= 1
                            }
                            self.cfg.default = self.cfg.default.min(self.cfg.len - 1);
                            self.selected = idx.min(self.cfg.len - 1);
                            self.zone = self.cfg.zones[self.selected];
                            self.name = self.cfg.names[self.selected];
                        }
                        3 => self.cfg.default = idx,
                        4 | 5 => {
                            let other = if i == 4 {
                                idx.saturating_sub(1)
                            } else {
                                (idx + 1).min(self.cfg.len - 1)
                            };
                            self.cfg.zones.swap(idx, other);
                            self.cfg.names.swap(idx, other);
                            if self.cfg.default == idx {
                                self.cfg.default = other
                            } else if self.cfg.default == other {
                                self.cfg.default = idx
                            }
                            self.selected = other;
                        }
                        _ => {}
                    }
                }
            }
            y += 76.0;
            CheckboxWidget::new(UiRect::new(20.0, y, w - 40.0, 25.0), LABELS[WHEEL]).show(
                canvas,
                text,
                input,
                theme,
                &mut self.cfg.flags[WHEEL],
            );
            canvas.draw_text(
                text,
                "Local utiliza la zona del sistema; las otras no cambian el sistema.",
                UiRect::new(20.0, y + 30.0, w - 40.0, 24.0),
                theme.text_secondary,
                theme.font_size - 1.0,
            );
        }
        let bottom = canvas.height() as f32 - 48.0;
        canvas.draw_text(
            text,
            self.notice,
            UiRect::new(20.0, bottom - 30.0, w - 40.0, 24.0),
            theme.text_secondary,
            theme.font_size,
        );
        if ButtonWidget::new(UiRect::new(20.0, bottom, 130.0, 30.0), "Reinicializar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.cfg = ClockConfig::default();
            self.selected = 0;
            self.zone = self.cfg.zones[0];
            self.name = InlineStr::new();
        }
        if ButtonWidget::new(UiRect::new(w - 244.0, bottom, 106.0, 30.0), "Aplicar")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.notice = if self.cfg.save() {
                "Guardado"
            } else {
                "No se pudo guardar"
            };
        }
        if ButtonWidget::new(UiRect::new(w - 126.0, bottom, 106.0, 30.0), "Cerrar")
            .show(canvas, text, input, theme)
            .clicked
        {
            if self.cfg.save() {
                return false;
            }
            self.notice = "No se pudo guardar"
        }
        true
    }
}
pub fn run_settings() {
    let cfg = ClockConfig::load();
    let selected = cfg.default;
    let app = Settings {
        zone: cfg.zones[selected],
        name: cfg.names[selected],
        cfg,
        tab: 0,
        selected,
        focus: 0,
        notice: "",
    };
    let config = XdgWindowConfig {
        title: "Configuración del reloj mundial — ArenaDE",
        app_id: "rx-clock-settings",
        width: 720,
        height: 660,
        resizable: false,
    };
    if let Err(e) = run_xdg_app(config, app) {
        eprintln!("rx-panel clock settings: {e}");
    }
}

impl ClockConfig {
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        canvas: &mut SurfaceCanvas,
        scratch: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        bump: &Bump,
        rect: UiRect,
        tz: &LocalTimezone,
        zone: usize,
        show_date: bool,
        rotate: bool,
    ) {
        if rotate {
            scratch.clear(theme.bg_panel);
            let sw = rect.h.min(320.0) as u32;
            let sh = rect.w.min(64.0) as u32;
            self.draw_lines(
                scratch,
                text,
                theme,
                bump,
                UiRect::new(0.0, 0.0, sw as f32, sh as f32),
                tz,
                zone,
                show_date,
            );
            let target_width = canvas.width();
            let target_height = canvas.height();
            let src = scratch.pixmap().data();
            let dst = canvas.pixmap_mut().data_mut();
            for y in 0..sh {
                for x in 0..sw {
                    let dx = rect.x as u32 + sh - 1 - y;
                    let dy = rect.y as u32 + x;
                    if dx < target_width && dy < target_height {
                        let from = ((y * 320 + x) * 4) as usize;
                        let to = ((dy * target_width + dx) * 4) as usize;
                        dst[to..to + 4].copy_from_slice(&src[from..from + 4]);
                    }
                }
            }
        } else {
            self.draw_lines(canvas, text, theme, bump, rect, tz, zone, show_date);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_lines(
        &self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        bump: &Bump,
        rect: UiRect,
        tz: &LocalTimezone,
        zone: usize,
        show_date: bool,
    ) {
        let time = self.time(bump, tz);
        let date = self.date_text(bump, tz);
        let has_date = self.flags[DATE] && show_date && !self.flags[MANUAL];
        let has_zone = self.flags[ZONE];
        let mut lines = [""; 3];
        let mut n = 0;
        if has_zone && self.flags[ZONE_ABOVE] {
            lines[n] = self.label(zone);
            n += 1;
        }
        if has_date && self.flags[DATE_BEFORE] {
            lines[n] = date;
            n += 1;
        }
        lines[n] = time;
        n += 1;
        if has_date && !self.flags[DATE_BEFORE] {
            lines[n] = date;
            n += 1;
        }
        if has_zone && !self.flags[ZONE_ABOVE] {
            lines[n] = self.label(zone);
            n += 1;
        }
        let row = rect.h / n as f32;
        for (i, label) in lines[..n].iter().enumerate() {
            canvas.draw_text_aligned(
                text,
                label,
                UiRect::new(rect.x, rect.y + i as f32 * row, rect.w, row),
                theme.text_primary,
                (theme.font_size - 1.0).min(row - 2.0).max(8.0),
                theme.line_height,
                core_ui::TextAlign::Center,
            );
        }
    }
}
/// ISO week of the Thursday in a calendar row; day may cross a month boundary.
pub fn iso_week(year: i32, month: u32, day: i32) -> u32 {
    let mut ordinal = day;
    for m in 1..month {
        ordinal += LocalTimezone::days_in_month(year, m) as i32;
    }
    if ordinal <= 0 {
        let previous_days = if LocalTimezone::days_in_month(year - 1, 2) == 29 {
            366
        } else {
            365
        };
        return ((ordinal + previous_days - 1) / 7 + 1) as u32;
    }
    let days = if LocalTimezone::days_in_month(year, 2) == 29 {
        366
    } else {
        365
    };
    if ordinal > days {
        return 1;
    }
    ((ordinal - 1) / 7 + 1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_tabs_and_rotated_clock_do_not_grow_arena() {
        let cfg = ClockConfig::default();
        let mut app = Settings {
            zone: cfg.zones[0],
            name: InlineStr::new(),
            cfg,
            tab: 0,
            selected: 0,
            focus: 0,
            notice: "",
        };
        let mut canvas = SurfaceCanvas::new(720, 660).unwrap();
        let mut scratch = SurfaceCanvas::new(320, 64).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let theme = Theme::lxqt_dark();
        let input = InputState::new();
        for tab in 0..3 {
            app.tab = tab;
            arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
            let baseline = arena.allocated_bytes();
            for _ in 0..100 {
                assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
            }
            assert_eq!(arena.allocated_bytes(), baseline);
        }
        let tz = LocalTimezone::fixed_offset(0);
        app.cfg.flags[ZONE] = true;
        for rotate in [false, true] {
            let rect = if rotate {
                UiRect::new(0.0, 0.0, 48.0, 180.0)
            } else {
                UiRect::new(0.0, 0.0, 180.0, 48.0)
            };
            arena.scope(|b| {
                app.cfg.draw(
                    &mut canvas,
                    &mut scratch,
                    &mut text,
                    &theme,
                    b,
                    rect,
                    &tz,
                    0,
                    true,
                    rotate,
                )
            });
            let baseline = arena.allocated_bytes();
            for _ in 0..100 {
                arena.scope(|b| {
                    app.cfg.draw(
                        &mut canvas,
                        &mut scratch,
                        &mut text,
                        &theme,
                        b,
                        rect,
                        &tz,
                        0,
                        true,
                        rotate,
                    )
                });
            }
            assert_eq!(arena.allocated_bytes(), baseline);
        }
    }
    #[test]
    fn iso_weeks_across_year_boundary() {
        assert_eq!(iso_week(2021, 1, 0), 53);
        assert_eq!(iso_week(2022, 1, -1), 52);
        assert_eq!(iso_week(2026, 1, 1), 1);
        assert_eq!(iso_week(2026, 12, 31), 53);
        assert_eq!(iso_week(2025, 12, 32), 1);
    }
    #[test]
    fn settings_roundtrip_and_invalid_zones() {
        let mut c = ClockConfig::default();
        c.flags[TWELVE] = true;
        c.flags[WEEKS] = true;
        c.zones[1] = InlineStr::from_str_truncate("UTC");
        c.names[1] = InlineStr::from_str_truncate("Universal");
        c.len = 2;
        c.default = 1;
        assert_eq!(ClockConfig::parse(&c.serialize()), c);
        let invalid = ClockConfig::parse("zones=../../etc/passwd\ndefault=42");
        assert_eq!(invalid.len, 1);
        assert_eq!(invalid.default, 0);
    }
}
