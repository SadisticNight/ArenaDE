#![forbid(unsafe_code)]

//! Bounded row preparation and event-driven settings persistence.

use std::fmt::Write as _;
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

use core_arena::{Bump, InlineStr};
use core_ui::{ArenaConfig, WakeHandle};

use super::backends::{
    apply_input_to_compositors, save_locale_conf_full, save_mime_associations, save_session_env_d,
    save_shortcuts, save_user_dirs, MimeAssocItem, ShortcutItem, UserDirsConfig,
};

/// Inline payload: creating an edit request inside frame never allocates.
pub(super) struct ShortcutEdit {
    pub item: Option<ShortcutItem>,
}

impl ShortcutEdit {
    pub(super) fn add(item: ShortcutItem) -> Self {
        Self { item: Some(item) }
    }
    pub(super) fn restore() -> Self {
        Self { item: None }
    }
}

#[derive(Copy, Clone)]
struct CachedRow {
    item: ShortcutItem,
    action: InlineStr<128>,
}

/// Bounded row cache for the visible shortcuts table (16 slots covers viewport + margin).
/// Labels depend only on item data. Font/scale/theme remain TextEngine cache keys.
#[derive(Default)]
pub(super) struct ShortcutRows {
    slots: [Option<CachedRow>; 16],
}

impl ShortcutRows {
    pub(super) fn action_label<'arena>(
        &mut self,
        index: usize,
        item: ShortcutItem,
        bump: &'arena Bump,
    ) -> &'arena str {
        let slot = &mut self.slots[index % 16];
        if slot.as_ref().is_none_or(|cached| cached.item != item) {
            let mut action = InlineStr::new();
            if item.is_dbus_path {
                let _ = write!(action, "D-Bus: {}", item.command.as_str());
            } else {
                action.push_str_truncate(item.command.as_str());
            }
            *slot = Some(CachedRow { item, action });
        }
        // The returned string belongs to the frame arena, never to an evictable slot.
        bump.alloc_str(slot.as_ref().map_or("", |cached| cached.action.as_str()))
    }
}

pub(super) type ApplyResult = Result<InlineStr<80>, InlineStr<80>>;

pub(super) struct ApplySnapshot {
    pub cfg: ArenaConfig,
    pub live_system: bool,
    pub user_dirs: UserDirsConfig,
    pub mime_rows: Vec<MimeAssocItem>,
    pub shortcuts: Vec<ShortcutItem>,
}

impl ApplySnapshot {
    pub(super) fn run(mut self) -> ApplyResult {
        // Apply may run before a preview finishes. Derive the saved accent from
        // this snapshot on the worker, never from an older UI preview.
        if self.cfg.auto_accent_from_wallpaper {
            let colors = super::background::wallpaper_colors(&self.cfg);
            super::background::apply_accent(&mut self.cfg, colors);
        }
        if !super::valid_menu_icon_spec(self.cfg.panel_menu_icon.as_str()) {
            return Err(InlineStr::from_str_truncate(
                "Logo inválido: usa un icono o PNG/SVG existente",
            ));
        }
        if self.cfg.save().is_err() {
            return Err(InlineStr::from_str_truncate("Error al guardar config.toml"));
        }
        if !self.live_system {
            return Ok(InlineStr::from_str_truncate("Guardado en config.toml"));
        }
        let _ = core_ui::sync::sync_desktop_appearance(&self.cfg);
        apply_input_to_compositors(&self.cfg);
        save_locale_conf_full(&self.cfg);
        save_session_env_d(self.cfg.session_env.as_str());
        let _ = save_user_dirs(&self.user_dirs);
        let _ = save_mime_associations(&self.mime_rows);
        if !save_shortcuts(&self.shortcuts) {
            return Err(InlineStr::from_str_truncate("Error al guardar los atajos"));
        }
        // Wait off the UI thread and reap the child instead of accumulating zombies.
        let applied = super::sibling_command("rx-globalkeys")
            .arg("--apply")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let hup = super::notify_daemons_sighup();
        let dbus = super::notify_daemons_dbus();
        if !applied {
            return Err(InlineStr::from_str_truncate(
                "Guardado; no se pudieron sincronizar los atajos",
            ));
        }
        Ok(InlineStr::from_str_truncate(if dbus {
            "Aplicado en vivo (config + D-Bus + Wayland)"
        } else if hup > 0 {
            "Aplicado en vivo (config + SIGHUP + Wayland)"
        } else {
            "Guardado en config.toml y Wayland"
        }))
    }
}

