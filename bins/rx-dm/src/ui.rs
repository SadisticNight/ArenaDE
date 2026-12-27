#![forbid(unsafe_code)]

//! Renderizador de la interfaz estilo LightDM (layout Kali) sobre el framebuffer de salvapantallas.

use core::fmt::Write as _;
use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::lock_appearance::{LockAppearance, LockColor};
use core_ui::{ArenaConfig, ColorRgba, LocalTimezone, TextEngine, Theme, UiRect};

use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::core::{
    avatar_artwork_directory, resolve_avatar_candidates, ActiveMenu, Framebuffer, KruelConfig,
    LockState, PowerAction,
};
use tiny_skia::{
    Color, FillRule, FilterQuality, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke,
    Transform,
};

const TOP_BAR_H: u32 = 26;
const CARD_W: u32 = 400;
const CARD_H: u32 = 196;
const AVATAR_SIZE: u32 = 56;
const AVATAR_X: i32 = 36;
const AVATAR_Y: i32 = 44;
const MENU_ITEM_H: u32 = 28;
const MENU_W: u32 = 210;
const POWER_BTN_W: f32 = 28.0;
const SESSION_BTN_W: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiClickAction {
    None,
    Redraw,
    SubmitPassword,
    Power(PowerAction),
}

#[derive(Clone, PartialEq, Eq)]
struct BarCacheKey {
    width: u32,
    clock: InlineStr<32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CardCacheKey {
    pass_chars: usize,
    pass_selected: bool,
    error_msg: Option<&'static str>,
    authenticating: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MenuCacheKey {
    active_menu: ActiveMenu,
    selected_session: usize,
    sessions_len: usize,
    fb_height: u32,
}

pub struct GreeterUi {
    text_engine: TextEngine,
    tz: LocalTimezone,
    bar_pixmap: Option<Pixmap>,
    bar_cache_key: Option<BarCacheKey>,
    cached_bar_layout: (f32, f32, f32),
    card_pixmap: Option<Pixmap>,
    card_cache_key: Option<CardCacheKey>,
    appearance: LockAppearance,
    theme: Theme,
    menu_pixmap: Option<Pixmap>,
    menu_cache_key: Option<MenuCacheKey>,
    avatar_pixmap: Option<Pixmap>,
    config: KruelConfig,
    hostname: InlineStr<64>,
    cached_clock: InlineStr<32>,
    #[cfg(test)]
    bar_redraws: usize,
    #[cfg(test)]
    card_redraws: usize,
    #[cfg(test)]
    menu_redraws: usize,
}

impl GreeterUi {
    pub fn new(appearance: ArenaConfig, username: &str) -> Self {
        let hostname_str = fs::read_to_string("/etc/hostname")
            .map(|s| s.trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "localhost".to_string());
        let hostname = InlineStr::from_str_truncate(&hostname_str);

        let config = KruelConfig::load();
        let logo = appearance.lock_appearance.logo.as_str().trim();
        let avatar_pixmap = load_custom_logo(Path::new(logo)).or_else(|| {
            resolve_avatar_candidates(username, &config)
                .into_iter()
                .find_map(|path| {
                    let circular = path.parent() != Some(avatar_artwork_directory(&config));
                    load_png_avatar(&path, AVATAR_SIZE, circular)
                })
        });
        let mut ui = Self {
            text_engine: TextEngine::new(),
            tz: LocalTimezone::load_system(),
            bar_pixmap: None,
            bar_cache_key: None,
            cached_bar_layout: (100.0, 130.0, 160.0),
            card_pixmap: None,
            card_cache_key: None,
            appearance: appearance.lock_appearance,
            theme: appearance.theme,
            menu_pixmap: None,
            menu_cache_key: None,
            avatar_pixmap,
            config,
            hostname,
            cached_clock: InlineStr::new(),
            #[cfg(test)]
            bar_redraws: 0,
            #[cfg(test)]
            card_redraws: 0,
            #[cfg(test)]
            menu_redraws: 0,
        };
        ui.refresh_clock();
        ui
    }

    pub fn show_prompt_on_start(&self) -> bool {
        self.config.show_prompt_on_start
    }

    pub fn keyboard_layout(&self) -> &str {
        self.config.keyboard_layout.as_str()
    }

    pub fn refresh_clock(&mut self) -> bool {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let formatted = format_clock_at(&self.tz, now_secs);
        if formatted != self.cached_clock {
            self.cached_clock = formatted;
            true
        } else {
            false
        }
    }

    pub fn next_clock_update_delay(&self) -> Duration {
        let (_, _, sec) = self.tz.now_local_hms();
        Duration::from_secs(u64::from(60u8.saturating_sub(sec)).max(1))
    }

    fn top_bar_right_layout(&mut self, fb_width: u32) -> (f32, f32, f32) {
        if self
            .bar_cache_key
            .as_ref()
            .is_some_and(|k| k.width == fb_width && k.clock == self.cached_clock)
        {
            return self.cached_bar_layout;
        }
        let mut right_text: InlineStr<96> = InlineStr::new();
        let _ = write!(
            right_text,
            "{}   {}",
            self.config.keyboard_layout,
            self.cached_clock.as_str()
        );
        let text_w = self
            .text_engine
            .measure_text_width(right_text.as_str(), 13.0, 13.0 * 1.25, false);
        let power_x = (fb_width as f32 - POWER_BTN_W - 6.0).max(160.0);
        let text_x = (power_x - text_w - 10.0).max(130.0);
        let session_x = (text_x - SESSION_BTN_W - 8.0).max(100.0);
        self.cached_bar_layout = (session_x, text_x, power_x);
        self.cached_bar_layout
    }

    /// Procesa un clic izquierdo del ratón en coordenadas del framebuffer.
    pub fn handle_click(
        &mut self,
        fb_width: u32,
        fb_height: u32,
        x: f32,
        y: f32,
        state: &mut LockState,
    ) -> UiClickAction {
        if !state.show_prompt {
            state.show_prompt = true;
            return UiClickAction::Redraw;
        }

        self.refresh_clock();
        let (session_x, _, power_x) = self.top_bar_right_layout(fb_width);

        // Clic en barra superior: botones de sesión o energía.
        if y <= TOP_BAR_H as f32 {
            if x >= session_x && x <= session_x + SESSION_BTN_W {
                state.active_menu = if state.active_menu == ActiveMenu::Session {
                    ActiveMenu::None
                } else {
                    ActiveMenu::Session
                };
                return UiClickAction::Redraw;
            }
            if x >= power_x && x <= power_x + POWER_BTN_W {
                state.active_menu = if state.active_menu == ActiveMenu::Power {
                    ActiveMenu::None
                } else {
                    ActiveMenu::Power
                };
                return UiClickAction::Redraw;
            }
            state.active_menu = ActiveMenu::None;
            return UiClickAction::Redraw;
        }

        // Clic dentro del menú desplegable activo.
        if state.active_menu != ActiveMenu::None {
            let menu_x = (fb_width as f32 - MENU_W as f32 - 8.0).max(0.0);
            let item_count = match state.active_menu {
                ActiveMenu::Session => state.sessions.len().max(1),
                ActiveMenu::Power => 3,
                ActiveMenu::None => 0,
            };
            let menu_h = (item_count as u32 * MENU_ITEM_H + 8) as f32;
            let menu_y = TOP_BAR_H as f32 + 2.0;

            if x >= menu_x && x <= menu_x + MENU_W as f32 && y >= menu_y && y <= menu_y + menu_h {
                let idx = ((y - menu_y - 4.0).max(0.0) as usize) / MENU_ITEM_H as usize;
                match state.active_menu {
                    ActiveMenu::Session => {
                        if idx < state.sessions.len() {
                            state.selected_session = idx;
                        }
                        state.active_menu = ActiveMenu::None;
                        return UiClickAction::Redraw;
                    }
                    ActiveMenu::Power => {
                        state.active_menu = ActiveMenu::None;
                        let action = match idx {
                            0 => PowerAction::Suspend,
                            1 => PowerAction::Reboot,
                            _ => PowerAction::PowerOff,
                        };
                        return UiClickAction::Power(action);
                    }
                    ActiveMenu::None => {}
                }
            }
            state.active_menu = ActiveMenu::None;
            return UiClickAction::Redraw;
        }

        // Clic dentro de la tarjeta de login: botones Cancel / Log In.
        if fb_width >= CARD_W && fb_height >= CARD_H + TOP_BAR_H {
            let card_x = ((fb_width - CARD_W) / 2) as f32;
            let card_y = ((fb_height - CARD_H) / 2) as f32;
            let lx = x - card_x;
            let ly = y - card_y;

            if (116.0..=372.0).contains(&lx) && (80.0..=110.0).contains(&ly) {
                state.password_selected = false;
                return UiClickAction::Redraw;
            }

            if (144.0..=174.0).contains(&ly) {
                if (28.0..=114.0).contains(&lx) {
                    state.wipe_password();
                    state.error_msg = None;
                    state.show_prompt = false;
                    return UiClickAction::Redraw;
                }
                if (286.0..=372.0).contains(&lx) {
                    return UiClickAction::SubmitPassword;
                }
            }
        }

        UiClickAction::None
    }

    /// Dibuja la barra superior, tarjeta estilo LightDM y menús desplegables.
    pub fn draw_overlay(&mut self, fb: &mut Framebuffer<'_>, state: &LockState, bump: &Bump) {
        if !state.show_prompt {
            return;
        }

        self.refresh_clock();
        self.draw_top_bar(fb, bump);
        self.draw_login_card(fb, state);
        if state.active_menu != ActiveMenu::None {
            self.draw_dropdown_menu(fb, state, bump);
        }
    }

    fn draw_top_bar(&mut self, fb: &mut Framebuffer<'_>, bump: &Bump) {
        if fb.width < 120 || fb.height < TOP_BAR_H {
            return;
        }

        let key = BarCacheKey {
            width: fb.width,
            clock: self.cached_clock,
        };
        let needs_alloc = self
            .bar_pixmap
            .as_ref()
            .is_none_or(|p| p.width() != fb.width || p.height() != TOP_BAR_H);
        let needs_redraw = needs_alloc || self.bar_cache_key.as_ref() != Some(&key);

        if needs_redraw {
            let (session_x, text_x, power_x) = self.top_bar_right_layout(fb.width);
            if needs_alloc {
                self.bar_pixmap = Pixmap::new(fb.width, TOP_BAR_H);
            }
            let color = |entry| self.appearance.color(entry, &self.theme);
            let right_text = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{}   {}",
                    self.config.keyboard_layout,
                    self.cached_clock.as_str()
                ),
            );
            let Some(pixmap) = self.bar_pixmap.as_mut() else {
                return;
            };

            pixmap.fill(color(LockColor::Bar).to_tiny_skia());
            draw_rect(
                pixmap,
                0.0,
                (TOP_BAR_H - 1) as f32,
                fb.width as f32,
                1.0,
                Color::from_rgba8(46, 52, 64, 255),
            );

            draw_text_at(
                &mut self.text_engine,
                pixmap,
                self.hostname.as_str(),
                12.0,
                5.0,
                13.0,
                color(LockColor::BarText),
            );

            // Botón selector de sesión (≡).
            draw_rounded_rect(
                pixmap,
                session_x,
                3.0,
                SESSION_BTN_W,
                20.0,
                3.0,
                color(LockColor::BarButton).to_tiny_skia(),
            );
            for row in 0..3 {
                draw_rect(
                    pixmap,
                    session_x + 7.0,
                    8.0 + row as f32 * 4.0,
                    14.0,
                    1.6,
                    color(LockColor::BarText).to_tiny_skia(),
                );
            }

            // Teclado + reloj.
            draw_text_at(
                &mut self.text_engine,
                pixmap,
                right_text,
                text_x,
                5.0,
                13.0,
                color(LockColor::BarText),
            );

            // Botón energía (⏻).
            draw_rounded_rect(
                pixmap,
                power_x,
                3.0,
                POWER_BTN_W,
                20.0,
                3.0,
                color(LockColor::BarButton).to_tiny_skia(),
            );
            let pcx = power_x + POWER_BTN_W * 0.5;
            draw_circle_stroke(
                pixmap,
                pcx,
                13.5,
                5.2,
                color(LockColor::BarText).to_tiny_skia(),
            );
            draw_rect(
                pixmap,
                pcx - 0.9,
                6.5,
                1.8,
                6.0,
                color(LockColor::BarText).to_tiny_skia(),
            );

            self.bar_cache_key = Some(key);
            #[cfg(test)]
            {
                self.bar_redraws += 1;
            }
        }

        if let Some(pixmap) = &self.bar_pixmap {
            blit_pixmap_alpha(fb, pixmap, 0, 0);
        }
    }

