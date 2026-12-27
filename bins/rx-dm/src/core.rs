#![forbid(unsafe_code)]

//! Núcleo de `Kruel-DM`: framebuffer, salvapantallas en bucle y estado del bloqueo en Rust puro.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use core_arena::InlineStr;

use crate::savers::XorShift64;

/// Color en formato `0xAARRGGBB` (compatible con `XRGB8888`/`ARGB8888` en Wayland y X11).
pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Framebuffer 2D de píxeles `ARGB8888`/`XRGB8888`.
pub struct Framebuffer<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a mut [u32],
}

impl<'a> Framebuffer<'a> {
    pub fn new(width: u32, height: u32, pixels: &'a mut [u32]) -> Self {
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn clear(&mut self, color: u32) {
        self.pixels.fill(color);
    }

    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height {
            let idx = (y as u32 * self.width + x as u32) as usize;
            if let Some(p) = self.pixels.get_mut(idx) {
                *p = color;
            }
        }
    }
}

/// Trait común para todos los salvapantallas animados en Rust puro.
pub trait Screensaver {
    fn resize(&mut self, width: u32, height: u32);
    fn advance(&mut self, dt_secs: f32) -> bool;
    fn draw(&mut self, fb: &mut Framebuffer<'_>);
    fn next_frame_delay(&self) -> Option<Duration>;
}

#[derive(Clone, Copy)]
struct Star {
    x: f32,
    y: f32,
    z: f32,
}

/// Salvapantallas 3D clásico de campo de estrellas (`Starfield`).
pub struct Starfield {
    width: u32,
    height: u32,
    stars: Vec<Star>,
    rng: XorShift64,
    speed: f32,
    background: u32,
}

impl Starfield {
    pub fn new(width: u32, height: u32, count: usize, background: u32) -> Self {
        let mut rng = XorShift64::new(0x4B52_5545_4C5F_444D);
        let mut stars = Vec::with_capacity(count);
        for _ in 0..count {
            stars.push(Self::spawn_star(&mut rng, true));
        }
        Self {
            width: width.max(1),
            height: height.max(1),
            stars,
            rng,
            speed: 0.75,
            background,
        }
    }

    fn spawn_star(rng: &mut XorShift64, random_z: bool) -> Star {
        Star {
            x: rng.next_f32() * 2.0 - 1.0,
            y: rng.next_f32() * 2.0 - 1.0,
            z: if random_z {
                0.05 + rng.next_f32() * 0.95
            } else {
                1.0
            },
        }
    }
}

impl Screensaver for Starfield {
    fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
    }

    fn advance(&mut self, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.0, 0.1);
        for star in &mut self.stars {
            star.z -= self.speed * dt;
            if star.z <= 0.02 {
                *star = Self::spawn_star(&mut self.rng, false);
            }
        }
        true
    }

    fn draw(&mut self, fb: &mut Framebuffer<'_>) {
        fb.clear(self.background);
        let half_w = self.width as f32 * 0.5;
        let half_h = self.height as f32 * 0.5;
        let scale = half_w.min(half_h);

        for star in &self.stars {
            let sx = (star.x / star.z) * scale + half_w;
            let sy = (star.y / star.z) * scale + half_h;
            let brightness = ((1.0 - star.z).clamp(0.0, 1.0) * 255.0) as u8;
            let color = argb(255, brightness, brightness, brightness.saturating_add(20));

            let ix = sx as i32;
            let iy = sy as i32;
            fb.set_pixel(ix, iy, color);
            if star.z < 0.45 {
                fb.set_pixel(ix + 1, iy, color);
                fb.set_pixel(ix, iy + 1, color);
            }
        }
    }

    fn next_frame_delay(&self) -> Option<Duration> {
        Some(Duration::from_millis(16))
    }
}

pub fn load_image(path: &Path) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    reader.decode().ok()
}

struct BackgroundFrame {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
    end_ms: u32,
}

