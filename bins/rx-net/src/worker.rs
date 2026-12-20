#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use core_arena::{CycleArena, InlineStr};
use core_ui::WakeHandle;
use zbus::blocking::{Connection, MessageIterator};
use zbus::MatchRule;

use crate::nm::{self, EapMethod, EnterpriseConfig, NetState, WifiSecurity};

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Refresh,
    Networking(bool),
    Wireless(bool),
    Wwan(bool),
    Scan,
    Activate,
    Deactivate,
    Delete,
    Wifi(WifiSecurity, bool),
    Enterprise(EapMethod),
    Import,
    Unlock(bool),
    Gsm,
    Bluetooth(bool),
    Hotspot,
    Notifications(bool),
}

// Fixed request storage: UI submission does not allocate, and only one operation may be pending.
struct Request {
    operation: Operation,
    args: [InlineStr<128>; 8],
}

pub(crate) struct Reply {
    pub state: Option<Box<NetState>>,
    pub status: InlineStr<96>,
    pub succeeded: bool,
    pub refresh: bool,
}

fn execute(conn: &Connection, request: &Request) -> Result<InlineStr<96>, String> {
    let a = request.args.each_ref().map(InlineStr::as_str);
    let result = match request.operation {
        Operation::Refresh => return Ok(InlineStr::from_str_truncate("Actualizado")),
        Operation::Networking(on) => nm::set_networking_enabled(conn, on),
        Operation::Wireless(on) => nm::set_wireless_enabled(conn, on),
        Operation::Wwan(on) => nm::set_wwan_enabled(conn, on),
        Operation::Scan => nm::request_wifi_scan(conn, a[0]),
        Operation::Activate => nm::activate_connection(conn, a[0], a[1], a[2]),
        Operation::Deactivate => nm::deactivate_connection(conn, a[0]),
        Operation::Delete => nm::delete_connection(conn, a[0]),
        Operation::Wifi(security, hidden) => {
            nm::add_and_activate_wifi(conn, a[0], a[1], "", security, hidden, a[2])
        }
        Operation::Enterprise(method) => nm::add_and_activate_wifi_enterprise(
            conn,
            a[0],
            false,
            a[1],
            EnterpriseConfig {
                method,
                identity: a[2],
                anon_identity: a[3],
                password: a[4],
                ca_cert_path: a[5],
                client_cert_path: a[6],
                private_key_path: a[7],
                private_key_pass: a[4],
            },
        ),
        Operation::Import => {
            return crate::vpn_import::import_vpn_file(conn, a[0])
                .map(|msg| InlineStr::from_str_truncate(&msg))
        }
        Operation::Unlock(puk) => {
            if puk {
                nm::unlock_sim_puk(conn, a[0], a[2], a[1])
            } else {
                nm::unlock_sim_pin(conn, a[0], a[1])
            }
        }
        Operation::Gsm => nm::create_and_activate_gsm(conn, a[0], a[0], a[1], a[2], a[3]),
        Operation::Bluetooth(paired) => nm::bluetooth_connect_pan(conn, a[0], a[1], a[2], paired),
        Operation::Hotspot => nm::create_hotspot(conn, a[0], a[1], a[2]),
        Operation::Notifications(on) => {
            nm::save_notifications_enabled(on);
            Ok(())
        }
    };
    result.map_err(|error| error.to_string())?;
    Ok(InlineStr::from_str_truncate("Operación completada"))
}

fn watch_changes(conn: Connection, dirty: Arc<AtomicBool>, wake: Arc<OnceLock<WakeHandle>>) {
    std::thread::spawn(move || {
        let Ok(rule) = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.NetworkManager")
            .map(|builder| builder.build())
        else {
            return;
        };
        let Ok(messages) = MessageIterator::for_match_rule(rule, &conn, Some(32)) else {
            return;
        };
        // Include device/AP/profile paths, not just the NetworkManager root object.
        for message in messages {
            if message.is_err() {
                break;
            }
            if !dirty.swap(true, Ordering::AcqRel) {
                if let Some(wake) = wake.get() {
                    wake.wake();
                }
            }
        }
    });
}

