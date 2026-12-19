#![forbid(unsafe_code)]

//! Bounded desktop-icon lookup, coalesced off the Wayland thread.

use std::sync::{mpsc, Arc, Mutex, OnceLock};

use core_arena::InlineStr;
use core_ui::wayland::WakeHandle;

const MAX_APPS: usize = 32;
type Apps = [InlineStr<64>; MAX_APPS];

#[derive(Clone, Copy)]
struct Batch {
    generation: u64,
    epoch: u64,
    apps: Apps,
    icons: [InlineStr<96>; MAX_APPS],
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
    apps: Apps,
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
                        for (app, icon) in batch.apps.iter().zip(&mut batch.icons) {
                            if app.is_empty() {
                                continue;
                            }
                            // Newer snapshots supersede work for closed/replaced windows.
                            if shared.lock().is_ok_and(|m| m.request.is_some()) {
                                break;
                            }
                            *icon = cache.resolve(*app, batch.epoch, super::resolve_app_icon);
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
            apps: [InlineStr::new(); MAX_APPS],
            generation: 0,
            epoch: 0,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.apps.fill(InlineStr::new());
    }

    pub fn request(&mut self, apps: impl Iterator<Item = InlineStr<64>>) {
        let mut desired = [InlineStr::new(); MAX_APPS];
        let mut len = 0;
        for app in apps {
            if !app.is_empty() && !desired[..len].contains(&app) && len < MAX_APPS {
                desired[len] = app;
                len += 1;
            }
        }
        if self.apps == desired {
            return;
        }
        self.apps = desired;
        self.generation = self.generation.wrapping_add(1);
        if let Some(tx) = &self.tx {
            if let Ok(mut m) = self.mailbox.lock() {
                m.request = Some(Batch {
                    generation: self.generation,
                    epoch: self.epoch,
                    apps: desired,
                    icons: [InlineStr::new(); MAX_APPS],
                });
            }
            // One wake token; the mailbox always holds only the newest snapshot.
            let _ = tx.try_send(());
        }
    }

    pub fn poll(&self, mut apply: impl FnMut(&str, InlineStr<96>) -> bool) -> bool {
        let result = self.mailbox.lock().ok().and_then(|mut m| m.result.take());
        let Some(batch) =
            result.filter(|b| b.generation == self.generation && b.epoch == self.epoch)
        else {
            return false;
        };
        let mut changed = false;
        for (app, icon) in batch.apps.iter().zip(batch.icons) {
            if !app.is_empty() && !icon.is_empty() {
                changed |= apply(app.as_str(), icon);
            }
        }
        changed
    }
}

struct Cache {
    entries: [Option<(InlineStr<64>, InlineStr<96>)>; MAX_APPS * 2],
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
        app: InlineStr<64>,
        epoch: u64,
        resolve: impl FnOnce(&str) -> InlineStr<96>,
    ) -> InlineStr<96> {
        if self.epoch != epoch {
            self.entries.fill(None);
            self.epoch = epoch;
        }
        if let Some((_, icon)) = self.entries.iter().flatten().find(|(key, _)| *key == app) {
            return *icon;
        }
        let icon = resolve(app.as_str());
        self.entries[self.cursor] = Some((app, icon));
        self.cursor = (self.cursor + 1) % self.entries.len();
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_cache_reuses_results_and_invalidates_on_reload() {
        let mut cache = Cache::default();
        let app = InlineStr::from_str_truncate("chatgpt");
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
        let app = InlineStr::from_str_truncate("chatgpt");
        controller.request([app, app].into_iter());
        let mut first = controller.mailbox.lock().unwrap().request.unwrap();
        first.icons[0] = InlineStr::from_str_truncate("chatgpt");
        controller.request([app].into_iter());
        assert_eq!(controller.generation, first.generation);
        controller.request([InlineStr::from_str_truncate("other")].into_iter());
        assert_eq!(
            controller.mailbox.lock().unwrap().request.unwrap().apps[0].as_str(),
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
            let app = InlineStr::from_str_truncate(&format!("app-{index}"));
            cache.resolve(app, 0, |_| InlineStr::from_str_truncate("icon"));
        }
        let refreshed = InlineStr::from_str_truncate("refreshed");
        assert_eq!(
            cache.resolve(InlineStr::from_str_truncate("app-0"), 0, |_| refreshed),
            refreshed
        );
    }

    #[test]
    fn unchanged_results_do_not_request_redraw() {
        let mut controller = Controller::new(false);
        controller.request([InlineStr::from_str_truncate("chatgpt")].into_iter());
        let result = Batch {
            generation: controller.generation,
            epoch: controller.epoch,
            apps: controller.apps,
            icons: [InlineStr::from_str_truncate("chatgpt"); MAX_APPS],
        };
        controller.mailbox.lock().unwrap().result = Some(result);
        assert!(!controller.poll(|_, _| false));
        controller.mailbox.lock().unwrap().result = Some(result);
        assert!(controller.poll(|_, _| true));
        assert!(!controller.poll(|_, _| panic!("result applied twice")));
    }
}