impl BackgroundFrame {
    fn new(image: image::RgbaImage, base: u32, end_ms: u32) -> Self {
        let pixels = image
            .pixels()
            .map(|pixel| {
                let a = u32::from(pixel[3]);
                let blend = |channel: u8, shift: u32| {
                    ((u32::from(channel) * a + ((base >> shift) & 255u32) * (255 - a)) / 255u32)
                        as u8
                };
                argb(
                    255,
                    blend(pixel[0], 16),
                    blend(pixel[1], 8),
                    blend(pixel[2], 0),
                )
            })
            .collect();
        Self {
            width: image.width() as usize,
            height: image.height() as usize,
            pixels,
            end_ms,
        }
    }

    fn scale_into(&self, width: u32, height: u32, dst: &mut Vec<u32>) {
        let width = width as usize;
        let height = height as usize;
        dst.resize(width * height, 0);
        if width == 0 || height == 0 {
            return;
        }
        let (crop_w, crop_h) = if self.width * height > self.height * width {
            ((self.height * width / height).max(1), self.height)
        } else {
            (self.width, (self.width * height / width).max(1))
        };
        let left = (self.width - crop_w) / 2;
        let top = (self.height - crop_h) / 2;
        for (y, row) in dst.chunks_exact_mut(width).take(height).enumerate() {
            let src_y = top + y * crop_h / height;
            let src = &self.pixels[src_y * self.width + left..][..crop_w];
            if crop_w == width {
                row.copy_from_slice(src);
            } else {
                for (x, pixel) in row.iter_mut().enumerate() {
                    *pixel = src[x * crop_w / width];
                }
            }
        }
    }
}

const MAX_SCALED_BACKGROUNDS: usize = 4;

struct ScaledBackground {
    width: u32,
    height: u32,
    frame_idx: usize,
    pixels: Vec<u32>,
}

struct LoopFrames {
    frames: Vec<BackgroundFrame>,
    current_frame: usize,
    elapsed_ms: f64,
    base: u32,
    scaled_cache: Vec<ScaledBackground>,
}

impl LoopFrames {
    fn still(path: &Path, base: u32) -> Self {
        let frames = load_image(path)
            .map(|image| vec![BackgroundFrame::new(image.into_rgba8(), base, 1)])
            .unwrap_or_default();
        Self {
            frames,
            current_frame: 0,
            elapsed_ms: 0.0,
            base,
            scaled_cache: Vec::new(),
        }
    }

    fn gif(path: &Path, base: u32) -> Option<Self> {
        use image::{AnimationDecoder as _, ImageDecoder as _};

        let mut decoder = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
            fs::File::open(path).ok()?,
        ))
        .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1920);
        limits.max_image_height = Some(1080);
        decoder.set_limits(limits).ok()?;
        let mut frames = Vec::new();
        let mut bytes = 0;
        let mut end_ms = 0u32;
        for frame in decoder.into_frames() {
            let frame = frame.ok()?;
            bytes += frame.buffer().as_raw().len();
            if bytes > 96 * 1024 * 1024 || frames.len() >= 600 {
                return None;
            }
            let (numer, denom) = frame.delay().numer_denom_ms();
            end_ms += (numer / denom).clamp(20, 60_000);
            frames.push(BackgroundFrame::new(frame.into_buffer(), base, end_ms));
        }
        (!frames.is_empty()).then_some(Self {
            frames,
            current_frame: 0,
            elapsed_ms: 0.0,
            base,
            scaled_cache: Vec::new(),
        })
    }
}

impl Screensaver for LoopFrames {
    fn resize(&mut self, _width: u32, _height: u32) {}

    fn advance(&mut self, dt_secs: f32) -> bool {
        if self.frames.len() <= 1 {
            return false;
        }
        let Some(last) = self.frames.last() else {
            return false;
        };
        let prev = self.current_frame;
        self.elapsed_ms =
            (self.elapsed_ms + f64::from(dt_secs.max(0.0)) * 1000.0) % f64::from(last.end_ms);
        self.current_frame = self
            .frames
            .partition_point(|frame| f64::from(frame.end_ms) <= self.elapsed_ms)
            .min(self.frames.len() - 1);
        self.current_frame != prev
    }