pub(crate) struct NetWorker {
    tx: mpsc::SyncSender<Request>,
    rx: mpsc::Receiver<Reply>,
    wake: Arc<OnceLock<WakeHandle>>,
    busy: bool,
    dirty: Arc<AtomicBool>,
    last_refresh: Instant,
    notifications: Option<bool>,
    pending_notifications: Option<bool>,
}

impl NetWorker {
    pub fn new(initial_refresh: bool) -> Self {
        let (tx, requests) = mpsc::sync_channel::<Request>(1);
        let (updates, rx) = mpsc::sync_channel(1);
        let wake = Arc::new(OnceLock::<WakeHandle>::new());
        let worker_wake = Arc::clone(&wake);
        let dirty = Arc::new(AtomicBool::new(false));
        let worker_dirty = Arc::clone(&dirty);
        std::thread::spawn(move || {
            let mut conn = None;
            let mut arena = CycleArena::new();
            let mut watching = false;
            while let Ok(request) = requests.recv() {
                if conn.is_none() {
                    conn = Connection::system().ok();
                }
                if !watching {
                    if let Some(conn) = conn.as_ref() {
                        watch_changes(
                            conn.clone(),
                            Arc::clone(&worker_dirty),
                            Arc::clone(&worker_wake),
                        );
                        watching = true;
                    }
                }
                let refresh = matches!(request.operation, Operation::Refresh);
                let mut result = if let Operation::Notifications(on) = request.operation {
                    nm::save_notifications_enabled(on);
                    Ok(InlineStr::from_str_truncate("Operación completada"))
                } else {
                    conn.as_ref()
                        .ok_or_else(|| "D-Bus no disponible".to_owned())
                        .and_then(|conn| execute(conn, &request))
                };
                let state = if result.is_ok() {
                    let mut state = Box::new(NetState::new());
                    match conn
                        .as_ref()
                        .map(|conn| nm::poll_network_manager(conn, &mut state, &mut arena))
                    {
                        Some(Ok(())) => Some(state),
                        Some(Err(error)) => {
                            if refresh {
                                result = Err(error.to_string());
                            }
                            None
                        }
                        None => None,
                    }
                } else {
                    None
                };
                let succeeded = result.is_ok();
                let status = result.unwrap_or_else(|error| InlineStr::from_str_truncate(&error));
                if updates
                    .send(Reply {
                        state,
                        status,
                        succeeded,
                        refresh,
                    })
                    .is_err()
                {
                    break;
                }
                if let Some(wake) = worker_wake.get() {
                    wake.wake();
                }
            }
        });
        let mut worker = Self {
            tx,
            rx,
            wake,
            busy: false,
            dirty,
            last_refresh: Instant::now(),
            notifications: None,
            pending_notifications: None,
        };
        if initial_refresh {
            worker.submit(Operation::Refresh, &[]);
        }
        worker
    }

    pub fn set_waker(&mut self, wake: WakeHandle) {
        let _ = self.wake.set(wake.clone());
        // Covers a reply arriving before the event loop supplies its wake handle.
        wake.wake();
    }

