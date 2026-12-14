#![forbid(unsafe_code)]

//! `rx-admin-time`: LXQt-parity date, time & timezone configurator (`lxqt-admin-time`)
//! using `org.freedesktop.timedate1` (D-Bus + PolicyKit) with `timedatectl` fallback.

use std::path::Path;
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use core_arena::{ArenaVec, Bump, CycleArena, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, CheckboxWidget, InputState, ListItem, ListWidget,
    LocalTimezone, RectWidget, SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme,
    UiRect, XdgAppHandler, XdgWindowConfig,
};
use zbus::blocking::{Connection, Proxy};

const WIN_W: u32 = 520;
const WIN_H: u32 = 430;
const MAX_ZONES: usize = 512;

#[derive(Copy, Clone, Debug)]
struct ZoneSlot {
    name: InlineStr<48>,
    country: InlineStr<8>,
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn parse_zone_tab(raw: &str) -> Vec<ZoneSlot> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut cols = t.split('\t');
        let Some(cc) = cols.next() else { continue };
        let Some(_coords) = cols.next() else { continue };
        let Some(tz) = cols.next() else { continue };
        if out.len() >= MAX_ZONES {
            break;
        }
        let name = InlineStr::from_str_truncate(tz.trim());
        if !name.is_empty() && !out.iter().any(|z: &ZoneSlot| z.name == name) {
            out.push(ZoneSlot {
                name,
                country: InlineStr::from_str_truncate(cc.trim()),
            });
        }
    }
    out.sort_unstable_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    out
}

fn load_system_zones() -> Vec<ZoneSlot> {
    for path in [
        "/usr/share/zoneinfo/zone1970.tab",
        "/usr/share/zoneinfo/zone.tab",
    ] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            let parsed = parse_zone_tab(&raw);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    vec![
        ZoneSlot {
            name: InlineStr::from_str_truncate("UTC"),
            country: InlineStr::from_str_truncate("UN"),
        },
        ZoneSlot {
            name: InlineStr::from_str_truncate("America/Asuncion"),
            country: InlineStr::from_str_truncate("PY"),
        },
    ]
}

fn read_current_timezone() -> InlineStr<48> {
    if let Ok(conn) = Connection::system() {
        if let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.timedate1",
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        ) {
            if let Ok(tz) = proxy.get_property::<String>("Timezone") {
                if !tz.trim().is_empty() {
                    return InlineStr::from_str_truncate(tz.trim());
                }
            }
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some(idx) = s.find("zoneinfo/") {
            return InlineStr::from_str_truncate(&s[idx + "zoneinfo/".len()..]);
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/timezone") {
        let t = raw.trim();
        if !t.is_empty() {
            return InlineStr::from_str_truncate(t);
        }
    }
    InlineStr::from_str_truncate("UTC")
}

fn read_ntp_enabled() -> bool {
    if let Ok(conn) = Connection::system() {
        if let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.timedate1",
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        ) {
            if let Ok(ntp) = proxy.get_property::<bool>("NTP") {
                return ntp;
            }
        }
    }
    false
}

