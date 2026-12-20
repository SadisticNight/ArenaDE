//! Pure-Rust, event-driven X11 `CLIPBOARD` mirror for `rx-clip`.
//!
//! Under `labwc` (`wlroots`), XWayland denies `SelectionRequest` whenever no
//! XWayland surface holds keyboard focus. VirtualBox (`SHCLX11`) watches
//! `XFixesSetSelectionOwnerNotify` on XWayland and immediately queries
//! `CLIPBOARD` while focus is still on the native Wayland app, receiving no
//! formats. When the Wayland selection is owned by the compositor's XWM proxy
//! (or nobody), this bridge takes X11 `CLIPBOARD` ownership on alternating
//! unmapped `InputOnly` windows and serves targets directly without focus
//! restrictions, while never stealing ownership from real X11 clients such as
//! VirtualBox copying from Kali to Ubuntu.

use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SelectionNotifyEvent, Window, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::{ClipPayload, PNG_MIME, SELF_MIME};

const MAX_INCR_TRANSFERS: usize = 8;
const INCR_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MULTIPLE_PAIRS: u32 = 128;

pub(crate) enum X11BridgeCmd {
    MirrorIfWaylandOwned(ClipPayload),
    ForceSet(ClipPayload),
    ClearIfOwned,
}

#[derive(Clone)]
pub(crate) struct X11BridgeHandle {
    tx: mpsc::Sender<X11BridgeCmd>,
    woken: Arc<AtomicBool>,
    wake_write: Arc<Mutex<std::io::PipeWriter>>,
}

impl X11BridgeHandle {
    pub(crate) fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        let (wake_read, wake_write) = match std::io::pipe() {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("rx-clip: aviso al crear pipe para puente X11: {err}");
                // Keep a harmless channel handle if pipe creation ever fails.
                let (fallback_r, fallback_w) =
                    std::io::pipe().expect("pipe unavailable for x11 bridge");
                drop(fallback_r);
                return Self {
                    tx,
                    woken: Arc::new(AtomicBool::new(true)),
                    wake_write: Arc::new(Mutex::new(fallback_w)),
                };
            }
        };
        let woken = Arc::new(AtomicBool::new(false));
        let wake_write = Arc::new(Mutex::new(wake_write));
        let woken_worker = Arc::clone(&woken);

        let _ = std::thread::Builder::new()
            .name("rx-clip-x11".into())
            .spawn(move || worker_loop(rx, wake_read, woken_worker));

        Self {
            tx,
            woken,
            wake_write,
        }
    }

    pub(crate) fn send(&self, cmd: X11BridgeCmd) {
        if self.tx.send(cmd).is_err() {
            return;
        }
        if !self.woken.swap(true, Ordering::SeqCst) {
            if let Ok(mut writer) = self.wake_write.lock() {
                let _ = writer.write_all(&[1u8]);
            }
        }
    }
}

struct Atoms {
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    multiple: Atom,
    atom_pair: Atom,
    incr: Atom,
    utf8_string: Atom,
    text: Atom,
    string: Atom,
    text_plain_utf8_lower: Atom,
    text_plain_utf8_upper: Atom,
    text_plain: Atom,
    image_png: Atom,
    self_mime: Atom,
    net_supporting_wm_check: Atom,
}

