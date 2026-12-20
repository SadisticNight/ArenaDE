#![forbid(unsafe_code)]

//! Reusable, event-driven workers with one replaceable pending request/result.
//! Replacement is suitable for previews and brightness. Ordered edits are admitted
//! one at a time by the UI, so an autostart operation is never replaced.
use std::sync::{Arc, Condvar, Mutex};

struct State<Q, R> {
    pending: Option<Q>,
    result: Option<R>,
    stopped: bool,
}

pub(super) struct Worker<Q, R> {
    shared: Arc<(Mutex<State<Q, R>>, Condvar)>,
}

impl<Q: Send + 'static, R: Send + 'static> Worker<Q, R> {
    pub(super) fn start(
        name: &str,
        waker: Option<core_ui::WakeHandle>,
        mut run: impl FnMut(Q) -> R + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new((
            Mutex::new(State {
                pending: None,
                result: None,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let (lock, ready) = &*worker;
                loop {
                    let request = {
                        let Ok(state) = lock.lock() else { return };
                        let Ok(mut state) =
                            ready.wait_while(state, |s| s.pending.is_none() && !s.stopped)
                        else {
                            return;
                        };
                        if state.stopped {
                            return;
                        }
                        state.pending.take().expect("pending request")
                    };
                    let result = run(request);
                    let Ok(mut state) = lock.lock() else { return };
                    if state.stopped {
                        return;
                    }
                    state.result = Some(result);
                    drop(state);
                    if let Some(waker) = &waker {
                        waker.wake();
                    }
                }
            })?;
        Ok(Self { shared })
    }

    pub(super) fn submit(&self, request: Q) {
        let (lock, ready) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.pending = Some(request);
            ready.notify_one();
        }
    }

    pub(super) fn take_result(&self) -> Option<R> {
        self.shared.0.lock().ok()?.result.take()
    }
}

impl<Q, R> Drop for Worker<Q, R> {
    fn drop(&mut self) {
        let (lock, ready) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.stopped = true;
            state.pending = None;
            ready.notify_one();
        }
        // Never join a worker doing IO while closing the window.
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct PreviewKey {
    material: core_ui::Material,
    path: core_arena::InlineStr<128>,
    gradient: (core_ui::ColorRgba, core_ui::ColorRgba),
}
impl PreviewKey {
    pub(super) fn of(cfg: &core_ui::ArenaConfig) -> Self {
        // Opacity is composed by the canvas and never invalidates the texture.
        let mut material = cfg.window_material;
        material.opacity = 100;
        Self {
            material,
            path: cfg.wallpaper_png,
            gradient: (cfg.wallpaper_top, cfg.wallpaper_bottom),
        }
    }
}

pub(super) struct Preview {
    pub key: PreviewKey,
    pub colors: core_ui::gtk_theme::WallpaperColors,
    pub material: Option<Arc<core_ui::materials::PreparedMaterial>>,
}

/// A single color snapshot; changing blur/opacity never decodes the image for
/// color extraction again. A new path or gradient replaces the snapshot.
type CachedColors = (
    core_arena::InlineStr<128>,
    (core_ui::ColorRgba, core_ui::ColorRgba),
    core_ui::gtk_theme::WallpaperColors,
);

#[derive(Default)]
pub(super) struct PreviewBuilder {
    colors: Option<CachedColors>,
}
impl PreviewBuilder {
    pub(super) fn prepare(&mut self, cfg: core_ui::ArenaConfig) -> Preview {
        let gradient = (cfg.wallpaper_top, cfg.wallpaper_bottom);
        let colors = match self.colors {
            Some((path, previous_gradient, colors))
                if path == cfg.wallpaper_png && previous_gradient == gradient =>
            {
                colors
            }
            _ => {
                let colors = wallpaper_colors(&cfg);
                self.colors = Some((cfg.wallpaper_png, gradient, colors));
                colors
            }
        };
        Preview {
            key: PreviewKey::of(&cfg),
            colors,
            material: core_ui::materials::PreparedMaterial::from_config(&cfg).map(Arc::new),
        }
    }
}

pub(super) type BacklightWorker = Worker<(u64, core_arena::InlineStr<64>, u32), (u64, bool)>;
pub(super) type AutostartResult = Result<Vec<super::backends::XdgAutostartItem>, &'static str>;

pub(super) fn wallpaper_colors(cfg: &core_ui::ArenaConfig) -> core_ui::gtk_theme::WallpaperColors {
    (!cfg.wallpaper_png.is_empty())
        .then(|| {
            core_ui::gtk_theme::extract_wallpaper_colors(std::path::Path::new(
                cfg.wallpaper_png.as_str(),
            ))
        })
        .flatten()
        .unwrap_or_else(|| {
            core_ui::gtk_theme::WallpaperColors::from_gradient(
                cfg.wallpaper_top,
                cfg.wallpaper_bottom,
            )
        })
}

pub(super) enum AutostartEdit {
    Save(super::backends::XdgAutostartItem),
    Delete(core_arena::InlineStr<64>),
}

pub(super) fn edit_autostart(
    edit: AutostartEdit,
) -> Result<Vec<super::backends::XdgAutostartItem>, &'static str> {
    let ok = match edit {
        AutostartEdit::Save(item) => super::backends::save_xdg_autostart_item(&item),
        AutostartEdit::Delete(name) => super::backends::delete_xdg_autostart_item(name.as_str()),
    };
    if ok {
        Ok(super::backends::load_xdg_autostart())
    } else {
        Err("No se pudo actualizar el autoarranque")
    }
}

pub(super) fn apply_accent(
    cfg: &mut core_ui::ArenaConfig,
    colors: core_ui::gtk_theme::WallpaperColors,
) {
    if matches!(cfg.window_material.kind.as_str(), "mica" | "acrylic") {
        core_ui::gtk_theme::apply_mica_to_theme(&mut cfg.theme, colors.mica_tint);
    }
    let accent = core_ui::gtk_theme::adapt_accent_for_mode(colors.accent, cfg.theme.is_dark);
    cfg.theme.accent = accent;
    cfg.theme.border_focus = accent;
    cfg.theme.text_on_accent = core_ui::gtk_theme::contrast_fg(accent);
}

/// System catalogues are loaded once after opening, on a reusable worker.
pub(super) struct Discovery {
    pub gtk_themes: Vec<core_arena::InlineStr<64>>,
    pub icon_themes: Vec<core_arena::InlineStr<64>>,
    pub cursor_themes: Vec<core_arena::InlineStr<64>>,
    pub font_families: Vec<core_arena::InlineStr<64>>,
    pub xkb_layouts: Vec<core_arena::InlineStr<64>>,
    pub system_keyboard: String,
    pub touchpad_devices: Vec<core_arena::InlineStr<64>>,
    pub backlights: Vec<(core_arena::InlineStr<64>, u32)>,
    pub outputs: core_arena::InlineStr<128>,
    pub shortcuts: Vec<super::backends::ShortcutItem>,
    pub autostart: Vec<super::backends::XdgAutostartItem>,
    pub user_dirs: super::backends::UserDirsConfig,
    pub mime_rows: Vec<super::backends::MimeAssocItem>,
    pub desktop_apps: Vec<super::backends::DesktopAppInfo>,
    pub locales: Vec<core_arena::InlineStr<64>>,
}
impl Discovery {
    pub(super) fn load(_: ()) -> Self {
        use super::backends::*;
        Self {
            gtk_themes: load_gtk_themes(),
            icon_themes: load_icon_themes(),
            cursor_themes: load_cursor_themes(),
            font_families: load_font_families(),
            xkb_layouts: load_xkb_layouts(),
            system_keyboard: std::fs::read_to_string("/etc/default/keyboard").unwrap_or_default(),
            touchpad_devices: load_touchpad_devices(),
            backlights: load_backlights(),
            outputs: read_connected_outputs(),
            shortcuts: load_shortcuts(),
            autostart: load_xdg_autostart(),
            user_dirs: load_user_dirs(),
            mime_rows: load_mime_associations(),
            desktop_apps: load_installed_desktop_apps_info(),
            locales: load_system_locales(),
        }
    }
}

pub(super) type BacklightReadWorker = Worker<u64, (u64, Vec<(core_arena::InlineStr<64>, u32)>)>;

pub(super) type LocaleInstallWorker =
    Worker<(), Result<Vec<core_arena::InlineStr<64>>, &'static str>>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn burst_keeps_only_last_pending_request_and_close_does_not_wait_for_io() {
        let (entered, started) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = Worker::start("settings-test", None, move |value: u32| {
            entered.send(value).unwrap();
            wait.recv().unwrap();
            value
        })
        .unwrap();
        worker.submit(1);
        assert_eq!(started.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        for value in 2..=100 {
            worker.submit(value);
        }
        release.send(()).unwrap();
        assert_eq!(started.recv_timeout(Duration::from_secs(2)).unwrap(), 100);
        // Worker is blocked in simulated IO; dropping it must not join that IO.
        drop(worker);
        release.send(()).unwrap();
    }

    #[test]
    fn preview_invalidation_tracks_sources_and_radius_but_not_opacity() {
        let mut cfg = core_ui::ArenaConfig::default();
        let initial = PreviewKey::of(&cfg);
        cfg.window_material.opacity = (cfg.window_material.opacity + 1) % 101;
        assert!(PreviewKey::of(&cfg) == initial);
        cfg.window_material.blur_radius += 1;
        assert!(PreviewKey::of(&cfg) != initial);
        cfg.window_material.blur_radius -= 1;
        cfg.wallpaper_png = core_arena::InlineStr::from_str_truncate("/different.png");
        assert!(PreviewKey::of(&cfg) != initial);
        cfg.wallpaper_png.clear();
        cfg.wallpaper_top = core_ui::ColorRgba::rgb(1, 2, 3);
        assert!(PreviewKey::of(&cfg) != initial);
    }
}
