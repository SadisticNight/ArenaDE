#![forbid(unsafe_code)]

//! Minimalist flat LXQt-style immediate-mode UI engine for ArenaDE.
//!
//! Built directly on `smithay-client-toolkit`, `tiny-skia`, `cosmic-text`, and `core-arena`.

pub mod backdrop;
mod browser_frame;
pub mod canvas;
mod caption;
pub mod materials;
pub use core_material::{Material, MaterialKind};
pub mod config;
pub mod context_menu;
pub mod fluent_icons;
pub mod fluent_theme;
pub mod golden;
pub mod gtk_theme;
pub mod i18n;
pub mod icons;
pub mod input;
pub mod keyboard;
pub mod layout;
pub mod password;
pub mod screen_capture;
pub mod sync;
pub mod theme;
pub mod theme_loader;
pub mod time;
pub mod toplevel_identity;
pub mod wayland;
pub mod widgets;
pub mod wlr_control;

pub use canvas::{SurfaceCanvas, TextAlign, TextEngine};
pub use config::ArenaConfig;
pub mod lock_appearance;
pub use fluent_icons::{draw_fluent_icon, load_fluent_icons, FluentIcon};
pub use i18n::Language;
pub use icons::{
    draw_vector_icon, rasterize_svg_subset, IconCache, IconRef, VectorIcon, ICON_REF_CAPACITY,
    MAX_ICON_SLOTS,
};
pub use input::InputState;
pub use layout::{
    inset_rect, solve_col, solve_col_arena, solve_row, solve_row_arena, SizeConstraint,
};
pub use password::{
    prompt_password_xdg, prompt_password_xdg_with_mask, wipe_inline_secret, PasswordPromptConfig,
};
pub use theme::{ColorRgba, Theme, UiRect};
pub use time::LocalTimezone;
pub mod applications;
pub mod commands;
pub mod control;
pub mod security;
pub use wayland::{
    parse_uri_list, paths_to_uri_list, run_layer_app, run_session_lock_app, run_xdg_app,
    run_xdg_app_csd, Anchor, CursorIcon, DragRequest, DropEvent, ImeEvent, ImePreedit,
    KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig, PopupCommand, PopupGravity,
    PopupRequest, ResizeEdge, ShmPresentError, ShmSurfaceBuffer, ToplevelAction,
    ToplevelActionRequest, ToplevelEvent, WakeHandle, WindowCommand, XdgAppHandler,
    XdgWindowConfig,
};
pub use widgets::{
    draw_fluent_menu_row, draw_fluent_popup_surface, draw_fluent_popup_surface_with_colors,
    AutoElement, AutoRegistry, ButtonResponse, ButtonVariant, ButtonWidget, CheckboxWidget,
    ContextMenuItem, DropdownResponse, DropdownWidget, FluentMenuColors, FluentMenuRow, ListItem,
    ListResponse, ListScrollState, ListWidget, Orientation, PopupMenuResponse, PopupMenuWidget,
    RadioWidget, RectWidget, ScrollbarResponse, ScrollbarWidget, SeparatorWidget, SliderResponse,
    SliderWidget, TabBarResponse, TabBarWidget, TextInputResponse, TextInputWidget, ToggleResponse,
    ToggleSwitchWidget, TooltipWidget,
};

/// Queries `(available_bytes, total_bytes)` for the filesystem containing `path` using safe `statvfs`.
#[must_use]
pub fn filesystem_space(path: &std::path::Path) -> Option<(u64, u64)> {
    let st = rustix::fs::statvfs(path).ok()?;
    let unit = if st.f_frsize > 0 {
        st.f_frsize
    } else {
        st.f_bsize
    };
    let avail = st.f_bavail.saturating_mul(unit);
    let total = st.f_blocks.saturating_mul(unit);
    Some((avail, total))
}

/// Builds a [`std::process::Command`] targeting another ArenaDE applet (`rx-*`).
///
/// Prefers a sibling symlink/binary next to `current_exe()` so multi-call `arenade`
/// invocations preserve `argv[0]` dispatch; falls back to `<current_exe> <applet>`
/// if no sibling symlink is present, or `applet` on `PATH`.
#[must_use]
pub fn applet_command(applet: &str) -> std::process::Command {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(applet);
            if sibling.is_file() {
                return std::process::Command::new(sibling);
            }
        }
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(applet);
        return cmd;
    }
    std::process::Command::new(applet)
}

#[cfg(test)]
mod tests {
    use core_arena::{ArenaVec, CycleArena, InlineStr};

    use super::*;

