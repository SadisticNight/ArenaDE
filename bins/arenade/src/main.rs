#![forbid(unsafe_code)]

//! `arenade`: multi-call binary for all ArenaDE daemons and applets.
//!
//! Dispatches via `argv[0]` basename (symlinks `rx-* -> arenade`) or via
//! `arenade <applet> [args...]`.

use std::path::Path;

const APPLETS: &[&str] = &[
    "rx-about",
    "rx-calc",
    "rx-admin-time",
    "rx-admin-user",
    "rx-askpass",
    "rx-install",
    "rx-audio",
    "rx-bg",
    "rx-clip",
    "rx-config",
    "rx-daemon",
    "rx-display",
    "rx-fm",
    "rx-globalkeys",
    "rx-image",
    "rx-leave",
    "rx-lock",
    "rx-material",
    "rx-menu",
    "rx-mount",
    "rx-net",
    "rx-notify",
    "rx-panel",
    "rx-polkit",
    "rx-power",
    "rx-runner",
    "rx-session",
    "rx-settings",
    "rx-shot",
    "rx-sudo",
    "rx-tasks",
    "rx-terminal",
    "rx-dm",
    "rx-snap",
    "rx-portal",
    "rx-comp",
];

fn dispatch(name: &str) -> bool {
    match name {
        "rx-about" => rx_about::run_main(),
        "rx-calc" => rx_calc::run_main(),
        "rx-admin-time" => rx_admin_time::run_main(),
        "rx-admin-user" => rx_admin_user::run_main(),
        "rx-askpass" => rx_askpass::run_main(),
        "rx-install" => rx_install::run_main(),
        "rx-audio" => rx_audio::run_main(),
        "rx-bg" => rx_bg::run_main(),
        "rx-clip" => rx_clip::run_main(),
        "rx-config" => rx_config::run_main(),
        "rx-daemon" => rx_daemon::run_main(),
        "rx-display" => rx_display::run_main(),
        "rx-fm" => rx_fm::run_main(),
        "rx-globalkeys" => rx_globalkeys::run_main(),
        "rx-image" => rx_image::run_main(),
        "rx-leave" => rx_leave::run_main(),
        "rx-lock" => rx_lock::run_main(),
        "rx-material" => rx_material::run_main(),
        "rx-menu" => rx_menu::run_main(),
        "rx-mount" => rx_mount::run_main(),
        "rx-net" => rx_net::run_main(),
        "rx-notify" => rx_notify::run_main(),
        "rx-panel" => rx_panel::run_main(),
        "rx-polkit" => rx_polkit::run_main(),
        "rx-power" => rx_power::run_main(),
        "rx-runner" => rx_runner::run_main(),
        "rx-session" => rx_session::run_main(),
        "rx-settings" => rx_settings::run_main(),
        "rx-shot" => rx_shot::run_main(),
        "rx-sudo" => rx_sudo::run_main(),
        "rx-tasks" => rx_tasks::run_main(),
        "rx-terminal" => rx_terminal::run_main(),
        "rx-dm" => rx_dm::run_main(),
        "rx-snap" => rx_snap::run_main(),
        "rx-portal" => rx_portal::run_main(),
        "rx-comp" => rx_comp::run_main(),
        _ => return false,
    }
    true
}

fn print_usage() {
    println!("arenade — multi-call binary ({} applets)", APPLETS.len());
    println!("Usage: arenade <applet> [args...]  (or invoke via rx-* symlink)");
    println!("       arenade gtk-theme [--variant Arena-Dark|Arena-Light|Arena-Acrylic] [--accent #RRGGBB] [--from-wallpaper] [--accent-border]");
    println!("Applets:");
    for name in APPLETS {
        println!("  {name}");
    }
}

fn update_ini_section(path: &Path, section: &str, pairs: &[(&str, String)]) -> Result<(), String> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let header = format!("[{section}]");

    if let Some(start_idx) = lines.iter().position(|l| l.trim() == header) {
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
                lines.insert(sec_end, format!("{key}={val}"));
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

    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, out).map_err(|e| format!("write {}: {e}", path.display()))
}

