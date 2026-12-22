#![forbid(unsafe_code)]

//! `rx-config`: declarative `~/.config/arenade/config.toml` initializer and theme previewer.

use core_arena::{Bump, CycleArena};
use core_ui::{
    run_xdg_app, ArenaConfig, ButtonVariant, ButtonWidget, InputState, RectWidget, SurfaceCanvas,
    TextEngine, Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

fn write_default_config(force: bool) -> Result<std::path::PathBuf, String> {
    let path = ArenaConfig::config_path()
        .ok_or_else(|| "HOME environment variable is not set".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    if !path.exists() || force {
        std::fs::write(&path, ArenaConfig::default_toml())
            .map_err(|e| format!("write failed: {e}"))?;
    }
    Ok(path)
}

struct ConfigPreviewApp {
    cfg: ArenaConfig,
    saved_notice: bool,
}

impl XdgAppHandler for ConfigPreviewApp {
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
            "Configuración ArenaDE",
            title_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (info_r, rest) = rest.split_top(24.0);
        let info = CycleArena::alloc_fmt(
            bump,
            format_args!(
                "Panel: {}px | Terminal: {} | Fuente: {:.0}px",
                self.cfg.panel_height,
                self.cfg.terminal_cmd.as_str(),
                self.cfg.theme.font_size
            ),
        );
        canvas.draw_text(
            text,
            info,
            info_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let (_, rest) = rest.split_top(8.0);
        let (swatch_row, rest) = rest.split_top(44.0);
        let swatches = [
            ("Win", self.cfg.theme.bg_window),
            ("Panel", self.cfg.theme.bg_panel),
            ("Accent", self.cfg.theme.accent),
            ("Danger", self.cfg.theme.danger),
            ("BgTop", self.cfg.wallpaper_top),
            ("BgBot", self.cfg.wallpaper_bottom),
        ];
        let gap = 6.0;
        let sw_w = (swatch_row.w - gap * (swatches.len() as f32 - 1.0)) / swatches.len() as f32;
        for (idx, (label, color)) in swatches.iter().enumerate() {
            let r = UiRect::new(
                swatch_row.x + idx as f32 * (sw_w + gap),
                swatch_row.y,
                sw_w,
                42.0,
            );
            RectWidget::bordered(r, *color, theme.border).draw(canvas, theme);
            canvas.draw_text(text, label, r.inset(4.0), theme.text_primary, 11.0);
        }

        let (_, rest) = rest.split_top(14.0);
        let (status_r, btn_row) = rest.split_top(24.0);
        let status_txt = if self.saved_notice {
            "Guardado en ~/.config/arenade/config.toml"
        } else {
            "Archivo: ~/.config/arenade/config.toml"
        };
        canvas.draw_text(
            text,
            status_txt,
            status_r,
            theme.text_secondary,
            theme.font_size - 1.5,
        );

        let (_, btns) = btn_row.split_top(8.0);
        let gap = 8.0;
        let settings_w = 132.0;
        let sync_w = 104.0;
        let close_w = 88.0;
        if (ButtonWidget {
            rect: UiRect::new(btns.x, btns.y, settings_w, 32.0),
            label: "Centro de Ajustes",
            variant: ButtonVariant::Accent,
            focused: true,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            let resolved = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|d| d.join("rx-settings")))
                .filter(|p| p.is_file());
            let mut cmd = match resolved {
                Some(path) => std::process::Command::new(path),
                None => std::process::Command::new("rx-settings"),
            };
            let _ = cmd
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            return false;
        }

        if (ButtonWidget {
            rect: UiRect::new(btns.x + settings_w + gap, btns.y, sync_w, 32.0),
            label: "Sincronizar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.cfg = ArenaConfig::load_or_default();
            if core_ui::sync::sync_desktop_appearance(&self.cfg).is_ok() {
                self.saved_notice = true;
            }
        }

        !(ButtonWidget {
            rect: UiRect::new(btns.x + btns.w - close_w, btns.y, close_w, 32.0),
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
    let cfg = ArenaConfig::parse_toml(ArenaConfig::default_toml());
    assert_eq!(cfg.panel_height, 48);
    assert_eq!(cfg.terminal_cmd.as_str(), "rx-terminal");

    let mut app = ConfigPreviewApp {
        cfg: cfg.clone(),
        saved_notice: false,
    };
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(380, 240).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &cfg.theme, bump)));
    println!("rx-config self-test ok");
}

pub fn run_main() {
    let mut init = false;
    let mut force = false;
    let mut print = false;
    let mut sync_theme = false;

    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--init" => init = true,
            "--force" => force = true,
            "--print" => print = true,
            "--sync-theme" => sync_theme = true,
            _ => {}
        }
    }

    if sync_theme {
        let cfg = ArenaConfig::load_or_default();
        if let Err(err) = core_ui::sync::sync_desktop_appearance(&cfg) {
            eprintln!("rx-config: {err}");
            std::process::exit(1);
        }
        println!("KWin/Qt/GTK appearance synchronized");
        return;
    }

    if init {
        match write_default_config(force) {
            Ok(path) => println!("{}", path.display()),
            Err(err) => {
                eprintln!("rx-config: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let cfg = ArenaConfig::load_or_default();
    if print {
        println!(
            "panel_height={} terminal={} accent=#{:02x}{:02x}{:02x} top=#{:02x}{:02x}{:02x} bot=#{:02x}{:02x}{:02x}",
            cfg.panel_height,
            cfg.terminal_cmd.as_str(),
            cfg.theme.accent.r,
            cfg.theme.accent.g,
            cfg.theme.accent.b,
            cfg.wallpaper_top.r,
            cfg.wallpaper_top.g,
            cfg.wallpaper_top.b,
            cfg.wallpaper_bottom.r,
            cfg.wallpaper_bottom.g,
            cfg.wallpaper_bottom.b,
        );
        return;
    }

    let app = ConfigPreviewApp {
        cfg,
        saved_notice: false,
    };
    let win_cfg = XdgWindowConfig {
        title: "Configuración — ArenaDE",
        app_id: "rx-config",
        width: 380,
        height: 240,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-config: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toml_roundtrips_cleanly() {
        let cfg = ArenaConfig::parse_toml(ArenaConfig::default_toml());
        assert_eq!(cfg.panel_height, 48);
        assert_eq!(cfg.theme.accent.r, 0xED);
        assert_eq!(cfg.theme.accent.g, 0x91);
        assert_eq!(cfg.theme.accent.b, 0xAA);
        assert_eq!(cfg.terminal_cmd.as_str(), "rx-terminal");
    }
}
