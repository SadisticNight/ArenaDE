#![forbid(unsafe_code)]

//! Bounded desktop-icon lookup, coalesced off the Wayland thread.

use std::sync::{mpsc, Arc, Mutex, OnceLock};

use core_arena::InlineStr;
use core_ui::wayland::WakeHandle;
use core_ui::IconRef;

const MAX_APPS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LookupKey {
    pub(crate) app_id: InlineStr<64>,
    pub(crate) vm_name: InlineStr<96>,
    pub(crate) is_vm: bool,
}

impl LookupKey {
    pub(crate) const fn empty() -> Self {
        Self {
            app_id: InlineStr::new(),
            vm_name: InlineStr::new(),
            is_vm: false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.app_id.is_empty() && self.vm_name.is_empty()
    }
}

type Keys = [LookupKey; MAX_APPS];

#[derive(Clone, Copy)]
struct Batch {
    generation: u64,
    epoch: u64,
    keys: Keys,
    icons: [IconRef; MAX_APPS],
}

#[derive(Default)]
struct Mailbox {
    request: Option<Batch>,
    result: Option<Batch>,
}

pub struct Controller {
    tx: Option<mpsc::SyncSender<()>>,
    mailbox: Arc<Mutex<Mailbox>>,
    waker: Arc<OnceLock<WakeHandle>>,
    keys: Keys,
    generation: u64,
    epoch: u64,
}

impl Controller {
    pub fn new(live: bool) -> Self {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let tx = if live {
            let (tx, rx) = mpsc::sync_channel(1);
            let shared = Arc::clone(&mailbox);
            let wake = Arc::clone(&waker);
            std::thread::Builder::new()
                .name("panel-task-icons".into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut cache = Cache::default();
                    while rx.recv().is_ok() {
                        let request = shared.lock().ok().and_then(|mut m| m.request.take());
                        let Some(mut batch) = request else { continue };
                        for (key, icon) in batch.keys.iter().zip(&mut batch.icons) {
                            if key.is_empty() {
                                continue;
                            }
                            // Newer snapshots supersede work for closed/replaced windows.
                            if shared.lock().is_ok_and(|m| m.request.is_some()) {
                                break;
                            }
                            *icon = cache.resolve(*key, batch.epoch, super::resolve_task_icon);
                        }
                        if let Ok(mut m) = shared.lock() {
                            if m.request.is_some() {
                                continue;
                            }
                            m.result = Some(batch);
                        }
                        if let Some(waker) = wake.get() {
                            waker.wake();
                        }
                    }
                })
                .map_err(|error| eprintln!("rx-panel: task icon worker: {error}"))
                .ok()
                .map(|_| tx)
        } else {
            None
        };
        Self {
            tx,
            mailbox,
            waker,
            keys: [LookupKey::empty(); MAX_APPS],
            generation: 0,
            epoch: 0,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.keys.fill(LookupKey::empty());
    }

    pub fn request(&mut self, keys: impl Iterator<Item = LookupKey>) {
        let mut desired = [LookupKey::empty(); MAX_APPS];
        let mut len = 0;
        for key in keys {
            if !key.is_empty() && !desired[..len].contains(&key) && len < MAX_APPS {
                desired[len] = key;
                len += 1;
            }
        }
        if self.keys == desired {
            return;
        }
        self.keys = desired;
        self.generation = self.generation.wrapping_add(1);
        if let Some(tx) = &self.tx {
            if let Ok(mut m) = self.mailbox.lock() {
                m.request = Some(Batch {
                    generation: self.generation,
                    epoch: self.epoch,
                    keys: desired,
                    icons: [InlineStr::new(); MAX_APPS],
                });
            }
            // One wake token; the mailbox always holds only the newest snapshot.
            let _ = tx.try_send(());
        }
    }

