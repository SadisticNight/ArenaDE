//! Wayland `wl_shm` double-buffered presentation and reusable `xdg-shell` / `wlr-layer-shell` /
//! `org_kde_plasma_shell` runners.

use core::fmt;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena, InlineStr};
pub use smithay_client_toolkit;
use smithay_client_toolkit::dispatch2::Dispatch2;
pub use smithay_client_toolkit::reexports::calloop;
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use wayland_backend::client::WaylandError;
use smithay_client_toolkit::reexports::protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay_client_toolkit::reexports::protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{
        Event as ExtWorkspaceGroupEvent, ExtWorkspaceGroupHandleV1,
    },
    ext_workspace_handle_v1::{
        Event as ExtWorkspaceEvent, ExtWorkspaceHandleV1, State as ExtWorkspaceState,
    },
    ext_workspace_manager_v1::{Event as ExtWorkspaceManagerEvent, ExtWorkspaceManagerV1},
};
pub use smithay_client_toolkit::seat::pointer::CursorIcon;
pub use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::{
    xdg_positioner::{
        Anchor as XdgPosAnchor, ConstraintAdjustment, Gravity as XdgPosGravity,
    },
    xdg_toplevel::ResizeEdge as XdgResizeEdge,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region, Surface},
    data_device_manager::{
        data_device::{DataDevice, DataDeviceData, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::{DataSourceData, DataSourceHandler, DragSource},
        DataDeviceManagerState, WritePipe,
    },
    delegate_registry,
    foreign_toplevel_list::{ForeignToplevelList, ForeignToplevelListHandler},
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer},
        Capability, SeatHandler, SeatState,
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shell::{
        wlr_layer::{
            LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure, SurfaceKind,
        },
        xdg::{
            popup::{Popup, PopupConfigure, PopupHandler},
            window::{DecorationMode, Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgPositioner, XdgShell, XdgSurface,
        },
        WaylandSurface,
    },
    shm::{
        slot::{ActivateSlotError, Buffer, CreateBufferError, SlotPool},
        CreatePoolError, Shm, ShmHandler,
    },
};
pub use wayland_client;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{
    wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource,
    wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use wayland_client::{Connection, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{ContentHint, ContentPurpose, Event as TextInputEvent, ZwpTextInputV3},
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols_plasma::blur::client::{org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager};
use wayland_protocols_plasma::plasma_shell::client::{
    org_kde_plasma_shell::OrgKdePlasmaShell,
    org_kde_plasma_surface::{OrgKdePlasmaSurface, PanelBehavior, Role as PlasmaRole},
};
use wayland_protocols_plasma::plasma_window_management::client::{
    org_kde_plasma_window::{Event as PlasmaWinEvent, OrgKdePlasmaWindow},
    org_kde_plasma_window_management::{Event as PlasmaWmEvent, OrgKdePlasmaWindowManagement},
};
use wayland_protocols_wlr::{
    foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{
            Event as WlrToplevelEvent, State as WlrToplevelState, ZwlrForeignToplevelHandleV1,
        },
        zwlr_foreign_toplevel_manager_v1::{
            Event as WlrToplevelMgrEvent, ZwlrForeignToplevelManagerV1,
        },
    },
    layer_shell::v1::client::zwlr_layer_surface_v1::Anchor as WlrLayerAnchor,
};

use crate::canvas::{SurfaceCanvas, TextAlign, TextEngine};
use crate::config::ArenaConfig;
use crate::input::InputState;
use crate::theme::{ColorRgba, Theme, UiRect};

/// Linux `BTN_LEFT` event code for primary mouse button clicks.
const BTN_LEFT: u32 = 0x110;

/// Linux `BTN_RIGHT` event code for secondary/context mouse button clicks.
const BTN_RIGHT: u32 = 0x111;

/// Bitmask value of `org_kde_plasma_window_management::state::active`.
const PLASMA_WIN_STATE_ACTIVE: u32 = 0x1;

/// Bitmask value of `org_kde_plasma_window_management::state::minimized`.
const PLASMA_WIN_STATE_MINIMIZED: u32 = 0x2;

/// Bitmask value of `org_kde_plasma_window_management::state::maximized`.
const PLASMA_WIN_STATE_MAXIMIZED: u32 = 0x4;

/// Bitmask value of `org_kde_plasma_window_management::state::skiptaskbar`.
const PLASMA_WIN_STATE_SKIPTASKBAR: u32 = 0x1000;

/// Bitmask value of `org_kde_plasma_window_management::state::demands_attention`.
const PLASMA_WIN_STATE_DEMANDS_ATTENTION: u32 = 0x200;

/// Error returned while creating or presenting a Wayland shared-memory surface buffer.
#[derive(Debug)]
pub enum ShmPresentError {
    CreatePool(CreatePoolError),
    CreateBuffer(CreateBufferError),
    ActivateSlot(ActivateSlotError),
}

impl fmt::Display for ShmPresentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreatePool(e) => write!(f, "failed to create wl_shm pool: {e:?}"),
            Self::CreateBuffer(e) => write!(f, "failed to create wl_shm buffer: {e:?}"),
            Self::ActivateSlot(e) => write!(f, "failed to attach wl_shm buffer: {e:?}"),
        }
    }
}

impl std::error::Error for ShmPresentError {}

impl From<CreatePoolError> for ShmPresentError {
    fn from(value: CreatePoolError) -> Self {
        Self::CreatePool(value)
    }
}

impl From<CreateBufferError> for ShmPresentError {
    fn from(value: CreateBufferError) -> Self {
        Self::CreateBuffer(value)
    }
}

impl From<ActivateSlotError> for ShmPresentError {
    fn from(value: ActivateSlotError) -> Self {
        Self::ActivateSlot(value)
    }
}

/// Ping-pong `wl_shm` buffer manager for presenting a [`SurfaceCanvas`] onto a [`wl_surface::WlSurface`].
#[derive(Debug)]
pub struct ShmSurfaceBuffer {
    pool: SlotPool,
    buffers: [Option<Buffer>; 2],
    format: wl_shm::Format,
}

impl ShmSurfaceBuffer {
    /// Creates a new shared-memory buffer pool sized initially for `width x height` ARGB8888 pixels.
    pub fn new(shm: &Shm, width: u32, height: u32) -> Result<Self, ShmPresentError> {
        let initial_bytes = (width.max(1) as usize) * (height.max(1) as usize) * 4;
        let pool = SlotPool::new(initial_bytes, shm)?;
        Ok(Self {
            pool,
            buffers: [None, None],
            format: if shm.formats().contains(&wl_shm::Format::Abgr8888) {
                wl_shm::Format::Abgr8888
            } else {
                wl_shm::Format::Argb8888
            },
        })
    }

    fn update_format(&mut self, shm: &Shm) {
        let format = if shm.formats().contains(&wl_shm::Format::Abgr8888) {
            wl_shm::Format::Abgr8888
        } else {
            wl_shm::Format::Argb8888
        };
        if self.format != format {
            self.invalidate();
            self.format = format;
        }
    }

    /// Invalidates cached buffers so the next frame allocates buffers at the new dimensions.
    pub fn invalidate(&mut self) {
        self.buffers = [None, None];
    }

    /// Blits `canvas` into a free `wl_shm` buffer, damages the surface, attaches, and commits.
    pub fn present(
        &mut self,
        canvas: &SurfaceCanvas,
        surface: &wl_surface::WlSurface,
    ) -> Result<bool, ShmPresentError> {
        self.present_with_caption(canvas, None, surface)
    }
    fn present_with_caption(
        &mut self,
        canvas: &SurfaceCanvas,
        caption: Option<&SurfaceCanvas>,
        surface: &wl_surface::WlSurface,
    ) -> Result<bool, ShmPresentError> {
        let width = canvas.width() as i32;
        let height = (canvas.height() + caption.map_or(0, SurfaceCanvas::height)) as i32;
        let stride = width * 4;

        let idx = if self.buffers[0]
            .as_ref()
            .is_none_or(|buf| self.pool.canvas(buf).is_some())
        {
            0
        } else if self.buffers[1]
            .as_ref()
            .is_none_or(|buf| self.pool.canvas(buf).is_some())
        {
            1
        } else {
            // Keep the two slots bounded even when the compositor retains both.
            surface.commit();
            return Ok(false);
        };

        let needs_alloc = match &self.buffers[idx] {
            Some(buf) => buf.stride() != stride || buf.height() != height,
            None => true,
        };
        if needs_alloc {
            self.buffers[idx] = None;
            let (buf, pixels) = self
                .pool
                .create_buffer(width, height, stride, self.format)?;
            let (top, body) = pixels.split_at_mut(caption.map_or(0, |c| c.pixmap().data().len()));
            if self.format == wl_shm::Format::Abgr8888 {
                if let Some(header) = caption {
                    copy_rgba_pixels(top, header.pixmap().data());
                }
                copy_rgba_pixels(body, canvas.pixmap().data());
            } else {
                if let Some(header) = caption {
                    header.blit_to_wayland_argb8888(top);
                }
                canvas.blit_to_wayland_argb8888(body);
            }
            buf.attach_to(surface)?;
            surface.damage_buffer(0, 0, width, height);
            surface.commit();
            self.buffers[idx] = Some(buf);
            return Ok(true);
        }

        let slot_buf = self.buffers[idx].take().expect("checked Some above");
        if let Some(pixels) = self.pool.canvas(&slot_buf) {
            let (top, body) = pixels.split_at_mut(caption.map_or(0, |c| c.pixmap().data().len()));
            if self.format == wl_shm::Format::Abgr8888 {
                if let Some(header) = caption {
                    copy_rgba_pixels(top, header.pixmap().data());
                }
                copy_rgba_pixels(body, canvas.pixmap().data());
            } else {
                if let Some(header) = caption {
                    header.blit_to_wayland_argb8888(top);
                }
                canvas.blit_to_wayland_argb8888(body);
            }
            slot_buf.attach_to(surface)?;
            surface.damage_buffer(0, 0, width, height);
            surface.commit();
            self.buffers[idx] = Some(slot_buf);
            Ok(true)
        } else {
            self.buffers[idx] = Some(slot_buf);
            surface.commit();
            Ok(false)
        }
    }
}

// SlotPool may include trailing alignment bytes beyond stride * height.
fn copy_rgba_pixels(destination: &mut [u8], source: &[u8]) {
    destination[..source.len()].copy_from_slice(source);
}

#[cfg(test)]
mod pixel_copy_tests {
    #[test]
    fn shm_alignment_padding_is_not_part_of_the_image() {
        let source = [17u8; 28];
        let mut destination = [0u8; 32];
        super::copy_rgba_pixels(&mut destination, &source);
        assert_eq!(&destination[..28], &source);
        assert_eq!(&destination[28..], &[0; 4]);
    }
}

/// Anchor edge/gravity for a Wayland `xdg_popup`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum PopupGravity {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
    Top,
    Bottom,
    Left,
    Right,
}

/// Request to open a real Wayland `xdg_popup` anchored to `anchor_rect` (in parent surface coords).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PopupRequest {
    pub anchor_rect: UiRect,
    pub width: u32,
    pub height: u32,
    pub gravity: PopupGravity,
    pub grab: bool,
}

/// Command emitted by an app handler to open or close its `xdg_popup`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PopupCommand {
    Open(PopupRequest),
    /// Fill the panel output up to the edge of the parent layer surface.
    OpenWorkArea,
    Close,
}

/// Window edge or corner for an interactive `xdg_toplevel::resize` request.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl From<ResizeEdge> for XdgResizeEdge {
    fn from(edge: ResizeEdge) -> Self {
        match edge {
            ResizeEdge::Top => Self::Top,
            ResizeEdge::Bottom => Self::Bottom,
            ResizeEdge::Left => Self::Left,
            ResizeEdge::Right => Self::Right,
            ResizeEdge::TopLeft => Self::TopLeft,
            ResizeEdge::TopRight => Self::TopRight,
            ResizeEdge::BottomLeft => Self::BottomLeft,
            ResizeEdge::BottomRight => Self::BottomRight,
        }
    }
}

/// Interactive window-management command emitted by a client-decorated `XdgAppHandler`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    StartMove,
    StartResize(ResizeEdge),
    Minimize,
    ToggleMaximize,
    ShowWindowMenu(i32, i32),
}

/// Configuration for a single-window `xdg-shell` Wayland application.
#[derive(Clone, Debug)]
pub struct XdgWindowConfig<'a> {
    pub title: &'a str,
    pub app_id: &'a str,
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
}

/// Active IME composition pre-edit buffer delivered via `zwp_text_input_v3`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImePreedit {
    pub text: InlineStr<256>,
    pub cursor_begin: i32,
    pub cursor_end: i32,
}

/// Atomic Wayland `zwp_text_input_v3` update committed on `done`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImeEvent {
    pub commit: InlineStr<256>,
    pub preedit: ImePreedit,
    pub delete_before: u32,
    pub delete_after: u32,
}

/// Thread-safe handle used by background workers to wake the `calloop` UI event loop.
#[derive(Clone, Debug)]
pub struct WakeHandle {
    ping: calloop::ping::Ping,
}

impl WakeHandle {
    /// Signals the UI event loop to wake from epoll wait immediately.
    pub fn wake(&self) {
        self.ping.ping();
    }
}

const APPLICATION_DRAG_MIME: &str = "application/x-arenade-launcher";

/// Request to start an outgoing Wayland drag-and-drop operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragRequest {
    pub uri_list: String,
    pub application: bool,
    pub copy_only: bool,
    pub label: InlineStr<64>,
    pub is_dir: bool,
}

/// Completed incoming Wayland `wl_data_device` drop carrying `file://` paths.
#[derive(Clone, Debug, PartialEq)]
pub struct DropEvent {
    pub x: f32,
    pub y: f32,
    pub paths: Vec<std::path::PathBuf>,
    pub is_move: bool,
}

/// Formats filesystem paths into an RFC 2483 `text/uri-list` payload (`file:///...\r\n`).
#[must_use]
pub fn paths_to_uri_list<'a, I: IntoIterator<Item = &'a str>>(paths: I) -> String {
    let mut out = String::new();
    for p in paths {
        if p.is_empty() {
            continue;
        }
        out.push_str("file://");
        for &b in p.as_bytes() {
            let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
            if safe {
                out.push(b as char);
            } else {
                use core::fmt::Write as _;
                let _ = write!(out, "%{b:02X}");
            }
        }
        out.push_str("\r\n");
    }
    out
}

fn ensure_rfc2483_uri_list(raw: &str) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("file://") {
            for path in parse_uri_list(trimmed) {
                if let Some(s) = path.to_str() {
                    out.push_str(&paths_to_uri_list([s]));
                }
            }
        } else {
            out.push_str(&paths_to_uri_list([trimmed]));
        }
    }
    out
}

/// Parses an RFC 2483 `text/uri-list` payload into local filesystem paths.
#[must_use]
pub fn parse_uri_list(raw: &str) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let rest = if let Some(r) = trimmed.strip_prefix("file://localhost") {
            r
        } else if let Some(r) = trimmed.strip_prefix("file://") {
            r
        } else {
            continue;
        };
        let bytes = rest.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let (Some(h), Some(l)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    decoded.push(((h << 4) | l) as u8);
                    i += 3;
                    continue;
                }
            }
            decoded.push(bytes[i]);
            i += 1;
        }
        if let Ok(path_str) = String::from_utf8(decoded) {
            if !path_str.is_empty() {
                out.push(std::path::PathBuf::from(path_str));
            }
        }
    }
    out
}

struct PendingDndRead {
    x: f32,
    y: f32,
    is_move: bool,
    offer: DragOffer,
    rx: std::sync::mpsc::Receiver<String>,
}

struct ActiveDragIcon {
    surface: wl_surface::WlSurface,
    _shm_buf: ShmSurfaceBuffer,
}

fn draw_drag_icon_surface(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    theme: &Theme,
    label: &str,
    is_dir: bool,
) {
    canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
    let card = UiRect::new(12.0, 6.0, 174.0, 26.0);
    let bg = ColorRgba::rgba(theme.bg_panel.r, theme.bg_panel.g, theme.bg_panel.b, 238);
    canvas.draw_rounded_box_sdf(
        card,
        theme.border_radius.max(4.0),
        Some((bg, bg)),
        1.0,
        Some(theme.accent),
    );
    let ir = UiRect::new(card.x + 6.0, card.y + 5.0, 16.0, 16.0);
    if is_dir {
        canvas.fill_rounded_rect(
            UiRect::new(ir.x + 1.0, ir.y + 2.0, 7.0, 3.0),
            1.5,
            ColorRgba::rgb(0x1E, 0x5E, 0xB8),
        );
        canvas.fill_rounded_rect(
            UiRect::new(ir.x + 1.0, ir.y + 4.0, 14.0, 10.0),
            2.0,
            ColorRgba::rgb(0x2B, 0x7A, 0xE2),
        );
    } else {
        canvas.fill_rounded_rect(
            UiRect::new(ir.x + 3.0, ir.y + 1.0, 10.0, 13.0),
            2.0,
            ColorRgba::rgb(0xD8, 0xDE, 0xE9),
        );
        canvas.fill_rect(
            UiRect::new(ir.x + 5.0, ir.y + 5.0, 6.0, 1.5),
            ColorRgba::rgb(0x64, 0x74, 0x8B),
        );
        canvas.fill_rect(
            UiRect::new(ir.x + 5.0, ir.y + 8.0, 4.5, 1.5),
            ColorRgba::rgb(0x64, 0x74, 0x8B),
        );
    }
    let display_label = if label.is_empty() { "Archivo" } else { label };
    canvas.draw_text_aligned(
        text,
        display_label,
        UiRect::new(card.x + 26.0, card.y + 2.0, card.w - 32.0, card.h - 4.0),
        theme.text_primary,
        (theme.font_size - 1.5).max(11.0),
        theme.line_height,
        TextAlign::Left,
    );
}

struct DndRuntime {
    manager: Option<DataDeviceManagerState>,
    device: Option<DataDevice>,
    active_source: Option<DragSource>,
    active_icon: Option<ActiveDragIcon>,
    active_payload: String,
    active_copy_only: bool,
    last_hover_pos: (f32, f32),
    pending_reads: Vec<PendingDndRead>,
    waker: Option<WakeHandle>,
}

impl DndRuntime {
    fn new(manager: Option<DataDeviceManagerState>) -> Self {
        Self {
            manager,
            device: None,
            active_source: None,
            active_icon: None,
            active_payload: String::new(),
            active_copy_only: false,
            last_hover_pos: (0.0, 0.0),
            pending_reads: Vec::new(),
            waker: None,
        }
    }

    fn set_waker(&mut self, waker: WakeHandle) {
        self.waker = Some(waker);
    }

    fn has_pending_reads(&self) -> bool {
        !self.pending_reads.is_empty()
    }