    #[test]
    fn button_click_and_keyboard_activation() {
        let theme = Theme::lxqt_dark();
        let mut canvas = SurfaceCanvas::new(320, 120).unwrap();
        let mut text = TextEngine::new();
        let mut input = InputState::new();

        let btn = ButtonWidget {
            rect: UiRect::new(20.0, 20.0, 120.0, 32.0),
            label: "Apagar",
            variant: ButtonVariant::Danger,
            focused: false,
            disabled: false,
        };

        input.pointer_pos = (50.0, 36.0);
        input.pointer_just_released = true;
        let res = btn.show(&mut canvas, &mut text, &input, &theme);
        assert!(res.hovered);
        assert!(res.clicked);
        input.end_frame();

        // Focus + Enter should activate without pointer inside.
        input.pointer_pos = (0.0, 0.0);
        input.key_enter = true;
        let focused_btn = ButtonWidget {
            focused: true,
            ..btn
        };
        let res2 = focused_btn.show(&mut canvas, &mut text, &input, &theme);
        assert!(!res2.hovered);
        assert!(res2.clicked);
    }

    #[test]
    fn text_input_normal_and_password_mode_with_bump() {
        let theme = Theme::lxqt_dark();
        let mut canvas = SurfaceCanvas::new(320, 120).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let mut input = InputState::new();
        let mut value: InlineStr<32> = InlineStr::new();

        input.typed_text.push_str_truncate("sec");
        arena.scope(|bump| {
            let widget = TextInputWidget {
                rect: UiRect::new(10.0, 10.0, 280.0, 32.0),
                placeholder: "Password",
                password_mode: true,
                focused: true,
            };
            let res = widget.show(&mut canvas, &mut text, &input, &theme, bump, &mut value);
            assert!(res.changed);
            assert!(!res.submitted);
        });
        assert_eq!(value.as_str(), "sec");
        input.end_frame();

        input.key_backspace = true;
        input.key_enter = true;
        arena.scope(|bump| {
            let widget = TextInputWidget {
                rect: UiRect::new(10.0, 10.0, 280.0, 32.0),
                placeholder: "Search",
                password_mode: false,
                focused: true,
            };
            let res = widget.show(&mut canvas, &mut text, &input, &theme, bump, &mut value);
            assert!(res.changed);
            assert!(res.submitted);
        });
        assert_eq!(value.as_str(), "se");
    }

    #[test]
    fn list_widget_navigation_and_activation_with_arena_items() {
        let theme = Theme::lxqt_dark();
        let mut canvas = SurfaceCanvas::new(360, 180).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let mut input = InputState::new();
        let mut selected = 0usize;
        let mut scroll = 0usize;

        input.key_down = true;
        arena.scope(|bump| {
            let mut items = ArenaVec::new_in(bump);
            items.push(ListItem {
                primary: "Firefox",
                secondary: Some("Browser"),
            });
            items.push(ListItem {
                primary: "Alacritty",
                secondary: Some("Terminal"),
            });
            let list = ListWidget::new(UiRect::new(10.0, 10.0, 340.0, 140.0), &items);
            let res = list.show(
                &mut canvas,
                &mut text,
                &input,
                &theme,
                &mut selected,
                &mut scroll,
            );
            assert!(res.selection_changed);
            assert_eq!(res.activated_index, None);
        });
        assert_eq!(selected, 1);
        input.end_frame();

        input.key_enter = true;
        arena.scope(|bump| {
            let mut items = ArenaVec::new_in(bump);
            items.push(ListItem {
                primary: "Firefox",
                secondary: Some("Browser"),
            });
            items.push(ListItem {
                primary: "Alacritty",
                secondary: Some("Terminal"),
            });
            let list = ListWidget::new(UiRect::new(10.0, 10.0, 340.0, 140.0), &items);
            let res = list.show(
                &mut canvas,
                &mut text,
                &input,
                &theme,
                &mut selected,
                &mut scroll,
            );
            assert_eq!(res.activated_index, Some(1));
        });
    }

    #[test]
    fn wayland_argb8888_blit_swaps_rgba_to_bgra() {
        let mut canvas = SurfaceCanvas::new(4, 4).unwrap();
        canvas.clear(ColorRgba::rgba(0x11, 0x22, 0x33, 0xFF));
        let mut dst = [0u8; 4 * 4 * 4];
        canvas.blit_to_wayland_argb8888(&mut dst);
        assert_eq!(&dst[0..4], &[0x33, 0x22, 0x11, 0xFF]);
    }

