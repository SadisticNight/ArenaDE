#![forbid(unsafe_code)]

//! `rx-about`: LXQt-parity About dialog (`lxqt-about` equivalent) for ArenaDE.

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    run_xdg_app, ArenaConfig, ButtonVariant, ButtonWidget, IconCache, InputState, RectWidget,
    SurfaceCanvas, TabBarWidget, TextAlign, TextEngine, Theme, UiRect, XdgAppHandler,
    XdgWindowConfig,
};

const WIN_W: u32 = 480;
const WIN_H: u32 = 340;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum AboutTab {
    About,
    Technical,
    Authors,
}

impl AboutTab {
    const ALL: [Self; 3] = [Self::About, Self::Technical, Self::Authors];

    fn labels() -> [&'static str; 3] {
        ["Acerca de", "Información Técnica", "Autores y Licencia"]
    }
}

#[derive(Clone, Debug)]
struct SystemInfo {
    desktop: InlineStr<32>,
    session_type: InlineStr<16>,
    wayland_display: InlineStr<32>,
    user: InlineStr<32>,
    hostname: InlineStr<64>,
    kernel: InlineStr<64>,
    mem_total_mb: u64,
    preset: InlineStr<32>,
    icon_theme: InlineStr<48>,
    font_family: InlineStr<48>,
    panel_height: u32,
}

fn read_trimmed_file<const N: usize>(path: &str, fallback: &str) -> InlineStr<N> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                InlineStr::from_str_truncate(fallback)
            } else {
                InlineStr::from_str_truncate(trimmed)
            }
        }
        Err(_) => InlineStr::from_str_truncate(fallback),
    }
}

fn parse_mem_total_mb(meminfo: &str) -> u64 {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            return kb / 1024;
        }
    }
    0
}

impl SystemInfo {
    fn collect(cfg: &ArenaConfig) -> Self {
        let env_or = |key: &str, fb: &str| -> InlineStr<32> {
            std::env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| InlineStr::from_str_truncate(v.trim()))
                .unwrap_or_else(|| InlineStr::from_str_truncate(fb))
        };
        let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        Self {
            desktop: env_or("XDG_CURRENT_DESKTOP", "ArenaDE"),
            session_type: InlineStr::from_str_truncate(
                env_or("XDG_SESSION_TYPE", "wayland").as_str(),
            ),
            wayland_display: env_or("WAYLAND_DISPLAY", "unset"),
            user: env_or("USER", "user"),
            hostname: read_trimmed_file("/etc/hostname", "localhost"),
            kernel: read_trimmed_file("/proc/sys/kernel/osrelease", "unknown"),
            mem_total_mb: parse_mem_total_mb(&meminfo),
            preset: cfg.theme_preset,
            icon_theme: InlineStr::from_str_truncate(cfg.icon_theme.as_str()),
            font_family: InlineStr::from_str_truncate(cfg.font_family.as_str()),
            panel_height: cfg.panel_height,
        }
    }
}

struct AboutApp {
    tab: usize,
    info: SystemInfo,
    icons: IconCache,
}

impl AboutApp {
    fn new(cfg: &ArenaConfig) -> Self {
        Self {
            tab: 0,
            info: SystemInfo::collect(cfg),
            icons: IconCache::new(cfg.icon_theme.as_str()),
        }
    }

    fn draw_kv_row(
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        theme: &Theme,
        row: UiRect,
        key: &str,
        val: &str,
    ) {
        let (k_r, v_r) = row.split_left(155.0);
        canvas.draw_text(text, key, k_r, theme.text_secondary, theme.font_size - 1.5);
        canvas.draw_text(text, val, v_r, theme.text_primary, theme.font_size - 1.5);
    }
}