    fn ensure_device<D>(&mut self, qh: &QueueHandle<D>, seat: &wl_seat::WlSeat)
    where
        D: wayland_client::Dispatch<WlDataDevice, DataDeviceData> + 'static,
    {
        if self.device.is_none() {
            if let Some(ref mgr) = self.manager {
                self.device = Some(mgr.get_data_device(qh, seat));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_drag<D>(
        &mut self,
        qh: &QueueHandle<D>,
        compositor: &CompositorState,
        shm: &Shm,
        theme: &Theme,
        text: &mut TextEngine,
        surface: &wl_surface::WlSurface,
        serial: u32,
        req: DragRequest,
    ) -> bool
    where
        D: wayland_client::Dispatch<WlDataSource, DataSourceData<()>>
            + wayland_client::Dispatch<
                wl_surface::WlSurface,
                smithay_client_toolkit::compositor::SurfaceData<()>,
            > + 'static,
    {
        let payload = ensure_rfc2483_uri_list(&req.uri_list);
        if serial == 0 || payload.is_empty() {
            return false;
        }
        let (Some(mgr), Some(dev)) = (self.manager.as_ref(), self.device.as_ref()) else {
            return false;
        };
        if let Some(old_icon) = self.active_icon.take() {
            old_icon.surface.destroy();
        }
        let actions = if req.copy_only {
            DndAction::Copy
        } else {
            DndAction::Copy | DndAction::Move
        };
        let mut mimes = vec!["text/uri-list", "text/plain;charset=utf-8", "UTF8_STRING"];
        if req.application {
            mimes.push(APPLICATION_DRAG_MIME);
        }
        let source = mgr.create_drag_and_drop_source(qh, mimes, actions);
        let icon_w = 188u32;
        let icon_h = 34u32;
        let prepared_icon = SurfaceCanvas::new(icon_w, icon_h).and_then(|mut canvas| {
            let shm_buf = ShmSurfaceBuffer::new(shm, icon_w, icon_h).ok()?;
            draw_drag_icon_surface(&mut canvas, text, theme, req.label.as_str(), req.is_dir);
            let icon_surface = compositor.create_surface(qh);
            if let Ok(region) = Region::new(compositor) {
                icon_surface.set_input_region(Some(region.wl_region()));
            }
            Some((icon_surface, canvas, shm_buf))
        });
        if let Some((icon_surface, canvas, mut shm_buf)) = prepared_icon {
            source.start_drag(dev, surface, Some(&icon_surface), serial);
            if shm_buf.present(&canvas, &icon_surface).is_ok() {
                self.active_icon = Some(ActiveDragIcon {
                    surface: icon_surface,
                    _shm_buf: shm_buf,
                });
            } else {
                icon_surface.destroy();
            }
        } else {
            source.start_drag(dev, surface, None, serial);
        }
        self.active_payload = payload;
        self.active_copy_only = req.copy_only;
        self.active_source = Some(source);
        true
    }

    fn handle_send_request(&self, source: &WlDataSource, mime: &str, mut fd: WritePipe) {
        if self
            .active_source
            .as_ref()
            .is_some_and(|s| s.inner() == source)
        {
            use std::io::Write as _;
            let normalized = ensure_rfc2483_uri_list(&self.active_payload);
            if mime == "text/uri-list" {
                let _ = fd.write_all(normalized.as_bytes());
            } else {
                let paths = parse_uri_list(&normalized);
                let mut plain = String::new();
                for (i, p) in paths.iter().enumerate() {
                    if i > 0 {
                        plain.push('\n');
                    }
                    plain.push_str(&p.to_string_lossy());
                }
                let _ = fd.write_all(plain.as_bytes());
            }
        }
    }

    fn handle_source_done(&mut self, source: &WlDataSource) -> bool {
        if self
            .active_source
            .as_ref()
            .is_some_and(|s| s.inner() == source)
        {
            self.active_source = None;
            self.active_payload.clear();
            self.active_copy_only = false;
            if let Some(icon) = self.active_icon.take() {
                icon.surface.destroy();
            }
            true
        } else {
            false
        }
    }

    fn handle_enter(
        &mut self,
        x: f64,
        y: f64,
        mod_ctrl: bool,
        accepts_drop: bool,
    ) -> Option<(f32, f32)> {
        self.last_hover_pos = (x as f32, y as f32);
        let offer = self.device.as_ref()?.data().drag_offer()?;
        if !accepts_drop {
            offer.accept_mime_type(offer.serial, None);
            offer.set_actions(DndAction::empty(), DndAction::empty());
            return Some((x as f32, y as f32));
        }
        let has_uri = offer.with_mime_types(|mimes| mimes.iter().any(|m| m == "text/uri-list"));
        if has_uri {
            let preferred = if mod_ctrl || self.offers_application() {
                DndAction::Copy
            } else {
                DndAction::Move
            };
            offer.accept_mime_type(offer.serial, Some("text/uri-list".to_string()));
            offer.set_actions(DndAction::Copy | DndAction::Move, preferred);
            Some((x as f32, y as f32))
        } else {
            offer.accept_mime_type(offer.serial, None);
            None
        }
    }

    fn handle_motion(
        &mut self,
        x: f64,
        y: f64,
        mod_ctrl: bool,
        accepts_drop: bool,
    ) -> Option<(f32, f32)> {
        self.last_hover_pos = (x as f32, y as f32);
        let offer = self.device.as_ref()?.data().drag_offer()?;
        if !accepts_drop {
            return Some((x as f32, y as f32));
        }
        let has_uri = offer.with_mime_types(|mimes| mimes.iter().any(|m| m == "text/uri-list"));
        if has_uri {
            let preferred = if mod_ctrl || self.offers_application() {
                DndAction::Copy
            } else {
                DndAction::Move
            };
            offer.set_actions(DndAction::Copy | DndAction::Move, preferred);
            Some((x as f32, y as f32))
        } else {
            None
        }
    }

    fn update_preferred_action(&self, mod_ctrl: bool, accepts_drop: bool) -> bool {
        if !accepts_drop {
            return self.active_source.is_some();
        }
        let Some(offer) = self.device.as_ref().and_then(|d| d.data().drag_offer()) else {
            return self.active_source.is_some();
        };
        let has_uri = offer.with_mime_types(|mimes| mimes.iter().any(|m| m == "text/uri-list"));
        if has_uri {
            let preferred = if mod_ctrl || self.offers_application() {
                DndAction::Copy
            } else {
                DndAction::Move
            };
            offer.set_actions(DndAction::Copy | DndAction::Move, preferred);
            true
        } else {
            self.active_source.is_some()
        }
    }

    fn offers_application(&self) -> bool {
        self.device
            .as_ref()
            .and_then(|d| d.data().drag_offer())
            .is_some_and(|offer| {
                offer
                    .with_mime_types(|mimes| mimes.iter().any(|mime| mime == APPLICATION_DRAG_MIME))
            })
    }

    fn reject_drop(&mut self) {
        if let Some(offer) = self.device.as_ref().and_then(|d| d.data().drag_offer()) {
            offer.destroy();
        }
    }

    fn handle_drop(&mut self, conn: &Connection, mod_ctrl: bool) {
        let Some(offer) = self.device.as_ref().and_then(|d| d.data().drag_offer()) else {
            return;
        };
        let has_uri = offer.with_mime_types(|mimes| mimes.iter().any(|m| m == "text/uri-list"));
        if !has_uri {
            offer.destroy();
            return;
        }
        let is_move = if mod_ctrl || offer.selected_action == DndAction::Copy {
            false
        } else if offer.selected_action == DndAction::Move {
            true
        } else {
            self.active_source.is_some() && !self.active_copy_only
        };
        let drop_pos = self.last_hover_pos;
        match offer.receive("text/uri-list".to_string()) {
            Ok(mut pipe) => {
                let _ = conn.flush();
                let (tx, rx) = std::sync::mpsc::channel();
                let waker = self.waker.clone();
                std::thread::spawn(move || {
                    let mut buf = String::new();
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut buf);
                    let _ = tx.send(buf);
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
                self.pending_reads.push(PendingDndRead {
                    x: drop_pos.0,
                    y: drop_pos.1,
                    is_move,
                    offer,
                    rx,
                });
            }
            Err(_) => {
                offer.destroy();
            }
        }
    }

    fn poll_drops(&mut self) -> Vec<DropEvent> {
        let mut completed = Vec::new();
        let mut i = 0;
        while i < self.pending_reads.len() {
            match self.pending_reads[i].rx.try_recv() {
                Ok(raw) => {
                    let item = self.pending_reads.swap_remove(i);
                    item.offer.finish();
                    item.offer.destroy();
                    let paths = parse_uri_list(&raw);
                    if !paths.is_empty() {
                        completed.push(DropEvent {
                            x: item.x,
                            y: item.y,
                            paths,
                            is_move: item.is_move,
                        });
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let item = self.pending_reads.swap_remove(i);
                    item.offer.destroy();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    i += 1;
                }
            }
        }
        completed
    }
}

/// Margin `(top, right, bottom, left)` and `(width, height)` update for dynamic surfaces.
pub type LayerGeometryUpdate = ((i32, i32, i32, i32), (u32, u32));

/// Callback trait implemented by Phase 2 ephemeral `xdg-shell` applications.
pub trait XdgAppHandler {
    /// Temporarily deliver compositor shortcuts to the focused shortcut editor.
    fn capturing_global_shortcut(&self) -> bool {
        false
    }

    /// Return false to keep the window open while confirming unsaved changes.
    fn close_requested(&mut self) -> bool {
        true
    }

    /// Update prepared pixels before entering frame().
    fn prepare_canvas(&mut self, _canvas: &mut SurfaceCanvas) {}
    /// Content-only or independently styled surfaces can skip the material buffer.
    fn uses_window_material(&self) -> bool {
        true
    }
    /// Opt in to compositor background blur; unavailable compositors keep opaque rendering.
    fn wants_background_blur(&self) -> bool {
        false
    }

    /// Reports whether the compositor accepted a background blur object at startup.
    fn set_background_blur_available(&mut self, _available: bool) {}

    /// Receives ordered key presses/repeats before widget input coalescing.
    /// Return true when consumed (for example, by a terminal PTY).
    fn keyboard_event(&mut self, _event: &KeyEvent, _input: &InputState) -> bool {
        false
    }

    /// Receives each main-surface pointer event in order, before widget coalescing.
    /// Return true when application state changed and needs repainting.
    fn pointer_event(&mut self, _event: &PointerEvent, _input: &InputState) -> bool {
        false
    }

    /// Updates application geometry outside the render hot path.
    fn on_resize(&mut self, _width: u32, _height: u32) {}

    /// Provides a [`WakeHandle`] so background workers can wake the `calloop` event loop immediately.
    fn set_waker(&mut self, _waker: WakeHandle) {}

    /// Invoked when `~/.config/arenade/config.toml` changes on disk.
    fn on_config_reload(&mut self, _cfg: &ArenaConfig) {}

    /// Collects completed background work without painting. Return true to request a frame.
    fn poll_background(&mut self) -> bool {
        false
    }

    /// Allows applications to suppress motion within an unchanged hover region.
    fn motion_redraw(&self, _old: (f32, f32), _new: (f32, f32)) -> bool {
        true
    }

    /// Renders one frame into `canvas`. Returning `false` closes the window and exits the loop.
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool;

    /// Optional command to open or close an `xdg_popup` anchored to this window.
    fn take_popup_command(&mut self) -> Option<PopupCommand> {
        None
    }

    /// Renders one frame into the active `xdg_popup` canvas. Returning `false` closes the popup.
    fn popup_frame(
        &mut self,
        _canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        _input: &InputState,
        _theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        false
    }

    /// Invoked when the compositor dismisses the `xdg_popup` (e.g. click outside or Escape).
    fn on_popup_closed(&mut self) {}

    /// Returns `true` when popup interaction requires the parent surface to redraw (e.g., cross-surface drag ghost).
    fn wants_parent_redraw(&self) -> bool {
        false
    }

    /// Optional Wayland input-region rectangle in surface-local coordinates.
    /// `None` means the entire surface accepts pointer input; an empty rect makes it click-through.
    fn input_region_rect(&self) -> Option<UiRect> {
        None
    }

    /// Optional dynamic `(margin, (width, height))` update for floating `Layer::Top` surfaces.
    fn take_geometry_update(&mut self) -> Option<LayerGeometryUpdate> {
        None
    }

    /// Optionally requests starting an outgoing Wayland `wl_data_device` drag-and-drop operation.
    fn take_drag_request(&mut self) -> Option<DragRequest> {
        None
    }

    /// Invoked when an outgoing Wayland DnD drag finishes or is cancelled.
    fn on_drag_end(&mut self) {}

    /// Whether this surface accepts and consumes incoming Wayland DnD drops.
    fn accepts_dnd_drop(&self) -> bool {
        true
    }

    fn accepts_application_drop(&self) -> bool {
        false
    }

    /// Invoked when an external Wayland DnD drag hovers over this surface.
    fn on_dnd_motion(&mut self, _x: f32, _y: f32) {}

    /// Invoked when an external Wayland DnD drag leaves this surface.
    fn on_dnd_leave(&mut self) {}

    /// Invoked when an external Wayland DnD drop completes with `file://` paths.
    fn on_dnd_drop(&mut self, _drop: DropEvent) {}

    /// Remaining duration until a pending internal hover timer expires.
    fn next_timer_timeout(&self) -> Option<Duration> {
        None
    }

    /// Invoked when [`Self::next_timer_timeout`] reaches zero. Return `true` to request a frame.
    fn on_timer_ready(&mut self) -> bool {
        false
    }

    /// Invoked when keyboard focus enters or leaves the application surface.
    fn on_focus_change(&mut self, _focused: bool) -> bool {
        false
    }

    /// Returns `true` when the surface should activate Wayland `zwp_text_input_v3`.
    fn wants_text_input(&self) -> bool {
        false
    }

    /// Surface-local cursor rectangle reported to the Wayland input method popup.
    fn ime_cursor_rect(&self) -> Option<UiRect> {
        None
    }

    /// Invoked when a Wayland `zwp_text_input_v3` commit/preedit event is finalized.
    fn on_ime_event(&mut self, _event: &ImeEvent) -> bool {
        false
    }

    /// Optional updated window title for the compositor titlebar.
    fn take_title_update(&mut self) -> Option<InlineStr<128>> {
        None
    }

    /// Notifies the application of compositor maximize/decoration state updates.
    fn on_window_state(&mut self, _maximized: bool, _client_decorations: bool) {}

    /// Optionally emits an interactive window move/resize/minimize/maximize command.
    fn take_window_command(&mut self) -> Option<WindowCommand> {
        None
    }

    /// Cursor shape requested by the application under the current pointer position.
    fn desired_cursor(&self) -> CursorIcon {
        CursorIcon::Default
    }
}

/// Configuration for a persistent `wlr-layer-shell` or `org_kde_plasma_shell` surface.
#[derive(Clone, Debug)]
pub struct LayerSurfaceConfig<'a> {
    pub namespace: &'a str,
    pub layer: Layer,
    pub anchor: Anchor,
    pub width: u32,
    pub height: u32,
    pub exclusive_zone: i32,
    pub keyboard_interactivity: KeyboardInteractivity,
    pub margin: (i32, i32, i32, i32),
    pub tick_interval: Duration,
}

/// Maximum number of virtual desktops tracked per KWin window.
pub const MAX_WINDOW_DESKTOPS: usize = 8;

/// Toplevel lifecycle notification delivered to [`LayerAppHandler::on_toplevel_event`].
#[derive(Clone, Debug)]
pub enum ToplevelEvent<'a> {
    Opened {
        id: &'a str,
        app_id: &'a str,
        title: &'a str,
    },
    Updated {
        id: &'a str,
        app_id: &'a str,
        title: &'a str,
    },
    State {
        id: &'a str,
        active: bool,
        minimized: bool,
        urgent: bool,
    },
    Desktop {
        id: &'a str,
        desktop: Option<usize>,
    },
    Closed {
        id: &'a str,
    },
}

/// Window management actions dispatched from `rx-panel` to the compositor.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ToplevelAction {
    Activate,
    ToggleMinimize,
    ToggleMaximize,
    Close,
}

/// Request identifying a target window and the action to apply.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ToplevelActionRequest {
    pub id: InlineStr<32>,
    pub action: ToplevelAction,
}

/// Callback trait implemented by Phase 3 persistent `wlr-layer-shell` / `kwin_wayland` daemons.
pub trait LayerAppHandler {
    /// Prepare resized material surfaces before entering the render arena.
    fn prepare_canvas(&mut self, _canvas: &mut SurfaceCanvas) {}
    fn uses_window_material(&self) -> bool {
        true
    }
    /// Provides the event-loop wake handle to background workers.
    fn set_waker(&mut self, _waker: WakeHandle) {}

    /// Imports completed background work before painting; true invalidates panel and popup.
    fn poll_background(&mut self) -> bool {
        false
    }

    /// Returns whether periodic application state changes need a new frame.
    fn on_tick(&mut self) -> bool {
        true
    }

    /// Invoked when `~/.config/arenade/config.toml` changes on disk.
    fn on_config_reload(&mut self, _cfg: &ArenaConfig) {}