    fn draw(&mut self, fb: &mut Framebuffer<'_>) {
        if self.frames.is_empty() {
            fb.clear(self.base);
            return;
        }
        let frame_idx = self.current_frame.min(self.frames.len() - 1);
        let width = fb.width;
        let height = fb.height;
        if width == 0 || height == 0 {
            return;
        }
        let needed = (width as usize) * (height as usize);
        if fb.pixels.len() < needed {
            return;
        }

        if let Some(pos) = self
            .scaled_cache
            .iter()
            .position(|entry| entry.width == width && entry.height == height)
        {
            if self.scaled_cache[pos].frame_idx != frame_idx {
                self.frames[frame_idx].scale_into(
                    width,
                    height,
                    &mut self.scaled_cache[pos].pixels,
                );
                self.scaled_cache[pos].frame_idx = frame_idx;
            }
            fb.pixels[..needed].copy_from_slice(&self.scaled_cache[pos].pixels);
            return;
        }

        if self.scaled_cache.len() >= MAX_SCALED_BACKGROUNDS {
            self.scaled_cache.remove(0);
        }
        let mut pixels = Vec::new();
        self.frames[frame_idx].scale_into(width, height, &mut pixels);
        fb.pixels[..needed].copy_from_slice(&pixels);
        self.scaled_cache.push(ScaledBackground {
            width,
            height,
            frame_idx,
            pixels,
        });
    }

    fn next_frame_delay(&self) -> Option<Duration> {
        if self.frames.len() <= 1 {
            return None;
        }
        let current = self.frames.get(self.current_frame)?;
        let remaining_ms = (f64::from(current.end_ms) - self.elapsed_ms)
            .ceil()
            .clamp(10.0, 60_000.0) as u64;
        Some(Duration::from_millis(remaining_ms))
    }
}

pub fn make_screensaver(
    cfg: &core_ui::ArenaConfig,
    width: u32,
    height: u32,
) -> Box<dyn Screensaver> {
    use core_ui::lock_appearance::{LockBackground, LockColor};

    let lock = &cfg.lock_appearance;
    let color = lock.color(LockColor::Background, &cfg.theme);
    let channel = |value| (u16::from(value) * u16::from(color.a) / 255) as u8;
    let base = argb(255, channel(color.r), channel(color.g), channel(color.b));
    let path = Path::new(lock.image.as_str().trim());
    match lock.background {
        LockBackground::Static => Box::new(LoopFrames::still(path, base)),
        LockBackground::Gif => match LoopFrames::gif(path, base) {
            Some(animation) => Box::new(animation),
            None => Box::new(Starfield::new(width, height, 320, base)),
        },
        LockBackground::Matrix => Box::new(crate::savers::matrix::Matrix::new(width, height, base)),
        LockBackground::Stars => Box::new(Starfield::new(width, height, 320, base)),
    }
}

/// Configuración de `Kruel-DM` (estilo `lightdm-gtk-greeter.conf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KruelConfig {
    pub distro_avatar_directory: Option<PathBuf>,
    pub default_user_image: Option<PathBuf>,
    pub keyboard_layout: String,
    pub show_prompt_on_start: bool,
}

impl Default for KruelConfig {
    fn default() -> Self {
        Self {
            distro_avatar_directory: None,
            default_user_image: None,
            keyboard_layout: "latam".to_string(),
            show_prompt_on_start: false,
        }
    }
}

fn detect_system_keyboard_layout() -> Option<String> {
    if let Ok(layout) = env::var("XKB_DEFAULT_LAYOUT") {
        let first = layout.split(',').next().unwrap_or("").trim();
        if !first.is_empty() {
            return Some(first.to_string());
        }
    }
    let content = fs::read_to_string("/etc/default/keyboard").ok()?;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "XKBLAYOUT" {
            let trimmed = val.trim().trim_matches('"').trim_matches('\'');
            let first = trimmed.split(',').next().unwrap_or("").trim();
            if !first.is_empty() {
                return Some(first.to_string());
            }
        }
    }
    None
}

