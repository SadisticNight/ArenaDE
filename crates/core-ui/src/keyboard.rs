#![forbid(unsafe_code)]

//! Native keyboard configuration shared by the panel and ArenaDE preferences.
use crate::ArenaConfig;
use std::{fmt::Write, path::PathBuf, process::Command};

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

pub fn cosmic_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .contains("cosmic")
        || std::env::var_os("COSMIC_SESSION_SOCK").is_some()
}

pub fn render_cosmic_keyboard(existing: &str, cfg: &ArenaConfig) -> String {
    // Preserve model/rules and any future fields owned by COSMIC.
    let mut out = String::from("(\n");
    for line in existing.lines() {
        let t = line.trim();
        if t == "(" || t == ")" || t.is_empty() {
            continue;
        }
        if ["layout:", "variant:", "options:"]
            .iter()
            .any(|k| t.starts_with(k))
        {
            continue;
        }
        let _ = writeln!(out, "{line}");
    }
    for key in ["rules", "model"] {
        if !existing
            .lines()
            .any(|l| l.trim().starts_with(&format!("{key}:")))
        {
            let _ = writeln!(out, "    {key}: \"\",");
        }
    }
    let _ = writeln!(out, "    layout: {:?},", cfg.kb_layout.as_str());
    let _ = writeln!(out, "    variant: {:?},", cfg.kb_variant.as_str());
    let _ = writeln!(
        out,
        "    options: Some({:?}),",
        cfg.kb_toggle_option.as_str()
    );
    out.push_str(")\n");
    out
}

pub fn apply_cosmic_keyboard(cfg: &ArenaConfig) -> std::io::Result<()> {
    let dir = config_home()
        .ok_or_else(|| std::io::Error::other("No config directory"))?
        .join("cosmic/com.system76.CosmicComp/v1");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("xkb_config");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    std::fs::write(path, render_cosmic_keyboard(&existing, cfg))
}

pub fn select_native_layout(index: usize) -> std::io::Result<bool> {
    let mut cfg = ArenaConfig::load_or_default();
    let layouts: Vec<_> = cfg.kb_layout.as_str().split(',').map(str::trim).collect();
    if index >= layouts.len() {
        return Ok(false);
    }
    let variants: Vec<_> = cfg.kb_variant.as_str().split(',').collect();
    let mut layout = String::new();
    let mut variant = String::new();
    for n in 0..layouts.len() {
        let i = (index + n) % layouts.len();
        if n > 0 {
            layout.push(',');
            variant.push(',');
        }
        layout.push_str(layouts[i]);
        variant.push_str(variants.get(i).copied().unwrap_or(""));
    }
    cfg.kb_layout = core_arena::InlineStr::from_str_truncate(&layout);
    cfg.kb_variant = core_arena::InlineStr::from_str_truncate(&variant);
    if cosmic_session() {
        apply_cosmic_keyboard(&cfg)?;
        return Ok(true);
    }
    if std::env::var_os("LABWC_PID").is_some() {
        let dir = config_home()
            .ok_or_else(|| std::io::Error::other("No config directory"))?
            .join("labwc");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("environment");
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        let mut out = String::new();
        for line in existing.lines() {
            if [
                "XKB_DEFAULT_LAYOUT=",
                "XKB_DEFAULT_VARIANT=",
                "XKB_DEFAULT_OPTIONS=",
            ]
            .iter()
            .any(|k| line.trim_start().starts_with(k))
            {
                continue;
            }
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(
            out,
            "XKB_DEFAULT_LAYOUT={layout}\nXKB_DEFAULT_VARIANT={variant}\nXKB_DEFAULT_OPTIONS={}",
            cfg.kb_toggle_option.as_str()
        );
        std::fs::write(path, out)?;
        return Command::new("labwc")
            .arg("--reconfigure")
            .status()
            .map(|s| s.success());
    }
    Ok(false)
}

pub fn configured_primary_layout() -> Option<String> {
    let base = config_home()?;
    if cosmic_session() {
        let contents =
            std::fs::read_to_string(base.join("cosmic/com.system76.CosmicComp/v1/xkb_config"))
                .ok()?;
        return contents.lines().find_map(|line| {
            line.trim()
                .strip_prefix("layout:")
                .and_then(|s| s.trim().strip_prefix('"'))
                .and_then(|s| s.split('"').next())
                .and_then(|s| s.split(',').next())
                .map(str::to_owned)
        });
    }
    if std::env::var_os("LABWC_PID").is_some() {
        let contents = std::fs::read_to_string(base.join("labwc/environment")).ok()?;
        return contents.lines().find_map(|l| {
            l.trim()
                .strip_prefix("XKB_DEFAULT_LAYOUT=")
                .and_then(|s| s.split(',').next())
                .map(str::to_owned)
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cosmic_preserves_model_and_rules_and_replaces_layouts() {
        let cfg = ArenaConfig {
            kb_layout: core_arena::InlineStr::from_str_truncate("latam,us"),
            ..ArenaConfig::default()
        };
        let result = render_cosmic_keyboard("(\n    rules: \"evdev\",\n    model: \"pc105\",\n    layout: \"us\",\n    variant: \"\",\n    options: None,\n)\n", &cfg);
        assert!(result.contains("model: \"pc105\""));
        assert!(result.contains("rules: \"evdev\""));
        assert!(result.contains("layout: \"latam,us\""));
        assert_eq!(result.matches("layout:").count(), 1);
    }
}
