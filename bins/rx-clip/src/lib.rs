#![forbid(unsafe_code)]

//! `rx-clip`: pure-Rust Qlipper-style Wayland clipboard manager (`ext-data-control-v1` + `ksni`
//! system tray icon/menu + searchable LayerShell flyout + pinned entries).

mod x11_bridge;

use std::io::{BufRead as _, BufReader, BufWriter, Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use x11_bridge::{X11BridgeCmd, X11BridgeHandle};

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::wayland::calloop::EventLoop;
use core_ui::wayland::smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ButtonVariant, ButtonWidget, InputState,
    KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig, RectWidget, SurfaceCanvas,
    TextAlign, TextEngine, TextInputWidget, Theme, UiRect,
};
use ksni::blocking::TrayMethods;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

const SELF_MIME: &str = "application/x-arenade-rx-clip";
const PNG_MIME: &str = "image/png";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_PREFIX: &str = "PNG\t";
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 128 * 1024 * 1024;
const CLIP_CAP: usize = 32;
const MAX_HISTORY_BYTES: usize = MAX_TEXT_BYTES * CLIP_CAP;
const MEMORY_CHECK_INTERVAL: Duration = Duration::from_secs(10);
const RESTORE_DEBOUNCE: Duration = Duration::from_millis(250);
const PENDING_READ_GRACE: Duration = Duration::from_millis(1500);
const PIN_PREFIX: &str = "PIN\t";

fn history_budget(meminfo: &str) -> usize {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<usize>().ok())
        .map(|kib| {
            let available = kib.saturating_mul(1024);
            let regular_budget = (available / 50).clamp(MAX_TEXT_BYTES, MAX_HISTORY_BYTES);
            let image_headroom = (available / 8).min(MAX_PNG_BYTES);
            regular_budget.max(image_headroom)
        })
        .unwrap_or(MAX_TEXT_BYTES)
}

fn available_history_budget() -> usize {
    history_budget(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default())
}

#[derive(Default)]
struct HistoryPressure {
    last_check: Option<Instant>,
    was_over_budget: bool,
}

impl HistoryPressure {
    fn prune_if_sustained(&mut self, history: &mut ClipHistory) -> bool {
        let now = Instant::now();
        if self
            .last_check
            .is_some_and(|last| now.duration_since(last) < MEMORY_CHECK_INTERVAL)
        {
            return false;
        }
        self.last_check = Some(now);
        let budget = available_history_budget();
        let over_budget = history.payload_bytes() > budget;
        let should_prune = over_budget && self.was_over_budget;
        self.was_over_budget = over_budget && !should_prune;
        should_prune && history.trim_to_budget(budget)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClipPayload {
    Text(Arc<str>),
    Png(Arc<[u8]>),
}

impl ClipPayload {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Png(bytes) => bytes,
        }
    }

    fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        if bytes.starts_with(PNG_SIGNATURE) {
            return (bytes.len() <= MAX_PNG_BYTES).then(|| Self::Png(bytes.into()));
        }
        if bytes.len() > MAX_TEXT_BYTES {
            return None;
        }
        let text = std::str::from_utf8(&bytes).ok()?.trim_matches('\0');
        if text.trim().is_empty() {
            return None;
        }
        Some(Self::Text(Arc::from(text)))
    }
}

impl AsRef<str> for ClipPayload {
    fn as_ref(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Png(_) => "Imagen PNG",
        }
    }
}

#[derive(Clone, Debug)]
struct ClipSlot {
    text: ClipPayload,
    chars: usize,
    lines: usize,
    seq: u64,
    pinned: bool,
}

#[derive(Debug)]
struct ClipHistory {
    slots: FixedSlotArena<ClipSlot, CLIP_CAP>,
    next_seq: u64,
}

impl ClipHistory {
    fn new() -> Self {
        Self {
            slots: FixedSlotArena::new(),
            next_seq: 1,
        }
    }

    fn push(&mut self, raw: &str) -> bool {
        self.push_with_budget(raw, false, MAX_HISTORY_BYTES)
            .is_some()
    }

    #[cfg(test)]
    fn push_with_pin(&mut self, raw: &str, pinned: bool) -> bool {
        self.push_with_budget(raw, pinned, MAX_HISTORY_BYTES)
            .is_some()
    }

    // The return value reports whether enforcing the budget evicted any entries.
    fn push_with_budget(&mut self, raw: &str, pinned: bool, budget: usize) -> Option<bool> {
        let trimmed = raw.trim_matches('\0');
        if trimmed.trim().is_empty() {
            return None;
        }
        self.push_payload(ClipPayload::Text(Arc::from(trimmed)), pinned, budget)
    }

    fn push_payload(&mut self, payload: ClipPayload, pinned: bool, budget: usize) -> Option<bool> {
        let len = payload.bytes().len();
        let item_limit = match &payload {
            ClipPayload::Text(_) => MAX_TEXT_BYTES,
            ClipPayload::Png(_) => MAX_PNG_BYTES,
        };
        if len > item_limit.min(budget) {
            return None;
        }
        let found = self
            .slots
            .iter()
            .find(|(_, s)| s.text == payload)
            .map(|(id, _)| id);

        if let Some(id) = found {
            if let Some(slot) = self.slots.get_mut(id) {
                slot.seq = self.next_seq;
                if pinned {
                    slot.pinned = true;
                }
                self.next_seq += 1;
            }
            return Some(self.trim_to_budget(budget));
        }

        let pruned = self.trim_to_budget(budget - len);
        if self.slots.len() >= CLIP_CAP {
            let victim = self
                .slots
                .iter()
                .filter(|(_, s)| !s.pinned)
                .min_by_key(|(_, s)| s.seq)
                .or_else(|| self.slots.iter().min_by_key(|(_, s)| s.seq))
                .map(|(id, _)| id);
            if let Some(oldest_id) = victim {
                let _ = self.slots.remove(oldest_id);
            }
        }

        let _ = self.slots.insert(ClipSlot {
            chars: payload.as_ref().chars().count(),
            lines: payload.as_ref().lines().count().max(1),
            text: payload,
            seq: self.next_seq,
            pinned,
        });
        self.next_seq += 1;
        Some(pruned)
    }

    fn payload_bytes(&self) -> usize {
        self.slots
            .iter()
            .map(|(_, slot)| slot.text.bytes().len())
            .sum()
    }

    fn trim_to_budget(&mut self, budget: usize) -> bool {
        let mut bytes = self.payload_bytes();
        let excess = bytes > budget;
        while bytes > budget {
            let oldest = self
                .slots
                .iter()
                .min_by_key(|(_, slot)| slot.seq)
                .map(|(id, slot)| (id, slot.text.bytes().len()));
            let Some((id, len)) = oldest else {
                break;
            };
            let _ = self.slots.remove(id);
            bytes -= len;
        }
        excess
    }

    fn push_with_current_budget(&mut self, payload: ClipPayload) -> bool {
        self.push_payload(payload, false, available_history_budget())
            .is_some()
    }

