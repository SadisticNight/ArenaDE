#![forbid(unsafe_code)]

//! Smithay protocol handlers for `rx-comp`.

use core_comp::ClientRole;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{
    layer_map_for_output, PopupKind, Space, Window, WindowSurfaceType,
};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::Serial;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    get_parent, is_sync_subsurface, with_states, CompositorClientState, CompositorHandler,
    CompositorState,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
    ServerDndGrabHandler,
};
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_data_device, delegate_layer_shell, delegate_output,
    delegate_seat, delegate_shm, delegate_xdg_shell,
};

use crate::state::{ClientState, RxComp};

impl CompositorHandler for RxComp {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("missing ClientState")
            .compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self
                .space
                .elements()
                .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
            {
                window.on_commit();
            }
        }

        send_initial_xdg_configure(&self.space, surface);
        send_initial_layer_configure(&self.space, surface);
        self.popups.commit(surface);
        self.needs_redraw = true;
    }
}

fn send_initial_xdg_configure(space: &Space<Window>, surface: &WlSurface) {
    if let Some(window) = space
        .elements()
        .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
    {
        if let Some(toplevel) = window.toplevel() {
            let initial_sent = with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .is_some_and(|data| data.lock().is_ok_and(|guard| guard.initial_configure_sent))
            });
            if !initial_sent {
                toplevel.send_configure();
            }
        }
    }
}

fn send_initial_layer_configure(space: &Space<Window>, surface: &WlSurface) {
    for output in space.outputs() {
        let mut map = layer_map_for_output(output);
        if let Some(layer) = map
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .cloned()
        {
            let initial_sent = with_states(surface, |states| {
                states
                    .data_map
                    .get::<LayerSurfaceData>()
                    .is_some_and(|data| data.lock().is_ok_and(|guard| guard.initial_configure_sent))
            });
            if !initial_sent {
                layer.layer_surface().send_configure();
            }
            map.arrange();
            break;
        }
    }
}

impl BufferHandler for RxComp {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for RxComp {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for RxComp {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let offset = self.next_window_offset;
        self.next_window_offset = if offset >= 200 { 40 } else { offset + 28 };

        let window = Window::new_wayland_window(surface.clone());
        self.space.map_element(window, (offset, offset), false);
        surface.send_configure();
        self.needs_redraw = true;
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, _surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {}

    fn resize_request(
        &mut self,
        _surface: ToplevelSurface,
        _seat: WlSeat,
        _serial: Serial,
        _edges: xdg_toplevel::ResizeEdge,
    ) {
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}
}

impl WlrLayerShellHandler for RxComp {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        _namespace: String,
    ) {
        let target_output = output
            .as_ref()
            .and_then(smithay::output::Output::from_resource)
            .or_else(|| self.space.outputs().next().cloned());

        if let Some(out) = target_output {
            let mut map = layer_map_for_output(&out);
            let _ = map.map_layer(&surface);
            map.arrange();
            surface.send_configure();
            self.needs_redraw = true;
        }
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        for output in self.space.outputs() {
            let mut map = layer_map_for_output(output);
            map.unmap_layer(&surface);
            map.arrange();
        }
        self.needs_redraw = true;
    }
}

impl SeatHandler for RxComp {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client);
    }
}

impl SelectionHandler for RxComp {
    type SelectionUserData = ();
}

impl DataDeviceHandler for RxComp {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for RxComp {}
impl ServerDndGrabHandler for RxComp {}

impl OutputHandler for RxComp {}

delegate_compositor!(RxComp);
delegate_shm!(RxComp);
delegate_xdg_shell!(RxComp);
delegate_layer_shell!(RxComp);
delegate_seat!(RxComp);
delegate_data_device!(RxComp);
delegate_output!(RxComp);

/// Returns `true` if `output_manager_state` is alive (keeps field used cleanly).
#[must_use]
pub fn output_manager_ready(state: &RxComp) -> bool {
    let _: &OutputManagerState = &state.output_manager_state;
    let _: ClientRole = ClientRole::UntrustedWayland;
    true
}