impl Atoms {
    fn intern_all(conn: &RustConnection) -> Result<Self, ConnectionError> {
        let clipboard = conn.intern_atom(false, b"CLIPBOARD")?;
        let targets = conn.intern_atom(false, b"TARGETS")?;
        let timestamp = conn.intern_atom(false, b"TIMESTAMP")?;
        let multiple = conn.intern_atom(false, b"MULTIPLE")?;
        let atom_pair = conn.intern_atom(false, b"ATOM_PAIR")?;
        let incr = conn.intern_atom(false, b"INCR")?;
        let utf8_string = conn.intern_atom(false, b"UTF8_STRING")?;
        let text = conn.intern_atom(false, b"TEXT")?;
        let text_plain_utf8_lower = conn.intern_atom(false, b"text/plain;charset=utf-8")?;
        let text_plain_utf8_upper = conn.intern_atom(false, b"text/plain;charset=UTF-8")?;
        let text_plain = conn.intern_atom(false, b"text/plain")?;
        let image_png = conn.intern_atom(false, PNG_MIME.as_bytes())?;
        let self_mime = conn.intern_atom(false, SELF_MIME.as_bytes())?;
        let net_supporting_wm_check = conn.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")?;

        let atom_of = |cookie: x11rb::cookie::Cookie<
            '_,
            RustConnection,
            x11rb::protocol::xproto::InternAtomReply,
        >|
         -> Result<Atom, ConnectionError> {
            match cookie.reply() {
                Ok(r) => Ok(r.atom),
                Err(ReplyError::ConnectionError(e)) => Err(e),
                Err(ReplyError::X11Error(_)) => Ok(x11rb::NONE),
            }
        };

        Ok(Self {
            clipboard: atom_of(clipboard)?,
            targets: atom_of(targets)?,
            timestamp: atom_of(timestamp)?,
            multiple: atom_of(multiple)?,
            atom_pair: atom_of(atom_pair)?,
            incr: atom_of(incr)?,
            utf8_string: atom_of(utf8_string)?,
            text: atom_of(text)?,
            string: Atom::from(AtomEnum::STRING),
            text_plain_utf8_lower: atom_of(text_plain_utf8_lower)?,
            text_plain_utf8_upper: atom_of(text_plain_utf8_upper)?,
            text_plain: atom_of(text_plain)?,
            image_png: atom_of(image_png)?,
            self_mime: atom_of(self_mime)?,
            net_supporting_wm_check: atom_of(net_supporting_wm_check)?,
        })
    }
}

struct IncrTransfer {
    requestor: Window,
    property: Atom,
    target_type: Atom,
    payload: ClipPayload,
    offset: usize,
    last_activity: Instant,
}

struct X11State {
    conn: RustConnection,
    root: Window,
    resource_id_mask: u32,
    windows: [Window; 2],
    active_idx: usize,
    owned: Option<(Window, ClipPayload)>,
    atoms: Atoms,
    wm_check_window: Option<Window>,
    max_chunk: usize,
    incr_transfers: Vec<IncrTransfer>,
}

fn should_mirror_for_owner(
    owner: u32,
    own_windows: [u32; 2],
    wm_check_window: Option<u32>,
    resource_id_mask: u32,
) -> bool {
    if owner == x11rb::NONE || owner == own_windows[0] || owner == own_windows[1] {
        return true;
    }
    wm_check_window
        .is_some_and(|wm| wm != 0 && (owner & !resource_id_mask) == (wm & !resource_id_mask))
}

fn should_clear_owned(
    owned_active_win: Option<u32>,
    ev_selection: u32,
    clipboard_atom: u32,
    ev_owner: u32,
) -> bool {
    ev_selection == clipboard_atom && owned_active_win == Some(ev_owner)
}

impl X11State {
    fn connect() -> Option<Self> {
        std::env::var_os("DISPLAY")?;
        let (conn, screen_num) = RustConnection::connect(None).ok()?;
        let setup = conn.setup();
        let screen = setup.roots.get(screen_num)?;
        let root = screen.root;
        let resource_id_mask = setup.resource_id_mask;

        let win_a = conn.generate_id().ok()?;
        let win_b = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        conn.create_window(
            0,
            win_a,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )
        .ok()?
        .check()
        .ok()?;
        conn.create_window(
            0,
            win_b,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )
        .ok()?
        .check()
        .ok()?;

        let atoms = Atoms::intern_all(&conn).ok()?;
        let max_chunk = conn
            .maximum_request_bytes()
            .min(256 * 1024)
            .saturating_sub(1024)
            .max(4096);

        let mut state = Self {
            conn,
            root,
            resource_id_mask,
            windows: [win_a, win_b],
            active_idx: 0,
            owned: None,
            atoms,
            wm_check_window: None,
            max_chunk,
            incr_transfers: Vec::new(),
        };
        let _ = state.refresh_wm_check_window();
        Some(state)
    }