    fn latest(&self) -> Option<&ClipPayload> {
        self.slots
            .iter()
            .max_by_key(|(_, s)| s.seq)
            .map(|(_, s)| &s.text)
    }

    fn toggle_pin_by_seq(&mut self, seq: u64) -> bool {
        for (_, slot) in self.slots.iter_mut() {
            if slot.seq == seq {
                slot.pinned = !slot.pinned;
                return true;
            }
        }
        false
    }

    fn remove_by_seq(&mut self, seq: u64) -> bool {
        let found = self
            .slots
            .iter()
            .find(|(_, s)| s.seq == seq)
            .map(|(id, _)| id);
        if let Some(id) = found {
            let _ = self.slots.remove(id);
            return true;
        }
        false
    }

    fn clear(&mut self, keep_pinned: bool) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        if !keep_pinned {
            self.slots.clear();
            return true;
        }
        let mut to_remove = [None; CLIP_CAP];
        let mut len = 0usize;
        for (id, slot) in self.slots.iter() {
            if !slot.pinned && len < CLIP_CAP {
                to_remove[len] = Some(id);
                len += 1;
            }
        }
        if len == 0 {
            self.slots.clear();
            return true;
        }
        for id in to_remove.into_iter().take(len).flatten() {
            let _ = self.slots.remove(id);
        }
        true
    }

    fn filtered_indices<'a>(&'a self, query: &str, bump: &'a Bump) -> ArenaVec<'a, &'a ClipSlot> {
        let mut out = ArenaVec::with_capacity_in(self.slots.len(), bump);
        let q = query.trim();
        for (_, slot) in self.slots.iter() {
            if q.is_empty() || contains_ascii_ci(slot.text.as_ref(), q) {
                out.push(slot);
            }
        }
        out.sort_unstable_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.seq.cmp(&a.seq)));
        out
    }

    fn snapshot_vec(&self) -> Vec<ClipSlot> {
        let mut entries: Vec<ClipSlot> = self.slots.iter().map(|(_, s)| s.clone()).collect();
        entries.sort_unstable_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.seq.cmp(&a.seq)));
        entries
    }

    fn len(&self) -> usize {
        self.slots.len()
    }
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
            PathBuf::from(home).join(".cache")
        });
    let _ = std::fs::create_dir_all(&base);
    base
}

fn history_file_path() -> PathBuf {
    cache_dir().join("arenade-clip.log")
}

fn select_request_path() -> PathBuf {
    cache_dir().join("arenade-clip.select")
}

fn reload_request_path() -> PathBuf {
    cache_dir().join("arenade-clip.reload")
}

fn take_selection_request() -> Option<ClipPayload> {
    let path = select_request_path();
    let file = std::fs::File::open(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let mut bytes = Vec::new();
    if file
        .take(MAX_PNG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?
        > MAX_PNG_BYTES
    {
        return None;
    }
    ClipPayload::from_bytes(bytes)
}

fn popup_socket_path() -> Option<PathBuf> {
    let dir = core_ui::security::runtime_dir()?;
    Some(dir.join("rx-clip-popup.sock"))
}

fn try_toggle_existing_popup() -> bool {
    let Some(sock) = popup_socket_path() else {
        return false;
    };
    if let Ok(mut stream) = core_ui::security::connect_private_socket(&sock) {
        let _ = stream.write_all(b"close");
        return true;
    }
    false
}

fn spawn_singleton_listener() -> Arc<AtomicBool> {
    let close_flag = Arc::new(AtomicBool::new(false));
    let Some(sock) = popup_socket_path() else {
        return close_flag;
    };
    let _ = std::fs::remove_file(&sock);
    let Ok(listener) = core_ui::security::bind_private_socket(&sock) else {
        return close_flag;
    };
    let flag_clone = close_flag.clone();
    std::thread::spawn(move || {
        if let Some(mut s) = listener
            .incoming()
            .flatten()
            .find(core_ui::security::same_user)
        {
            let mut buf = [0u8; 16];
            let _ = s.read(&mut buf);
            flag_clone.store(true, Ordering::Relaxed);
        }
        let _ = std::fs::remove_file(&sock);
    });
    close_flag
}

fn spawn_popup() {
    let _ = core_ui::applet_command("rx-clip")
        .arg("--popup")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn encode_escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

fn decode_escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn write_cache_file(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<std::fs::File>) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let mut writer = BufWriter::new(file);
        write(&mut writer)?;
        writer.flush()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn save_history(history: &ClipHistory) {
    let mut entries: Vec<&ClipSlot> = history.slots.iter().map(|(_, s)| s).collect();
    entries.sort_by_key(|s| s.seq);
    let _ = write_cache_file(&history_file_path(), |writer| {
        for slot in entries {
            if slot.pinned {
                writer.write_all(PIN_PREFIX.as_bytes())?;
            }
            match &slot.text {
                ClipPayload::Text(text) => writeln!(writer, "{}", encode_escaped(text))?,
                ClipPayload::Png(bytes) => {
                    writer.write_all(PNG_PREFIX.as_bytes())?;
                    let digits = b"0123456789abcdef";
                    let mut encoded = [0; 8192];
                    for chunk in bytes.chunks(encoded.len() / 2) {
                        for (&byte, pair) in chunk.iter().zip(encoded.as_chunks_mut::<2>().0) {
                            *pair = [
                                digits[usize::from(byte >> 4)],
                                digits[usize::from(byte & 15)],
                            ];
                        }
                        writer.write_all(&encoded[..chunk.len() * 2])?;
                    }
                    writer.write_all(b"\n")?;
                }
            }
        }
        Ok(())
    });
}

fn decode_png(hex: &str, budget: usize) -> Option<ClipPayload> {
    if !hex.len().is_multiple_of(2) || hex.len() / 2 > budget.min(MAX_PNG_BYTES) {
        return None;
    }
    let bytes: Vec<u8> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            Some(((high << 4) | low) as u8)
        })
        .collect::<Option<_>>()?;
    bytes
        .starts_with(PNG_SIGNATURE)
        .then(|| ClipPayload::Png(bytes.into()))
}

fn read_history(budget: usize) -> (ClipHistory, bool) {
    let mut history = ClipHistory::new();
    let mut pruned = false;
    if let Ok(file) = std::fs::File::open(history_file_path()) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let (pinned, rest) = match line.strip_prefix(PIN_PREFIX) {
                Some(r) => (true, r),
                None => (false, line.as_str()),
            };
            let result = if let Some(hex) = rest.strip_prefix(PNG_PREFIX) {
                decode_png(hex, budget).and_then(|png| history.push_payload(png, pinned, budget))
            } else {
                history.push_with_budget(&decode_escaped(rest), pinned, budget)
            };
            pruned |= result.unwrap_or(false);
        }
    }
    (history, pruned)
}

fn load_history() -> ClipHistory {
    read_history(MAX_HISTORY_BYTES).0
}

fn load_managed_history() -> ClipHistory {
    let (history, pruned) = read_history(available_history_budget());
    if pruned {
        save_history(&history);
    }
    history
}

