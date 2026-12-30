#![forbid(unsafe_code)]

//! Compositor state, Wayland socket listener, and `core-comp` security policy wiring.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Instant;

use core_arena::CycleArena;
use core_comp::{Capability, ClientRole, CompositorState as SecurityState, SecurityPolicy};
use smithay::desktop::{PopupManager, Space, Window, WindowSurfaceType};
use smithay::input::{Seat, SeatState};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, LoopSignal, Mode, PostAction};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle, Resource};
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::socket::ListeningSocketSource;

use crate::auth::classify_client_stream;

/// Per-client Wayland state attached when a client connects.
#[derive(Debug)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub role: ClientRole,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            compositor_state: CompositorClientState::default(),
            role: ClientRole::UntrustedWayland,
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// Top-level event-loop data combining [`RxComp`] and the Wayland [`Display`].
pub struct CalloopData {
    pub state: RxComp,
    pub display: Display<RxComp>,
}

/// Core state for ArenaDE's `rx-comp` Wayland compositor.
pub struct RxComp {
    pub start_time: Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,
    pub space: Space<Window>,
    pub loop_signal: LoopSignal,
    pub security: SecurityState,
    pub frame_arena: CycleArena,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub data_device_state: DataDeviceState,
    pub popups: PopupManager,
    pub seat: Seat<Self>,

    pub needs_redraw: bool,
    pub next_window_offset: i32,
}

impl RxComp {
    /// Initializes compositor globals, ACL-filtered layer shell, and Wayland socket sources.
    pub fn new(
        event_loop: &mut EventLoop<'_, CalloopData>,
        display: &Display<Self>,
    ) -> Result<Self, String> {
        let start_time = Instant::now();
        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new_with_filter::<Self, _>(&dh, |client| {
            let role = client
                .get_data::<ClientState>()
                .map_or(ClientRole::UntrustedWayland, |data| data.role);
            SecurityPolicy::can_use(role, Capability::LayerShell)
        });
        let shm_state = ShmState::new::<Self>(&dh, Vec::new());
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let mut seat_state = SeatState::new();
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let popups = PopupManager::default();

        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "rx-comp");
        seat.add_keyboard(Default::default(), 200, 25)
            .map_err(|err| format!("failed to add keyboard to seat: {err}"))?;
        seat.add_pointer();

        let socket_name = Self::init_wayland_listener(display, event_loop)?;
        let loop_signal = event_loop.get_signal();

        Ok(Self {
            start_time,
            socket_name,
            display_handle: dh,
            space: Space::default(),
            loop_signal,
            security: SecurityState::new(),
            frame_arena: CycleArena::new(),
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            popups,
            seat,
            needs_redraw: true,
            next_window_offset: 40,
        })
    }

    fn init_wayland_listener(
        display: &Display<Self>,
        event_loop: &mut EventLoop<'_, CalloopData>,
    ) -> Result<OsString, String> {
        let listening_socket = ListeningSocketSource::new_auto()
            .map_err(|err| format!("failed to bind Wayland listening socket: {err}"))?;
        let socket_name = listening_socket.socket_name().to_os_string();
        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, data| {
                let role = classify_client_stream(&client_stream);
                let client_state = Arc::new(ClientState {
                    compositor_state: CompositorClientState::default(),
                    role,
                });
                if let Err(err) = data
                    .display
                    .handle()
                    .insert_client(client_stream, client_state)
                {
                    eprintln!("rx-comp: failed to insert Wayland client: {err}");
                }
            })
            .map_err(|err| format!("failed to register Wayland listening source: {err}"))?;

        let poll_fd = display
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .map_err(|err| format!("failed to clone Wayland display poll fd: {err}"))?;

        loop_handle
            .insert_source(
                Generic::new(poll_fd, Interest::READ, Mode::Level),
                |_, _, data| {
                    if let Err(err) = data.display.dispatch_clients(&mut data.state) {
                        eprintln!("rx-comp: dispatch_clients error: {err}");
                    }
                    let _ = data.display.flush_clients();
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|err| format!("failed to register Wayland display source: {err}"))?;

        Ok(socket_name)
    }

    /// Returns the surface and its global logical origin under `pos`, if any.
    #[must_use]
    pub fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.space.element_under(pos).and_then(|(window, location)| {
            window
                .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(surface, offset)| (surface, (offset + location).to_f64()))
        })
    }

    /// Resolves the [`ClientRole`] that owns `surface`, failing closed to [`ClientRole::UntrustedWayland`].
    #[must_use]
    pub fn client_role_for_surface(&self, surface: &WlSurface) -> ClientRole {
        self.display_handle
            .get_client(surface.id())
            .ok()
            .and_then(|client| client.get_data::<ClientState>().map(|data| data.role))
            .unwrap_or(ClientRole::UntrustedWayland)
    }
}
