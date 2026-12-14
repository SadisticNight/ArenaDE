#![forbid(unsafe_code)]

use core_arena::{FixedSlotArena, InlineStr, SlotId};
use core_ui::WakeHandle;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};

use super::Point;
pub(super) const URI_LIMIT: usize = 2048;
const LIMIT: usize = 64;
const COLS: usize = 240;
const CELLS: usize = COLS * 100;
pub(super) type Uri = InlineStr<URI_LIMIT>;

struct Destination {
    key: u32,
    uri: Uri,
}

pub(super) struct Registry {
    entries: Box<FixedSlotArena<Destination, LIMIT>>,
    handles: [Option<SlotId>; LIMIT],
    next: u32,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            entries: Box::default(),
            handles: [None; LIMIT],
            next: 0,
        }
    }
}

impl Registry {
    pub fn insert(&mut self, uri: &str) -> u32 {
        if !valid_uri(uri) {
            return 0;
        }
        if let Some((_, entry)) = self.entries.iter().find(|(_, e)| e.uri.as_str() == uri) {
            return entry.key;
        }
        let Some(key) = self.next.checked_add(1) else {
            return 0;
        };
        self.next = key;
        let index = (key as usize - 1) % LIMIT;
        if let Some(old) = self.handles[index].take() {
            self.entries.remove(old);
        }
        self.handles[index] = self.entries.insert(Destination {
            key,
            uri: Uri::from_str_truncate(uri),
        });
        key
    }

    pub fn get(&self, key: u32) -> Option<&str> {
        let index = (key.checked_sub(1)? as usize) % LIMIT;
        let entry = self.entries.get(self.handles[index]?)?;
        (entry.key == key).then(|| entry.uri.as_str())
    }
}

pub(super) fn valid_uri(uri: &str) -> bool {
    if uri.len() > URI_LIMIT || uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    for scheme in ["https://", "http://"] {
        if prefix(uri, scheme) {
            let rest = &uri[scheme.len()..];
            return !rest.is_empty() && !rest.starts_with(['/', '?', '#']) && !rest.contains('\\');
        }
    }
    (prefix(uri, "mailto:") && uri[7..].contains('@'))
        || (uri.starts_with("file:///") && uri.len() > 8)
        || (uri.starts_with("file://localhost/") && uri.len() > 17)
}

fn prefix(value: &str, scheme: &str) -> bool {
    value
        .get(..scheme.len())
        .is_some_and(|part| part.eq_ignore_ascii_case(scheme))
}

struct AutoLink {
    uri: Uri,
}

pub(super) struct Detected {
    entries: Box<FixedSlotArena<AutoLink, LIMIT>>,
    handles: [Option<SlotId>; LIMIT],
    cells: Box<[u16; CELLS]>,
}

impl Default for Detected {
    fn default() -> Self {
        Self {
            entries: Box::default(),
            handles: [None; LIMIT],
            cells: Box::new([0; CELLS]),
        }
    }
}

impl Detected {
    pub fn get(&self, point: Point) -> Option<&str> {
        let index = usize::from(
            *self
                .cells
                .get(usize::from(point.0) * COLS + usize::from(point.1))?,
        );
        let handle = *self.handles.get(index.checked_sub(1)?)?;
        self.entries.get(handle?).map(|entry| entry.uri.as_str())
    }

