//! Shared wallpaper material preparation. Call outside frame(), then reuse paint().
use crate::{ArenaConfig, ColorRgba, SurfaceCanvas};
use core_material::{BlurTexture, MaterialKind};
use std::path::Path;
use tiny_skia::Pixmap;

#[derive(Debug)]
pub struct PreparedMaterial {
    texture: BlurTexture,
}
impl PreparedMaterial {
    /// Fast startup path: never decode the wallpaper or run blur when opening a window.
    pub fn cached(cfg: &ArenaConfig) -> Option<Self> {
        if !cfg.window_material.kind.uses_texture() {
            return None;
        }
        if let Some(directory) =
            ArenaConfig::config_path().and_then(|p| p.parent().map(Path::to_path_buf))
        {
            if let Some(material) = Self::cached_in(&directory.join("materials"), cfg) {
                return Some(material);
            }
        }
        // Missing/stale cache: inexpensive opaque gradient until the next Apply.
        Some(Self {
            texture: BlurTexture::from_prepared(gradient(cfg)?)?,
        })
    }
    fn cached_in(directory: &Path, cfg: &ArenaConfig) -> Option<Self> {
        if std::fs::read_to_string(directory.join("mica.key")).ok()? != cache_key(cfg) {
            return None;
        }
        let path = directory.join("mica.png");
        if std::fs::metadata(&path).ok()?.len() > 4 * 1024 * 1024 {
            return None;
        }
        use std::io::Read;
        let mut header = [0; 24];
        std::fs::File::open(&path)
            .ok()?
            .read_exact(&mut header)
            .ok()?;
        if &header[..8] != b"\x89PNG\r\n\x1a\n" {
            return None;
        }
        let w = u32::from_be_bytes(header[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(header[20..24].try_into().ok()?);
        if w == 0 || h == 0 || w > 1024 || h > 1024 {
            return None;
        }
        Some(Self {
            texture: BlurTexture::from_prepared(Pixmap::load_png(path).ok()?)?,
        })
    }
    pub fn from_config(cfg: &ArenaConfig) -> Option<Self> {
        if !cfg.window_material.kind.uses_texture() {
            return None;
        }
        let source = wallpaper(cfg).or_else(|| gradient(cfg))?;
        Some(Self {
            texture: BlurTexture::from_pixmap(&source, cfg.window_material.blur_radius)?,
        })
    }
    pub fn paint(&self, canvas: &mut SurfaceCanvas, tint: ColorRgba, opacity: u8) {
        self.paint_pixmap(canvas.pixmap_mut(), tint, opacity);
    }
    pub fn paint_pixmap(&self, image: &mut Pixmap, tint: ColorRgba, opacity: u8) {
        let (w, h) = (image.width(), image.height());
        let alpha = (u16::from(opacity.min(100)) * 255 / 100) as u8;
        let foreground = [
            premul(tint.r, alpha),
            premul(tint.g, alpha),
            premul(tint.b, alpha),
            alpha,
        ];
        for (i, p) in image
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let back = self.texture.sample_cover(i as u32 % w, i as u32 / w, w, h);
            p.copy_from_slice(&core_material::composite_over(foreground, back));
        }
    }
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        self.texture
            .pixmap()
            .save_png(path)
            .map_err(|e| e.to_string())
    }
}
pub(crate) fn material_uri(path: &Path) -> String {
    use std::fmt::Write;
    let mut uri = String::from("file://");
    for b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(b) {
            uri.push(*b as char);
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri
}

fn cache_key(cfg: &ArenaConfig) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    "arena-material-v2".hash(&mut hash);
    cfg.wallpaper_png.as_str().hash(&mut hash);
    cfg.window_material.blur_radius.hash(&mut hash);
    for c in [cfg.wallpaper_top, cfg.wallpaper_bottom] {
        [c.r, c.g, c.b].hash(&mut hash);
    }
    if let Ok(meta) = std::fs::metadata(cfg.wallpaper_png.as_str()) {
        meta.len().hash(&mut hash);
        meta.modified().ok().hash(&mut hash);
    }
    format!("{:016x}", hash.finish())
}
fn premul(channel: u8, alpha: u8) -> u8 {
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}
fn wallpaper(cfg: &ArenaConfig) -> Option<Pixmap> {
    let path = Path::new(cfg.wallpaper_png.as_str());
    if path.as_os_str().is_empty() {
        return None;
    }
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(1024, 1024).to_rgba8();
    let mut pixmap = Pixmap::new(image.width(), image.height())?;
    // Wallpapers are composited over the configured fallback so all material pixels are opaque.
    let base = [
        cfg.wallpaper_top.r,
        cfg.wallpaper_top.g,
        cfg.wallpaper_top.b,
        255,
    ];
    for (src, dst) in image
        .as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut())
    {
        dst.copy_from_slice(&core_material::composite_over(
            [
                premul(src[0], src[3]),
                premul(src[1], src[3]),
                premul(src[2], src[3]),
                src[3],
            ],
            base,
        ));
    }
    Some(pixmap)
}
fn gradient(cfg: &ArenaConfig) -> Option<Pixmap> {
    let mut image = Pixmap::new(512, 288)?;
    for (i, pixel) in image
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let y = (i / 512) as u32;
        for (c, (a, b)) in [
            (cfg.wallpaper_top.r, cfg.wallpaper_bottom.r),
            (cfg.wallpaper_top.g, cfg.wallpaper_bottom.g),
            (cfg.wallpaper_top.b, cfg.wallpaper_bottom.b),
        ]
        .into_iter()
        .enumerate()
        {
            pixel[c] = ((u32::from(a) * (287 - y) + u32::from(b) * y) / 287) as u8;
        }
        pixel[3] = 255;
    }
    Some(image)
}