    fn draw_dropdown_menu(&mut self, fb: &mut Framebuffer<'_>, state: &LockState, bump: &Bump) {
        let item_count = match state.active_menu {
            ActiveMenu::Session => state.sessions.len().max(1),
            ActiveMenu::Power => 3,
            ActiveMenu::None => return,
        };
        let menu_h =
            (item_count as u32 * MENU_ITEM_H + 8).min(fb.height.saturating_sub(TOP_BAR_H + 8));
        if fb.width < MENU_W + 16 || menu_h < MENU_ITEM_H {
            return;
        }

        let key = MenuCacheKey {
            active_menu: state.active_menu,
            selected_session: state.selected_session,
            sessions_len: state.sessions.len(),
            fb_height: fb.height,
        };
        let needs_alloc = self
            .menu_pixmap
            .as_ref()
            .is_none_or(|p| p.width() != MENU_W || p.height() != menu_h);
        let needs_redraw = needs_alloc || self.menu_cache_key != Some(key);

        if needs_redraw {
            if needs_alloc {
                self.menu_pixmap = Pixmap::new(MENU_W, menu_h);
            }
            let color = |entry| self.appearance.color(entry, &self.theme);
            let Some(pixmap) = self.menu_pixmap.as_mut() else {
                return;
            };
            pixmap.fill(Color::TRANSPARENT);

            draw_rounded_rect(
                pixmap,
                0.0,
                0.0,
                MENU_W as f32,
                menu_h as f32,
                5.0,
                color(LockColor::Menu).to_tiny_skia(),
            );
            draw_rounded_rect_stroke(
                pixmap,
                0.5,
                0.5,
                MENU_W as f32 - 1.0,
                menu_h as f32 - 1.0,
                5.0,
                Color::from_rgba8(58, 66, 80, 255),
            );

            match state.active_menu {
                ActiveMenu::Session => {
                    if state.sessions.is_empty() {
                        draw_text_at(
                            &mut self.text_engine,
                            pixmap,
                            "Sin sesiones detectadas",
                            12.0,
                            10.0,
                            13.0,
                            color(LockColor::BarText),
                        );
                    } else {
                        for (idx, sess) in state.sessions.iter().enumerate() {
                            let y = 4.0 + idx as f32 * MENU_ITEM_H as f32;
                            if y + MENU_ITEM_H as f32 > menu_h as f32 {
                                break;
                            }
                            if idx == state.selected_session {
                                draw_rounded_rect(
                                    pixmap,
                                    4.0,
                                    y,
                                    MENU_W as f32 - 8.0,
                                    MENU_ITEM_H as f32 - 2.0,
                                    4.0,
                                    color(LockColor::BarButton).to_tiny_skia(),
                                );
                            }
                            let prefix = if idx == state.selected_session {
                                "● "
                            } else {
                                "  "
                            };
                            let label =
                                CycleArena::alloc_fmt(bump, format_args!("{prefix}{}", sess.name));
                            draw_text_at(
                                &mut self.text_engine,
                                pixmap,
                                label,
                                10.0,
                                y + 6.0,
                                13.0,
                                color(LockColor::BarText),
                            );
                        }
                    }
                }
                ActiveMenu::Power => {
                    let items = ["Suspender", "Reiniciar", "Apagar"];
                    for (idx, label) in items.iter().enumerate() {
                        let y = 4.0 + idx as f32 * MENU_ITEM_H as f32;
                        draw_text_at(
                            &mut self.text_engine,
                            pixmap,
                            label,
                            14.0,
                            y + 6.0,
                            13.0,
                            color(LockColor::BarText),
                        );
                    }
                }
                ActiveMenu::None => {}
            }

            self.menu_cache_key = Some(key);
            #[cfg(test)]
            {
                self.menu_redraws += 1;
            }
        }

        if let Some(pixmap) = &self.menu_pixmap {
            let origin_x = (fb.width - MENU_W - 8) as usize;
            let origin_y = (TOP_BAR_H + 2) as usize;
            blit_pixmap_alpha(fb, pixmap, origin_x, origin_y);
        }
    }

