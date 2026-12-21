//! Synchronizes ArenaDE appearance (`ArenaConfig`) to KWin (`kdeglobals`, `kcminputrc`, `kwinrc`),
//! Qt (`qt5ct`, `qt6ct`), and GTK (`gtk-3.0`, `gtk-4.0`) for unified SSD, colors, icons, fonts, and cursor.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::config::ArenaConfig;
use crate::theme::ColorRgba;

fn rgb_csv(c: ColorRgba) -> String {
    format!("{},{},{}", c.r, c.g, c.b)
}

/// Updates or inserts `key=value` pairs inside specific `[Section]`s of an INI file,
/// preserving all unrelated sections and keys.
fn upsert_ini_sections(existing: &str, updates: &[(&str, &[(&str, String)])]) -> String {
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();

    for &(section, pairs) in updates {
        let header = format!("[{section}]");
        let sec_start = lines.iter().position(|l| l.trim() == header);

        if let Some(start_idx) = sec_start {
            let sec_end = lines[start_idx + 1..]
                .iter()
                .position(|l| {
                    let t = l.trim();
                    t.starts_with('[') && t.ends_with(']')
                })
                .map(|rel| start_idx + 1 + rel)
                .unwrap_or(lines.len());

            for (key, val) in pairs {
                let mut found = false;
                for line in &mut lines[start_idx + 1..sec_end] {
                    if let Some((k, _)) = line.split_once('=') {
                        if k.trim() == *key {
                            *line = format!("{key}={val}");
                            found = true;
                            break;
                        }
                    }
                }
                if !found {
                    // Insert before trailing blank lines in the section
                    let mut insert_at = sec_end;
                    while insert_at > start_idx + 1 && lines[insert_at - 1].trim().is_empty() {
                        insert_at -= 1;
                    }
                    lines.insert(insert_at, format!("{key}={val}"));
                }
            }
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(header);
            for (key, val) in pairs {
                lines.push(format!("{key}={val}"));
            }
        }
    }

    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn write_ini_updates(path: &Path, updates: &[(&str, &[(&str, String)])]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let updated = upsert_ini_sections(&existing, updates);
    std::fs::write(path, updated).map_err(|e| format!("write {}: {e}", path.display()))
}

fn argb_hex(c: ColorRgba) -> String {
    format!("#ff{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn write_qt_color_scheme(path: &Path, cfg: &ArenaConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let t = &cfg.theme;
    let fg = argb_hex(t.text_primary);
    let fg_dis = argb_hex(t.text_secondary);
    let btn = argb_hex(t.bg_widget);
    let light = argb_hex(t.bg_hover);
    let mid = argb_hex(t.border);
    let dark = argb_hex(t.bg_panel);
    let base = argb_hex(t.bg_widget);
    let win = argb_hex(t.bg_window);
    let acc = argb_hex(t.accent);
    let on_acc = argb_hex(t.text_on_accent);
    let placeholder = "#80ffffff";

    // 21 QPalette roles: WindowText, Button, Light, Midlight, Dark, Mid, Text, BrightText,
    // ButtonText, Base, Window, Shadow, Highlight, HighlightedText, Link, LinkVisited,
    // AlternateBase, NoRole, ToolTipBase, ToolTipText, PlaceholderText
    let active = format!(
        "{fg}, {btn}, {light}, {mid}, {dark}, {mid}, {fg}, #ffffffff, {fg}, {base}, {win}, #ff000000, {acc}, {on_acc}, {acc}, {acc}, {dark}, #ffffffff, {dark}, {fg}, {placeholder}"
    );
    let disabled = format!(
        "{fg_dis}, {btn}, {light}, {mid}, {dark}, {mid}, {fg_dis}, #ffffffff, {fg_dis}, {base}, {win}, #ff000000, {acc}, {fg_dis}, {acc}, {acc}, {dark}, #ffffffff, {dark}, {fg_dis}, {placeholder}"
    );
    let content = format!(
        "[ColorScheme]\nactive_colors={active}\ndisabled_colors={disabled}\ninactive_colors={active}\n"
    );
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Writes `~/.gtkrc-2.0` so GTK 2 applications share the active ArenaDE theme,
/// icons, font, and cursor without relying on external LXQt/GNOME config tools.
pub fn write_gtk2_rc(
    path: &Path,
    theme_name: &str,
    icon_theme: &str,
    font_name: &str,
    cursor_theme: &str,
    cursor_size: u32,
) -> Result<(), String> {
    let content = format!(
        "# Managed by ArenaDE (core_ui::sync)\n\
gtk-theme-name = \"{theme_name}\"\n\
gtk-icon-theme-name = \"{icon_theme}\"\n\
gtk-font-name = \"{font_name}\"\n\
gtk-button-images = 1\n\
gtk-menu-images = 1\n\
gtk-toolbar-style = GTK_TOOLBAR_BOTH_HORIZ\n\
gtk-cursor-theme-name = \"{cursor_theme}\"\n\
gtk-cursor-theme-size = {cursor_size}\n"
    );
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Writes `~/.icons/default/index.theme` so XWayland and fallback libXcursor clients
/// resolve the active ArenaDE cursor theme and size.
pub fn write_default_cursor_theme(
    path: &Path,
    cursor_theme: &str,
    cursor_size: u32,
) -> Result<(), String> {
    let theme = cursor_theme.trim();
    if theme.is_empty() {
        return Ok(());
    }
    let size = cursor_size.clamp(12, 96);
    let content = format!(
        "# Managed by ArenaDE (core_ui::sync)\n\
[Icon Theme]\n\
Name=Default\n\
Comment=Default cursor theme\n\
Inherits={theme}\n\
Size={size}\n"
    );
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Synchronizes `org.gnome.desktop.interface` `cursor-theme` and `cursor-size` via `gsettings`
/// so GTK 3/4, libadwaita, portal, and Electron/browser apps update their cursor live.
pub fn sync_gsettings_cursor(cursor_theme: &str, cursor_size: u32) {
    let theme = cursor_theme.trim();
    if !theme.is_empty() {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "cursor-theme", theme])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let size = cursor_size.clamp(12, 96).to_string();
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "cursor-size", &size])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn sync_session_cursor_env(cursor_theme: &str, cursor_size: u32) {
    let theme = cursor_theme.trim();
    let size_arg = format!("XCURSOR_SIZE={}", cursor_size.clamp(12, 96));
    let theme_arg = (!theme.is_empty()).then(|| format!("XCURSOR_THEME={theme}"));
    let mut args: Vec<&str> = Vec::with_capacity(2);
    if let Some(ref t) = theme_arg {
        args.push(t.as_str());
    }
    args.push(size_arg.as_str());

    let _ = Command::new("dbus-update-activation-environment")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("systemctl")
        .args(["--user", "set-environment"])
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Synchronizes `org.gnome.desktop.interface` `color-scheme` and `gtk-theme` via `gsettings`
/// so `xdg-desktop-portal`, GTK 4/libadwaita, and Electron/browser apps follow the active mode.
pub fn sync_gsettings_theme(gtk_theme: &str, is_dark: bool) {
    let color_scheme = if is_dark {
        "prefer-dark"
    } else {
        "prefer-light"
    };
    let _ = Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "color-scheme",
            color_scheme,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !gtk_theme.is_empty() {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "gtk-theme", gtk_theme])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Synchronizes `cfg` into `config_dir` (normally `~/.config`) without side-effects on KWin D-Bus.
pub fn sync_desktop_appearance_in(config_dir: &Path, cfg: &ArenaConfig) -> Result<(), String> {
    let t = &cfg.theme;
    let font_family = if !cfg.font_family.is_empty() {
        cfg.font_family.as_str().to_string()
    } else {
        "Hack Nerd Font".to_string()
    };
    // ArenaDE renders logical pixels; GTK and Qt font sizes are in points.
    // Convert at the logical 96-DPI baseline; toolkit DPI applies user scaling.
    let font_pt = t.font_size.clamp(9.0, 28.0) * 72.0 / 96.0;
    let qt_font = format!("\"{font_family},{font_pt},-1,5,400,0,0,0,0,0,0,0,0,0,0,1\"");
    let gtk_font = format!("{font_family} {font_pt}");

    // 1. KWin & KDE color scheme + SSD titlebar colors + icons + font
    let (active_bg, active_fg) = if cfg.accent_window_border {
        (t.accent, t.text_on_accent)
    } else {
        (t.bg_panel, t.text_primary)
    };
    let wm_pairs = [
        ("activeBackground", rgb_csv(active_bg)),
        ("activeBlend", rgb_csv(active_bg)),
        ("activeForeground", rgb_csv(active_fg)),
        ("inactiveBackground", rgb_csv(t.bg_window)),
        ("inactiveBlend", rgb_csv(t.bg_window)),
        ("inactiveForeground", rgb_csv(t.text_secondary)),
    ];
    let win_pairs = [
        ("BackgroundNormal", rgb_csv(t.bg_window)),
        ("BackgroundAlternate", rgb_csv(t.bg_panel)),
        ("ForegroundNormal", rgb_csv(t.text_primary)),
        ("ForegroundInactive", rgb_csv(t.text_secondary)),
        ("DecorationFocus", rgb_csv(t.accent)),
        ("DecorationHover", rgb_csv(t.accent)),
    ];
    let view_pairs = [
        ("BackgroundNormal", rgb_csv(t.bg_widget)),
        ("BackgroundAlternate", rgb_csv(t.bg_window)),
        ("ForegroundNormal", rgb_csv(t.text_primary)),
        ("DecorationFocus", rgb_csv(t.accent)),
        ("DecorationHover", rgb_csv(t.accent)),
    ];
    let btn_pairs = [
        ("BackgroundNormal", rgb_csv(t.bg_widget)),
        ("BackgroundAlternate", rgb_csv(t.bg_hover)),
        ("ForegroundNormal", rgb_csv(t.text_primary)),
        ("DecorationFocus", rgb_csv(t.accent)),
        ("DecorationHover", rgb_csv(t.accent)),
    ];
    let sel_pairs = [
        ("BackgroundNormal", rgb_csv(t.accent)),
        ("ForegroundNormal", "255,255,255".to_string()),
    ];
    let effective_icon_theme = cfg.icon_theme.as_str().to_string();
    let icon_pairs = [("Theme", effective_icon_theme.clone())];
    let gen_pairs = [(
        "font",
        format!("{font_family},{font_pt},-1,5,400,0,0,0,0,0"),
    )];

    let kde_pairs = [
        (
            "DoubleClickInterval",
            cfg.mouse_double_click_ms.clamp(100, 1000).to_string(),
        ),
        (
            "WheelScrollLines",
            cfg.mouse_scroll_lines.clamp(1, 20).to_string(),
        ),
    ];

    write_ini_updates(
        &config_dir.join("kdeglobals"),
        &[
            ("WM", &wm_pairs),
            ("Colors:Window", &win_pairs),
            ("Colors:View", &view_pairs),
            ("Colors:Button", &btn_pairs),
            ("Colors:Selection", &sel_pairs),
            ("Icons", &icon_pairs),
            ("General", &gen_pairs),
            ("KDE", &kde_pairs),
        ],
    )?;

    // 2. KWin cursor sync
    let mouse_pairs = [
        ("cursorTheme", cfg.cursor_theme.as_str().to_string()),
        ("cursorSize", cfg.cursor_size.to_string()),
    ];
    write_ini_updates(&config_dir.join("kcminputrc"), &[("Mouse", &mouse_pairs)])?;

    // 3. Ensure kwinrc has SSD decoration section if missing
    let kwin_path = config_dir.join("kwinrc");
    let kwin_raw = std::fs::read_to_string(&kwin_path).unwrap_or_default();
    if !kwin_raw.contains("[org.kde.kdecoration2]") {
        let dec_pairs = [("theme", "Breeze".to_string())];
        write_ini_updates(&kwin_path, &[("org.kde.kdecoration2", &dec_pairs)])?;
    }

    // 4. GTK 3 & GTK 4 synchronization
    let hintstyle = match cfg.font_hinting.as_str() {
        "none" => "hintnone",
        "medium" => "hintmedium",
        "full" => "hintfull",
        _ => "hintslight",
    };
    let gtk_pairs = [
        (
            "gtk-decoration-layout",
            "menu:minimize,maximize,close".to_string(),
        ),
        ("gtk-theme-name", cfg.gtk_theme.as_str().to_string()),
        ("gtk-icon-theme-name", effective_icon_theme.clone()),
        ("gtk-font-name", gtk_font.clone()),
        (
            "gtk-cursor-theme-name",
            cfg.cursor_theme.as_str().to_string(),
        ),
        ("gtk-cursor-theme-size", cfg.cursor_size.to_string()),
        (
            "gtk-application-prefer-dark-theme",
            if t.is_dark { "1" } else { "0" }.to_string(),
        ),
        (
            "gtk-overlay-scrolling",
            if cfg.gtk_overlay_scrolling { "1" } else { "0" }.to_string(),
        ),
        (
            "gtk-xft-antialias",
            if cfg.font_antialias { "1" } else { "0" }.to_string(),
        ),
        (
            "gtk-xft-hinting",
            if cfg.font_hinting.as_str() == "none" {
                "0"
            } else {
                "1"
            }
            .to_string(),
        ),
        ("gtk-xft-hintstyle", hintstyle.to_string()),
        (
            "gtk-xft-dpi",
            (cfg.font_dpi.clamp(72, 192) * 1024).to_string(),
        ),
        (
            "gtk-double-click-time",
            cfg.mouse_double_click_ms.clamp(100, 1000).to_string(),
        ),
    ];
    write_ini_updates(
        &config_dir.join("gtk-3.0/settings.ini"),
        &[("Settings", &gtk_pairs)],
    )?;
    write_ini_updates(
        &config_dir.join("gtk-4.0/settings.ini"),
        &[("Settings", &gtk_pairs)],
    )?;

    // 4b. KDE/KWin font DPI (kcmfonts)
    let kcmfonts_pairs = [("forceFontDPI", cfg.font_dpi.clamp(72, 192).to_string())];
    write_ini_updates(
        &config_dir.join("kcmfonts"),
        &[("General", &kcmfonts_pairs)],
    )?;

    let active_gtk = crate::gtk_theme::GtkThemeVariant::from_name(cfg.gtk_theme.as_str())
        .unwrap_or(if cfg.theme.is_dark {
            crate::gtk_theme::GtkThemeVariant::ArenaDark
        } else {
            crate::gtk_theme::GtkThemeVariant::ArenaLight
        });
    let wp_colors = (!cfg.wallpaper_png.is_empty())
        .then(|| crate::gtk_theme::extract_wallpaper_colors(Path::new(cfg.wallpaper_png.as_str())))
        .flatten()
        .unwrap_or_else(|| {
            crate::gtk_theme::WallpaperColors::from_gradient(
                cfg.wallpaper_top,
                cfg.wallpaper_bottom,
            )
        });
    let gtk_opts = crate::gtk_theme::GtkThemeOptions {
        accent_override: Some(if cfg.auto_accent_from_wallpaper {
            crate::gtk_theme::adapt_accent_for_mode(wp_colors.accent, cfg.theme.is_dark)
        } else {
            cfg.theme.accent
        }),
        accent_window_border: cfg.accent_window_border,
        mica_tint: Some(wp_colors.mica_tint),
    };

    // 5. Qt5ct & Qt6ct synchronization (palette + QSS Fluent 2 style + icon_theme + fonts)
    crate::gtk_theme::install_qt_style_in(config_dir, active_gtk, &gtk_opts)?;
    let qt_font_pairs = [("general", qt_font.clone()), ("fixed", qt_font)];
    for (ct_dir, scheme_sub, qss_sub) in [
        (
            "qt5ct/qt5ct.conf",
            "qt5ct/colors/ArenaDE.conf",
            "qt5ct/qss/arena-win11.qss",
        ),
        (
            "qt6ct/qt6ct.conf",
            "qt6ct/colors/ArenaDE.conf",
            "qt6ct/qss/arena-win11.qss",
        ),
    ] {
        let p = config_dir.join(ct_dir);
        let scheme_path = config_dir.join(scheme_sub);
        let qss_path = config_dir.join(qss_sub);
        write_qt_color_scheme(&scheme_path, cfg)?;
        let qt_app_pairs = [
            ("icon_theme", effective_icon_theme.clone()),
            ("custom_palette", "true".to_string()),
            (
                "color_scheme_path",
                scheme_path.to_string_lossy().into_owned(),
            ),
            ("style", "Fusion".to_string()),
        ];
        let qt_iface_pairs = [("stylesheets", qss_path.to_string_lossy().into_owned())];
        write_ini_updates(
            &p,
            &[
                ("Appearance", &qt_app_pairs),
                ("Interface", &qt_iface_pairs),
                ("Fonts", &qt_font_pairs),
            ],
        )?;
    }

    // 6. ArenaDE Fluent theme (labwc + GTK2/GTK3/GTK4 + Firefox CSD)
    let home_dir = if config_dir.file_name().is_some_and(|n| n == ".config") {
        config_dir.parent().unwrap_or(config_dir)
    } else {
        config_dir
    };
    let gtk2_theme_name = if cfg.gtk_theme.is_empty() {
        active_gtk.theme_name()
    } else {
        cfg.gtk_theme.as_str()
    };
    write_gtk2_rc(
        &home_dir.join(".gtkrc-2.0"),
        gtk2_theme_name,
        &effective_icon_theme,
        &gtk_font,
        cfg.cursor_theme.as_str(),
        cfg.cursor_size,
    )?;
    write_default_cursor_theme(
        &home_dir.join(".icons/default/index.theme"),
        cfg.cursor_theme.as_str(),
        cfg.cursor_size,
    )?;
    crate::fluent_theme::sync_fluent_theme_in(home_dir, config_dir, cfg)?;
    crate::gtk_theme::install_gtk_themes_in(home_dir, config_dir, active_gtk, &gtk_opts)?;
    crate::materials::install_gtk_material_in(home_dir, config_dir, cfg)?;

    Ok(())
}

/// Synchronizes `cfg` into `~/.config` and notifies `kwin_wayland` / `labwc` to reload if active.
pub fn sync_desktop_appearance(cfg: &ArenaConfig) -> Result<(), String> {
    let home = std::env::var_os("HOME").ok_or_else(|| "HOME is not set".to_string())?;
    let config_dir = Path::new(&home).join(".config");
    sync_desktop_appearance_in(&config_dir, cfg)?;
    sync_gsettings_theme(cfg.gtk_theme.as_str(), cfg.theme.is_dark);
    sync_gsettings_cursor(cfg.cursor_theme.as_str(), cfg.cursor_size);

    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        sync_session_cursor_env(cfg.cursor_theme.as_str(), cfg.cursor_size);
        for qdbus in ["qdbus6", "qdbus"] {
            if Command::new(qdbus)
                .args(["org.kde.KWin", "/KWin", "reconfigure"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                break;
            }
        }
        let _ = Command::new("labwc")
            .arg("--reconfigure")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncs_kwin_qt_gtk_files_preserving_unrelated_keys() {
        let tmp = std::env::temp_dir().join(format!("arenade_sync_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("qt6ct")).unwrap();
        std::fs::write(
            tmp.join("kdeglobals"),
            "[KFileDialog Settings]\nShow hidden files=false\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("qt6ct/qt6ct.conf"),
            "[Appearance]\nstyle=Fusion\nicon_theme=Old\n",
        )
        .unwrap();

        let cfg = ArenaConfig {
            // This fixture checks the 14 logical px -> 10.5 pt conversion,
            // independently of the selected theme preset's font size.
            theme: crate::Theme { font_size: 14.0, ..ArenaConfig::default().theme },
            icon_theme: core_arena::InlineStr::from_str_truncate("Fekete"),
            cursor_theme: core_arena::InlineStr::from_str_truncate("Oxygen_Black"),
            cursor_size: 24,
            ..ArenaConfig::default()
        };

        sync_desktop_appearance_in(&tmp, &cfg).unwrap();

        let kde = std::fs::read_to_string(tmp.join("kdeglobals")).unwrap();
        assert!(kde.contains("Show hidden files=false"));
        assert!(kde.contains("Theme=Fekete"));
        assert!(kde.contains("activeBackground="));

        let gtk3 = std::fs::read_to_string(tmp.join("gtk-3.0/settings.ini")).unwrap();
        assert!(gtk3.contains("gtk-font-name=Hack Nerd Font 10.5"));
        let gtk4 = std::fs::read_to_string(tmp.join("gtk-4.0/settings.ini")).unwrap();
        assert!(gtk4.contains("gtk-font-name=Hack Nerd Font 10.5"));
        for settings in [&gtk3, &gtk4] {
            assert!(settings.contains("gtk-decoration-layout=menu:minimize,maximize,close"));
        }
        assert!(kde.contains("font=Hack Nerd Font,10.5,-1,5,400"));
        assert!(gtk3.contains("gtk-icon-theme-name=Fekete"));
        assert!(gtk3.contains("gtk-cursor-theme-name=Oxygen_Black"));

        let qt6 = std::fs::read_to_string(tmp.join("qt6ct/qt6ct.conf")).unwrap();
        assert!(qt6.contains("general=\"Hack Nerd Font,10.5,-1,5,400"));
        assert!(qt6.contains("fixed=\"Hack Nerd Font,10.5,-1,5,400"));
        assert!(qt6.contains("style=Fusion"));
        assert!(qt6.contains("icon_theme=Fekete"));

        let kcm = std::fs::read_to_string(tmp.join("kcminputrc")).unwrap();
        assert!(kcm.contains("cursorTheme=Oxygen_Black"));

        let gtk2 = std::fs::read_to_string(tmp.join(".gtkrc-2.0")).unwrap();
        assert!(gtk2.contains("gtk-theme-name ="));
        assert!(gtk2.contains("gtk-icon-theme-name = \"Fekete\""));
        assert!(gtk2.contains("gtk-cursor-theme-name = \"Oxygen_Black\""));

        let default_cursor =
            std::fs::read_to_string(tmp.join(".icons/default/index.theme")).unwrap();
        assert!(default_cursor.contains("Inherits=Oxygen_Black"));
        assert!(default_cursor.contains("Size=24"));

        let labwc_env = std::fs::read_to_string(tmp.join("labwc/environment")).unwrap();
        assert!(labwc_env.contains("XCURSOR_THEME=Oxygen_Black"));
        assert!(labwc_env.contains("XCURSOR_SIZE=24"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