    /// Invoked whenever the compositor reports an opened, updated, or closed toplevel window.
    fn on_toplevel_event(&mut self, _event: ToplevelEvent<'_>) {}

    /// Optionally returns a window identifier requested for focus activation.
    fn take_activation_request(&mut self) -> Option<InlineStr<32>> {
        None
    }

    /// Optionally returns a window management action (activate, minimize, maximize, close).
    fn take_toplevel_action(&mut self) -> Option<ToplevelActionRequest> {
        None
    }

    /// Supplies a compositor-native capture identifier for a known window.
    fn on_toplevel_capture_handle(&mut self, _id: &str, _handle: &str) {}

    /// Supplies the KWin desktop IDs for a window. An empty list means all desktops.
    fn on_toplevel_desktop_ids(
        &mut self,
        _id: &str,
        _desktops: &[InlineStr<64>; MAX_WINDOW_DESKTOPS],
    ) {
    }

    /// Invoked when `ext-workspace-v1` reports updated workspace state.
    fn on_workspace_state(&mut self, _current: usize, _count: usize) {}

    /// Optionally returns a 0-based workspace index requested for activation via `ext-workspace-v1`.
    fn take_workspace_activation(&mut self) -> Option<usize> {
        None
    }

    /// Optionally requests toggling Show Desktop (`Some(true)` = show desktop, `Some(false)` = restore).
    fn take_show_desktop_request(&mut self) -> Option<bool> {
        None
    }

    /// Renders one frame into `canvas`. Returning `false` closes the layer surface and exits.
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool;

    /// Optional command to open or close an `xdg_popup` anchored to this surface.
    fn take_popup_command(&mut self) -> Option<PopupCommand> {
        None
    }

    /// Renders one frame into the active `xdg_popup` canvas. Returning `false` closes the popup.
    fn popup_frame(
        &mut self,
        _canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        _input: &InputState,
        _theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        false
    }

    /// Actual popup bounds in parent surface coordinates, after compositor constraints.
    fn on_popup_geometry(&mut self, _bounds: UiRect) {}

    /// Invoked when the compositor dismisses the `xdg_popup` (e.g. click outside or Escape).
    fn on_popup_closed(&mut self) {}

    /// Returns `true` when popup interaction requires the parent surface to redraw (e.g., cross-surface drag ghost).
    fn wants_parent_redraw(&self) -> bool {
        false
    }

    /// Optional Wayland input-region rectangle in surface-local coordinates.
    /// `None` means the entire surface accepts pointer input; an empty rect makes it click-through.
    fn input_region_rect(&self) -> Option<UiRect> {
        None
    }

    /// Optional dynamic `(margin, (width, height))` update for floating `Layer::Top` surfaces.
    fn take_geometry_update(&mut self) -> Option<LayerGeometryUpdate> {
        None
    }

    /// Called before mapping, so an app can capture a small CPU backdrop without
    /// including itself. Native blur availability avoids keeping a duplicate image.
    fn prepare_background(&mut self, _size: (u32, u32), _origin: (i32, i32), _native_blur: bool) {}

    /// Optional Wayland blur-region rectangle in surface-local coordinates (`org_kde_kwin_blur`).
    /// `None` keeps the default surface blur behavior.
    fn blur_region_rect(&self, _width: u32, _height: u32) -> Option<UiRect> {
        None
    }

    /// Optional Wayland blur-region rectangles (`[rect; 2]` + active count) for an open popup.
    /// `None` blurs the full popup surface.
    fn popup_blur_rects(&self, _width: u32, _height: u32) -> Option<([UiRect; 2], usize)> {
        None
    }

    /// Optionally requests starting an outgoing Wayland `wl_data_device` drag-and-drop operation.
    fn take_drag_request(&mut self) -> Option<DragRequest> {
        None
    }

    /// Invoked when an outgoing Wayland DnD drag finishes or is cancelled.
    fn on_drag_end(&mut self) {}

    /// Whether this surface accepts and consumes incoming Wayland DnD drops.
    fn accepts_dnd_drop(&self) -> bool {
        true
    }

    fn accepts_application_drop(&self) -> bool {
        false
    }

    /// Invoked when an external Wayland DnD drag hovers over this surface.
    fn on_dnd_motion(&mut self, _x: f32, _y: f32) {}

    /// Invoked when an external Wayland DnD drag leaves this surface.
    fn on_dnd_leave(&mut self) {}

    /// Invoked when an external Wayland DnD drop completes with `file://` paths.
    fn on_dnd_drop(&mut self, _drop: DropEvent) {}

    /// Remaining duration until a pending internal hover timer expires.
    fn next_timer_timeout(&self) -> Option<Duration> {
        None
    }

    /// Invoked when [`Self::next_timer_timeout`] reaches zero. Return `true` to request a frame.
    fn on_timer_ready(&mut self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScreenshotCapture {
    path: std::path::PathBuf,
    frames_remaining: u32,
    exit_after: bool,
}

fn parse_screenshot_config(
    path: Option<&std::ffi::OsStr>,
    exit: Option<&std::ffi::OsStr>,
    frames: Option<&std::ffi::OsStr>,
) -> Option<ScreenshotCapture> {
    let path = path.filter(|v| !v.is_empty())?;
    let exit_after = exit.is_some_and(|v| {
        let s = v.to_string_lossy();
        s == "1" || s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("yes")
    });
    let frames_remaining = frames
        .and_then(|v| v.to_str())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 600);
    Some(ScreenshotCapture {
        path: std::path::PathBuf::from(path),
        frames_remaining,
        exit_after,
    })
}

fn screenshot_config_from_env() -> Option<ScreenshotCapture> {
    parse_screenshot_config(
        std::env::var_os("ARENADE_SCREENSHOT").as_deref(),
        std::env::var_os("ARENADE_SCREENSHOT_EXIT").as_deref(),
        std::env::var_os("ARENADE_SCREENSHOT_FRAMES").as_deref(),
    )
}

struct CommonUiRuntime {
    caption: Option<crate::caption::Caption>,
    caption_action: Option<crate::caption::Action>,
    materials_enabled: bool,
    theme: Theme,
    font_family: InlineStr<64>,
    cursor_theme: InlineStr<64>,
    cursor_size: u32,
    config_mtime: Option<std::time::SystemTime>,
    config_watch: Option<inotify::Inotify>,
    arena: CycleArena,
    canvas: SurfaceCanvas,
    text: TextEngine,
    input: InputState,
    shm_buf: ShmSurfaceBuffer,
    screenshot: Option<ScreenshotCapture>,
    needs_redraw: bool,
    exit: bool,
    first_configure: bool,
    frame_pending: bool,
    scroll_remainder: f32,
}

impl CommonUiRuntime {
    fn new(
        shm: &Shm,
        width: u32,
        height: u32,
        materials_enabled: bool,
    ) -> Result<Self, ShmPresentError> {
        let w = width.max(1);
        let h = height.max(1);
        let mut canvas = SurfaceCanvas::new(w, h).expect("non-zero dimensions");
        let shm_buf = ShmSurfaceBuffer::new(shm, w, h)?;
        let cfg = ArenaConfig::load_or_default();
        if materials_enabled {
            canvas.configure_material(&cfg);
        } else {
            canvas.configure_material_metadata(&cfg);
        }
        let text = TextEngine::with_font_family(cfg.font_family.as_str());
        Ok(Self {
            caption: None,
            caption_action: None,
            materials_enabled,
            theme: cfg.theme,
            font_family: cfg.font_family,
            cursor_theme: cfg.cursor_theme,
            cursor_size: cfg.cursor_size,
            config_mtime: ArenaConfig::config_mtime(),
            config_watch: ArenaConfig::config_path().and_then(|path| {
                let watch = inotify::Inotify::init().ok()?;
                let parent = path.parent()?;
                std::fs::create_dir_all(parent).ok()?;
                watch
                    .watches()
                    .add(
                        parent,
                        inotify::WatchMask::CLOSE_WRITE
                            | inotify::WatchMask::MOVED_TO
                            | inotify::WatchMask::DELETE
                            | inotify::WatchMask::CREATE,
                    )
                    .ok()?;
                Some(watch)
            }),
            arena: CycleArena::new(),
            canvas,
            text,
            input: InputState::new(),
            shm_buf,
            screenshot: screenshot_config_from_env(),
            needs_redraw: false,
            exit: false,
            first_configure: true,
            frame_pending: false,
            scroll_remainder: 0.0,
        })
    }

    fn check_config_reload(&mut self) -> Option<ArenaConfig> {
        if let Some(watch) = &mut self.config_watch {
            let mut buffer = [0u8; 4096];
            let mut saw_config = false;
            loop {
                match watch.read_events(&mut buffer) {
                    Ok(mut events) => {
                        if events.any(|event| event.name.is_some_and(|name| name == "config.toml"))
                        {
                            saw_config = true;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        self.config_watch = None;
                        break;
                    }
                }
            }
            if !saw_config && self.config_watch.is_some() {
                return None;
            }
        }
        let mtime = ArenaConfig::config_mtime();
        if mtime != self.config_mtime {
            self.config_mtime = mtime;
            let cfg = ArenaConfig::load_or_default();
            self.theme = cfg.theme;
            if let Some(caption) = &mut self.caption {
                caption.canvas.configure_material(&cfg);
            }
            if self.materials_enabled {
                self.canvas.configure_material(&cfg);
            } else {
                self.canvas.configure_material_metadata(&cfg);
            }
            if cfg.font_family != self.font_family {
                self.font_family = cfg.font_family;
                self.text = TextEngine::with_font_family(self.font_family.as_str());
            }
            self.cursor_theme = cfg.cursor_theme;
            self.cursor_size = cfg.cursor_size;
            self.needs_redraw = true;
            return Some(cfg);
        }
        None
    }

    fn push_key(&mut self, event: &KeyEvent) {
        self.input.push_key_event(event);
        self.needs_redraw = true;
    }

    fn resize_before_configure(&mut self, width: u32, height: u32) {
        if width != self.canvas.width() || height != self.canvas.height() {
            self.canvas.resize(width, height);
            if let Some(caption) = &mut self.caption {
                caption.resize(width);
            }
            self.shm_buf.invalidate();
        }
    }

    fn apply_resize(&mut self, width: u32, height: u32) {
        self.resize_before_configure(width, height);
        self.first_configure = false;
        self.needs_redraw = true;
    }

    fn present_frame<F>(&mut self, surface: &wl_surface::WlSurface, draw_fn: F)
    where
        F: FnOnce(&mut SurfaceCanvas, &mut TextEngine, &InputState, &Theme, &Bump) -> bool,
    {
        self.input.scroll_delta_y_precise = self.input.scroll_delta_y;
        let scroll = self.input.scroll_delta_y + self.scroll_remainder;
        self.input.scroll_delta_y = scroll.trunc();
        self.scroll_remainder = scroll.fract();
        let keep_running = self.arena.scope(|bump| {
            draw_fn(
                &mut self.canvas,
                &mut self.text,
                &self.input,
                &self.theme,
                bump,
            )
        });
        self.input.end_frame();
        self.needs_redraw = false;
        if !keep_running {
            self.exit = true;
            return;
        }
        if let Some(caption) = self.caption.as_mut().filter(|c| c.visible) {
            self.caption_action = caption.paint(&mut self.text, &self.theme);
            if !caption.maximized {
                crate::fluent_theme::apply_rounded_top_bottom_corners(
                    &mut caption.canvas,
                    &mut self.canvas,
                    8.0,
                    self.theme.border,
                );
            }
        }
        let header = self
            .caption
            .as_ref()
            .filter(|c| c.visible)
            .map(|c| &c.canvas);
        let result = self
            .shm_buf
            .present_with_caption(&self.canvas, header, surface);
        if matches!(result, Ok(false)) {
            self.needs_redraw = true;
        }
        if let Err(err) = result {
            eprintln!("core-ui wayland present error: {err}");
            self.exit = true;
            return;
        }
        if let Some(cap) = self.screenshot.as_mut() {
            cap.frames_remaining = cap.frames_remaining.saturating_sub(1);
            if cap.frames_remaining == 0 {
                if let Some(cap) = self.screenshot.take() {
                    if let Err(err) = crate::golden::write_canvas_png(&cap.path, &self.canvas) {
                        eprintln!("core-ui screenshot error ({}): {err}", cap.path.display());
                    }
                    if cap.exit_after {
                        self.exit = true;
                    }
                }
            } else {
                self.needs_redraw = true;
            }
        }
    }

    fn apply_pointer_events(&mut self, target: &wl_surface::WlSurface, events: &[PointerEvent]) {
        if apply_pointer_events_into(&mut self.input, target, events) {
            self.needs_redraw = true;
        }
    }
}

fn apply_pointer_events_into(
    input: &mut InputState,
    target: &wl_surface::WlSurface,
    events: &[PointerEvent],
) -> bool {
    use PointerEventKind::{Axis, Enter, Leave, Motion, Press, Release};
    let mut dirty = false;
    for event in events {
        if &event.surface != target {
            continue;
        }
        match event.kind {
            Enter { .. } | Motion { .. } => {
                input.pointer_pos = (event.position.0 as f32, event.position.1 as f32);
                input.pointer_left = false;
                dirty = true;
            }
            Leave { .. } => {
                input.pointer_left = true;
                input.pointer_pressed = false;
                input.pointer_pos = (f32::NAN, f32::NAN);
                dirty = true;
            }
            Press { button, .. } if button == BTN_LEFT => {
                input.pointer_pos = (event.position.0 as f32, event.position.1 as f32);
                input.pointer_left = false;
                input.pointer_pressed = true;
                input.pointer_just_pressed = true;
                input.primary_press_pos = Some(input.pointer_pos);
                dirty = true;
            }
            Release { button, .. } if button == BTN_LEFT => {
                input.pointer_pos = (event.position.0 as f32, event.position.1 as f32);
                input.pointer_left = false;
                input.pointer_pressed = false;
                input.pointer_just_released = true;
                input.primary_release_pos = Some(input.pointer_pos);
                dirty = true;
            }
            Release { button, .. } if button == BTN_RIGHT => {
                input.pointer_pos = (event.position.0 as f32, event.position.1 as f32);
                input.pointer_left = false;
                input.secondary_just_released = true;
                dirty = true;
            }
            Axis { vertical, .. } => {
                input.pointer_pos = (event.position.0 as f32, event.position.1 as f32);
                input.pointer_left = false;
                if vertical.discrete != 0 {
                    input.scroll_delta_y += vertical.discrete as f32;
                    dirty = true;
                } else if vertical.absolute.is_finite() && vertical.absolute != 0.0 {
                    input.scroll_continuous = true;
                    input.scroll_delta_y += vertical.absolute as f32 / 15.0;
                    dirty = true;
                }
            }
            _ => {}
        }
    }
    dirty
}

struct PopupBlur(OrgKdeKwinBlur);

impl Drop for PopupBlur {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct ActivePopup {
    blur: Option<PopupBlur>,
    last_blur_rects: Option<([UiRect; 2], usize)>,
    popup: Popup,
    grab_requested: bool,
    canvas: SurfaceCanvas,
    shm_buf: ShmSurfaceBuffer,
    input: InputState,
    configured: bool,
    needs_redraw: bool,
    frame_pending: bool,
    _keyboard_grab: Option<PopupKeyboardGrab>,
}

struct PopupKeyboardGrab {
    layer: LayerSurface,
    previous: KeyboardInteractivity,
}

impl PopupKeyboardGrab {
    fn acquire(layer: &LayerSurface, previous: KeyboardInteractivity) -> Self {
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        Self {
            layer: layer.clone(),
            previous,
        }
    }
}

impl Drop for PopupKeyboardGrab {
    fn drop(&mut self) {
        self.layer.set_keyboard_interactivity(self.previous);
        self.layer.commit();
    }
}

fn build_xdg_positioner(xdg_shell: &XdgShell, req: PopupRequest) -> Option<XdgPositioner> {
    let pos = XdgPositioner::new(xdg_shell).ok()?;
    let w = req.width.max(1) as i32;
    let h = req.height.max(1) as i32;
    pos.set_size(w, h);
    pos.set_anchor_rect(
        req.anchor_rect.x.round() as i32,
        req.anchor_rect.y.round() as i32,
        req.anchor_rect.w.round().max(1.0) as i32,
        req.anchor_rect.h.round().max(1.0) as i32,
    );
    match req.gravity {
        PopupGravity::Top => {
            pos.set_anchor(XdgPosAnchor::Top);
            pos.set_gravity(XdgPosGravity::Top);
        }
        PopupGravity::Bottom => {
            pos.set_anchor(XdgPosAnchor::Bottom);
            pos.set_gravity(XdgPosGravity::Bottom);
        }
        PopupGravity::Left => {
            pos.set_anchor(XdgPosAnchor::Left);
            pos.set_gravity(XdgPosGravity::Left);
        }
        PopupGravity::Right => {
            pos.set_anchor(XdgPosAnchor::Right);
            pos.set_gravity(XdgPosGravity::Right);
        }
        PopupGravity::BottomRight => {
            pos.set_anchor(XdgPosAnchor::BottomLeft);
            pos.set_gravity(XdgPosGravity::BottomRight);
        }
        PopupGravity::BottomLeft => {
            pos.set_anchor(XdgPosAnchor::BottomRight);
            pos.set_gravity(XdgPosGravity::BottomLeft);
        }
        PopupGravity::TopRight => {
            pos.set_anchor(XdgPosAnchor::TopLeft);
            pos.set_gravity(XdgPosGravity::TopRight);
        }
        PopupGravity::TopLeft => {
            pos.set_anchor(XdgPosAnchor::TopRight);
            pos.set_gravity(XdgPosGravity::TopLeft);
        }
    }
    pos.set_constraint_adjustment(
        ConstraintAdjustment::FlipX
            | ConstraintAdjustment::FlipY
            | ConstraintAdjustment::SlideX
            | ConstraintAdjustment::SlideY,
    );
    Some(pos)
}

fn release_capability(
    keyboard: &mut Option<wl_keyboard::WlKeyboard>,
    pointer: &mut Option<ThemedPointer>,
    capability: Capability,
) {
    if capability == Capability::Keyboard {
        if let Some(kbd) = keyboard.take() {
            kbd.release();
        }
    }
    if capability == Capability::Pointer {
        if let Some(ptr) = pointer.take() {
            ptr.pointer().release();
        }
    }
}

fn acquire_themed_pointer<D>(
    seat_state: &mut SeatState,
    compositor: &CompositorState,
    shm: &Shm,
    qh: &QueueHandle<D>,
    seat: &wl_seat::WlSeat,
    cursor_theme: &str,
    cursor_size: u32,
) -> Option<ThemedPointer>
where
    D: smithay_client_toolkit::seat::pointer::PointerHandler
        + wayland_client::Dispatch<
            wayland_client::protocol::wl_surface::WlSurface,
            smithay_client_toolkit::compositor::SurfaceData<()>,
        >
        + wayland_client::Dispatch<
            wayland_client::protocol::wl_pointer::WlPointer,
            smithay_client_toolkit::seat::pointer::PointerData<()>,
        >
        + wayland_client::Dispatch<
            smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
            smithay_client_toolkit::globals::GlobalData,
        >
        + wayland_client::Dispatch<
            smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
            smithay_client_toolkit::globals::GlobalData,
        >
        + 'static,
{
    let cursor_surface = compositor.create_surface(qh);
    let name = cursor_theme.trim();
    let spec = if name.is_empty() {
        ThemeSpec::System
    } else {
        ThemeSpec::Named {
            name,
            size: cursor_size.max(12),
        }
    };
    seat_state
        .get_pointer_with_theme(qh, seat, shm.wl_shm(), cursor_surface, spec)
        .ok()
}

struct TextInputMgrUdata;
struct TextInputUdata;

#[derive(Default)]
struct ImeRuntime {
    manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    entered: bool,
    enabled: bool,
    commit_count: u32,
    last_cursor_rect: Option<(i32, i32, i32, i32)>,
    pending_preedit: ImePreedit,
    pending_commit: InlineStr<256>,
    pending_delete_before: u32,
    pending_delete_after: u32,
}

impl ImeRuntime {
    fn rect_i32(rect: UiRect) -> (i32, i32, i32, i32) {
        (
            rect.x.round() as i32,
            rect.y.round() as i32,
            rect.w.round().max(1.0) as i32,
            rect.h.round().max(1.0) as i32,
        )
    }

    fn clear_pending(&mut self) {
        self.pending_preedit = ImePreedit::default();
        self.pending_commit.clear();
        self.pending_delete_before = 0;
        self.pending_delete_after = 0;
    }

    fn sync_cursor_rect(&mut self, rect: Option<UiRect>) {
        if !self.entered || !self.enabled {
            return;
        }
        let Some(ti) = &self.text_input else {
            return;
        };
        let Some(rect) = rect.map(Self::rect_i32) else {
            return;
        };
        if self.last_cursor_rect != Some(rect) {
            ti.set_cursor_rectangle(rect.0, rect.1, rect.2, rect.3);
            ti.commit();
            self.commit_count = self.commit_count.wrapping_add(1);
            self.last_cursor_rect = Some(rect);
        }
    }
}

struct ShortcutInhibitUdata;

struct XdgRunner<A: XdgAppHandler> {
    shortcut_inhibit_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    shortcut_inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    background_blur: Option<OrgKdeKwinBlur>,
    background_effect_manager: Option<ExtBackgroundEffectManagerV1>,
    background_effect: Option<ExtBackgroundEffectSurfaceV1>,
    background_effect_available: bool,
    background_effect_size: Option<(u32, u32)>,
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    xdg_shell: XdgShell,
    shm: Shm,
    window: Window,
    active_popup: Option<ActivePopup>,
    seat: Option<wl_seat::WlSeat>,
    last_serial: u32,
    last_pointer_press_serial: u32,
    is_maximized: bool,
    last_notified_size: Option<(u32, u32)>,
    last_cursor: CursorIcon,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    dnd: DndRuntime,
    ime: ImeRuntime,
    qh: QueueHandle<Self>,
    loop_handle: LoopHandle<'static, Self>,
    ui: CommonUiRuntime,
    app: A,
}

impl<A: XdgAppHandler + 'static> XdgRunner<A> {
    fn refresh_themed_pointer(&mut self) {
        if self.pointer.is_none() {
            return;
        }
        let Some(seat) = self.seat.clone() else {
            return;
        };
        if let Some(old) = self.pointer.take() {
            old.pointer().release();
        }
        self.pointer = acquire_themed_pointer(
            &mut self.seat_state,
            &self.compositor,
            &self.shm,
            &self.qh,
            &seat,
            self.ui.cursor_theme.as_str(),
            self.ui.cursor_size,
        );
    }

    fn dispatch_repeated_key(&mut self, event: KeyEvent) {
        if let Some(ref mut popup) = self.active_popup {
            popup.input.push_key_event(&event);
            popup.needs_redraw = true;
        } else if self.app.keyboard_event(&event, &self.ui.input) {
            self.ui.needs_redraw = true;
        } else {
            self.ui.push_key(&event);
        }
    }
    fn handle_popup_command(&mut self) {
        match self.app.take_popup_command() {
            Some(PopupCommand::Close) => {
                self.active_popup = None;
            }
            Some(PopupCommand::Open(req)) => {
                self.active_popup = None;
                let Some(pos) = build_xdg_positioner(&self.xdg_shell, req) else {
                    return;
                };
                if let Some(caption) = &self.ui.caption {
                    pos.set_offset(0, caption.height() as i32);
                }
                let Ok(popup) = Popup::new(
                    self.window.xdg_surface(),
                    &pos,
                    &self.qh,
                    &self.compositor,
                    &self.xdg_shell,
                ) else {
                    return;
                };
                if req.grab {
                    if let Some(ref seat) = self.seat {
                        popup.xdg_popup().grab(seat, self.last_serial);
                    }
                }
                let w = req.width.max(1);
                let h = req.height.max(1);
                let Some(mut canvas) = SurfaceCanvas::new(w, h) else {
                    return;
                };
                canvas.inherit_material(&self.ui.canvas);
                let Ok(shm_buf) = ShmSurfaceBuffer::new(&self.shm, w, h) else {
                    return;
                };
                self.active_popup = Some(ActivePopup {
                    popup,
                    grab_requested: req.grab,
                    canvas,
                    shm_buf,
                    input: InputState {
                        pointer_left: true,
                        pointer_pos: (f32::NAN, f32::NAN),
                        ..InputState::new()
                    },
                    configured: false,
                    needs_redraw: true,
                    frame_pending: false,
                    _keyboard_grab: None,
                    blur: None,
                    last_blur_rects: None,
                });
            }
            Some(PopupCommand::OpenWorkArea) | None => {}
        }
    }

    fn render_and_present(&mut self) {
        self.ui.shm_buf.update_format(&self.shm);
        if self.ui.frame_pending {
            return;
        }
        for mut drop_ev in self.dnd.poll_drops() {
            drop_ev.y -= self.ui.caption.as_ref().map_or(0, |c| c.height()) as f32;
            self.app.on_dnd_drop(drop_ev);
        }
        let surface = self.window.wl_surface().clone();
        surface.frame(
            &self.qh,
            smithay_client_toolkit::compositor::FrameCallbackData(surface.clone()),
        );
        self.ui.frame_pending = true;
        let size = (self.ui.canvas.width(), self.ui.canvas.height());
        if self.last_notified_size != Some(size) {
            self.last_notified_size = Some(size);
            self.app.on_resize(size.0, size.1);
        }
        if self.background_effect_available && self.background_effect_size != Some(size) {
            if let Some(effect) = &self.background_effect {
                if let Ok(region) = Region::new(&self.compositor) {
                    region.add(0, 0, size.0 as i32, size.1 as i32);
                    effect.set_blur_region(Some(region.wl_region()));
                    self.background_effect_size = Some(size);
                }
            }
        }
        self.app.prepare_canvas(&mut self.ui.canvas);
        let app = &mut self.app;
        self.ui
            .present_frame(&surface, |c, t, i, th, b| app.frame(c, t, i, th, b));
        if self.app.capturing_global_shortcut() && !self.ui.input.focus_lost {
            if self.shortcut_inhibitor.is_none() {
                if let (Some(manager), Some(seat)) = (&self.shortcut_inhibit_manager, &self.seat) {
                    self.shortcut_inhibitor = Some(manager.inhibit_shortcuts(
                        self.window.wl_surface(),
                        seat,
                        &self.qh,
                        ShortcutInhibitUdata,
                    ));
                }
            }
        } else if let Some(inhibitor) = self.shortcut_inhibitor.take() {
            inhibitor.destroy();
        }
        if let Some(action) = self.ui.caption_action.take() {
            match action {
                crate::caption::Action::Close => {
                    self.ui.exit = self.app.close_requested();
                    self.ui.needs_redraw = true;
                }
                crate::caption::Action::Minimize => self.window.set_minimized(),
                crate::caption::Action::Maximize => {
                    if self.is_maximized {
                        self.window.unset_maximized();
                    } else {
                        self.window.set_maximized();
                    }
                }
                crate::caption::Action::Move => {
                    if let Some(seat) = &self.seat {
                        self.window.move_(seat, self.last_pointer_press_serial);
                    }
                }
            }
        }
        if let Some(title) = self.app.take_title_update() {
            self.window.set_title(title.as_str());
            if let Some(caption) = &mut self.ui.caption {
                caption.title = title;
                self.ui.needs_redraw = true;
            }
        }
        if let Some(cmd) = self.app.take_window_command() {
            match cmd {
                WindowCommand::StartMove => {
                    if let Some(ref seat) = self.seat {
                        self.window.move_(seat, self.last_pointer_press_serial);
                        self.ui.input.pointer_pressed = false;
                    }
                }
                WindowCommand::StartResize(edge) => {
                    if let Some(ref seat) = self.seat {
                        self.window
                            .resize(seat, self.last_pointer_press_serial, edge.into());
                        self.ui.input.pointer_pressed = false;
                    }
                }
                WindowCommand::Minimize => {
                    self.window.set_minimized();
                }
                WindowCommand::ToggleMaximize => {
                    if self.is_maximized {
                        self.window.unset_maximized();
                    } else {
                        self.window.set_maximized();
                    }
                }
                WindowCommand::ShowWindowMenu(x, y) => {
                    if let Some(ref seat) = self.seat {
                        self.window.show_window_menu(seat, self.last_serial, (x, y));
                    }
                }
            }
        }
        let caption_height = self.ui.caption.as_ref().map_or(0, |c| c.height());
        self.ime
            .sync_cursor_rect(self.app.ime_cursor_rect().map(|mut rect| {
                rect.y += caption_height as f32;
                rect
            }));
        self.handle_popup_command();
        if let Some(req) = self.app.take_drag_request() {
            if self.dnd.start_drag(
                &self.qh,
                &self.compositor,
                &self.shm,
                &self.ui.theme,
                &mut self.ui.text,
                &surface,
                self.last_pointer_press_serial,
                req,
            ) {
                self.ui.input.pointer_pressed = false;
            } else {
                self.app.on_drag_end();
            }
        }
    }

    fn render_popup(&mut self) {
        let Some(mut popup) = self.active_popup.take() else {
            return;
        };
        if !popup.configured || popup.frame_pending {
            self.active_popup = Some(popup);
            return;
        }
        let surface = popup.popup.wl_surface();
        surface.frame(
            &self.qh,
            smithay_client_toolkit::compositor::FrameCallbackData(surface.clone()),
        );
        popup.frame_pending = true;
        let app = &mut self.app;
        let theme = &self.ui.theme;
        let text = &mut self.ui.text;
        let keep_open = self
            .ui
            .arena
            .scope(|bump| app.popup_frame(&mut popup.canvas, text, &popup.input, theme, bump));
        popup.input.end_frame();
        popup.needs_redraw = false;
        if !keep_open {
            self.app.on_popup_closed();
            self.ui.needs_redraw = true;
            return;
        }
        if self.app.wants_parent_redraw() {
            self.ui.needs_redraw = true;
        }
        let result = popup
            .shm_buf
            .present(&popup.canvas, popup.popup.wl_surface());
        popup.needs_redraw = matches!(result, Ok(false));
        if let Err(err) = result {
            eprintln!("core-ui popup present error: {err}");
            self.app.on_popup_closed();
            return;
        }
        self.active_popup = Some(popup);
        self.handle_popup_command();
    }
}

fn is_io_disconnect(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::UnexpectedEof
    )
}

/// Returns `true` when `calloop` fails because the Wayland compositor closed the socket.
#[must_use]
pub fn is_wayland_disconnect(err: &calloop::Error) -> bool {
    match err {
        calloop::Error::IoError(io_err) => is_io_disconnect(io_err),
        calloop::Error::OtherError(other) => {
            let msg = other.to_string();
            msg.contains("Broken pipe")
                || msg.contains("Connection reset by peer")
                || msg.contains("UnexpectedEof")
        }
        calloop::Error::InvalidToken => false,
    }
}

/// Executes the full `wayland-client` read/dispatch/flush cycle so the socket `Recv-Q` is drained
/// before returning to `epoll_pwait`.
fn drain_wayland_events<D: 'static>(
    conn: &Connection,
    event_queue: &mut EventQueue<D>,
    state: &mut D,
) -> std::io::Result<()> {
    event_queue
        .dispatch_pending(state)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    if let Err(WaylandError::Io(err)) = conn.flush() {
        if err.kind() != std::io::ErrorKind::WouldBlock {
            return Err(err);
        }
    }
    if let Some(guard) = conn.prepare_read() {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(WaylandError::Io(err)) => return Err(err),
            Err(err) => return Err(std::io::Error::other(err.to_string())),
        }
    }
    event_queue
        .dispatch_pending(state)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(())
}

/// Registers the Wayland connection fd in `calloop` with level-triggered readiness and explicit
/// socket draining.
fn register_wayland_source<D: 'static>(
    loop_handle: &LoopHandle<'_, D>,
    conn: Connection,
    event_queue: Rc<RefCell<EventQueue<D>>>,
) -> Result<(), Box<dyn std::error::Error>> {
    loop_handle.insert_source(
        Generic::new(conn.clone(), Interest::READ, Mode::Level),
        move |_, _, state| {
            let mut queue = event_queue.borrow_mut();
            drain_wayland_events(&conn, &mut queue, state)?;
            Ok(PostAction::Continue)
        },
    )?;
    Ok(())
}