    fn draw_login_card(&mut self, fb: &mut Framebuffer<'_>, state: &LockState) {
        if fb.width < CARD_W || fb.height < CARD_H + TOP_BAR_H {
            return;
        }

        let pass_chars = state.password.chars().count().min(28);
        let key = CardCacheKey {
            pass_chars,
            pass_selected: state.password_selected,
            error_msg: state.error_msg,
            authenticating: state.authenticating,
        };
        let needs_alloc = self
            .card_pixmap
            .as_ref()
            .is_none_or(|p| p.width() != CARD_W || p.height() != CARD_H);
        let needs_redraw = needs_alloc || self.card_cache_key != Some(key);

        if needs_redraw {
            if needs_alloc {
                self.card_pixmap = Pixmap::new(CARD_W, CARD_H);
            }
            let color = |entry| self.appearance.color(entry, &self.theme);
            let Some(pixmap) = self.card_pixmap.as_mut() else {
                return;
            };
            pixmap.fill(Color::TRANSPARENT);

            draw_rounded_rect(
                pixmap,
                0.0,
                0.0,
                CARD_W as f32,
                CARD_H as f32,
                6.0,
                color(LockColor::Card).to_tiny_skia(),
            );
            draw_rounded_rect_stroke(
                pixmap,
                0.5,
                0.5,
                CARD_W as f32 - 1.0,
                CARD_H as f32 - 1.0,
                6.0,
                Color::from_rgba8(56, 64, 78, 255),
            );

            if let Some(avatar) = &self.avatar_pixmap {
                pixmap.draw_pixmap(
                    AVATAR_X,
                    AVATAR_Y,
                    avatar.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            } else {
                let avatar_radius = AVATAR_SIZE as f32 * 0.5;
                draw_circle(
                    pixmap,
                    AVATAR_X as f32 + avatar_radius,
                    AVATAR_Y as f32 + avatar_radius,
                    avatar_radius,
                    Color::from_rgba8(37, 118, 235, 255),
                );
                let mut initial_buf = [0u8; 4];
                let initial_ch = state
                    .username
                    .chars()
                    .next()
                    .unwrap_or('U')
                    .to_ascii_uppercase();
                let initial = initial_ch.encode_utf8(&mut initial_buf);
                draw_text_at(
                    &mut self.text_engine,
                    pixmap,
                    initial,
                    56.0,
                    57.0,
                    24.0,
                    ColorRgba::rgba(245, 248, 255, 255),
                );
            }

            draw_rounded_rect(
                pixmap,
                116.0,
                40.0,
                256.0,
                30.0,
                3.0,
                color(LockColor::User).to_tiny_skia(),
            );
            draw_rounded_rect_stroke(
                pixmap,
                116.0,
                40.0,
                256.0,
                30.0,
                3.0,
                Color::from_rgba8(62, 70, 86, 255),
            );
            draw_text_at(
                &mut self.text_engine,
                pixmap,
                &state.username,
                126.0,
                46.0,
                14.0,
                color(LockColor::CardText),
            );

            draw_rounded_rect(
                pixmap,
                116.0,
                80.0,
                256.0,
                30.0,
                3.0,
                color(LockColor::Password).to_tiny_skia(),
            );
            draw_rounded_rect_stroke(
                pixmap,
                116.0,
                80.0,
                256.0,
                30.0,
                3.0,
                Color::from_rgba8(59, 130, 246, 210),
            );
            const MASK: &str = "••••••••••••••••••••••••••••";
            let masked = &MASK[..pass_chars * '•'.len_utf8()];
            let pass_display = if masked.is_empty() { "|" } else { masked };
            if state.password_selected {
                draw_rounded_rect(
                    pixmap,
                    120.0,
                    83.0,
                    248.0,
                    24.0,
                    2.0,
                    color(LockColor::Selection).to_tiny_skia(),
                );
            }
            draw_text_at(
                &mut self.text_engine,
                pixmap,
                pass_display,
                126.0,
                86.0,
                14.0,
                color(LockColor::CardText),
            );

            if let Some(err) = state.error_msg {
                draw_text_at(
                    &mut self.text_engine,
                    pixmap,
                    err,
                    116.0,
                    116.0,
                    12.0,
                    color(LockColor::Error),
                );
            } else if state.authenticating {
                draw_text_at(
                    &mut self.text_engine,
                    pixmap,
                    "Verificando...",
                    116.0,
                    116.0,
                    12.0,
                    color(LockColor::BarText),
                );
            }

            draw_rounded_rect(
                pixmap,
                28.0,
                144.0,
                86.0,
                30.0,
                4.0,
                color(LockColor::Cancel).to_tiny_skia(),
            );
            draw_rounded_rect_stroke(
                pixmap,
                28.0,
                144.0,
                86.0,
                30.0,
                4.0,
                Color::from_rgba8(66, 74, 90, 255),
            );
            draw_text_at(
                &mut self.text_engine,
                pixmap,
                "Cancel",
                49.0,
                150.0,
                13.0,
                color(LockColor::ButtonText),
            );

            draw_rounded_rect(
                pixmap,
                286.0,
                144.0,
                86.0,
                30.0,
                4.0,
                color(LockColor::Submit).to_tiny_skia(),
            );
            draw_text_at(
                &mut self.text_engine,
                pixmap,
                "Log In",
                308.0,
                150.0,
                13.0,
                color(LockColor::ButtonText),
            );

            self.card_cache_key = Some(key);
            #[cfg(test)]
            {
                self.card_redraws += 1;
            }
        }

        if let Some(pixmap) = &self.card_pixmap {
            let origin_x = ((fb.width - CARD_W) / 2) as usize;
            let origin_y = ((fb.height - CARD_H) / 2) as usize;
            blit_pixmap_alpha(fb, pixmap, origin_x, origin_y);
        }
    }
}

fn load_custom_logo(path: &Path) -> Option<Pixmap> {
    let image = crate::core::load_image(path)?;
    let resized = image.thumbnail(AVATAR_SIZE, AVATAR_SIZE).to_rgba8();
    let mut pixmap = Pixmap::new(AVATAR_SIZE, AVATAR_SIZE)?;
    let x = (pixmap.width() - resized.width()) / 2;
    let y = (pixmap.height() - resized.height()) / 2;
    let width = pixmap.width();
    for (sx, sy, rgba) in resized.enumerate_pixels() {
        let offset = (((y + sy) * width + x + sx) * 4) as usize;
        let alpha = u16::from(rgba[3]);
        for channel in 0..3 {
            pixmap.data_mut()[offset + channel] =
                ((u16::from(rgba[channel]) * alpha + 127) / 255) as u8;
        }
        pixmap.data_mut()[offset + 3] = rgba[3];
    }
    Some(pixmap)
}

fn load_png_avatar(path: &Path, target_size: u32, circular: bool) -> Option<Pixmap> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.width == 0 || info.height == 0 {
        return None;
    }

