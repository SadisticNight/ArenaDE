//! D-Bus `org.freedesktop.impl.portal.ScreenCast` backend for `xdg-desktop-portal`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::task::{Context, Poll, Waker};

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::capture::{enumerate_targets, CaptureTarget};
use crate::picker::PickerRequest;
use crate::pw_stream::{start_pipewire_stream, PwStreamHandle};
use crate::verified::{clamp_dim_i32, normalize_cursor_mode, normalize_source_types};

pub const SOURCE_MONITOR: u32 = 1;
pub const SOURCE_WINDOW: u32 = 2;
pub const CURSOR_HIDDEN: u32 = 1;
pub const CURSOR_EMBEDDED: u32 = 2;

pub const RESPONSE_SUCCESS: u32 = 0;
pub const RESPONSE_CANCELLED: u32 = 1;
pub const RESPONSE_OTHER: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceOptions {
    pub types: u32,
    pub cursor_mode: u32,
    pub multiple: bool,
}

impl Default for SourceOptions {
    fn default() -> Self {
        Self {
            types: SOURCE_MONITOR | SOURCE_WINDOW,
            cursor_mode: CURSOR_EMBEDDED,
            multiple: false,
        }
    }
}

pub fn parse_source_options(options: &HashMap<String, OwnedValue>) -> SourceOptions {
    let raw_types = options
        .get("types")
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(SOURCE_MONITOR | SOURCE_WINDOW);
    let types = normalize_source_types(raw_types);

    let raw_cursor = options
        .get("cursor_mode")
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(CURSOR_EMBEDDED);
    let cursor_mode = normalize_cursor_mode(raw_cursor);

    let multiple = options
        .get("multiple")
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false);

    SourceOptions {
        types,
        cursor_mode,
        multiple,
    }
}

pub fn build_streams_result(
    node_id: u32,
    source_type: u32,
    width: u32,
    height: u32,
) -> HashMap<String, OwnedValue> {
    let mut props: HashMap<String, OwnedValue> = HashMap::new();
    props.insert("source_type".to_string(), OwnedValue::from(source_type));
    if width > 0 && height > 0 {
        let w = clamp_dim_i32(width);
        let h = clamp_dim_i32(height);
        if let Ok(val) = OwnedValue::try_from(Value::from((w, h))) {
            props.insert("size".to_string(), val);
        }
    }
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = vec![(node_id, props)];
    let mut results = HashMap::new();
    if let Ok(val) = OwnedValue::try_from(Value::from(streams)) {
        results.insert("streams".to_string(), val);
    }
    results
}

struct OneshotState<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

pub struct OneshotSender<T> {
    state: Arc<Mutex<OneshotState<T>>>,
}

impl<T> OneshotSender<T> {
    pub fn send(self, value: T) {
        if let Ok(mut guard) = self.state.lock() {
            guard.value = Some(value);
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
        }
    }
}

pub struct OneshotReceiver<T> {
    state: Arc<Mutex<OneshotState<T>>>,
}

impl<T> Future for OneshotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut guard) = self.state.lock() else {
            return Poll::Ready(None);
        };
        if let Some(val) = guard.value.take() {
            Poll::Ready(Some(val))
        } else {
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

pub fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let state = Arc::new(Mutex::new(OneshotState {
        value: None,
        waker: None,
    }));
    (
        OneshotSender {
            state: Arc::clone(&state),
        },
        OneshotReceiver { state },
    )
}

pub struct PickerJob {
    pub request: PickerRequest,
    pub reply: OneshotSender<Option<CaptureTarget>>,
}

struct SessionData {
    options: SourceOptions,
    stream: Option<PwStreamHandle>,
    closed: bool,
}

type SessionMap = Arc<Mutex<HashMap<String, SessionData>>>;

struct PortalSessionIface {
    session_path: OwnedObjectPath,
    sessions: SessionMap,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Session")]
impl PortalSessionIface {
    #[zbus(property)]
    async fn version(&self) -> u32 {
        1
    }

    async fn close(
        &self,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let stream = {
            let mut map = self.sessions.lock().map_err(|_| {
                zbus::fdo::Error::Failed("Session lock poisoned".to_string())
            })?;
            if let Some(mut sess) = map.remove(self.session_path.as_str()) {
                sess.closed = true;
                sess.stream.take()
            } else {
                None
            }
        };
        if let Some(mut handle) = stream {
            handle.stop();
        }
        let _ = Self::closed(&emitter).await;
        let _ = server.remove::<PortalSessionIface, _>(self.session_path.as_ref()).await;
        Ok(())
    }