    #[test]
    fn wayland_disconnect_recognizes_compositor_shutdown() {
        let broken = wayland::calloop::Error::IoError(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "Broken pipe",
        ));
        let reset = wayland::calloop::Error::IoError(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "Connection reset by peer",
        ));
        let denied = wayland::calloop::Error::IoError(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Permission denied",
        ));
        let eof = wayland::calloop::Error::IoError(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "Unexpected EOF",
        ));
        assert!(wayland::is_wayland_disconnect(&broken));
        assert!(wayland::is_wayland_disconnect(&reset));
        assert!(wayland::is_wayland_disconnect(&eof));
        assert!(!wayland::is_wayland_disconnect(&denied));
    }

    #[test]
    fn full_headless_frame_renders_all_four_widgets() {
        let theme = Theme::lxqt_dark();
        let mut canvas = SurfaceCanvas::new(400, 240).unwrap();
        let mut text = TextEngine::new();
        let mut arena = CycleArena::new();
        let mut input = InputState::new();
        let mut query: InlineStr<64> = InlineStr::from_str_truncate("term");
        let mut selected = 0usize;
        let mut scroll = 0usize;

        arena.scope(|bump| {
            canvas.clear(theme.bg_window);
            RectWidget::bordered(
                UiRect::new(8.0, 8.0, 384.0, 224.0),
                theme.bg_window,
                theme.border,
            )
            .draw(&mut canvas, &theme);

            let _ = TextInputWidget::new(UiRect::new(16.0, 16.0, 368.0, 32.0), "Run...").show(
                &mut canvas,
                &mut text,
                &input,
                &theme,
                bump,
                &mut query,
            );

            let mut items = ArenaVec::new_in(bump);
            items.push(ListItem {
                primary: "QTerminal",
                secondary: Some("LXQt"),
            });
            let _ = ListWidget::new(UiRect::new(16.0, 56.0, 368.0, 120.0), &items).show(
                &mut canvas,
                &mut text,
                &input,
                &theme,
                &mut selected,
                &mut scroll,
            );

            let _ = ButtonWidget::new(UiRect::new(284.0, 188.0, 100.0, 32.0), "Launch").show(
                &mut canvas,
                &mut text,
                &input,
                &theme,
            );
        });
        input.end_frame();

        let mut shm_buf = vec![0u8; 400 * 240 * 4];
        canvas.blit_to_wayland_argb8888(&mut shm_buf);
        // Verify non-uniform rendered pixels exist inside the buffer.
        assert!(shm_buf.as_chunks::<4>().0.iter().any(|px| px[3] == 255));
    }

    #[test]
    fn phase2_widgets_slider_checkbox_radio_toggle_tabbar_tooltip_and_popup() {
        let theme = Theme::lxqt_breeze();
        let mut canvas = SurfaceCanvas::new(480, 320).unwrap();
        let mut text = TextEngine::new();
        let mut input = InputState::new();

        let mut checked = false;
        let mut toggled = true;
        let mut slider_val = 25.0_f32;
        let mut slider_drag = false;
        let mut active_tab = 0usize;
        let mut sb_offset = 0usize;
        let mut sb_drag = false;

        // Click checkbox
        input.pointer_pos = (24.0, 22.0);
        input.pointer_just_released = true;
        let cb_res = CheckboxWidget::new(UiRect::new(16.0, 12.0, 140.0, 24.0), "Activar").show(
            &mut canvas,
            &mut text,
            &input,
            &theme,
            &mut checked,
        );
        assert!(cb_res.toggled);
        assert!(checked);
        input.end_frame();

        // Click toggle switch
        input.pointer_pos = (30.0, 56.0);
        input.pointer_just_released = true;
        let tg_res = ToggleSwitchWidget::new(UiRect::new(16.0, 44.0, 160.0, 24.0), "Modo oscuro")
            .show(&mut canvas, &mut text, &input, &theme, &mut toggled);
        assert!(tg_res.toggled);
        assert!(!toggled);
        input.end_frame();

        // Radio + Separator
        let rd_res = RadioWidget::new(UiRect::new(16.0, 76.0, 140.0, 24.0), "Breeze", true).show(
            &mut canvas,
            &mut text,
            &input,
            &theme,
        );
        assert!(!rd_res.toggled);
        SeparatorWidget::horizontal(UiRect::new(16.0, 108.0, 200.0, 4.0)).draw(&mut canvas, &theme);

        // Slider drag
        input.pointer_pos = (166.0, 128.0);
        input.pointer_pressed = true;
        input.pointer_just_pressed = true;
        let sl_res = SliderWidget::new(UiRect::new(16.0, 118.0, 200.0, 24.0), 0.0, 100.0).show(
            &mut canvas,
            &input,
            &theme,
            &mut slider_val,
            &mut slider_drag,
        );
        assert!(sl_res.changed);
        assert!(slider_val > 60.0);
        input.end_frame();

        // TabBar click on second tab
        input.pointer_pos = (200.0, 162.0);
        input.pointer_just_released = true;
        let tb_res = TabBarWidget::new(
            UiRect::new(16.0, 150.0, 300.0, 28.0),
            &["General", "Tema", "Red"],
        )
        .show(&mut canvas, &mut text, &input, &theme, &mut active_tab);
        assert!(tb_res.changed);
        assert_eq!(active_tab, 1);
        input.end_frame();

        // Scrollbar + Tooltip + PopupMenu
        let _ = ScrollbarWidget {
            rect: UiRect::new(450.0, 16.0, 10.0, 160.0),
            total_items: 20,
            visible_items: 5,
        }
        .show(&mut canvas, &input, &theme, &mut sb_offset, &mut sb_drag);

        TooltipWidget::new(
            UiRect::new(16.0, 190.0, 80.0, 24.0),
            "Información",
            (480.0, 320.0),
        )
        .draw(&mut canvas, &mut text, &theme);

        let menu_items = [
            ContextMenuItem::item("Abrir"),
            ContextMenuItem::separator(),
            ContextMenuItem::item("Cerrar"),
        ];
        input.pointer_pos = (60.0, 232.0);
        input.pointer_just_released = true;
        let pm_res = PopupMenuWidget::new(UiRect::new(16.0, 218.0, 140.0, 72.0), &menu_items).show(
            &mut canvas,
            &mut text,
            &input,
            &theme,
        );
        assert_eq!(pm_res.activated_index, Some(0));

        canvas.draw_text_mono(
            &mut text,
            "12:34:56",
            UiRect::new(340.0, 16.0, 90.0, 24.0),
            theme.text_primary,
            theme.font_size,
            theme.line_height,
            TextAlign::Right,
        );
    }

    #[test]
    fn lxqt_theme_presets_and_icon_cache_work() {
        assert!(!Theme::lxqt_light().is_dark);
        assert!(Theme::lxqt_dark().is_dark);
        assert!(!Theme::lxqt_breeze().is_dark);
        assert!(Theme::lxqt_breeze_dark().is_dark);
        assert!(!Theme::lxqt_frost().is_dark);
        assert_eq!(
            Theme::from_preset_name("breeze"),
            Some(Theme::lxqt_breeze())
        );
        assert_eq!(Theme::from_preset_name("frost"), Some(Theme::lxqt_frost()));

        let svg =
            r#"<svg viewBox="0 0 16 16"><path fill="currentColor" d="M2 2 H14 V14 H2 Z"/></svg>"#;
        let pm = rasterize_svg_subset(svg, 16, ColorRgba::rgb(0xFF, 0x00, 0x00)).unwrap();
        assert_eq!(pm.width(), 16);
        assert_eq!(pm.height(), 16);
        // Center pixel should be opaque red.
        let px = pm.pixel(8, 8).unwrap();
        assert_eq!(px.red(), 255);
        assert_eq!(px.alpha(), 255);

        let mut cache = IconCache::new("Adwaita");
        // Insert 2x2 ARGB32 big-endian SNI pixmap and draw it.
        let argb = [
            255, 0, 128, 255, 255, 0, 128, 255, 255, 0, 128, 255, 255, 0, 128, 255,
        ];
        cache.insert_sni_pixmap("sni:test", 2, 2, &argb, 16);
        let mut canvas = SurfaceCanvas::new(32, 32).unwrap();
        assert!(cache.draw_icon(
            &mut canvas,
            "sni:test",
            UiRect::new(4.0, 4.0, 16.0, 16.0),
            ColorRgba::rgb(255, 255, 255),
        ));
    }

    #[test]
    fn dnd_uri_list_roundtrip_and_percent_encoding() {
        let uris = paths_to_uri_list(["/home/demo/mi foto #1.png", "/tmp/café.jpg"]);
        assert_eq!(
            uris,
            "file:///home/demo/mi%20foto%20%231.png\r\nfile:///tmp/caf%C3%A9.jpg\r\n"
        );
        let with_comments = format!("# comment\r\n{uris}file://localhost/tmp/other.txt\r\n");
        let parsed = parse_uri_list(&with_comments);
        assert_eq!(
            parsed,
            vec![
                std::path::PathBuf::from("/home/demo/mi foto #1.png"),
                std::path::PathBuf::from("/tmp/café.jpg"),
                std::path::PathBuf::from("/tmp/other.txt"),
            ]
        );
    }
}