impl KruelConfig {
    /// Carga `~/.config/kruel-dm/kruel-dm.conf` o `/etc/kruel-dm/kruel-dm.conf`.
    pub fn load() -> Self {
        let mut cfg = Self::default();
        if let Some(layout) = detect_system_keyboard_layout() {
            cfg.keyboard_layout = layout;
        }
        let candidates = [
            env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .map(|d| d.join("kruel-dm/kruel-dm.conf")),
            Some(PathBuf::from("/etc/kruel-dm/kruel-dm.conf")),
        ];

        for path in candidates.into_iter().flatten() {
            if let Ok(content) = fs::read_to_string(&path) {
                cfg.parse_str(&content);
                break;
            }
        }
        cfg
    }

    pub fn parse_str(&mut self, content: &str) {
        for raw in content.lines() {
            let line = raw.trim();
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with(';')
                || line.starts_with('[')
            {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "distro-avatar-directory" if !val.is_empty() => {
                    self.distro_avatar_directory = Some(PathBuf::from(val));
                }
                "default-user-image" if !val.is_empty() => {
                    self.default_user_image = Some(PathBuf::from(val));
                }
                "keyboard-layout" if !val.is_empty() => {
                    self.keyboard_layout = val.to_string();
                }
                "show-prompt-on-start" => {
                    self.show_prompt_on_start = matches!(val, "true" | "1" | "yes");
                }
                _ => {}
            }
        }
    }
}

pub fn avatar_artwork_directory(cfg: &KruelConfig) -> &Path {
    cfg.distro_avatar_directory
        .as_deref()
        .unwrap_or_else(|| Path::new("/usr/local/share/arenade/lock-avatars"))
}

/// Devuelve los avatares de distribución configurados y después los candidatos de LightDM.
pub fn resolve_avatar_candidates(username: &str, cfg: &KruelConfig) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let directory = avatar_artwork_directory(cfg);
    let selected = core_arena::system_avatar_name();
    candidates.push(directory.join(selected));
    if selected != "arenade.png" {
        candidates.push(directory.join("arenade.png"));
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".face"));
        candidates.push(home.join(".face.icon"));
    }
    candidates.push(PathBuf::from(format!(
        "/var/lib/AccountsService/icons/{username}"
    )));
    if let Some(default_img) = &cfg.default_user_image {
        let raw = default_img.to_string_lossy();
        if let Some(icon_name) = raw.strip_prefix('#') {
            candidates.push(PathBuf::from(format!(
                "/usr/share/icons/hicolor/128x128/emblems/{icon_name}.png"
            )));
            candidates.push(PathBuf::from(format!(
                "/usr/share/icons/hicolor/64x64/emblems/{icon_name}.png"
            )));
            candidates.push(PathBuf::from(format!("/usr/share/pixmaps/{icon_name}.png")));
        } else {
            candidates.push(default_img.clone());
        }
    }
    candidates.push(PathBuf::from(
        "/usr/share/icons/hicolor/128x128/emblems/emblem-kali.png",
    ));
    candidates.push(PathBuf::from(
        "/usr/share/icons/hicolor/64x64/emblems/emblem-kali.png",
    ));
    candidates.into_iter().filter(|p| p.is_file()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    X11,
    Wayland,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    pub name: String,
    pub exec: String,
    pub kind: SessionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMenu {
    None,
    Session,
    Power,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Suspend,
    Reboot,
    PowerOff,
}

/// Descubre sesiones instaladas en `/usr/share/xsessions` y `/usr/share/wayland-sessions`.
pub fn discover_sessions() -> Vec<SessionEntry> {
    let mut sessions = Vec::new();
    collect_sessions_from_dir(
        Path::new("/usr/share/wayland-sessions"),
        SessionKind::Wayland,
        &mut sessions,
    );
    collect_sessions_from_dir(
        Path::new("/usr/share/xsessions"),
        SessionKind::X11,
        &mut sessions,
    );
    sessions.sort_by_key(|a| a.name.to_lowercase());
    sessions
}

fn collect_sessions_from_dir(dir: &Path, kind: SessionKind, out: &mut Vec<SessionEntry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let mut name = None;
        let mut exec = None;
        let mut hidden = false;
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('[') && line != "[Desktop Entry]" {
                break;
            }
            if let Some(v) = line.strip_prefix("Name=") {
                if name.is_none() {
                    name = Some(v.trim().to_string());
                }
            } else if let Some(v) = line.strip_prefix("Exec=") {
                if exec.is_none() {
                    exec = Some(v.trim().to_string());
                }
            } else if line == "Hidden=true" || line == "NoDisplay=true" {
                hidden = true;
            }
        }
        if !hidden {
            if let (Some(name), Some(exec)) = (name, exec) {
                out.push(SessionEntry { name, exec, kind });
            }
        }
    }
}