fn register_config_watch_source<A: XdgAppHandler + 'static>(
    loop_handle: &LoopHandle<'_, XdgRunner<A>>,
    watch: &inotify::Inotify,
) -> Result<(), Box<dyn std::error::Error>> {
    let dup_fd = std::os::fd::AsFd::as_fd(watch).try_clone_to_owned()?;
    loop_handle.insert_source(
        Generic::new(dup_fd, Interest::READ, Mode::Level),
        |_, _, runner| {
            let prev_cursor = (runner.ui.cursor_theme, runner.ui.cursor_size);
            if let Some(new_cfg) = runner.ui.check_config_reload() {
                if (new_cfg.cursor_theme, new_cfg.cursor_size) != prev_cursor {
                    runner.refresh_themed_pointer();
                }
                runner.app.on_config_reload(&new_cfg);
                if let Some(popup) = &mut runner.active_popup {
                    popup.canvas.inherit_material(&runner.ui.canvas);
                    popup.needs_redraw = true;
                }
            }
            if runner.ui.config_watch.is_none() {
                Ok(PostAction::Remove)
            } else {
                Ok(PostAction::Continue)
            }
        },
    )?;
    Ok(())
}

fn register_layer_config_watch_source<A: LayerAppHandler + 'static>(
    loop_handle: &LoopHandle<'_, LayerRunner<A>>,
    watch: &inotify::Inotify,
) -> Result<(), Box<dyn std::error::Error>> {
    let dup_fd = std::os::fd::AsFd::as_fd(watch).try_clone_to_owned()?;
    loop_handle.insert_source(
        Generic::new(dup_fd, Interest::READ, Mode::Level),
        |_, _, runner| {
            runner.reload_config_if_changed();
            if runner.ui.config_watch.is_none() {
                Ok(PostAction::Remove)
            } else {
                Ok(PostAction::Continue)
            }
        },
    )?;
    Ok(())
}

fn compute_xdg_dispatch_timeout(
    pending_draw: bool,
    app_timer: Option<Duration>,
    has_pending_dnd: bool,
    needs_config_poll: bool,
) -> Option<Duration> {
    if pending_draw {
        return Some(Duration::ZERO);
    }
    let mut timeout = app_timer;
    if has_pending_dnd {
        let cap = Duration::from_millis(16);
        timeout = Some(timeout.map_or(cap, |d| d.min(cap)));
    }
    if needs_config_poll {
        let cap = Duration::from_millis(400);
        timeout = Some(timeout.map_or(cap, |d| d.min(cap)));
    }
    timeout
}

fn compute_layer_dispatch_timeout(
    pending_draw: bool,
    next_tick_in: Duration,
    app_timer: Option<Duration>,
    needs_config_poll: bool,
) -> Duration {
    if pending_draw {
        return Duration::ZERO;
    }
    let mut timeout = next_tick_in.max(Duration::from_millis(1));
    if needs_config_poll {
        timeout = timeout.min(Duration::from_millis(400));
    }
    app_timer.map_or(timeout, |d| timeout.min(d))
}

/// Runs a single-window `xdg-shell` application until `frame` returns `false` or the user closes it.
pub fn run_xdg_app<A: XdgAppHandler + 'static>(
    config: XdgWindowConfig<'_>,
    app: A,
) -> Result<(), Box<dyn std::error::Error>> {
    run_xdg_app_with_decorations(config, app, WindowDecorations::RequestClient, true)
}

/// Runs a single-window `xdg-shell` application requesting client-side decorations (`CSD`).
pub fn run_xdg_app_csd<A: XdgAppHandler + 'static>(
    config: XdgWindowConfig<'_>,
    app: A,
) -> Result<(), Box<dyn std::error::Error>> {
    run_xdg_app_with_decorations(config, app, WindowDecorations::RequestClient, false)
}

fn run_xdg_app_with_decorations<A: XdgAppHandler + 'static>(
    config: XdgWindowConfig<'_>,
    app: A,
    decorations: WindowDecorations,
    shared_caption: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<XdgRunner<A>> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();
    let event_queue = Rc::new(RefCell::new(event_queue));
    register_wayland_source(&loop_handle, conn.clone(), event_queue.clone())?;

    let (ping, ping_source) = calloop::ping::make_ping()?;
    let waker = WakeHandle { ping };
    loop_handle.insert_source(ping_source, |_, _, _| {})?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let xdg_shell = XdgShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let mut dnd = DndRuntime::new(DataDeviceManagerState::bind(&globals, &qh).ok());
    dnd.set_waker(waker.clone());
    let text_input_mgr: Option<ZwpTextInputManagerV3> =
        globals.bind(&qh, 1..=1, TextInputMgrUdata).ok();

    let surface = compositor.create_surface(&qh);
    let background_effect_manager = if app.wants_background_blur() && !software_compositor_active()
    {
        globals
            .bind::<ExtBackgroundEffectManagerV1, _, _>(&qh, 1..=1, BlurUdata)
            .ok()
    } else {
        None
    };
    let background_effect = background_effect_manager
        .as_ref()
        .map(|manager| manager.get_background_effect(&surface, &qh, BlurUdata));
    let background_blur = if background_effect.is_none()
        && app.wants_background_blur()
        && !software_compositor_active()
    {
        globals
            .bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, BlurUdata)
            .ok()
            .map(|manager| {
                let blur = manager.create(&surface, &qh, BlurUdata);
                blur.set_region(None);
                blur.commit();
                blur
            })
    } else {
        None
    };
    let caption_height = if shared_caption {
        crate::caption::HEIGHT
    } else {
        0
    };
    let window = xdg_shell.create_window(surface, decorations, &qh);
    window.set_title(config.title);
    window.set_app_id(config.app_id);
    if config.resizable {
        let min_w = config
            .width
            .min(if matches!(decorations, WindowDecorations::RequestClient) {
                760
            } else {
                640
            });
        let min_h = config
            .height
            .min(if matches!(decorations, WindowDecorations::RequestClient) {
                480
            } else {
                400
            });
        window.set_min_size(Some((min_w, min_h + caption_height)));
    } else {
        window.set_min_size(Some((config.width, config.height + caption_height)));
        window.set_max_size(Some((config.width, config.height + caption_height)));
    }
    window.commit();

    let mut ui = CommonUiRuntime::new(
        &shm,
        config.width,
        config.height,
        app.uses_window_material(),
    )?;
    if shared_caption {
        ui.caption = Some(crate::caption::Caption::new(
            config.width,
            config.title,
            config.resizable,
            &ArenaConfig::load_or_default(),
        ));
        window.set_window_geometry(0, 0, config.width, config.height + caption_height);
    }
    let has_config_watch = match ui.config_watch.as_ref() {
        Some(watch) => register_config_watch_source(&loop_handle, watch).is_ok(),
        None => false,
    };
    let mut runner = XdgRunner {
        shortcut_inhibit_manager: globals.bind(&qh, 1..=1, ShortcutInhibitUdata).ok(),
        shortcut_inhibitor: None,
        background_blur,
        background_effect_manager,
        background_effect,
        background_effect_available: false,
        background_effect_size: None,
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        xdg_shell,
        shm,
        window,
        active_popup: None,
        seat: None,
        last_serial: 0,
        last_pointer_press_serial: 0,
        is_maximized: false,
        last_notified_size: None,
        last_cursor: CursorIcon::Default,
        keyboard: None,
        pointer: None,
        dnd,
        ime: ImeRuntime {
            manager: text_input_mgr,
            ..ImeRuntime::default()
        },
        qh,
        loop_handle,
        ui,
        app,
    };
    runner
        .app
        .set_background_blur_available(runner.background_blur.is_some());
    runner.app.set_waker(waker);

    let mut last_cfg_check = Instant::now();
    while !runner.ui.exit {
        if let Err(err) = drain_wayland_events(&conn, &mut event_queue.borrow_mut(), &mut runner) {
            if is_io_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        let pending_draw =
            (runner.ui.needs_redraw && !runner.ui.first_configure && !runner.ui.frame_pending)
                || runner
                    .active_popup
                    .as_ref()
                    .is_some_and(|p| p.configured && p.needs_redraw && !p.frame_pending);
        let needs_config_poll = !has_config_watch || runner.ui.config_watch.is_none();
        let loop_timeout = compute_xdg_dispatch_timeout(
            pending_draw,
            runner.app.next_timer_timeout(),
            runner.dnd.has_pending_reads(),
            needs_config_poll,
        );
        if let Err(err) = event_loop.dispatch(loop_timeout, &mut runner) {
            if is_wayland_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        if runner.app.next_timer_timeout().is_some_and(|d| d.is_zero()) {
            runner.ui.needs_redraw |= runner.app.on_timer_ready();
        }
        if needs_config_poll && last_cfg_check.elapsed() >= Duration::from_millis(400) {
            last_cfg_check = Instant::now();
            let prev_cursor = (runner.ui.cursor_theme, runner.ui.cursor_size);
            if let Some(new_cfg) = runner.ui.check_config_reload() {
                if (new_cfg.cursor_theme, new_cfg.cursor_size) != prev_cursor {
                    runner.refresh_themed_pointer();
                }
                runner.app.on_config_reload(&new_cfg);
                if let Some(popup) = &mut runner.active_popup {
                    popup.canvas.inherit_material(&runner.ui.canvas);
                    popup.needs_redraw = true;
                }
            }
        }
        for mut drop_ev in runner.dnd.poll_drops() {
            drop_ev.y -= runner.ui.caption.as_ref().map_or(0, |c| c.height()) as f32;
            runner.app.on_dnd_drop(drop_ev);
            runner.ui.needs_redraw = true;
        }
        runner.ui.needs_redraw |= runner.app.poll_background();
        if runner.ui.needs_redraw && !runner.ui.first_configure && !runner.ui.exit {
            runner.render_and_present();
        }
        if runner
            .active_popup
            .as_ref()
            .is_some_and(|p| p.configured && p.needs_redraw)
            && !runner.ui.exit
        {
            runner.render_popup();
        }
    }
    if let Some(effect) = runner.background_effect.take() {
        effect.destroy();
    }
    if let Some(manager) = runner.background_effect_manager.take() {
        manager.destroy();
    }
    if let Some(blur) = runner.background_blur.take() {
        blur.release();
    }
    runner.window.wl_surface().attach(None, 0, 0);
    runner.window.wl_surface().commit();
    if let Some(ti) = runner.ime.text_input.take() {
        ti.destroy();
    }
    if let Some(mgr) = runner.ime.manager.take() {
        mgr.destroy();
    }
    let _ = event_queue.borrow_mut().roundtrip(&mut runner);
    let _ = conn.flush();
    drop(event_loop);
    drop(runner);
    Ok(())
}

impl<A: XdgAppHandler> CompositorHandler for XdgRunner<A> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(popup) = &mut self.active_popup {
            if popup.popup.wl_surface() == surface {
                popup.frame_pending = false;
                return;
            }
        }
        self.ui.frame_pending = false;
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl<A: XdgAppHandler> OutputHandler for XdgRunner<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl<A: XdgAppHandler + 'static> WindowHandler for XdgRunner<A> {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.ui.exit = self.app.close_requested();
        self.ui.needs_redraw = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let maximized = configure.is_maximized();
        let csd = configure.decoration_mode == DecorationMode::Client;
        self.is_maximized = maximized;
        self.app.on_window_state(maximized, csd);
        let w = configure
            .new_size
            .0
            .map(|v| v.get())
            .unwrap_or(self.ui.canvas.width());
        let h = configure
            .new_size
            .1
            .map(|v| v.get())
            .unwrap_or(self.ui.canvas.height());
        let caption_height = if let Some(caption) = &mut self.ui.caption {
            caption.visible = csd && !configure.is_fullscreen();
            caption.maximized = maximized;
            caption.height()
        } else {
            0
        };
        let content_h = if configure.new_size.1.is_some() {
            h.saturating_sub(caption_height).max(1)
        } else {
            h
        };
        self.ui.apply_resize(w, content_h);
        if self.ui.caption.is_some() {
            self.window
                .set_window_geometry(0, 0, w, content_h + caption_height);
        }
        self.render_and_present();
    }
}

impl<A: XdgAppHandler + 'static> SeatHandler for XdgRunner<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, _wl_kbd, event| state.dispatch_repeated_key(event)),
            ) {
                self.keyboard = Some(kbd);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = acquire_themed_pointer(
                &mut self.seat_state,
                &self.compositor,
                &self.shm,
                qh,
                &seat,
                self.ui.cursor_theme.as_str(),
                self.ui.cursor_size,
            );
        }
        if self.ime.text_input.is_none() {
            if let Some(ref mgr) = self.ime.manager {
                self.ime.text_input = Some(mgr.get_text_input(&seat, qh, TextInputUdata));
            }
        }
        self.dnd.ensure_device(qh, &seat);
        self.seat = Some(seat);
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        release_capability(&mut self.keyboard, &mut self.pointer, capability);
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<A: XdgAppHandler + 'static> KeyboardHandler for XdgRunner<A> {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.last_serial = serial;
        self.ui.input.focus_lost = false;
        self.app.on_focus_change(true);
        self.ui.needs_redraw = true;
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.ui.input.focus_lost = true;
        self.app.on_focus_change(false);
        self.ui.needs_redraw = true;
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.last_serial = serial;
        if let Some(ref mut popup) = self.active_popup {
            if event.keysym == Keysym::Escape {
                self.active_popup = None;
                self.app.on_popup_closed();
                self.ui.needs_redraw = true;
                return;
            }
            popup.input.push_key_event(&event);
            popup.needs_redraw = true;
        } else {
            if self.app.keyboard_event(&event, &self.ui.input) {
                self.ui.needs_redraw = true;
            } else {
                self.ui.push_key(&event);
            }
        }
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        mut event: KeyEvent,
    ) {
        // SCTK forwards compositor-generated repeats without their text.
        if event.utf8.is_none() {
            event.utf8 = event
                .keysym
                .key_char()
                .filter(|ch| !ch.is_control())
                .map(|ch| ch.to_string());
        }
        self.dispatch_repeated_key(event);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        mods: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ui
            .input
            .set_modifiers(mods.ctrl, mods.alt, mods.shift, mods.logo);
        if self.dnd.update_preferred_action(
            mods.ctrl,
            self.app.accepts_dnd_drop()
                || self.app.accepts_application_drop() && self.dnd.offers_application(),
        ) {
            self.ui.needs_redraw = true;
        }
    }
}

impl<A: XdgAppHandler + 'static> PointerHandler for XdgRunner<A> {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if let Some(ev) = events.iter().find(|ev| {
            matches!(ev.kind, PointerEventKind::Enter { .. })
                && ev.surface == *self.window.wl_surface()
        }) {
            let wanted = if let Some(edge) = self.ui.caption.as_ref().and_then(|c| {
                c.resize_edge(
                    ev.position.0,
                    ev.position.1,
                    self.ui.canvas.height() + c.height(),
                )
            }) {
                crate::caption::Caption::resize_cursor(edge)
            } else if self.ui.caption.as_ref().is_some_and(|c| {
                c.visible && (0.0..crate::caption::HEIGHT as f32).contains(&(ev.position.1 as f32))
            }) {
                CursorIcon::Default
            } else {
                self.app.desired_cursor()
            };
            if let Some(ref ptr) = self.pointer {
                let _ = ptr.set_cursor(conn, wanted);
            }
            self.last_cursor = wanted;
        }
        let mut edge_press = None;
        for ev in events {
            if let PointerEventKind::Press { button, serial, .. } = ev.kind {
                if button == BTN_LEFT && ev.surface == *self.window.wl_surface() {
                    if let Some(edge) = self.ui.caption.as_ref().and_then(|c| {
                        c.resize_edge(
                            ev.position.0,
                            ev.position.1,
                            self.ui.canvas.height() + c.height(),
                        )
                    }) {
                        if let Some(seat) = &self.seat {
                            self.window.resize(seat, serial, edge.into());
                            edge_press = Some(serial);
                        }
                    } else if self.ui.caption.as_ref().is_some_and(|c| {
                        c.hit(ev.position.0 as f32, ev.position.1 as f32)
                            == Some(crate::caption::Action::Move)
                    }) {
                        if let Some(seat) = &self.seat {
                            self.window.move_(seat, serial);
                            edge_press = Some(serial);
                        }
                    }
                }
                self.last_serial = serial;
                if button == BTN_LEFT {
                    self.last_pointer_press_serial = serial;
                }
            }
        }
        if let Some(ref mut popup) = self.active_popup {
            let pop_surf = popup.popup.wl_surface().clone();
            if apply_pointer_events_into(&mut popup.input, &pop_surf, events) {
                popup.needs_redraw = true;
            }
        }
        let surface = self.window.wl_surface().clone();
        let old = self.ui.input.pointer_pos;
        let was_dirty = self.ui.needs_redraw;
        let mut app_dirty = false;
        if let Some(caption) = self.ui.caption.as_mut().filter(|c| c.visible) {
            let old_cap_hit = caption.hit(caption.input.pointer_pos.0, caption.input.pointer_pos.1);
            let old_over_caption =
                (0.0..crate::caption::HEIGHT as f32).contains(&caption.input.pointer_pos.1);
            let caption_dirty = apply_pointer_events_into(&mut caption.input, &surface, events);
            app_dirty |= caption_dirty
                && events.iter().any(|event| {
                    event.surface == surface
                        && !matches!(event.kind, PointerEventKind::Motion { .. })
                });
            let new_cap_hit = caption.hit(caption.input.pointer_pos.0, caption.input.pointer_pos.1);
            let new_over_caption =
                (0.0..crate::caption::HEIGHT as f32).contains(&caption.input.pointer_pos.1);
            if edge_press.is_some() {
                caption.input.pointer_just_pressed = false;
                caption.input.primary_press_pos = None;
            }
            for event in events.iter().filter(|e| e.surface == surface) {
                if matches!(event.kind,PointerEventKind::Press{serial,..} if Some(serial)==edge_press)
                {
                    continue;
                }
                let mut translated = event.clone();
                translated.position.1 -= f64::from(crate::caption::HEIGHT);
                let in_header =
                    (0.0..f64::from(crate::caption::HEIGHT)).contains(&event.position.1);
                if in_header && !matches!(event.kind, PointerEventKind::Leave { .. }) {
                    self.ui.input.pointer_pos = (f32::NAN, f32::NAN);
                    if matches!(event.kind, PointerEventKind::Release { .. }) {
                        self.ui.input.pointer_pressed = false;
                    }
                    continue;
                }
                app_dirty |= self.app.pointer_event(&translated, &self.ui.input);
                self.ui.needs_redraw |= apply_pointer_events_into(
                    &mut self.ui.input,
                    &surface,
                    std::slice::from_ref(&translated),
                );
            }
            app_dirty |= (old_cap_hit != new_cap_hit) || (old_over_caption != new_over_caption);
        } else {
            for event in events.iter().filter(|event| event.surface == surface) {
                app_dirty |= self.app.pointer_event(event, &self.ui.input);
            }
            self.ui.apply_pointer_events(&surface, events);
        }
        if let Some(ev) = events
            .iter()
            .rev()
            .find(|ev| matches!(ev.kind, PointerEventKind::Motion { .. }) && ev.surface == surface)
        {
            let wanted = if let Some(edge) = self.ui.caption.as_ref().and_then(|c| {
                c.resize_edge(
                    ev.position.0,
                    ev.position.1,
                    self.ui.canvas.height() + c.height(),
                )
            }) {
                crate::caption::Caption::resize_cursor(edge)
            } else if self.ui.caption.as_ref().is_some_and(|c| {
                c.visible && (0.0..crate::caption::HEIGHT as f32).contains(&c.input.pointer_pos.1)
            }) {
                CursorIcon::Default
            } else {
                self.app.desired_cursor()
            };
            if wanted != self.last_cursor {
                if let Some(ref ptr) = self.pointer {
                    let _ = ptr.set_cursor(conn, wanted);
                }
                self.last_cursor = wanted;
            }
        }
        if events
            .iter()
            .all(|ev| matches!(ev.kind, PointerEventKind::Motion { .. }))
            && !self.ui.input.pointer_pressed
            && !self.app.motion_redraw(old, self.ui.input.pointer_pos)
        {
            self.ui.needs_redraw = was_dirty;
        }
        self.ui.needs_redraw |= app_dirty;
    }
}

impl<A: XdgAppHandler + 'static> PopupHandler for XdgRunner<A> {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        if let Some(ref mut active) = self.active_popup {
            if active.popup.wl_surface() == popup.wl_surface() {
                let w = (config.width.max(1)) as u32;
                let h = (config.height.max(1)) as u32;
                if active.canvas.width() != w || active.canvas.height() != h {
                    active.canvas.resize(w, h);
                    active.shm_buf.invalidate();
                }
                active.configured = true;
                active.needs_redraw = true;
                self.render_popup();
            }
        }
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if self
            .active_popup
            .as_ref()
            .is_some_and(|p| p.popup.wl_surface() == popup.wl_surface())
        {
            self.active_popup = None;
            self.app.on_popup_closed();
            self.ui.needs_redraw = true;
        }
    }
}

impl<A: XdgAppHandler> ShmHandler for XdgRunner<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

macro_rules! impl_runner_dnd_handlers {
    ($runner:ident, $trait:ident) => {
        impl<A: $trait + 'static> DataDeviceHandler for $runner<A> {
            fn enter(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &WlDataDevice,
                x: f64,
                y: f64,
                _: &wl_surface::WlSurface,
            ) {
                let accepts_drop = self.app.accepts_dnd_drop()
                    || self.app.accepts_application_drop() && self.dnd.offers_application();
                if let Some((px, py)) =
                    self.dnd
                        .handle_enter(x, y, self.ui.input.mod_ctrl, accepts_drop)
                {
                    self.app.on_dnd_motion(px, py);
                    self.ui.needs_redraw = true;
                }
            }

            fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
                self.app.on_dnd_leave();
                self.ui.needs_redraw = true;
            }

            fn motion(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &WlDataDevice,
                x: f64,
                y: f64,
            ) {
                let accepts_drop = self.app.accepts_dnd_drop()
                    || self.app.accepts_application_drop() && self.dnd.offers_application();
                if let Some((px, py)) =
                    self.dnd
                        .handle_motion(x, y, self.ui.input.mod_ctrl, accepts_drop)
                {
                    self.app.on_dnd_motion(px, py);
                    self.ui.needs_redraw = true;
                }
            }

            fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

            fn drop_performed(
                &mut self,
                conn: &Connection,
                _: &QueueHandle<Self>,
                _: &WlDataDevice,
            ) {
                if self.app.accepts_dnd_drop()
                    || self.app.accepts_application_drop() && self.dnd.offers_application()
                {
                    self.dnd.handle_drop(conn, self.ui.input.mod_ctrl);
                } else {
                    self.dnd.reject_drop();
                }
                self.app.on_dnd_leave();
                self.ui.needs_redraw = true;
            }
        }

        impl<A: $trait + 'static> DataSourceHandler for $runner<A> {
            fn accept_mime(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &WlDataSource,
                _: Option<String>,
            ) {
            }

            fn send_request(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                source: &WlDataSource,
                mime: String,
                fd: WritePipe,
            ) {
                self.dnd.handle_send_request(source, &mime, fd);
            }

            fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
                if self.dnd.handle_source_done(source) {
                    self.app.on_drag_end();
                    self.ui.needs_redraw = true;
                }
            }

            fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

            fn dnd_finished(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                source: &WlDataSource,
            ) {
                if self.dnd.handle_source_done(source) {
                    self.app.on_drag_end();
                    self.ui.needs_redraw = true;
                }
            }

            fn action(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &WlDataSource,
                _: DndAction,
            ) {
            }
        }

        impl<A: $trait + 'static> DataOfferHandler for $runner<A> {
            fn source_actions(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &mut DragOffer,
                _: DndAction,
            ) {
            }

            fn selected_action(
                &mut self,
                _: &Connection,
                _: &QueueHandle<Self>,
                _: &mut DragOffer,
                _: DndAction,
            ) {
            }
        }
    };
}

