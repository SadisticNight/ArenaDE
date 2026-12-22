#![forbid(unsafe_code)]
#![recursion_limit = "512"]

//! Multi-tab, split-pane Wayland terminal with QTerminal-style chrome and Kitty defaults.
//! PTY I/O and VT parsing stay outside painting.

mod appearance;
mod chrome;
mod i18n;
mod input_method;
mod json;
mod layout_tree;
mod links;
mod palette;
mod search;
mod selection;
mod settings;
mod settings_ui;
mod shell_integration;
mod shortcuts;
mod theme_wt;
mod verified;

use appearance::Appearance;
use chrome::{
    color_picker_rect, compute_search_box_layout, compute_titlebar_layout, draw_color_picker,
    draw_flyout_menu, draw_scrollbar_with_marks, draw_search_box, draw_titlebar, flyout_rect,
    hit_test_color_picker, hit_test_flyout, hit_test_search_box, hit_test_titlebar, ColorPickerHit,
    FlyoutItem, MenuAction, ProgressState, SearchHit, TitlebarHit, TitlebarLayout, SCROLLBAR_W,
    TAB_BAR_H,
};
use input_method::{ComposeOutcome, InputMethodState};
use layout_tree::{Divider, LayoutNode, MoveDir, SplitAxis, MAX_PANES_PER_TAB};
use links::{Detected, Launcher, Registry, Uri};
use palette::{draw_command_palette, CommandPaletteState};
use search::{MatchKind, PromptMark, SearchState};
use selection::{AbsPoint, Selection};
use settings::{AppTheme, CursorShape, Profile, ProfileIcon, WtSettings};
use settings_ui::{draw_about_dialog, draw_settings_tab, SettingsAction, SettingsUiState};
use theme_wt::{
    apply_rounded_window_corners, draw_powerline_glyph, hit_test_resize_edge, WtIcon, WtPalette,
};

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr, SlotId};
use core_ui::wayland::smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use core_ui::wayland::smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use core_ui::{
    applet_command, run_xdg_app_csd, ColorRgba, CursorIcon, ImeEvent, InputState, Language,
    SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect, WakeHandle, WindowCommand, XdgAppHandler,
    XdgWindowConfig,
};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

const WIDTH: u32 = 1040;
const HEIGHT: u32 = 620;
const PANE_PAD_X: f32 = 8.0;
const PANE_PAD_Y: f32 = 6.0;
#[cfg(test)]
const LEFT: f32 = 8.0;
#[cfg(test)]
const TOP: f32 = 36.0;
#[cfg(test)]
const FOOTER: f32 = 24.0;
#[cfg(test)]
const HISTORY: usize = 2000;
const MAX_TABS: usize = 16;
const CHUNK: usize = 4096;
const CLIP_LIMIT: u64 = 8 * 1024 * 1024;
const DOUBLE_CLICK_MS: u32 = 400;
type Point = (u16, u16);

fn is_ligature_symbol(text: &str) -> bool {
    matches!(
        text.as_bytes(),
        [b'='
            | b'!'
            | b'<'
            | b'>'
            | b'-'
            | b'+'
            | b':'
            | b'&'
            | b'|'
            | b'.'
            | b'/'
            | b'*'
            | b'~'
            | b'^'
            | b'#'
            | b'%']
    )
}

fn is_overflow_icon(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    let cp = u32::from(ch);
    // Nerd Fonts / Private Use Area icons (excluding 1-cell Powerline dividers E0B0..=E0D7)
    // and IEC power symbols whose outlines commonly extend into a following blank cell.
    ((0xE000..=0xF8FF).contains(&cp) && !(0xE0B0..=0xE0D7).contains(&cp))
        || (0xF_0000..=0xF_FFFD).contains(&cp)
        || (0x10_0000..=0x10_FFFD).contains(&cp)
        || (0x23FB..=0x23FE).contains(&cp)
        || cp == 0x2B58
}

fn nz(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value.max(1)).expect("positive terminal dimension")
}

#[cfg(test)]
fn pty_size(rows: u16, cols: u16) -> PtySize {
    Appearance::default().pty_size(rows, cols)
}

struct Callbacks {
    title: InlineStr<128>,
    reply: InlineStr<128>,
    links: Registry,
    cwd: Option<PathBuf>,
    progress: ProgressState,
    prompt_marks: Vec<PromptMark>,
    osc52_copy: Option<String>,
}

impl Default for Callbacks {
    fn default() -> Self {
        Self {
            title: InlineStr::new(),
            reply: InlineStr::new(),
            links: Registry::default(),
            cwd: None,
            progress: ProgressState::Hidden,
            prompt_marks: Vec::new(),
            osc52_copy: None,
        }
    }
}

fn url_decode_path(raw: &str) -> PathBuf {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    PathBuf::from(String::from_utf8_lossy(&out).into_owned())
}

fn decode_base64_bounded(input: &[u8], max_out: usize) -> Option<String> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in input {
        if b == b'=' || b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            if out.len() > max_out {
                return None;
            }
        }
    }
    String::from_utf8(out).ok()
}

impl vt100::Callbacks for Callbacks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title.clear();
        if let Ok(title) = std::str::from_utf8(title) {
            for c in title.chars().filter(|c| !c.is_control()) {
                if !self.title.push_char(c) {
                    break;
                }
            }
        }
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        if let Some(text) = decode_base64_bounded(data, 1024 * 1024) {
            self.osc52_copy = Some(text);
        }
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        let Some(&first) = params.first() else {
            return;
        };
        // OSC 133: shell integration (A = prompt start, D = command end with exit code)
        if first == b"133" && params.len() >= 2 {
            let sub = params[1];
            let abs_row = screen.scrollback_len() + usize::from(screen.cursor_position().0);
            if sub.starts_with(b"A") {
                screen.mark_prompt_start();
                if self.prompt_marks.len() >= 512 {
                    self.prompt_marks.remove(0);
                }
                self.prompt_marks.push(PromptMark {
                    abs_row,
                    exit_code: None,
                });
            } else if sub.starts_with(b"D") {
                let code = params
                    .get(2)
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|s| s.parse::<i32>().ok());
                if let Some(last) = self.prompt_marks.last_mut() {
                    if last.exit_code.is_none() {
                        last.exit_code = code;
                    }
                }
            }
            return;
        }
        // OSC 7;file://host/path -> live working directory
        if first == b"7" && params.len() >= 2 {
            if let Ok(uri) = std::str::from_utf8(params[1]) {
                if let Some(rest) = uri.strip_prefix("file://") {
                    if let Some(slash) = rest.find('/') {
                        let decoded = url_decode_path(&rest[slash..]);
                        if decoded.is_dir() {
                            self.cwd = Some(decoded);
                        }
                    }
                }
            }
            return;
        }
        // OSC 9;4;<state>;<progress> (WT progress bar) & OSC 9;9;"path" (WT CWD)
        if first == b"9" && params.len() >= 2 {
            if params[1] == b"4" {
                let state = params
                    .get(2)
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|s| s.parse::<u8>().ok())
                    .unwrap_or(0);
                let pct = params
                    .get(3)
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|s| s.parse::<u8>().ok())
                    .unwrap_or(0);
                self.progress = match state {
                    1 => ProgressState::Normal(pct),
                    2 => ProgressState::Error(pct),
                    3 => ProgressState::Indeterminate,
                    4 => ProgressState::Paused(pct),
                    _ => ProgressState::Hidden,
                };
            } else if params[1] == b"9" && params.len() >= 3 {
                if let Ok(raw) = std::str::from_utf8(params[2]) {
                    let trimmed = raw.trim_matches('"');
                    let p = PathBuf::from(trimmed);
                    if p.is_dir() {
                        self.cwd = Some(p);
                    }
                }
            }
            return;
        }
        if params.len() < 3 || first != b"8" {
            return;
        }
        let length = params[2..].iter().map(|p| p.len()).sum::<usize>() + params.len() - 3;
        let mut uri = Uri::new();
        if length <= links::URI_LIMIT {
            for (i, part) in params[2..].iter().enumerate() {
                let Ok(part) = std::str::from_utf8(part) else {
                    screen.set_hyperlink_id(0);
                    return;
                };
                if i > 0 {
                    uri.push_char(';');
                }
                uri.push_str_truncate(part);
            }
        }
        screen.set_hyperlink_id(self.links.insert(uri.as_str()));
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        intermediate: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        use std::fmt::Write;
        let param = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (intermediate, command, param) {
            (None, 'n', 5) => self.reply.push_str_truncate("\x1b[0n"),
            (None, 'n', 6) => {
                let (r, c) = screen.cursor_position();
                let _ = write!(self.reply, "\x1b[{};{}R", r + 1, c + 1);
            }
            (None, 'c', 0) => self.reply.push_str_truncate("\x1b[?1;2c"),
            (Some(b'>'), 'c', 0) => self.reply.push_str_truncate("\x1b[>0;1;0c"),
            _ => {}
        }
    }
}

struct Output {
    bytes: [u8; CHUNK],
    len: usize,
}

enum Input {
    Bytes(InlineStr<128>),
    ImeCommit(InlineStr<256>),
    LegacyMouse([u8; 6]),
    Copy(String),
    Paste { bracketed: bool, lang: Language },
}

// FIFO order lives inline; command storage uses ArenaDE's fixed slot arena.
struct InputQueue {
    slots: FixedSlotArena<Input, 64>,
    order: [Option<SlotId>; 64],
    head: usize,
    len: usize,
}