/// Estado del bloqueo y buffer seguro de contraseña.
pub struct LockState {
    pub username: String,
    pub password: InlineStr<128>,
    pub password_selected: bool,
    pub authenticating: bool,
    pub error_msg: Option<&'static str>,
    pub unlocked: bool,
    pub show_prompt: bool,
    pub sessions: Vec<SessionEntry>,
    pub selected_session: usize,
    pub active_menu: ActiveMenu,
}

impl LockState {
    pub fn new(username: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: InlineStr::new(),
            password_selected: false,
            authenticating: false,
            error_msg: None,
            unlocked: false,
            show_prompt: false,
            sessions: discover_sessions(),
            selected_session: 0,
            active_menu: ActiveMenu::None,
        }
    }

    pub fn push_char(&mut self, ch: char) {
        self.show_prompt = true;
        if ch.is_control() {
            return;
        }
        if self.password_selected {
            self.wipe_password();
        }
        self.password.push_char(ch);
    }

    pub fn pop_char(&mut self) {
        self.show_prompt = true;
        if self.password_selected {
            self.wipe_password();
        } else {
            self.password.pop_char();
        }
    }

    /// Sobrescribe la memoria de la contraseña antes de vaciarla.
    pub fn wipe_password(&mut self) {
        self.password_selected = false;
        self.password.clear();
        while self.password.push_char('\0') {}
        self.password.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starfield_renders_without_panics() {
        let mut buf = vec![0u32; 320 * 240];
        let mut saver = Starfield::new(320, 240, 250, 0xff05070e);
        let mut fb = Framebuffer::new(320, 240, &mut buf);
        assert!(saver.advance(0.016));
        saver.draw(&mut fb);
        assert!(buf.iter().any(|&p| p != 0));
    }

    #[test]
    fn password_wipe_clears_buffer() {
        let mut state = LockState::new("demo");
        state.push_char('a');
        state.push_char('b');
        assert_eq!(state.password.len(), 2);
        state.wipe_password();
        assert!(state.password.is_empty());
    }

    #[test]
    fn static_background_does_not_animate_and_caches_scaled_buffer() {
        let mut lf = LoopFrames {
            frames: vec![BackgroundFrame {
                width: 2,
                height: 2,
                pixels: vec![0xFF112233, 0xFF445566, 0xFF778899, 0xFFAABBCC],
                end_ms: 1,
            }],
            current_frame: 0,
            elapsed_ms: 0.0,
            base: 0xFF000000,
            scaled_cache: Vec::new(),
        };
        assert!(!lf.advance(0.5));
        assert!(lf.next_frame_delay().is_none());

        let mut buf = vec![0u32; 4 * 4];
        let mut fb = Framebuffer::new(4, 4, &mut buf);
        lf.draw(&mut fb);
        assert_eq!(lf.scaled_cache.len(), 1);
        assert_eq!(buf[0], 0xFF112233);

        // Second draw at same resolution hits cache without adding entries.
        buf.fill(0);
        let mut fb2 = Framebuffer::new(4, 4, &mut buf);
        lf.draw(&mut fb2);
        assert_eq!(lf.scaled_cache.len(), 1);
        assert_eq!(buf[0], 0xFF112233);
    }
}