fn run_gtk_theme_cli(args: &mut std::env::Args) {
    use core_ui::gtk_theme::{
        extract_wallpaper_colors, hex_rgb, install_gtk_themes_in, install_qt_style_in,
        parse_hex_color, GtkThemeOptions, GtkThemeVariant, WallpaperColors,
    };
    use core_ui::ArenaConfig;

    let mut variant = GtkThemeVariant::ArenaDark;
    let mut variant_explicit = false;
    let mut from_wallpaper = false;
    let mut opts = GtkThemeOptions::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--variant" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("arenade gtk-theme: --variant requires a value");
                    std::process::exit(2);
                });
                variant = GtkThemeVariant::from_name(&val).unwrap_or_else(|| {
                    eprintln!("arenade gtk-theme: unknown variant '{val}' (expected Arena-Dark, Arena-Light, or Arena-Acrylic)");
                    std::process::exit(2);
                });
                variant_explicit = true;
            }
            "--accent" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("arenade gtk-theme: --accent requires #RRGGBB");
                    std::process::exit(2);
                });
                let color = parse_hex_color(&val).unwrap_or_else(|| {
                    eprintln!("arenade gtk-theme: invalid hex color '{val}'");
                    std::process::exit(2);
                });
                opts.accent_override = Some(color);
            }
            "--from-wallpaper" => {
                from_wallpaper = true;
            }
            "--accent-border" => {
                opts.accent_window_border = true;
            }
            "--help" | "-h" => {
                println!("Usage: arenade gtk-theme [--variant Arena-Dark|Arena-Light|Arena-Acrylic] [--accent #RRGGBB] [--from-wallpaper] [--accent-border]");
                return;
            }
            other => {
                eprintln!("arenade gtk-theme: unknown argument '{other}'");
                std::process::exit(2);
            }
        }
    }

    if from_wallpaper {
        let cfg = ArenaConfig::load_or_default();
        let wp = (!cfg.wallpaper_png.is_empty())
            .then(|| extract_wallpaper_colors(Path::new(cfg.wallpaper_png.as_str())))
            .flatten()
            .unwrap_or_else(|| {
                WallpaperColors::from_gradient(cfg.wallpaper_top, cfg.wallpaper_bottom)
            });
        if opts.accent_override.is_none() {
            opts.accent_override = Some(wp.accent);
        }
        opts.mica_tint = Some(wp.mica_tint);
        println!(
            "Wallpaper colors: accent={}, mica_tint={}",
            hex_rgb(wp.accent),
            hex_rgb(wp.mica_tint)
        );
    }

    let home = std::env::var_os("HOME").unwrap_or_else(|| {
        eprintln!("arenade gtk-theme: HOME is not set");
        std::process::exit(1);
    });
    let home_dir = Path::new(&home);
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home_dir.join(".config"));

    if let Err(e) = install_gtk_themes_in(home_dir, &config_dir, variant, &opts) {
        eprintln!("arenade gtk-theme: {e}");
        std::process::exit(1);
    }

    if let Err(e) = install_qt_style_in(&config_dir, variant, &opts) {
        eprintln!("arenade gtk-theme (qt): {e}");
        std::process::exit(1);
    }
    for (ct_conf, qss_sub) in [
        ("qt5ct/qt5ct.conf", "qt5ct/qss/arena-win11.qss"),
        ("qt6ct/qt6ct.conf", "qt6ct/qss/arena-win11.qss"),
    ] {
        let qss_path = config_dir.join(qss_sub).to_string_lossy().into_owned();
        if let Err(e) = update_ini_section(
            &config_dir.join(ct_conf),
            "Interface",
            &[("stylesheets", qss_path)],
        ) {
            eprintln!("arenade gtk-theme (qt): {e}");
            std::process::exit(1);
        }
    }

    if variant_explicit {
        let gtk_pairs = [
            ("gtk-theme-name", variant.theme_name().to_string()),
            (
                "gtk-application-prefer-dark-theme",
                if variant.is_dark() { "1" } else { "0" }.to_string(),
            ),
        ];
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            if let Err(e) = update_ini_section(&config_dir.join(sub), "Settings", &gtk_pairs) {
                eprintln!("arenade gtk-theme: {e}");
                std::process::exit(1);
            }
        }
        let cfg = ArenaConfig::load_or_default();
        let font_family = if cfg.font_family.is_empty() {
            "Hack Nerd Font"
        } else {
            cfg.font_family.as_str()
        };
        let font_pt = cfg.theme.font_size.clamp(9.0, 28.0) * 72.0 / 96.0;
        let gtk_font = format!("{font_family} {font_pt}");
        if let Err(e) = core_ui::sync::write_gtk2_rc(
            &home_dir.join(".gtkrc-2.0"),
            variant.theme_name(),
            cfg.icon_theme.as_str(),
            &gtk_font,
            cfg.cursor_theme.as_str(),
            cfg.cursor_size,
        ) {
            eprintln!("arenade gtk-theme (gtk2): {e}");
            std::process::exit(1);
        }
        core_ui::sync::sync_gsettings_theme(variant.theme_name(), variant.is_dark());
    }

    println!(
        "Installed pure-Rust Win11 GTK 2/3/4 + Qt5/Qt6 themes in {} and '{}' in {}",
        home_dir.join(".local/share/themes").display(),
        variant.theme_name(),
        config_dir.display()
    );
}

fn main() {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let base = Path::new(&argv0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    if dispatch(base) {
        return;
    }

    match args.next().as_deref() {
        Some("--list") | Some("-l") => {
            for name in APPLETS {
                println!("{name}");
            }
        }
        Some("--help") | Some("-h") | None => {
            print_usage();
        }
        Some("gtk-theme") | Some("theme") => {
            run_gtk_theme_cli(&mut args);
        }
        Some(sub) => {
            core_arena::set_subcommand_dispatch(true);
            if !dispatch(sub) {
                eprintln!("arenade: unknown applet '{sub}'");
                print_usage();
                std::process::exit(2);
            }
        }
    }
}