impl_runner_dnd_handlers!(XdgRunner, XdgAppHandler);
impl_runner_dnd_handlers!(LayerRunner, LayerAppHandler);

impl<A: XdgAppHandler + 'static> ProvidesRegistryState for XdgRunner<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(
    @<A: XdgAppHandler + 'static> XdgRunner<A>
);
smithay_client_toolkit::delegate_dispatch2!(
    @<A: XdgAppHandler + 'static> XdgRunner<A>
);

impl<A: XdgAppHandler> Dispatch2<ZwpKeyboardShortcutsInhibitManagerV1, XdgRunner<A>>
    for ShortcutInhibitUdata
{
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &ZwpKeyboardShortcutsInhibitManagerV1,
        _: <ZwpKeyboardShortcutsInhibitManagerV1 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}

impl<A: XdgAppHandler> Dispatch2<ZwpKeyboardShortcutsInhibitorV1, XdgRunner<A>>
    for ShortcutInhibitUdata
{
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        _: <ZwpKeyboardShortcutsInhibitorV1 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}

impl<A: XdgAppHandler> Dispatch2<ZwpTextInputManagerV3, XdgRunner<A>> for TextInputMgrUdata {
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}

impl<A: XdgAppHandler> Dispatch2<ZwpTextInputV3, XdgRunner<A>> for TextInputUdata {
    fn event(
        &self,
        runner: &mut XdgRunner<A>,
        ti: &ZwpTextInputV3,
        event: TextInputEvent,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
        match event {
            TextInputEvent::Enter { surface } if &surface == runner.window.wl_surface() => {
                runner.ime.entered = true;
                runner.ime.last_cursor_rect = None;
                runner.ime.clear_pending();
                if runner.app.wants_text_input() {
                    ti.enable();
                    ti.set_content_type(ContentHint::None, ContentPurpose::Terminal);
                    if let Some(rect) = runner.app.ime_cursor_rect().map(ImeRuntime::rect_i32) {
                        ti.set_cursor_rectangle(rect.0, rect.1, rect.2, rect.3);
                        runner.ime.last_cursor_rect = Some(rect);
                    }
                    ti.commit();
                    runner.ime.commit_count = runner.ime.commit_count.wrapping_add(1);
                    runner.ime.enabled = true;
                }
            }
            TextInputEvent::Leave { surface } if &surface == runner.window.wl_surface() => {
                runner.ime.entered = false;
                runner.ime.enabled = false;
                runner.ime.last_cursor_rect = None;
                runner.ime.clear_pending();
                if runner.app.on_ime_event(&ImeEvent::default()) {
                    runner.ui.needs_redraw = true;
                }
            }
            TextInputEvent::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                runner.ime.pending_preedit = ImePreedit {
                    text: text
                        .as_deref()
                        .map(InlineStr::from_str_truncate)
                        .unwrap_or_default(),
                    cursor_begin,
                    cursor_end,
                };
            }
            TextInputEvent::CommitString { text } => {
                runner.ime.pending_commit = text
                    .as_deref()
                    .map(InlineStr::from_str_truncate)
                    .unwrap_or_default();
            }
            TextInputEvent::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                runner.ime.pending_delete_before = before_length;
                runner.ime.pending_delete_after = after_length;
            }
            TextInputEvent::Done { serial } => {
                let ev = ImeEvent {
                    commit: runner.ime.pending_commit,
                    preedit: runner.ime.pending_preedit.clone(),
                    delete_before: runner.ime.pending_delete_before,
                    delete_after: runner.ime.pending_delete_after,
                };
                runner.ime.clear_pending();
                if runner.app.on_ime_event(&ev) {
                    runner.ui.needs_redraw = true;
                }
                if serial == runner.ime.commit_count && runner.ime.entered && runner.ime.enabled {
                    let offset = runner.ui.caption.as_ref().map_or(0, |c| c.height());
                    runner
                        .ime
                        .sync_cursor_rect(runner.app.ime_cursor_rect().map(|mut r| {
                            r.y += offset as f32;
                            r
                        }));
                }
            }
            _ => {}
        }
    }
}

struct PlasmaShellUdata;
struct PlasmaSurfaceUdata;
struct PlasmaWmUdata;

struct PlasmaWindowInner {
    capture_handle: InlineStr<64>,
    id_str: InlineStr<32>,
    app_id: InlineStr<64>,
    title: InlineStr<96>,
    state_flags: u32,
    desktop: Option<usize>,
    desktop_ids: [InlineStr<64>; MAX_WINDOW_DESKTOPS],
    skip_taskbar: bool,
    opened: bool,
}

struct PlasmaWindowUdata {
    state: Mutex<PlasmaWindowInner>,
}

impl PlasmaWindowUdata {
    fn new(id: u32) -> Self {
        let mut buf = InlineStr::<32>::new();
        let _ = core::fmt::write(&mut buf_writer(&mut buf), format_args!("plasma-{id}"));
        Self {
            state: Mutex::new(PlasmaWindowInner {
                capture_handle: InlineStr::new(),
                id_str: buf,
                app_id: InlineStr::new(),
                title: InlineStr::new(),
                state_flags: 0,
                desktop: None,
                desktop_ids: [InlineStr::new(); MAX_WINDOW_DESKTOPS],
                skip_taskbar: false,
                opened: false,
            }),
        }
    }
}

struct InlineWriter<'a, const N: usize>(&'a mut InlineStr<N>);

impl<const N: usize> fmt::Write for InlineWriter<'_, N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.push_str_truncate(s);
        Ok(())
    }
}

fn buf_writer<const N: usize>(buf: &mut InlineStr<N>) -> InlineWriter<'_, N> {
    InlineWriter(buf)
}

fn is_internal_shell_app(app_id: &str) -> bool {
    matches!(
        app_id,
        "rx-panel" | "rx-notify" | "rx-bg" | "rx-lock" | "rx-menu"
    )
}

enum LayerRoleSurface {
    WlrLayer(LayerSurface),
    PlasmaXdg(Window),
}

impl LayerRoleSurface {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Self::WlrLayer(layer) => layer.wl_surface(),
            Self::PlasmaXdg(win) => win.wl_surface(),
        }
    }
}

struct ExtWorkspaceMgrUdata;
struct ExtWorkspaceGroupUdata;
struct ExtWorkspaceUdata;

struct WlrToplevelMgrUdata;
struct ToplevelIdentityUdata;
use crate::toplevel_identity::arenade_toplevel_identity_manager_v1::{
    ArenadeToplevelIdentityManagerV1, Event as IdentityEvent,
};

static NEXT_WLR_TOPLEVEL_ID: AtomicU32 = AtomicU32::new(1);

struct WlrToplevelInner {
    id_str: InlineStr<32>,
    app_id: InlineStr<64>,
    title: InlineStr<96>,
    active: bool,
    minimized: bool,
    maximized: bool,
    opened: bool,
    dirty: bool,
}

struct WlrToplevelUdata {
    state: Mutex<WlrToplevelInner>,
}

impl WlrToplevelUdata {
    fn new() -> Self {
        let id = NEXT_WLR_TOPLEVEL_ID.fetch_add(1, Ordering::Relaxed);
        let mut buf = InlineStr::<32>::new();
        let _ = core::fmt::write(&mut buf_writer(&mut buf), format_args!("wlr-{id}"));
        Self {
            state: Mutex::new(WlrToplevelInner {
                id_str: buf,
                app_id: InlineStr::new(),
                title: InlineStr::new(),
                active: false,
                minimized: false,
                maximized: false,
                opened: false,
                dirty: false,
            }),
        }
    }
}

struct ExtWorkspaceEntry {
    handle: ExtWorkspaceHandleV1,
    active: bool,
}

struct LayerRunner<A: LayerAppHandler> {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    xdg_shell: Option<XdgShell>,
    foreign_toplevel_list: ForeignToplevelList,
    _plasma_wm: Option<OrgKdePlasmaWindowManagement>,
    plasma_windows: Vec<(InlineStr<32>, OrgKdePlasmaWindow)>,
    identity_manager: Option<ArenadeToplevelIdentityManagerV1>,
    wlr_toplevel_mgr: Option<ZwlrForeignToplevelManagerV1>,
    wlr_toplevels: Vec<(InlineStr<32>, ZwlrForeignToplevelHandleV1)>,
    show_desktop_minimized: Vec<InlineStr<32>>,
    show_desktop_last_active: Option<InlineStr<32>>,
    ext_workspace_mgr: Option<ExtWorkspaceManagerV1>,
    ext_workspaces: Vec<ExtWorkspaceEntry>,
    plasma_surface: Option<OrgKdePlasmaSurface>,
    shm: Shm,
    role_surface: Option<LayerRoleSurface>,
    active_popup: Option<ActivePopup>,
    seat: Option<wl_seat::WlSeat>,
    last_serial: u32,
    last_pointer_press_serial: u32,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    dnd: DndRuntime,
    qh: QueueHandle<Self>,
    loop_handle: LoopHandle<'static, Self>,
    layer: Layer,
    keyboard_interactivity: KeyboardInteractivity,
    anchor: Anchor,
    exclusive_zone: i32,
    margin: (i32, i32, i32, i32),
    requested_size: (u32, u32),
    active_output: Option<wl_output::WlOutput>,
    last_input_rect: Option<Option<UiRect>>,
    kwin_blur: Option<OrgKdeKwinBlur>,
    menu_blur_manager: Option<OrgKdeKwinBlurManager>,
    popup_blur_manager: Option<OrgKdeKwinBlurManager>,
    last_blur_rect: Option<Option<UiRect>>,
    output_size: (u32, u32),
    is_panel: bool,
    panel_hidable: bool,
    last_panel_pos: InlineStr<16>,
    last_panel_h: u32,
    ui: CommonUiRuntime,
    app: A,
}

fn output_logical_size(
    output_state: &OutputState,
    target: Option<&wl_output::WlOutput>,
) -> Option<(u32, u32)> {
    let info = if let Some(out) = target {
        output_state.info(out)
    } else {
        output_state
            .outputs()
            .find_map(|out| output_state.info(&out))
    }?;
    if let Some((w, h)) = info.logical_size {
        if w > 0 && h > 0 {
            return Some((w as u32, h as u32));
        }
    }
    let scale = info.scale_factor.max(1) as u32;
    info.modes
        .iter()
        .find(|m| m.current)
        .or_else(|| info.modes.first())
        .and_then(|m| {
            let w = (m.dimensions.0.max(0) as u32) / scale;
            let h = (m.dimensions.1.max(0) as u32) / scale;
            if w > 0 && h > 0 {
                Some((w, h))
            } else {
                None
            }
        })
}

fn compute_layer_surface_size(
    layer: Layer,
    anchor: Anchor,
    margin: (i32, i32, i32, i32),
    requested: (u32, u32),
    output_size: (u32, u32),
) -> (u32, u32) {
    let (out_w, out_h) = (output_size.0.max(1), output_size.1.max(1));
    let (req_w, req_h) = (requested.0.max(1), requested.1.max(1));
    let fullscreen = anchor.contains(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    if fullscreen || layer == Layer::Background {
        return (out_w, out_h);
    }
    let horiz_span = anchor.contains(Anchor::LEFT | Anchor::RIGHT);
    let vert_span = anchor.contains(Anchor::TOP | Anchor::BOTTOM);
    let w = if horiz_span {
        (out_w as i32 - margin.1 - margin.3).max(1) as u32
    } else {
        req_w
    };
    let h = if vert_span {
        (out_h as i32 - margin.0 - margin.2).max(1) as u32
    } else {
        req_h
    };
    (w, h)
}

fn compute_plasma_position(
    layer: Layer,
    anchor: Anchor,
    margin: (i32, i32, i32, i32),
    surf_size: (u32, u32),
    output_size: (u32, u32),
) -> (i32, i32) {
    let (out_w, out_h) = (output_size.0 as i32, output_size.1 as i32);
    let (surf_w, surf_h) = (surf_size.0 as i32, surf_size.1 as i32);
    if layer == Layer::Background {
        return (0, 0);
    }
    let x = if anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT) {
        (out_w - surf_w - margin.1).max(0)
    } else if !anchor.intersects(Anchor::LEFT | Anchor::RIGHT) {
        // Match layer-shell: without horizontal anchors, center within the margins.
        ((out_w - surf_w + margin.3 - margin.1) / 2).max(0)
    } else {
        margin.3.max(0)
    };
    let y = if anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP) {
        (out_h - surf_h - margin.2).max(0)
    } else {
        margin.0.max(0)
    };
    (x, y)
}

impl<A: LayerAppHandler> Drop for LayerRunner<A> {
    fn drop(&mut self) {
        if let Some(manager) = self.identity_manager.take() {
            manager.destroy();
        }
    }
}

