#![forbid(unsafe_code)]

//! Extra state & helpers for `rx-fm`: directory tree, background thumbnail & preview
//! caches, background file-op progress, and bulk rename.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};

use core_arena::{FixedSlotArena, InlineStr};
use core_ui::WakeHandle;
use tiny_skia::Pixmap;

use crate::fs_ops::{decode_thumbnail_pixmap, is_image_thumb_candidate, paste_path};
use crate::model::{PreviewSnapshot, VolumeInfo};

pub const ENTRY_PATH_CAP: usize = 512;
pub const THUMB_CACHE_CAP: usize = 256;

#[derive(Copy, Clone, Debug)]
pub struct TreeNodeSlot {
    pub name: InlineStr<64>,
    pub path: InlineStr<192>,
    pub depth: u8,
    pub expanded: bool,
    pub has_children: bool,
    pub icon: &'static str,
}

fn dir_has_subdir(dir: &Path, show_hidden: bool) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for item in rd.flatten().take(24) {
        let name = item.file_name();
        let name_str = name.to_string_lossy();
        if !show_hidden && name_str.starts_with('.') {
            continue;
        }
        if item.file_type().is_ok_and(|ft| ft.is_dir()) {
            return true;
        }
    }
    false
}

pub fn rebuild_tree_this_pc(
    nodes: &mut FixedSlotArena<TreeNodeSlot, 256>,
    volumes: &[VolumeInfo],
    expanded_paths: &[PathBuf],
    show_hidden: bool,
) {
    nodes.clear();
    if volumes.is_empty() {
        let root = PathBuf::from("/");
        let is_exp = expanded_paths.iter().any(|e| e == &root);
        let _ = nodes.insert(TreeNodeSlot {
            name: InlineStr::from_str_truncate("Sistema (/)"),
            path: InlineStr::from_str_truncate("/"),
            depth: 1,
            expanded: is_exp,
            has_children: true,
            icon: "drive-harddisk-root",
        });
        if is_exp {
            insert_tree_children(nodes, &root, 2, expanded_paths, show_hidden);
        }
        return;
    }

    for vol in volumes.iter().filter(|v| !v.is_network && v.mounted) {
        let p = PathBuf::from(vol.mount_point.as_str());
        let is_exp = expanded_paths.iter().any(|e| e == &p);
        let icon = if vol.is_optical {
            "media-optical"
        } else if vol.is_removable {
            "drive-removable-media"
        } else if vol.mount_point.as_str() == "/" {
            "drive-harddisk-root"
        } else {
            "drive-harddisk"
        };
        if nodes
            .insert(TreeNodeSlot {
                name: InlineStr::from_str_truncate(vol.label.as_str()),
                path: InlineStr::from_str_truncate(vol.mount_point.as_str()),
                depth: 1,
                expanded: is_exp,
                has_children: dir_has_subdir(&p, show_hidden),
                icon,
            })
            .is_none()
        {
            break;
        }
        if is_exp {
            insert_tree_children(nodes, &p, 2, expanded_paths, show_hidden);
        }
    }
}

fn insert_tree_children(
    nodes: &mut FixedSlotArena<TreeNodeSlot, 256>,
    dir: &Path,
    depth: u8,
    expanded_paths: &[PathBuf],
    show_hidden: bool,
) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for item in rd.flatten() {
        let p = item.path();
        if !p.is_dir() {
            continue;
        }
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        dirs.push((name, p));
        if dirs.len() >= 64 {
            break;
        }
    }
    dirs.sort_by_key(|a| a.0.to_lowercase());
    for (name, p) in dirs {
        let is_exp = expanded_paths.iter().any(|e| e == &p);
        if nodes
            .insert(TreeNodeSlot {
                name: InlineStr::from_str_truncate(&name),
                path: InlineStr::from_str_truncate(&p.to_string_lossy()),
                depth,
                expanded: is_exp,
                has_children: dir_has_subdir(&p, show_hidden),
                icon: "folder",
            })
            .is_none()
        {
            break;
        }
        if is_exp {
            insert_tree_children(nodes, &p, depth + 1, expanded_paths, show_hidden);
        }
    }
}

type ThumbReq = (u64, PathBuf);
type ThumbRes = (u64, PathBuf, Option<Pixmap>);

enum ThumbState {
    Pending,
    Ready(Pixmap),
    Failed,
}

struct ThumbSlot {
    path: InlineStr<ENTRY_PATH_CAP>,
    state: ThumbState,
    used: u64,
}

pub struct ThumbCache {
    slots: Box<[Option<ThumbSlot>]>,
    tick: u64,
    generation: Arc<AtomicU64>,
    req_tx: mpsc::SyncSender<ThumbReq>,
    res_rx: Receiver<ThumbRes>,
    waker: Arc<OnceLock<WakeHandle>>,
}