    fn refresh_wm_check_window(&mut self) -> Result<(), ConnectionError> {
        if self.atoms.net_supporting_wm_check == x11rb::NONE {
            return Ok(());
        }
        let reply = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.net_supporting_wm_check,
                AtomEnum::WINDOW,
                0,
                1,
            )?
            .reply();
        match reply {
            Ok(prop) => {
                self.wm_check_window = prop
                    .value32()
                    .and_then(|mut it| it.next())
                    .filter(|&w| w != 0);
                Ok(())
            }
            Err(ReplyError::ConnectionError(e)) => Err(e),
            Err(ReplyError::X11Error(_)) => {
                self.wm_check_window = None;
                Ok(())
            }
        }
    }

    fn get_clipboard_owner(&mut self) -> Result<Window, ConnectionError> {
        match self.conn.get_selection_owner(self.atoms.clipboard)?.reply() {
            Ok(r) => Ok(r.owner),
            Err(ReplyError::ConnectionError(e)) => Err(e),
            Err(ReplyError::X11Error(_)) => Ok(x11rb::NONE),
        }
    }

    fn mirror_if_wayland_owned(&mut self, payload: ClipPayload) -> Result<(), ConnectionError> {
        if self.wm_check_window.is_none() {
            self.refresh_wm_check_window()?;
        }
        let owner = self.get_clipboard_owner()?;
        if should_mirror_for_owner(
            owner,
            self.windows,
            self.wm_check_window,
            self.resource_id_mask,
        ) {
            self.set_selection(payload)?;
        }
        Ok(())
    }

    fn set_selection(&mut self, payload: ClipPayload) -> Result<(), ConnectionError> {
        self.active_idx = 1 - self.active_idx;
        let win = self.windows[self.active_idx];
        self.owned = Some((win, payload));
        self.conn
            .set_selection_owner(win, self.atoms.clipboard, x11rb::CURRENT_TIME)?;
        self.conn.flush()?;
        Ok(())
    }

    fn clear_if_owned(&mut self) -> Result<(), ConnectionError> {
        let owner = self.get_clipboard_owner()?;
        if owner == self.windows[0] || owner == self.windows[1] {
            self.conn.set_selection_owner(
                x11rb::NONE,
                self.atoms.clipboard,
                x11rb::CURRENT_TIME,
            )?;
            self.conn.flush()?;
        }
        self.owned = None;
        self.incr_transfers.clear();
        Ok(())
    }

    fn handle_cmd(&mut self, cmd: X11BridgeCmd) -> Result<(), ConnectionError> {
        match cmd {
            X11BridgeCmd::MirrorIfWaylandOwned(payload) => self.mirror_if_wayland_owned(payload),
            X11BridgeCmd::ForceSet(payload) => self.set_selection(payload),
            X11BridgeCmd::ClearIfOwned => self.clear_if_owned(),
        }
    }

    fn drain_events(&mut self) -> Result<(), ConnectionError> {
        let mut dirty = false;
        while let Some(ev) = self.conn.poll_for_event()? {
            match ev {
                Event::SelectionClear(clear) => {
                    let active_win = self.owned.as_ref().map(|(w, _)| *w);
                    if should_clear_owned(
                        active_win,
                        clear.selection,
                        self.atoms.clipboard,
                        clear.owner,
                    ) {
                        self.owned = None;
                    }
                }
                Event::SelectionRequest(req) => {
                    self.handle_selection_request(
                        req.time,
                        req.owner,
                        req.requestor,
                        req.selection,
                        req.target,
                        req.property,
                    )?;
                    dirty = true;
                }
                Event::PropertyNotify(prop) if prop.state == Property::DELETE => {
                    dirty |= self.advance_incr_transfer(prop.window, prop.atom)?;
                }
                _ => {}
            }
        }
        if dirty {
            self.conn.flush()?;
        }
        Ok(())
    }

    fn handle_selection_request(
        &mut self,
        time: u32,
        owner: Window,
        requestor: Window,
        selection: Atom,
        target: Atom,
        property: Atom,
    ) -> Result<(), ConnectionError> {
        let prop = if property == x11rb::NONE {
            target
        } else {
            property
        };

        let ok = if selection != self.atoms.clipboard {
            false
        } else if let Some((active_win, payload)) = self.owned.clone() {
            if active_win != owner {
                false
            } else if target == self.atoms.multiple {
                if property == x11rb::NONE {
                    false
                } else {
                    self.handle_multiple(requestor, prop, &payload)?
                }
            } else {
                self.serve_target(requestor, prop, target, &payload)?
            }
        } else {
            false
        };

        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time,
            requestor,
            selection,
            target,
            property: if ok { prop } else { x11rb::NONE },
        };
        let _ = self
            .conn
            .send_event(false, requestor, EventMask::NO_EVENT, notify);
        Ok(())
    }

    fn handle_multiple(
        &mut self,
        requestor: Window,
        property: Atom,
        payload: &ClipPayload,
    ) -> Result<bool, ConnectionError> {
        let reply = self
            .conn
            .get_property(
                false,
                requestor,
                property,
                AtomEnum::ANY,
                0,
                MAX_MULTIPLE_PAIRS * 2,
            )?
            .reply();
        let prop = match reply {
            Ok(p) => p,
            Err(ReplyError::ConnectionError(e)) => return Err(e),
            Err(ReplyError::X11Error(_)) => return Ok(false),
        };
        let Some(iter) = prop.value32() else {
            return Ok(false);
        };
        let mut atoms: Vec<u32> = iter.collect();
        if !atoms.len().is_multiple_of(2) {
            return Ok(false);
        }
        for pair in atoms.as_chunks_mut::<2>().0 {
            let target = pair[0];
            let dst_prop = pair[1];
            if target == self.atoms.multiple || dst_prop == x11rb::NONE {
                pair[1] = x11rb::NONE;
                continue;
            }
            if !self.serve_target(requestor, dst_prop, target, payload)? {
                pair[1] = x11rb::NONE;
            }
        }
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            requestor,
            property,
            self.atoms.atom_pair,
            &atoms,
        );
        Ok(true)
    }

    fn serve_target(
        &mut self,
        requestor: Window,
        property: Atom,
        target: Atom,
        payload: &ClipPayload,
    ) -> Result<bool, ConnectionError> {
        if target == self.atoms.targets {
            let list: &[Atom] = match payload {
                ClipPayload::Text(_) => &[
                    self.atoms.targets,
                    self.atoms.timestamp,
                    self.atoms.multiple,
                    self.atoms.utf8_string,
                    self.atoms.text_plain_utf8_lower,
                    self.atoms.text_plain_utf8_upper,
                    self.atoms.text_plain,
                    self.atoms.string,
                    self.atoms.text,
                    self.atoms.self_mime,
                ],
                ClipPayload::Png(_) => &[
                    self.atoms.targets,
                    self.atoms.timestamp,
                    self.atoms.multiple,
                    self.atoms.image_png,
                    self.atoms.self_mime,
                ],
            };
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                AtomEnum::ATOM,
                list,
            );
            return Ok(true);
        }

        if target == self.atoms.timestamp {
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                AtomEnum::INTEGER,
                &[0u32],
            );
            return Ok(true);
        }

        if target == self.atoms.self_mime && self.atoms.self_mime != x11rb::NONE {
            let _ = self.conn.change_property8(
                PropMode::REPLACE,
                requestor,
                property,
                self.atoms.self_mime,
                b"1",
            );
            return Ok(true);
        }

        let target_type = match payload {
            ClipPayload::Text(_) => {
                if target == self.atoms.utf8_string
                    || target == self.atoms.text_plain_utf8_lower
                    || target == self.atoms.text_plain_utf8_upper
                    || target == self.atoms.text_plain
                    || target == self.atoms.string
                {
                    target
                } else if target == self.atoms.text {
                    self.atoms.utf8_string
                } else {
                    return Ok(false);
                }
            }
            ClipPayload::Png(_) => {
                if target == self.atoms.image_png {
                    self.atoms.image_png
                } else {
                    return Ok(false);
                }
            }
        };

        let bytes = payload.bytes();
        if bytes.len() <= self.max_chunk {
            let _ = self.conn.change_property8(
                PropMode::REPLACE,
                requestor,
                property,
                target_type,
                bytes,
            );
            return Ok(true);
        }

        // ICCCM INCR protocol for payloads larger than one X11 request chunk.
        self.incr_transfers
            .retain(|t| !(t.requestor == requestor && t.property == property));
        if self.incr_transfers.len() >= MAX_INCR_TRANSFERS {
            if let Some(oldest_idx) = self
                .incr_transfers
                .iter()
                .enumerate()
                .min_by_key(|(_, t)| t.last_activity)
                .map(|(idx, _)| idx)
            {
                let _ = self.incr_transfers.remove(oldest_idx);
            }
        }
        let attrs = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        let _ = self.conn.change_window_attributes(requestor, &attrs);
        let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            requestor,
            property,
            self.atoms.incr,
            &[size],
        );
        self.incr_transfers.push(IncrTransfer {
            requestor,
            property,
            target_type,
            payload: payload.clone(),
            offset: 0,
            last_activity: Instant::now(),
        });
        Ok(true)
    }

    fn advance_incr_transfer(
        &mut self,
        requestor: Window,
        property: Atom,
    ) -> Result<bool, ConnectionError> {
        let Some(pos) = self
            .incr_transfers
            .iter()
            .position(|t| t.requestor == requestor && t.property == property)
        else {
            return Ok(false);
        };
        let bytes_len = self.incr_transfers[pos].payload.bytes().len();
        if self.incr_transfers[pos].offset >= bytes_len {
            let transfer = self.incr_transfers.remove(pos);
            let _ = self.conn.change_property8(
                PropMode::REPLACE,
                transfer.requestor,
                transfer.property,
                transfer.target_type,
                &[],
            );
            return Ok(true);
        }

        let transfer = &mut self.incr_transfers[pos];
        let end = (transfer.offset + self.max_chunk).min(bytes_len);
        let chunk = &transfer.payload.bytes()[transfer.offset..end];
        let _ = self.conn.change_property8(
            PropMode::REPLACE,
            transfer.requestor,
            transfer.property,
            transfer.target_type,
            chunk,
        );
        transfer.offset = end;
        transfer.last_activity = Instant::now();
        Ok(true)
    }

    fn prune_stale_incr(&mut self) {
        let now = Instant::now();
        self.incr_transfers
            .retain(|t| now.duration_since(t.last_activity) < INCR_IDLE_TIMEOUT);
    }
}