impl<A: LayerAppHandler + 'static> LayerRunner<A> {
    fn refresh_themed_pointer(&mut self) {
        if self.pointer.is_none() {
            return;
        }
        let Some(seat) = self.seat.clone() else {
            return;
        };
        if let Some(old) = self.pointer.take() {
            old.pointer().release();
        }
        self.pointer = acquire_themed_pointer(
            &mut self.seat_state,
            &self.compositor,
            &self.shm,
            &self.qh,
            &seat,
            self.ui.cursor_theme.as_str(),
            self.ui.cursor_size,
        );
    }

    fn sync_output_geometry(&mut self) {
        let Some(new_out) = output_logical_size(&self.output_state, self.active_output.as_ref())
        else {
            return;
        };
        if new_out == self.output_size {
            return;
        }
        self.output_size = new_out;
        let surf_size = compute_layer_surface_size(
            self.layer,
            self.anchor,
            self.margin,
            self.requested_size,
            self.output_size,
        );
        if let Some(LayerRoleSurface::PlasmaXdg(ref win)) = self.role_surface {
            if let Some(ref ps) = self.plasma_surface {
                let (x, y) = compute_plasma_position(
                    self.layer,
                    self.anchor,
                    self.margin,
                    surf_size,
                    self.output_size,
                );
                ps.set_position(x, y);
            }
            let fullscreen = self
                .anchor
                .contains(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            if !fullscreen {
                win.set_min_size(Some(surf_size));
                win.set_max_size(Some(surf_size));
            }
            win.commit();
            self.ui.apply_resize(surf_size.0, surf_size.1);
            self.ui.needs_redraw = true;
        }
    }

    fn handle_popup_command(&mut self) {
        match self.app.take_popup_command() {
            Some(PopupCommand::Close) => {
                self.active_popup = None;
            }
            Some(command) => {
                let req = match command {
                    PopupCommand::Open(req) => req,
                    PopupCommand::OpenWorkArea => {
                        let panel_w = self.ui.canvas.width();
                        let panel_h = self.ui.canvas.height();
                        let (out_w, out_h) = self.output_size;
                        let (width, height, gravity) =
                            if self.anchor.contains(Anchor::LEFT | Anchor::RIGHT) {
                                let gravity = if self.anchor.contains(Anchor::TOP) {
                                    PopupGravity::BottomRight
                                } else {
                                    PopupGravity::TopRight
                                };
                                (out_w, out_h.saturating_sub(panel_h), gravity)
                            } else if self.anchor.contains(Anchor::RIGHT) {
                                (
                                    out_w.saturating_sub(panel_w),
                                    out_h,
                                    PopupGravity::BottomLeft,
                                )
                            } else {
                                (
                                    out_w.saturating_sub(panel_w),
                                    out_h,
                                    PopupGravity::BottomRight,
                                )
                            };
                        PopupRequest {
                            anchor_rect: UiRect::new(0.0, 0.0, panel_w as f32, panel_h as f32),
                            width,
                            height,
                            gravity,
                            grab: true,
                        }
                    }
                    PopupCommand::Close => unreachable!(),
                };
                self.active_popup = None;
                let Some(ref xdg_shell) = self.xdg_shell else {
                    return;
                };
                let Some(pos) = build_xdg_positioner(xdg_shell, req) else {
                    return;
                };
                let Some(role) = self.role_surface.as_ref() else {
                    return;
                };
                let parent = match role {
                    LayerRoleSurface::WlrLayer(_) => None,
                    LayerRoleSurface::PlasmaXdg(win) => Some(win.xdg_surface()),
                };
                let Ok(surface) = Surface::new(&self.compositor, &self.qh) else {
                    return;
                };
                let Ok(popup) = Popup::from_surface(parent, &pos, &self.qh, surface, xdg_shell)
                else {
                    return;
                };
                if let LayerRoleSurface::WlrLayer(layer) = role {
                    layer.get_popup(popup.xdg_popup());
                }
                if req.grab {
                    if let Some(ref seat) = self.seat {
                        popup.xdg_popup().grab(seat, self.last_serial);
                    }
                }
                popup.wl_surface().commit();
                let w = req.width.max(1);
                let h = req.height.max(1);
                let Some(mut canvas) = SurfaceCanvas::new(w, h) else {
                    return;
                };
                canvas.inherit_material(&self.ui.canvas);
                let Ok(shm_buf) = ShmSurfaceBuffer::new(&self.shm, w, h) else {
                    return;
                };
                let keyboard_grab = match (command, role) {
                    (PopupCommand::OpenWorkArea, LayerRoleSurface::WlrLayer(layer)) => Some(
                        PopupKeyboardGrab::acquire(layer, self.keyboard_interactivity),
                    ),
                    _ => None,
                };
                let popup_blur = self.popup_blur_manager.as_ref().map(|manager| {
                    let blur = manager.create(popup.wl_surface(), &self.qh, BlurUdata);
                    blur.set_region(None);
                    blur.commit();
                    PopupBlur(blur)
                });
                self.active_popup = Some(ActivePopup {
                    popup,
                    grab_requested: req.grab,
                    canvas,
                    shm_buf,
                    input: InputState {
                        pointer_left: true,
                        pointer_pos: (f32::NAN, f32::NAN),
                        ..InputState::new()
                    },
                    configured: false,
                    needs_redraw: true,
                    frame_pending: false,
                    _keyboard_grab: keyboard_grab,
                    blur: popup_blur,
                    last_blur_rects: None,
                });
            }
            None => {}
        }
    }

    fn render_popup(&mut self) {
        let Some(mut popup) = self.active_popup.take() else {
            return;
        };
        if !popup.configured || popup.frame_pending {
            self.active_popup = Some(popup);
            return;
        }
        let surface = popup.popup.wl_surface();
        surface.frame(
            &self.qh,
            smithay_client_toolkit::compositor::FrameCallbackData(surface.clone()),
        );
        popup.frame_pending = true;
        let app = &mut self.app;
        let theme = &self.ui.theme;
        let text = &mut self.ui.text;
        let keep_open = self
            .ui
            .arena
            .scope(|bump| app.popup_frame(&mut popup.canvas, text, &popup.input, theme, bump));
        popup.input.end_frame();
        popup.needs_redraw = false;
        if !keep_open {
            self.app.on_popup_closed();
            self.ui.needs_redraw = true;
            return;
        }
        if self.app.wants_parent_redraw() {
            self.ui.needs_redraw = true;
        }
        if let Some(ref blur) = popup.blur {
            let desired = app.popup_blur_rects(popup.canvas.width(), popup.canvas.height());
            if desired != popup.last_blur_rects {
                match desired {
                    Some((rects, count)) => {
                        if let Ok(region) = Region::new(&self.compositor) {
                            for rect in rects.iter().take(count) {
                                let rw = (rect.w.round() as i32).max(0);
                                let rh = (rect.h.round() as i32).max(0);
                                if rw > 0 && rh > 0 {
                                    region.add(
                                        rect.x.round() as i32,
                                        rect.y.round() as i32,
                                        rw,
                                        rh,
                                    );
                                }
                            }
                            blur.0.set_region(Some(region.wl_region()));
                        }
                    }
                    None => blur.0.set_region(None),
                }
                blur.0.commit();
                popup.last_blur_rects = desired;
            }
        }
        let result = popup
            .shm_buf
            .present(&popup.canvas, popup.popup.wl_surface());
        popup.needs_redraw = matches!(result, Ok(false));
        if let Err(err) = result {
            eprintln!("core-ui layer popup present error: {err}");
            self.app.on_popup_closed();
            return;
        }
        self.active_popup = Some(popup);
        self.handle_popup_command();
    }

    fn sync_input_region(&mut self, surface: &wl_surface::WlSurface) -> bool {
        let desired_input = self.app.input_region_rect();
        if self.last_input_rect == Some(desired_input) {
            return false;
        }
        match desired_input {
            Some(r) => {
                if let Ok(region) = Region::new(&self.compositor) {
                    let rw = (r.w.round() as i32).max(0);
                    let rh = (r.h.round() as i32).max(0);
                    if rw > 0 && rh > 0 {
                        region.add(r.x.round() as i32, r.y.round() as i32, rw, rh);
                    }
                    surface.set_input_region(Some(region.wl_region()));
                }
            }
            None => surface.set_input_region(None),
        }
        self.last_input_rect = Some(desired_input);
        true
    }

    fn reload_config_if_changed(&mut self) {
        let prev_cursor = (self.ui.cursor_theme, self.ui.cursor_size);
        if let Some(new_cfg) = self.ui.check_config_reload() {
            if (new_cfg.cursor_theme, new_cfg.cursor_size) != prev_cursor {
                self.refresh_themed_pointer();
            }
            self.app.on_config_reload(&new_cfg);
            if let Some(popup) = &mut self.active_popup {
                popup.canvas.inherit_material(&self.ui.canvas);
                popup.needs_redraw = true;
            }
            if self.is_panel && self.panel_hidable != new_cfg.panel_hidable {
                self.panel_hidable = new_cfg.panel_hidable;
                if let Some(ref surface) = self.plasma_surface {
                    let behavior = if self.panel_hidable {
                        PanelBehavior::AutoHide
                    } else {
                        PanelBehavior::AlwaysVisible
                    };
                    surface.set_panel_behavior(behavior as u32);
                    if let Some(role) = &self.role_surface {
                        role.wl_surface().commit();
                    }
                }
            }
            if self.is_panel
                && (new_cfg.panel_height != self.last_panel_h
                    || new_cfg.panel_position != self.last_panel_pos)
            {
                let new_h = new_cfg.panel_height.max(48);
                let (out_w, out_h) = (self.output_size.0.max(1), self.output_size.1.max(1));
                let (anchor, req_w, req_h, canvas_w, canvas_h, exclusive) =
                    match new_cfg.panel_position.as_str() {
                        "top" => (
                            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                            0,
                            new_h,
                            out_w,
                            new_h,
                            new_h as i32,
                        ),
                        "left" => {
                            let w = new_h.max(36);
                            (
                                Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
                                w,
                                0,
                                w,
                                out_h,
                                w as i32,
                            )
                        }
                        "right" => {
                            let w = new_h.max(36);
                            (
                                Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
                                w,
                                0,
                                w,
                                out_h,
                                w as i32,
                            )
                        }
                        _ => (
                            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                            0,
                            new_h,
                            out_w,
                            new_h,
                            new_h as i32,
                        ),
                    };
                self.anchor = anchor;
                self.exclusive_zone = exclusive;
                self.requested_size = (canvas_w, canvas_h);
                match &self.role_surface {
                    Some(LayerRoleSurface::WlrLayer(layer)) => {
                        layer.set_anchor(anchor);
                        layer.set_size(req_w, req_h);
                        apply_wlr_exclusive_zone(layer, anchor, exclusive);
                        layer.commit();
                    }
                    Some(LayerRoleSurface::PlasmaXdg(win)) => {
                        if let Some(ref ps) = self.plasma_surface {
                            let (x, y) = compute_plasma_position(
                                self.layer,
                                anchor,
                                self.margin,
                                (canvas_w, canvas_h),
                                self.output_size,
                            );
                            ps.set_position(x, y);
                        }
                        win.set_min_size(Some((canvas_w, canvas_h)));
                        win.set_max_size(Some((canvas_w, canvas_h)));
                        win.commit();
                    }
                    None => {}
                }
                self.ui.apply_resize(canvas_w, canvas_h);
                self.last_panel_pos = new_cfg.panel_position;
                self.last_panel_h = new_cfg.panel_height;
            }
        }
    }

    fn render_and_present(&mut self) {
        self.ui.shm_buf.update_format(&self.shm);
        if self.ui.frame_pending {
            return;
        }
        let Some(ref role) = self.role_surface else {
            return;
        };
        let surface = role.wl_surface().clone();
        surface.frame(
            &self.qh,
            smithay_client_toolkit::compositor::FrameCallbackData(surface.clone()),
        );
        self.ui.frame_pending = true;
        self.sync_input_region(&surface);
        // A menu uses a full-output input surface. Only blur its visible bounds,
        // and explicitly unset the effect when disabled (an empty KWin region
        // can otherwise request blur for the entire surface).
        if let Some(manager) = self.menu_blur_manager.as_ref() {
            let desired = self
                .app
                .blur_region_rect(self.ui.canvas.width(), self.ui.canvas.height());
            if self.last_blur_rect != Some(desired) {
                if let Some(blur) = self.kwin_blur.take() {
                    manager.unset(&surface);
                    blur.release();
                }
                if let Some(r) = desired.filter(|r| r.w > 0.0 && r.h > 0.0) {
                    if let Ok(region) = Region::new(&self.compositor) {
                        region.add(
                            r.x.round() as i32,
                            r.y.round() as i32,
                            r.w.round() as i32,
                            r.h.round() as i32,
                        );
                        let blur = manager.create(&surface, &self.qh, BlurUdata);
                        blur.set_region(Some(region.wl_region()));
                        blur.commit();
                        self.kwin_blur = Some(blur);
                    }
                }
                self.last_blur_rect = Some(desired);
            }
        }
        if let Some(ref blur) = self.kwin_blur {
            let desired_blur = self
                .app
                .blur_region_rect(self.ui.canvas.width(), self.ui.canvas.height());
            if desired_blur.is_some() && self.last_blur_rect != Some(desired_blur) {
                if let Some(r) = desired_blur {
                    if let Ok(region) = Region::new(&self.compositor) {
                        let rw = (r.w.round() as i32).max(0);
                        let rh = (r.h.round() as i32).max(0);
                        if rw > 0 && rh > 0 {
                            region.add(r.x.round() as i32, r.y.round() as i32, rw, rh);
                        }
                        blur.set_region(Some(region.wl_region()));
                        blur.commit();
                    }
                }
                self.last_blur_rect = Some(desired_blur);
            }
        }
        for drop_ev in self.dnd.poll_drops() {
            self.app.on_dnd_drop(drop_ev);
        }
        self.app.prepare_canvas(&mut self.ui.canvas);
        let app = &mut self.app;
        self.ui
            .present_frame(&surface, |c, t, i, th, b| app.frame(c, t, i, th, b));
        self.handle_popup_command();
        if let Some(req) = self.app.take_drag_request() {
            if self.dnd.start_drag(
                &self.qh,
                &self.compositor,
                &self.shm,
                &self.ui.theme,
                &mut self.ui.text,
                &surface,
                self.last_pointer_press_serial,
                req,
            ) {
                self.ui.input.pointer_pressed = false;
                if self.sync_input_region(&surface) {
                    surface.commit();
                }
            } else {
                self.app.on_drag_end();
            }
        }
        let _ = self.dispatch_wm_actions();
    }

    fn dispatch_wm_actions(&mut self) -> bool {
        let mut sent = false;
        if let Some(idx) = self.app.take_workspace_activation() {
            if let (Some(mgr), Some(entry)) = (
                self.ext_workspace_mgr.as_ref(),
                self.ext_workspaces.get(idx),
            ) {
                entry.handle.activate();
                mgr.commit();
                sent = true;
            }
        }
        if let Some(show) = self.app.take_show_desktop_request() {
            if let Some(ref wm) = self._plasma_wm {
                wm.show_desktop(u32::from(show));
                sent = true;
            } else if !self.wlr_toplevels.is_empty() {
                sent = true;
                if show {
                    self.show_desktop_minimized.clear();
                    self.show_desktop_last_active = None;
                    for (id, handle) in &self.wlr_toplevels {
                        let (is_min, is_act) = handle
                            .data::<WlrToplevelUdata>()
                            .and_then(|u| u.state.lock().ok().map(|s| (s.minimized, s.active)))
                            .unwrap_or((false, false));
                        if !is_min {
                            if is_act {
                                self.show_desktop_last_active = Some(*id);
                            }
                            self.show_desktop_minimized.push(*id);
                            handle.set_minimized();
                        }
                    }
                } else {
                    let mut restored_any = false;
                    let last_active = self.show_desktop_last_active.take();
                    for saved_id in self.show_desktop_minimized.drain(..) {
                        if let Some((_, handle)) =
                            self.wlr_toplevels.iter().find(|(id, _)| *id == saved_id)
                        {
                            handle.unset_minimized();
                            restored_any = true;
                        }
                    }
                    if !restored_any {
                        for (_, handle) in &self.wlr_toplevels {
                            let is_min = handle
                                .data::<WlrToplevelUdata>()
                                .and_then(|u| u.state.lock().ok().map(|s| s.minimized))
                                .unwrap_or(false);
                            if is_min {
                                handle.unset_minimized();
                            }
                        }
                    }
                    if let Some(ref seat) = self.seat {
                        if let Some(act_id) = last_active {
                            if let Some((_, handle)) =
                                self.wlr_toplevels.iter().find(|(id, _)| *id == act_id)
                            {
                                handle.activate(seat);
                            }
                        }
                    }
                }
            }
        }
        let req = self.app.take_toplevel_action().or_else(|| {
            self.app
                .take_activation_request()
                .map(|id| ToplevelActionRequest {
                    id,
                    action: ToplevelAction::Activate,
                })
        });
        if let Some(req) = req {
            if let Some((_, win)) = self
                .plasma_windows
                .iter()
                .find(|(id, _)| id.as_str() == req.id.as_str())
            {
                sent = true;
                let cur_flags = win
                    .data::<PlasmaWindowUdata>()
                    .and_then(|u| u.state.lock().ok().map(|s| s.state_flags))
                    .unwrap_or(0);
                match req.action {
                    ToplevelAction::Activate => {
                        win.set_state(
                            PLASMA_WIN_STATE_ACTIVE | PLASMA_WIN_STATE_MINIMIZED,
                            PLASMA_WIN_STATE_ACTIVE,
                        );
                    }
                    ToplevelAction::ToggleMinimize => {
                        let is_min = (cur_flags & PLASMA_WIN_STATE_MINIMIZED) != 0;
                        if is_min {
                            win.set_state(
                                PLASMA_WIN_STATE_ACTIVE | PLASMA_WIN_STATE_MINIMIZED,
                                PLASMA_WIN_STATE_ACTIVE,
                            );
                        } else {
                            win.set_state(PLASMA_WIN_STATE_MINIMIZED, PLASMA_WIN_STATE_MINIMIZED);
                        }
                    }
                    ToplevelAction::ToggleMaximize => {
                        let is_max = (cur_flags & PLASMA_WIN_STATE_MAXIMIZED) != 0;
                        let target = if is_max {
                            0
                        } else {
                            PLASMA_WIN_STATE_MAXIMIZED
                        };
                        win.set_state(PLASMA_WIN_STATE_MAXIMIZED, target);
                    }
                    ToplevelAction::Close => win.close(),
                }
            } else if let Some((_, handle)) = self
                .wlr_toplevels
                .iter()
                .find(|(id, _)| id.as_str() == req.id.as_str())
            {
                sent = true;
                let (is_min, is_max) = handle
                    .data::<WlrToplevelUdata>()
                    .and_then(|u| u.state.lock().ok().map(|s| (s.minimized, s.maximized)))
                    .unwrap_or((false, false));
                match req.action {
                    ToplevelAction::Activate => {
                        if is_min {
                            handle.unset_minimized();
                        }
                        if let Some(ref seat) = self.seat {
                            handle.activate(seat);
                        }
                    }
                    ToplevelAction::ToggleMinimize => {
                        if is_min {
                            handle.unset_minimized();
                            if let Some(ref seat) = self.seat {
                                handle.activate(seat);
                            }
                        } else {
                            handle.set_minimized();
                        }
                    }
                    ToplevelAction::ToggleMaximize => {
                        if is_max {
                            handle.unset_maximized();
                        } else {
                            handle.set_maximized();
                        }
                    }
                    ToplevelAction::Close => handle.close(),
                }
            }
        }
        sent
    }
}

/// Maps a layer surface's single anchored edge to the corresponding `zwlr_layer_surface_v1` exclusive edge.
fn exclusive_edge_for_anchor(anchor: Anchor) -> Option<WlrLayerAnchor> {
    if anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP) {
        Some(WlrLayerAnchor::Bottom)
    } else if anchor.contains(Anchor::TOP) && !anchor.contains(Anchor::BOTTOM) {
        Some(WlrLayerAnchor::Top)
    } else if anchor.contains(Anchor::LEFT) && !anchor.contains(Anchor::RIGHT) {
        Some(WlrLayerAnchor::Left)
    } else if anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT) {
        Some(WlrLayerAnchor::Right)
    } else {
        None
    }
}

/// Applies `exclusive_zone` and, when bound at v5+, binds `set_exclusive_edge` to the anchored edge.
fn apply_wlr_exclusive_zone(layer: &LayerSurface, anchor: Anchor, exclusive_zone: i32) {
    layer.set_exclusive_zone(exclusive_zone);
    if exclusive_zone > 0 {
        if let Some(edge) = exclusive_edge_for_anchor(anchor) {
            let SurfaceKind::Wlr(wlr) = layer.kind() else {
                return;
            };
            if wlr.version() >= 5 {
                wlr.set_exclusive_edge(edge);
            }
        }
    }
}

fn plasma_role_for_layer(layer: Layer) -> PlasmaRole {
    match layer {
        Layer::Background => PlasmaRole::Desktop,
        Layer::Overlay => PlasmaRole::Notification,
        _ => PlasmaRole::Panel,
    }
}

fn configure_plasma_surface(
    ps: &OrgKdePlasmaSurface,
    config: &LayerSurfaceConfig<'_>,
    surf_size: (u32, u32),
    output_size: (u32, u32),
    set_pos: bool,
) {
    let role = plasma_role_for_layer(config.layer);
    ps.set_role(role as u32);
    if role == PlasmaRole::Panel && config.exclusive_zone > 0 {
        let cfg = ArenaConfig::load_or_default();
        let behavior = if config.namespace == "rx-panel" && cfg.panel_hidable {
            PanelBehavior::AutoHide
        } else {
            PanelBehavior::AlwaysVisible
        };
        ps.set_panel_behavior(behavior as u32);
    }
    if ps.version() >= 2 {
        ps.set_skip_taskbar(1);
    }
    if ps.version() >= 5 {
        ps.set_skip_switcher(1);
    }
    if set_pos {
        let (x, y) = compute_plasma_position(
            config.layer,
            config.anchor,
            config.margin,
            surf_size,
            output_size,
        );
        ps.set_position(x, y);
    }
}

fn software_compositor_active() -> bool {
    std::env::var("LIBGL_ALWAYS_SOFTWARE")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
        || std::env::var("KWIN_COMPOSE")
            .map(|v| v.eq_ignore_ascii_case("Q"))
            .unwrap_or(false)
        || std::path::Path::new("/sys/module/vmwgfx").is_dir()
}

/// Runs a persistent `wlr-layer-shell` or `org_kde_plasma_shell` surface with periodic ticks and
/// toplevel monitoring (`ext-foreign-toplevel-list-v1` + `org_kde_plasma_window_management`).
pub fn run_layer_app<A: LayerAppHandler + 'static>(
    config: LayerSurfaceConfig<'_>,
    app: A,
) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<LayerRunner<A>> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    let compositor = CompositorState::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let xdg_shell = XdgShell::bind(&globals, &qh).ok();
    let foreign_toplevel_list = ForeignToplevelList::new(&globals, &qh);
    let plasma_shell: Option<OrgKdePlasmaShell> = globals.bind(&qh, 1..=8, PlasmaShellUdata).ok();
    let _plasma_wm: Option<OrgKdePlasmaWindowManagement> = if config.layer == Layer::Top {
        match globals.bind(&qh, 1..=13, PlasmaWmUdata) {
            Ok(wm) => Some(wm),
            Err(err) => {
                if config.namespace == "rx-panel" {
                    eprintln!("rx-panel: org_kde_plasma_window_management bind failed: {err}");
                }
                None
            }
        }
    } else {
        None
    };
    let wlr_toplevel_mgr: Option<ZwlrForeignToplevelManagerV1> =
        if config.layer == Layer::Top && _plasma_wm.is_none() {
            globals.bind(&qh, 1..=3, WlrToplevelMgrUdata).ok()
        } else {
            None
        };
    let identity_manager = globals.bind(&qh, 1..=1, ToplevelIdentityUdata).ok();
    if config.namespace == "rx-panel" && wlr_toplevel_mgr.is_some() && identity_manager.is_none() {
        eprintln!("rx-panel: falta el puente de identidad estable de ventanas; inicia ArenaDE con su runtime privado de labwc para habilitar las miniaturas.");
    }
    let ext_workspace_mgr: Option<ExtWorkspaceManagerV1> = if config.layer == Layer::Top {
        globals.bind(&qh, 1..=1, ExtWorkspaceMgrUdata).ok()
    } else {
        None
    };

    let startup_cfg = ArenaConfig::load_or_default();
    let env_output = std::env::var("ARENADE_PANEL_OUTPUT").ok();
    let target_output_name = if config.namespace == "rx-panel" {
        if let Some(ref eo) = env_output {
            if !eo.is_empty() {
                Some(core_arena::InlineStr::from_str_truncate(eo))
            } else if !startup_cfg.panel_output.is_empty() {
                Some(startup_cfg.panel_output)
            } else {
                None
            }
        } else if !startup_cfg.panel_output.is_empty() {
            Some(startup_cfg.panel_output)
        } else {
            None
        }
    } else {
        None
    };

    let mut ui = CommonUiRuntime::new(
        &shm,
        config.width.max(1),
        config.height.max(1),
        app.uses_window_material(),
    )?;
    if config.namespace == "rx-panel" {
        ui.input.pointer_left = true;
    }
    let (ping, ping_source) = calloop::ping::make_ping()?;
    let waker = WakeHandle { ping };
    loop_handle.insert_source(ping_source, |_, _, _| {})?;
    let mut dnd = DndRuntime::new(DataDeviceManagerState::bind(&globals, &qh).ok());
    dnd.set_waker(waker.clone());
    let mut runner = LayerRunner {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        xdg_shell,
        foreign_toplevel_list,
        _plasma_wm,
        plasma_windows: Vec::new(),
        identity_manager,
        wlr_toplevel_mgr,
        wlr_toplevels: Vec::new(),
        show_desktop_minimized: Vec::new(),
        show_desktop_last_active: None,
        ext_workspace_mgr,
        ext_workspaces: Vec::new(),
        plasma_surface: None,
        shm,
        role_surface: None,
        active_popup: None,
        seat: None,
        last_serial: 0,
        last_pointer_press_serial: 0,
        keyboard: None,
        pointer: None,
        dnd,
        qh: qh.clone(),
        loop_handle: loop_handle.clone(),
        layer: config.layer,
        keyboard_interactivity: config.keyboard_interactivity,
        anchor: config.anchor,
        exclusive_zone: config.exclusive_zone,
        margin: config.margin,
        requested_size: (config.width.max(1), config.height.max(1)),
        active_output: None,
        last_input_rect: None,
        kwin_blur: None,
        menu_blur_manager: None,
        popup_blur_manager: None,
        last_blur_rect: None,
        output_size: (1280, 720),
        is_panel: config.namespace == "rx-panel",
        panel_hidable: config.namespace == "rx-panel" && startup_cfg.panel_hidable,
        last_panel_pos: startup_cfg.panel_position,
        last_panel_h: startup_cfg.panel_height,
        ui,
        app,
    };

    runner.app.set_waker(waker);
    if let Some(watch) = runner.ui.config_watch.as_ref() {
        if register_layer_config_watch_source(&loop_handle, watch).is_err() {
            runner.ui.config_watch = None;
        }
    }

    let _ = event_queue.roundtrip(&mut runner);
    let _ = event_queue.roundtrip(&mut runner);
    let selected_output = if let Some(ref want_name) = target_output_name {
        runner.output_state.outputs().find(|out| {
            runner
                .output_state
                .info(out)
                .is_some_and(|info| info.name.as_deref() == Some(want_name.as_str()))
        })
    } else {
        None
    };
    let initial_output_size =
        output_logical_size(&runner.output_state, selected_output.as_ref()).unwrap_or((1280, 720));
    runner.active_output = selected_output.clone();
    runner.output_size = initial_output_size;
    let initial_surf_size = compute_layer_surface_size(
        config.layer,
        config.anchor,
        config.margin,
        (config.width, config.height),
        initial_output_size,
    );
    runner
        .ui
        .resize_before_configure(initial_surf_size.0, initial_surf_size.1);

    let menu_blur_manager = if config.namespace == "rx-menu" {
        globals
            .bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, BlurUdata)
            .ok()
    } else {
        None
    };
    let output_origin = selected_output
        .as_ref()
        .and_then(|out| runner.output_state.info(out))
        .or_else(|| {
            runner
                .output_state
                .outputs()
                .find_map(|out| runner.output_state.info(&out))
        })
        .and_then(|info| info.logical_position)
        .unwrap_or((0, 0));
    runner.app.prepare_background(
        initial_surf_size,
        output_origin,
        menu_blur_manager.is_some(),
    );

    let surface = runner.compositor.create_surface(&qh);
    let kwin_blur = if matches!(config.namespace, "rx-panel" | "rx-power-low-battery")
        && !software_compositor_active()
    {
        globals
            .bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, BlurUdata)
            .ok()
            .map(|manager| {
                let blur = manager.create(&surface, &qh, BlurUdata);
                if config.namespace == "rx-panel" {
                    blur.set_region(None);
                    blur.commit();
                }
                blur
            })
    } else {
        None
    };
    let fullscreen_anchor = config
        .anchor
        .contains(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    let (role_surface, plasma_surface) = if let Ok(layer_shell) = LayerShell::bind(&globals, &qh) {
        let layer = layer_shell.create_layer_surface(
            &qh,
            surface,
            config.layer,
            Some(config.namespace),
            selected_output.as_ref(),
        );
        layer.set_anchor(config.anchor);
        if config.keyboard_interactivity != KeyboardInteractivity::OnDemand
            || globals.contents().with_list(|list| {
                list.iter()
                    .any(|global| global.interface == "zwlr_layer_shell_v1" && global.version >= 4)
            })
        {
            layer.set_keyboard_interactivity(config.keyboard_interactivity);
        }
        let wlr_w = if config.anchor.contains(Anchor::LEFT | Anchor::RIGHT) {
            0
        } else {
            config.width.max(1)
        };
        let wlr_h = if config.anchor.contains(Anchor::TOP | Anchor::BOTTOM) {
            0
        } else {
            config.height.max(1)
        };
        layer.set_size(wlr_w, wlr_h);
        apply_wlr_exclusive_zone(&layer, config.anchor, config.exclusive_zone);
        layer.set_margin(
            config.margin.0,
            config.margin.1,
            config.margin.2,
            config.margin.3,
        );
        layer.commit();
        (LayerRoleSurface::WlrLayer(layer), None)
    } else {
        let Some(ref xdg_shell) = runner.xdg_shell else {
            return Err("neither wlr-layer-shell nor xdg-shell available".into());
        };
        let window = xdg_shell.create_window(surface, WindowDecorations::None, &qh);
        window.set_title(config.namespace);
        window.set_app_id(config.namespace);
        if fullscreen_anchor {
            window.set_fullscreen(None);
        } else {
            window.set_min_size(Some(initial_surf_size));
            window.set_max_size(Some(initial_surf_size));
        }
        let ps = plasma_shell.as_ref().map(|shell| {
            let ps_surf = shell.get_surface(window.wl_surface(), &qh, PlasmaSurfaceUdata);
            configure_plasma_surface(
                &ps_surf,
                &config,
                initial_surf_size,
                initial_output_size,
                true,
            );
            ps_surf
        });
        window.commit();
        (LayerRoleSurface::PlasmaXdg(window), ps)
    };
    runner.role_surface = Some(role_surface);
    runner.plasma_surface = plasma_surface;
    runner.popup_blur_manager =
        if matches!(config.namespace, "rx-panel" | "rx-bg") && !software_compositor_active() {
            globals
                .bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, BlurUdata)
                .ok()
        } else {
            None
        };
    runner.kwin_blur = kwin_blur;
    runner.menu_blur_manager = menu_blur_manager;

    let event_queue = Rc::new(RefCell::new(event_queue));
    register_wayland_source(&loop_handle, conn.clone(), event_queue.clone())?;

    let tick_interval = config.tick_interval.max(Duration::from_millis(16));
    let mut last_tick = Instant::now();
    let mut last_cfg_check = Instant::now();
    let mut panel_pointer_at = None;
    let mut panel_visibility = None;
    while !runner.ui.exit {
        if let Err(err) = drain_wayland_events(&conn, &mut event_queue.borrow_mut(), &mut runner) {
            if is_io_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        let pending_draw =
            (runner.ui.needs_redraw && !runner.ui.first_configure && !runner.ui.frame_pending)
                || runner
                    .active_popup
                    .as_ref()
                    .is_some_and(|p| p.configured && p.needs_redraw && !p.frame_pending);
        let needs_config_poll = runner.ui.config_watch.is_none();
        let hide_timer = if runner.is_panel && runner.panel_hidable {
            panel_pointer_at.and_then(|time: Instant| {
                let elapsed = time.elapsed();
                (elapsed < Duration::from_millis(350))
                    .then(|| Duration::from_millis(350).saturating_sub(elapsed))
            })
        } else {
            None
        };
        let app_timer = match (runner.app.next_timer_timeout(), hide_timer) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let loop_timeout = compute_layer_dispatch_timeout(
            pending_draw,
            tick_interval.saturating_sub(last_tick.elapsed()),
            app_timer,
            needs_config_poll,
        );
        if let Err(err) = event_loop.dispatch(Some(loop_timeout), &mut runner) {
            if is_wayland_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        if needs_config_poll && last_cfg_check.elapsed() >= Duration::from_millis(400) {
            last_cfg_check = Instant::now();
            runner.reload_config_if_changed();
        }
        if last_tick.elapsed() >= tick_interval {
            last_tick = Instant::now();
            if runner.app.on_tick() {
                runner.ui.needs_redraw = true;
                if let Some(popup) = runner.active_popup.as_mut() {
                    popup.needs_redraw = true;
                }
            }
        }
        if runner.app.next_timer_timeout().is_some_and(|d| d.is_zero()) {
            runner.ui.needs_redraw |= runner.app.on_timer_ready();
        }
        for drop_ev in runner.dnd.poll_drops() {
            runner.app.on_dnd_drop(drop_ev);
            runner.ui.needs_redraw = true;
        }
        if runner.app.poll_background() {
            runner.ui.needs_redraw = true;
            if let Some(popup) = runner.active_popup.as_mut() {
                popup.needs_redraw = true;
            }
        }
        if runner.ui.needs_redraw && !runner.ui.first_configure && !runner.ui.exit {
            runner.render_and_present();
        }
        if let (true, Some(LayerRoleSurface::WlrLayer(layer))) =
            (runner.is_panel, &runner.role_surface)
        {
            let bounds = UiRect::new(
                0.0,
                0.0,
                runner.ui.canvas.width() as f32,
                runner.ui.canvas.height() as f32,
            );
            let hovering = runner
                .ui
                .input
                .valid_pointer_pos()
                .is_some_and(|(x, y)| bounds.contains(x, y));
            if hovering || runner.active_popup.is_some() {
                panel_pointer_at = Some(Instant::now());
            }
            let hidden = runner.panel_hidable
                && panel_pointer_at
                    .is_none_or(|time: Instant| time.elapsed() >= Duration::from_millis(350));
            let state = (
                runner.panel_hidable,
                hidden,
                runner.anchor,
                runner.exclusive_zone,
            );
            if panel_visibility != Some(state) {
                panel_visibility = Some(state);
                let mut margin = runner.margin;
                if hidden {
                    let tuck = runner.exclusive_zone.saturating_sub(2);
                    match exclusive_edge_for_anchor(runner.anchor) {
                        Some(WlrLayerAnchor::Top) => margin.0 -= tuck,
                        Some(WlrLayerAnchor::Right) => margin.1 -= tuck,
                        Some(WlrLayerAnchor::Bottom) => margin.2 -= tuck,
                        Some(WlrLayerAnchor::Left) => margin.3 -= tuck,
                        _ => {}
                    }
                }
                layer.set_margin(margin.0, margin.1, margin.2, margin.3);
                layer.set_exclusive_zone(if runner.panel_hidable {
                    -1
                } else {
                    runner.exclusive_zone
                });
                layer.commit();
            }
        }
        if !runner.ui.exit {
            if let Some((margin, (gw, gh))) = runner.app.take_geometry_update() {
                runner.margin = margin;
                if let Some(LayerRoleSurface::WlrLayer(layer)) = &runner.role_surface {
                    layer.set_margin(margin.0, margin.1, margin.2, margin.3);
                    layer.set_size(gw, gh);
                    layer.commit();
                    let _ = conn.flush();
                }
            }
        }
        if !runner.ui.exit && runner.dispatch_wm_actions() {
            let _ = conn.flush();
        }
        if runner
            .active_popup
            .as_ref()
            .is_some_and(|p| p.configured && p.needs_redraw)
            && !runner.ui.exit
        {
            runner.render_popup();
        }
    }
    if let Some(blur) = runner.kwin_blur.take() {
        blur.release();
    }
    if let Some(ps) = runner.plasma_surface.take() {
        ps.destroy();
    }
    match runner.role_surface.take() {
        Some(LayerRoleSurface::WlrLayer(layer)) => {
            layer.wl_surface().attach(None, 0, 0);
            layer.wl_surface().commit();
            drop(layer);
        }
        Some(LayerRoleSurface::PlasmaXdg(win)) => {
            win.wl_surface().attach(None, 0, 0);
            win.wl_surface().commit();
            drop(win);
        }
        None => {}
    }
    let _ = event_queue.borrow_mut().roundtrip(&mut runner);
    let _ = conn.flush();
    drop(event_loop);
    drop(runner);
    Ok(())
}

struct BlurUdata;
impl<A: XdgAppHandler> Dispatch2<ExtBackgroundEffectManagerV1, XdgRunner<A>> for BlurUdata {
    fn event(
        &self,
        state: &mut XdgRunner<A>,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            let available = matches!(flags, wayland_client::WEnum::Value(capabilities) if capabilities.contains(ext_background_effect_manager_v1::Capability::Blur));
            state.background_effect_available = available;
            state.background_effect_size = None;
            if !available {
                if let Some(effect) = &state.background_effect {
                    effect.set_blur_region(None);
                }
            }
            state.app.set_background_blur_available(available);
            state.ui.needs_redraw = true;
        }
    }
}
impl<A: XdgAppHandler> Dispatch2<ExtBackgroundEffectSurfaceV1, XdgRunner<A>> for BlurUdata {
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &ExtBackgroundEffectSurfaceV1,
        _: <ExtBackgroundEffectSurfaceV1 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}