    pub fn submit(&mut self, operation: Operation, args: &[&str]) -> bool {
        if self.busy || args.len() > 8 || args.iter().any(|arg| arg.len() > 128) {
            return false;
        }
        let request = Request {
            operation,
            args: std::array::from_fn(|i| {
                InlineStr::from_str_truncate(args.get(i).copied().unwrap_or(""))
            }),
        };
        if self.tx.try_send(request).is_err() {
            return false;
        }
        self.pending_notifications = if let Operation::Notifications(on) = operation {
            Some(on)
        } else {
            None
        };
        self.busy = true;
        true
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn notifications_enabled(&self) -> Option<bool> {
        self.notifications
    }

    pub fn poll(&mut self) -> Option<Reply> {
        if let Ok(reply) = self.rx.try_recv() {
            self.notifications = if reply.succeeded {
                self.pending_notifications.take()
            } else {
                None
            };
            self.busy = false;
            self.last_refresh = Instant::now();
            return Some(reply);
        }
        // Thirty-second recovery polling observes ModemManager/BlueZ changes and recovers
        // from a lost signal subscription; NetworkManager changes normally wake the UI.
        // the UI tick never performs D-Bus work or forces a redraw.
        if !self.busy
            && (self.dirty.swap(false, Ordering::AcqRel)
                || self.last_refresh.elapsed() >= Duration::from_secs(30))
        {
            self.submit(Operation::Refresh, &[]);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock() -> (NetWorker, mpsc::Receiver<Request>, mpsc::SyncSender<Reply>) {
        let (tx, requests) = mpsc::sync_channel(1);
        let (updates, rx) = mpsc::sync_channel(1);
        (
            NetWorker {
                tx,
                rx,
                wake: Arc::new(OnceLock::new()),
                busy: false,
                dirty: Arc::new(AtomicBool::new(false)),
                last_refresh: Instant::now(),
                notifications: None,
                pending_notifications: None,
            },
            requests,
            updates,
        )
    }

    fn reply(succeeded: bool) -> Reply {
        Reply {
            state: None,
            status: InlineStr::new(),
            succeeded,
            refresh: false,
        }
    }

    #[test]
    fn pending_action_is_preserved_and_queue_is_bounded() {
        let (mut worker, requests, updates) = mock();
        assert!(worker.submit(Operation::Activate, &["/profile/1", "/device/1", "/"]));
        assert!(!worker.submit(Operation::Delete, &["/profile/2"]));
        let request = requests.try_recv().unwrap();
        assert!(matches!(request.operation, Operation::Activate));
        assert_eq!(request.args[0].as_str(), "/profile/1");
        updates.send(reply(true)).unwrap();
        assert!(worker.poll().is_some());
        assert!(worker.submit(Operation::Delete, &["/profile/2"]));
    }

    #[test]
    fn oversized_arguments_are_rejected_without_truncating_actions() {
        let (mut worker, requests, _updates) = mock();
        assert!(!worker.submit(Operation::Import, &[&"x".repeat(129)]));
        assert!(requests.try_recv().is_err());
        assert!(worker.submit(Operation::Import, &[&"x".repeat(128)]));
        assert_eq!(requests.try_recv().unwrap().args[0].len(), 128);
    }

    #[test]
    fn burst_during_pending_action_causes_one_followup_refresh() {
        let (mut worker, requests, updates) = mock();
        assert!(worker.submit(Operation::Activate, &["/profile/1", "/", "/"]));
        requests.try_recv().unwrap();
        for _ in 0..100 {
            worker.dirty.store(true, Ordering::Release);
        }
        assert!(worker.poll().is_none());
        assert!(worker.dirty.load(Ordering::Acquire));
        updates.send(reply(true)).unwrap();
        assert!(worker.poll().is_some());
        assert!(worker.poll().is_none());
        assert!(matches!(
            requests.try_recv().unwrap().operation,
            Operation::Refresh
        ));
        assert!(worker.poll().is_none());
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn idle_does_not_query_until_recovery_deadline() {
        let (mut worker, requests, _updates) = mock();
        for _ in 0..100 {
            assert!(worker.poll().is_none());
        }
        assert!(requests.try_recv().is_err());
        worker.last_refresh = Instant::now() - Duration::from_secs(31);
        assert!(worker.poll().is_none());
        assert!(matches!(
            requests.try_recv().unwrap().operation,
            Operation::Refresh
        ));
    }

    #[test]
    fn notifications_change_only_after_successful_acknowledgement() {
        let (mut worker, requests, updates) = mock();
        assert!(worker.submit(Operation::Notifications(false), &[]));
        requests.try_recv().unwrap();
        assert_eq!(worker.notifications_enabled(), None);
        updates.send(reply(false)).unwrap();
        worker.poll();
        assert_eq!(worker.notifications_enabled(), None);
        assert!(worker.submit(Operation::Notifications(false), &[]));
        requests.try_recv().unwrap();
        updates.send(reply(true)).unwrap();
        worker.poll();
        assert_eq!(worker.notifications_enabled(), Some(false));
    }
}