fn drain_wake_pipe(wake_read: &mut std::io::PipeReader, woken: &AtomicBool) {
    let mut buf = [0u8; 64];
    let _ = wake_read.read(&mut buf);
    woken.store(false, Ordering::SeqCst);
}

fn worker_loop(
    rx: mpsc::Receiver<X11BridgeCmd>,
    mut wake_read: std::io::PipeReader,
    woken: Arc<AtomicBool>,
) {
    let mut state: Option<X11State> = None;

    loop {
        let (wake_ready, x11_ready) = if let Some(ref st) = state {
            let mut fds = [
                PollFd::new(&wake_read, PollFlags::IN),
                PollFd::new(st.conn.stream(), PollFlags::IN),
            ];
            let timeout = (!st.incr_transfers.is_empty()).then_some(Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            });
            if poll(&mut fds, timeout.as_ref()).is_err() {
                continue;
            }
            (
                fds[0].revents().contains(PollFlags::IN),
                fds[1].revents().intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP),
            )
        } else {
            let mut fds = [PollFd::new(&wake_read, PollFlags::IN)];
            if poll(&mut fds, None).is_err() {
                continue;
            }
            (fds[0].revents().contains(PollFlags::IN), false)
        };

        if wake_ready {
            drain_wake_pipe(&mut wake_read, &woken);
            loop {
                match rx.try_recv() {
                    Ok(cmd) => {
                        let needs_conn = !matches!(cmd, X11BridgeCmd::ClearIfOwned);
                        if state.is_none() && needs_conn {
                            state = X11State::connect();
                        }
                        if let Some(ref mut st) = state {
                            if st.handle_cmd(cmd).is_err() {
                                state = None;
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
        }

        if let Some(ref mut st) = state {
            if (x11_ready || wake_ready) && st.drain_events().is_err() {
                state = None;
                continue;
            }
            if !st.incr_transfers.is_empty() {
                st.prune_stale_incr();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_policy_allows_wayland_xwm_and_own_windows_only() {
        let own = [0x1800001, 0x1800002];
        let wlroots_wm = Some(0x200004);
        let mask = 0x1fffff;

        assert!(should_mirror_for_owner(x11rb::NONE, own, wlroots_wm, mask));
        assert!(should_mirror_for_owner(own[0], own, wlroots_wm, mask));
        assert!(should_mirror_for_owner(own[1], own, wlroots_wm, mask));
        assert!(should_mirror_for_owner(0x200001, own, wlroots_wm, mask));

        assert!(!should_mirror_for_owner(0x1400001, own, wlroots_wm, mask));
        assert!(!should_mirror_for_owner(0x160006e, own, wlroots_wm, mask));
        assert!(!should_mirror_for_owner(0x200001, own, None, mask));
        assert!(should_mirror_for_owner(x11rb::NONE, own, None, mask));
    }

    #[test]
    fn selection_clear_ignores_stale_inactive_window() {
        let clipboard = 42;
        assert!(!should_clear_owned(Some(0x1800002), clipboard, clipboard, 0x1800001));
        assert!(should_clear_owned(Some(0x1800002), clipboard, clipboard, 0x1800002));
        assert!(!should_clear_owned(Some(0x1800002), 99, clipboard, 0x1800002));
        assert!(!should_clear_owned(None, clipboard, clipboard, 0x1800002));
    }
}