impl<A: XdgAppHandler> Dispatch2<OrgKdeKwinBlurManager, XdgRunner<A>> for BlurUdata {
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &OrgKdeKwinBlurManager,
        _: <OrgKdeKwinBlurManager as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}
impl<A: XdgAppHandler> Dispatch2<OrgKdeKwinBlur, XdgRunner<A>> for BlurUdata {
    fn event(
        &self,
        _: &mut XdgRunner<A>,
        _: &OrgKdeKwinBlur,
        _: <OrgKdeKwinBlur as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<XdgRunner<A>>,
    ) {
    }
}

impl<A: LayerAppHandler> Dispatch2<OrgKdeKwinBlurManager, LayerRunner<A>> for BlurUdata {
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        _: &OrgKdeKwinBlurManager,
        _: <OrgKdeKwinBlurManager as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
    }
}
impl<A: LayerAppHandler> Dispatch2<OrgKdeKwinBlur, LayerRunner<A>> for BlurUdata {
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        _: &OrgKdeKwinBlur,
        _: <OrgKdeKwinBlur as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
    }
}

impl<A: LayerAppHandler> Dispatch2<OrgKdePlasmaShell, LayerRunner<A>> for PlasmaShellUdata {
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        _: &OrgKdePlasmaShell,
        _: <OrgKdePlasmaShell as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
    }
}

impl<A: LayerAppHandler> Dispatch2<OrgKdePlasmaSurface, LayerRunner<A>> for PlasmaSurfaceUdata {
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        _: &OrgKdePlasmaSurface,
        _: <OrgKdePlasmaSurface as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
    }
}

impl<A: LayerAppHandler + 'static> Dispatch2<OrgKdePlasmaWindowManagement, LayerRunner<A>>
    for PlasmaWmUdata
{
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        wm: &OrgKdePlasmaWindowManagement,
        event: PlasmaWmEvent,
        _: &Connection,
        qh: &QueueHandle<LayerRunner<A>>,
    ) {
        if std::env::var_os("ARENADE_WM_DEBUG").is_some() {
            eprintln!("PlasmaWmEvent: {event:?}");
        }
        match event {
            PlasmaWmEvent::Window { id } if wm.version() < 13 => {
                let _ = wm.get_window(id, qh, PlasmaWindowUdata::new(id));
            }
            PlasmaWmEvent::WindowWithUuid { id, uuid } => {
                // Current KWin identifies windows by UUID; numeric IDs are deprecated.
                let data = PlasmaWindowUdata::new(id);
                data.state
                    .lock()
                    .expect("plasma window mutex")
                    .capture_handle = InlineStr::from_str_truncate(&uuid);
                let _ = wm.get_window_by_uuid(uuid, qh, data);
            }
            _ => {}
        }
    }
}

fn invalidate_toplevel_views<A: LayerAppHandler>(state: &mut LayerRunner<A>) {
    state.ui.needs_redraw = true;
    if let Some(popup) = state.active_popup.as_mut() {
        popup.needs_redraw = true;
    }
}

impl<A: LayerAppHandler> Dispatch2<OrgKdePlasmaWindow, LayerRunner<A>> for PlasmaWindowUdata {
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        proxy: &OrgKdePlasmaWindow,
        event: PlasmaWinEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        let mut info = self.state.lock().expect("plasma window mutex");
        match event {
            PlasmaWinEvent::TitleChanged { title } => {
                let next = InlineStr::from_str_truncate(&title);
                if next != info.title {
                    info.title = next;
                    if info.opened
                        && !info.skip_taskbar
                        && !is_internal_shell_app(info.app_id.as_str())
                    {
                        state.app.on_toplevel_event(ToplevelEvent::Updated {
                            id: info.id_str.as_str(),
                            app_id: info.app_id.as_str(),
                            title: info.title.as_str(),
                        });
                        invalidate_toplevel_views(state);
                    }
                }
            }
            PlasmaWinEvent::AppIdChanged { app_id } => {
                let next = InlineStr::from_str_truncate(&app_id);
                if next != info.app_id {
                    info.app_id = next;
                    if info.opened
                        && !info.skip_taskbar
                        && !is_internal_shell_app(info.app_id.as_str())
                    {
                        state.app.on_toplevel_event(ToplevelEvent::Updated {
                            id: info.id_str.as_str(),
                            app_id: info.app_id.as_str(),
                            title: info.title.as_str(),
                        });
                        invalidate_toplevel_views(state);
                    }
                }
            }
            PlasmaWinEvent::StateChanged { flags } => {
                if flags != info.state_flags {
                    info.state_flags = flags;
                    let skip = (flags & PLASMA_WIN_STATE_SKIPTASKBAR) != 0;
                    if skip != info.skip_taskbar {
                        info.skip_taskbar = skip;
                        if info.opened && skip {
                            state.app.on_toplevel_event(ToplevelEvent::Closed {
                                id: info.id_str.as_str(),
                            });
                            info.opened = false;
                            invalidate_toplevel_views(state);
                        }
                    }
                    if info.opened
                        && !info.skip_taskbar
                        && !is_internal_shell_app(info.app_id.as_str())
                    {
                        state.app.on_toplevel_event(ToplevelEvent::State {
                            id: info.id_str.as_str(),
                            active: (flags & PLASMA_WIN_STATE_ACTIVE) != 0,
                            minimized: (flags & PLASMA_WIN_STATE_MINIMIZED) != 0,
                            urgent: (flags & PLASMA_WIN_STATE_DEMANDS_ATTENTION) != 0,
                        });
                        invalidate_toplevel_views(state);
                    }
                }
            }
            PlasmaWinEvent::InitialState => {
                if !info.skip_taskbar && !is_internal_shell_app(info.app_id.as_str()) {
                    info.opened = true;
                    if !state
                        .plasma_windows
                        .iter()
                        .any(|(id, _)| id.as_str() == info.id_str.as_str())
                    {
                        state.plasma_windows.push((info.id_str, proxy.clone()));
                    }
                    state.app.on_toplevel_event(ToplevelEvent::Opened {
                        id: info.id_str.as_str(),
                        app_id: info.app_id.as_str(),
                        title: info.title.as_str(),
                    });
                    state.app.on_toplevel_capture_handle(
                        info.id_str.as_str(),
                        info.capture_handle.as_str(),
                    );
                    state.app.on_toplevel_event(ToplevelEvent::State {
                        id: info.id_str.as_str(),
                        active: (info.state_flags & PLASMA_WIN_STATE_ACTIVE) != 0,
                        minimized: (info.state_flags & PLASMA_WIN_STATE_MINIMIZED) != 0,
                        urgent: (info.state_flags & PLASMA_WIN_STATE_DEMANDS_ATTENTION) != 0,
                    });
                    if info.desktop.is_some() {
                        state.app.on_toplevel_event(ToplevelEvent::Desktop {
                            id: info.id_str.as_str(),
                            desktop: info.desktop,
                        });
                    }
                    if proxy.version() >= 8 {
                        state
                            .app
                            .on_toplevel_desktop_ids(info.id_str.as_str(), &info.desktop_ids);
                    }
                    invalidate_toplevel_views(state);
                }
            }
            PlasmaWinEvent::VirtualDesktopChanged { number } => {
                let desktop = if number < 0 {
                    None
                } else {
                    Some(number as usize)
                };
                info.desktop = desktop;
                if info.opened && !info.skip_taskbar && !is_internal_shell_app(info.app_id.as_str())
                {
                    state.app.on_toplevel_event(ToplevelEvent::Desktop {
                        id: info.id_str.as_str(),
                        desktop,
                    });
                    invalidate_toplevel_views(state);
                }
            }
            PlasmaWinEvent::VirtualDesktopEntered { id: vd_id } => {
                if let Some(index) = info
                    .desktop_ids
                    .iter()
                    .position(InlineStr::is_empty)
                    .filter(|_| !info.desktop_ids.iter().any(|id| id.as_str() == vd_id))
                {
                    info.desktop_ids[index] = InlineStr::from_str_truncate(&vd_id);
                }
                if info.opened && !info.skip_taskbar && !is_internal_shell_app(info.app_id.as_str())
                {
                    state
                        .app
                        .on_toplevel_desktop_ids(info.id_str.as_str(), &info.desktop_ids);
                    invalidate_toplevel_views(state);
                }
            }
            PlasmaWinEvent::VirtualDesktopLeft { is: vd_id } => {
                if let Some(id) = info.desktop_ids.iter_mut().find(|id| id.as_str() == vd_id) {
                    *id = InlineStr::new();
                }
                if info.opened && !info.skip_taskbar && !is_internal_shell_app(info.app_id.as_str())
                {
                    state
                        .app
                        .on_toplevel_desktop_ids(info.id_str.as_str(), &info.desktop_ids);
                    invalidate_toplevel_views(state);
                }
            }
            PlasmaWinEvent::Unmapped => {
                if info.opened {
                    state.app.on_toplevel_event(ToplevelEvent::Closed {
                        id: info.id_str.as_str(),
                    });
                    invalidate_toplevel_views(state);
                }
                state
                    .plasma_windows
                    .retain(|(id, _)| id.as_str() != info.id_str.as_str());
                if proxy.version() >= 4 {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}

impl<A: LayerAppHandler> Dispatch2<ArenadeToplevelIdentityManagerV1, LayerRunner<A>>
    for ToplevelIdentityUdata
{
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        _: &ArenadeToplevelIdentityManagerV1,
        event: IdentityEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        let IdentityEvent::Identifier { cookie, identifier } = event;
        let mut id = InlineStr::<32>::new();
        let _ = core::fmt::write(&mut buf_writer(&mut id), format_args!("wlr-{cookie}"));
        // The callback ignores a window that closed while this reply was pending.
        state.app.on_toplevel_capture_handle(id.as_str(), &identifier);
        // A hover may already be open while the asynchronous identity arrives.
        invalidate_toplevel_views(state);
    }
}

impl<A: LayerAppHandler + 'static> Dispatch2<ZwlrForeignToplevelManagerV1, LayerRunner<A>>
    for WlrToplevelMgrUdata
{
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        _: &ZwlrForeignToplevelManagerV1,
        event: WlrToplevelMgrEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        if matches!(event, WlrToplevelMgrEvent::Finished) {
            state.wlr_toplevel_mgr = None;
            state.wlr_toplevels.clear();
            state.show_desktop_minimized.clear();
            state.show_desktop_last_active = None;
        }
    }

    wayland_client::event_created_child!(LayerRunner<A>, ZwlrForeignToplevelManagerV1, [
        wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, WlrToplevelUdata::new()),
    ]);
}

impl<A: LayerAppHandler> Dispatch2<ZwlrForeignToplevelHandleV1, LayerRunner<A>>
    for WlrToplevelUdata
{
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: WlrToplevelEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        let mut info = self.state.lock().expect("wlr toplevel mutex");
        match event {
            WlrToplevelEvent::Title { title } => {
                let next = InlineStr::from_str_truncate(&title);
                if next != info.title {
                    info.title = next;
                    info.dirty = true;
                }
            }
            WlrToplevelEvent::AppId { app_id } => {
                let next = InlineStr::from_str_truncate(&app_id);
                if next != info.app_id {
                    info.app_id = next;
                    info.dirty = true;
                }
            }
            WlrToplevelEvent::State { state: raw_state } => {
                let mut active = false;
                let mut minimized = false;
                let mut maximized = false;
                for &chunk in raw_state.as_chunks::<4>().0 {
                    let val = u32::from_ne_bytes(chunk);
                    if val == WlrToplevelState::Activated as u32 {
                        active = true;
                    } else if val == WlrToplevelState::Minimized as u32 {
                        minimized = true;
                    } else if val == WlrToplevelState::Maximized as u32 {
                        maximized = true;
                    }
                }
                if active != info.active || minimized != info.minimized || maximized != info.maximized
                {
                    info.active = active;
                    info.minimized = minimized;
                    info.maximized = maximized;
                    info.dirty = true;
                }
            }
            WlrToplevelEvent::Done => {
                if is_internal_shell_app(info.app_id.as_str()) {
                    return;
                }
                if info.opened && !info.dirty {
                    return;
                }
                info.dirty = false;
                if !info.opened {
                    info.opened = true;
                    if !state
                        .wlr_toplevels
                        .iter()
                        .any(|(id, _)| id.as_str() == info.id_str.as_str())
                    {
                        state.wlr_toplevels.push((info.id_str, proxy.clone()));
                    }
                    state.app.on_toplevel_event(ToplevelEvent::Opened {
                        id: info.id_str.as_str(),
                        app_id: info.app_id.as_str(),
                        title: info.title.as_str(),
                    });
                    if let Some(manager) = &state.identity_manager {
                        if let Some(cookie) = info
                            .id_str
                            .as_str()
                            .strip_prefix("wlr-")
                            .and_then(|s| s.parse::<u32>().ok())
                        {
                            manager.identify(proxy.id().protocol_id(), cookie);
                        }
                    }
                } else {
                    state.app.on_toplevel_event(ToplevelEvent::Updated {
                        id: info.id_str.as_str(),
                        app_id: info.app_id.as_str(),
                        title: info.title.as_str(),
                    });
                }
                state.app.on_toplevel_event(ToplevelEvent::State {
                    id: info.id_str.as_str(),
                    active: info.active,
                    minimized: info.minimized,
                    urgent: false,
                });
                invalidate_toplevel_views(state);
            }
            WlrToplevelEvent::Closed => {
                if info.opened {
                    state.app.on_toplevel_event(ToplevelEvent::Closed {
                        id: info.id_str.as_str(),
                    });
                    invalidate_toplevel_views(state);
                }
                state
                    .wlr_toplevels
                    .retain(|(id, _)| id.as_str() != info.id_str.as_str());
                state
                    .show_desktop_minimized
                    .retain(|id| id.as_str() != info.id_str.as_str());
                if state
                    .show_desktop_last_active
                    .is_some_and(|id| id.as_str() == info.id_str.as_str())
                {
                    state.show_desktop_last_active = None;
                }
                proxy.destroy();
            }
            _ => {}
        }
    }
}

impl<A: LayerAppHandler + 'static> Dispatch2<ExtWorkspaceManagerV1, LayerRunner<A>>
    for ExtWorkspaceMgrUdata
{
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        _: &ExtWorkspaceManagerV1,
        event: ExtWorkspaceManagerEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        match event {
            ExtWorkspaceManagerEvent::Workspace { workspace } => {
                if !state.ext_workspaces.iter().any(|w| w.handle == workspace) {
                    state.ext_workspaces.push(ExtWorkspaceEntry {
                        handle: workspace,
                        active: false,
                    });
                }
            }
            ExtWorkspaceManagerEvent::Done => {
                let count = state.ext_workspaces.len().clamp(1, MAX_WINDOW_DESKTOPS);
                let current = state
                    .ext_workspaces
                    .iter()
                    .position(|w| w.active)
                    .unwrap_or(0)
                    .min(count.saturating_sub(1));
                state.app.on_workspace_state(current, count);
                state.ui.needs_redraw = true;
            }
            ExtWorkspaceManagerEvent::Finished => {
                state.ext_workspaces.clear();
                state.ext_workspace_mgr = None;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(LayerRunner<A>, ExtWorkspaceManagerV1, [
        smithay_client_toolkit::reexports::protocols::ext::workspace::v1::client::ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ExtWorkspaceGroupUdata),
        smithay_client_toolkit::reexports::protocols::ext::workspace::v1::client::ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ExtWorkspaceUdata),
    ]);
}

impl<A: LayerAppHandler> Dispatch2<ExtWorkspaceGroupHandleV1, LayerRunner<A>>
    for ExtWorkspaceGroupUdata
{
    fn event(
        &self,
        _: &mut LayerRunner<A>,
        group: &ExtWorkspaceGroupHandleV1,
        event: ExtWorkspaceGroupEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        if matches!(event, ExtWorkspaceGroupEvent::Removed) {
            group.destroy();
        }
    }
}