impl ThumbCache {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<ThumbReq>(THUMB_CACHE_CAP);
        let (res_tx, res_rx) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let worker_gen = Arc::clone(&generation);
        let worker_waker = Arc::clone(&waker);
        std::thread::spawn(move || {
            while let Ok((req_gen, path)) = req_rx.recv() {
                if req_gen != worker_gen.load(Ordering::Acquire) {
                    continue;
                }
                let pm = decode_thumbnail_pixmap(&path, 128);
                if req_gen != worker_gen.load(Ordering::Acquire) {
                    continue;
                }
                if res_tx.send((req_gen, path, pm)).is_err() {
                    break;
                }
                if let Some(w) = worker_waker.get() {
                    w.wake();
                }
            }
        });
        Self {
            slots: std::iter::repeat_with(|| None)
                .take(THUMB_CACHE_CAP)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            tick: 0,
            generation,
            req_tx,
            res_rx,
            waker,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn bump_generation(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        for slot in self.slots.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|s| matches!(s.state, ThumbState::Pending))
            {
                *slot = None;
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let current_gen = self.generation.load(Ordering::Acquire);
        while let Ok((req_gen, path, pm)) = self.res_rx.try_recv() {
            if req_gen != current_gen {
                continue;
            }
            if let Some(slot) = self
                .slots
                .iter_mut()
                .flatten()
                .find(|s| Path::new(s.path.as_str()) == path)
            {
                match pm {
                    Some(pixmap) => {
                        slot.state = ThumbState::Ready(pixmap);
                        changed = true;
                    }
                    None => {
                        slot.state = ThumbState::Failed;
                    }
                }
            }
        }
        changed
    }

    pub fn get(&mut self, path: &str) -> Option<&Pixmap> {
        self.tick = self.tick.wrapping_add(1);
        if let Some(index) = self
            .slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.path.as_str() == path))
        {
            let slot = self.slots[index].as_mut()?;
            if !matches!(slot.state, ThumbState::Failed) {
                slot.used = self.tick;
            }
            return match &slot.state {
                ThumbState::Ready(pm) => Some(pm),
                ThumbState::Pending | ThumbState::Failed => None,
            };
        }
        let current_gen = self.generation.load(Ordering::Acquire);
        if path.len() <= ENTRY_PATH_CAP
            && is_image_thumb_candidate(Path::new(path))
            && self
                .req_tx
                .try_send((current_gen, PathBuf::from(path)))
                .is_ok()
        {
            let index = self
                .slots
                .iter()
                .position(Option::is_none)
                .unwrap_or_else(|| {
                    self.slots
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, s)| match s {
                            None => (0u8, 0u64),
                            Some(slot) => {
                                let prio = match slot.state {
                                    ThumbState::Failed => 0u8,
                                    ThumbState::Pending | ThumbState::Ready(_) => 1u8,
                                };
                                (prio, slot.used)
                            }
                        })
                        .map_or(0, |(i, _)| i)
                });
            self.slots[index] = Some(ThumbSlot {
                path: InlineStr::from_str_truncate(path),
                state: ThumbState::Pending,
                used: self.tick,
            });
        }
        None
    }
}

pub struct PreviewCache {
    current_path: InlineStr<ENTRY_PATH_CAP>,
    pending: bool,
    image: Option<Pixmap>,
    snapshot: Option<PreviewSnapshot>,
    req_tx: mpsc::SyncSender<PathBuf>,
    res_rx: Receiver<(PathBuf, Option<Pixmap>, PreviewSnapshot)>,
    waker: Arc<OnceLock<WakeHandle>>,
}

impl PreviewCache {
    pub fn new(live_system: bool) -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<PathBuf>(8);
        let (res_tx, res_rx) = mpsc::channel();
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        if live_system {
            let worker_waker = Arc::clone(&waker);
            std::thread::spawn(move || {
                while let Ok(mut path) = req_rx.recv() {
                    while let Ok(newer) = req_rx.try_recv() {
                        path = newer;
                    }
                    let (pm, snap) = build_preview_for_path(&path);
                    if res_tx.send((path, pm, snap)).is_err() {
                        break;
                    }
                    if let Some(w) = worker_waker.get() {
                        w.wake();
                    }
                }
            });
        }
        Self {
            current_path: InlineStr::new(),
            pending: false,
            image: None,
            snapshot: None,
            req_tx,
            res_rx,
            waker,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, pm, snap)) = self.res_rx.try_recv() {
            if path.to_string_lossy().as_ref() == self.current_path.as_str() {
                self.image = pm;
                self.snapshot = Some(snap);
                self.pending = false;
                changed = true;
            }
        }
        changed
    }

    pub fn request(&mut self, path: &str) {
        if self.current_path.as_str() == path {
            return;
        }
        self.current_path = InlineStr::from_str_truncate(path);
        self.image = None;
        self.snapshot = None;
        self.pending = true;
        let _ = self.req_tx.try_send(PathBuf::from(path));
    }

    pub fn get(&mut self, path: &str) -> (Option<&Pixmap>, Option<&PreviewSnapshot>, bool) {
        self.request(path);
        (self.image.as_ref(), self.snapshot.as_ref(), self.pending)
    }
}