impl XdgAppHandler for AboutApp {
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
        if input.key_tab {
            self.tab = (self.tab + 1) % AboutTab::ALL.len();
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(14.0);
        let (header_r, rest) = inner.split_top(52.0);
        let (icon_box, title_box) = header_r.split_left(52.0);
        RectWidget::bordered(
            UiRect::new(icon_box.x, icon_box.y + 4.0, 42.0, 42.0),
            theme.bg_widget,
            theme.border,
        )
        .draw(canvas, theme);
        let _ = self.icons.draw_icon(
            canvas,
            "preferences-desktop-theme",
            UiRect::new(icon_box.x + 5.0, icon_box.y + 9.0, 32.0, 32.0),
            theme.accent,
        );

        let (t1, t2) = title_box.split_top(26.0);
        let title =
            CycleArena::alloc_fmt(bump, format_args!("ArenaDE {}", env!("CARGO_PKG_VERSION")));
        canvas.draw_text(text, title, t1, theme.text_primary, theme.font_size + 3.0);
        canvas.draw_text(
            text,
            "Entorno de Escritorio Wayland (100% Safe Rust)",
            t2,
            theme.text_secondary,
            theme.font_size - 1.5,
        );

        let (_, rest) = rest.split_top(8.0);
        let (tabs_r, rest) = rest.split_top(28.0);
        let tab_labels = AboutTab::labels();
        let _ =
            TabBarWidget::new(tabs_r, &tab_labels).show(canvas, text, input, theme, &mut self.tab);

        let (_, rest) = rest.split_top(8.0);
        let body_h = (rest.h - 42.0).max(60.0);
        let (body_r, footer_r) = rest.split_top(body_h);
        RectWidget::bordered(body_r, theme.bg_panel, theme.border).draw(canvas, theme);
        let body = body_r.inset(10.0);

        match AboutTab::ALL
            .get(self.tab)
            .copied()
            .unwrap_or(AboutTab::About)
        {
            AboutTab::About => {
                let lines = [
                    "ArenaDE es un entorno de escritorio ligero compatible",
                    "con Wayland (kwin_wayland / labwc), inspirado en LXQt.",
                    "",
                    "Motor UI: core-ui (tiny-skia + cosmic-text + wl_shm)",
                    "Memoria:  core-arena (CycleArena + FixedSlotArena)",
                    "IPC:      zbus (D-Bus) + StatusNotifierItem + XDG",
                    "Seguridad: #![forbid(unsafe_code)] en todo el workspace",
                ];
                let mut cur = body;
                for line in lines {
                    let (r, next) = cur.split_top(20.0);
                    cur = next;
                    if !line.is_empty() {
                        canvas.draw_text(text, line, r, theme.text_primary, theme.font_size - 1.5);
                    }
                }
            }
            AboutTab::Technical => {
                let user_host = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{}@{}",
                        self.info.user.as_str(),
                        self.info.hostname.as_str()
                    ),
                );
                let mem_str =
                    CycleArena::alloc_fmt(bump, format_args!("{} MB", self.info.mem_total_mb));
                let theme_str = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{} | Iconos: {}",
                        self.info.preset.as_str(),
                        self.info.icon_theme.as_str()
                    ),
                );
                let panel_str = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{}px | Fuente: {}",
                        self.info.panel_height,
                        self.info.font_family.as_str()
                    ),
                );
                let rows = [
                    ("Usuario / Host:", user_host),
                    ("Escritorio XDG:", self.info.desktop.as_str()),
                    ("Sesión / Display:", self.info.wayland_display.as_str()),
                    ("Tipo de Sesión:", self.info.session_type.as_str()),
                    ("Kernel Linux:", self.info.kernel.as_str()),
                    ("Memoria RAM:", mem_str),
                    ("Tema / Iconos:", theme_str),
                    ("Panel / Fuente:", panel_str),
                ];
                let mut cur = body;
                for (k, v) in rows {
                    let (r, next) = cur.split_top(20.0);
                    cur = next;
                    Self::draw_kv_row(canvas, text, theme, r, k, v);
                }
            }
            AboutTab::Authors => {
                let lines = [
                    "Licencia: MIT License",
                    "",
                    "Arquitectura zero-framework y paridad LXQt Wayland:",
                    "- 25 binarios modulares rx-* + 2 crates core-*",
                    "- Sin Qt, GTK, tokio ni serde en tiempo de ejecución",
                    "- Compatible con temas XDG, KWin, qt5ct/qt6ct y GTK",
                    "",
                    "Copyright (c) 2026 ArenaDE Contributors",
                ];
                let mut cur = body;
                for line in lines {
                    let (r, next) = cur.split_top(20.0);
                    cur = next;
                    if !line.is_empty() {
                        canvas.draw_text(text, line, r, theme.text_primary, theme.font_size - 1.5);
                    }
                }
            }
        }

        let (_, btn_row) = footer_r.split_top(10.0);
        let close_r = UiRect::new(btn_row.x + btn_row.w - 96.0, btn_row.y, 96.0, 30.0);
        canvas.draw_text_aligned(
            text,
            "Esc: cerrar  |  Tab: cambiar pestaña",
            UiRect::new(btn_row.x, btn_row.y, btn_row.w - 104.0, 30.0),
            theme.text_secondary,
            theme.font_size - 2.0,
            theme.line_height,
            TextAlign::Left,
        );
        !(ButtonWidget {
            rect: close_r,
            label: "Cerrar",
            variant: ButtonVariant::Accent,
            focused: true,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

fn run_self_test() {
    let cfg = ArenaConfig::default();
    let mut app = AboutApp::new(&cfg);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    println!("rx-about self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let cfg = ArenaConfig::load_or_default();
    let app = AboutApp::new(&cfg);
    let win_cfg = XdgWindowConfig {
        title: "Acerca de ArenaDE",
        app_id: "rx-about",
        width: WIN_W,
        height: WIN_H,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-about: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_total_mb() {
        let sample = "MemTotal:       16384000 kB\nMemFree:        1024000 kB\n";
        assert_eq!(parse_mem_total_mb(sample), 16000);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        run_self_test();
    }
}