    let mut source = Pixmap::new(info.width, info.height)?;
    let (rgba_pixels, _) = buf[..info.buffer_size()].as_chunks::<4>();
    let (source_pixels, _) = source.data_mut().as_chunks_mut::<4>();
    for (rgba, premultiplied) in rgba_pixels.iter().zip(source_pixels) {
        let alpha = u16::from(rgba[3]);
        for channel in 0..3 {
            premultiplied[channel] = ((u16::from(rgba[channel]) * alpha + 127) / 255) as u8;
        }
        premultiplied[3] = rgba[3];
    }

    let size = target_size as f32;
    let side = if circular {
        info.width.min(info.height)
    } else {
        info.width.max(info.height)
    };
    let scale = size / side as f32;
    let offset_x = (size - info.width as f32 * scale) * 0.5;
    let offset_y = (size - info.height as f32 * scale) * 0.5;
    let transform = Transform::from_scale(scale, scale).post_translate(offset_x, offset_y);

    let mask = if circular {
        let mut mask = Mask::new(target_size, target_size)?;
        let circle = PathBuilder::from_oval(Rect::from_xywh(0.0, 0.0, size, size)?)?;
        mask.fill_path(&circle, FillRule::Winding, true, Transform::identity());
        Some(mask)
    } else {
        None
    };