impl<A: LayerAppHandler> Dispatch2<ExtWorkspaceHandleV1, LayerRunner<A>> for ExtWorkspaceUdata {
    fn event(
        &self,
        state: &mut LayerRunner<A>,
        ws: &ExtWorkspaceHandleV1,
        event: ExtWorkspaceEvent,
        _: &Connection,
        _: &QueueHandle<LayerRunner<A>>,
    ) {
        match event {
            ExtWorkspaceEvent::State { state: ws_state } => {
                let is_active = matches!(
                    ws_state,
                    wayland_client::WEnum::Value(flags) if flags.contains(ExtWorkspaceState::Active)
                );
                if let Some(entry) = state.ext_workspaces.iter_mut().find(|w| &w.handle == ws) {
                    entry.active = is_active;
                }
            }
            ExtWorkspaceEvent::Removed => {
                state.ext_workspaces.retain(|w| &w.handle != ws);
                ws.destroy();
            }
            _ => {}
        }
    }
}

impl<A: LayerAppHandler + 'static> CompositorHandler for LayerRunner<A> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(popup) = &mut self.active_popup {
            if popup.popup.wl_surface() == surface {
                popup.frame_pending = false;
                return;
            }
        }
        self.ui.frame_pending = false;
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        self.active_output = Some(output.clone());
        self.sync_output_geometry();
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl<A: LayerAppHandler + 'static> OutputHandler for LayerRunner<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.sync_output_geometry();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.sync_output_geometry();
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if self.active_output.as_ref() == Some(&output) {
            self.active_output = None;
        }
        self.sync_output_geometry();
    }
}

impl<A: LayerAppHandler + 'static> WindowHandler for LayerRunner<A> {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.ui.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let w = configure
            .new_size
            .0
            .map(|v| v.get())
            .unwrap_or(self.ui.canvas.width());
        let h = configure
            .new_size
            .1
            .map(|v| v.get())
            .unwrap_or(self.ui.canvas.height());
        self.ui.apply_resize(w, h);
        self.render_and_present();
    }
}

impl<A: LayerAppHandler + 'static> LayerShellHandler for LayerRunner<A> {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.ui.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let w = if configure.new_size.0 > 0 {
            configure.new_size.0
        } else {
            self.ui.canvas.width()
        };
        let h = if configure.new_size.1 > 0 {
            configure.new_size.1
        } else {
            self.ui.canvas.height()
        };
        if self.exclusive_zone > 0 {
            let edge_thickness = if self.anchor.contains(Anchor::LEFT | Anchor::RIGHT)
                && !self.anchor.contains(Anchor::TOP | Anchor::BOTTOM)
            {
                h as i32
            } else if self.anchor.contains(Anchor::TOP | Anchor::BOTTOM)
                && !self.anchor.contains(Anchor::LEFT | Anchor::RIGHT)
            {
                w as i32
            } else {
                0
            };
            if edge_thickness > 0 && edge_thickness != self.exclusive_zone {
                self.exclusive_zone = edge_thickness;
                apply_wlr_exclusive_zone(layer, self.anchor, edge_thickness);
                layer.commit();
            }
        }
        self.ui.apply_resize(w, h);
        self.render_and_present();
    }
}

impl<A: LayerAppHandler> ForeignToplevelListHandler for LayerRunner<A> {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelList {
        &mut self.foreign_toplevel_list
    }

    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        toplevel_handle: ExtForeignToplevelHandleV1,
    ) {
        if self._plasma_wm.is_some() || self.wlr_toplevel_mgr.is_some() {
            return;
        }
        if let Some(info) = self.foreign_toplevel_list.info(&toplevel_handle) {
            self.app.on_toplevel_event(ToplevelEvent::Opened {
                id: &info.identifier,
                app_id: &info.app_id,
                title: &info.title,
            });
            self.ui.needs_redraw = true;
        }
    }

    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        toplevel_handle: ExtForeignToplevelHandleV1,
    ) {
        if self._plasma_wm.is_some() || self.wlr_toplevel_mgr.is_some() {
            return;
        }
        if let Some(info) = self.foreign_toplevel_list.info(&toplevel_handle) {
            self.app.on_toplevel_event(ToplevelEvent::Updated {
                id: &info.identifier,
                app_id: &info.app_id,
                title: &info.title,
            });
            self.ui.needs_redraw = true;
        }
    }

    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        toplevel_handle: ExtForeignToplevelHandleV1,
    ) {
        if self._plasma_wm.is_some() || self.wlr_toplevel_mgr.is_some() {
            return;
        }
        if let Some(info) = self.foreign_toplevel_list.info(&toplevel_handle) {
            self.app.on_toplevel_event(ToplevelEvent::Closed {
                id: &info.identifier,
            });
            self.ui.needs_redraw = true;
        }
    }
}

impl<A: LayerAppHandler + 'static> SeatHandler for LayerRunner<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, _wl_kbd, event| state.ui.push_key(&event)),
            ) {
                self.keyboard = Some(kbd);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = acquire_themed_pointer(
                &mut self.seat_state,
                &self.compositor,
                &self.shm,
                qh,
                &seat,
                self.ui.cursor_theme.as_str(),
                self.ui.cursor_size,
            );
        }
        self.dnd.ensure_device(qh, &seat);
        self.seat = Some(seat);
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        release_capability(&mut self.keyboard, &mut self.pointer, capability);
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<A: LayerAppHandler + 'static> KeyboardHandler for LayerRunner<A> {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.last_serial = serial;
        self.ui.input.focus_lost = false;
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.ui.input.focus_lost = true;
        self.ui.needs_redraw = true;
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.last_serial = serial;
        if let Some(ref mut popup) = self.active_popup {
            if event.keysym == Keysym::Escape {
                self.active_popup = None;
                self.app.on_popup_closed();
                self.ui.needs_redraw = true;
                return;
            }
            popup.input.push_key_event(&event);
            popup.needs_redraw = true;
        } else {
            self.ui.push_key(&event);
        }
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if let Some(ref mut popup) = self.active_popup {
            popup.input.push_key_event(&event);
            popup.needs_redraw = true;
        } else {
            self.ui.push_key(&event);
        }
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        mods: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ui
            .input
            .set_modifiers(mods.ctrl, mods.alt, mods.shift, mods.logo);
        if self.dnd.update_preferred_action(
            mods.ctrl,
            self.app.accepts_dnd_drop()
                || self.app.accepts_application_drop() && self.dnd.offers_application(),
        ) {
            self.ui.needs_redraw = true;
        }
    }
}

impl<A: LayerAppHandler + 'static> PointerHandler for LayerRunner<A> {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if events
            .iter()
            .any(|ev| matches!(ev.kind, PointerEventKind::Enter { .. }))
        {
            if let Some(ref ptr) = self.pointer {
                let _ = ptr.set_cursor(conn, CursorIcon::Default);
            }
        }
        for ev in events {
            match ev.kind {
                PointerEventKind::Press { button, serial, .. } => {
                    self.last_serial = serial;
                    if button == BTN_LEFT {
                        self.last_pointer_press_serial = serial;
                    }
                }
                PointerEventKind::Release { serial, .. } => {
                    self.last_serial = serial;
                }
                _ => {}
            }
        }
        if let Some(ref mut popup) = self.active_popup {
            let pop_surf = popup.popup.wl_surface().clone();
            if apply_pointer_events_into(&mut popup.input, &pop_surf, events) {
                popup.needs_redraw = true;
            }
        }
        if let Some(ref role) = self.role_surface {
            let surface = role.wl_surface().clone();
            // Some compositors still deliver outside presses to the parent layer.
            if self.active_popup.as_ref().is_some_and(|p| p.grab_requested)
                && events.iter().any(|ev| {
                    ev.surface == surface && matches!(ev.kind, PointerEventKind::Press { .. })
                })
            {
                self.active_popup = None;
                self.app.on_popup_closed();
                self.ui.needs_redraw = true;
            }
            self.ui.apply_pointer_events(&surface, events);
        }
    }
}

impl<A: LayerAppHandler + 'static> PopupHandler for LayerRunner<A> {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        if let Some(ref mut active) = self.active_popup {
            if active.popup.wl_surface() == popup.wl_surface() {
                let w = (config.width.max(1)) as u32;
                let h = (config.height.max(1)) as u32;
                if active.canvas.width() != w || active.canvas.height() != h {
                    active.canvas.resize(w, h);
                    active.shm_buf.invalidate();
                }
                self.app.on_popup_geometry(UiRect::new(
                    config.position.0 as f32,
                    config.position.1 as f32,
                    w as f32,
                    h as f32,
                ));
                active.configured = true;
                active.needs_redraw = true;
                self.render_popup();
            }
        }
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if self
            .active_popup
            .as_ref()
            .is_some_and(|p| p.popup.wl_surface() == popup.wl_surface())
        {
            self.active_popup = None;
            self.app.on_popup_closed();
            self.ui.needs_redraw = true;
        }
    }
}

impl<A: LayerAppHandler> ShmHandler for LayerRunner<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl<A: LayerAppHandler + 'static> ProvidesRegistryState for LayerRunner<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(
    @<A: LayerAppHandler + 'static> LayerRunner<A>
);
smithay_client_toolkit::delegate_dispatch2!(
    @<A: LayerAppHandler + 'static> LayerRunner<A>
);

struct OverlayLockAdapter<A: XdgAppHandler>(A);

impl<A: XdgAppHandler> LayerAppHandler for OverlayLockAdapter<A> {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        self.0.frame(canvas, text, input, theme, bump)
    }
}

struct LockSurfaceEntry {
    output: wl_output::WlOutput,
    lock_surface: SessionLockSurface,
    shm_buf: ShmSurfaceBuffer,
}

struct SessionLockRunner<A: XdgAppHandler> {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    _session_lock_state: SessionLockState,
    session_lock: Option<SessionLock>,
    surfaces: Vec<LockSurfaceEntry>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    loop_handle: LoopHandle<'static, Self>,
    qh: QueueHandle<Self>,
    ui: CommonUiRuntime,
    app: Option<A>,
    locked_once: bool,
    lock_denied: bool,
}

impl<A: XdgAppHandler + 'static> SessionLockRunner<A> {
    fn ensure_lock_surface(&mut self, output: &wl_output::WlOutput) {
        if self.surfaces.iter().any(|e| &e.output == output) {
            return;
        }
        let Some(lock) = self.session_lock.as_ref() else {
            return;
        };
        let Ok(shm_buf) = ShmSurfaceBuffer::new(&self.shm, 1280, 720) else {
            return;
        };
        let surface = self.compositor.create_surface(&self.qh);
        let lock_surface = lock.create_lock_surface(surface, output, &self.qh);
        self.surfaces.push(LockSurfaceEntry {
            output: output.clone(),
            lock_surface,
            shm_buf,
        });
    }

    fn render_primary(&mut self) {
        let Some(entry) = self.surfaces.first_mut() else {
            return;
        };
        let Some(app) = self.app.as_mut() else {
            return;
        };
        let surface = entry.lock_surface.wl_surface().clone();
        self.ui
            .present_frame(&surface, |c, t, i, th, b| app.frame(c, t, i, th, b));
    }
}

fn run_overlay_lock_fallback<A: XdgAppHandler + 'static>(
    app: A,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = LayerSurfaceConfig {
        namespace: "rx-lock",
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        width: 1280,
        height: 720,
        exclusive_zone: -1,
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        margin: (0, 0, 0, 0),
        tick_interval: Duration::from_millis(500),
    };
    run_layer_app(cfg, OverlayLockAdapter(app))
}

/// Runs a fullscreen screen-locker via `ext-session-lock-v1`, falling back cleanly to a
/// `Layer::Overlay` fullscreen surface if the compositor does not expose `ext-session-lock-v1`.
pub fn run_session_lock_app<A: XdgAppHandler + 'static>(
    app: A,
) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let session_lock_state = SessionLockState::new(&globals, &qh);
    let Ok(session_lock) = session_lock_state.lock(&qh) else {
        return run_overlay_lock_fallback(app);
    };

    let mut event_loop: EventLoop<SessionLockRunner<A>> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let ui = CommonUiRuntime::new(&shm, 1280, 720, false)?;

    let mut runner = SessionLockRunner {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        shm,
        _session_lock_state: session_lock_state,
        session_lock: Some(session_lock),
        surfaces: Vec::new(),
        keyboard: None,
        pointer: None,
        loop_handle: loop_handle.clone(),
        qh: qh.clone(),
        ui,
        app: Some(app),
        locked_once: false,
        lock_denied: false,
    };

    event_queue.roundtrip(&mut runner)?;
    runner.ui.shm_buf.update_format(&runner.shm);
    let existing_outputs: Vec<_> = runner.output_state.outputs().collect();
    for output in existing_outputs {
        runner.ensure_lock_surface(&output);
    }

    let event_queue = Rc::new(RefCell::new(event_queue));
    register_wayland_source(&loop_handle, conn.clone(), event_queue.clone())?;

    let tick_interval = Duration::from_millis(500);
    let mut last_tick = Instant::now();
    while !runner.ui.exit {
        if let Err(err) = drain_wayland_events(&conn, &mut event_queue.borrow_mut(), &mut runner) {
            if is_io_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        if let Err(err) = event_loop.dispatch(Some(tick_interval), &mut runner) {
            if is_wayland_disconnect(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        if last_tick.elapsed() >= tick_interval {
            last_tick = Instant::now();
            runner.ui.needs_redraw = true;
        }
        if runner.ui.needs_redraw && !runner.ui.first_configure && !runner.ui.exit {
            runner.render_primary();
        }
    }

    if runner.lock_denied && !runner.locked_once {
        if let Some(app) = runner.app.take() {
            drop(runner);
            return run_overlay_lock_fallback(app);
        }
        return Ok(());
    }

    if let Some(lock) = runner.session_lock.take() {
        lock.unlock();
        let _ = conn.roundtrip();
    }
    Ok(())
}

impl<A: XdgAppHandler + 'static> SessionLockHandler for SessionLockRunner<A> {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked_once = true;
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.lock_denied = true;
        self.ui.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        session_lock_surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let w = configure.new_size.0.max(1);
        let h = configure.new_size.1.max(1);
        let is_primary = self
            .surfaces
            .first()
            .is_some_and(|e| e.lock_surface.wl_surface() == session_lock_surface.wl_surface());

        if is_primary {
            self.ui.apply_resize(w, h);
            self.render_primary();
            return;
        }

        if let Some(entry) = self
            .surfaces
            .iter_mut()
            .find(|e| e.lock_surface.wl_surface() == session_lock_surface.wl_surface())
        {
            if let Some(mut canvas) = SurfaceCanvas::new(w, h) {
                canvas.clear(self.ui.theme.bg_window);
                let _ = entry
                    .shm_buf
                    .present(&canvas, entry.lock_surface.wl_surface());
            }
        }
    }
}

impl<A: XdgAppHandler + 'static> CompositorHandler for SessionLockRunner<A> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl<A: XdgAppHandler + 'static> OutputHandler for SessionLockRunner<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.ensure_lock_surface(&output);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.surfaces.retain(|e| e.output != output);
    }
}

impl<A: XdgAppHandler + 'static> SeatHandler for SessionLockRunner<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, _wl_kbd, event| state.ui.push_key(&event)),
            ) {
                self.keyboard = Some(kbd);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = acquire_themed_pointer(
                &mut self.seat_state,
                &self.compositor,
                &self.shm,
                qh,
                &seat,
                self.ui.cursor_theme.as_str(),
                self.ui.cursor_size,
            );
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        release_capability(&mut self.keyboard, &mut self.pointer, capability);
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<A: XdgAppHandler + 'static> KeyboardHandler for SessionLockRunner<A> {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.ui.push_key(&event);
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.ui.push_key(&event);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        mods: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ui
            .input
            .set_modifiers(mods.ctrl, mods.alt, mods.shift, mods.logo);
    }
}

impl<A: XdgAppHandler + 'static> PointerHandler for SessionLockRunner<A> {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if events
            .iter()
            .any(|ev| matches!(ev.kind, PointerEventKind::Enter { .. }))
        {
            if let Some(ref ptr) = self.pointer {
                let _ = ptr.set_cursor(conn, CursorIcon::Default);
            }
        }
        if let Some(entry) = self.surfaces.first() {
            let surface = entry.lock_surface.wl_surface().clone();
            self.ui.apply_pointer_events(&surface, events);
        }
    }
}

impl<A: XdgAppHandler + 'static> ShmHandler for SessionLockRunner<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl<A: XdgAppHandler + 'static> ProvidesRegistryState for SessionLockRunner<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(
    @<A: XdgAppHandler + 'static> SessionLockRunner<A>
);
smithay_client_toolkit::delegate_dispatch2!(
    @<A: XdgAppHandler + 'static> SessionLockRunner<A>
);

#[cfg(test)]
mod dnd_protocol_tests {
    use super::*;

    #[test]
    fn rfc2483_uri_list_percent_encodes_and_uses_crlf() {
        let encoded = paths_to_uri_list(["/tmp/carpeta con espacios/archivo (1).txt"]);
        assert_eq!(
            encoded,
            "file:///tmp/carpeta%20con%20espacios/archivo%20%281%29.txt\r\n"
        );
        assert_eq!(ensure_rfc2483_uri_list(&encoded), encoded);
        assert_eq!(
            ensure_rfc2483_uri_list("file:///tmp/sin encoding/nota.txt\n/tmp/dos palabras.md\n"),
            "file:///tmp/sin%20encoding/nota.txt\r\nfile:///tmp/dos%20palabras.md\r\n"
        );
    }

    #[test]
    fn valid_pointer_pos_returns_none_when_pointer_left() {
        let mut input = InputState::new();
        input.pointer_pos = (42.0, 24.0);
        assert_eq!(input.valid_pointer_pos(), Some((42.0, 24.0)));

        input.pointer_left = true;
        input.pointer_pos = (f32::NAN, f32::NAN);
        assert_eq!(input.valid_pointer_pos(), None);
        assert!(
            !UiRect::new(0.0, 0.0, 100.0, 100.0).contains(input.pointer_pos.0, input.pointer_pos.1)
        );

        input.pointer_left = false;
        input.pointer_pos = (10.0, 20.0);
        assert_eq!(input.valid_pointer_pos(), Some((10.0, 20.0)));
    }

    #[test]
    fn dispatch_timeouts_shrink_to_app_hover_timers() {
        assert_eq!(
            compute_xdg_dispatch_timeout(false, None, false, false),
            None
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(false, None, true, false),
            Some(Duration::from_millis(16))
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(false, None, false, true),
            Some(Duration::from_millis(400))
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(false, Some(Duration::from_millis(5)), false, false),
            Some(Duration::from_millis(5))
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(false, Some(Duration::from_millis(250)), false, false),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(false, Some(Duration::from_millis(250)), true, false),
            Some(Duration::from_millis(16))
        );
        assert_eq!(
            compute_xdg_dispatch_timeout(true, Some(Duration::from_millis(250)), false, false),
            Some(Duration::ZERO)
        );

        assert_eq!(
            compute_layer_dispatch_timeout(false, Duration::from_secs(60), None, false),
            Duration::from_secs(60)
        );
        assert_eq!(
            compute_layer_dispatch_timeout(false, Duration::from_secs(60), None, true),
            Duration::from_millis(400)
        );
        assert_eq!(
            compute_layer_dispatch_timeout(
                false,
                Duration::from_millis(500),
                Some(Duration::from_millis(120)),
                false
            ),
            Duration::from_millis(120)
        );
        assert_eq!(
            compute_layer_dispatch_timeout(
                false,
                Duration::from_millis(500),
                Some(Duration::ZERO),
                false
            ),
            Duration::ZERO
        );
        assert_eq!(
            compute_layer_dispatch_timeout(
                true,
                Duration::from_millis(500),
                Some(Duration::from_millis(120)),
                true
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn wake_handle_unblocks_blocking_event_loop_dispatch() {
        let mut event_loop: EventLoop<bool> = EventLoop::try_new().unwrap();
        let (ping, source) = calloop::ping::make_ping().unwrap();
        let waker = WakeHandle { ping };
        event_loop
            .handle()
            .insert_source(source, |_, _, woken| *woken = true)
            .unwrap();
        let mut woken = false;
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            waker.wake();
        });
        let started = Instant::now();
        event_loop
            .dispatch(Some(Duration::from_secs(5)), &mut woken)
            .unwrap();
        assert!(woken);
        assert!(started.elapsed() < Duration::from_secs(1));
        worker.join().unwrap();
    }

    #[test]
    fn plasma_menu_centers_above_panel_and_preserves_edge_anchors() {
        assert_eq!(
            compute_plasma_position(
                Layer::Top,
                Anchor::BOTTOM,
                (0, 0, 60, 0),
                (640, 660),
                (1280, 720)
            ),
            (320, 0)
        );
        assert_eq!(
            compute_plasma_position(
                Layer::Top,
                Anchor::BOTTOM,
                (0, 0, 60, 0),
                (640, 660),
                (1920, 1080)
            ),
            (640, 360)
        );
        assert_eq!(
            compute_plasma_position(
                Layer::Top,
                Anchor::BOTTOM | Anchor::LEFT,
                (0, 0, 60, 4),
                (640, 660),
                (1920, 1080)
            ),
            (4, 360)
        );
        assert_eq!(
            compute_plasma_position(
                Layer::Top,
                Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                (0, 0, 0, 0),
                (1280, 48),
                (1280, 720)
            ),
            (0, 672)
        );
    }

    #[test]
    fn exclusive_edge_maps_single_anchored_panel_edge() {
        assert_eq!(
            exclusive_edge_for_anchor(Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT),
            Some(WlrLayerAnchor::Bottom)
        );
        assert_eq!(
            exclusive_edge_for_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT),
            Some(WlrLayerAnchor::Top)
        );
        assert_eq!(
            exclusive_edge_for_anchor(Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM),
            Some(WlrLayerAnchor::Left)
        );
        assert_eq!(
            exclusive_edge_for_anchor(Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM),
            Some(WlrLayerAnchor::Right)
        );
        assert_eq!(
            exclusive_edge_for_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT),
            None
        );
        assert_eq!(exclusive_edge_for_anchor(Anchor::empty()), None);
    }

    #[test]
    fn parse_screenshot_config_handles_empty_defaults_and_clamps_frames() {
        use std::ffi::OsStr;

        assert_eq!(parse_screenshot_config(None, None, None), None);
        assert_eq!(
            parse_screenshot_config(Some(OsStr::new("")), Some(OsStr::new("1")), None),
            None
        );

        let default_cap =
            parse_screenshot_config(Some(OsStr::new("/tmp/shot.png")), None, None).unwrap();
        assert_eq!(default_cap.path, std::path::PathBuf::from("/tmp/shot.png"));
        assert_eq!(default_cap.frames_remaining, 1);
        assert!(!default_cap.exit_after);

        let clamped_cap = parse_screenshot_config(
            Some(OsStr::new("/tmp/shot2.png")),
            Some(OsStr::new("true")),
            Some(OsStr::new("9999")),
        )
        .unwrap();
        assert_eq!(clamped_cap.frames_remaining, 600);
        assert!(clamped_cap.exit_after);
    }
}