    pub fn poll(&self, mut apply: impl FnMut(LookupKey, IconRef) -> bool) -> bool {
        let result = self.mailbox.lock().ok().and_then(|mut m| m.result.take());
        let Some(batch) =
            result.filter(|b| b.generation == self.generation && b.epoch == self.epoch)
        else {
            return false;
        };
        let mut changed = false;
        for (key, icon) in batch.keys.iter().zip(batch.icons) {
            if !key.is_empty() && !icon.is_empty() {
                changed |= apply(*key, icon);
            }
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn generation_for_test(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn resolve_current_for_test(
        &self,
        mut resolve: impl FnMut(LookupKey) -> IconRef,
    ) {
        let mut batch = Batch {
            generation: self.generation,
            epoch: self.epoch,
            keys: self.keys,
            icons: [InlineStr::new(); MAX_APPS],
        };
        for (key, icon) in batch.keys.iter().zip(&mut batch.icons) {
            if !key.is_empty() {
                *icon = resolve(*key);
            }
        }
        if let Ok(mut m) = self.mailbox.lock() {
            m.result = Some(batch);
        }
    }
}

struct Cache {
    entries: [Option<(LookupKey, IconRef)>; MAX_APPS * 2],
    cursor: usize,
    epoch: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            entries: [None; MAX_APPS * 2],
            cursor: 0,
            epoch: 0,
        }
    }
}

impl Cache {
    fn resolve(
        &mut self,
        key: LookupKey,
        epoch: u64,
        resolve: impl FnOnce(LookupKey) -> IconRef,
    ) -> IconRef {
        if self.epoch != epoch {
            self.entries.fill(None);
            self.epoch = epoch;
        }
        if let Some((_, icon)) = self.entries.iter().flatten().find(|(k, _)| *k == key) {
            return *icon;
        }
        let icon = resolve(key);
        self.entries[self.cursor] = Some((key, icon));
        self.cursor = (self.cursor + 1) % self.entries.len();
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_key(app_id: &str) -> LookupKey {
        LookupKey {
            app_id: InlineStr::from_str_truncate(app_id),
            vm_name: InlineStr::new(),
            is_vm: false,
        }
    }

    #[test]
    fn lookup_cache_reuses_results_and_invalidates_on_reload() {
        let mut cache = Cache::default();
        let app = app_key("chatgpt");
        let icon = InlineStr::from_str_truncate("/home/user/.local/share/icons/chatgpt.png");
        assert_eq!(cache.resolve(app, 0, |_| icon), icon);
        assert_eq!(cache.resolve(app, 0, |_| panic!("duplicate lookup")), icon);
        let updated = InlineStr::from_str_truncate("chatgpt-new");
        assert_eq!(cache.resolve(app, 1, |_| updated), updated);
    }

    #[test]
    fn requests_coalesce_and_stale_results_are_discarded() {
        let mut controller = Controller::new(false);
        let (tx, rx) = mpsc::sync_channel(1);
        controller.tx = Some(tx);
        let app = app_key("chatgpt");
        controller.request([app, app].into_iter());
        let mut first = controller.mailbox.lock().unwrap().request.unwrap();
        first.icons[0] = InlineStr::from_str_truncate("chatgpt");
        controller.request([app].into_iter());
        assert_eq!(controller.generation, first.generation);
        controller.request([app_key("other")].into_iter());
        assert_eq!(
            controller.mailbox.lock().unwrap().request.unwrap().keys[0]
                .app_id
                .as_str(),
            "other"
        );
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
        controller.mailbox.lock().unwrap().result = Some(first);
        assert!(!controller.poll(|_, _| panic!("stale result applied")));
    }

    #[test]
    fn cache_discards_old_entries_at_its_fixed_capacity() {
        let mut cache = Cache::default();
        for index in 0..=MAX_APPS * 2 {
            let app = app_key(&format!("app-{index}"));
            cache.resolve(app, 0, |_| InlineStr::from_str_truncate("icon"));
        }
        let refreshed = InlineStr::from_str_truncate("refreshed");
        assert_eq!(
            cache.resolve(app_key("app-0"), 0, |_| refreshed),
            refreshed
        );
    }

    #[test]
    fn unchanged_results_do_not_request_redraw() {
        let mut controller = Controller::new(false);
        controller.request([app_key("chatgpt")].into_iter());
        let result = Batch {
            generation: controller.generation,
            epoch: controller.epoch,
            keys: controller.keys,
            icons: [InlineStr::from_str_truncate("chatgpt"); MAX_APPS],
        };
        controller.mailbox.lock().unwrap().result = Some(result);
        assert!(!controller.poll(|_, _| false));
        controller.mailbox.lock().unwrap().result = Some(result);
        assert!(controller.poll(|_, _| true));
        assert!(!controller.poll(|_, _| panic!("result applied twice")));
    }

    #[test]
    fn cache_preserves_long_absolute_icon_paths_over_96_bytes() {
        let mut cache = Cache::default();
        let long_icon = "/home/usuario_con_un_nombre_muy_largo_para_la_regresion_de_iconos_ubuntu/.local/share/icons/hicolor/256x256/apps/antigravity.png";
        assert!(long_icon.len() > 96);
        let resolved = cache.resolve(app_key("antigravity-app"), 0, |_| {
            IconRef::from_str_truncate(long_icon)
        });
        assert_eq!(resolved.as_str(), long_icon);
    }
}