    let mut out = Pixmap::new(target_size, target_size)?;
    let paint = PixmapPaint {
        quality: FilterQuality::Bicubic,
        ..Default::default()
    };
    out.draw_pixmap(0, 0, source.as_ref(), &paint, transform, mask.as_ref());
    Some(out)
}

fn blit_pixmap_alpha(fb: &mut Framebuffer<'_>, pixmap: &Pixmap, origin_x: usize, origin_y: usize) {
    let src = pixmap.data();
    let pw = pixmap.width() as usize;
    let ph = pixmap.height() as usize;
    let fb_w = fb.width as usize;

    for y in 0..ph {
        if origin_y + y >= fb.height as usize {
            break;
        }
        let dst_row = (origin_y + y) * fb_w + origin_x;
        let src_row = y * pw * 4;
        for x in 0..pw {
            if origin_x + x >= fb_w {
                break;
            }
            let s_idx = src_row + x * 4;
            let sa = src[s_idx + 3] as u32;
            if sa == 0 {
                continue;
            }
            let sr = src[s_idx] as u32;
            let sg = src[s_idx + 1] as u32;
            let sb = src[s_idx + 2] as u32;

            let d = fb.pixels[dst_row + x];
            let dr = (d >> 16) & 0xFF;
            let dg = (d >> 8) & 0xFF;
            let db = d & 0xFF;

            let inv_a = 255 - sa;
            let r = (sr + (dr * inv_a) / 255).min(255);
            let g = (sg + (dg * inv_a) / 255).min(255);
            let b = (sb + (db * inv_a) / 255).min(255);
            fb.pixels[dst_row + x] = (0xFF << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

fn draw_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

fn draw_rounded_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn draw_rounded_rect_stroke(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Color,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, color: Color) {
    let Some(rect) = Rect::from_xywh(cx - radius, cy - radius, radius * 2.0, radius * 2.0) else {
        return;
    };
    let Some(path) = PathBuilder::from_oval(rect) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn draw_circle_stroke(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, color: Color) {
    let Some(rect) = Rect::from_xywh(cx - radius, cy - radius, radius * 2.0, radius * 2.0) else {
        return;
    };
    let Some(path) = PathBuilder::from_oval(rect) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: 1.5,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn format_clock_at(tz: &LocalTimezone, unix_secs: i64) -> InlineStr<32> {
    const MONTHS: [&str; 12] = [
        "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
    ];
    let (_, month, day, _) = tz.local_ymd(unix_secs);
    let (hour, min, _) = tz.local_hms(unix_secs);
    let month_name = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("---");
    let mut out = InlineStr::new();
    let _ = write!(out, "{day:02} {month_name}, {hour:02}:{min:02}");
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_text_at(
    text_engine: &mut TextEngine,
    pixmap: &mut Pixmap,
    text: &str,
    x_offset: f32,
    y_offset: f32,
    size: f32,
    color: ColorRgba,
) {
    let max_w = (pixmap.width() as f32 - x_offset).max(2.0);
    let line_height = size * 1.25;
    let mut pm = pixmap.as_mut();
    text_engine.draw_text_line(
        &mut pm,
        text,
        UiRect::new(x_offset, y_offset, max_w, line_height),
        size,
        line_height,
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formats_locally_without_spawning_date() {
        let tz = LocalTimezone::fixed_offset(-3 * 3600);
        // 2026-12-20T03:05:00Z -> 2026-12-20 00:05 in UTC-3
        let formatted = format_clock_at(&tz, 1_797_735_900);
        assert_eq!(formatted.as_str(), "20 dic, 00:05");
    }

    #[test]
    fn ui_pixmap_caches_skip_redraw_when_unchanged_and_invalidate_on_change() {
        let mut ui = GreeterUi::new(ArenaConfig::default(), "demo");
        let mut state = LockState::new("demo");
        state.show_prompt = true;
        let mut pixels = vec![0u32; 800 * 600];
        let mut arena = CycleArena::new();

        arena.scope(|bump| {
            let mut fb = Framebuffer::new(800, 600, &mut pixels);
            ui.draw_overlay(&mut fb, &state, bump);
        });
        assert_eq!(ui.bar_redraws, 1);
        assert_eq!(ui.card_redraws, 1);
        assert_eq!(ui.menu_redraws, 0);

        // Second frame with identical state must reuse cached pixmaps.
        arena.scope(|bump| {
            let mut fb = Framebuffer::new(800, 600, &mut pixels);
            ui.draw_overlay(&mut fb, &state, bump);
        });
        assert_eq!(ui.bar_redraws, 1);
        assert_eq!(ui.card_redraws, 1);

        // Typing a character invalidates only the card cache.
        state.push_char('a');
        arena.scope(|bump| {
            let mut fb = Framebuffer::new(800, 600, &mut pixels);
            ui.draw_overlay(&mut fb, &state, bump);
        });
        assert_eq!(ui.bar_redraws, 1);
        assert_eq!(ui.card_redraws, 2);

        // Opening power menu draws menu once and reuses on next frame.
        state.active_menu = ActiveMenu::Power;
        arena.scope(|bump| {
            let mut fb = Framebuffer::new(800, 600, &mut pixels);
            ui.draw_overlay(&mut fb, &state, bump);
        });
        assert_eq!(ui.menu_redraws, 1);
        arena.scope(|bump| {
            let mut fb = Framebuffer::new(800, 600, &mut pixels);
            ui.draw_overlay(&mut fb, &state, bump);
        });
        assert_eq!(ui.menu_redraws, 1);
    }
}