    pub fn rebuild(&mut self, screen: &vt100::Screen) {
        self.entries.clear();
        self.handles.fill(None);
        self.cells.fill(0);
        let (rows, cols) = screen.size();
        let mut token = Uri::new();
        let mut points = [(0, 0); URI_LIMIT];
        let mut overflow = false;
        for row in 0..rows.get() {
            for col in 0..cols.get() {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                if cell.hyperlink_id() != 0 || !cell.has_contents() {
                    self.finish_token(&token, &points, overflow, cols.get());
                    token.clear();
                    overflow = false;
                    continue;
                }
                for c in cell.contents().chars() {
                    if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'') {
                        self.finish_token(&token, &points, overflow, cols.get());
                        token.clear();
                        overflow = false;
                    } else if !overflow {
                        let start = token.len();
                        if token.push_char(c) {
                            points[start..token.len()].fill((row, col));
                        } else {
                            overflow = true;
                        }
                    }
                }
            }
            if !screen.row_wrapped(row) {
                self.finish_token(&token, &points, overflow, cols.get());
                token.clear();
                overflow = false;
            }
        }
        self.finish_token(&token, &points, overflow, cols.get());
    }

    fn finish_token(
        &mut self,
        token: &Uri,
        points: &[Point; URI_LIMIT],
        overflow: bool,
        cols: u16,
    ) {
        if overflow || self.entries.len() == LIMIT {
            return;
        }
        let text = token.as_str();
        let start = text.char_indices().find_map(|(i, _)| {
            let candidate = &text[i..];
            let boundary =
                i == 0 || matches!(text.as_bytes()[i - 1], b'(' | b'[' | b'{' | b'=' | b':');
            (boundary
                && [
                    "https://",
                    "http://",
                    "mailto:",
                    "file:///",
                    "file://localhost/",
                ]
                .iter()
                .any(|s| prefix(candidate, s)))
            .then_some(i)
        });
        let Some(start) = start else {
            return;
        };
        let mut end = text.len();
        while end > start {
            let last = text.as_bytes()[end - 1];
            let unbalanced = match last {
                b')' => count(&text[start..end], b')') > count(&text[start..end], b'('),
                b']' => count(&text[start..end], b']') > count(&text[start..end], b'['),
                b'}' => count(&text[start..end], b'}') > count(&text[start..end], b'{'),
                _ => false,
            };
            if unbalanced || matches!(last, b'.' | b',' | b';' | b'!' | b'?') {
                end -= 1;
            } else {
                break;
            }
        }
        let uri = &text[start..end];
        if !valid_uri(uri) {
            return;
        }
        let index = self.entries.len();
        self.handles[index] = self.entries.insert(AutoLink {
            uri: Uri::from_str_truncate(uri),
        });
        let (begin, finish) = (points[start], points[end - 1]);
        for row in begin.0..=finish.0 {
            let first = if row == begin.0 { begin.1 } else { 0 };
            let last = if row == finish.0 { finish.1 } else { cols - 1 };
            for col in first..=last {
                self.cells[usize::from(row) * COLS + usize::from(col)] = index as u16 + 1;
            }
        }
    }
}

fn count(s: &str, b: u8) -> usize {
    s.bytes().filter(|c| *c == b).count()
}

pub(super) struct Launcher {
    pub sender: SyncSender<Uri>,
    pub errors: Receiver<InlineStr<128>>,
}

impl Launcher {
    pub fn new(waker: WakeHandle) -> Self {
        let (sender, requests) = mpsc::sync_channel::<Uri>(4);
        let (error_tx, errors) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            while let Ok(uri) = requests.recv() {
                let result = Command::new("xdg-open")
                    .arg(uri.as_str())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .and_then(|mut child| child.wait());
                let error = match result {
                    Ok(status) if status.success() => None,
                    Ok(_) => Some("xdg-open no pudo abrir el enlace".to_string()),
                    Err(e) => Some(format!("No se pudo abrir el enlace: {e}")),
                };
                if let Some(error) = error {
                    let _ = error_tx.try_send(InlineStr::from_str_truncate(&error));
                }
                waker.wake();
            }
        });
        Self { sender, errors }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn destinations_are_bounded_and_stale_ids_never_open_new_urls() {
        let mut links = Registry::default();
        let old = links.insert("https://example.com/old");
        for n in 0..LIMIT {
            links.insert(&format!("https://example.com/{n}"));
        }
        assert!(links.get(old).is_none());
        for uri in [
            "javascript:alert(1)",
            "https://",
            "https:///bad",
            "file://remote/tmp/a",
            "https://a/\nnext",
            "--help",
        ] {
            assert_eq!(links.insert(uri), 0, "{uri}");
        }
    }
    #[test]
    fn detects_wrapped_urls_and_trims_sentence_punctuation_without_losing_parentheses() {
        let mut parser = vt100::Parser::new(super::super::nz(5), super::super::nz(20), 10);
        parser.process(b"URL=(https://example.com/a_(b)).\r\nhttps://other.test/");
        let mut links = Detected::default();
        links.rebuild(parser.screen());
        assert_eq!(links.get((0, 5)), Some("https://example.com/a_(b)"));
        assert_eq!(links.get((1, 0)), Some("https://example.com/a_(b)"));
        assert_eq!(links.get((2, 0)), Some("https://other.test/"));
        parser.process(b"\x1b[2J");
        links.rebuild(parser.screen());
        assert!(links.get((0, 5)).is_none());
    }
}