    #[zbus(signal)]
    async fn closed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
}

struct PortalRequestIface {
    request_path: OwnedObjectPath,
    cancel_flag: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl PortalRequestIface {
    async fn close(&self, #[zbus(object_server)] server: &zbus::ObjectServer) -> zbus::fdo::Result<()> {
        self.cancel_flag.store(true, Ordering::Relaxed);
        let _ = server.remove::<PortalRequestIface, _>(self.request_path.as_ref()).await;
        Ok(())
    }
}

pub struct ScreenCastPortal {
    sessions: SessionMap,
    picker_tx: mpsc::Sender<PickerJob>,
}

impl ScreenCastPortal {
    pub fn new(picker_tx: mpsc::Sender<PickerJob>) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            picker_tx,
        }
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCastPortal {
    #[zbus(property)]
    async fn available_source_types(&self) -> u32 {
        SOURCE_MONITOR | SOURCE_WINDOW
    }

    #[zbus(property)]
    async fn available_cursor_modes(&self) -> u32 {
        CURSOR_HIDDEN | CURSOR_EMBEDDED
    }

    #[zbus(property)]
    async fn version(&self) -> u32 {
        4
    }

    async fn create_session(
        &self,
        _handle: ObjectPath<'_>,
        session_handle: ObjectPath<'_>,
        _app_id: String,
        _options: HashMap<String, OwnedValue>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let key = session_handle.to_string();
        {
            let mut map = self.sessions.lock().map_err(|_| {
                zbus::fdo::Error::Failed("Session lock poisoned".to_string())
            })?;
            map.insert(
                key,
                SessionData {
                    options: SourceOptions::default(),
                    stream: None,
                    closed: false,
                },
            );
        }
        let iface = PortalSessionIface {
            session_path: OwnedObjectPath::from(session_handle.to_owned()),
            sessions: Arc::clone(&self.sessions),
        };
        let _ = server.at(session_handle, iface).await;
        Ok((RESPONSE_SUCCESS, HashMap::new()))
    }

    async fn select_sources(
        &self,
        _handle: ObjectPath<'_>,
        session_handle: ObjectPath<'_>,
        _app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let parsed = parse_source_options(&options);
        let mut map = self.sessions.lock().map_err(|_| {
            zbus::fdo::Error::Failed("Session lock poisoned".to_string())
        })?;
        let Some(sess) = map.get_mut(session_handle.as_str()) else {
            return Ok((RESPONSE_OTHER, HashMap::new()));
        };
        sess.options = parsed;
        Ok((RESPONSE_SUCCESS, HashMap::new()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn start(
        &self,
        handle: ObjectPath<'_>,
        session_handle: ObjectPath<'_>,
        app_id: String,
        _parent_window: String,
        _options: HashMap<String, OwnedValue>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let opts = {
            let map = self.sessions.lock().map_err(|_| {
                zbus::fdo::Error::Failed("Session lock poisoned".to_string())
            })?;
            let Some(sess) = map.get(session_handle.as_str()) else {
                return Ok((RESPONSE_OTHER, HashMap::new()));
            };
            if sess.closed {
                return Ok((RESPONSE_CANCELLED, HashMap::new()));
            }
            sess.options
        };

        let Ok((windows, monitors)) = enumerate_targets() else {
            return Ok((RESPONSE_OTHER, HashMap::new()));
        };

        let allow_monitors = (opts.types & SOURCE_MONITOR) != 0;
        let allow_windows = (opts.types & SOURCE_WINDOW) != 0;
        if (!allow_monitors || monitors.is_empty()) && (!allow_windows || windows.is_empty()) {
            return Ok((RESPONSE_CANCELLED, HashMap::new()));
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let req_path = OwnedObjectPath::from(handle.to_owned());
        let _ = server
            .at(
                handle,
                PortalRequestIface {
                    request_path: req_path.clone(),
                    cancel_flag: Arc::clone(&cancel_flag),
                },
            )
            .await;

        let (reply_tx, reply_rx) = oneshot();
        let job = PickerJob {
            request: PickerRequest {
                app_id,
                allow_monitors,
                allow_windows,
                windows,
                monitors,
                cancel_flag: Arc::clone(&cancel_flag),
            },
            reply: reply_tx,
        };
        if self.picker_tx.send(job).is_err() {
            let _ = server.remove::<PortalRequestIface, _>(req_path.as_ref()).await;
            return Ok((RESPONSE_OTHER, HashMap::new()));
        }

        let chosen = reply_rx.await.flatten();
        let _ = server.remove::<PortalRequestIface, _>(req_path.as_ref()).await;
        if cancel_flag.load(Ordering::Relaxed) {
            return Ok((RESPONSE_CANCELLED, HashMap::new()));
        }
        let Some(target) = chosen else {
            return Ok((RESPONSE_CANCELLED, HashMap::new()));
        };

        let (source_type, init_w, init_h) = match &target {
            CaptureTarget::Window { .. } => (SOURCE_WINDOW, 1280, 720),
            CaptureTarget::Monitor { width, height, .. } => (SOURCE_MONITOR, *width, *height),
        };
        let include_cursor = opts.cursor_mode != CURSOR_HIDDEN;

        let sess_key = session_handle.to_string();
        let sess_path = OwnedObjectPath::from(session_handle.to_owned());
        let sessions_for_close = Arc::clone(&self.sessions);
        let conn_for_close = conn.clone();
        let on_closed = Box::new(move || {
            let removed = sessions_for_close
                .lock()
                .ok()
                .and_then(|mut m| m.remove(&sess_key));
            if removed.is_some() {
                let _ = zbus::block_on(conn_for_close.emit_signal(
                    None::<&str>,
                    sess_path.as_ref(),
                    "org.freedesktop.impl.portal.Session",
                    "Closed",
                    &(),
                ));
            }
        });

        let (node_id, mut pw_handle) =
            match start_pipewire_stream(target, include_cursor, init_w, init_h, on_closed) {
                Ok(res) => res,
                Err(err) => {
                    eprintln!("rx-portal: PipeWire stream failed: {err}");
                    return Ok((RESPONSE_OTHER, HashMap::new()));
                }
            };

        let attached = {
            let mut map = self.sessions.lock().map_err(|_| {
                zbus::fdo::Error::Failed("Session lock poisoned".to_string())
            })?;
            if let Some(sess) = map.get_mut(session_handle.as_str()) {
                if sess.closed {
                    false
                } else {
                    sess.stream = Some(pw_handle);
                    return Ok((
                        RESPONSE_SUCCESS,
                        build_streams_result(node_id, source_type, init_w, init_h),
                    ));
                }
            } else {
                false
            }
        };
        if !attached {
            pw_handle.stop();
        }
        Ok((RESPONSE_CANCELLED, HashMap::new()))
    }
}