/// Append the same prepared material to GTK3, GTK4 and Arena theme stylesheets.
/// GTK cannot read the live Wayland desktop; Mica deliberately uses the wallpaper.
pub fn install_gtk_material_in(
    home: &Path,
    config: &Path,
    cfg: &ArenaConfig,
) -> Result<(), String> {
    let directory = config.join("arenade/materials");
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let texture = PreparedMaterial::from_config(cfg);
    let mut url = String::from("file://");
    if let Some(material) = &texture {
        let path = directory.join("mica.png");
        let file = tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
        material.save_png(file.path())?;
        file.persist(&path).map_err(|e| e.to_string())?;
        std::fs::write(directory.join("mica.key"), cache_key(cfg)).map_err(|e| e.to_string())?;
        for b in path.as_os_str().as_encoded_bytes() {
            use std::fmt::Write;
            if b.is_ascii_alphanumeric() || b"/-._~".contains(b) {
                url.push(*b as char);
            } else {
                let _ = write!(url, "%{b:02X}");
            }
        }
    }
    let opacity = f32::from(cfg.window_material.opacity.min(100)) / 100.0;
    let rule=match cfg.window_material.kind {
        MaterialKind::Solid=>"background-image: none; background-color: @arena_material_tint;".to_string(),
        MaterialKind::Glass=>format!("background-image: none; background-color: alpha(@arena_material_tint, {opacity:.2});"),
        _ if texture.is_some()=>format!("background-image: linear-gradient(alpha(@arena_material_tint, {opacity:.2}), alpha(@arena_material_tint, {opacity:.2})), url(\"{url}\"); background-size: cover; background-repeat: no-repeat;"),
        _=>"background-image: none;".to_string(),
    };
    let css=format!("\n/* Arena shared CPU material */\nwindow.background, window.background:backdrop, headerbar, headerbar:backdrop, window .titlebar, window .titlebar:backdrop {{ {rule} }}\n");
    for version in ["gtk-3.0", "gtk-4.0"] {
        let mut paths = vec![config.join(version).join("arena-win11.css")];
        for theme in ["Arena-Dark", "Arena-Light", "Arena-Acrylic"] {
            paths.push(
                home.join(".local/share/themes")
                    .join(theme)
                    .join(version)
                    .join("gtk.css"),
            );
        }
        for path in paths {
            let existing =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let base = existing
                .split("/* Arena shared CPU material */")
                .next()
                .unwrap_or(&existing);
            let declared = base
                .lines()
                .find_map(|line| line.trim().strip_prefix("@define-color window_bg_color "))
                .unwrap_or("#201e1f;")
                .trim_end_matches(';');
            let opaque = if let Some(channels) = declared.strip_prefix("rgba(") {
                format!(
                    "rgb({})",
                    channels.split(',').take(3).collect::<Vec<_>>().join(",")
                )
            } else {
                declared.to_string()
            };
            let material_css = css.replace(
                "/* Arena shared CPU material */",
                &format!(
                    "/* Arena shared CPU material */\n@define-color arena_material_tint {opaque};"
                ),
            );
            std::fs::write(&path, format!("{}{material_css}", base.trim_end()))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn startup_adopts_prepared_pixels_and_rejects_stale_or_oversized_cache() {
        let root = tempfile::tempdir().unwrap();
        let cfg = ArenaConfig::default();
        let prepared = PreparedMaterial::from_config(&cfg).unwrap();
        prepared.save_png(&root.path().join("mica.png")).unwrap();
        std::fs::write(root.path().join("mica.key"), cache_key(&cfg)).unwrap();
        let loaded = PreparedMaterial::cached_in(root.path(), &cfg).unwrap();
        assert_eq!(
            prepared.texture.pixmap().data(),
            loaded.texture.pixmap().data()
        );
        let mut changed = cfg.clone();
        changed.window_material.blur_radius += 1;
        assert!(PreparedMaterial::cached_in(root.path(), &changed).is_none());
        let mut header = [0u8; 24];
        header[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        header[16..20].copy_from_slice(&8192u32.to_be_bytes());
        header[20..24].copy_from_slice(&8192u32.to_be_bytes());
        std::fs::write(root.path().join("mica.png"), header).unwrap();
        assert!(PreparedMaterial::cached_in(root.path(), &cfg).is_none());
    }
}

#[cfg(test)]
mod shared_tests {
    use super::*;
    #[test]
    fn material_settings_and_gtk_cache_roundtrip() {
        let cfg = ArenaConfig::parse_toml(
            "window_material = \"mica\"\nmaterial_opacity = 65\nmaterial_blur_radius = 255",
        );
        assert_eq!(cfg.window_material.opacity, 65);
        assert_eq!(cfg.window_material.blur_radius, 48);
        assert_eq!(
            ArenaConfig::parse_toml(&cfg.to_toml_string()).window_material,
            cfg.window_material
        );
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join(".config");
        crate::gtk_theme::install_gtk_themes_in(
            root.path(),
            &config,
            crate::gtk_theme::GtkThemeVariant::ArenaDark,
            &crate::gtk_theme::GtkThemeOptions::default(),
        )
        .unwrap();
        install_gtk_material_in(root.path(), &config, &cfg).unwrap();
        let path = config.join("gtk-4.0/arena-win11.css");
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(first.contains("file://"));
        assert!(first.contains("headerbar:backdrop"));
        assert!(first.contains("window .titlebar:backdrop"));
        assert!(config.join("arenade/materials/mica.key").exists());
        install_gtk_material_in(root.path(), &config, &cfg).unwrap();
        assert_eq!(first, std::fs::read_to_string(path).unwrap());
    }
}