/// One reusable worker, one queued snapshot, one completion; no periodic polling.
/// The UI admits only one in-flight Apply and receives a wake when it finishes.
pub(super) struct ApplyWorker {
    requests: SyncSender<ApplySnapshot>,
    results: Receiver<ApplyResult>,
}

impl ApplyWorker {
    pub(super) fn start(waker: Option<WakeHandle>) -> std::io::Result<Self> {
        Self::start_with(waker, ApplySnapshot::run)
    }

    fn start_with(
        waker: Option<WakeHandle>,
        mut apply: impl FnMut(ApplySnapshot) -> ApplyResult + Send + 'static,
    ) -> std::io::Result<Self> {
        let (requests, pending) = mpsc::sync_channel(1);
        let (completed, results) = mpsc::sync_channel(1);
        let _worker = std::thread::Builder::new()
            .name("settings-apply".into())
            .spawn(move || {
                while let Ok(snapshot) = pending.recv() {
                    if completed.send(apply(snapshot)).is_err() {
                        break;
                    }
                    if let Some(waker) = &waker {
                        waker.wake();
                    }
                }
            })?;
        Ok(Self { requests, results })
    }

    pub(super) fn submit(&self, snapshot: ApplySnapshot) -> bool {
        self.requests.try_send(snapshot).is_ok()
    }

    pub(super) fn try_result(&self) -> Option<ApplyResult> {
        match self.results.try_recv() {
            Ok(status) => Some(status),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(InlineStr::from_str_truncate(
                "El guardado se interrumpió; revisa la configuración",
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_labels_follow_edits_and_eviction_without_stale_rows() {
        let bump = Bump::new();
        let mut rows = ShortcutRows::default();
        let mut item = ShortcutItem {
            combo: InlineStr::from_str_truncate("XF86AudioMute"),
            command: InlineStr::from_str_truncate("rx-audio --toggle-mute"),
            ..ShortcutItem::default()
        };
        let first = rows.action_label(0, item, &bump);
        assert_eq!(first, "rx-audio --toggle-mute");
        item.command = InlineStr::from_str_truncate("/runner/show_hide_dialog");
        item.is_dbus_path = true;
        assert_eq!(
            rows.action_label(0, item, &bump),
            "D-Bus: /runner/show_hide_dialog"
        );
        item.command = InlineStr::from_str_truncate("custom-action");
        item.is_dbus_path = false;
        assert_eq!(rows.action_label(16, item, &bump), "custom-action");
        assert_eq!(first, "rx-audio --toggle-mute");
        assert_eq!(rows.slots.iter().flatten().count(), 1);
    }

    #[test]
    fn apply_worker_is_bounded_and_reusable() {
        use std::time::Duration;
        let (started, entered) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let worker = ApplyWorker::start_with(None, move |_| {
            started.send(()).unwrap();
            resume.recv().unwrap();
            Ok(InlineStr::from_str_truncate("saved"))
        })
        .unwrap();
        let snapshot = || ApplySnapshot {
            cfg: ArenaConfig::default(),
            live_system: false,
            user_dirs: UserDirsConfig::default(),
            mime_rows: Vec::new(),
            shortcuts: Vec::new(),
        };
        assert!(worker.submit(snapshot()));
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(worker.try_result().is_none());
        assert!(worker.submit(snapshot()));
        assert!(!worker.submit(snapshot()));
        release.send(()).unwrap();
        assert_eq!(
            worker
                .results
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .as_str(),
            "saved"
        );
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        release.send(()).unwrap();
        assert_eq!(
            worker
                .results
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .as_str(),
            "saved"
        );
    }
}
