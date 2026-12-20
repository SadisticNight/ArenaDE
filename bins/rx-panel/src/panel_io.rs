#![forbid(unsafe_code)]

//! Bounded background worker for panel menu I/O and subprocesses.

use std::sync::{mpsc, Arc, OnceLock};

use core_arena::InlineStr;
use core_ui::wayland::WakeHandle;
use core_ui::PopupRequest;

use super::{
    collect_dir_menu, collect_ql_add_candidates, keyboard_layouts, select_keyboard_layout,
    DirMenuEntry, KeyboardLayout, QuickLaunchEntry, MAX_DIRMENU_ITEMS,
};

pub(crate) enum Request {
    LoadDirMenu {
        generation: u64,
        dir: InlineStr<192>,
        open_popup: Option<PopupRequest>,
    },
    LoadQuickLaunchCandidates {
        generation: u64,
        open_popup: PopupRequest,
    },
    LoadKeyboardLayouts {
        generation: u64,
        open_popup: PopupRequest,
    },
    SelectKeyboardLayout {
        generation: u64,
        index: usize,
        code: InlineStr<8>,
    },
}

pub(crate) enum Response {
    DirMenuLoaded {
        generation: u64,
        dir: InlineStr<192>,
        entries: Box<[DirMenuEntry; MAX_DIRMENU_ITEMS]>,
        len: usize,
        open_popup: Option<PopupRequest>,
    },
    QuickLaunchCandidatesLoaded {
        generation: u64,
        candidates: Box<[QuickLaunchEntry; 14]>,
        len: usize,
        open_popup: PopupRequest,
    },
    KeyboardLayoutsLoaded {
        generation: u64,
        rows: Box<[KeyboardLayout; 16]>,
        len: usize,
        selected: usize,
        open_popup: PopupRequest,
    },
    KeyboardLayoutSelected {
        generation: u64,
        code: InlineStr<8>,
        ok: bool,
    },
}

pub(crate) struct PanelIoWorker {
    tx: Option<mpsc::SyncSender<Request>>,
    rx: Option<mpsc::Receiver<Response>>,
    waker: Arc<OnceLock<WakeHandle>>,
    pub(crate) dir_gen: u64,
    pub(crate) ql_gen: u64,
    pub(crate) kb_list_gen: u64,
    pub(crate) kb_select_gen: u64,
}

impl PanelIoWorker {
    pub(crate) fn new(live: bool) -> Self {
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let (tx, rx) = if live {
            let (tx, requests) = mpsc::sync_channel(8);
            let (updates, rx) = mpsc::sync_channel(8);
            let worker_waker = Arc::clone(&waker);
            std::thread::Builder::new()
                .name("panel-io".into())
                .stack_size(256 * 1024)
                .spawn(move || worker(requests, updates, worker_waker))
                .map_err(|err| eprintln!("rx-panel: panel-io worker: {err}"))
                .ok()
                .map(|_| (tx, rx))
                .unzip()
        } else {
            (None, None)
        };
        Self {
            tx,
            rx,
            waker,
            dir_gen: 0,
            ql_gen: 0,
            kb_list_gen: 0,
            kb_select_gen: 0,
        }
    }

    pub(crate) fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub(crate) fn request_dir_menu(
        &mut self,
        dir: InlineStr<192>,
        open_popup: Option<PopupRequest>,
    ) {
        self.dir_gen = self.dir_gen.wrapping_add(1).max(1);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Request::LoadDirMenu {
                generation: self.dir_gen,
                dir,
                open_popup,
            });
        }
    }

    pub(crate) fn request_ql_candidates(&mut self, open_popup: PopupRequest) {
        self.ql_gen = self.ql_gen.wrapping_add(1).max(1);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Request::LoadQuickLaunchCandidates {
                generation: self.ql_gen,
                open_popup,
            });
        }
    }

    pub(crate) fn request_keyboard_layouts(&mut self, open_popup: PopupRequest) {
        self.kb_list_gen = self.kb_list_gen.wrapping_add(1).max(1);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Request::LoadKeyboardLayouts {
                generation: self.kb_list_gen,
                open_popup,
            });
        }
    }

    pub(crate) fn request_select_keyboard_layout(&mut self, index: usize, code: InlineStr<8>) {
        self.kb_select_gen = self.kb_select_gen.wrapping_add(1).max(1);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Request::SelectKeyboardLayout {
                generation: self.kb_select_gen,
                index,
                code,
            });
        }
    }

    pub(crate) fn try_recv(&self) -> Option<Response> {
        self.rx.as_ref().and_then(|rx| rx.try_recv().ok())
    }
}

fn worker(
    requests: mpsc::Receiver<Request>,
    updates: mpsc::SyncSender<Response>,
    waker: Arc<OnceLock<WakeHandle>>,
) {
    while let Ok(req) = requests.recv() {
        let resp = match req {
            Request::LoadDirMenu {
                generation,
                dir,
                open_popup,
            } => {
                let (entries, len) = collect_dir_menu(dir.as_str());
                Response::DirMenuLoaded {
                    generation,
                    dir,
                    entries: Box::new(entries),
                    len,
                    open_popup,
                }
            }
            Request::LoadQuickLaunchCandidates {
                generation,
                open_popup,
            } => {
                let (candidates, len) = collect_ql_add_candidates();
                Response::QuickLaunchCandidatesLoaded {
                    generation,
                    candidates: Box::new(candidates),
                    len,
                    open_popup,
                }
            }
            Request::LoadKeyboardLayouts {
                generation,
                open_popup,
            } => {
                let (rows, len, selected) = keyboard_layouts();
                Response::KeyboardLayoutsLoaded {
                    generation,
                    rows: Box::new(rows),
                    len,
                    selected,
                    open_popup,
                }
            }
            Request::SelectKeyboardLayout {
                generation,
                index,
                code,
            } => {
                let ok = select_keyboard_layout(index, code.as_str());
                Response::KeyboardLayoutSelected {
                    generation,
                    code,
                    ok,
                }
            }
        };
        if updates.try_send(resp).is_ok() {
            if let Some(w) = waker.get() {
                w.wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_generation_is_rejected_by_worker_counters() {
        let mut worker = PanelIoWorker::new(false);
        let (tx, rx) = mpsc::sync_channel(4);
        worker.rx = Some(rx);
        worker.request_dir_menu(InlineStr::from_str_truncate("/tmp"), None);
        let stale_gen = worker.dir_gen;
        worker.request_dir_menu(InlineStr::from_str_truncate("/var"), None);
        assert_ne!(stale_gen, worker.dir_gen);

        let _ = tx.try_send(Response::DirMenuLoaded {
            generation: stale_gen,
            dir: InlineStr::from_str_truncate("/tmp"),
            entries: Box::new([DirMenuEntry::default(); MAX_DIRMENU_ITEMS]),
            len: 0,
            open_popup: None,
        });
        let Some(Response::DirMenuLoaded { generation, .. }) = worker.try_recv() else {
            panic!("expected DirMenuLoaded response");
        };
        assert_ne!(generation, worker.dir_gen);
    }
}