impl InputQueue {
    fn new() -> Self {
        Self {
            slots: FixedSlotArena::new(),
            order: [None; 64],
            head: 0,
            len: 0,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn back_mut(&mut self) -> Option<&mut Input> {
        if self.len == 0 {
            return None;
        }
        let id = self.order[(self.head + self.len - 1) % 64]?;
        self.slots.get_mut(id)
    }

    fn push_back(&mut self, input: Input) {
        assert!(self.len < 64, "input queue capacity checked by caller");
        let id = self.slots.insert(input).expect("free input slot");
        self.order[(self.head + self.len) % 64] = Some(id);
        self.len += 1;
    }

    fn push_front(&mut self, input: Input) {
        assert!(self.len < 64, "input command was just removed");
        let id = self.slots.insert(input).expect("free input slot");
        self.head = (self.head + 63) % 64;
        self.order[self.head] = Some(id);
        self.len += 1;
    }

    fn pop_front(&mut self) -> Option<Input> {
        if self.len == 0 {
            return None;
        }
        let id = self.order[self.head].take().expect("occupied input slot");
        self.head = (self.head + 1) % 64;
        self.len -= 1;
        self.slots.remove(id)
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = &Input> {
        (0..self.len).filter_map(|offset| {
            self.order[(self.head + offset) % 64].and_then(|id| self.slots.get(id))
        })
    }
}

struct Session {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    output: Receiver<Output>,
    sender: Option<SyncSender<Output>>,
    reader: Option<Box<dyn Read + Send>>,
    input: SyncSender<Input>,
    errors: Receiver<InlineStr<128>>,
    error_waker: Arc<Mutex<Option<WakeHandle>>>,
}

impl Session {
    fn spawn(command: CommandBuilder, size: PtySize) -> Result<Self, String> {
        let pair = native_pty_system()
            .openpty(size)
            .map_err(|e| e.to_string())?;
        // Acquire handles before spawning so a handle error cannot orphan a child.
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| e.to_string())?;
        drop(pair.slave);
        let (input, commands) = mpsc::sync_channel::<Input>(64);
        let (error_tx, errors) = mpsc::sync_channel(4);
        let error_waker: Arc<Mutex<Option<WakeHandle>>> = Arc::new(Mutex::new(None));
        let worker_waker = error_waker.clone();
        thread::spawn(move || {
            while let Ok(command) = commands.recv() {
                let result = match command {
                    Input::Bytes(bytes) => writer.write_all(bytes.as_str().as_bytes()),
                    Input::ImeCommit(text) => writer.write_all(text.as_str().as_bytes()),
                    Input::LegacyMouse(bytes) => writer.write_all(&bytes),
                    Input::Copy(value) => copy_clipboard(&value),
                    Input::Paste { bracketed, lang } => {
                        paste_clipboard(&mut writer, bracketed, lang)
                    }
                };
                if let Err(error) = result {
                    let _ = error_tx.try_send(InlineStr::from_str_truncate(&error.to_string()));
                }
                // Wake the UI when space becomes available in the bounded input queue.
                if let Ok(guard) = worker_waker.lock() {
                    if let Some(waker) = guard.as_ref() {
                        waker.wake();
                    }
                }
            }
        });
        let (sender, output) = mpsc::sync_channel(16);
        Ok(Self {
            master: pair.master,
            child,
            output,
            sender: Some(sender),
            reader: Some(reader),
            input,
            errors,
            error_waker,
        })
    }

    fn start_reader(&mut self, waker: WakeHandle) {
        if let Ok(mut slot) = self.error_waker.lock() {
            *slot = Some(waker.clone());
        }
        let (Some(mut reader), Some(sender)) = (self.reader.take(), self.sender.take()) else {
            return;
        };
        thread::spawn(move || {
            loop {
                let mut output = Output {
                    bytes: [0; CHUNK],
                    len: 0,
                };
                match reader.read(&mut output.bytes) {
                    Ok(0) => break,
                    Ok(len) => output.len = len,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    // Linux PTYs return EIO when the last slave closes.
                    Err(_) => break,
                }
                if sender.send(output).is_err() {
                    return;
                }
                waker.wake();
            }
            drop(sender);
            waker.wake();
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Hang up the controlling shell, then reap it. The PTY closes with the session.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn build_shell_command(
    base_command: Option<&[String]>,
    profile_cmd: Option<&str>,
    cwd: Option<&Path>,
    shell_integration: bool,
) -> CommandBuilder {
    let mut cmd = if let Some(args) = base_command.filter(|a| !a.is_empty()) {
        let mut c = CommandBuilder::new(&args[0]);
        c.args(&args[1..]);
        c.env("TERM", "xterm-256color");
        c.env("COLORTERM", "truecolor");
        c
    } else {
        let prog = profile_cmd
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "/bin/sh".into());
        let mut parts = prog.split_whitespace();
        let exe = parts.next().unwrap_or("/bin/sh");
        let mut c = CommandBuilder::new(exe);
        for arg in parts {
            c.arg(arg);
        }
        shell_integration::apply_shell_integration(&mut c, exe, shell_integration);
        c
    };
    if let Some(dir) = cwd {
        cmd.cwd(dir);
    }
    cmd
}

/// Opens a native save dialog (kdialog or zenity) and writes `text` as .txt or .md.
fn export_with_dialog(text: &str, default_path: &Path) -> String {
    let def = default_path.to_string_lossy().into_owned();
    let try_dialog = |cmd: &str, args: &[&str]| -> Option<Option<String>> {
        let out = Command::new(cmd)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Some(if out.status.success() && !path.is_empty() {
            Some(path)
        } else {
            None
        })
    };
    let chosen = try_dialog(
        "kdialog",
        &[
            "--getsavefilename",
            &def,
            "*.txt *.md|Texto / Markdown (*.txt *.md)",
        ],
    )
    .or_else(|| {
        try_dialog(
            "zenity",
            &[
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                "--filename",
                &def,
            ],
        )
    });
    let path = match chosen {
        Some(Some(p)) => PathBuf::from(p),
        Some(None) => return String::new(),
        None => default_path.to_path_buf(),
    };
    let is_md = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"));
    let body = if is_md {
        format!("```text\n{text}```\n")
    } else {
        text.to_owned()
    };
    match std::fs::write(&path, body) {
        Ok(()) => format!("Exportado: {}", path.display()),
        Err(e) => format!("Error al exportar: {e}"),
    }
}

fn copy_clipboard(value: &str) -> std::io::Result<()> {
    let mut child = Command::new("wl-copy").stdin(Stdio::piped()).spawn()?;
    let result = child
        .stdin
        .take()
        .expect("piped clipboard stdin")
        .write_all(value.as_bytes());
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(std::io::Error::other("wl-copy failed"));
    }
    Ok(())
}

fn paste_clipboard(writer: &mut dyn Write, bracketed: bool, lang: Language) -> std::io::Result<()> {
    let mut child = Command::new("wl-paste")
        .args(["--no-newline", "--type", "text"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .expect("piped clipboard stdout")
        .take(CLIP_LIMIT + 1)
        .read_to_end(&mut bytes);
    // Stop an oversized producer instead of waiting for its blocked stdout pipe.
    if bytes.len() > CLIP_LIMIT as usize {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if bytes.len() > CLIP_LIMIT as usize {
        return Err(std::io::Error::other(i18n::strings(lang).paste_limit_error));
    }
    if !status.success() {
        return Err(std::io::Error::other("wl-paste failed"));
    }
    let text = std::str::from_utf8(&bytes).map_err(std::io::Error::other)?;
    let mut writer = std::io::BufWriter::new(writer);
    if bracketed {
        writer.write_all(b"\x1b[200~")?;
    }
    // Do not let clipboard escape characters end bracketed paste or inject terminal keys.
    for c in text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
    {
        let mut encoded = [0; 4];
        writer.write_all(c.encode_utf8(&mut encoded).as_bytes())?;
    }
    if bracketed {
        writer.write_all(b"\x1b[201~")?;
    }
    writer.flush()
}

fn encode_key(event: &KeyEvent, input: &InputState, application_cursor: bool) -> InlineStr<128> {
    use std::fmt::Write;
    let mut out = InlineStr::new();
    let modifier =
        1 + u8::from(input.mod_shift) + 2 * u8::from(input.mod_alt) + 4 * u8::from(input.mod_ctrl);
    let final_char = match event.keysym {
        Keysym::Up => Some('A'),
        Keysym::Down => Some('B'),
        Keysym::Right => Some('C'),
        Keysym::Left => Some('D'),
        Keysym::Home => Some('H'),
        Keysym::End => Some('F'),
        _ => None,
    };
    if let Some(c) = final_char {
        if modifier > 1 {
            let _ = write!(out, "\x1b[1;{modifier}{c}");
        } else {
            let _ = write!(out, "\x1b{}{c}", if application_cursor { 'O' } else { '[' });
        }
        return out;
    }
    let tilde = match event.keysym {
        Keysym::Insert => Some(2),
        Keysym::Delete => Some(3),
        Keysym::Prior => Some(5),
        Keysym::Next => Some(6),
        Keysym::F5 => Some(15),
        Keysym::F6 => Some(17),
        Keysym::F7 => Some(18),
        Keysym::F8 => Some(19),
        Keysym::F9 => Some(20),
        Keysym::F10 => Some(21),
        Keysym::F11 => Some(23),
        Keysym::F12 => Some(24),
        _ => None,
    };
    if let Some(n) = tilde {
        if modifier > 1 {
            let _ = write!(out, "\x1b[{n};{modifier}~");
        } else {
            let _ = write!(out, "\x1b[{n}~");
        }
        return out;
    }
    if input.mod_alt {
        out.push_char('\x1b');
    }
    match event.keysym {
        Keysym::Return | Keysym::KP_Enter => {
            out.push_char('\r');
        }
        Keysym::BackSpace => {
            out.push_char(if input.mod_ctrl { '\x08' } else { '\x7f' });
        }
        Keysym::Escape => {
            out.push_char('\x1b');
        }
        Keysym::Tab | Keysym::ISO_Left_Tab => {
            out.push_str_truncate(if input.mod_shift { "\x1b[Z" } else { "\t" })
        }
        Keysym::F1 | Keysym::F2 | Keysym::F3 | Keysym::F4 => {
            let c = match event.keysym {
                Keysym::F1 => 'P',
                Keysym::F2 => 'Q',
                Keysym::F3 => 'R',
                _ => 'S',
            };
            if modifier > 1 {
                out.clear();
                let _ = write!(out, "\x1b[1;{modifier}{c}");
            } else {
                let _ = write!(out, "\x1bO{c}");
            }
        }
        _ if input.mod_ctrl => {
            if let Some(c) = event.keysym.key_char() {
                let c = c.to_ascii_uppercase();
                let byte = match c {
                    '@'..='_' => Some(c as u8 & 0x1f),
                    ' ' | '2' => Some(0),
                    '?' | '8' => Some(127),
                    _ => None,
                };
                if let Some(b) = byte {
                    out.push_char(b as char);
                }
            }
        }
        _ => {
            if let Some(value) = &event.utf8 {
                out.push_str_truncate(value);
            }
        }
    }
    out
}

#[derive(Default)]
struct MouseState {
    reported: u8,
    selecting: bool,
    last_cell: Option<Point>,
    last_pixel: Option<(u32, u32)>,
    last_motion: Option<((u32, u32), u8)>,
    wheel: [f64; 2],
    last_click_time: Option<u32>,
    last_click_point: Option<AbsPoint>,
    click_count: u8,
    autoscroll: Option<(isize, Duration, Instant)>,
    last_drag_col: u16,
}

// Xterm legacy reports contain arbitrary bytes, not UTF-8 text.
fn encode_mouse(
    encoding: vt100::MouseProtocolEncoding,
    point: Point,
    pixel: (u32, u32),
    button: u8,
    release: bool,
) -> Option<Input> {
    use std::fmt::Write;
    let (row, col) = (point.0 + 1, point.1 + 1);
    if encoding == vt100::MouseProtocolEncoding::Default {
        if row > 223 || col > 223 {
            return None;
        }
        let code = if release { (button & !3) | 3 } else { button };
        return Some(Input::LegacyMouse([
            27,
            b'[',
            b'M',
            code + 32,
            col as u8 + 32,
            row as u8 + 32,
        ]));
    }
    let mut bytes = InlineStr::new();
    match encoding {
        vt100::MouseProtocolEncoding::Sgr => {
            let _ = write!(
                bytes,
                "\x1b[<{button};{col};{row}{}",
                if release { 'm' } else { 'M' }
            );
        }
        vt100::MouseProtocolEncoding::SgrPixels => {
            let _ = write!(
                bytes,
                "\x1b[<{button};{};{}{}",
                pixel.0,
                pixel.1,
                if release { 'm' } else { 'M' }
            );
        }
        vt100::MouseProtocolEncoding::Utf8 => {
            let code = if release { (button & !3) | 3 } else { button };
            bytes.push_str_truncate("\x1b[M");
            for value in [
                u32::from(code) + 32,
                u32::from(col) + 32,
                u32::from(row) + 32,
            ] {
                bytes.push_char(char::from_u32(value)?);
            }
        }
        vt100::MouseProtocolEncoding::Default => unreachable!(),
    }
    Some(Input::Bytes(bytes))
}

struct Pane {
    id: u32,
    profile_guid: InlineStr<48>,
    rect: UiRect,
    parser: vt100::Parser<Callbacks>,
    session: Option<Session>,
    rows: u16,
    cols: u16,
    cell_geometry: (u16, u16),
    closed: bool,
    selection: Option<Selection>,
    mouse: MouseState,
    pending_input: InputQueue,
    detected: Detected,
    hover: Option<Point>,
    link_click: Option<(Point, Uri)>,
    search: SearchState,
}

impl Pane {
    fn new(id: u32, session: Option<Session>, rect: UiRect, appearance: &Appearance) -> Self {
        let (rows, cols) = appearance.dimensions_in(rect, PANE_PAD_X, PANE_PAD_Y);
        let cell_geometry = (
            appearance.cell_width() as u16,
            appearance.cell_height() as u16,
        );
        Self {
            id,
            profile_guid: InlineStr::new(),
            rect,
            parser: vt100::Parser::new_with_callbacks(
                nz(rows),
                nz(cols),
                appearance.scrollback_lines,
                Callbacks::default(),
            ),
            session,
            rows,
            cols,
            cell_geometry,
            closed: false,
            selection: None,
            mouse: MouseState::default(),
            pending_input: InputQueue::new(),
            detected: Detected::default(),
            hover: None,
            link_click: None,
            search: SearchState::default(),
        }
    }

    fn title(&self) -> &str {
        if self.parser.callbacks().title.is_empty() {
            "Zsh"
        } else {
            self.parser.callbacks().title.as_str()
        }
    }

    fn cwd(&self) -> Option<PathBuf> {
        if let Some(ref osc_cwd) = self.parser.callbacks().cwd {
            if osc_cwd.is_dir() {
                return Some(osc_cwd.clone());
            }
        }
        let pid = self.session.as_ref()?.child.process_id()?;
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    fn top_abs_row(&self) -> usize {
        let screen = self.parser.screen();
        screen.scrollback_len().saturating_sub(screen.scrollback())
    }

    fn viewport_to_abs(&self, point: Point) -> AbsPoint {
        AbsPoint {
            row: self.top_abs_row() + usize::from(point.0),
            col: point.1,
        }
    }

    fn scroll_to_abs_row(&mut self, abs_row: usize) {
        let screen = self.parser.screen();
        let sb_len = screen.scrollback_len();
        let rows = usize::from(self.rows);
        let top_abs = self.top_abs_row();
        if abs_row < top_abs || abs_row >= top_abs + rows {
            let target_top = abs_row.saturating_sub(rows / 3).min(sb_len);
            let new_scrollback = sb_len.saturating_sub(target_top);
            self.parser.screen_mut().set_scrollback(new_scrollback);
            self.rebuild_links();
        }
    }

    fn rebuild_search_and_jump(&mut self) {
        self.search.rebuild(self.parser.screen());
        if let Some(m) = self.search.current_match() {
            self.scroll_to_abs_row(m.start_abs_row);
        }
    }

    fn jump_prompt(&mut self, older: bool, lang: Language, notice: &mut InlineStr<128>) {
        let screen = self.parser.screen();
        let total = screen.total_rows();
        if total == 0 {
            return;
        }
        let s = i18n::strings(lang);
        let has_osc133 = (0..total).any(|r| screen.row_is_prompt_osc133(r));
        let is_prompt = |r: usize| -> bool {
            if has_osc133 {
                screen.row_is_prompt_osc133(r)
            } else {
                screen.row_is_prompt_input(r)
            }
        };
        let sb_len = screen.scrollback_len();
        let top_abs = self.top_abs_row();

        if older {
            if let Some(target) = (0..top_abs).rev().find(|&r| is_prompt(r)) {
                self.parser
                    .screen_mut()
                    .set_scrollback(sb_len.saturating_sub(target));
                self.rebuild_links();
                notice.clear();
            } else {
                *notice = InlineStr::from_str_truncate(s.no_prev_prompts);
            }
        } else if screen.scrollback() > 0 {
            if let Some(target) = ((top_abs + 1)..total).find(|&r| is_prompt(r)) {
                self.parser
                    .screen_mut()
                    .set_scrollback(sb_len.saturating_sub(target));
                self.rebuild_links();
                notice.clear();
            } else {
                self.parser.screen_mut().set_scrollback(0);
                self.rebuild_links();
                *notice = InlineStr::from_str_truncate(s.end_of_history);
            }
        }
    }

    fn rebuild_links(&mut self) {
        self.detected.rebuild(self.parser.screen());
    }

    fn link_at(&self, mut point: Point) -> Option<&str> {
        let screen = self.parser.screen();
        if screen.cell(point.0, point.1)?.is_wide_continuation() && point.1 > 0 {
            point.1 -= 1;
        }
        let cell = screen.cell(point.0, point.1)?;
        let id = cell.hyperlink_id();
        if id != 0 {
            self.parser.callbacks().links.get(id)
        } else {
            self.detected.get(point)
        }
    }

    fn send(&mut self, input: Input, lang: Language, notice: &mut InlineStr<128>) {
        if let Input::Bytes(bytes) = &input {
            if let Some(Input::Bytes(last)) = self.pending_input.back_mut() {
                if last.len() + bytes.len() <= 128 {
                    last.push_str_truncate(bytes.as_str());
                    return;
                }
            }
        }
        if self.pending_input.len() == 64 {
            self.flush_input();
        }
        if self.pending_input.len() < 64 {
            self.pending_input.push_back(input);
        } else {
            *notice = InlineStr::from_str_truncate(i18n::strings(lang).input_busy);
        }
    }

    fn flush_input(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        while let Some(command) = self.pending_input.pop_front() {
            match session.input.try_send(command) {
                Ok(()) => {}
                Err(TrySendError::Full(command)) => {
                    self.pending_input.push_front(command);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.closed = true;
                    break;
                }
            }
        }
    }

    fn resize_to(&mut self, rect: UiRect, appearance: &Appearance, notice: &mut InlineStr<128>) {
        self.rect = rect;
        let (rows, cols) = appearance.dimensions_in(rect, PANE_PAD_X, PANE_PAD_Y);
        let cell_geometry = (
            appearance.cell_width() as u16,
            appearance.cell_height() as u16,
        );
        if (rows, cols) == (self.rows, self.cols) && cell_geometry == self.cell_geometry {
            return;
        }
        if let Some(session) = &self.session {
            // Drain output already generated for the old grid size before reflowing.
            for _ in 0..16 {
                match session.output.try_recv() {
                    Ok(output) => self.parser.process(&output.bytes[..output.len]),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.closed = true;
                        break;
                    }
                }
            }
            if let Err(error) = session.master.resize(appearance.pty_size(rows, cols)) {
                *notice = InlineStr::from_str_truncate(&error.to_string());
                return;
            }
        }
        self.parser.set_size(nz(rows), nz(cols));
        self.rows = rows;
        self.cols = cols;
        self.cell_geometry = cell_geometry;
        self.rebuild_links();
        if self.search.active {
            self.search.rebuild(self.parser.screen());
        }
        self.selection = None;
        self.mouse.selecting = false;
        self.mouse.autoscroll = None;
        self.mouse.last_motion = None;
    }

    fn scroll(&mut self, delta: isize) {
        if self.parser.screen().alternate_screen() {
            return;
        }
        let offset = self
            .parser
            .screen()
            .scrollback()
            .saturating_add_signed(delta);
        self.parser.screen_mut().set_scrollback(offset);
        self.rebuild_links();
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse_report(
        &mut self,
        point: Point,
        pixel: (u32, u32),
        button: u8,
        release: bool,
        input: &InputState,
        lang: Language,
        notice: &mut InlineStr<128>,
    ) {
        let mode = self.parser.screen().mouse_protocol_mode();
        if mode == vt100::MouseProtocolMode::None
            || (release && mode == vt100::MouseProtocolMode::Press)
        {
            return;
        }
        let modifiers = if mode == vt100::MouseProtocolMode::Press {
            0
        } else {
            4 * u8::from(input.mod_shift)
                + 8 * u8::from(input.mod_alt)
                + 16 * u8::from(input.mod_ctrl)
        };
        if let Some(report) = encode_mouse(
            self.parser.screen().mouse_protocol_encoding(),
            point,
            pixel,
            button | modifiers,
            release,
        ) {
            self.send(report, lang, notice);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_pointer(
        &mut self,
        position: (f64, f64),
        kind: &PointerEventKind,
        input: &InputState,
        appearance: &Appearance,
        pending_open: &mut Option<Uri>,
        notice: &mut InlineStr<128>,
    ) -> bool {
        use vt100::MouseProtocolMode::{AnyMotion, ButtonMotion, None as Disabled};
        use PointerEventKind::{Axis, Enter, Leave, Motion, Press, Release};
        if matches!(kind, Leave { .. }) {
            self.hover = None;
            self.link_click = None;
            self.mouse.autoscroll = None;
            if let Some(point) = self.mouse.last_cell {
                let pixel = self.mouse.last_pixel.unwrap_or((1, 1));
                for button in 0..3 {
                    if self.mouse.reported & (1 << button) != 0 {
                        self.mouse_report(
                            point,
                            pixel,
                            button,
                            true,
                            input,
                            appearance.language,
                            notice,
                        );
                    }
                }
            }
            self.mouse.reported = 0;
            self.mouse.last_motion = None;
            self.mouse.wheel = [0.0; 2];
            let changed = self.mouse.selecting;
            self.mouse.selecting = false;
            return changed;
        }
        let (x, y) = position;
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let left = self.rect.x + PANE_PAD_X;
        let top = self.rect.y + PANE_PAD_Y;
        let grid_w = f32::from(self.cols) * appearance.cell_width();
        let grid_h = f32::from(self.rows) * appearance.cell_height();
        let inside = x >= f64::from(left)
            && y >= f64::from(top)
            && x < f64::from(left + grid_w)
            && y < f64::from(top + grid_h);
        let point = (
            ((y - f64::from(top)) / f64::from(appearance.cell_height()))
                .clamp(0.0, f64::from(self.rows - 1)) as u16,
            ((x - f64::from(left)) / f64::from(appearance.cell_width()))
                .clamp(0.0, f64::from(self.cols - 1)) as u16,
        );
        let max_px = grid_w.round().max(1.0) as u32;
        let max_py = grid_h.round().max(1.0) as u32;
        let pixel = (
            ((x - f64::from(left))
                .floor()
                .clamp(0.0, f64::from(max_px.saturating_sub(1))) as u32)
                + 1,
            ((y - f64::from(top))
                .floor()
                .clamp(0.0, f64::from(max_py.saturating_sub(1))) as u32)
                + 1,
        );
        let old_hover = self.hover;
        self.hover = inside.then_some(point);
        if matches!(kind, Press { button: 272, .. })
            && inside
            && (input.mod_ctrl
                || self.parser.screen().mouse_protocol_mode() == Disabled
                || self.parser.screen().scrollback() != 0)
            && !input.mod_shift
            && !input.mod_alt
        {
            if let Some(uri) = self.link_at(point).map(Uri::from_str_truncate) {
                self.link_click = Some((point, uri));
                self.selection = None;
                return true;
            }
        }
        if matches!(kind, Release { button: 272, .. }) {
            if let Some((start, uri)) = self.link_click.take() {
                if inside && start == point && !input.mod_shift && !input.mod_alt {
                    *pending_open = Some(uri);
                }
                return true;
            }
        }
        if self.link_click.is_some() {
            return old_hover != self.hover;
        }
        self.mouse.last_cell = Some(point);
        self.mouse.last_pixel = Some(pixel);
        let mode = self.parser.screen().mouse_protocol_mode();
        let encoding = self.parser.screen().mouse_protocol_encoding();
        let motion_coord = if encoding == vt100::MouseProtocolEncoding::SgrPixels {
            pixel
        } else {
            (u32::from(point.1), u32::from(point.0))
        };
        let capture =
            mode != Disabled && self.parser.screen().scrollback() == 0 && !input.mod_shift;
        match *kind {
            Press { button, time, .. } if inside => {
                let button = match button {
                    272 => 0,
                    274 => 1,
                    273 => 2,
                    _ => return false,
                };
                self.mouse.last_motion = None;
                if capture && !self.mouse.selecting {
                    self.selection = None;
                    self.mouse.reported |= 1 << button;
                    self.mouse_report(
                        point,
                        pixel,
                        button,
                        false,
                        input,
                        appearance.language,
                        notice,
                    );
                    let modifiers = 4 * u8::from(input.mod_shift)
                        + 8 * u8::from(input.mod_alt)
                        + 16 * u8::from(input.mod_ctrl);
                    self.mouse.last_motion = Some((motion_coord, button | 32 | modifiers));
                } else if button == 0 {
                    let abs_pt = self.viewport_to_abs(point);
                    let multi =
                        self.mouse.last_click_time.is_some_and(|t| {
                            time >= t && time.saturating_sub(t) <= DOUBLE_CLICK_MS
                        }) && self.mouse.last_click_point == Some(abs_pt);
                    self.mouse.click_count = if multi {
                        (self.mouse.click_count % 3) + 1
                    } else {
                        1
                    };
                    self.mouse.last_click_time = Some(time);
                    self.mouse.last_click_point = Some(abs_pt);
                    self.mouse.last_drag_col = point.1;
                    self.mouse.autoscroll = None;
                    self.mouse.selecting = true;
                    let sel = if input.mod_alt {
                        Selection::block(abs_pt)
                    } else {
                        match self.mouse.click_count {
                            2 => Selection::word(self.parser.screen(), abs_pt),
                            3 => Selection::line(self.parser.screen(), abs_pt, self.cols),
                            _ => Selection::normal(abs_pt),
                        }
                    };
                    self.selection = Some(sel);
                }
                true
            }
            Release { button, .. } => {
                let button = match button {
                    272 => 0,
                    274 => 1,
                    273 => 2,
                    _ => return false,
                };
                if self.mouse.reported & (1 << button) != 0 {
                    self.mouse_report(
                        point,
                        pixel,
                        button,
                        true,
                        input,
                        appearance.language,
                        notice,
                    );
                    self.mouse.reported &= !(1 << button);
                } else if button == 0 && self.mouse.selecting {
                    let abs_pt = self.viewport_to_abs(point);
                    if let Some(sel) = &mut self.selection {
                        sel.extend(self.parser.screen(), abs_pt, self.cols);
                        if self.mouse.click_count == 1
                            && sel.mode == selection::SelectionMode::Normal
                            && sel.bounds().0 == sel.bounds().1
                        {
                            self.selection = None;
                        }
                    }
                }
                if button == 0 {
                    self.mouse.selecting = false;
                    self.mouse.autoscroll = None;
                }
                self.mouse.last_motion = None;
                true
            }
            Motion { .. } => {
                if self.mouse.selecting {
                    self.mouse.last_drag_col = point.1;
                    let grid_bottom = f64::from(top + grid_h);
                    if !self.parser.screen().alternate_screen() && y < f64::from(top) {
                        let dist = f64::from(top) - y;
                        let interval = Duration::from_millis(if dist > 40.0 { 25 } else { 70 });
                        self.mouse.autoscroll = Some((1, interval, Instant::now() + interval));
                    } else if !self.parser.screen().alternate_screen() && y >= grid_bottom {
                        let dist = y - grid_bottom;
                        let interval = Duration::from_millis(if dist > 40.0 { 25 } else { 70 });
                        self.mouse.autoscroll = Some((-1, interval, Instant::now() + interval));
                    } else {
                        self.mouse.autoscroll = None;
                    }
                    let abs_pt = self.viewport_to_abs(point);
                    let screen = self.parser.screen();
                    if let Some(sel) = &mut self.selection {
                        return sel.extend(screen, abs_pt, self.cols);
                    }
                }
                let held = (0..3).find(|button| self.mouse.reported & (1 << button) != 0);
                if inside
                    && (capture || held.is_some())
                    && (mode == AnyMotion || (mode == ButtonMotion && held.is_some()))
                {
                    let button = held.unwrap_or(3) | 32;
                    let modifiers = 8 * u8::from(input.mod_alt)
                        + 16 * u8::from(input.mod_ctrl)
                        + 4 * u8::from(input.mod_shift);
                    let state = (motion_coord, button | modifiers);
                    if self.mouse.last_motion != Some(state) {
                        self.mouse_report(
                            point,
                            pixel,
                            button,
                            false,
                            input,
                            appearance.language,
                            notice,
                        );
                        self.mouse.last_motion = Some(state);
                    }
                }
                old_hover != self.hover
            }
            Axis {
                horizontal,
                vertical,
                ..
            } if inside => {
                for (axis, scroll) in [vertical, horizontal].into_iter().enumerate() {
                    let delta = if scroll.value120 != 0 {
                        f64::from(scroll.value120) / 120.0
                    } else if scroll.discrete != 0 {
                        f64::from(scroll.discrete)
                    } else if scroll.absolute.is_finite() {
                        scroll.absolute / 15.0
                    } else {
                        0.0
                    };
                    self.mouse.wheel[axis] = (self.mouse.wheel[axis] + delta).clamp(-32.0, 32.0);
                    let steps = self.mouse.wheel[axis].trunc() as i32;
                    self.mouse.wheel[axis] -= f64::from(steps);
                    if capture && !self.mouse.selecting {
                        let code = if axis == 0 {
                            if steps < 0 {
                                64
                            } else {
                                65
                            }
                        } else if steps < 0 {
                            66
                        } else {
                            67
                        };
                        for _ in 0..steps.unsigned_abs() {
                            self.mouse_report(
                                point,
                                pixel,
                                code,
                                false,
                                input,
                                appearance.language,
                                notice,
                            );
                        }
                    } else if axis == 0 {
                        self.scroll(-(steps as isize));
                    }
                }
                true
            }
            Enter { .. } => {
                self.mouse.last_motion = None;
                old_hover != self.hover
            }
            _ => old_hover != self.hover,
        }
    }

    fn selected(&self, abs_row: usize, col: u16) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|sel| sel.contains(abs_row, col))
    }

    fn selection_text(&self) -> String {
        self.selection
            .as_ref()
            .map(|sel| sel.extract_text(self.parser.screen(), self.cols))
            .unwrap_or_default()
    }

    fn effective_cursor_shape(&self, appearance: &Appearance) -> CursorShape {
        match self.parser.screen().cursor_style() {
            vt100::CursorStyle::BlinkBlock | vt100::CursorStyle::SteadyBlock => {
                CursorShape::FilledBox
            }
            vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline => {
                CursorShape::Underscore
            }
            vt100::CursorStyle::BlinkVerticalBar | vt100::CursorStyle::SteadyVerticalBar => {
                CursorShape::Bar
            }
            vt100::CursorStyle::Default => appearance.cursor_shape,
        }
    }

    fn blink_enabled(&self, focused: bool, appearance: &Appearance) -> bool {
        let screen = self.parser.screen();
        if !focused
            || screen.hide_cursor()
            || screen.scrollback() != 0
            || appearance.cursor_blink_ms == 0
        {
            return false;
        }
        if let Some(dec12) = screen.cursor_blink() {
            return dec12;
        }
        match screen.cursor_style() {
            vt100::CursorStyle::SteadyBlock
            | vt100::CursorStyle::SteadyUnderline
            | vt100::CursorStyle::SteadyVerticalBar => false,
            vt100::CursorStyle::BlinkBlock
            | vt100::CursorStyle::BlinkUnderline
            | vt100::CursorStyle::BlinkVerticalBar => true,
            vt100::CursorStyle::Default => appearance.cursor_blink,
        }
    }
}

struct Tab {
    tree: LayoutNode,
    active_pane: u32,
    panes: Vec<Pane>,
    pane_rects: [(u32, UiRect); MAX_PANES_PER_TAB],
    pane_rect_count: usize,
    dividers: [Divider; MAX_PANES_PER_TAB],
    divider_count: usize,
    icon: ProfileIcon,
    custom_title: Option<InlineStr<64>>,
    tab_color: Option<ColorRgba>,
    is_settings: bool,
    settings_ui: Option<SettingsUiState>,
}

impl Tab {
    fn new(pane: Pane, area: UiRect, appearance: &Appearance) -> Self {
        let active_pane = pane.id;
        let mut tab = Self {
            tree: LayoutNode::Leaf(active_pane),
            active_pane,
            panes: vec![pane],
            pane_rects: [(0, UiRect::new(0.0, 0.0, 0.0, 0.0)); MAX_PANES_PER_TAB],
            pane_rect_count: 0,
            dividers: [Divider::default(); MAX_PANES_PER_TAB],
            divider_count: 0,
            icon: ProfileIcon::Zsh,
            custom_title: None,
            tab_color: None,
            is_settings: false,
            settings_ui: None,
        };
        let mut ignore = InlineStr::new();
        tab.relayout(area, appearance, &mut ignore);
        tab
    }

    fn settings_tab(
        settings: &WtSettings,
        terminal_text: &TextEngine,
        cached_fonts: Option<&[InlineStr<128>]>,
    ) -> Self {
        let mut pane = Pane::new(
            0,
            None,
            UiRect::new(0.0, 0.0, 400.0, 300.0),
            &Appearance::default(),
        );
        pane.closed = false;
        let settings_state = match cached_fonts {
            Some(fonts) => SettingsUiState::from_settings_with_fonts(settings, fonts.to_vec()),
            None => SettingsUiState::from_settings(settings, terminal_text),
        };
        Self {
            tree: LayoutNode::Leaf(0),
            active_pane: 0,
            panes: vec![pane],
            pane_rects: [(0, UiRect::new(0.0, 0.0, 0.0, 0.0)); MAX_PANES_PER_TAB],
            pane_rect_count: 0,
            dividers: [Divider::default(); MAX_PANES_PER_TAB],
            divider_count: 0,
            icon: ProfileIcon::Zsh,
            custom_title: None,
            tab_color: None,
            is_settings: true,
            settings_ui: Some(settings_state),
        }
    }

    fn active_pane_ref(&self) -> &Pane {
        self.panes
            .iter()
            .find(|p| p.id == self.active_pane)
            .unwrap_or(&self.panes[0])
    }

    fn active_pane_mut(&mut self) -> &mut Pane {
        let id = self.active_pane;
        let idx = self.panes.iter().position(|p| p.id == id).unwrap_or(0);
        &mut self.panes[idx]
    }

    fn title(&self) -> &str {
        if self.is_settings {
            return "Settings";
        }
        if let Some(ref custom) = self.custom_title {
            if !custom.is_empty() {
                return custom.as_str();
            }
        }
        self.active_pane_ref().title()
    }

    fn display_title(&self, lang: Language) -> &str {
        if self.is_settings {
            return if matches!(lang, Language::Es) {
                "Configuración"
            } else {
                "Settings"
            };
        }
        self.title()
    }

    fn relayout(&mut self, area: UiRect, appearance: &Appearance, notice: &mut InlineStr<128>) {
        self.tree.compute_layout(
            area,
            &mut self.pane_rects,
            &mut self.pane_rect_count,
            &mut self.dividers,
            &mut self.divider_count,
        );
        for &(id, rect) in &self.pane_rects[..self.pane_rect_count] {
            if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
                pane.resize_to(rect, appearance, notice);
            }
        }
    }

    fn pane_at(&self, x: f32, y: f32) -> Option<u32> {
        self.pane_rects[..self.pane_rect_count]
            .iter()
            .find(|&&(_, r)| r.contains(x, y))
            .map(|&(id, _)| id)
    }

    fn divider_at(&self, x: f32, y: f32) -> Option<Divider> {
        self.dividers[..self.divider_count]
            .iter()
            .find(|d| {
                let expanded = UiRect::new(
                    d.rect.x - 3.0,
                    d.rect.y - 3.0,
                    d.rect.w + 6.0,
                    d.rect.h + 6.0,
                );
                expanded.contains(x, y)
            })
            .copied()
    }
}

struct Terminal {
    tabs: Vec<Tab>,
    active_tab: usize,
    next_pane_id: u32,
    base_command: Option<Vec<String>>,
    waker: Option<WakeHandle>,
    closed: bool,
    copy_pending: bool,
    notice: InlineStr<128>,
    settings: WtSettings,
    appearance: Appearance,
    opacity_enabled: bool,
    terminal_text: TextEngine,
    reset_font_size: u8,
    viewport: (u32, u32),
    pending_open: Option<Uri>,
    launcher: Option<Launcher>,
    reload_appearance: bool,
    ime: InputMethodState,
    focused: bool,
    cursor_blink_on: bool,
    cursor_blink_deadline: Option<Instant>,
    csd_maximized: bool,
    client_decorations: bool,
    pending_window_cmd: Option<WindowCommand>,
    cursor_icon: CursorIcon,
    active_palette_dark: bool,
    titlebar_layout: TitlebarLayout,
    last_titlebar_click: Option<(Instant, TitlebarHit)>,
    flyout: Option<(UiRect, Vec<FlyoutItem>)>,
    color_picker: Option<(usize, UiRect)>,
    renaming_tab: Option<(usize, InlineStr<64>)>,
    rename_initial: InlineStr<64>,
    rename_selected: bool,
    rename_cursor: usize,
    export_rx: Option<Receiver<String>>,
    system_fonts: Option<Vec<InlineStr<128>>>,
    font_scan_rx: Option<Receiver<Vec<InlineStr<128>>>>,
    dragging_tab: Option<(usize, f32)>,
    scrollbar_drag: Option<(u32, UiRect)>,
    palette_state: CommandPaletteState,
    about_open: bool,
    dragging_divider: Option<Divider>,
    last_window_title: InlineStr<128>,
    pending_title: Option<InlineStr<128>>,
}

struct CellStyle {
    fg: ColorRgba,
    bg: ColorRgba,
    paint_bg: bool,
    linked: bool,
    selected: bool,
    match_kind: MatchKind,
}

fn resolve_cell_style(
    pane: &Pane,
    cell: &vt100::Cell,
    point: Point,
    abs_row: usize,
    default_bg: ColorRgba,
    appearance: &Appearance,
    visible_matches: &[search::SearchMatch],
) -> CellStyle {
    let mut fg = appearance.color(cell.fgcolor(), appearance.foreground, cell.bold());
    let explicit_bg = cell.bgcolor() != vt100::Color::Default || cell.inverse();
    let mut bg = if explicit_bg {
        appearance.color(cell.bgcolor(), appearance.background, false)
    } else {
        default_bg
    };
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.dim() {
        fg = Appearance::dim(fg, bg);
    }
    let link = pane.link_at(point);
    let linked = link.is_some();
    if linked {
        fg = appearance.link;
        if pane.hover.and_then(|hover| pane.link_at(hover)) == link {
            // Lift the entire URL and its underline gently toward white on hover.
            fg = ColorRgba::rgba(
                fg.r + (255 - fg.r) / 4,
                fg.g + (255 - fg.g) / 4,
                fg.b + (255 - fg.b) / 4,
                fg.a,
            );
        }
    }
    let match_kind = pane.search.cell_match(visible_matches, abs_row, point.1);
    let selected = pane.selected(abs_row, point.1);
    if selected {
        bg = appearance.selection;
        fg = appearance.foreground;
    } else if match_kind == MatchKind::Active {
        bg = appearance.search_active;
        fg = appearance.background;
    } else if match_kind == MatchKind::Match {
        bg = appearance.search_match;
    }
    let paint_bg = explicit_bg || selected || match_kind != MatchKind::None;
    CellStyle {
        fg,
        bg,
        paint_bg,
        linked,
        selected,
        match_kind,
    }
}

impl Terminal {
    fn new(session: Option<Session>) -> Self {
        Self::with_appearance(session, Appearance::default(), None)
    }

    fn with_settings(
        session: Option<Session>,
        settings: WtSettings,
        base_command: Option<Vec<String>>,
    ) -> Self {
        let profile = settings.active_default_profile();
        let appearance = Appearance::from_wt(&settings, &profile, None);
        let mut term =
            Self::with_appearance_and_settings(session, appearance, settings, base_command);
        if let Some(tab) = term.tabs.first_mut() {
            tab.icon = profile.icon;
            if let Some(pane) = tab.panes.first_mut() {
                pane.profile_guid = profile.guid;
            }
        }
        term
    }

    fn with_appearance(
        session: Option<Session>,
        appearance: Appearance,
        base_command: Option<Vec<String>>,
    ) -> Self {
        Self::with_appearance_and_settings(session, appearance, WtSettings::default(), base_command)
    }

    fn with_appearance_and_settings(
        session: Option<Session>,
        appearance: Appearance,
        settings: WtSettings,
        base_command: Option<Vec<String>>,
    ) -> Self {
        let reset_font_size = appearance.font_size;
        let mut terminal_text = TextEngine::new();
        terminal_text.set_terminal_fonts(
            appearance.font_family.as_str(),
            appearance.font_files.as_str(),
        );
        let blink_ms = appearance.cursor_blink_ms;
        let blink_active = appearance.cursor_blink && blink_ms > 0;
        let area = UiRect::new(
            0.0,
            TAB_BAR_H,
            WIDTH as f32,
            (HEIGHT as f32 - TAB_BAR_H).max(32.0),
        );
        let pane = Pane::new(1, session, area, &appearance);
        let tab = Tab::new(pane, area, &appearance);
        let active_palette_dark = settings.theme.is_dark(true);
        Self {
            tabs: vec![tab],
            active_tab: 0,
            next_pane_id: 2,
            base_command,
            waker: None,
            closed: false,
            copy_pending: false,
            notice: InlineStr::new(),
            settings,
            appearance,
            opacity_enabled: true,
            terminal_text,
            reset_font_size,
            viewport: (WIDTH, HEIGHT),
            pending_open: None,
            launcher: None,
            reload_appearance: false,
            ime: InputMethodState::default(),
            focused: true,
            cursor_blink_on: true,
            cursor_blink_deadline: blink_active
                .then(|| Instant::now() + Duration::from_millis(u64::from(blink_ms))),
            csd_maximized: false,
            client_decorations: true,
            pending_window_cmd: None,
            cursor_icon: CursorIcon::Default,
            active_palette_dark,
            titlebar_layout: TitlebarLayout::default(),
            last_titlebar_click: None,
            flyout: None,
            color_picker: None,
            renaming_tab: None,
            rename_initial: InlineStr::new(),
            rename_selected: false,
            rename_cursor: 0,
            export_rx: None,
            system_fonts: None,
            font_scan_rx: None,
            dragging_tab: None,
            scrollbar_drag: None,
            palette_state: CommandPaletteState::default(),
            about_open: false,
            dragging_divider: None,
            last_window_title: InlineStr::from_str_truncate("rx-terminal"),
            pending_title: None,
        }
    }

    fn active_tab_ref(&self) -> &Tab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &self.tabs[idx]
    }

    fn active_tab_mut(&mut self) -> &mut Tab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    fn active_pane(&self) -> &Pane {
        self.active_tab_ref().active_pane_ref()
    }

    fn active_pane_mut(&mut self) -> &mut Pane {
        self.active_tab_mut().active_pane_mut()
    }

    fn effective_background_color(&self) -> ColorRgba {
        if self.opacity_enabled {
            self.appearance.background_translucent()
        } else {
            self.appearance.background
        }
    }

    fn tabbar_visible(&self) -> bool {
        self.settings.always_show_tabs || self.tabs.len() > 1
    }

    fn content_area(&self) -> UiRect {
        let top_y = if self.tabbar_visible() {
            TAB_BAR_H
        } else {
            0.0
        };
        UiRect::new(
            0.0,
            top_y,
            self.viewport.0 as f32,
            (self.viewport.1 as f32 - top_y).max(32.0),
        )
    }

    fn relayout_all(&mut self) {
        let area = self.content_area();
        let appearance = &self.appearance;
        let notice = &mut self.notice;
        for tab in &mut self.tabs {
            tab.relayout(area, appearance, notice);
        }
    }

    fn spawn_pane(&mut self, rect: UiRect, cwd: Option<PathBuf>) -> Pane {
        let profile = self.settings.active_default_profile();
        self.spawn_pane_for_profile(rect, &profile, cwd)
    }

    fn spawn_pane_for_profile(
        &mut self,
        rect: UiRect,
        profile: &Profile,
        cwd: Option<PathBuf>,
    ) -> Pane {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        let has_live_sessions = self
            .tabs
            .iter()
            .any(|t| t.panes.iter().any(|p| p.session.is_some()));
        let session = if has_live_sessions {
            let (rows, cols) = self.appearance.dimensions_in(rect, PANE_PAD_X, PANE_PAD_Y);
            let effective_cwd = cwd.or_else(|| profile.resolved_starting_dir());
            let cmd = build_shell_command(
                self.base_command.as_deref(),
                Some(profile.commandline.as_str()),
                effective_cwd.as_deref(),
                self.settings.shell_integration,
            );
            match Session::spawn(cmd, self.appearance.pty_size(rows, cols)) {
                Ok(mut s) => {
                    if let Some(waker) = &self.waker {
                        s.start_reader(waker.clone());
                    }
                    Some(s)
                }
                Err(err) => {
                    self.notice = InlineStr::from_str_truncate(&err);
                    None
                }
            }
        } else {
            None
        };
        let mut pane = Pane::new(id, session, rect, &self.appearance);
        pane.profile_guid = profile.guid;
        pane
    }

    fn new_tab(&mut self) {
        let profile = self.settings.active_default_profile();
        self.new_tab_with_profile_obj(&profile, self.active_pane().cwd());
    }

    fn new_tab_with_profile(&mut self, idx: usize) {
        let Some(profile) = self.settings.profiles.get(idx).cloned() else {
            return;
        };
        self.new_tab_with_profile_obj(&profile, self.active_pane().cwd());
    }

    fn new_tab_with_profile_obj(&mut self, profile: &Profile, cwd: Option<PathBuf>) {
        if self.tabs.len() >= MAX_TABS {
            self.notice =
                InlineStr::from_str_truncate(i18n::strings(self.appearance.language).max_tabs);
            return;
        }
        let area = self.content_area();
        let pane = self.spawn_pane_for_profile(area, profile, cwd);
        let mut tab = Tab::new(pane, area, &self.appearance);
        tab.icon = profile.icon;
        tab.tab_color = profile.tab_color;
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.relayout_all();
        self.reset_cursor_blink();
        self.sync_title();
    }

    fn duplicate_active_tab(&mut self) {
        if self.active_tab_ref().is_settings {
            return;
        }
        let guid = self.active_pane().profile_guid;
        let profile = self
            .settings
            .profile_by_guid(guid.as_str())
            .cloned()
            .unwrap_or_else(|| self.settings.active_default_profile());
        let cwd = self.active_pane().cwd();
        self.new_tab_with_profile_obj(&profile, cwd);
    }

    /// Captures the whole terminal buffer and lets the user pick where to save it (.txt or .md).
    fn export_tab_text(&mut self, tab_idx: usize) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
        if tab.is_settings || self.export_rx.is_some() {
            return;
        }
        let pane = tab.active_pane_ref();
        let screen = pane.parser.screen();
        let mut out = String::new();
        for r in 0..screen.total_rows() {
            let mut line = String::new();
            for c in 0..screen.row_len_abs(r) {
                if let Some(cell) = screen.cell_abs(r, c as u16) {
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    if cell.has_contents() {
                        line.push_str(cell.contents());
                    } else {
                        line.push(' ');
                    }
                }
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        let text = out.trim_end().to_owned() + "\n";
        let start_dir = pane
            .cwd()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let default_path = start_dir.join(format!("terminal-{ts}.txt"));
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel::<String>();
        self.export_rx = Some(rx);
        thread::spawn(move || {
            let msg = export_with_dialog(&text, &default_path);
            let _ = tx.send(msg);
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn open_settings_tab(&mut self) {
        if let Some(pos) = self.tabs.iter().position(|t| t.is_settings) {
            self.switch_tab(pos);
            return;
        }
        if self.tabs.len() >= MAX_TABS {
            return;
        }
        if self.system_fonts.is_none() && self.font_scan_rx.is_none() {
            let waker = self.waker.clone();
            let (tx, rx) = mpsc::channel::<Vec<InlineStr<128>>>();
            self.font_scan_rx = Some(rx);
            thread::spawn(move || {
                let fonts = TextEngine::discover_system_font_families();
                let _ = tx.send(fonts);
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        self.tabs.push(Tab::settings_tab(
            &self.settings,
            &self.terminal_text,
            self.system_fonts.as_deref(),
        ));
        self.active_tab = self.tabs.len() - 1;
        self.sync_title();
    }

    fn switch_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.active_tab = idx;
            self.reset_cursor_blink();
            self.sync_title();
        }
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            self.closed = true;
            return;
        }
        self.tabs.remove(idx);
        if idx < self.active_tab {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.relayout_all();
        self.reset_cursor_blink();
        self.sync_title();
    }

    fn split_active(&mut self, axis: SplitAxis) {
        let count = self.active_tab_ref().panes.len();
        if count >= MAX_PANES_PER_TAB {
            self.notice =
                InlineStr::from_str_truncate(i18n::strings(self.appearance.language).max_panes);
            return;
        }
        let cwd = self.active_pane().cwd();
        let area = self.content_area();
        let new_pane = self.spawn_pane(area, cwd);
        let new_id = new_pane.id;
        let active_tab = self.active_tab;
        let tab = &mut self.tabs[active_tab];
        let target_id = tab.active_pane;
        if tab.tree.split_leaf(target_id, new_id, axis) {
            tab.panes.push(new_pane);
            tab.active_pane = new_id;
            tab.relayout(area, &self.appearance, &mut self.notice);
            self.reset_cursor_blink();
            self.sync_title();
        }
    }

    fn close_pane_by_id(&mut self, tab_idx: usize, pane_id: u32) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let area = self.content_area();
        let tab = &mut self.tabs[tab_idx];
        if tab.panes.len() <= 1 {
            self.close_tab(tab_idx);
            return;
        }
        let tree = std::mem::replace(&mut tab.tree, LayoutNode::Leaf(0));
        let (next_tree, fallback) = tree.remove_leaf(pane_id);
        let Some(next_tree) = next_tree else {
            self.close_tab(tab_idx);
            return;
        };
        tab.tree = next_tree;
        if let Some(pos) = tab.panes.iter().position(|p| p.id == pane_id) {
            tab.panes.remove(pos);
        }
        if tab.active_pane == pane_id {
            if let Some(next_id) = fallback.or_else(|| tab.panes.first().map(|p| p.id)) {
                tab.active_pane = next_id;
            }
        }
        tab.relayout(area, &self.appearance, &mut self.notice);
        self.reset_cursor_blink();
        self.sync_title();
    }

    fn close_active_pane(&mut self) {
        let tab_idx = self.active_tab;
        let pane_id = self.active_pane().id;
        self.close_pane_by_id(tab_idx, pane_id);
    }

    fn focus_neighbor_pane(&mut self, dir: MoveDir) -> bool {
        let tab = self.active_tab_mut();
        if tab.panes.len() <= 1 {
            return false;
        }
        let rects = &tab.pane_rects[..tab.pane_rect_count];
        if let Some(next) = LayoutNode::find_neighbor(rects, tab.active_pane, dir) {
            tab.active_pane = next;
            self.reset_cursor_blink();
            self.sync_title();
            return true;
        }
        false
    }

    fn cycle_active_pane(&mut self, forward: bool) {
        let tab = self.active_tab_mut();
        let rects = &tab.pane_rects[..tab.pane_rect_count];
        if let Some(next) = LayoutNode::cycle_pane(rects, tab.active_pane, forward) {
            tab.active_pane = next;
            self.reset_cursor_blink();
            self.sync_title();
        }
    }

    fn apply_appearance(&mut self, appearance: Appearance) {
        if self.appearance.fira_code != appearance.fira_code
            || self.appearance.font_family != appearance.font_family
            || self.appearance.font_files != appearance.font_files
        {
            if self.appearance.font_files != appearance.font_files {
                self.terminal_text = TextEngine::new();
            }
            self.terminal_text.set_terminal_fonts(
                appearance.font_family.as_str(),
                appearance.font_files.as_str(),
            );
        }
        self.appearance = appearance;
        self.notice.clear();
        for tab in &mut self.tabs {
            for pane in &mut tab.panes {
                pane.hover = None;
                pane.link_click = None;
            }
        }
        self.relayout_all();
        self.reset_cursor_blink();
    }

    fn zoom_by(&mut self, delta: i8) {
        let cur = self.appearance.font_size as i16;
        let next = (cur + i16::from(delta)).clamp(8, 32) as u8;
        if next != self.appearance.font_size {
            let mut appearance = self.appearance.clone();
            appearance.font_size = next;
            self.apply_appearance(appearance);
        }
    }

    fn open_new_tab_dropdown(&mut self) {
        let es = matches!(self.settings.language, Language::Es);
        let mut items = Vec::new();
        for (idx, prof) in self.settings.visible_profiles().take(9) {
            let sc = format!("Ctrl+Shift+{}", idx + 1);
            items.push(FlyoutItem::profile(
                prof.name.as_str(),
                &sc,
                prof.icon,
                MenuAction::NewTabProfile(idx),
            ));
        }
        items.push(FlyoutItem::sep());
        items.push(
            FlyoutItem::action(
                if es { "Configuración" } else { "Settings" },
                "Ctrl+,",
                MenuAction::OpenSettings,
            )
            .with_wt_icon(WtIcon::SettingsGear),
        );
        items.push(
            FlyoutItem::action(
                if es {
                    "Paleta de comandos"
                } else {
                    "Command Palette"
                },
                "Ctrl+Shift+P",
                MenuAction::ToggleCommandPalette,
            )
            .with_wt_icon(WtIcon::CommandPalette),
        );
        items.push(
            FlyoutItem::action(
                if es { "Acerca de" } else { "About" },
                "",
                MenuAction::ShowAbout,
            )
            .with_wt_icon(WtIcon::Info),
        );
        let rect = flyout_rect(
            self.titlebar_layout.chevron_rect.x,
            TAB_BAR_H,
            &items,
            self.viewport.0 as f32,
            self.viewport.1 as f32,
        );
        self.flyout = Some((rect, items));
    }

    fn open_tab_context_menu(&mut self, tab_idx: usize, x: f32, y: f32) {
        let es = matches!(self.settings.language, Language::Es);
        let items = vec![
            FlyoutItem::action("Color...", "", MenuAction::OpenTabColorPicker(tab_idx)),
            FlyoutItem::action(
                if es {
                    "Renombrar pestaña"
                } else {
                    "Rename tab"
                },
                "",
                MenuAction::RenameTab(tab_idx),
            ),
            FlyoutItem::action(
                if es {
                    "Duplicar pestaña"
                } else {
                    "Duplicate tab"
                },
                "Ctrl+Shift+D",
                MenuAction::DuplicateTab,
            ),
            FlyoutItem::action(
                if es { "Dividir pestaña" } else { "Split tab" },
                "Alt+Shift+D",
                MenuAction::SplitAuto,
            )
            .with_wt_icon(WtIcon::SplitRight),
            FlyoutItem::action(
                if es {
                    "Exportar texto..."
                } else {
                    "Export text..."
                },
                "",
                MenuAction::ExportText(tab_idx),
            ),
            FlyoutItem::action(
                if es { "Buscar" } else { "Find" },
                "Ctrl+Shift+F",
                MenuAction::Find,
            )
            .with_wt_icon(WtIcon::Search),
            FlyoutItem::sep(),
            FlyoutItem::action(
                if es { "Cerrar pestaña" } else { "Close tab" },
                "",
                MenuAction::CloseTabAt(tab_idx),
            )
            .with_wt_icon(WtIcon::Close),
            FlyoutItem::action(
                if es {
                    "Cerrar otras pestañas"
                } else {
                    "Close other tabs"
                },
                "",
                MenuAction::CloseOtherTabs(tab_idx),
            ),
            FlyoutItem::action(
                if es {
                    "Cerrar a la derecha"
                } else {
                    "Close tabs to the right"
                },
                "",
                MenuAction::CloseTabsToRight(tab_idx),
            ),
        ];
        let rect = flyout_rect(x, y, &items, self.viewport.0 as f32, self.viewport.1 as f32);
        self.flyout = Some((rect, items));
    }

    fn open_viewport_context_menu(&mut self, x: f32, y: f32) {
        let es = matches!(self.settings.language, Language::Es);
        let items = vec![
            FlyoutItem::action(
                if es { "Copiar" } else { "Copy" },
                "Ctrl+Shift+C",
                MenuAction::Copy,
            ),
            FlyoutItem::action(
                if es { "Pegar" } else { "Paste" },
                "Ctrl+Shift+V",
                MenuAction::Paste,
            ),
            FlyoutItem::action(
                if es { "Seleccionar todo" } else { "Select all" },
                "Ctrl+Shift+A",
                MenuAction::SelectAll,
            ),
            FlyoutItem::sep(),
            FlyoutItem::action(
                if es { "Dividir derecha" } else { "Split right" },
                "Alt+Shift++",
                MenuAction::SplitVertical,
            )
            .with_wt_icon(WtIcon::SplitRight),
            FlyoutItem::action(
                if es { "Dividir abajo" } else { "Split down" },
                "Alt+Shift+-",
                MenuAction::SplitHorizontal,
            )
            .with_wt_icon(WtIcon::SplitDown),
            FlyoutItem::action(
                if es { "Buscar" } else { "Find" },
                "Ctrl+Shift+F",
                MenuAction::Find,
            )
            .with_wt_icon(WtIcon::Search),
            FlyoutItem::action(
                if es { "Limpiar búfer" } else { "Clear buffer" },
                "Ctrl+Shift+K",
                MenuAction::ClearTerminal,
            ),
            FlyoutItem::sep(),
            FlyoutItem::action(
                if es { "Configuración" } else { "Settings" },
                "Ctrl+,",
                MenuAction::OpenSettings,
            )
            .with_wt_icon(WtIcon::SettingsGear),
        ];
        let rect = flyout_rect(x, y, &items, self.viewport.0 as f32, self.viewport.1 as f32);
        self.flyout = Some((rect, items));
    }

    fn execute_action(&mut self, action: MenuAction) -> bool {
        match action {
            MenuAction::NewTab => self.new_tab(),
            MenuAction::NewTabProfile(idx) => self.new_tab_with_profile(idx),
            MenuAction::DuplicateTab => self.duplicate_active_tab(),
            MenuAction::NewWindow => {
                let mut command = applet_command("rx-terminal");
                if let Some(cwd) = self.active_pane().cwd() {
                    command.current_dir(cwd);
                }
                match command.spawn() {
                    Ok(mut child) => {
                        thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(err) => self.notice = InlineStr::from_str_truncate(&err.to_string()),
                }
            }
            MenuAction::CloseTab => self.close_tab(self.active_tab),
            MenuAction::CloseTabAt(idx) => self.close_tab(idx),
            MenuAction::CloseOtherTabs(keep) => {
                if keep < self.tabs.len() {
                    let kept = self.tabs.remove(keep);
                    self.tabs.clear();
                    self.tabs.push(kept);
                    self.active_tab = 0;
                    self.relayout_all();
                    self.sync_title();
                }
            }
            MenuAction::CloseTabsToRight(idx) => {
                if idx + 1 < self.tabs.len() {
                    self.tabs.truncate(idx + 1);
                    if self.active_tab >= self.tabs.len() {
                        self.active_tab = self.tabs.len() - 1;
                    }
                    self.relayout_all();
                    self.sync_title();
                }
            }
            MenuAction::RenameTab(idx) => {
                if let Some(tab) = self.tabs.get(idx) {
                    if !tab.is_settings {
                        let initial = InlineStr::from_str_truncate(tab.title());
                        self.rename_cursor = initial.as_str().chars().count();
                        self.rename_initial = initial;
                        self.renaming_tab = Some((idx, initial));
                        self.rename_selected = false;
                        self.reset_cursor_blink();
                    }
                }
            }
            MenuAction::OpenTabColorPicker(idx) => {
                if idx < self.tabs.len() {
                    let tr = self.titlebar_layout.tab_rects[idx];
                    let r = color_picker_rect(
                        tr.x,
                        TAB_BAR_H + 2.0,
                        self.viewport.0 as f32,
                        self.viewport.1 as f32,
                    );
                    self.color_picker = Some((idx, r));
                }
            }
            MenuAction::ExportText(idx) => self.export_tab_text(idx),
            MenuAction::ReloadConfig => self.reload_appearance = true,
            MenuAction::OpenSettings => self.open_settings_tab(),
            MenuAction::OpenSettingsJson => {
                let _ = self.settings.save();
                let path = WtSettings::config_path();
                if let Some(launcher) = &self.launcher {
                    let mut uri = Uri::new();
                    uri.push_str_truncate("file://");
                    uri.push_str_truncate(&path.to_string_lossy());
                    let _ = launcher.sender.try_send(uri);
                }
            }
            MenuAction::ToggleCommandPalette => {
                if self.palette_state.open {
                    self.palette_state.close();
                } else {
                    self.palette_state.open(&self.settings);
                }
            }
            MenuAction::Quit => self.closed = true,
            MenuAction::SplitAuto => {
                let r = self.active_pane().rect;
                let axis = if r.w >= r.h {
                    SplitAxis::Vertical
                } else {
                    SplitAxis::Horizontal
                };
                self.split_active(axis);
            }
            MenuAction::SplitHorizontal => self.split_active(SplitAxis::Horizontal),
            MenuAction::SplitVertical => self.split_active(SplitAxis::Vertical),
            MenuAction::CollapsePane => self.close_active_pane(),
            MenuAction::ResetDividers => {
                self.active_tab_mut().tree.reset_dividers();
                self.relayout_all();
            }
            MenuAction::FocusLeft => return self.focus_neighbor_pane(MoveDir::Left),
            MenuAction::FocusRight => return self.focus_neighbor_pane(MoveDir::Right),
            MenuAction::FocusUp => return self.focus_neighbor_pane(MoveDir::Up),
            MenuAction::FocusDown => return self.focus_neighbor_pane(MoveDir::Down),
            MenuAction::ResizePane(dir) => {
                let tab = self.active_tab_mut();
                if tab.tree.resize_pane_dir(tab.active_pane, dir, 0.05) {
                    self.relayout_all();
                }
            }
            MenuAction::NextTab | MenuAction::PrevTab if self.tabs.len() == 1 => return false,
            MenuAction::SelectTab(index) if self.tabs.len() == 1 || index >= self.tabs.len() => {
                return false;
            }
            MenuAction::NextTab => self.switch_tab((self.active_tab + 1) % self.tabs.len()),
            MenuAction::PrevTab => {
                self.switch_tab((self.active_tab + self.tabs.len() - 1) % self.tabs.len());
            }
            MenuAction::SelectTab(index) => self.switch_tab(index),
            MenuAction::ScrollUp | MenuAction::ScrollDown => {
                let pane = self.active_pane_mut();
                let delta = if action == MenuAction::ScrollUp {
                    1
                } else {
                    -1
                };
                pane.scroll(delta);
            }
            MenuAction::ScrollUpPage | MenuAction::ScrollDownPage => {
                let pane = self.active_pane_mut();
                let rows = pane.rows as isize;
                pane.scroll(if action == MenuAction::ScrollUpPage {
                    rows
                } else {
                    -rows
                });
            }
            MenuAction::ScrollToTop => {
                let pane = self.active_pane_mut();
                let len = pane.parser.screen().scrollback_len() as isize;
                pane.scroll(len);
            }
            MenuAction::ScrollToBottom => {
                let pane = self.active_pane_mut();
                pane.parser.screen_mut().set_scrollback(0);
                pane.rebuild_links();
            }
            MenuAction::NextPane => self.cycle_active_pane(true),
            MenuAction::PrevPane => self.cycle_active_pane(false),
            MenuAction::ClearTerminal => {
                let mut notice = std::mem::take(&mut self.notice);
                let lang = self.appearance.language;
                self.active_pane_mut().send(
                    Input::Bytes(InlineStr::from_str_truncate("\x0c")),
                    lang,
                    &mut notice,
                );
                self.notice = notice;
            }
            MenuAction::Copy => {
                let text = self.active_pane().selection_text();
                if !text.is_empty() {
                    let mut notice = std::mem::take(&mut self.notice);
                    let lang = self.appearance.language;
                    let pane = self.active_pane_mut();
                    pane.selection = None;
                    pane.send(Input::Copy(text), lang, &mut notice);
                    self.notice = notice;
                }
            }
            MenuAction::Paste => {
                let mut notice = std::mem::take(&mut self.notice);
                let lang = self.appearance.language;
                let pane = self.active_pane_mut();
                let bracketed = pane.parser.screen().bracketed_paste();
                pane.send(Input::Paste { bracketed, lang }, lang, &mut notice);
                self.notice = notice;
            }
            MenuAction::SelectAll => {
                let pane = self.active_pane_mut();
                let total = pane.parser.screen().total_rows();
                if total > 0 && pane.cols > 0 {
                    let mut sel = Selection::normal(AbsPoint { row: 0, col: 0 });
                    let end = AbsPoint {
                        row: total - 1,
                        col: pane.cols - 1,
                    };
                    sel.extend(pane.parser.screen(), end, pane.cols);
                    pane.selection = Some(sel);
                }
            }
            MenuAction::Find => {
                self.notice.clear();
                let pane = self.active_pane_mut();
                pane.search.active = true;
                pane.rebuild_search_and_jump();
            }
            MenuAction::PrevPrompt => {
                let mut notice = std::mem::take(&mut self.notice);
                let lang = self.appearance.language;
                self.active_pane_mut().jump_prompt(true, lang, &mut notice);
                self.notice = notice;
            }
            MenuAction::NextPrompt => {
                let mut notice = std::mem::take(&mut self.notice);
                let lang = self.appearance.language;
                self.active_pane_mut().jump_prompt(false, lang, &mut notice);
                self.notice = notice;
            }
            MenuAction::ZoomIn => self.zoom_by(self.appearance.font_size_step as i8),
            MenuAction::ZoomOut => self.zoom_by(-(self.appearance.font_size_step as i8)),
            MenuAction::ResetZoom => {
                let mut appearance = self.appearance.clone();
                appearance.font_size = self.reset_font_size;
                self.apply_appearance(appearance);
            }
            MenuAction::SwitchTheme => {
                self.settings.theme = match self.settings.theme {
                    AppTheme::Dark => AppTheme::Light,
                    AppTheme::Light => AppTheme::Dark,
                    AppTheme::System => AppTheme::Dark,
                };
            }
            MenuAction::ToggleAcrylic => {
                self.opacity_enabled = !self.opacity_enabled;
            }
            MenuAction::ToggleFullscreen => {
                self.pending_window_cmd = Some(WindowCommand::ToggleMaximize);
            }
            MenuAction::SwitchLanguage => {
                self.settings.language = self.settings.language.next();
                self.appearance.language = self.settings.language;
                self.notice.clear();
            }
            MenuAction::ShowShortcuts => self.open_settings_tab(),
            MenuAction::ShowAbout => {
                self.about_open = true;
            }
        }
        true
    }

    fn sync_title(&mut self) {
        let active_title = self.active_pane().title();
        if active_title != self.last_window_title.as_str() {
            let next = InlineStr::from_str_truncate(active_title);
            self.last_window_title = next;
            self.pending_title = Some(next);
        }
    }

    fn commit_rename(&mut self) {
        if let Some((tab_idx, buf)) = self.renaming_tab.take() {
            if buf.as_str() != self.rename_initial.as_str() {
                if let Some(tab) = self.tabs.get_mut(tab_idx) {
                    tab.custom_title = if buf.is_empty() { None } else { Some(buf) };
                }
                self.sync_title();
            }
            self.rename_selected = false;
        }
    }

    fn blink_enabled(&self) -> bool {
        (self.renaming_tab.is_some() && self.focused && self.appearance.cursor_blink_ms > 0)
            || self
                .active_pane()
                .blink_enabled(self.focused, &self.appearance)
    }

    fn reset_cursor_blink(&mut self) {
        self.cursor_blink_on = true;
        self.cursor_blink_deadline = if self.blink_enabled() {
            Some(Instant::now() + Duration::from_millis(u64::from(self.appearance.cursor_blink_ms)))
        } else {
            None
        };
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pane(
        pane: &Pane,
        active: bool,
        multi_pane: bool,
        focused: bool,
        blink_enabled: bool,
        cursor_blink_on: bool,
        default_bg: ColorRgba,
        appearance: &Appearance,
        palette: &WtPalette,
        ui_text: &mut TextEngine,
        terminal_text: &mut TextEngine,
        ime: &InputMethodState,
        canvas: &mut SurfaceCanvas,
        input: &InputState,
        bump: &Bump,
    ) {
        let top_abs_row = pane.top_abs_row();
        let bottom_abs_row = top_abs_row + usize::from(pane.rows.saturating_sub(1));
        let visible_matches = pane.search.visible_slice(top_abs_row, bottom_abs_row);
        let screen = pane.parser.screen();
        let cell_w = appearance.cell_width();
        let cell_h = appearance.cell_height();
        let origin_x = pane.rect.x + PANE_PAD_X;
        let origin_y = pane.rect.y + PANE_PAD_Y;

        for row in 0..pane.rows {
            let abs_row = top_abs_row + usize::from(row);
            let row_y = origin_y + f32::from(row) * cell_h;

            // Pass 1: paint every cell background in the row so overflowing glyphs
            // (such as Nerd Font icons) drawn in Pass 2 are never clipped by the next cell's fill.
            for col in 0..pane.cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let style = resolve_cell_style(
                    pane,
                    cell,
                    (row, col),
                    abs_row,
                    default_bg,
                    appearance,
                    visible_matches,
                );
                if style.paint_bg {
                    let rect = UiRect::new(
                        origin_x + f32::from(col) * cell_w,
                        row_y,
                        if cell.is_wide() { cell_w * 2.0 } else { cell_w },
                        cell_h,
                    );
                    canvas.fill_rect(rect, style.bg);
                }
            }

            // Pass 2: draw glyphs, underlines, and strikethrough over the completed backgrounds.
            let mut next_text_col = 0;
            for col in 0..pane.cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let rect = UiRect::new(
                    origin_x + f32::from(col) * cell_w,
                    row_y,
                    if cell.is_wide() { cell_w * 2.0 } else { cell_w },
                    cell_h,
                );
                let style = resolve_cell_style(
                    pane,
                    cell,
                    (row, col),
                    abs_row,
                    default_bg,
                    appearance,
                    visible_matches,
                );
                if cell.has_contents() && col >= next_text_col {
                    let mut run = InlineStr::<16>::from_str_truncate(cell.contents());
                    let mut count = 1;
                    if appearance.fira_code
                        && !style.linked
                        && !style.selected
                        && style.match_kind == MatchKind::None
                        && is_ligature_symbol(cell.contents())
                    {
                        while count < 8 && col + count < pane.cols {
                            let next_col = col + count;
                            let Some(next) = screen.cell(row, next_col) else {
                                break;
                            };
                            if !is_ligature_symbol(next.contents())
                                || next.fgcolor() != cell.fgcolor()
                                || next.bgcolor() != cell.bgcolor()
                                || next.bold() != cell.bold()
                                || next.dim() != cell.dim()
                                || next.italic() != cell.italic()
                                || next.inverse() != cell.inverse()
                                || next.strikethrough() != cell.strikethrough()
                                || next.underline_style() != vt100::UnderlineStyle::None
                                || cell.underline_style() != vt100::UnderlineStyle::None
                                || next.underline_color() != cell.underline_color()
                                || pane.selected(abs_row, next_col)
                                || pane.search.cell_match(visible_matches, abs_row, next_col)
                                    != MatchKind::None
                                || pane.link_at((row, next_col)).is_some()
                            {
                                break;
                            }
                            run.push_str_truncate(next.contents());
                            count += 1;
                        }
                    }
                    next_text_col = col + count;
                    if !(count == 1 && cell.contents() == " ") {
                        let run_w = if count > 1 {
                            rect.w * f32::from(count)
                        } else if !cell.is_wide()
                            && is_overflow_icon(cell.contents())
                            && col + 1 < pane.cols
                            && screen.cell(row, col + 1).is_some_and(|next| {
                                !next.is_wide_continuation()
                                    && (!next.has_contents() || next.contents() == " ")
                            })
                        {
                            cell_w * 2.0
                        } else {
                            rect.w
                        };
                        let run_rect = UiRect { w: run_w, ..rect };
                        let drew_powerline = count == 1
                            && draw_powerline_glyph(canvas, cell.contents(), run_rect, style.fg);
                        if !drew_powerline {
                            canvas.draw_terminal_text(
                                terminal_text,
                                if count == 1 {
                                    cell.contents()
                                } else {
                                    run.as_str()
                                },
                                run_rect,
                                style.fg,
                                appearance.font_px(),
                                cell.bold(),
                                cell.italic(),
                            );
                        }
                    }
                }
                let ul_style =
                    if style.linked && cell.underline_style() == vt100::UnderlineStyle::None {
                        vt100::UnderlineStyle::Single
                    } else {
                        cell.underline_style()
                    };
                if ul_style != vt100::UnderlineStyle::None {
                    let ul_color =
                        if style.linked && cell.underline_color() == vt100::Color::Default {
                            style.fg
                        } else {
                            appearance.color(cell.underline_color(), style.fg, false)
                        };
                    draw_underline(canvas, rect, ul_style, ul_color);
                }
                if cell.strikethrough() {
                    let sy = rect.y + (cell_h * 0.52).round();
                    canvas.fill_rect(UiRect::new(rect.x, sy, rect.w, 1.0), style.fg);
                }
            }
        }

        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (row, col) = screen.cursor_position();
            if row < pane.rows && col < pane.cols {
                let mut cell_col = col;
                if screen
                    .cell(row, cell_col)
                    .is_some_and(vt100::Cell::is_wide_continuation)
                    && cell_col > 0
                {
                    cell_col -= 1;
                }
                let wide_cell = screen.cell(row, cell_col).is_some_and(vt100::Cell::is_wide);
                let cursor_w = if wide_cell { cell_w * 2.0 } else { cell_w };
                let rect = UiRect::new(
                    origin_x + f32::from(cell_col) * cell_w,
                    origin_y + f32::from(row) * cell_h,
                    cursor_w,
                    cell_h,
                );
                let hollow = !active || !focused || input.focus_lost;
                if hollow {
                    canvas.stroke_rect(rect, 1.0, appearance.cursor);
                } else if !blink_enabled || cursor_blink_on {
                    match pane.effective_cursor_shape(appearance) {
                        CursorShape::FilledBox => {
                            canvas.fill_rect(rect, appearance.cursor);
                            if let Some(cell) = screen.cell(row, cell_col) {
                                if cell.has_contents() {
                                    canvas.draw_terminal_text(
                                        terminal_text,
                                        cell.contents(),
                                        rect,
                                        appearance.background,
                                        appearance.font_px(),
                                        cell.bold(),
                                        cell.italic(),
                                    );
                                }
                            }
                        }
                        CursorShape::EmptyBox => {
                            canvas.stroke_rect(rect, 1.5, appearance.cursor);
                        }
                        CursorShape::Bar => {
                            canvas.fill_rect(
                                UiRect::new(
                                    origin_x + f32::from(col) * cell_w,
                                    rect.y,
                                    2.0,
                                    rect.h,
                                ),
                                appearance.cursor,
                            );
                        }
                        CursorShape::Vintage => {
                            let h = (cell_h * 0.28).max(3.0).round();
                            canvas.fill_rect(
                                UiRect::new(rect.x, rect.y + rect.h - h, rect.w, h),
                                appearance.cursor,
                            );
                        }
                        CursorShape::Underscore => {
                            canvas.fill_rect(
                                UiRect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0),
                                appearance.cursor,
                            );
                        }
                        CursorShape::DoubleUnderscore => {
                            canvas.fill_rect(
                                UiRect::new(rect.x, rect.y + rect.h - 5.0, rect.w, 2.0),
                                appearance.cursor,
                            );
                            canvas.fill_rect(
                                UiRect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0),
                                appearance.cursor,
                            );
                        }
                    }
                }
            }
        }

        if active && !pane.search.active {
            let (preedit, _) = ime.active_preedit();
            if !preedit.is_empty() {
                let (row, col) = screen.cursor_position();
                if row < pane.rows && col < pane.cols {
                    let char_count = preedit.chars().count().max(1);
                    let pw = ((char_count as f32 + 0.5) * cell_w).max(cell_w * 2.0);
                    let max_x = (origin_x + f32::from(pane.cols) * cell_w - pw).max(origin_x);
                    let px = (origin_x + f32::from(col) * cell_w).min(max_x);
                    let py = origin_y + f32::from(row) * cell_h;
                    let preedit_rect = UiRect::new(px, py, pw, cell_h);
                    canvas.fill_rect(preedit_rect, palette.flyout_bg);
                    canvas.stroke_rect(preedit_rect, 1.0, appearance.cursor);
                    canvas.draw_terminal_text(
                        terminal_text,
                        preedit,
                        UiRect::new(px + 2.0, py, (pw - 4.0).max(cell_w), cell_h),
                        appearance.foreground,
                        appearance.font_px(),
                        false,
                        false,
                    );
                    canvas.fill_rect(
                        UiRect::new(px + 2.0, py + cell_h - 2.0, (pw - 4.0).max(2.0), 1.0),
                        palette.accent,
                    );
                }
            }
        }

        let sb_hover = input.pointer_pos.0 >= pane.rect.right() - SCROLLBAR_W - 4.0
            && pane.rect.contains(input.pointer_pos.0, input.pointer_pos.1);
        let _ = draw_scrollbar_with_marks(
            canvas,
            palette,
            pane.rect,
            screen.scrollback_len(),
            screen.scrollback(),
            pane.rows,
            &pane.parser.callbacks().prompt_marks,
            &pane.search,
            sb_hover,
        );

        if multi_pane && !active {
            canvas.fill_rect(pane.rect, ColorRgba::rgba(0, 0, 0, 56));
        }

        if multi_pane && active {
            canvas.stroke_rect(pane.rect, 1.0, palette.accent);
        }

        if active && pane.search.active {
            let s_layout = compute_search_box_layout(pane.rect);
            draw_search_box(
                canvas,
                ui_text,
                palette,
                &s_layout,
                &pane.search,
                input,
                appearance.language,
                bump,
            );
        }
    }

    fn handle_pointer_position(
        &mut self,
        position: (f64, f64),
        kind: &PointerEventKind,
        input: &InputState,
    ) -> bool {
        use PointerEventKind::{Leave, Motion, Press, Release};
        let (x, y) = position;
        let xf = x as f32;
        let yf = y as f32;

        if matches!(kind, Leave { .. }) {
            self.dragging_divider = None;
            self.dragging_tab = None;
            self.scrollbar_drag = None;
            self.cursor_icon = CursorIcon::Default;
            let mut notice = std::mem::take(&mut self.notice);
            let mut open = self.pending_open.take();
            let active_tab = self.active_tab;
            let changed = self.tabs[active_tab].active_pane_mut().handle_pointer(
                position,
                kind,
                input,
                &self.appearance,
                &mut open,
                &mut notice,
            );
            self.pending_open = open;
            self.notice = notice;
            return changed;
        }

        if x.is_finite() && y.is_finite() && matches!(kind, Motion { .. }) {
            let w = self.viewport.0 as f32;
            let h = self.viewport.1 as f32;
            if let Some((_, icon)) =
                hit_test_resize_edge(xf, yf, w, h, self.csd_maximized, self.client_decorations)
            {
                self.cursor_icon = icon;
            } else if (yf < TAB_BAR_H && self.tabbar_visible()) || self.active_tab_ref().is_settings
            {
                self.cursor_icon = CursorIcon::Default;
            } else {
                self.cursor_icon = CursorIcon::Text;
            }
        }

        if let Some((tab_idx, start_x)) = self.dragging_tab {
            if matches!(kind, Release { button: 272, .. }) {
                self.dragging_tab = None;
                return true;
            }
            if matches!(kind, Motion { .. }) && x.is_finite() && (xf - start_x).abs() > 14.0 {
                let target = if xf > start_x {
                    (tab_idx + 1).min(self.tabs.len().saturating_sub(1))
                } else {
                    tab_idx.saturating_sub(1)
                };
                if target != tab_idx {
                    self.tabs.swap(tab_idx, target);
                    self.active_tab = target;
                    self.dragging_tab = Some((target, xf));
                    return true;
                }
            }
        }

        if let Some((pane_id, track)) = self.scrollbar_drag {
            if matches!(kind, Release { button: 272, .. }) {
                self.scrollbar_drag = None;
                return true;
            }
            if matches!(kind, Motion { .. }) && y.is_finite() {
                let frac = ((yf - track.y) / track.h.max(1.0)).clamp(0.0, 1.0);
                if let Some(pane) = self
                    .active_tab_mut()
                    .panes
                    .iter_mut()
                    .find(|p| p.id == pane_id)
                {
                    let sb_len = pane.parser.screen().scrollback_len();
                    let target_sb = ((1.0 - frac) * sb_len as f32).round() as usize;
                    pane.parser.screen_mut().set_scrollback(target_sb);
                    pane.rebuild_links();
                }
                return true;
            }
        }

        if let Some(div) = self.dragging_divider {
            if matches!(kind, Release { button: 272, .. }) {
                self.dragging_divider = None;
                return true;
            }
            if matches!(kind, Motion { .. }) && x.is_finite() && y.is_finite() {
                let area = self.content_area();
                let ratio = match div.axis {
                    SplitAxis::Vertical => (xf - area.x) / area.w.max(1.0),
                    SplitAxis::Horizontal => (yf - area.y) / area.h.max(1.0),
                };
                self.active_tab_mut()
                    .tree
                    .set_ratio_at_path(div.path_bits, div.path_len, ratio);
                self.relayout_all();
                return true;
            }
        }

        // Overlays intercept pointer presses first.
        if matches!(kind, Press { .. }) && x.is_finite() && y.is_finite() {
            if let Some((tab_idx, _)) = self.renaming_tab {
                let inside_tab =
                    tab_idx < 16 && self.titlebar_layout.tab_rects[tab_idx].contains(xf, yf);
                if !inside_tab {
                    self.commit_rename();
                }
            }
            if self.about_open {
                return true;
            }

            if self.palette_state.open {
                let is_cmdline = self
                    .palette_state
                    .query
                    .as_str()
                    .trim_start()
                    .starts_with('>');
                let cnt = if is_cmdline {
                    1
                } else {
                    self.palette_state.filtered.len().min(10)
                };
                let pal_r =
                    palette::palette_rect(self.viewport.0 as f32, self.viewport.1 as f32, cnt);
                if !pal_r.contains(xf, yf) {
                    self.palette_state.close();
                    return true;
                }
                if !is_cmdline && matches!(kind, Press { button: 272, .. }) && yf >= pal_r.y + 52.0
                {
                    let row = ((yf - (pal_r.y + 52.0)) / 34.0).floor() as usize;
                    let idx = self.palette_state.scroll + row;
                    if idx < self.palette_state.filtered.len() {
                        self.palette_state.selected = idx;
                        if let Some(act) = self.palette_state.execute_selected() {
                            self.execute_action(act);
                        }
                    }
                }
                return true;
            }

            if let Some((tab_idx, cp_rect)) = self.color_picker {
                if let Some(hit) = hit_test_color_picker(cp_rect, xf, yf) {
                    match hit {
                        ColorPickerHit::Color(c) => {
                            if let Some(tab) = self.tabs.get_mut(tab_idx) {
                                tab.tab_color = Some(c);
                            }
                            self.color_picker = None;
                        }
                        ColorPickerHit::Clear => {
                            if let Some(tab) = self.tabs.get_mut(tab_idx) {
                                tab.tab_color = None;
                            }
                            self.color_picker = None;
                        }
                        ColorPickerHit::Inside => {}
                    }
                    return true;
                }
                self.color_picker = None;
                return true;
            }

            if let Some((f_rect, ref items)) = self.flyout {
                let act = hit_test_flyout(f_rect, items, xf, yf);
                self.flyout = None;
                if let Some(action) = act {
                    self.execute_action(action);
                }
                return true;
            }
        }

        if self
            .active_tab_ref()
            .settings_ui
            .as_ref()
            .is_some_and(SettingsUiState::dropdown_open)
        {
            return true;
        }

        // CSD 6px window resize edges
        if matches!(kind, Press { button: 272, .. }) && x.is_finite() && y.is_finite() {
            if let Some((edge, _)) = hit_test_resize_edge(
                xf,
                yf,
                self.viewport.0 as f32,
                self.viewport.1 as f32,
                self.csd_maximized,
                self.client_decorations,
            ) {
                self.pending_window_cmd = Some(WindowCommand::StartResize(edge));
                return true;
            }
        }

        // Titlebar & Tab strip interactions
        if self.tabbar_visible() && x.is_finite() && y.is_finite() && (0.0..TAB_BAR_H).contains(&yf)
        {
            if let Some(hit) = hit_test_titlebar(&self.titlebar_layout, xf, yf) {
                if matches!(kind, Press { button: 274, .. }) {
                    if let TitlebarHit::Tab(idx) = hit {
                        self.close_tab(idx);
                        return true;
                    }
                }
                if matches!(kind, Press { button: 273, .. }) {
                    match hit {
                        TitlebarHit::Tab(idx) => {
                            self.open_tab_context_menu(idx, xf, yf);
                            return true;
                        }
                        TitlebarHit::DragArea => {
                            self.pending_window_cmd =
                                Some(WindowCommand::ShowWindowMenu(xf as i32, yf as i32));
                            return true;
                        }
                        _ => {}
                    }
                }
                if matches!(kind, Press { button: 272, .. }) {
                    let now = Instant::now();
                    let is_double = self.last_titlebar_click.is_some_and(|(t, prev)| {
                        prev == hit && now.duration_since(t) <= Duration::from_millis(400)
                    });
                    self.last_titlebar_click = Some((now, hit));

                    match hit {
                        TitlebarHit::Minimize => {
                            self.pending_window_cmd = Some(WindowCommand::Minimize);
                            return true;
                        }
                        TitlebarHit::Maximize => {
                            self.pending_window_cmd = Some(WindowCommand::ToggleMaximize);
                            return true;
                        }
                        TitlebarHit::CloseWindow => {
                            self.closed = true;
                            return true;
                        }
                        TitlebarHit::NewTabPlus => {
                            self.new_tab();
                            return true;
                        }
                        TitlebarHit::NewTabDropdown => {
                            self.open_new_tab_dropdown();
                            return true;
                        }
                        TitlebarHit::TabClose(idx) => {
                            self.close_tab(idx);
                            return true;
                        }
                        TitlebarHit::Tab(idx) => {
                            if is_double && !self.tabs[idx].is_settings {
                                let initial = InlineStr::from_str_truncate(self.tabs[idx].title());
                                self.rename_cursor = initial.as_str().chars().count();
                                self.rename_initial = initial;
                                self.renaming_tab = Some((idx, initial));
                                self.rename_selected = false;
                                self.reset_cursor_blink();
                            } else {
                                self.switch_tab(idx);
                                self.dragging_tab = Some((idx, xf));
                            }
                            return true;
                        }
                        TitlebarHit::DragArea => {
                            if is_double {
                                self.pending_window_cmd = Some(WindowCommand::ToggleMaximize);
                            } else {
                                self.pending_window_cmd = Some(WindowCommand::StartMove);
                            }
                            return true;
                        }
                    }
                }
            }
        }

        if self.active_tab_ref().is_settings {
            return true;
        }

        // Active pane SearchBoxControl interactions
        if self.active_pane().search.active && x.is_finite() && y.is_finite() {
            let s_layout = compute_search_box_layout(self.active_pane().rect);
            if let Some(hit) = hit_test_search_box(&s_layout, xf, yf) {
                if matches!(kind, Press { button: 272, .. }) {
                    let pane = self.active_pane_mut();
                    match hit {
                        SearchHit::Prev => {
                            if let Some(m) = pane.search.step_older() {
                                pane.scroll_to_abs_row(m.start_abs_row);
                            }
                        }
                        SearchHit::Next => {
                            if let Some(m) = pane.search.step_newer() {
                                pane.scroll_to_abs_row(m.start_abs_row);
                            }
                        }
                        SearchHit::Case => {
                            pane.search.case_sensitive = !pane.search.case_sensitive;
                            pane.rebuild_search_and_jump();
                        }
                        SearchHit::Regex => {
                            pane.search.regex_mode = !pane.search.regex_mode;
                            pane.rebuild_search_and_jump();
                        }
                        SearchHit::Close => {
                            pane.search.close();
                        }
                        SearchHit::Input | SearchHit::Box => {}
                    }
                }
                return true;
            }
        }

        if matches!(kind, Press { button: 272, .. }) && x.is_finite() && y.is_finite() {
            if let Some(div) = self.active_tab_ref().divider_at(xf, yf) {
                self.dragging_divider = Some(div);
                return true;
            }
            if let Some(pane_id) = self.active_tab_ref().pane_at(xf, yf) {
                if pane_id != self.active_tab_ref().active_pane {
                    self.active_tab_mut().active_pane = pane_id;
                    self.reset_cursor_blink();
                    self.sync_title();
                }
                let pane_rect = self.active_pane().rect;
                let sb_len = self.active_pane().parser.screen().scrollback_len();
                if sb_len > 0 && xf >= pane_rect.right() - SCROLLBAR_W {
                    let track = UiRect::new(
                        pane_rect.right() - SCROLLBAR_W,
                        pane_rect.y + 2.0,
                        SCROLLBAR_W - 2.0,
                        (pane_rect.h - 4.0).max(16.0),
                    );
                    let frac = ((yf - track.y) / track.h.max(1.0)).clamp(0.0, 1.0);
                    let target_sb = ((1.0 - frac) * sb_len as f32).round() as usize;
                    let pane = self.active_pane_mut();
                    pane.parser.screen_mut().set_scrollback(target_sb);
                    pane.rebuild_links();
                    self.scrollbar_drag = Some((pane_id, track));
                    return true;
                }
            }
        }

        // Right-click in terminal viewport opens context menu when app doesn't capture mouse (or Shift held).
        if matches!(kind, Press { button: 273, .. }) && x.is_finite() && y.is_finite() {
            let capture = self.active_pane().parser.screen().mouse_protocol_mode()
                != vt100::MouseProtocolMode::None;
            if !capture || input.mod_shift {
                self.open_viewport_context_menu(xf, yf);
                return true;
            }
        }

        let was_selecting = self.active_pane().mouse.selecting;
        let mut notice = std::mem::take(&mut self.notice);
        let mut open = self.pending_open.take();
        let active_tab = self.active_tab;
        let pane_dirty = self.tabs[active_tab].active_pane_mut().handle_pointer(
            position,
            kind,
            input,
            &self.appearance,
            &mut open,
            &mut notice,
        );
        self.pending_open = open;
        self.notice = notice;
        if was_selecting
            && matches!(kind, Release { button: 272, .. })
            && self.settings.copy_on_select
        {
            self.copy_pending = true;
        }
        pane_dirty || matches!(kind, Motion { .. }) && yf < TAB_BAR_H
    }
}

impl XdgAppHandler for Terminal {
    fn uses_window_material(&self) -> bool {
        true
    }
    fn set_waker(&mut self, waker: WakeHandle) {
        for tab in &mut self.tabs {
            for pane in &mut tab.panes {
                if let Some(session) = &mut pane.session {
                    session.start_reader(waker.clone());
                }
            }
        }
        self.launcher = Some(Launcher::new(waker.clone()));
        self.waker = Some(waker);
    }

    fn take_title_update(&mut self) -> Option<InlineStr<128>> {
        self.pending_title.take()
    }

    fn on_window_state(&mut self, maximized: bool, client_decorations: bool) {
        self.csd_maximized = maximized;
        self.client_decorations = client_decorations;
    }

    fn take_window_command(&mut self) -> Option<WindowCommand> {
        self.pending_window_cmd.take()
    }

    fn desired_cursor(&self) -> CursorIcon {
        self.cursor_icon
    }

    fn on_focus_change(&mut self, focused: bool) -> bool {
        self.focused = focused;
        if !focused {
            self.commit_rename();
            self.ime.compose.clear();
            self.ime.ime_preedit = Default::default();
            for tab in &mut self.tabs {
                for pane in &mut tab.panes {
                    pane.mouse.autoscroll = None;
                }
            }
        }
        self.reset_cursor_blink();
        let mut notice = std::mem::take(&mut self.notice);
        let lang = self.appearance.language;
        let pane = self.active_pane_mut();
        if pane.parser.screen().focus_reporting() {
            pane.send(
                Input::Bytes(InlineStr::from_str_truncate(if focused {
                    "\x1b[I"
                } else {
                    "\x1b[O"
                })),
                lang,
                &mut notice,
            );
            pane.flush_input();
        }
        self.notice = notice;
        true
    }

    fn wants_text_input(&self) -> bool {
        true
    }

    fn ime_cursor_rect(&self) -> Option<UiRect> {
        let pane = self.active_pane();
        if pane.search.active {
            let s = compute_search_box_layout(pane.rect);
            return Some(s.input);
        }
        let (row, col) = pane.parser.screen().cursor_position();
        let cw = self.appearance.cell_width();
        let ch = self.appearance.cell_height();
        Some(UiRect::new(
            pane.rect.x + PANE_PAD_X + f32::from(col.min(pane.cols.saturating_sub(1))) * cw,
            pane.rect.y + PANE_PAD_Y + f32::from(row.min(pane.rows.saturating_sub(1))) * ch,
            cw,
            ch,
        ))
    }

    fn on_ime_event(&mut self, event: &ImeEvent) -> bool {
        if !event.commit.is_empty() || !event.preedit.text.is_empty() {
            self.ime.compose.clear();
        }
        if !event.commit.is_empty() {
            let mut notice = std::mem::take(&mut self.notice);
            let lang = self.appearance.language;
            let pane = self.active_pane_mut();
            if pane.search.active {
                pane.search.query.push_str_truncate(event.commit.as_str());
                pane.rebuild_search_and_jump();
            } else {
                if pane.parser.screen().scrollback() != 0 {
                    pane.parser.screen_mut().set_scrollback(0);
                    pane.rebuild_links();
                }
                pane.selection = None;
                pane.send(Input::ImeCommit(event.commit), lang, &mut notice);
            }
            self.notice = notice;
            self.reset_cursor_blink();
        }
        self.ime.ime_preedit = event.preedit.clone();
        true
    }

    fn next_timer_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        let scroll_due = self.active_pane().mouse.autoscroll.map(|(_, _, d)| d);
        let blink_due = if self.blink_enabled() {
            self.cursor_blink_deadline
        } else {
            None
        };
        let dropdown_due = self
            .active_tab_ref()
            .settings_ui
            .as_ref()
            .and_then(SettingsUiState::dropdown_next_frame);
        let terminal_due = match (scroll_due, blink_due) {
            (Some(a), Some(b)) => Some(a.min(b).saturating_duration_since(now)),
            (Some(a), None) | (None, Some(a)) => Some(a.saturating_duration_since(now)),
            (None, None) => None,
        };
        terminal_due.into_iter().chain(dropdown_due).min()
    }

    fn on_timer_ready(&mut self) -> bool {
        let now = Instant::now();
        let mut redraw = self
            .active_tab_ref()
            .settings_ui
            .as_ref()
            .and_then(SettingsUiState::dropdown_next_frame)
            .is_some();
        {
            let pane = self.active_pane_mut();
            if let Some((dir, interval, deadline)) = pane.mouse.autoscroll {
                if now >= deadline {
                    pane.scroll(dir);
                    let edge_row = if dir > 0 {
                        0
                    } else {
                        pane.rows.saturating_sub(1)
                    };
                    let abs_pt = pane.viewport_to_abs((edge_row, pane.mouse.last_drag_col));
                    let cols = pane.cols;
                    let screen = pane.parser.screen();
                    if let Some(sel) = &mut pane.selection {
                        sel.extend(screen, abs_pt, cols);
                    }
                    pane.mouse.autoscroll = Some((dir, interval, now + interval));
                    redraw = true;
                }
            }
        }
        if self.blink_enabled() {
            if let Some(deadline) = self.cursor_blink_deadline {
                if now >= deadline {
                    self.cursor_blink_on = !self.cursor_blink_on;
                    self.cursor_blink_deadline = Some(
                        now + Duration::from_millis(u64::from(self.appearance.cursor_blink_ms)),
                    );
                    redraw = true;
                }
            }
        }
        redraw
    }

    fn keyboard_event(&mut self, event: &KeyEvent, input: &InputState) -> bool {
        if self
            .active_tab_ref()
            .settings_ui
            .as_ref()
            .is_some_and(SettingsUiState::dropdown_open)
        {
            // Let core-ui accumulate navigation keys for the settings popup.
            return false;
        }
        if self.about_open {
            if event.keysym == Keysym::Escape || event.keysym == Keysym::Return {
                self.about_open = false;
            }
            return true;
        }

        if let Some((tab_idx, buf)) = self.renaming_tab.take() {
            let mut chars: Vec<char> = buf.as_str().chars().collect();
            let mut cur = self.rename_cursor.min(chars.len());
            let select_key = input.mod_ctrl
                && !input.mod_alt
                && event
                    .keysym
                    .key_char()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&'a') || c.eq_ignore_ascii_case(&'e'));
            let mut commit = false;
            let mut cancel = false;
            if select_key {
                self.rename_selected = true;
                cur = chars.len();
            } else {
                match event.keysym {
                    Keysym::Escape => cancel = true,
                    Keysym::Return | Keysym::KP_Enter => commit = true,
                    Keysym::Left => {
                        cur = if self.rename_selected {
                            0
                        } else {
                            cur.saturating_sub(1)
                        };
                        self.rename_selected = false;
                    }
                    Keysym::Right => {
                        cur = if self.rename_selected {
                            chars.len()
                        } else {
                            (cur + 1).min(chars.len())
                        };
                        self.rename_selected = false;
                    }
                    Keysym::Home => {
                        cur = 0;
                        self.rename_selected = false;
                    }
                    Keysym::End => {
                        cur = chars.len();
                        self.rename_selected = false;
                    }
                    Keysym::BackSpace => {
                        if self.rename_selected {
                            chars.clear();
                            cur = 0;
                            self.rename_selected = false;
                        } else if cur > 0 {
                            chars.remove(cur - 1);
                            cur -= 1;
                        }
                    }
                    Keysym::Delete => {
                        if self.rename_selected {
                            chars.clear();
                            cur = 0;
                            self.rename_selected = false;
                        } else if cur < chars.len() {
                            chars.remove(cur);
                        }
                    }
                    _ => {
                        if !input.mod_ctrl && !input.mod_alt && !input.mod_super {
                            if let Some(v) = &event.utf8 {
                                let typed: Vec<char> =
                                    v.chars().filter(|c| !c.is_control()).collect();
                                if !typed.is_empty() {
                                    if self.rename_selected {
                                        chars.clear();
                                        cur = 0;
                                        self.rename_selected = false;
                                    }
                                    for ch in typed {
                                        if chars.len() < 60 {
                                            chars.insert(cur, ch);
                                            cur += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if commit {
                let text: String = chars.iter().collect();
                if let Some(tab) = self.tabs.get_mut(tab_idx) {
                    tab.custom_title = if text.is_empty() {
                        None
                    } else {
                        Some(InlineStr::from_str_truncate(&text))
                    };
                }
                self.rename_selected = false;
                self.sync_title();
            } else if cancel {
                self.rename_selected = false;
            } else {
                let text: String = chars.iter().collect();
                self.rename_cursor = cur;
                self.renaming_tab = Some((tab_idx, InlineStr::from_str_truncate(&text)));
                self.reset_cursor_blink();
            }
            return true;
        }

        if self.palette_state.open {
            match event.keysym {
                Keysym::Escape => {
                    self.palette_state.close();
                    return true;
                }
                Keysym::Return | Keysym::KP_Enter => {
                    if let Some(act) = self.palette_state.execute_selected() {
                        self.execute_action(act);
                    }
                    return true;
                }
                Keysym::Up => {
                    self.palette_state.move_selection(-1);
                    return true;
                }
                Keysym::Down => {
                    self.palette_state.move_selection(1);
                    return true;
                }
                Keysym::Prior => {
                    self.palette_state.move_selection(-5);
                    return true;
                }
                Keysym::Next => {
                    self.palette_state.move_selection(5);
                    return true;
                }
                Keysym::BackSpace => {
                    self.palette_state.query.pop_char();
                    self.palette_state.refilter();
                    return true;
                }
                _ => {
                    if !input.mod_ctrl && !input.mod_alt && !input.mod_super {
                        if let Some(v) = &event.utf8 {
                            let mut changed = false;
                            for ch in v.chars().filter(|c| !c.is_control()) {
                                if self.palette_state.query.push_char(ch) {
                                    changed = true;
                                }
                            }
                            if changed {
                                self.palette_state.refilter();
                            }
                        }
                    }
                    return true;
                }
            }
        }

        if let Some(action) = self.appearance.shortcuts.action(event.keysym, input) {
            let search_scroll = self.active_pane().search.active
                && matches!(action, MenuAction::ScrollUp | MenuAction::ScrollDown);
            if !search_scroll && self.execute_action(action) {
                return true;
            }
        }

        if self.active_tab_ref().is_settings {
            return true;
        }

        if self.active_pane().search.active {
            if event.keysym == Keysym::Escape {
                self.active_pane_mut().search.close();
                self.ime.compose.clear();
                return true;
            }
            if matches!(event.keysym, Keysym::Return | Keysym::KP_Enter | Keysym::F3) {
                let pane = self.active_pane_mut();
                let found = if input.mod_shift {
                    pane.search.step_newer()
                } else {
                    pane.search.step_older()
                };
                if let Some(m) = found {
                    pane.scroll_to_abs_row(m.start_abs_row);
                }
                return true;
            }
            if event.keysym == Keysym::Up {
                let pane = self.active_pane_mut();
                if let Some(m) = pane.search.step_older() {
                    pane.scroll_to_abs_row(m.start_abs_row);
                }
                return true;
            }
            if event.keysym == Keysym::Down {
                let pane = self.active_pane_mut();
                if let Some(m) = pane.search.step_newer() {
                    pane.scroll_to_abs_row(m.start_abs_row);
                }
                return true;
            }
            if input.mod_alt
                && event
                    .keysym
                    .key_char()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&'c'))
            {
                let pane = self.active_pane_mut();
                pane.search.case_sensitive = !pane.search.case_sensitive;
                pane.rebuild_search_and_jump();
                return true;
            }
            if input.mod_alt
                && event
                    .keysym
                    .key_char()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&'r'))
            {
                let pane = self.active_pane_mut();
                pane.search.regex_mode = !pane.search.regex_mode;
                pane.rebuild_search_and_jump();
                return true;
            }
            match self.ime.compose.handle_key(event, input) {
                ComposeOutcome::Swallowed => return true,
                ComposeOutcome::Composed(text) => {
                    let pane = self.active_pane_mut();
                    pane.search.query.push_str_truncate(text.as_str());
                    pane.rebuild_search_and_jump();
                    return true;
                }
                ComposeOutcome::PassThrough => {}
            }
            if event.keysym == Keysym::BackSpace {
                let pane = self.active_pane_mut();
                pane.search.query.pop_char();
                pane.rebuild_search_and_jump();
                return true;
            }
            if !input.mod_ctrl && !input.mod_alt && !input.mod_super {
                if let Some(value) = &event.utf8 {
                    let pane = self.active_pane_mut();
                    let mut appended = false;
                    for ch in value.chars().filter(|c| !c.is_control()) {
                        if pane.search.query.push_char(ch) {
                            appended = true;
                        }
                    }
                    if appended {
                        pane.rebuild_search_and_jump();
                    }
                }
            }
            return true;
        }

        if self.settings.ctrl_copy_paste
            && input.mod_ctrl
            && !input.mod_shift
            && !input.mod_alt
            && !input.mod_super
        {
            if event
                .keysym
                .key_char()
                .is_some_and(|c| c.eq_ignore_ascii_case(&'c'))
            {
                if !self.active_pane().selection_text().is_empty() {
                    self.execute_action(MenuAction::Copy);
                    return true;
                }
            } else if event
                .keysym
                .key_char()
                .is_some_and(|c| c.eq_ignore_ascii_case(&'v'))
            {
                self.execute_action(MenuAction::Paste);
                return true;
            }
        }

        if input.mod_super {
            return true;
        }
        let mut notice = std::mem::take(&mut self.notice);
        let active_tab = self.active_tab;
        let pane = self.tabs[active_tab].active_pane_mut();
        let bytes = match self.ime.compose.handle_key(event, input) {
            ComposeOutcome::Swallowed => {
                self.notice = notice;
                return true;
            }
            ComposeOutcome::Composed(composed) => InlineStr::from_str_truncate(composed.as_str()),
            ComposeOutcome::PassThrough => {
                if matches!(event.keysym, Keysym::Return | Keysym::KP_Enter)
                    && !input.mod_alt
                    && !input.mod_ctrl
                    && !pane.parser.screen().alternate_screen()
                {
                    pane.parser.screen_mut().mark_input_prompt();
                }
                encode_key(event, input, pane.parser.screen().application_cursor())
            }
        };
        if !bytes.is_empty() {
            if pane.parser.screen().scrollback() != 0 {
                pane.parser.screen_mut().set_scrollback(0);
                pane.rebuild_links();
            }
            pane.selection = None;
            pane.send(Input::Bytes(bytes), self.appearance.language, &mut notice);
            self.notice = notice;
            self.reset_cursor_blink();
        } else {
            self.notice = notice;
        }
        true
    }

    fn pointer_event(&mut self, event: &PointerEvent, input: &InputState) -> bool {
        self.handle_pointer_position(event.position, &event.kind, input)
    }

    fn on_resize(&mut self, width: u32, height: u32) {
        if self.viewport == (width, height) {
            return;
        }
        self.viewport = (width, height);
        self.relayout_all();
    }

    fn poll_background(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.export_rx {
            match rx.try_recv() {
                Ok(msg) => {
                    if !msg.is_empty() {
                        self.notice = InlineStr::from_str_truncate(&msg);
                    }
                    self.export_rx = None;
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => self.export_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.font_scan_rx {
            match rx.try_recv() {
                Ok(fonts) => {
                    for tab in &mut self.tabs {
                        if let Some(st) = tab.settings_ui.as_mut() {
                            st.set_fonts(fonts.clone());
                        }
                    }
                    self.system_fonts = Some(fonts);
                    self.font_scan_rx = None;
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => self.font_scan_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.reload_appearance {
            self.reload_appearance = false;
            let (settings, err) = WtSettings::load_or_create();
            if let Some(error) = err {
                self.notice = InlineStr::from_str_truncate(&error);
            } else {
                let profile = settings.active_default_profile();
                let appearance = Appearance::from_wt(&settings, &profile, None);
                self.settings = settings;
                self.reset_font_size = appearance.font_size;
                self.apply_appearance(appearance);
            }
            changed = true;
        }
        if let Some(launcher) = &self.launcher {
            if let Some(uri) = self.pending_open.take() {
                if launcher.sender.try_send(uri).is_err() {
                    self.notice = InlineStr::from_str_truncate(
                        i18n::strings(self.appearance.language).link_opener_busy,
                    );
                    changed = true;
                }
            }
            while let Ok(error) = launcher.errors.try_recv() {
                self.notice = error;
                changed = true;
            }
        }
        if self.copy_pending {
            self.copy_pending = false;
            let text = self.active_pane().selection_text();
            if !text.is_empty() {
                let mut notice = std::mem::take(&mut self.notice);
                let lang = self.appearance.language;
                self.active_pane_mut()
                    .send(Input::Copy(text), lang, &mut notice);
                self.notice = notice;
            }
        }

        let mut closed_panes: Vec<(usize, u32)> = Vec::new();
        let lang = self.appearance.language;
        for (tab_idx, tab) in self.tabs.iter_mut().enumerate() {
            for pane in &mut tab.panes {
                pane.flush_input();
                let mut pane_changed = false;
                if let Some(session) = &pane.session {
                    for index in 0..16 {
                        match session.output.try_recv() {
                            Ok(output) => {
                                pane.parser.process(&output.bytes[..output.len]);
                                if !pane.mouse.selecting {
                                    pane.selection = None;
                                }
                                pane_changed = true;
                                if index == 15 {
                                    if let Some(waker) = &self.waker {
                                        waker.wake();
                                    }
                                }
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                pane.closed = true;
                                pane_changed = true;
                                break;
                            }
                        }
                    }
                    while let Ok(error) = session.errors.try_recv() {
                        self.notice = error;
                        changed = true;
                    }
                }
                if pane_changed {
                    pane.rebuild_links();
                    if pane.search.active {
                        pane.search.rebuild(pane.parser.screen());
                    }
                    changed = true;
                }
                let osc52 = pane.parser.callbacks_mut().osc52_copy.take();
                if let Some(copied) = osc52 {
                    pane.send(Input::Copy(copied), lang, &mut self.notice);
                }
                let reply = pane.parser.callbacks().reply;
                if !reply.is_empty() {
                    pane.send(Input::Bytes(reply), lang, &mut self.notice);
                    pane.parser.callbacks_mut().reply.clear();
                }
                pane.flush_input();
                if pane.closed {
                    closed_panes.push((tab_idx, pane.id));
                }
            }
        }

        for (tab_idx, pane_id) in closed_panes.into_iter().rev() {
            self.close_pane_by_id(tab_idx, pane_id);
            changed = true;
        }
        if !self.closed {
            if self.blink_enabled() != self.cursor_blink_deadline.is_some() {
                self.reset_cursor_blink();
                changed = true;
            }
            self.sync_title();
        }
        changed
    }

    fn motion_redraw(&self, _: (f32, f32), _: (f32, f32)) -> bool {
        self.active_pane().selection.is_some()
            || self.dragging_divider.is_some()
            || self.dragging_tab.is_some()
            || self.scrollbar_drag.is_some()
            || self.flyout.is_some()
            || self.palette_state.open
            || self.color_picker.is_some()
            || self.about_open
            || self.active_tab_ref().is_settings
            || self.tabbar_visible()
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if self.closed {
            return false;
        }
        let is_dark = self.settings.theme.is_dark(theme.is_dark);
        self.active_palette_dark = is_dark;
        let palette = WtPalette::new(is_dark);
        let default_bg = self.effective_background_color();
        canvas.clear(default_bg);

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let active_tab = self.active_tab.min(self.tabs.len().saturating_sub(1));
        let blink_enabled = self.blink_enabled();
        let cursor_blink_on = self.cursor_blink_on;
        let focused = self.focused;
        let ui_blocked = self.palette_state.open
            || self.flyout.is_some()
            || self.color_picker.is_some()
            || self.about_open;

        let mut settings_action = SettingsAction::None;
        let content_area = self.content_area();
        if self.tabs[active_tab].is_settings {
            let lang = self.settings.language;
            if let Some(ref mut st) = self.tabs[active_tab].settings_ui {
                settings_action = draw_settings_tab(
                    canvas,
                    text,
                    &palette,
                    st,
                    content_area,
                    input,
                    lang,
                    ui_blocked,
                    bump,
                );
            }
        } else {
            let tab = &self.tabs[active_tab];
            let multi_pane = tab.panes.len() > 1;
            let active_id = tab.active_pane;
            for pane in &tab.panes {
                Self::render_pane(
                    pane,
                    pane.id == active_id,
                    multi_pane,
                    focused,
                    blink_enabled,
                    cursor_blink_on,
                    default_bg,
                    &self.appearance,
                    &palette,
                    text,
                    &mut self.terminal_text,
                    &self.ime,
                    canvas,
                    input,
                    bump,
                );
            }
            for div in &tab.dividers[..tab.divider_count] {
                canvas.fill_rect(div.rect, palette.tab_border);
            }
        }

        match settings_action {
            SettingsAction::Save => {
                if let Some(st) = self.tabs[active_tab].settings_ui.as_mut() {
                    st.dirty = false;
                    let saved = st.draft.clone();
                    if let Err(err) = saved.save() {
                        self.notice = InlineStr::from_str_truncate(&err);
                    } else {
                        let profile = saved.active_default_profile();
                        let appearance = Appearance::from_wt(&saved, &profile, None);
                        self.settings = saved;
                        self.reset_font_size = appearance.font_size;
                        self.apply_appearance(appearance);
                    }
                }
            }
            SettingsAction::Discard => {
                if let Some(st) = self.tabs[active_tab].settings_ui.as_mut() {
                    st.draft = self.settings.clone();
                    st.dirty = false;
                }
            }
            SettingsAction::OpenJson => {
                self.execute_action(MenuAction::OpenSettingsJson);
            }
            SettingsAction::None => {}
        }

        if self.tabbar_visible() {
            let mut titles = [""; MAX_TABS];
            let count = self.tabs.len().min(MAX_TABS);
            let lang = self.settings.language;
            for (dst, tab) in titles.iter_mut().zip(self.tabs.iter()).take(count) {
                *dst = tab.display_title(lang);
            }
            let layout = compute_titlebar_layout(
                w,
                count,
                self.client_decorations,
                self.settings.tab_width_mode,
                &titles[..count],
            );
            self.titlebar_layout = layout;
            let mut items_vec = core_arena::ArenaVec::with_capacity_in(count, bump);
            for (idx, tab) in self.tabs.iter().take(count).enumerate() {
                let (renaming, rename_text) = match &self.renaming_tab {
                    Some((r_idx, r_buf)) if *r_idx == idx => (true, r_buf.as_str()),
                    _ => (false, ""),
                };
                items_vec.push(chrome::TabDrawItem {
                    title: tab.display_title(lang),
                    icon: if tab.is_settings {
                        None
                    } else {
                        Some(tab.icon)
                    },
                    is_settings: tab.is_settings,
                    active: idx == active_tab,
                    tab_color: tab.tab_color,
                    progress: if tab.is_settings {
                        ProgressState::Hidden
                    } else {
                        tab.active_pane_ref().parser.callbacks().progress
                    },
                    renaming,
                    rename_text,
                    rename_selected: self.rename_selected,
                    rename_cursor: self.rename_cursor,
                    rename_caret_on: self.cursor_blink_on,
                });
            }
            let active_content_bg = if self.tabs[active_tab].is_settings {
                palette.settings_bg
            } else {
                ColorRgba::rgb(default_bg.r, default_bg.g, default_bg.b)
            };
            let _ = draw_titlebar(
                canvas,
                text,
                &palette,
                &layout,
                items_vec.as_slice(),
                active_content_bg,
                input,
                w,
                self.csd_maximized,
                self.client_decorations,
                self.flyout.is_some(),
                ui_blocked,
            );
        }

        if self.palette_state.open {
            let _ = draw_command_palette(
                canvas,
                text,
                &palette,
                &self.palette_state,
                input,
                w,
                h,
                self.settings.language,
            );
        }

        if let Some((f_rect, ref items)) = self.flyout {
            draw_flyout_menu(canvas, text, &palette, f_rect, items, input);
        }

        if let Some((tab_idx, cp_rect)) = self.color_picker {
            let cur = self.tabs.get(tab_idx).and_then(|t| t.tab_color);
            draw_color_picker(
                canvas,
                text,
                &palette,
                cp_rect,
                cur,
                input,
                self.settings.language,
            );
        }

        if self.about_open
            && draw_about_dialog(canvas, text, &palette, w, h, input, self.settings.language)
        {
            self.about_open = false;
        }

        if !self.notice.is_empty() {
            let nw = 360.0_f32.min(w - 32.0);
            let nr = UiRect::new((w - nw) * 0.5, h - 38.0, nw, 28.0);
            canvas.fill_rounded_rect(nr, 6.0, palette.flyout_bg);
            canvas.stroke_rounded_rect(nr, 6.0, 1.0, palette.flyout_border);
            let ntxt_r = UiRect::new(nr.x + 10.0, nr.y, nr.w - 20.0, nr.h);
            canvas.draw_text_aligned_clipped(
                text,
                self.notice.as_str(),
                ntxt_r,
                ntxt_r,
                palette.text_primary,
                12.0,
                16.0,
                TextAlign::Center,
            );
        }

        if !self.csd_maximized && self.client_decorations {
            apply_rounded_window_corners(canvas, 8.0, palette.tab_border);
        }

        true
    }
}

fn draw_underline(
    canvas: &mut SurfaceCanvas,
    rect: UiRect,
    style: vt100::UnderlineStyle,
    color: ColorRgba,
) {
    let base_y = rect.y + rect.h - 2.0;
    match style {
        vt100::UnderlineStyle::None => {}
        vt100::UnderlineStyle::Single => {
            canvas.fill_rect(UiRect::new(rect.x, base_y, rect.w, 1.0), color);
        }
        vt100::UnderlineStyle::Double => {
            canvas.fill_rect(UiRect::new(rect.x, base_y - 2.0, rect.w, 1.0), color);
            canvas.fill_rect(UiRect::new(rect.x, base_y, rect.w, 1.0), color);
        }
        vt100::UnderlineStyle::Dotted => {
            let x0 = rect.x.round() as i32;
            let w = rect.w.round().max(1.0) as i32;
            for dx in 0..w {
                if (x0 + dx).rem_euclid(2) == 0 {
                    canvas.fill_rect(UiRect::new((x0 + dx) as f32, base_y, 1.0, 1.0), color);
                }
            }
        }
        vt100::UnderlineStyle::Dashed => {
            let x0 = rect.x.round() as i32;
            let w = rect.w.round().max(1.0) as i32;
            for dx in 0..w {
                if (x0 + dx).rem_euclid(6) < 4 {
                    canvas.fill_rect(UiRect::new((x0 + dx) as f32, base_y, 1.0, 1.0), color);
                }
            }
        }
        vt100::UnderlineStyle::Curly => {
            let x0 = rect.x.round() as i32;
            let w = rect.w.round().max(1.0) as i32;
            for dx in 0..w {
                let dy = match (x0 + dx).rem_euclid(6) {
                    0 | 4 => 0.0,
                    1 | 3 => -1.0,
                    2 => -1.5,
                    _ => 0.5,
                };
                canvas.fill_rect(UiRect::new((x0 + dx) as f32, base_y + dy, 1.0, 1.0), color);
            }
        }
    }
}

fn self_test() {
    let mut app = Terminal::new(None);
    app.new_tab();
    app.split_active(SplitAxis::Vertical);
    {
        let pane = app.active_pane_mut();
        pane.parser.process(
            b"ArenaDE rx-terminal\r\n\x1b[32mANSI OK\x1b[0m \x1b[4:3m\x1b[58;5;196mcurly\x1b[0m \x1b[9mstrike\x1b[0m \x1b[2mdim\x1b[0m\r\nhttps://example.org/\r\n\x1b]8;;https://destination.test/\x07OSC 8 label\x1b]8;;\x07",
        );
        pane.rebuild_links();
        pane.hover = Some((3, 0));
        pane.search.active = true;
        pane.search.query = InlineStr::from_str_truncate("ANSI");
        pane.search.rebuild(pane.parser.screen());
        pane.selection = Some(Selection::block(AbsPoint { row: 0, col: 0 }));
    }
    app.ime.ime_preedit = core_ui::ImePreedit {
        text: InlineStr::from_str_truncate("あ"),
        cursor_begin: 0,
        cursor_end: 3,
    };
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).expect("terminal canvas");
    let mut text = TextEngine::new();
    let theme = Theme::lxqt_dark();
    let input = InputState::new();
    for _ in 0..2 {
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
    }
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    println!("rx-terminal self-test ok");
}

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    SelfTest,
    Help,
    Run {
        cwd: Option<PathBuf>,
        base_command: Option<Vec<String>>,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    UnknownArg(String),
    ExecRequiresProgram,
}

fn parse_cli_args<I>(args: I) -> Result<CliAction, CliError>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut cwd: Option<PathBuf> = None;
    let mut first_arg = true;

    while let Some(arg) = iter.next() {
        if first_arg && arg == "--self-test" {
            return Ok(CliAction::SelfTest);
        }
        first_arg = false;

        match arg.as_str() {
            "--help" | "-h" => return Ok(CliAction::Help),
            "-d" | "--directory" | "--working-directory" | "--cwd" => {
                let Some(dir) = iter.next().filter(|d| !d.is_empty()) else {
                    return Err(CliError::UnknownArg(arg));
                };
                cwd = Some(PathBuf::from(dir));
            }
            "-e" | "--execute" | "--" => {
                let Some(program) = iter.next() else {
                    return Err(CliError::ExecRequiresProgram);
                };
                let mut cmd = vec![program];
                cmd.extend(iter);
                return Ok(CliAction::Run {
                    cwd,
                    base_command: Some(cmd),
                });
            }
            other => {
                if let Some(dir) = other
                    .strip_prefix("--directory=")
                    .or_else(|| other.strip_prefix("--working-directory="))
                    .or_else(|| other.strip_prefix("--cwd="))
                {
                    if dir.is_empty() {
                        return Err(CliError::UnknownArg(arg));
                    }
                    cwd = Some(PathBuf::from(dir));
                } else {
                    return Err(CliError::UnknownArg(arg));
                }
            }
        }
    }

    Ok(CliAction::Run {
        cwd,
        base_command: None,
    })
}

pub fn run_main() {
    let parsed = parse_cli_args(core_arena::applet_args());
    if matches!(parsed, Ok(CliAction::SelfTest)) {
        self_test();
        return;
    }
    let (settings, settings_error) = WtSettings::load_or_create();
    let cli_strings = i18n::strings(settings.language);
    let (cli_cwd, base_command) = match parsed {
        Ok(CliAction::SelfTest) => unreachable!(),
        Ok(CliAction::Help) => {
            println!("{}", cli_strings.help_text);
            return;
        }
        Ok(CliAction::Run { cwd, base_command }) => (cwd, base_command),
        Err(CliError::UnknownArg(other)) => {
            eprintln!("{}: {other}", cli_strings.cli_unknown_arg);
            std::process::exit(2);
        }
        Err(CliError::ExecRequiresProgram) => {
            eprintln!("{}", cli_strings.cli_exec_requires_prog);
            std::process::exit(2);
        }
    };
    let profile = settings.active_default_profile();
    let appearance = Appearance::from_wt(&settings, &profile, None);
    let initial_area = UiRect::new(
        0.0,
        TAB_BAR_H,
        WIDTH as f32,
        (HEIGHT as f32 - TAB_BAR_H).max(32.0),
    );
    let (rows, cols) = appearance.dimensions_in(initial_area, PANE_PAD_X, PANE_PAD_Y);
    let cwd = cli_cwd.or_else(|| profile.resolved_starting_dir());
    let cmd = build_shell_command(
        base_command.as_deref(),
        Some(profile.commandline.as_str()),
        cwd.as_deref(),
        settings.shell_integration,
    );
    let session = match Session::spawn(cmd, appearance.pty_size(rows, cols)) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("{}: {error}", cli_strings.cli_pty_error);
            std::process::exit(1);
        }
    };
    let mut app = Terminal::with_settings(Some(session), settings, base_command);
    if let Some(error) = settings_error {
        app.notice = InlineStr::from_str_truncate(&error);
    }
    let config = XdgWindowConfig {
        title: "rx-terminal",
        app_id: "rx-terminal",
        width: WIDTH,
        height: HEIGHT,
        resizable: true,
    };
    if let Err(error) = run_xdg_app_csd(config, app) {
        eprintln!("rx-terminal: Wayland error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn key(keysym: Keysym, utf8: Option<&str>) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 0,
            keysym,
            utf8: utf8.map(str::to_owned),
        }
    }

    fn output(app: &mut Terminal) -> Vec<u8> {
        let mut bytes = Vec::new();
        while let Some(command) = app.active_pane_mut().pending_input.pop_front() {
            match command {
                Input::Bytes(value) => bytes.extend_from_slice(value.as_str().as_bytes()),
                Input::ImeCommit(value) => bytes.extend_from_slice(value.as_str().as_bytes()),
                Input::LegacyMouse(value) => bytes.extend_from_slice(&value),
                _ => panic!("unexpected clipboard command"),
            }
        }
        bytes
    }

    fn press(button: u32) -> PointerEventKind {
        PointerEventKind::Press {
            time: 0,
            button,
            serial: 0,
        }
    }
    fn release(button: u32) -> PointerEventKind {
        PointerEventKind::Release {
            time: 0,
            button,
            serial: 0,
        }
    }
    fn at_pane(app: &Terminal, row: u16, col: u16) -> (f64, f64) {
        let rect = app.active_pane().rect;
        let cw = app.appearance.cell_width();
        let ch = app.appearance.cell_height();
        (
            f64::from(rect.x + PANE_PAD_X + f32::from(col) * cw + 2.0),
            f64::from(rect.y + PANE_PAD_Y + f32::from(row) * ch + 2.0),
        )
    }

    #[test]
    fn unicode_graphemes_keep_the_next_character_on_its_grid_column() {
        for (cluster, width) in [
            ("é", 1),
            ("界", 2),
            ("👍🏽", 2),
            ("👨‍👩‍👧‍👦", 2),
            ("🇵🇾", 2),
            ("1️⃣", 2),
        ] {
            let mut parser = vt100::Parser::new(nz(3), nz(16), 0);
            for byte in cluster.bytes() {
                parser.process(&[byte]);
            }
            parser.process(b"X");
            assert_eq!(parser.screen().cell(0, 0).unwrap().contents(), cluster);
            assert_eq!(parser.screen().cell(0, width).unwrap().contents(), "X");
        }
    }

    #[test]
    fn a_widening_link_keeps_its_destination_when_wrapped() {
        let mut app = Terminal::new(None);
        app.active_pane_mut().parser.set_size(nz(3), nz(4));
        app.active_pane_mut()
            .parser
            .process(b"abc\x1b]8;;https://example.org/\x07");
        app.active_pane_mut().parser.process("❤️".as_bytes());
        assert_eq!(
            app.active_pane()
                .parser
                .screen()
                .cell(1, 0)
                .unwrap()
                .contents(),
            "❤️"
        );
        assert_eq!(
            app.active_pane().link_at((1, 0)),
            Some("https://example.org/")
        );
        app.active_pane_mut().parser.process(b"\x1b[3;4H");
        app.active_pane_mut().parser.process("❤️".as_bytes());
        assert_eq!(
            app.active_pane()
                .parser
                .screen()
                .cell(2, 0)
                .unwrap()
                .contents(),
            "❤️"
        );
        assert_eq!(
            app.active_pane().link_at((2, 0)),
            Some("https://example.org/")
        );
    }

    #[test]
    fn sgr_mouse_preserves_press_drag_release_order_and_modifiers() {
        let mut app = Terminal::new(None);
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?1002h\x1b[?1006h");
        let input = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        let p1 = at_pane(&app, 1, 2);
        let p2 = at_pane(&app, 2, 3);
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        let pane = app.active_pane_mut();
        pane.handle_pointer(p1, &press(272), &input, &app_cfg, &mut open, &mut notice);
        pane.handle_pointer(
            p1,
            &PointerEventKind::Motion { time: 1 },
            &input,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p2,
            &PointerEventKind::Motion { time: 2 },
            &input,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p2,
            &PointerEventKind::Motion { time: 3 },
            &input,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(p2, &release(272), &input, &app_cfg, &mut open, &mut notice);
        assert_eq!(output(&mut app), b"\x1b[<16;3;2M\x1b[<48;4;3M\x1b[<16;4;3m");
        assert!(app.active_pane().selection.is_none());
        assert_eq!(app.active_pane().mouse.reported, 0);
    }

    #[test]
    fn legacy_and_utf8_mouse_encoding_do_not_corrupt_high_coordinates() {
        let Some(Input::LegacyMouse(bytes)) = encode_mouse(
            vt100::MouseProtocolEncoding::Default,
            (0, 100),
            (1, 1),
            2,
            false,
        ) else {
            panic!("legacy report");
        };
        assert_eq!(bytes, [27, b'[', b'M', 34, 133, 33]);
        assert!(encode_mouse(
            vt100::MouseProtocolEncoding::Default,
            (0, 223),
            (1, 1),
            0,
            false
        )
        .is_none());
        let Some(Input::Bytes(bytes)) = encode_mouse(
            vt100::MouseProtocolEncoding::Utf8,
            (0, 100),
            (1, 1),
            0,
            false,
        ) else {
            panic!("UTF-8 report");
        };
        assert_eq!(bytes.as_str(), "\x1b[M \u{85}!");
        let Some(Input::LegacyMouse(bytes)) = encode_mouse(
            vt100::MouseProtocolEncoding::Default,
            (0, 0),
            (1, 1),
            16,
            true,
        ) else {
            panic!("legacy release");
        };
        assert_eq!(bytes, [27, b'[', b'M', 51, 33, 33]);
        let Some(Input::Bytes(bytes)) = encode_mouse(
            vt100::MouseProtocolEncoding::SgrPixels,
            (0, 0),
            (19, 43),
            0,
            false,
        ) else {
            panic!("SgrPixels report");
        };
        assert_eq!(bytes.as_str(), "\x1b[<0;19;43M");
    }

    #[test]
    fn x10_only_reports_presses_and_any_motion_reports_hover() {
        let mut app = Terminal::new(None);
        let p0 = at_pane(&app, 0, 0);
        let p1 = at_pane(&app, 1, 1);
        let p2 = at_pane(&app, 1, 2);
        app.active_pane_mut().parser.process(b"\x1b[?9h");
        let input = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        app.active_pane_mut().handle_pointer(
            p0,
            &press(274),
            &input,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            p1,
            &release(274),
            &input,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), [27, b'[', b'M', 33, 33, 33]);
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?9l\x1b[?1003h\x1b[?1006h");
        app.active_pane_mut().handle_pointer(
            p2,
            &PointerEventKind::Motion { time: 0 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), b"\x1b[<35;3;2M");
    }

    #[test]
    fn shift_selection_is_local_for_the_entire_drag_and_release_outside_is_safe() {
        let mut app = Terminal::new(None);
        let p0 = at_pane(&app, 0, 0);
        let p1 = at_pane(&app, 1, 2);
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?1002h\x1b[?1006h");
        let shifted = InputState {
            mod_shift: true,
            ..InputState::new()
        };
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        let pane = app.active_pane_mut();
        pane.handle_pointer(p0, &press(272), &shifted, &app_cfg, &mut open, &mut notice);
        pane.handle_pointer(
            p1,
            &PointerEventKind::Motion { time: 1 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p1,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(
            pane.selection.map(|s| s.bounds()),
            Some((AbsPoint { row: 0, col: 0 }, AbsPoint { row: 1, col: 2 }))
        );
        assert!(output(&mut app).is_empty());
        let pane = app.active_pane_mut();
        pane.handle_pointer(
            p0,
            &press(273),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            (-50.0, -50.0),
            &release(273),
            &shifted,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), b"\x1b[<2;1;1M\x1b[<6;1;1m");
        let pane = app.active_pane_mut();
        pane.handle_pointer(
            p0,
            &press(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            (f64::NAN, f64::NAN),
            &PointerEventKind::Leave { serial: 0 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), b"\x1b[<0;1;1M\x1b[<0;1;1m");
    }

    #[test]
    fn wheel_accumulates_partial_steps_and_shift_keeps_history_local() {
        use core_ui::wayland::smithay_client_toolkit::seat::pointer::AxisScroll;
        let mut app = Terminal::new(None);
        let p0 = at_pane(&app, 0, 0);
        for _ in 0..100 {
            app.active_pane_mut().parser.process(b"line\r\n");
        }
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?1000h\x1b[?1006h");
        let half_up = PointerEventKind::Axis {
            time: 0,
            horizontal: AxisScroll::default(),
            vertical: AxisScroll {
                value120: -60,
                ..AxisScroll::default()
            },
            source: None,
        };
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        app.active_pane_mut().handle_pointer(
            p0,
            &half_up,
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(output(&mut app).is_empty());
        app.active_pane_mut().handle_pointer(
            p0,
            &half_up,
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), b"\x1b[<64;1;1M");
        let shifted = InputState {
            mod_shift: true,
            ..InputState::new()
        };
        app.active_pane_mut().handle_pointer(
            p0,
            &half_up,
            &shifted,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            p0,
            &half_up,
            &shifted,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(output(&mut app).is_empty());
        assert_eq!(app.active_pane().parser.screen().scrollback(), 1);
        app.active_pane_mut().handle_pointer(
            p0,
            &press(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(output(&mut app).is_empty());
    }

    #[test]
    fn osc8_labels_survive_styles_scroll_history_alternate_screen_and_edits() {
        let mut app = Terminal::new(None);
        app.active_pane_mut()
            .parser
            .process(b"\x1b]8;id=one;https://example.com/path;a=b\x1b");
        app.active_pane_mut()
            .parser
            .process(b"\\la\x1b[0mbel\x1b]8;;\x07 plain");
        app.active_pane_mut().rebuild_links();
        assert_eq!(
            app.active_pane().link_at((0, 0)),
            Some("https://example.com/path;a=b")
        );
        assert_eq!(
            app.active_pane().link_at((0, 4)),
            Some("https://example.com/path;a=b")
        );
        assert!(app.active_pane().link_at((0, 6)).is_none());
        app.active_pane_mut().parser.process(b"\x1b[?1049hALT");
        app.active_pane_mut().rebuild_links();
        assert!(app.active_pane().link_at((0, 0)).is_none());
        app.active_pane_mut().parser.process(b"\x1b[?1049l");
        app.active_pane_mut().rebuild_links();
        assert_eq!(
            app.active_pane().link_at((0, 2)),
            Some("https://example.com/path;a=b")
        );
        app.active_pane_mut().parser.process(b"\r\n");
        let rows = app.active_pane().rows;
        for _ in 0..rows {
            app.active_pane_mut().parser.process(b"line\r\n");
        }
        app.active_pane_mut().scroll(999);
        assert_eq!(
            app.active_pane().link_at((0, 0)),
            Some("https://example.com/path;a=b")
        );
        app.active_pane_mut().parser.screen_mut().set_scrollback(0);
        app.active_pane_mut()
            .parser
            .process(b"\x1b[H\x1b[2J\x1b]8;;https://example.org/\x07old\x1b]8;;\x07\rNEW");
        app.active_pane_mut().rebuild_links();
        assert!(app.active_pane().link_at((0, 0)).is_none());
        app.active_pane_mut()
            .parser
            .process(b"\x1b[H\x1b]8;;https://example.org/\x07wide\x1b]8;;\x07");
        app.on_resize(640, 400);
        assert_eq!(
            app.active_pane().link_at((0, 0)),
            Some("https://example.org/")
        );
        app.active_pane_mut().parser.process(b"\x1b[2J");
        app.active_pane_mut().rebuild_links();
        assert!(app.active_pane().link_at((0, 0)).is_none());
    }

    #[test]
    fn plain_click_opens_the_osc8_destination_and_shift_or_drag_cancels_opening() {
        let mut app = Terminal::new(None);
        let p1 = at_pane(&app, 0, 1);
        let p2 = at_pane(&app, 0, 2);
        app.active_pane_mut()
            .parser
            .process(b"\x1b]8;;https://destination.test/\x07label\x1b]8;;\x07");
        app.active_pane_mut().rebuild_links();
        let control = InputState::new();
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        app.active_pane_mut().handle_pointer(
            p1,
            &press(272),
            &control,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(open.is_none());
        app.active_pane_mut().handle_pointer(
            p1,
            &release(272),
            &control,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(open.take().unwrap().as_str(), "https://destination.test/");
        app.active_pane_mut().handle_pointer(
            p1,
            &press(272),
            &control,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            p2,
            &PointerEventKind::Motion { time: 0 },
            &control,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            p2,
            &release(272),
            &control,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(open.is_none());
        let shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        app.active_pane_mut().handle_pointer(
            p1,
            &press(272),
            &shift,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            p2,
            &release(272),
            &shift,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(open.is_none());
        assert!(app.active_pane().selection.is_some());
        assert!(output(&mut app).is_empty());
    }

    #[test]
    fn malformed_osc8_clears_active_link_and_plain_urls_still_work() {
        let mut app = Terminal::new(None);
        app.active_pane_mut()
            .parser
            .process(b"\x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07 https://example.test/a");
        app.active_pane_mut().rebuild_links();
        assert!(app.active_pane().link_at((0, 0)).is_none());
        assert_eq!(
            app.active_pane().link_at((0, 6)),
            Some("https://example.test/a")
        );
        app.active_pane_mut()
            .parser
            .process(b"\r\n\x1b]8;;https://good.test/\x07A\x1b]8;;https://bad.test/\xff\x07B");
        app.active_pane_mut().rebuild_links();
        assert_eq!(
            app.active_pane().link_at((1, 0)),
            Some("https://good.test/")
        );
        assert!(app.active_pane().link_at((1, 1)).is_none());
    }

    #[test]
    fn custom_shortcuts_replace_defaults_and_survive_theme_changes() {
        let appearance = Appearance::parse(
            "bind.new_tab = Ctrl+F2, Alt+T\nbind.close_tab = Ctrl+Shift+W\nbind.split_vertical = none",
        )
        .unwrap();
        let mut app = Terminal::with_appearance(None, appearance, None);
        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };

        app.keyboard_event(&key(Keysym::F2, None), &ctrl);
        assert_eq!(app.tabs.len(), 2);
        app.keyboard_event(&key(Keysym::T, None), &ctrl_shift);
        assert_eq!(app.tabs.len(), 2);
        app.keyboard_event(&key(Keysym::E, None), &ctrl_shift);
        assert_eq!(app.active_tab_ref().panes.len(), 1);
        app.keyboard_event(&key(Keysym::F6, None), &ctrl_shift);
        app.keyboard_event(&key(Keysym::W, None), &ctrl_shift);
        assert_eq!(app.tabs.len(), 1);
        app.keyboard_event(&key(Keysym::F2, None), &ctrl);
        assert_eq!(app.tabs.len(), 2);
    }

    #[test]
    fn theme_and_kitty_step_zoom_shortcuts_preserve_opacity_and_geometry() {
        let mut app = Terminal::new(None);
        let initial = (app.active_pane().rows, app.active_pane().cols);
        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::KP_Add, None), &ctrl);
        assert_eq!(app.appearance.font_size, 13);
        assert_ne!((app.active_pane().rows, app.active_pane().cols), initial);
        app.keyboard_event(&key(Keysym::KP_Subtract, None), &ctrl);
        assert_eq!(app.appearance.font_size, 11);
        app.keyboard_event(&key(Keysym::plus, Some("+")), &ctrl);
        assert_eq!(app.appearance.font_size, 13);
        app.keyboard_event(&key(Keysym::_0, Some("0")), &ctrl);
        assert_eq!(app.appearance.font_size, 11);
        assert_eq!((app.active_pane().rows, app.active_pane().cols), initial);

        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::F6, None), &ctrl_shift);
        assert_eq!(app.settings.theme, AppTheme::Light);
        assert!((app.appearance.background_opacity - 0.80).abs() < 0.001);
        app.keyboard_event(&key(Keysym::F6, None), &ctrl_shift);
        assert_eq!(app.settings.theme, AppTheme::Dark);
        assert!(output(&mut app).is_empty());
    }

    #[test]
    fn translucency_080_produces_alpha_204_without_double_blending() {
        let mut app = Terminal::new(None);
        let mut canvas = SurfaceCanvas::new(320, 200).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        app.on_resize(320, 200);
        app.active_pane_mut().parser.process(b"hello");
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));

        // Sample an interior empty cell pixel (below menubar and above footer).
        let px_x = 120usize;
        let px_y = 80usize;
        let off = (px_y * 320 + px_x) * 4;
        let alpha = canvas.pixmap().data()[off + 3];
        assert_eq!(alpha, 204);

        app.execute_action(MenuAction::ToggleAcrylic);
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        assert_eq!(canvas.pixmap().data()[off + 3], 255);
    }

    #[test]
    fn tabs_and_splits_manage_focus_layout_and_menu_actions() {
        let mut app = Terminal::new(None);
        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        let alt = InputState {
            mod_alt: true,
            ..InputState::new()
        };
        // Single pane: Alt+Left passes escape sequence through to PTY.
        app.keyboard_event(&key(Keysym::Left, None), &alt);
        assert_eq!(output(&mut app), b"\x1b[1;3D");

        // Vertical & horizontal splits: Alt+Arrows switch pane focus.
        app.keyboard_event(&key(Keysym::E, Some("e")), &ctrl_shift);
        assert_eq!(app.active_tab_ref().panes.len(), 2);
        let right_id = app.active_pane().id;
        assert!(app.keyboard_event(&key(Keysym::Left, None), &alt));
        assert_ne!(app.active_pane().id, right_id);
        assert!(output(&mut app).is_empty());

        app.keyboard_event(&key(Keysym::O, Some("o")), &ctrl_shift);
        assert_eq!(app.active_tab_ref().panes.len(), 3);
        app.keyboard_event(&key(Keysym::W, Some("w")), &ctrl_shift);
        assert_eq!(app.active_tab_ref().panes.len(), 2);

        // Tabs: Ctrl+Shift+T opens tab 2; Alt+1/2 switches; closing tab 2 hides tabbar again.
        app.keyboard_event(&key(Keysym::T, Some("t")), &ctrl_shift);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active_tab, 1);
        app.keyboard_event(&key(Keysym::_1, Some("1")), &alt);
        assert_eq!(app.active_tab, 0);
        app.close_tab(1);
        assert_eq!(app.tabs.len(), 1);

        // New tab dropdown flyout & Command Palette.
        app.open_new_tab_dropdown();
        assert!(app.flyout.is_some());
        app.flyout = None;
        app.execute_action(MenuAction::ToggleCommandPalette);
        assert!(app.palette_state.open);
        app.execute_action(MenuAction::ToggleCommandPalette);
        assert!(!app.palette_state.open);
    }

    #[test]
    fn keyboard_encodes_controls_unicode_and_application_cursor() {
        let mut input = InputState::new();
        assert_eq!(
            encode_key(&key(Keysym::Return, None), &input, false).as_str(),
            "\r"
        );
        assert_eq!(
            encode_key(&key(Keysym::Up, None), &input, true).as_str(),
            "\x1bOA"
        );
        assert_eq!(
            encode_key(&key(Keysym::Up, None), &input, false).as_str(),
            "\x1b[A"
        );
        assert_eq!(
            encode_key(&key(Keysym::a, Some("ñ")), &input, false).as_str(),
            "ñ"
        );
        input.mod_ctrl = true;
        assert_eq!(
            encode_key(&key(Keysym::c, Some("\x03")), &input, false).as_str(),
            "\x03"
        );
        assert_eq!(
            encode_key(&key(Keysym::space, Some(" ")), &input, false).as_str(),
            "\0"
        );
        input.mod_alt = true;
        assert_eq!(
            encode_key(&key(Keysym::Left, None), &input, true).as_str(),
            "\x1b[1;7D"
        );
        input.mod_ctrl = false;
        assert_eq!(
            encode_key(&key(Keysym::a, Some("a")), &input, false).as_str(),
            "\x1ba"
        );
    }

    #[test]
    fn burst_of_keys_keeps_every_byte_and_enter_in_order() {
        let mut app = Terminal::new(None);
        let input = InputState::new();
        for _ in 0..1000 {
            app.keyboard_event(&key(Keysym::a, Some("a")), &input);
        }
        app.keyboard_event(&key(Keysym::Return, None), &input);
        let mut bytes = String::new();
        for command in app.active_pane().pending_input.iter() {
            let Input::Bytes(value) = command else {
                panic!("unexpected clipboard command");
            };
            bytes.push_str(value.as_str());
        }
        assert_eq!(bytes, format!("{}\r", "a".repeat(1000)));
        assert!(app.notice.is_empty());
    }

    #[test]
    fn parser_handles_split_utf8_colors_alternate_screen_and_queries() {
        let mut app = Terminal::new(None);
        app.active_pane_mut().parser.process(b"caf\xc3");
        app.active_pane_mut()
            .parser
            .process(b"\xa9\x1b[31mX\x1b[0m");
        assert!(app
            .active_pane()
            .parser
            .screen()
            .contents()
            .starts_with("caféX"));
        assert_eq!(
            app.active_pane()
                .parser
                .screen()
                .cell(0, 4)
                .unwrap()
                .fgcolor(),
            vt100::Color::Idx(1)
        );
        app.active_pane_mut().parser.process(b"\x1b[6n");
        assert_eq!(
            app.active_pane().parser.callbacks().reply.as_str(),
            "\x1b[1;6R"
        );
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?1049hOTHER\x1b[?1049l");
        assert!(app
            .active_pane()
            .parser
            .screen()
            .contents()
            .starts_with("caféX"));
        assert!(!app.active_pane().parser.screen().alternate_screen());
    }

    #[test]
    fn history_is_bounded_and_selection_preserves_wide_unicode() {
        let mut app = Terminal::with_appearance(
            None,
            Appearance {
                scrollback_lines: HISTORY,
                ..Appearance::default()
            },
            None,
        );
        for _ in 0..HISTORY + 100 {
            app.active_pane_mut().parser.process(b"line\r\n");
        }
        assert!(app.active_pane().parser.screen().scrollback_len() <= HISTORY);
        app.active_pane_mut()
            .parser
            .process("\x1b[2J\x1b[H界 café".as_bytes());
        let pane = app.active_pane_mut();
        let mut sel = Selection::normal(pane.viewport_to_abs((0, 0)));
        sel.extend(
            pane.parser.screen(),
            pane.viewport_to_abs((0, 6)),
            pane.cols,
        );
        pane.selection = Some(sel);
        assert_eq!(pane.selection_text(), "界 café");
        app.on_resize(640, 400);
        assert_eq!(
            app.active_pane().parser.screen().size(),
            (nz(app.active_pane().rows), nz(app.active_pane().cols))
        );
        assert!(app.active_pane().selection.is_none());
    }

    #[test]
    fn pixel_mouse_1016_and_focus_reporting_1004() {
        let mut app = Terminal::new(None);
        app.active_pane_mut()
            .parser
            .process(b"\x1b[?1003h\x1b[?1016h\x1b[?1004h");
        let app_cfg = app.appearance.clone();
        let rect = app.active_pane().rect;
        let mut open = None;
        let mut notice = InlineStr::new();
        app.active_pane_mut().handle_pointer(
            (
                f64::from(rect.x + PANE_PAD_X) + 1.0,
                f64::from(rect.y + PANE_PAD_Y) + 1.0,
            ),
            &PointerEventKind::Motion { time: 1 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        app.active_pane_mut().handle_pointer(
            (
                f64::from(rect.x + PANE_PAD_X) + 4.0,
                f64::from(rect.y + PANE_PAD_Y) + 2.0,
            ),
            &PointerEventKind::Motion { time: 2 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(output(&mut app), b"\x1b[<35;2;2M\x1b[<35;5;3M");

        app.on_focus_change(false);
        app.on_focus_change(true);
        assert_eq!(output(&mut app), b"\x1b[O\x1b[I");
    }

    #[test]
    fn double_triple_alt_click_and_autoscroll_selection() {
        let mut app = Terminal::new(None);
        for n in 0..40 {
            app.active_pane_mut()
                .parser
                .process(format!("row_{n:02} alpha_beta\r\n").as_bytes());
        }
        app.active_pane_mut()
            .parser
            .process(b"\x1b[2J\x1b[Hfirst word_one tail\r\nsecond line");

        let p_word = at_pane(&app, 0, 8);
        let p_tl = at_pane(&app, 0, 1);
        let p_br = at_pane(&app, 1, 3);
        let p_drag = at_pane(&app, 2, 2);
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        let top_y = f64::from(app.active_pane().rect.y + PANE_PAD_Y);
        let left_x = f64::from(app.active_pane().rect.x + PANE_PAD_X);

        let pane = app.active_pane_mut();
        pane.handle_pointer(
            p_word,
            &PointerEventKind::Press {
                time: 100,
                button: 272,
                serial: 0,
            },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p_word,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p_word,
            &PointerEventKind::Press {
                time: 200,
                button: 272,
                serial: 0,
            },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p_word,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(pane.selection_text(), "word_one");

        pane.handle_pointer(
            p_word,
            &PointerEventKind::Press {
                time: 300,
                button: 272,
                serial: 0,
            },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p_word,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert_eq!(pane.selection_text(), "first word_one tail");

        let alt = InputState {
            mod_alt: true,
            ..InputState::new()
        };
        pane.handle_pointer(p_tl, &press(272), &alt, &app_cfg, &mut open, &mut notice);
        pane.handle_pointer(
            p_br,
            &PointerEventKind::Motion { time: 400 },
            &alt,
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(p_br, &release(272), &alt, &app_cfg, &mut open, &mut notice);
        assert_eq!(pane.selection_text(), "irs\neco");

        pane.handle_pointer(
            p_drag,
            &press(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            (left_x + 5.0, top_y - 50.0),
            &PointerEventKind::Motion { time: 500 },
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(pane.mouse.autoscroll.is_some());
        if let Some((dir, interval, _)) = pane.mouse.autoscroll {
            pane.mouse.autoscroll =
                Some((dir, interval, Instant::now() - Duration::from_millis(1)));
        }
        assert!(app.on_timer_ready());
        assert!(app.active_pane().parser.screen().scrollback() > 0);
        let p0 = at_pane(&app, 0, 0);
        app.active_pane_mut().handle_pointer(
            p0,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(app.active_pane().mouse.autoscroll.is_none());
    }

    #[test]
    fn search_and_prompt_navigation_work_across_scrollback() {
        let mut app = Terminal::new(None);
        app.active_pane_mut()
            .parser
            .process(b"\x1b]133;A\x07$ first_cmd\r\nneedle_one\r\n");
        for _ in 0..35 {
            app.active_pane_mut().parser.process(b"filler\r\n");
        }
        app.active_pane_mut()
            .parser
            .process(b"\x1b]133;A\x07$ second_cmd\r\nNEEDLE_two\r\n");
        for _ in 0..30 {
            app.active_pane_mut().parser.process(b"tail\r\n");
        }

        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::F, Some("f")), &ctrl_shift);
        assert!(app.active_pane().search.active);
        for (ks, ch) in [
            (Keysym::n, "n"),
            (Keysym::e, "e"),
            (Keysym::e, "e"),
            (Keysym::d, "d"),
            (Keysym::l, "l"),
            (Keysym::e, "e"),
        ] {
            app.keyboard_event(&key(ks, Some(ch)), &InputState::new());
        }
        assert_eq!(app.active_pane().search.matches.len(), 2);
        app.keyboard_event(&key(Keysym::Return, None), &InputState::new());
        assert!(app.active_pane().parser.screen().scrollback() > 0);
        assert!(output(&mut app).is_empty());

        app.keyboard_event(&key(Keysym::Escape, None), &InputState::new());
        assert!(!app.active_pane().search.active);

        app.active_pane_mut().parser.screen_mut().set_scrollback(0);
        app.keyboard_event(&key(Keysym::Z, Some("z")), &ctrl_shift);
        let sb1 = app.active_pane().parser.screen().scrollback();
        assert!(sb1 > 0);
        app.keyboard_event(&key(Keysym::Z, Some("z")), &ctrl_shift);
        assert!(app.active_pane().parser.screen().scrollback() > sb1);
        app.keyboard_event(&key(Keysym::X, Some("x")), &ctrl_shift);
        assert_eq!(app.active_pane().parser.screen().scrollback(), sb1);
    }

    #[test]
    fn ime_and_dead_keys_commit_to_pty_and_search_with_preedit_rect() {
        let mut app = Terminal::new(None);
        assert!(app.wants_text_input());
        let rect0 = app.ime_cursor_rect().unwrap();
        assert_eq!(rect0.x, app.active_pane().rect.x + PANE_PAD_X);

        app.keyboard_event(&key(Keysym::dead_acute, None), &InputState::new());
        assert_eq!(app.ime.active_preedit().0, "´");
        assert!(output(&mut app).is_empty());
        app.keyboard_event(&key(Keysym::e, Some("e")), &InputState::new());
        assert_eq!(output(&mut app), "é".as_bytes());

        app.keyboard_event(&key(Keysym::dead_acute, None), &InputState::new());
        let mut ev = ImeEvent::default();
        ev.preedit.text = InlineStr::from_str_truncate("nihon");
        app.on_ime_event(&ev);
        assert_eq!(app.ime.active_preedit().0, "nihon");

        ev.preedit = core_ui::ImePreedit::default();
        let commit = "日本".repeat(40);
        ev.commit = InlineStr::from_str_truncate(&commit);
        app.on_ime_event(&ev);
        assert_eq!(output(&mut app), commit.as_bytes());
        assert_eq!(app.ime.active_preedit().0, "");
    }

    #[test]
    fn cursor_shape_and_blink_respect_dec_modes() {
        let mut app = Terminal::new(None);
        assert_eq!(
            app.active_pane().effective_cursor_shape(&app.appearance),
            CursorShape::FilledBox
        );
        app.active_pane_mut().parser.process(b"\x1b[5 q");
        assert_eq!(
            app.active_pane().effective_cursor_shape(&app.appearance),
            CursorShape::Bar
        );
        assert!(app.blink_enabled());
        app.active_pane_mut().parser.process(b"\x1b[2 q");
        assert_eq!(
            app.active_pane().effective_cursor_shape(&app.appearance),
            CursorShape::FilledBox
        );
        assert!(!app.blink_enabled());
        app.active_pane_mut().parser.process(b"\x1b[3 q");
        assert_eq!(
            app.active_pane().effective_cursor_shape(&app.appearance),
            CursorShape::Underscore
        );
        assert!(app.blink_enabled());
        app.active_pane_mut().parser.process(b"\x1b[?12l");
        assert!(!app.blink_enabled());
        assert!(app.poll_background());
        assert!(app.next_timer_timeout().is_none());

        app.active_pane_mut().parser.process(b"\x1b[?12h");
        assert!(app.blink_enabled());
        assert!(app.poll_background());
        assert!(app.next_timer_timeout().is_some());
        assert!(app.cursor_blink_on);
        app.cursor_blink_deadline = Some(Instant::now() - Duration::from_millis(1));
        assert!(app.on_timer_ready());
        assert!(!app.cursor_blink_on);
    }

    #[test]
    fn real_pty_has_controlling_terminal_input_resize_and_clean_exit() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", "test -t 0 && test -t 1 || exit 9; read line; printf '\\nPTY:%s\\n' \"$line\"; stty size"]);
        let mut session = Session::spawn(cmd, pty_size(24, 80)).unwrap();
        session.master.resize(pty_size(30, 100)).unwrap();
        let mut reader = session.reader.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut result = Vec::new();
            let mut bytes = [0; 1024];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                result.extend_from_slice(&bytes[..n]);
            }
            let _ = tx.send(result);
        });
        session
            .input
            .send(Input::Bytes(InlineStr::from_str_truncate("hello\r")))
            .unwrap();
        let output = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("PTY must exit without hanging");
        let output = String::from_utf8_lossy(&output);
        assert!(output.contains("PTY:hello"), "{output}");
        assert!(output.contains("30 100"), "{output}");
        assert!(session.child.wait().unwrap().success());
    }

    #[test]
    fn kitty_fade_bottom_tabbar_renders_gradient_and_handles_clicks() {
        let mut app = Terminal::new(None);
        app.on_resize(640, 300);
        app.active_pane_mut()
            .parser
            .process(b"\x1b]0;demo@demo-host:~\x07");
        app.new_tab();
        app.active_pane_mut()
            .parser
            .process(b"\x1b]0;demo@demo-host:~\x07");
        app.switch_tab(0);

        let mut canvas = SurfaceCanvas::new(640, 300).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));

        let tab1_r = app.titlebar_layout.tab_rects[1];
        let tab1_cx = (tab1_r.x + tab1_r.w * 0.4) as f64;
        let tab_cy = (TAB_BAR_H * 0.5) as f64;
        assert!(app.handle_pointer_position((tab1_cx, tab_cy), &press(272), &input));
        assert_eq!(app.active_tab, 1);

        assert!(app.handle_pointer_position((tab1_cx, tab_cy), &press(274), &input));
        assert_eq!(app.tabs.len(), 1);
    }

    #[test]
    fn zoom_in_with_space_padded_two_line_prompt_does_not_duplicate_prompt() {
        let mut app = Terminal::new(None);
        let draw_prompt = |app: &mut Terminal, prefix: &str, redraw: bool| {
            let cols = usize::from(app.active_pane().cols);
            let pad = " ".repeat(cols.saturating_sub(prefix.len()));
            let seq = if redraw {
                format!("\r\r\x1b[A\x1b[0m\x1b[J{prefix}{pad}\r\n> ")
            } else {
                format!("{prefix}{pad}\r\n> ")
            };
            app.active_pane_mut().parser.process(seq.as_bytes());
        };

        draw_prompt(&mut app, "[kali ~]", false);
        assert_eq!(app.active_pane().parser.screen().cursor_position(), (1, 2));

        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        for _ in 0..5 {
            app.keyboard_event(&key(Keysym::plus, Some("+")), &ctrl);
            draw_prompt(&mut app, "[kali ~]", true);
            let screen = app.active_pane().parser.screen();
            assert_eq!(screen.cursor_position(), (1, 2));
            assert!(!screen.row_wrapped(0));
        }

        let cols = app.active_pane().cols;
        let rows: Vec<String> = app.active_pane().parser.screen().rows(0, cols).collect();
        assert_eq!(rows[0].trim_end(), "[kali ~]");
        assert_eq!(rows[1].trim_end(), ">");
        for (idx, row) in rows.iter().enumerate().skip(2) {
            assert!(row.is_empty(), "row {idx} should be empty, got {row:?}");
        }
    }

    #[test]
    fn nerd_font_overflow_icon_detection_and_two_pass_render_preserves_right_half() {
        assert!(is_overflow_icon("\u{f327}"));
        assert!(is_overflow_icon("\u{f015}"));
        assert!(is_overflow_icon("\u{f08c7}"));
        assert!(is_overflow_icon("\u{23fb}"));
        assert!(!is_overflow_icon("A"));
        assert!(!is_overflow_icon(" "));
        assert!(!is_overflow_icon("\u{e0b0}"));
        assert!(!is_overflow_icon("ab"));

        let mut app = Terminal::new(None);
        app.on_resize(320, 200);
        app.zoom_by(6);
        assert_eq!(app.appearance.font_size, 17);
        app.active_pane_mut()
            .parser
            .process("\x1b[48;5;236m \u{f327} \x1b[49m".as_bytes());

        let mut canvas = SurfaceCanvas::new(320, 200).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));

        if Path::new("/usr/local/share/fonts/NerdFonts/HackNerdFont-Regular.ttf").is_file() {
            let pane_rect = app.active_pane().rect;
            let cw = app.appearance.cell_width();
            let ch = app.appearance.cell_height();
            let col2_x0 = (pane_rect.x + PANE_PAD_X + 2.0 * cw).floor() as usize;
            let col2_x1 = ((pane_rect.x + PANE_PAD_X + 3.0 * cw).ceil() as usize).min(320);
            let row0_y0 = (pane_rect.y + PANE_PAD_Y).floor() as usize;
            let row0_y1 = ((pane_rect.y + PANE_PAD_Y + ch).ceil() as usize).min(200);
            let pill_bg =
                app.appearance
                    .color(vt100::Color::Idx(236), app.appearance.background, false);
            let data = canvas.pixmap().data();
            let mut overflow_pixels = 0usize;
            for py in row0_y0..row0_y1 {
                for px in col2_x0..col2_x1 {
                    let off = (py * 320 + px) * 4;
                    if data[off] != pill_bg.r
                        || data[off + 1] != pill_bg.g
                        || data[off + 2] != pill_bg.b
                    {
                        overflow_pixels += 1;
                    }
                }
            }
            assert!(
                overflow_pixels > 0,
                "expected Kali Nerd Font icon to overflow cleanly into col 2"
            );
        }
    }

    #[test]
    fn language_switching_via_menu_shortcut_and_theme_preserve() {
        let mut app = Terminal::new(None);
        assert_eq!(app.appearance.language, Language::Es);

        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        for lang in [Language::En, Language::Ia, Language::Eo, Language::Es] {
            app.keyboard_event(&key(Keysym::F7, None), &ctrl_shift);
            assert_eq!(app.appearance.language, lang);
            assert!(app.notice.is_empty());
        }

        app.execute_action(MenuAction::SwitchTheme);
        assert_eq!(app.settings.theme, AppTheme::Light);

        app.execute_action(MenuAction::ShowAbout);
        assert!(app.about_open);
        app.about_open = false;

        // Even with a notice, hovered link, and scrollback, no footer bar appears when show_statusbar == false.
        let mut app_render = Terminal::new(None);
        app_render.on_resize(320, 200);
        app_render
            .active_pane_mut()
            .parser
            .process(b"https://example.org/");
        app_render.active_pane_mut().rebuild_links();
        app_render.active_pane_mut().hover = Some((0, 0));
        app_render.keyboard_event(&key(Keysym::F7, None), &ctrl_shift);
        assert!(app_render.notice.is_empty());

        let mut canvas = SurfaceCanvas::new(320, 200).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        arena.scope(|b| app_render.frame(&mut canvas, &mut text, &input, &theme, b));
        let off = (190 * 320 + 120) * 4;
        assert_eq!(canvas.pixmap().data()[off + 3], 204);
        // Outer corners are masked transparent (Windows 11 rounded corners).
        assert_eq!(canvas.pixmap().data()[3], 0);
    }

    #[test]
    fn wt_osc_protocols_palette_and_settings_tab_work() {
        let mut app = Terminal::new(None);
        // OSC 9;4 progress + OSC 7 + OSC 9;9 + OSC 52
        app.active_pane_mut()
            .parser
            .process(b"\x1b]9;4;1;65\x07\x1b]7;file://localhost/tmp\x07\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(
            app.active_pane().parser.callbacks().progress,
            ProgressState::Normal(65)
        );
        assert_eq!(
            app.active_pane().parser.callbacks().cwd.as_deref(),
            Some(Path::new("/tmp"))
        );
        assert_eq!(
            app.active_pane().parser.callbacks().osc52_copy.as_deref(),
            Some("hello")
        );

        // Alt+Shift+D auto split
        let alt_shift = InputState {
            mod_alt: true,
            mod_shift: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::D, Some("D")), &alt_shift);
        assert_eq!(app.active_tab_ref().panes.len(), 2);

        // Ctrl+Shift+P Command Palette
        let ctrl_shift = InputState {
            mod_ctrl: true,
            mod_shift: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::P, Some("P")), &ctrl_shift);
        assert!(app.palette_state.open);

        // Ctrl+, Settings Tab (renders cleanly with 0 arena growth)
        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        app.palette_state.close();
        app.keyboard_event(&key(Keysym::comma, Some(",")), &ctrl);
        assert!(app.active_tab_ref().is_settings);

        let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        for _ in 0..2 {
            arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b));
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..20 {
            assert!(arena.scope(|b| app.frame(&mut canvas, &mut text, &input, &theme, b)));
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }

    #[test]
    fn tab_rename_supports_arrows_home_end_insert_delete_and_ctrl_a_e() {
        let mut app = Terminal::new(None);
        app.tabs[0].custom_title = Some(InlineStr::from_str_truncate("hola"));
        app.execute_action(MenuAction::RenameTab(0));
        assert!(!app.rename_selected);
        assert_eq!(app.rename_cursor, 4);
        assert!(app.blink_enabled());

        let plain = InputState::new();
        app.keyboard_event(&key(Keysym::Left, None), &plain);
        app.keyboard_event(&key(Keysym::Left, None), &plain);
        assert_eq!(app.rename_cursor, 2);

        app.keyboard_event(&key(Keysym::X, Some("X")), &plain);
        assert_eq!(app.renaming_tab.as_ref().unwrap().1.as_str(), "hoXla");
        assert_eq!(app.rename_cursor, 3);

        app.keyboard_event(&key(Keysym::Delete, None), &plain);
        assert_eq!(app.renaming_tab.as_ref().unwrap().1.as_str(), "hoXa");

        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };
        app.keyboard_event(&key(Keysym::a, Some("a")), &ctrl);
        assert!(app.rename_selected);

        app.keyboard_event(&key(Keysym::e, Some("e")), &ctrl);
        assert!(app.rename_selected);

        app.keyboard_event(&key(Keysym::Return, None), &plain);
        assert!(app.renaming_tab.is_none());
        assert_eq!(app.tabs[0].title(), "hoXa");

        // Clicking outside commits inline rename without pressing Enter.
        app.execute_action(MenuAction::RenameTab(0));
        app.keyboard_event(&key(Keysym::_2, Some("2")), &plain);
        let click_outside = PointerEventKind::Press {
            button: 272,
            serial: 0,
            time: 0,
        };
        app.handle_pointer_position((300.0, 200.0), &click_outside, &plain);
        assert!(app.renaming_tab.is_none());
        assert_eq!(app.tabs[0].title(), "hoXa2");
    }

    #[test]
    fn tab_rename_unchanged_does_not_freeze_custom_title() {
        let mut app = Terminal::new(None);
        assert!(app.tabs[0].custom_title.is_none());

        app.execute_action(MenuAction::RenameTab(0));
        assert!(app.renaming_tab.is_some());

        let plain = InputState::new();
        let click_outside = PointerEventKind::Press {
            button: 272,
            serial: 0,
            time: 0,
        };
        app.handle_pointer_position((300.0, 200.0), &click_outside, &plain);
        assert!(app.renaming_tab.is_none());
        assert!(app.tabs[0].custom_title.is_none());

        // Modifying text and clicking outside does save custom_title.
        app.execute_action(MenuAction::RenameTab(0));
        app.keyboard_event(&key(Keysym::z, Some("z")), &plain);
        app.handle_pointer_position((300.0, 200.0), &click_outside, &plain);
        assert!(app.renaming_tab.is_none());
        assert!(app.tabs[0].custom_title.is_some());
    }

    #[test]
    fn cli_args_support_directory_flags_and_execute() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_cli_args(s(&["-d", "/tmp"])),
            Ok(CliAction::Run {
                cwd: Some(PathBuf::from("/tmp")),
                base_command: None,
            })
        );
        assert_eq!(
            parse_cli_args(s(&["--directory", "/var/log"])),
            Ok(CliAction::Run {
                cwd: Some(PathBuf::from("/var/log")),
                base_command: None,
            })
        );
        assert_eq!(
            parse_cli_args(s(&["--working-directory=/home/demo"])),
            Ok(CliAction::Run {
                cwd: Some(PathBuf::from("/home/demo")),
                base_command: None,
            })
        );
        assert_eq!(
            parse_cli_args(s(&["-d", "/tmp", "-e", "/bin/sh", "-c", "true"])),
            Ok(CliAction::Run {
                cwd: Some(PathBuf::from("/tmp")),
                base_command: Some(s(&["/bin/sh", "-c", "true"])),
            })
        );
        assert_eq!(
            parse_cli_args(s(&["--execute"])),
            Err(CliError::ExecRequiresProgram)
        );
        assert_eq!(
            parse_cli_args(s(&["--bogus"])),
            Err(CliError::UnknownArg("--bogus".to_string()))
        );
    }

    #[test]
    fn smart_ctrl_c_copies_selection_and_falls_back_to_sigint() {
        let mut app = Terminal::new(None);
        app.active_pane_mut().parser.process(b"hello world");
        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };

        app.keyboard_event(&key(Keysym::c, Some("\x03")), &ctrl);
        assert_eq!(output(&mut app), b"\x03");

        let pane = app.active_pane_mut();
        let mut sel = Selection::normal(pane.viewport_to_abs((0, 0)));
        sel.extend(
            pane.parser.screen(),
            pane.viewport_to_abs((0, 4)),
            pane.cols,
        );
        pane.selection = Some(sel);

        app.keyboard_event(&key(Keysym::c, Some("\x03")), &ctrl);
        assert!(app.active_pane().selection.is_none());
        let queued: Vec<_> =
            std::iter::from_fn(|| app.active_pane_mut().pending_input.pop_front()).collect();
        assert_eq!(queued.len(), 1);
        assert!(matches!(&queued[0], Input::Copy(text) if text == "hello"));

        app.keyboard_event(&key(Keysym::c, Some("\x03")), &ctrl);
        assert_eq!(output(&mut app), b"\x03");

        let p0 = at_pane(&app, 0, 1);
        let app_cfg = app.appearance.clone();
        let mut open = None;
        let mut notice = InlineStr::new();
        let pane = app.active_pane_mut();
        pane.handle_pointer(
            p0,
            &press(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        pane.handle_pointer(
            p0,
            &release(272),
            &InputState::new(),
            &app_cfg,
            &mut open,
            &mut notice,
        );
        assert!(app.active_pane().selection.is_none());

        app.keyboard_event(&key(Keysym::c, Some("\x03")), &ctrl);
        assert_eq!(output(&mut app), b"\x03");
    }

    #[test]
    fn ctrl_v_pastes_when_enabled_and_falls_back_when_disabled() {
        let mut app = Terminal::new(None);
        let ctrl = InputState {
            mod_ctrl: true,
            ..InputState::new()
        };

        app.keyboard_event(&key(Keysym::v, Some("\x16")), &ctrl);
        let queued: Vec<_> =
            std::iter::from_fn(|| app.active_pane_mut().pending_input.pop_front()).collect();
        assert_eq!(queued.len(), 1);
        assert!(matches!(queued[0], Input::Paste { .. }));

        app.settings.ctrl_copy_paste = false;
        app.keyboard_event(&key(Keysym::v, Some("\x16")), &ctrl);
        assert_eq!(output(&mut app), b"\x16");

        app.active_pane_mut().parser.process(b"hello");
        let pane = app.active_pane_mut();
        let mut sel = Selection::normal(pane.viewport_to_abs((0, 0)));
        sel.extend(
            pane.parser.screen(),
            pane.viewport_to_abs((0, 4)),
            pane.cols,
        );
        pane.selection = Some(sel);

        app.keyboard_event(&key(Keysym::c, Some("\x03")), &ctrl);
        assert_eq!(output(&mut app), b"\x03");
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        self_test();
    }
}