fn build_preview_for_path(path: &Path) -> (Option<Pixmap>, PreviewSnapshot) {
    let mut snap = PreviewSnapshot {
        kind_label: InlineStr::new(),
        text_lines: [InlineStr::new(); 24],
        text_lines_len: 0,
    };
    if is_image_thumb_candidate(path) {
        let pm = decode_thumbnail_pixmap(path, 256);
        snap.kind_label = InlineStr::from_str_truncate("Vista previa de imagen");
        return (pm, snap);
    }
    if path.is_file() {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() <= 256 * 1024 {
                if let Ok(bytes) = std::fs::read(path) {
                    let is_binary = bytes.iter().take(512).any(|&b| b == 0);
                    if !is_binary {
                        let text = String::from_utf8_lossy(&bytes);
                        for line in text.lines().take(24) {
                            let idx = snap.text_lines_len;
                            snap.text_lines[idx] = InlineStr::from_str_truncate(line);
                            snap.text_lines_len += 1;
                        }
                        snap.kind_label = InlineStr::from_str_truncate("Vista previa de texto");
                    }
                }
            }
        }
    }
    (None, snap)
}

#[derive(Clone, Debug, Default)]
pub struct OpProgressState {
    pub title: InlineStr<32>,
    pub current: InlineStr<64>,
    pub done: usize,
    pub total: usize,
    pub finished: bool,
    pub error: Option<InlineStr<96>>,
    pub dirty: bool,
}

pub struct ActiveBgOp {
    pub state: Arc<Mutex<OpProgressState>>,
    pub cancel: Arc<AtomicBool>,
}