fn notify_daemon_reload() {
    let _ = std::fs::write(reload_request_path(), "1");
}

fn format_menu_label(raw: &str, pinned: bool) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(raw)
        .trim();
    let end = first_line
        .char_indices()
        .nth(44)
        .map(|(i, _)| i)
        .unwrap_or(first_line.len());
    let ellipsis = if end < first_line.len() { "…" } else { "" };
    let clean = &first_line[..end];
    if pinned {
        format!("★ {clean}{ellipsis}")
    } else {
        format!("{clean}{ellipsis}")
    }
}

enum TrayCmd {
    Select(ClipPayload),
    ClearUnpinned,
    ClearAll,
    ClearClipboard,
}

struct ClipTray {
    entries: Vec<ClipSlot>,
    cmd_tx: mpsc::Sender<TrayCmd>,
}

impl ksni::Tray for ClipTray {
    fn id(&self) -> String {
        "rx-clip".into()
    }

    fn icon_name(&self) -> String {
        "edit-paste".into()
    }

    fn title(&self) -> String {
        format!("Portapapeles ({})", self.entries.len())
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        spawn_popup();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut items: Vec<ksni::MenuItem<Self>> =
            Vec::with_capacity(self.entries.len().min(12) + 6);

        if self.entries.is_empty() {
            items.push(
                StandardItem {
                    label: "Portapapeles vacío".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            for slot in self.entries.iter().take(12) {
                let text = slot.text.clone();
                let label = format_menu_label(slot.text.as_ref(), slot.pinned);
                items.push(
                    StandardItem {
                        label,
                        activate: Box::new(move |tray: &mut Self| {
                            let _ = tray.cmd_tx.send(TrayCmd::Select(text.clone()));
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Abrir historial (Ctrl+Alt+V)".into(),
                activate: Box::new(|_| spawn_popup()),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Limpiar historial".into(),
                enabled: !self.entries.is_empty(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(TrayCmd::ClearUnpinned);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Vaciar todo (incl. fijados)".into(),
                enabled: !self.entries.is_empty(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(TrayCmd::ClearAll);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Vaciar selección actual".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(TrayCmd::ClearClipboard);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

#[derive(Default)]
struct OfferData {
    mimes: Mutex<Vec<String>>,
}

#[derive(Default)]
enum LastSelection {
    #[default]
    None,
    SelfOwned,
    Untracked,
    Reading {
        generation: u64,
    },
    Ready {
        generation: u64,
        payload: ClipPayload,
    },
}

#[derive(Clone, Copy)]
struct PendingRestore {
    generation: u64,
    ready_at: Instant,
    deadline: Instant,
}

#[derive(Default)]
struct SelectionTracker {
    next_gen: u64,
    last: LastSelection,
    pending_restore: Option<PendingRestore>,
}

impl SelectionTracker {
    fn on_external_offer_started(&mut self) -> u64 {
        self.pending_restore = None;
        self.next_gen = self.next_gen.wrapping_add(1);
        let generation = self.next_gen;
        self.last = LastSelection::Reading { generation };
        generation
    }

    fn on_self_offer(&mut self) {
        self.pending_restore = None;
        self.last = LastSelection::SelfOwned;
    }

    fn on_untracked_offer(&mut self) {
        self.pending_restore = None;
        self.last = LastSelection::Untracked;
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        matches!(
            self.last,
            LastSelection::Ready { generation: g, .. } | LastSelection::Reading { generation: g }
                if g == generation
        )
    }

    fn on_explicit_clear(&mut self) {
        self.pending_restore = None;
        self.last = LastSelection::None;
    }

    fn on_offer_read(&mut self, generation: u64, payload: Option<ClipPayload>) {
        if matches!(self.last, LastSelection::Reading { generation: g } if g == generation) {
            match payload {
                Some(payload) => {
                    self.last = LastSelection::Ready {
                        generation,
                        payload,
                    };
                }
                None => {
                    self.last = LastSelection::Untracked;
                    if self
                        .pending_restore
                        .is_some_and(|p| p.generation == generation)
                    {
                        self.pending_restore = None;
                    }
                }
            }
        }
    }

    fn on_selection_cleared(&mut self, now: Instant, has_active_source: bool) {
        if has_active_source {
            return;
        }
        match &self.last {
            LastSelection::Reading { generation } | LastSelection::Ready { generation, .. } => {
                self.pending_restore = Some(PendingRestore {
                    generation: *generation,
                    ready_at: now + RESTORE_DEBOUNCE,
                    deadline: now + PENDING_READ_GRACE,
                });
            }
            LastSelection::None | LastSelection::SelfOwned | LastSelection::Untracked => {
                self.pending_restore = None;
            }
        }
    }

    fn take_due_restore(&mut self, now: Instant, has_active_source: bool) -> Option<ClipPayload> {
        if has_active_source {
            self.pending_restore = None;
            return None;
        }
        let pending = self.pending_restore?;
        if now < pending.ready_at {
            return None;
        }
        match &self.last {
            LastSelection::Ready {
                generation,
                payload,
            } if *generation == pending.generation => {
                let payload = payload.clone();
                self.pending_restore = None;
                self.last = LastSelection::SelfOwned;
                Some(payload)
            }
            LastSelection::Reading { generation } if *generation == pending.generation => {
                if now >= pending.deadline {
                    self.pending_restore = None;
                    self.last = LastSelection::Untracked;
                }
                None
            }
            _ => {
                self.pending_restore = None;
                None
            }
        }
    }

    fn next_wait(&self, now: Instant) -> Duration {
        match self.pending_restore {
            Some(pending) if now < pending.ready_at => pending
                .ready_at
                .saturating_duration_since(now)
                .min(Duration::from_millis(200)),
            Some(pending) => {
                if matches!(
                    self.last,
                    LastSelection::Reading { generation } if generation == pending.generation
                ) {
                    pending
                        .deadline
                        .saturating_duration_since(now)
                        .min(Duration::from_millis(50))
                } else {
                    Duration::ZERO
                }
            }
            None => Duration::from_millis(200),
        }
    }
}

struct ClipDaemon {
    conn: Connection,
    qh: QueueHandle<Self>,
    manager: Option<ExtDataControlManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    device: Option<ExtDataControlDeviceV1>,
    current_offer: Option<ExtDataControlOfferV1>,
    active_source: Option<(ExtDataControlSourceV1, ClipPayload)>,
    history: ClipHistory,
    clip_tx: mpsc::Sender<(u64, Option<ClipPayload>)>,
    wake_ping: core_ui::wayland::calloop::ping::Ping,
    tracker: SelectionTracker,
    tray_handle: Option<ksni::blocking::Handle<ClipTray>>,
    x11_bridge: X11BridgeHandle,
}

impl ClipDaemon {
    fn maybe_bind_device(&mut self) {
        if self.device.is_none() {
            if let (Some(ref mgr), Some(ref seat)) = (&self.manager, &self.seat) {
                self.device = Some(mgr.get_data_device(seat, &self.qh, ()));
            }
        }
    }

    fn sync_tray(&self) {
        if let Some(ref handle) = self.tray_handle {
            let snap = self.history.snapshot_vec();
            handle.update(move |tray: &mut ClipTray| {
                tray.entries = snap;
            });
        }
    }

    fn install_selection(&mut self, payload: ClipPayload) {
        let (Some(ref mgr), Some(ref dev)) = (&self.manager, &self.device) else {
            return;
        };
        if let Some((old_src, _)) = self.active_source.take() {
            old_src.destroy();
        }
        let source = mgr.create_data_source(&self.qh, ());
        match &payload {
            ClipPayload::Text(_) => {
                source.offer("text/plain;charset=utf-8".into());
                source.offer("text/plain".into());
                source.offer("UTF8_STRING".into());
                source.offer("STRING".into());
                source.offer("TEXT".into());
            }
            ClipPayload::Png(_) => source.offer(PNG_MIME.into()),
        }
        source.offer(SELF_MIME.into());
        dev.set_selection(Some(&source));
        self.active_source = Some((source, payload));
        self.tracker.on_self_offer();
        let _ = self.conn.flush();
    }

    fn clear_selection(&mut self) {
        self.tracker.on_explicit_clear();
        self.x11_bridge.send(X11BridgeCmd::ClearIfOwned);
        if let Some((old_src, _)) = self.active_source.take() {
            old_src.destroy();
        }
        if let Some(ref dev) = self.device {
            dev.set_selection(None);
            let _ = self.conn.flush();
        }
    }

    fn record_and_persist(&mut self, payload: ClipPayload) {
        if self.history.push_with_current_budget(payload) {
            save_history(&self.history);
            self.sync_tray();
        }
    }

    fn select_payload(&mut self, payload: ClipPayload) {
        self.record_and_persist(payload.clone());
        self.install_selection(payload);
    }

    fn process_pending_ipc_files(&mut self) {
        let reload_path = reload_request_path();
        if reload_path.exists() {
            let _ = std::fs::remove_file(&reload_path);
            self.history = load_managed_history();
            self.sync_tray();
        }
        if let Some(payload) = take_selection_request() {
            self.select_payload(payload);
        }
    }

    fn process_tray_cmds(&mut self, tray_rx: &mpsc::Receiver<TrayCmd>) {
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                TrayCmd::Select(text) => self.select_payload(text),
                TrayCmd::ClearUnpinned => {
                    if self.history.clear(true) {
                        save_history(&self.history);
                        self.sync_tray();
                    }
                }
                TrayCmd::ClearAll => {
                    if self.history.clear(false) {
                        save_history(&self.history);
                        self.clear_selection();
                        self.sync_tray();
                    }
                }
                TrayCmd::ClearClipboard => {
                    self.clear_selection();
                }
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ClipDaemon {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ClipDaemon {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for ClipDaemon {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlOfferV1, OfferData> for ClipDaemon {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        data: &OfferData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            if let Ok(mut list) = data.mimes.lock() {
                list.push(mime_type);
            }
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for ClipDaemon {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                if let Some((ref active, ref payload)) = state.active_source {
                    if active == proxy {
                        let payload = payload.clone();
                        std::thread::spawn(move || {
                            let _ = std::fs::File::from(fd).write_all(payload.bytes());
                        });
                    }
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                let is_active = state
                    .active_source
                    .as_ref()
                    .is_some_and(|(s, _)| s == proxy);
                if is_active {
                    if let Some((s, _)) = state.active_source.take() {
                        s.destroy();
                    }
                } else {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}

fn read_offer(reader: impl std::io::Read) -> std::io::Result<String> {
    let mut text = String::new();
    reader
        .take(MAX_TEXT_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_TEXT_BYTES {
        return Err(std::io::Error::other("clipboard text exceeds 8 MiB"));
    }
    Ok(text)
}

fn pick_preferred_mime(mimes: &[String]) -> Option<&'static str> {
    if mimes.iter().any(|m| m == SELF_MIME) {
        return None;
    }
    [
        PNG_MIME,
        "text/plain;charset=utf-8",
        "text/plain",
        "UTF8_STRING",
        "STRING",
    ]
    .into_iter()
    .find(|&pref| mimes.iter().any(|m| m == pref))
}

impl Dispatch<ExtDataControlDeviceV1, ()> for ClipDaemon {
    wayland_client::event_created_child!(ClipDaemon, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, OfferData::default()),
    ]);

    fn event(
        state: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::Selection { id } => {
                if let Some(prev) = state.current_offer.take() {
                    prev.destroy();
                }
                let Some(offer) = id else {
                    state
                        .tracker
                        .on_selection_cleared(Instant::now(), state.active_source.is_some());
                    return;
                };

                let (is_self, chosen_mime) = offer
                    .data::<OfferData>()
                    .and_then(|d| {
                        d.mimes.lock().ok().map(|m| {
                            let is_self = m.iter().any(|t| t == SELF_MIME);
                            (is_self, pick_preferred_mime(&m))
                        })
                    })
                    .unwrap_or((false, None));

                if is_self {
                    state.tracker.on_self_offer();
                    if let Some((_, ref payload)) = state.active_source {
                        state
                            .x11_bridge
                            .send(X11BridgeCmd::ForceSet(payload.clone()));
                    }
                    state.current_offer = Some(offer);
                    return;
                }

                let Some(mime) = chosen_mime else {
                    state.tracker.on_untracked_offer();
                    state.current_offer = Some(offer);
                    return;
                };

                let generation = state.tracker.on_external_offer_started();
                if let Ok((mut read_end, write_end)) = std::io::pipe() {
                    offer.receive(mime.into(), write_end.as_fd());
                    drop(write_end);
                    let _ = conn.flush();
                    let tx = state.clip_tx.clone();
                    let wake_ping = state.wake_ping.clone();
                    std::thread::spawn(move || {
                        let payload = if mime == PNG_MIME {
                            let limit = available_history_budget().min(MAX_PNG_BYTES);
                            let mut bytes = Vec::new();
                            read_end
                                .take(limit as u64 + 1)
                                .read_to_end(&mut bytes)
                                .ok()
                                .filter(|&size| size <= limit && bytes.starts_with(PNG_SIGNATURE))
                                .map(|_| ClipPayload::Png(bytes.into()))
                        } else {
                            read_offer(&mut read_end)
                                .ok()
                                .and_then(|text| ClipPayload::from_bytes(text.into_bytes()))
                        };
                        let _ = tx.send((generation, payload));
                        wake_ping.ping();
                    });
                } else {
                    state.tracker.on_offer_read(generation, None);
                }
                state.current_offer = Some(offer);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                if let Some(prev) = state.current_offer.take() {
                    prev.destroy();
                }
                device.destroy();
                state.device = None;
            }
            _ => {}
        }
    }
}

fn spawn_clip_tray(
    history: &ClipHistory,
    cmd_tx: mpsc::Sender<TrayCmd>,
) -> Option<ksni::blocking::Handle<ClipTray>> {
    let tray = ClipTray {
        entries: history.snapshot_vec(),
        cmd_tx,
    };
    match tray.assume_sni_available(true).spawn() {
        Ok(h) => Some(h),
        Err(err) => {
            eprintln!("rx-clip: aviso al registrar icono SNI: {err}");
            None
        }
    }
}

fn run_daemon() -> Result<(), Box<dyn std::error::Error>> {
    let history = load_managed_history();
    let mut pressure = HistoryPressure::default();
    let (tray_tx, tray_rx) = mpsc::channel();
    let tray_handle = spawn_clip_tray(&history, tray_tx);
    let x11_bridge = X11BridgeHandle::spawn();

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init::<ClipDaemon>(&conn)?;
    let qh = event_queue.handle();

    let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ()) else {
        eprintln!("rx-clip: ext-data-control-v1 not advertised, staying alive with tray");
        let mut fallback_hist = history;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let reload_path = reload_request_path();
            let reloaded = reload_path.exists();
            if reloaded {
                let _ = std::fs::remove_file(&reload_path);
                fallback_hist = load_managed_history();
            }
            let selected = if let Some(payload) = take_selection_request() {
                x11_bridge.send(X11BridgeCmd::ForceSet(payload.clone()));
                fallback_hist.push_with_current_budget(payload)
            } else {
                false
            };
            let pruned = pressure.prune_if_sustained(&mut fallback_hist);
            if selected || pruned {
                save_history(&fallback_hist);
            }
            if reloaded || selected || pruned {
                if let Some(ref handle) = tray_handle {
                    let snap = fallback_hist.snapshot_vec();
                    handle.update(move |t: &mut ClipTray| t.entries = snap);
                }
            }
            while let Ok(cmd) = tray_rx.try_recv() {
                match cmd {
                    TrayCmd::Select(text) => {
                        let _ = fallback_hist.push_with_current_budget(text.clone());
                        save_history(&fallback_hist);
                        x11_bridge.send(X11BridgeCmd::ForceSet(text));
                    }
                    TrayCmd::ClearUnpinned => {
                        let _ = fallback_hist.clear(true);
                        save_history(&fallback_hist);
                    }
                    TrayCmd::ClearAll => {
                        let _ = fallback_hist.clear(false);
                        save_history(&fallback_hist);
                    }
                    TrayCmd::ClearClipboard => {
                        x11_bridge.send(X11BridgeCmd::ClearIfOwned);
                    }
                }
                if let Some(ref handle) = tray_handle {
                    let snap = fallback_hist.snapshot_vec();
                    handle.update(move |t: &mut ClipTray| t.entries = snap);
                }
            }
        }
    };
    let seat = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=9, ()).ok();
    let (clip_tx, clip_rx) = mpsc::channel();
    let (wake_ping, wake_source) = core_ui::wayland::calloop::ping::make_ping()?;

    let mut daemon = ClipDaemon {
        conn: conn.clone(),
        qh,
        manager: Some(manager),
        seat,
        device: None,
        current_offer: None,
        active_source: None,
        history,
        clip_tx,
        wake_ping,
        tracker: SelectionTracker::default(),
        tray_handle,
        x11_bridge,
    };
    daemon.maybe_bind_device();
    let _ = conn.flush();

    let mut event_loop: EventLoop<ClipDaemon> = EventLoop::try_new()?;
    WaylandSource::new(conn, event_queue).insert(event_loop.handle())?;
    event_loop
        .handle()
        .insert_source(wake_source, |_, _, _| {})?;

    loop {
        let wait = daemon.tracker.next_wait(Instant::now());
        if let Err(err) = event_loop.dispatch(Some(wait), &mut daemon) {
            if core_ui::wayland::is_wayland_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        while let Ok((generation, payload)) = clip_rx.try_recv() {
            daemon.tracker.on_offer_read(generation, payload.clone());
            if let Some(payload) = payload {
                if daemon.tracker.is_current_generation(generation) {
                    daemon
                        .x11_bridge
                        .send(X11BridgeCmd::MirrorIfWaylandOwned(payload.clone()));
                }
                daemon.record_and_persist(payload);
            }
        }
        daemon.process_tray_cmds(&tray_rx);
        daemon.process_pending_ipc_files();
        if let Some(payload) = daemon
            .tracker
            .take_due_restore(Instant::now(), daemon.active_source.is_some())
        {
            daemon.install_selection(payload);
        }
        if pressure.prune_if_sustained(&mut daemon.history) {
            save_history(&daemon.history);
            daemon.sync_tray();
        }
    }
}

struct ClipPopupApp {
    history: ClipHistory,
    query: InlineStr<64>,
    selected: usize,
    scroll: usize,
    chosen: Option<ClipPayload>,
    modified: bool,
    live_system: bool,
    panel_height: f32,
    close_flag: Arc<AtomicBool>,
    last_click: Option<(Instant, usize)>,
}

impl ClipPopupApp {
    fn new(
        history: ClipHistory,
        live_system: bool,
        panel_height: f32,
        close_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            history,
            query: InlineStr::new(),
            selected: 0,
            scroll: 0,
            chosen: None,
            modified: false,
            live_system,
            panel_height,
            close_flag,
            last_click: None,
        }
    }

    fn single_line_preview<'a>(raw: &str, max_chars: usize, bump: &'a Bump) -> &'a str {
        let one_line = raw
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(raw)
            .trim();
        let end = one_line
            .char_indices()
            .nth(max_chars)
            .map(|(i, _)| i)
            .unwrap_or(one_line.len());
        if end < one_line.len() {
            CycleArena::alloc_fmt(bump, format_args!("{}…", &one_line[..end]))
        } else {
            CycleArena::alloc_str(bump, one_line)
        }
    }

    fn persist_if_modified(&mut self) {
        if self.live_system && std::mem::take(&mut self.modified) {
            save_history(&self.history);
            notify_daemon_reload();
        }
    }
}

impl Drop for ClipPopupApp {
    fn drop(&mut self) {
        self.persist_if_modified();
    }
}

impl LayerAppHandler for ClipPopupApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape || input.focus_lost || self.close_flag.load(Ordering::Relaxed) {
            if self.live_system {
                if let Some(path) = popup_socket_path() {
                    let _ = std::fs::remove_file(path);
                }
            }
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let card_w = 420.0_f32.min(w);
        let card_h = 380.0_f32.min(h);
        let root = if w > card_w + 16.0 && h > card_h + self.panel_height + 16.0 {
            UiRect::new(
                (w - card_w - 8.0).max(8.0),
                (h - card_h - self.panel_height - 4.0).max(8.0),
                card_w,
                card_h,
            )
        } else {
            UiRect::new(0.0, 0.0, w, h)
        };

        if (input.pointer_just_pressed || input.secondary_just_released)
            && !root.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            if self.live_system {
                if let Some(path) = popup_socket_path() {
                    let _ = std::fs::remove_file(path);
                }
            }
            return false;
        }

        canvas.clear(core_ui::ColorRgba::rgba(0, 0, 0, 0));
        canvas.draw_drop_shadow(root, 8.0, 4.0, 110);
        RectWidget::rounded_bordered(root, theme.bg_window, theme.border, 8.0)
            .draw_surface(canvas, theme);

        let inner = root.inset(10.0);

        // Header
        let (hdr_r, rest) = inner.split_top(24.0);
        canvas.draw_text(
            text,
            "Portapapeles",
            hdr_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );
        let count_lbl =
            CycleArena::alloc_fmt(bump, format_args!("{}/{}", self.history.len(), CLIP_CAP));
        canvas.draw_text_aligned(
            text,
            count_lbl,
            hdr_r,
            theme.text_secondary,
            (theme.font_size - 1.5).max(10.5),
            theme.line_height,
            TextAlign::Right,
        );

        // Search input
        let (_, rest) = rest.split_top(6.0);
        let (search_r, rest) = rest.split_top(28.0);
        let search_res = TextInputWidget {
            rect: search_r,
            placeholder: "Buscar en el historial...",
            password_mode: false,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.query);
        if search_res.changed {
            self.selected = 0;
            self.scroll = 0;
        }

        // Main list area + info line + action footer
        let (_, rest) = rest.split_top(6.0);
        let list_h = (rest.h - 62.0).max(90.0);
        let (list_r, rest) = rest.split_top(list_h);
        let (_, rest) = rest.split_top(4.0);
        let (meta_r, rest) = rest.split_top(18.0);
        let (_, footer_r) = rest.split_top(6.0);

        let ordered = self.history.filtered_indices(self.query.as_str(), bump);
        let count = ordered.len();
        if count == 0 {
            self.selected = 0;
            self.scroll = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }

        let row_h = 30.0;
        let inner_list = list_r.inset(4.0);
        let visible_rows = (inner_list.h / row_h).floor().max(1.0) as usize;
        let max_scroll = count.saturating_sub(visible_rows);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }

        // Scroll & keyboard navigation
        if list_r.contains(input.pointer_pos.0, input.pointer_pos.1) && input.scroll_delta_y != 0.0
        {
            if input.scroll_delta_y > 0.0 {
                self.scroll = (self.scroll + 1).min(max_scroll);
            } else {
                self.scroll = self.scroll.saturating_sub(1);
            }
        }
        if count > 0 {
            if input.key_up && self.selected > 0 {
                self.selected -= 1;
            } else if input.key_down && self.selected + 1 < count {
                self.selected += 1;
            }
            if self.selected < self.scroll {
                self.scroll = self.selected;
            } else if self.selected >= self.scroll + visible_rows {
                self.scroll = self.selected + 1 - visible_rows;
            }
        }

        let mut copy_slot: Option<ClipPayload> = None;
        let mut pin_seq: Option<u64> = None;
        let mut del_seq: Option<u64> = None;

        if input.key_enter || search_res.submitted {
            if let Some(slot) = ordered.get(self.selected) {
                copy_slot = Some(slot.text.clone());
            }
        } else if input.key_delete && self.query.is_empty() {
            if let Some(slot) = ordered.get(self.selected) {
                del_seq = Some(slot.seq);
            }
        }

        // Draw list container & rows
        RectWidget::bordered(list_r, theme.bg_panel, theme.border).draw(canvas, theme);
        if count == 0 {
            let empty_msg = if self.query.is_empty() {
                "Portapapeles vacío"
            } else {
                "Sin coincidencias"
            };
            canvas.draw_text_aligned(
                text,
                empty_msg,
                inner_list,
                theme.text_secondary,
                theme.font_size,
                theme.line_height,
                TextAlign::Center,
            );
        } else {
            let end = (self.scroll + visible_rows).min(count);
            for (vis_i, abs_i) in (self.scroll..end).enumerate() {
                let slot = ordered[abs_i];
                let row_r = UiRect::new(
                    inner_list.x,
                    inner_list.y + vis_i as f32 * row_h,
                    inner_list.w,
                    row_h - 2.0,
                );
                let is_sel = abs_i == self.selected;
                let hovered = row_r.contains(input.pointer_pos.0, input.pointer_pos.1);

                let del_r =
                    UiRect::new(row_r.x + row_r.w - 24.0, row_r.y + 3.0, 22.0, row_r.h - 6.0);
                let pin_r = UiRect::new(del_r.x - 24.0, row_r.y + 3.0, 22.0, row_r.h - 6.0);
                let main_r = UiRect::new(
                    row_r.x,
                    row_r.y,
                    (pin_r.x - row_r.x - 2.0).max(40.0),
                    row_r.h,
                );

                if is_sel {
                    canvas.fill_rounded_rect(row_r, 4.0, theme.accent);
                } else if hovered {
                    canvas.fill_rounded_rect(row_r, 4.0, theme.bg_hover);
                }

                let fg = if is_sel {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                };
                let preview = Self::single_line_preview(slot.text.as_ref(), 44, bump);
                let display = if slot.pinned {
                    CycleArena::alloc_fmt(bump, format_args!("★ {preview}"))
                } else {
                    preview
                };
                let txt_r = UiRect::new(
                    main_r.x + 8.0,
                    main_r.y + 1.0,
                    (main_r.w - 10.0).max(16.0),
                    main_r.h - 2.0,
                );
                canvas.draw_text_aligned(
                    text,
                    display,
                    txt_r,
                    fg,
                    (theme.font_size - 0.5).max(11.0),
                    theme.line_height,
                    TextAlign::Left,
                );

                // Inline pin & delete buttons (visible on hover, selection, or when pinned)
                let pin_hov = pin_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let del_hov = del_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                if hovered || is_sel || slot.pinned {
                    if pin_hov {
                        canvas.fill_rounded_rect(pin_r, 3.0, theme.bg_active);
                    }
                    let pin_col = if slot.pinned && !is_sel {
                        theme.accent
                    } else {
                        fg
                    };
                    canvas.draw_text_aligned(
                        text,
                        if slot.pinned { "★" } else { "☆" },
                        pin_r,
                        pin_col,
                        12.0,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }
                if hovered || is_sel {
                    if del_hov {
                        canvas.fill_rounded_rect(del_r, 3.0, theme.danger);
                    }
                    canvas.draw_text_aligned(
                        text,
                        "×",
                        del_r,
                        if del_hov { theme.text_on_accent } else { fg },
                        13.0,
                        theme.line_height,
                        TextAlign::Center,
                    );
                }

                if input.pointer_just_released {
                    if del_hov {
                        del_seq = Some(slot.seq);
                    } else if pin_hov {
                        pin_seq = Some(slot.seq);
                    } else if main_r.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        let now = Instant::now();
                        let is_dbl = self.last_click.is_some_and(|(t, idx)| {
                            idx == abs_i && now.duration_since(t).as_millis() <= 450
                        });
                        if is_dbl || is_sel {
                            self.last_click = None;
                            copy_slot = Some(slot.text.clone());
                        } else {
                            self.selected = abs_i;
                            self.last_click = Some((now, abs_i));
                        }
                    }
                }
            }
        }

        // Metadata / preview line
        let selected_slot = ordered.get(self.selected).copied();
        if let Some(slot) = selected_slot {
            let ClipSlot { lines, chars, .. } = slot;
            let meta = CycleArena::alloc_fmt(
                bump,
                format_args!(
                    "{chars} car. · {lines} {} · Enter/clic copia",
                    if *lines == 1 { "línea" } else { "líneas" }
                ),
            );
            canvas.draw_text(
                text,
                meta,
                meta_r,
                theme.text_secondary,
                (theme.font_size - 2.0).max(10.0),
            );
        } else {
            canvas.draw_text(
                text,
                "Copia cualquier texto para guardarlo aquí",
                meta_r,
                theme.text_secondary,
                (theme.font_size - 2.0).max(10.0),
            );
        }

        // Footer buttons: Copiar | Fijar | Borrar | Limpiar
        let gap = 6.0;
        let btn_h = footer_r.h.min(30.0);
        let btn_w = ((footer_r.w - gap * 3.0) / 4.0).max(60.0);
        let by = footer_r.y;

        if (ButtonWidget {
            rect: UiRect::new(footer_r.x, by, btn_w, btn_h),
            label: "Copiar",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: selected_slot.is_none(),
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if let Some(slot) = selected_slot {
                copy_slot = Some(slot.text.clone());
            }
        }

        let is_sel_pinned = selected_slot.is_some_and(|s| s.pinned);
        if (ButtonWidget {
            rect: UiRect::new(footer_r.x + (btn_w + gap), by, btn_w, btn_h),
            label: if is_sel_pinned { "Desfijar" } else { "Fijar" },
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: selected_slot.is_none(),
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if let Some(slot) = selected_slot {
                pin_seq = Some(slot.seq);
            }
        }

        if (ButtonWidget {
            rect: UiRect::new(footer_r.x + (btn_w + gap) * 2.0, by, btn_w, btn_h),
            label: "Borrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: selected_slot.is_none(),
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if let Some(slot) = selected_slot {
                del_seq = Some(slot.seq);
            }
        }

        let clear_clicked = (ButtonWidget {
            rect: UiRect::new(footer_r.x + (btn_w + gap) * 3.0, by, btn_w, btn_h),
            label: "Limpiar",
            variant: ButtonVariant::Danger,
            focused: false,
            disabled: self.history.len() == 0,
        })
        .show(canvas, text, input, theme)
        .clicked;

        drop(ordered);

        // Apply mutations after drawing
        if let Some(chosen_text) = copy_slot {
            self.chosen = Some(chosen_text);
            if self.live_system {
                if let Some(path) = popup_socket_path() {
                    let _ = std::fs::remove_file(path);
                }
            }
            return false;
        }
        if let Some(seq) = pin_seq {
            if self.history.toggle_pin_by_seq(seq) {
                self.modified = true;
            }
        }
        if let Some(seq) = del_seq {
            if self.history.remove_by_seq(seq) {
                self.modified = true;
            }
        }
        if clear_clicked && self.history.clear(true) {
            self.selected = 0;
            self.scroll = 0;
            self.modified = true;
        }

        true
    }
}

fn audit_100_frames_zero_growth() {
    let mut history = ClipHistory::new();
    let _ = history.push("curl -s http://127.0.0.1:8080/health");
    let _ = history.push_with_budget("token-eyJhbGciOiJSUzI1NiJ9", true, MAX_HISTORY_BYTES);
    let flag = Arc::new(AtomicBool::new(false));
    let mut app = ClipPopupApp::new(history, false, 32.0, flag);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(420, 380).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    let mut h = ClipHistory::new();
    assert!(h.push("uno"));
    assert!(h.push("dos"));
    assert_eq!(h.latest().map(AsRef::as_ref), Some("dos"));
    assert!(h.push("uno"));
    assert_eq!(h.latest().map(AsRef::as_ref), Some("uno"));
    assert_eq!(h.len(), 2);
    println!("rx-clip self-test ok");
}

pub fn run_main() {
    let mut popup = false;
    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--popup" => popup = true,
            _ => {}
        }
    }

    if popup {
        if try_toggle_existing_popup() {
            return;
        }
        let close_flag = spawn_singleton_listener();
        let chosen_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        struct PopupWrap {
            inner: ClipPopupApp,
            out: std::rc::Rc<std::cell::RefCell<Option<ClipPayload>>>,
        }
        impl LayerAppHandler for PopupWrap {
            fn on_tick(&mut self) -> bool {
                self.inner.persist_if_modified();
                true
            }

            fn frame(
                &mut self,
                canvas: &mut SurfaceCanvas,
                text: &mut TextEngine,
                input: &InputState,
                theme: &Theme,
                bump: &Bump,
            ) -> bool {
                let cont = self.inner.frame(canvas, text, input, theme, bump);
                if !cont {
                    *self.out.borrow_mut() = self.inner.chosen.take();
                }
                cont
            }
        }
        let arena_cfg = ArenaConfig::load_or_default();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-clip",
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            width: 0,
            height: 0,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            margin: (0, 0, 0, 0),
            tick_interval: Duration::from_millis(250),
        };
        let wrap = PopupWrap {
            inner: ClipPopupApp::new(
                load_history(),
                true,
                arena_cfg.panel_height as f32,
                close_flag,
            ),
            out: chosen_cell.clone(),
        };
        if let Err(err) = run_layer_app(cfg, wrap) {
            eprintln!("rx-clip: Wayland error: {err}");
            std::process::exit(1);
        }
        if let Some(path) = popup_socket_path() {
            let _ = std::fs::remove_file(path);
        }
        if let Some(chosen) = chosen_cell.borrow_mut().take() {
            let _ = write_cache_file(&select_request_path(), |writer| {
                writer.write_all(chosen.bytes())
            });
        }
        return;
    }

    if let Err(err) = run_daemon() {
        eprintln!("rx-clip: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_history_retains_binary_data_and_respects_budget() {
        let original = b"\x89PNG\r\n\x1a\n\xff";
        let png = decode_png("89504e470d0a1a0aff", original.len()).unwrap();
        assert_eq!(png.bytes(), original);
        assert_eq!(
            ClipPayload::from_bytes(original.to_vec()),
            Some(png.clone())
        );
        assert!(decode_png("89504e470d0a1a0aff", original.len() - 1).is_none());
        assert_eq!(pick_preferred_mime(&[PNG_MIME.into()]), Some(PNG_MIME));

        let mut history = ClipHistory::new();
        assert!(history.push("text"));
        assert_eq!(
            history.push_payload(png.clone(), false, original.len()),
            Some(true)
        );
        assert_eq!(history.latest(), Some(&png));
        assert_eq!(history.payload_bytes(), original.len());
        let bump = Bump::new();
        assert_eq!(history.filtered_indices("imagen", &bump).len(), 1);
    }

    #[test]
    fn clip_history_dedups_evicts_unpinned_and_orders_pinned_first() {
        let mut h = ClipHistory::new();
        assert!(h.push_with_pin("pinned-secret", true));
        for i in 1..=35 {
            let entry = format!("entry-{i}");
            assert!(h.push(&entry));
        }
        assert_eq!(h.len(), CLIP_CAP);
        assert_eq!(h.latest().map(AsRef::as_ref), Some("entry-35"));

        let mut arena = CycleArena::new();
        arena.scope(|bump| {
            let ordered = h.filtered_indices("", bump);
            assert_eq!(ordered.len(), CLIP_CAP);
            assert_eq!(ordered[0].text.as_ref(), "pinned-secret");
            assert!(ordered[0].pinned);
            assert_eq!(ordered[1].text.as_ref(), "entry-35");
        });

        assert!(h.clear(true));
        assert_eq!(h.len(), 1);
        assert_eq!(h.latest().map(AsRef::as_ref), Some("pinned-secret"));

        assert!(h.clear(true));
        assert_eq!(h.len(), 0);
    }

    #[test]
    fn clip_history_filter_and_escape_roundtrip() {
        let mut h = ClipHistory::new();
        assert!(h.push("linea1\nlinea2\tcol"));
        assert!(h.push("otra cosa"));

        let mut arena = CycleArena::new();
        arena.scope(|bump| {
            let hits = h.filtered_indices("LINEA2", bump);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].text.as_ref(), "linea1\nlinea2\tcol");
        });

        let enc = encode_escaped("a\nb\tc\\d");
        assert_eq!(decode_escaped(&enc), "a\nb\tc\\d");
    }

    #[test]
    fn long_unicode_offers_keep_their_tail_in_history() {
        let prefix = "á🦀\n".repeat(40_000);
        let first = format!("{prefix}final uno");
        let second = format!("{prefix}final dos");
        let mut history = ClipHistory::new();
        for original in [&first, &second] {
            let received = read_offer(original.as_bytes()).unwrap();
            assert_eq!(&received, original);
            assert!(history.push(&decode_escaped(&encode_escaped(&received))));
        }
        assert_eq!(history.len(), 2);
        assert_eq!(history.latest().map(AsRef::as_ref), Some(second.as_str()));

        let oversized = "a".repeat(MAX_TEXT_BYTES + 1);
        assert!(read_offer(oversized.as_bytes()).is_err());
        assert!(!history.push(&oversized));
    }

    #[test]
    fn history_budget_allows_8k_images_with_enough_available_memory() {
        assert_eq!(history_budget("MemAvailable: 1048576 kB"), MAX_PNG_BYTES);
        assert_eq!(history_budget("MemAvailable: 10 kB"), MAX_TEXT_BYTES);
        assert_eq!(
            history_budget("MemAvailable: 999999999 kB"),
            MAX_HISTORY_BYTES
        );
        assert_eq!(history_budget("MemTotal: 1048576 kB"), MAX_TEXT_BYTES);
    }

    #[test]
    fn png_entries_can_exceed_the_text_limit() {
        let mut bytes = vec![0; MAX_TEXT_BYTES + 1];
        bytes[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
        let png = ClipPayload::from_bytes(bytes).unwrap();
        let mut history = ClipHistory::new();
        assert!(history.push_payload(png, false, MAX_PNG_BYTES).is_some());
        assert_eq!(history.payload_bytes(), MAX_TEXT_BYTES + 1);
        const { assert!(MAX_PNG_BYTES > 7680 * 4320 * 4) };
    }

    #[test]
    fn memory_pressure_removes_oldest_whole_entries_by_bytes() {
        let mut history = ClipHistory::new();
        assert!(history.push_with_pin("🦀", true));
        assert!(history.push("aa"));
        assert!(history.push("ññ"));
        assert_eq!(history.payload_bytes(), 10);
        assert!(!history.trim_to_budget(10));
        assert!(history.trim_to_budget(6));
        assert_eq!(history.payload_bytes(), 6);
        assert_eq!(history.len(), 2);
        assert!(history.trim_to_budget(5));
        assert_eq!(history.len(), 1);
        assert_eq!(history.latest().map(AsRef::as_ref), Some("ññ"));
    }

    #[test]
    fn transient_clear_during_cut_or_copy_does_not_restore_old_clipboard() {
        let mut tracker = SelectionTracker::default();
        let g1 = tracker.on_external_offer_started();
        tracker.on_offer_read(g1, Some(ClipPayload::Text(Arc::from("OLD"))));

        let t0 = Instant::now();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker.take_due_restore(t0, false).is_none());

        let _g2 = tracker.on_external_offer_started();
        assert!(tracker
            .take_due_restore(t0 + Duration::from_millis(500), false)
            .is_none());
    }

    #[test]
    fn window_exit_restores_latest_read_payload_after_debounce() {
        let mut tracker = SelectionTracker::default();
        let g1 = tracker.on_external_offer_started();
        tracker.on_offer_read(g1, Some(ClipPayload::Text(Arc::from("NEW"))));

        let t0 = Instant::now();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker
            .take_due_restore(t0 + RESTORE_DEBOUNCE - Duration::from_millis(1), false)
            .is_none());
        assert_eq!(
            tracker.take_due_restore(t0 + RESTORE_DEBOUNCE, false),
            Some(ClipPayload::Text(Arc::from("NEW")))
        );
    }

    #[test]
    fn fast_exit_waits_for_inflight_read_and_restores_new_payload() {
        let mut tracker = SelectionTracker::default();
        let g1 = tracker.on_external_offer_started();

        let t0 = Instant::now();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker
            .take_due_restore(t0 + RESTORE_DEBOUNCE, false)
            .is_none());

        tracker.on_offer_read(g1, Some(ClipPayload::Text(Arc::from("NEW"))));
        assert_eq!(
            tracker.take_due_restore(t0 + RESTORE_DEBOUNCE, false),
            Some(ClipPayload::Text(Arc::from("NEW")))
        );
    }

    #[test]
    fn explicit_clear_untracked_and_failed_read_never_restore_stale_entry() {
        let t0 = Instant::now();
        let after = t0 + RESTORE_DEBOUNCE + Duration::from_millis(50);

        let mut tracker = SelectionTracker::default();
        let g1 = tracker.on_external_offer_started();
        tracker.on_offer_read(g1, Some(ClipPayload::Text(Arc::from("STALE"))));
        tracker.on_explicit_clear();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker.take_due_restore(after, false).is_none());

        tracker.on_untracked_offer();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker.take_due_restore(after, false).is_none());

        let g2 = tracker.on_external_offer_started();
        tracker.on_offer_read(g2, None);
        tracker.on_selection_cleared(t0, false);
        assert!(tracker.take_due_restore(after, false).is_none());

        tracker.on_self_offer();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker.take_due_restore(after, false).is_none());
    }

    #[test]
    fn inflight_read_deadline_expires_without_restoring() {
        let mut tracker = SelectionTracker::default();
        let _g1 = tracker.on_external_offer_started();

        let t0 = Instant::now();
        tracker.on_selection_cleared(t0, false);
        assert!(tracker
            .take_due_restore(t0 + PENDING_READ_GRACE, false)
            .is_none());
        assert!(tracker.pending_restore.is_none());
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }
}
