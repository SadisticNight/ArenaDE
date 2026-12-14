#![forbid(unsafe_code)]
//! Paged persistent directory snapshots, built on a worker and swapped between frames.
use super::contains_ascii_ci;
use crate::model::{DirEntrySlot, SortKey};
use core_arena::{FixedSlotArena, InlineStr, SlotId};
use core_ui::WakeHandle;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, OnceLock,
    },
};

#[derive(Default)]
struct Snapshot {
    pages: Vec<FixedSlotArena<DirEntrySlot, 64>>,
    handles: Vec<(usize, SlotId)>,
}
impl Snapshot {
    fn insert(&mut self, item: DirEntrySlot) -> usize {
        if self.handles.len().is_multiple_of(64) {
            self.pages.push(FixedSlotArena::new());
        }
        let page = self.pages.len() - 1;
        let id = self.pages[page].insert(item).expect("page has room");
        self.handles.push((page, id));
        self.handles.len() - 1
    }
}
struct Request {
    id: u64,
    cwd: PathBuf,
    hidden: bool,
    key: SortKey,
    asc: bool,
    dirs: bool,
    search: Option<InlineStr<64>>,
}
type Reply = (u64, Result<Snapshot, String>);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntryId {
    generation: u64,
    index: usize,
}
type FilterCache = Option<(InlineStr<64>, Rc<[EntryId]>)>;
pub(super) struct Directory {
    snapshot: Snapshot,
    filtered: RefCell<FilterCache>,
    generation: u64,
    requested_generation: Arc<AtomicU64>,
    worker: Option<(mpsc::Sender<Request>, mpsc::Receiver<Reply>)>,
    waker: Arc<OnceLock<WakeHandle>>,
    pub error: Option<String>,
    pub pending: bool,
}
impl Directory {
    pub fn new(background: bool) -> Self {
        let waker = Arc::new(OnceLock::<WakeHandle>::new());
        let requested_generation = Arc::new(AtomicU64::new(0));
        let worker = if background {
            let (tx, rx) = mpsc::channel::<Request>();
            let (out, replies) = mpsc::channel();
            let worker_waker = Arc::clone(&waker);
            let generation = Arc::clone(&requested_generation);
            std::thread::spawn(move || {
                let mut current: Option<Request> = None;
                let mut watch = None;
                let mut watched_path = None;
                let mut events = [0u8; 8192];
                loop {
                    let mut req = match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                        Ok(req) => req,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let dirty =
                                watch.as_mut().is_some_and(|watch: &mut inotify::Inotify| {
                                    watch
                                        .read_events(&mut events)
                                        .is_ok_and(|mut events| events.next().is_some())
                                });
                            if !dirty {
                                continue;
                            }
                            let Some(req) = current.take() else { continue };
                            req
                        }
                    };
                    while let Ok(newer) = rx.try_recv() {
                        req = newer;
                    }
                    // Install before reading, so changes during a scan are not lost.
                    if watched_path.as_ref() != Some(&req.cwd) || watch.is_none() {
                        watched_path = Some(req.cwd.clone());
                        watch = inotify::Inotify::init().ok().filter(|watch| {
                            watch
                                .watches()
                                .add(
                                    &req.cwd,
                                    inotify::WatchMask::CREATE
                                        | inotify::WatchMask::DELETE
                                        | inotify::WatchMask::MOVED_FROM
                                        | inotify::WatchMask::MOVED_TO
                                        | inotify::WatchMask::CLOSE_WRITE
                                        | inotify::WatchMask::ATTRIB
                                        | inotify::WatchMask::DELETE_SELF
                                        | inotify::WatchMask::MOVE_SELF,
                                )
                                .is_ok()
                        });
                    }
                    let result = load(&req, || generation.load(Ordering::Relaxed) != req.id);
                    if out.send((req.id, result)).is_err() {
                        break;
                    }
                    current = Some(req);
                    if let Some(w) = worker_waker.get() {
                        w.wake();
                    }
                }
            });
            Some((tx, replies))
        } else {
            None
        };
        Self {
            snapshot: Snapshot::default(),
            filtered: RefCell::new(None),
            generation: 0,
            requested_generation,
            worker,
            waker,
            error: None,
            pending: false,
        }
    }
    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker);
    }
    pub fn clear(&mut self) {
        self.generation += 1;
        self.requested_generation
            .store(self.generation, Ordering::Relaxed);
        self.snapshot = Snapshot::default();
        self.pending = false;
        self.error = None;
        *self.filtered.get_mut() = None;
    }
    #[cfg(test)]
    pub fn insert(&mut self, item: DirEntrySlot) -> EntryId {
        *self.filtered.get_mut() = None;
        EntryId {
            generation: self.generation,
            index: self.snapshot.insert(item),
        }
    }
    pub fn request(&mut self, cwd: PathBuf, hidden: bool, key: SortKey, asc: bool, dirs: bool) {
        self.submit(Request {
            id: 0,
            cwd,
            hidden,
            key,
            asc,
            dirs,
            search: None,
        });
    }
    pub fn search(
        &mut self,
        cwd: PathBuf,
        query: InlineStr<64>,
        hidden: bool,
        sort: (SortKey, bool, bool),
    ) {
        let (key, asc, dirs) = sort;
        self.submit(Request {
            id: 0,
            cwd,
            hidden,
            key,
            asc,
            dirs,
            search: Some(query),
        });
    }
    fn submit(&mut self, mut req: Request) {
        self.clear();
        req.id = self.generation;
        if let Some((tx, _)) = &self.worker {
            self.pending = tx.send(req).is_ok();
        } else {
            self.apply(load(&req, || false));
        }
    }
    fn apply(&mut self, result: Result<Snapshot, String>) {
        self.pending = false;
        match result {
            Ok(snapshot) => {
                self.snapshot = snapshot;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        *self.filtered.get_mut() = None;
    }
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            let reply = self.worker.as_ref().and_then(|(_, rx)| rx.try_recv().ok());
            let Some((id, result)) = reply else { break };
            if id == self.generation {
                self.apply(result);
                changed = true;
            }
        }
        changed
    }
    pub fn len(&self) -> usize {
        self.snapshot.handles.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get(&self, id: EntryId) -> Option<&DirEntrySlot> {
        if id.generation != self.generation {
            return None;
        }
        let &(page, slot) = self.snapshot.handles.get(id.index)?;
        self.snapshot.pages[page].get(slot)
    }
    pub fn rename_entry(&mut self, from: &Path, to: &Path) {
        let id = self
            .iter()
            .find(|(_, entry)| Path::new(entry.path.as_str()) == from)
            .map(|(id, _)| id);
        if let Some(id) = id {
            let (page, slot) = self.snapshot.handles[id.index];
            let entry = self.snapshot.pages[page]
                .get_mut(slot)
                .expect("entry exists");
            entry.name =
                InlineStr::from_str_truncate(&to.file_name().unwrap_or_default().to_string_lossy());
            entry.path = InlineStr::from_str_truncate(&to.to_string_lossy());
            entry.ext =
                InlineStr::from_str_truncate(&to.extension().unwrap_or_default().to_string_lossy());
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = (EntryId, &DirEntrySlot)> {
        (0..self.len())
            .map(|index| EntryId {
                generation: self.generation,
                index,
            })
            .filter_map(|id| self.get(id).map(|item| (id, item)))
    }
    pub fn filtered(&self, query: &str) -> Rc<[EntryId]> {
        let mut cache = self.filtered.borrow_mut();
        if let Some((q, ids)) = &*cache {
            if q.as_str() == query {
                return ids.clone();
            }
        }
        let ids: Rc<[EntryId]> = self
            .iter()
            .filter(|(_, e)| contains_ascii_ci(e.name.as_str(), query))
            .map(|(id, _)| id)
            .collect();
        *cache = Some((InlineStr::from_str_truncate(query), ids.clone()));
        ids
    }
}
fn shortcut_fields(path: &Path, is_dir: bool) -> (bool, InlineStr<64>, InlineStr<64>) {
    let is_symlink = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let is_desktop = !is_dir && path.extension().and_then(|e| e.to_str()) == Some("desktop");
    if is_desktop {
        if let Some(info) = core_ui::applications::desktop_file_info(path) {
            return (
                true,
                info.name,
                InlineStr::from_str_truncate(info.icon.as_str()),
            );
        }
    }
    (is_symlink || is_desktop, InlineStr::new(), InlineStr::new())
}

fn load(req: &Request, cancelled: impl Fn() -> bool) -> Result<Snapshot, String> {
    let cwd = &req.cwd;
    let (show_hidden, sort_key, sort_asc, dirs_first) = (req.hidden, req.key, req.asc, req.dirs);
    let mut collected = if let Some(query) = req.search {
        crate::fs_ops::scan_search(cwd, query.as_str(), 300, show_hidden, cancelled)
            .into_iter()
            .map(|(_, path, is_dir, size_bytes, modified_secs)| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let ext = path.extension().unwrap_or_default().to_string_lossy();
                let (is_shortcut, display_name, icon_override) = shortcut_fields(&path, is_dir);
                DirEntrySlot {
                    name: InlineStr::from_str_truncate(&name),
                    path: InlineStr::from_str_truncate(&path.to_string_lossy()),
                    is_dir,
                    is_shortcut,
                    display_name,
                    icon_override,
                    size_bytes,
                    modified_secs,
                    created_secs: modified_secs,
                    ext: InlineStr::from_str_truncate(&ext),
                }
            })
            .collect()
    } else {
        read_directory(cwd, show_hidden)?
    };
    collected.sort_by(|a, b| {
        let dir_ord = if dirs_first {
            b.is_dir.cmp(&a.is_dir)
        } else {
            std::cmp::Ordering::Equal
        };
        dir_ord.then_with(|| {
            let ord = match sort_key {
                SortKey::Name => a
                    .name
                    .as_str()
                    .to_lowercase()
                    .cmp(&b.name.as_str().to_lowercase()),
                SortKey::Size => a.size_bytes.cmp(&b.size_bytes),
                SortKey::Kind => a
                    .ext
                    .as_str()
                    .to_lowercase()
                    .cmp(&b.ext.as_str().to_lowercase()),
                SortKey::Modified => a.modified_secs.cmp(&b.modified_secs),
                SortKey::Created => a.created_secs.cmp(&b.created_secs),
            };
            if sort_asc {
                ord
            } else {
                ord.reverse()
            }
        })
    });

    let mut snapshot = Snapshot::default();
    for item in collected {
        snapshot.insert(item);
    }
    Ok(snapshot)
}

fn read_directory(cwd: &std::path::Path, show_hidden: bool) -> Result<Vec<DirEntrySlot>, String> {
    let read = std::fs::read_dir(cwd).map_err(|e| e.to_string())?;
    let mut collected = Vec::new();
    for item in read.flatten() {
        let name = item.file_name();
        let name_str = name.to_string_lossy();
        if !show_hidden && name_str.starts_with('.') {
            continue;
        }
        let path = item.path();
        let meta = item.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified_secs = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let created_secs = meta
            .as_ref()
            .and_then(|m| m.created().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(modified_secs);
        let ext_str = if is_dir {
            "Carpeta"
        } else {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("Archivo")
        };
        let (is_shortcut, display_name, icon_override) = shortcut_fields(&path, is_dir);
        collected.push(DirEntrySlot {
            name: InlineStr::from_str_truncate(&name_str),
            path: InlineStr::from_str_truncate(&path.to_string_lossy()),
            is_dir,
            is_shortcut,
            display_name,
            icon_override,
            size_bytes,
            modified_secs,
            created_secs,
            ext: InlineStr::from_str_truncate(ext_str),
        });
    }
    Ok(collected)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(name: &str) -> DirEntrySlot {
        DirEntrySlot {
            name: InlineStr::from_str_truncate(name),
            path: InlineStr::from_str_truncate(name),
            is_dir: false,
            is_shortcut: false,
            display_name: InlineStr::new(),
            icon_override: InlineStr::new(),
            size_bytes: 0,
            modified_secs: 0,
            created_secs: 0,
            ext: InlineStr::new(),
        }
    }
    #[test]
    fn watches_external_moves_and_switches_directories() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("source");
        let destination = base.path().join("destination");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(source.join("file"), b"hello").unwrap();
        let mut directory = Directory::new(true);
        fn wait(directory: &mut Directory, count: usize) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if directory.poll() && directory.len() == count {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "directory did not refresh"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        directory.request(source.clone(), false, SortKey::Name, true, true);
        wait(&mut directory, 1);
        std::fs::rename(source.join("file"), destination.join("file")).unwrap();
        wait(&mut directory, 0);
        directory.request(destination.clone(), false, SortKey::Name, true, true);
        wait(&mut directory, 1);
        std::fs::write(destination.join("second"), b"world").unwrap();
        wait(&mut directory, 2);
    }
    #[test]
    fn loads_and_sorts_more_than_one_page() {
        let base = std::env::temp_dir().join(format!("arenade-paged-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        for i in (0..1100).rev() {
            std::fs::write(base.join(format!("file-{i:04}")), b"").unwrap();
        }
        let result = load(
            &Request {
                id: 1,
                cwd: base.clone(),
                hidden: false,
                key: SortKey::Name,
                asc: true,
                dirs: true,
                search: None,
            },
            || false,
        )
        .unwrap();
        assert_eq!(result.handles.len(), 1100);
        let mut directory = Directory::new(false);
        directory.apply(Ok(result));
        assert_eq!(
            directory
                .get(EntryId {
                    generation: directory.generation,
                    index: 0
                })
                .unwrap()
                .name
                .as_str(),
            "file-0000"
        );
        assert_eq!(
            directory
                .get(EntryId {
                    generation: directory.generation,
                    index: 1099
                })
                .unwrap()
                .name
                .as_str(),
            "file-1099"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn filtered_snapshot_is_reused_until_query_or_contents_change() {
        let mut directory = Directory::new(false);
        directory.insert(item("alpha"));
        directory.insert(item("beta"));
        let first = directory.filtered("a");
        for _ in 0..100 {
            assert!(Rc::ptr_eq(&first, &directory.filtered("a")));
        }
        assert_eq!(directory.filtered("beta")[0].index, 1);
        directory.clear();
        directory.insert(item("gamma"));
        assert_eq!(&*directory.filtered("beta"), &[]);
        assert!(directory.get(first[0]).is_none());
        assert_eq!(first.len(), 2); // a frame may retain the old index snapshot safely
    }
    #[test]
    fn stale_worker_reply_cannot_replace_current_directory() {
        let mut directory = Directory::new(false);
        directory.generation = 2;
        let (tx, _) = mpsc::channel();
        let (out, rx) = mpsc::channel();
        directory.worker = Some((tx, rx));
        let mut stale = Snapshot::default();
        stale.insert(item("stale"));
        let mut current = Snapshot::default();
        current.insert(item("current"));
        out.send((1, Ok(stale))).unwrap();
        out.send((2, Ok(current))).unwrap();
        assert!(directory.poll());
        assert_eq!(
            directory
                .get(EntryId {
                    generation: directory.generation,
                    index: 0
                })
                .unwrap()
                .name
                .as_str(),
            "current"
        );
        assert!(!directory.poll());
    }

    #[test]
    fn read_directory_marks_desktop_shortcuts_and_symlinks() {
        let base = tempfile::tempdir().unwrap();
        let normal = base.path().join("notas.txt");
        std::fs::write(&normal, b"hello").unwrap();

        let desktop = base.path().join("calc.desktop");
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nType=Application\nName=Calculadora\nExec=rx-calc\nIcon=rx-calc\n",
        )
        .unwrap();

        let link = base.path().join("enlace.txt");
        std::os::unix::fs::symlink(&normal, &link).unwrap();

        let entries = read_directory(base.path(), false).unwrap();
        let find = |name: &str| entries.iter().find(|e| e.name.as_str() == name).unwrap();

        let n = find("notas.txt");
        assert!(!n.is_shortcut);
        assert!(n.display_name.is_empty());

        let d = find("calc.desktop");
        assert!(d.is_shortcut);
        assert_eq!(d.display_name.as_str(), "Calculadora");
        assert_eq!(d.icon_override.as_str(), "rx-calc");

        let l = find("enlace.txt");
        assert!(l.is_shortcut);
    }
}