pub fn spawn_bg_copy_or_move(
    sources: Vec<PathBuf>,
    dest_dir: PathBuf,
    waker: Option<WakeHandle>,
) -> ActiveBgOp {
    let total = sources.len();
    let state = Arc::new(Mutex::new(OpProgressState {
        title: InlineStr::from_str_truncate("Copiando..."),
        current: InlineStr::new(),
        done: 0,
        total,
        finished: false,
        error: None,
        dirty: true,
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    let st_cl = Arc::clone(&state);
    let cn_cl = Arc::clone(&cancel);

    std::thread::spawn(move || {
        for (idx, src) in sources.into_iter().enumerate() {
            if cn_cl.load(Ordering::Relaxed) {
                if let Ok(mut g) = st_cl.lock() {
                    g.error = Some(InlineStr::from_str_truncate("Operación cancelada"));
                    g.finished = true;
                    g.dirty = true;
                }
                if let Some(w) = &waker {
                    w.wake();
                }
                return;
            }
            let Some(fname) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if let Ok(mut g) = st_cl.lock() {
                g.current = InlineStr::from_str_truncate(&fname);
                g.done = idx;
                g.dirty = true;
            }
            if let Some(w) = &waker {
                w.wake();
            }
            if let Err(e) = paste_path(&src, &dest_dir, false) {
                if let Ok(mut g) = st_cl.lock() {
                    g.error = Some(InlineStr::from_str_truncate(&e));
                    g.finished = true;
                    g.dirty = true;
                }
                if let Some(w) = &waker {
                    w.wake();
                }
                return;
            }
        }
        if let Ok(mut g) = st_cl.lock() {
            g.done = total;
            g.finished = true;
            g.dirty = true;
        }
        if let Some(w) = &waker {
            w.wake();
        }
    });

    ActiveBgOp { state, cancel }
}

#[derive(Clone, Debug, Default)]
pub struct BulkRenameModal {
    pub targets: Vec<PathBuf>,
    pub find_text: InlineStr<64>,
    pub replace_text: InlineStr<64>,
    pub active_field: u8,
}

#[cfg(test)]
mod thumbnail_tests {
    use super::*;

    fn test_cache() -> (ThumbCache, mpsc::Receiver<ThumbReq>, mpsc::Sender<ThumbRes>) {
        let (tx, requests) = mpsc::sync_channel(THUMB_CACHE_CAP);
        let (results, rx) = mpsc::channel();
        let cache = ThumbCache {
            slots: std::iter::repeat_with(|| None)
                .take(THUMB_CACHE_CAP)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            tick: 0,
            generation: Arc::new(AtomicU64::new(0)),
            req_tx: tx,
            res_rx: rx,
            waker: Arc::new(OnceLock::new()),
        };
        (cache, requests, results)
    }

    #[test]
    fn viewport_requests_are_deduplicated_and_evicted_items_can_be_requested_again() {
        let (mut cache, requests, results) = test_cache();
        assert!(cache.get("/tmp/first.png").is_none());
        assert!(cache.get("/tmp/first.png").is_none());
        assert_eq!(requests.try_iter().count(), 1);
        results
            .send((
                0,
                PathBuf::from("/tmp/first.png"),
                Some(Pixmap::new(56, 56).unwrap()),
            ))
            .unwrap();
        assert!(cache.poll());
        assert!(cache.get("/tmp/first.png").is_some());
        for i in 0..THUMB_CACHE_CAP - 1 {
            cache.get(&format!("/tmp/{i}.png"));
        }
        requests.try_iter().for_each(drop);
        cache.get("/tmp/first.png");
        cache.get("/tmp/new.png");
        assert!(cache.get("/tmp/first.png").is_some());
        requests.try_iter().for_each(drop);
        cache.get("/tmp/0.png");
        assert_eq!(
            requests.try_recv().unwrap(),
            (0, PathBuf::from("/tmp/0.png"))
        );
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn failed_decode_does_not_trigger_redraw_and_evicts_before_ready() {
        let (mut cache, requests, results) = test_cache();
        assert!(cache.get("/tmp/broken.png").is_none());
        assert!(cache.get("/tmp/good.png").is_none());
        let _ = requests.try_iter().count();

        results
            .send((0, PathBuf::from("/tmp/broken.png"), None))
            .unwrap();
        assert!(!cache.poll());
        results
            .send((
                0,
                PathBuf::from("/tmp/good.png"),
                Some(Pixmap::new(56, 56).unwrap()),
            ))
            .unwrap();
        assert!(cache.poll());

        for _ in 0..10 {
            assert!(cache.get("/tmp/broken.png").is_none());
        }
        for i in 0..THUMB_CACHE_CAP - 1 {
            cache.get(&format!("/tmp/fill-{i}.png"));
        }
        assert!(cache.get("/tmp/good.png").is_some());
        let _ = requests.try_iter().count();
        assert!(cache.get("/tmp/broken.png").is_none());
        assert_eq!(
            requests.try_recv().unwrap(),
            (0, PathBuf::from("/tmp/broken.png"))
        );
    }

    #[test]
    fn full_queue_does_not_insert_pending_slot_and_retries_later() {
        let (mut cache, requests, _results) = test_cache();
        for i in 0..THUMB_CACHE_CAP {
            assert!(cache.get(&format!("/tmp/q-{i}.png")).is_none());
        }
        assert!(cache.get("/tmp/overflow.png").is_none());
        assert!(cache
            .slots
            .iter()
            .flatten()
            .all(|s| s.path.as_str() != "/tmp/overflow.png"));

        requests.try_iter().for_each(drop);
        assert!(cache.get("/tmp/overflow.png").is_none());
        assert_eq!(
            requests.try_recv().unwrap(),
            (0, PathBuf::from("/tmp/overflow.png"))
        );
    }

    #[test]
    fn bump_generation_clears_pending_preserves_ready_and_ignores_stale_replies() {
        let (mut cache, requests, results) = test_cache();
        assert!(cache.get("/tmp/ready.png").is_none());
        assert!(cache.get("/tmp/pending.png").is_none());
        let _ = requests.try_iter().count();

        results
            .send((
                0,
                PathBuf::from("/tmp/ready.png"),
                Some(Pixmap::new(16, 16).unwrap()),
            ))
            .unwrap();
        assert!(cache.poll());
        assert!(cache.get("/tmp/ready.png").is_some());

        cache.bump_generation();
        results
            .send((
                0,
                PathBuf::from("/tmp/pending.png"),
                Some(Pixmap::new(16, 16).unwrap()),
            ))
            .unwrap();
        assert!(!cache.poll());
        assert!(cache.get("/tmp/ready.png").is_some());
        assert!(cache.get("/tmp/pending.png").is_none());
        assert_eq!(
            requests.try_recv().unwrap(),
            (1, PathBuf::from("/tmp/pending.png"))
        );
    }

    #[test]
    fn long_paths_above_192_bytes_up_to_512_are_not_truncated() {
        let (mut cache, requests, results) = test_cache();
        let deep = format!("/tmp/{}/photo.JPG", "sub/".repeat(60));
        assert!(deep.len() > 192 && deep.len() <= ENTRY_PATH_CAP);
        assert!(cache.get(&deep).is_none());
        assert_eq!(requests.try_recv().unwrap(), (0, PathBuf::from(&deep)));
        results
            .send((0, PathBuf::from(&deep), Some(Pixmap::new(16, 16).unwrap())))
            .unwrap();
        assert!(cache.poll());
        assert!(cache.get(&deep).is_some());
    }
}