fn apply_timedate_settings(tz_name: &str, ntp_enabled: bool) -> Result<(), String> {
    if let Ok(conn) = Connection::system() {
        if let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.timedate1",
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        ) {
            proxy
                .call::<_, _, ()>("SetTimezone", &(tz_name, true))
                .map_err(|e| format!("SetTimezone D-Bus: {e}"))?;
            proxy
                .call::<_, _, ()>("SetNTP", &(ntp_enabled, true))
                .map_err(|e| format!("SetNTP D-Bus: {e}"))?;
            return Ok(());
        }
    }

    let timedatectl = Path::new("/usr/bin/timedatectl");
    let status = core_ui::security::privileged_command(timedatectl, None)
        .map_err(|e| e.to_string())?
        .args(["set-timezone", "--", tz_name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("pkexec timedatectl: {e}"))?;
    if !status.success() {
        return Err("No se pudo aplicar zona horaria".to_string());
    }
    let ntp_arg = if ntp_enabled { "true" } else { "false" };
    let status_ntp = core_ui::security::privileged_command(timedatectl, None)
        .map_err(|e| e.to_string())?
        .args(["set-ntp", ntp_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("pkexec set-ntp: {e}"))?;
    if !status_ntp.success() {
        return Err("No se pudo actualizar NTP".to_string());
    }
    Ok(())
}

struct AdminTimeApp {
    zones: Vec<ZoneSlot>,
    current_tz: InlineStr<48>,
    selected_tz: InlineStr<48>,
    ntp_enabled: bool,
    query: InlineStr<48>,
    selected_idx: usize,
    scroll_offset: usize,
    status_msg: InlineStr<96>,
    local_tz: LocalTimezone,
}

impl AdminTimeApp {
    fn new(live: bool) -> Self {
        let zones = if live {
            load_system_zones()
        } else {
            parse_zone_tab("PY\t-2516-05740\tAmerica/Asuncion\nUN\t+0000+0000\tUTC\n")
        };
        let current_tz = if live {
            read_current_timezone()
        } else {
            InlineStr::from_str_truncate("America/Asuncion")
        };
        let ntp_enabled = if live { read_ntp_enabled() } else { true };
        let selected_idx = zones.iter().position(|z| z.name == current_tz).unwrap_or(0);
        let local_tz = if live {
            LocalTimezone::load_system()
        } else {
            LocalTimezone::fixed_offset(-3 * 3600)
        };
        Self {
            zones,
            current_tz,
            selected_tz: current_tz,
            ntp_enabled,
            query: InlineStr::new(),
            selected_idx,
            scroll_offset: selected_idx.saturating_sub(3),
            status_msg: InlineStr::new(),
            local_tz,
        }
    }
}

impl XdgAppHandler for AdminTimeApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(14.0);
        let (title_r, rest) = inner.split_top(26.0);
        canvas.draw_text(
            text,
            "Fecha y Hora del Sistema",
            title_r,
            theme.text_primary,
            theme.font_size + 2.0,
        );

        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (yr, mo, dy, _) = self.local_tz.local_ymd(unix_secs);
        let (hr, mn, sc) = self.local_tz.local_hms(unix_secs);

        let (clock_r, rest) = rest.split_top(30.0);
        RectWidget::bordered(clock_r, theme.bg_panel, theme.border).draw(canvas, theme);
        let clock_txt = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Actual: {yr:04}-{mo:02}-{dy:02}  {hr:02}:{mn:02}:{sc:02}  |  Zona: {}",
                self.current_tz.as_str()
            ),
        );
        canvas.draw_text(
            text,
            clock_txt,
            clock_r.inset(6.0),
            theme.text_primary,
            theme.font_size - 1.0,
        );

        let (_, rest) = rest.split_top(8.0);
        let (ntp_r, rest) = rest.split_top(26.0);
        let _ = CheckboxWidget::new(ntp_r, "Sincronizar fecha y hora automáticamente (NTP)").show(
            canvas,
            text,
            input,
            theme,
            &mut self.ntp_enabled,
        );

        let (_, rest) = rest.split_top(6.0);
        let (search_r, rest) = rest.split_top(30.0);
        let search_res = TextInputWidget {
            rect: search_r,
            placeholder: "Filtrar zona horaria (ej. America/Asuncion, Europe/Madrid)...",
            password_mode: false,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.query);
        if search_res.changed {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        }

        let (_, rest) = rest.split_top(6.0);
        let list_h = (rest.h - 62.0).max(80.0);
        let (list_r, footer_r) = rest.split_top(list_h);

        let q = self.query.as_str().trim();
        let mut items = ArenaVec::new_in(bump);
        let mut matched_zones = ArenaVec::new_in(bump);
        for z in &self.zones {
            if contains_ascii_ci(z.name.as_str(), q) || contains_ascii_ci(z.country.as_str(), q) {
                matched_zones.push(z.name);
                items.push(ListItem {
                    primary: z.name.as_str(),
                    secondary: if z.country.is_empty() {
                        None
                    } else {
                        Some(z.country.as_str())
                    },
                });
            }
        }

        let list_res = ListWidget::new(list_r, &items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.selected_idx,
            &mut self.scroll_offset,
        );
        if let Some(zone) = matched_zones.get(self.selected_idx) {
            self.selected_tz = *zone;
        }
        let apply_from_enter = list_res.activated_index.is_some();

        let (status_r, btn_r) = footer_r.split_top(22.0);
        let status_txt = if self.status_msg.is_empty() {
            CycleArena::alloc_fmt(
                bump,
                format_args!("Seleccionada: {}", self.selected_tz.as_str()),
            )
        } else {
            self.status_msg.as_str()
        };
        canvas.draw_text(
            text,
            status_txt,
            status_r,
            theme.text_secondary,
            theme.font_size - 1.5,
        );

        let (_, btns) = btn_r.split_top(6.0);
        let apply_r = UiRect::new(btns.x, btns.y, 130.0, 30.0);
        let close_r = UiRect::new(btns.x + btns.w - 96.0, btns.y, 96.0, 30.0);
        let hint_r = UiRect::new(
            apply_r.x + apply_r.w + 8.0,
            btns.y,
            (close_r.x - apply_r.x - apply_r.w - 16.0).max(0.0),
            30.0,
        );
        canvas.draw_text_aligned(
            text,
            "Esc: cerrar",
            hint_r,
            theme.text_secondary,
            theme.font_size - 2.0,
            theme.line_height,
            TextAlign::Left,
        );

        let apply_clicked = (ButtonWidget {
            rect: apply_r,
            label: "Aplicar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: self.selected_tz.is_empty(),
        })
        .show(canvas, text, input, theme)
        .clicked;

        if apply_clicked || apply_from_enter {
            match apply_timedate_settings(self.selected_tz.as_str(), self.ntp_enabled) {
                Ok(()) => {
                    self.current_tz = self.selected_tz;
                    self.local_tz = LocalTimezone::load_system();
                    self.status_msg = InlineStr::from_str_truncate("Configuración aplicada");
                }
                Err(err) => {
                    self.status_msg = InlineStr::from_str_truncate(&err);
                }
            }
        }

        !(ButtonWidget {
            rect: close_r,
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

fn run_self_test() {
    let theme = Theme::lxqt_dark();
    let mut app = AdminTimeApp::new(false);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    println!("rx-admin-time self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let app = AdminTimeApp::new(true);
    let win_cfg = XdgWindowConfig {
        title: "Fecha y Hora — ArenaDE",
        app_id: "rx-admin-time",
        width: WIN_W,
        height: WIN_H,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-admin-time: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zone_tab_entries() {
        let sample = "# comment\nPY\t-2516-05740\tAmerica/Asuncion\nUS\t+404251-0740023\tAmerica/New_York\tEastern\n";
        let zones = parse_zone_tab(sample);
        assert_eq!(zones.len(), 2);
        assert_eq!(zones[0].name.as_str(), "America/Asuncion");
        assert_eq!(zones[0].country.as_str(), "PY");
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        run_self_test();
    }
}
