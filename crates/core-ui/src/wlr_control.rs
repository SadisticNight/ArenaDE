#![forbid(unsafe_code)]

//! Native `wlroots` / `labwc` helpers for gamma control (software brightness,
//! night light, color inversion filter) with a click-through `Layer::Overlay`
//! tint fallback for virtual GPUs (`vmwgfx`), plus output management
//! (projection modes and display scale / magnifier).

use std::io::{Seek, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use core_arena::InlineStr;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::{self, WpViewporter},
};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

const WAYLAND_TIMEOUT: Duration = Duration::from_millis(800);

fn gamma_table_file(table: &[u8]) -> std::io::Result<std::fs::File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(table)?;
    file.flush()?;
    // set_gamma reads from the descriptor's current offset, shared with the
    // compositor. Sending it at EOF causes an invalid_gamma protocol error.
    file.rewind()?;
    Ok(file)
}

fn prefer_overlay_for_drm(root: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let mut found = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| {
            name.strip_prefix("card").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
            })
        }) {
            continue;
        }
        // VMware can accept a gamma LUT without changing the displayed image.
        // Use the compositor's overlay path on VMware-only machines, rather
        // than treating protocol acceptance as proof of a visible effect.
        let driver = std::fs::read_link(entry.path().join("device/driver"));
        if !driver
            .ok()
            .is_some_and(|path| path.file_name().is_some_and(|name| name == "vmwgfx"))
        {
            return false;
        }
        found = true;
    }
    found
}

/// Builds a 3-channel (R, G, B) 16-bit gamma ramp table of `size` entries per
/// channel, encoded as little-endian `u16` bytes.
#[must_use]
pub fn build_gamma_table(
    size: usize,
    brightness_pct: u8,
    night_light: bool,
    color_filter: bool,
) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let scale = 0.25 + 0.75 * (brightness_pct.min(100) as f32 / 100.0);
    let (r_mul, g_mul, b_mul) = if night_light {
        (1.0_f32, 0.82_f32, 0.60_f32)
    } else {
        (1.0_f32, 1.0_f32, 1.0_f32)
    };
    let mut bytes = Vec::with_capacity(size * 3 * 2);
    let denom = (size.saturating_sub(1)).max(1) as f32;
    for mul in [r_mul, g_mul, b_mul] {
        for i in 0..size {
            let mut t = i as f32 / denom;
            if color_filter {
                t = 1.0 - t;
            }
            let val = (t * scale * mul * 65535.0).round().clamp(0.0, 65535.0) as u16;
            bytes.extend_from_slice(&val.to_le_bytes());
        }
    }
    bytes
}

/// Computes a premultiplied `ARGB8888` pixel (`0xAARRGGBB`) for the
/// click-through `Layer::Overlay` tint fallback used when DRM gamma LUTs are
/// unavailable (such as `vmwgfx`).
#[must_use]
pub fn compute_overlay_argb(
    brightness_pct: u8,
    night_light: bool,
    color_filter: bool,
) -> Option<u32> {
    let pct = brightness_pct.min(100);
    if pct >= 100 && !night_light && !color_filter {
        return None;
    }

    // Porter-Duff "over" composition of dimming + night light + color filter.
    let mut out_a = 0.0_f32;
    let mut out_r = 0.0_f32;
    let mut out_g = 0.0_f32;
    let mut out_b = 0.0_f32;

    let mut composite = |sr: f32, sg: f32, sb: f32, sa: f32| {
        if sa <= 0.0 {
            return;
        }
        let inv = 1.0 - sa;
        out_r = sr * sa + out_r * inv;
        out_g = sg * sa + out_g * inv;
        out_b = sb * sa + out_b * inv;
        out_a = sa + out_a * inv;
    };

    if night_light {
        composite(255.0, 136.0, 18.0, 0.24);
    }
    if color_filter {
        composite(64.0, 160.0, 255.0, 0.22);
    }
    if pct < 100 {
        let dim_alpha = ((100 - pct) as f32 / 100.0) * 0.72;
        composite(0.0, 0.0, 0.0, dim_alpha);
    }

    let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
    let r = out_r.round().clamp(0.0, 255.0) as u32;
    let g = out_g.round().clamp(0.0, 255.0) as u32;
    let b = out_b.round().clamp(0.0, 255.0) as u32;
    Some((a << 24) | (r << 16) | (g << 8) | b)
}

struct OverlaySurface {
    surface: wl_surface::WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    width: u32,
    height: u32,
    configured: bool,
    pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,
}

impl OverlaySurface {
    fn destroy(self) {
        if let Some(buf) = self.buffer {
            buf.destroy();
        }
        if let Some(pool) = self.pool {
            pool.destroy();
        }
        if let Some(vp) = self.viewport {
            vp.destroy();
        }
        self.layer_surface.destroy();
        self.surface.destroy();
    }
}

struct GammaOutput {
    global_name: u32,
    output: wl_output::WlOutput,
    control: Option<ZwlrGammaControlV1>,
    gamma_size: Option<u32>,
    failed: bool,
    overlay: Option<OverlaySurface>,
}

struct GammaDispatchState {
    manager: Option<ZwlrGammaControlManagerV1>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    viewporter: Option<WpViewporter>,
    outputs: Vec<GammaOutput>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for GammaDispatchState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == ZwlrGammaControlManagerV1::interface().name {
                    let mgr = registry.bind::<ZwlrGammaControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.manager = Some(mgr);
                } else if interface == wl_compositor::WlCompositor::interface().name {
                    let comp = registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    );
                    state.compositor = Some(comp);
                } else if interface == wl_shm::WlShm::interface().name {
                    let shm = registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ());
                    state.shm = Some(shm);
                } else if interface == ZwlrLayerShellV1::interface().name {
                    let shell =
                        registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(4), qh, ());
                    state.layer_shell = Some(shell);
                } else if interface == WpViewporter::interface().name {
                    let vp = registry.bind::<WpViewporter, _, _>(name, version.min(1), qh, ());
                    state.viewporter = Some(vp);
                } else if interface == wl_output::WlOutput::interface().name
                    && !state.outputs.iter().any(|o| o.global_name == name)
                {
                    let output =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    state.outputs.push(GammaOutput {
                        global_name: name,
                        output,
                        control: None,
                        gamma_size: None,
                        failed: false,
                        overlay: None,
                    });
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(pos) = state.outputs.iter().position(|o| o.global_name == name) {
                    let mut entry = state.outputs.remove(pos);
                    if let Some(ov) = entry.overlay.take() {
                        ov.destroy();
                    }
                    if let Some(ctrl) = entry.control.take() {
                        ctrl.destroy();
                    }
                    if entry.output.version() >= 3 {
                        entry.output.release();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_region::WlRegion, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_region::WlRegion,
        _: wl_region::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewporter, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: wp_viewporter::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: wp_viewport::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for GammaDispatchState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        else {
            return;
        };
        let Some(overlay) = entry.overlay.as_mut() else {
            return;
        };
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                overlay.width = width.max(1);
                overlay.height = height.max(1);
                overlay.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(ov) = entry.overlay.take() {
                    ov.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for GammaDispatchState {
    fn event(
        _: &mut Self,
        _: &ZwlrGammaControlManagerV1,
        _: zwlr_gamma_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for GammaDispatchState {
    fn event(
        state: &mut Self,
        _: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                entry.gamma_size = Some(size);
            }
            zwlr_gamma_control_v1::Event::Failed => {
                entry.failed = true;
                if let Some(ctrl) = entry.control.take() {
                    ctrl.destroy();
                }
            }
            _ => {}
        }
    }
}

/// Persistent `zwlr_gamma_control_manager_v1` + click-through `Layer::Overlay`
/// client kept alive on the worker thread so display tints stay applied while
/// `rx-panel` runs.
pub struct WlrGammaState {
    conn: Connection,
    queue: EventQueue<GammaDispatchState>,
    _registry: wl_registry::WlRegistry,
    state: GammaDispatchState,
    gamma_unsupported: bool,
}

impl WlrGammaState {
    /// Connects to the Wayland display and binds `zwlr_gamma_control_manager_v1`
    /// and/or `zwlr_layer_shell_v1`.
    #[must_use]
    pub fn connect() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let display = conn.display();
        let mut queue = conn.new_event_queue::<GammaDispatchState>();
        let qh = queue.handle();
        let registry = display.get_registry(&qh, ());
        let mut state = GammaDispatchState {
            manager: None,
            compositor: None,
            shm: None,
            layer_shell: None,
            viewporter: None,
            outputs: Vec::new(),
        };
        queue.roundtrip(&mut state).ok()?;
        let has_overlay =
            state.compositor.is_some() && state.shm.is_some() && state.layer_shell.is_some();
        if state.manager.is_none() && !has_overlay {
            return None;
        }
        let gamma_unsupported =
            has_overlay && prefer_overlay_for_drm(std::path::Path::new("/sys/class/drm"));
        Some(Self {
            conn,
            queue,
            _registry: registry,
            state,
            gamma_unsupported,
        })
    }

    fn clear_gamma(&mut self) {
        for entry in &mut self.state.outputs {
            if let Some(ctrl) = entry.control.take() {
                ctrl.destroy();
            }
            entry.gamma_size = None;
            entry.failed = false;
        }
    }

    fn clear_overlays(&mut self) {
        for entry in &mut self.state.outputs {
            if let Some(ov) = entry.overlay.take() {
                ov.destroy();
            }
        }
    }

    fn try_apply_gamma(
        &mut self,
        brightness_pct: u8,
        night_light: bool,
        color_filter: bool,
    ) -> bool {
        let Some(manager) = self.state.manager.clone() else {
            return false;
        };
        let qh = self.queue.handle();
        for entry in &mut self.state.outputs {
            if entry.control.is_none() && !entry.failed {
                entry.gamma_size = None;
                let ctrl = manager.get_gamma_control(&entry.output, &qh, entry.global_name);
                entry.control = Some(ctrl);
            }
        }
        if self.queue.roundtrip(&mut self.state).is_err() {
            return false;
        }

        let mut applied_any = false;
        for entry in &mut self.state.outputs {
            if entry.failed {
                continue;
            }
            let (Some(ctrl), Some(size)) = (entry.control.as_ref(), entry.gamma_size) else {
                continue;
            };
            if size == 0 {
                continue;
            }
            let table = build_gamma_table(size as usize, brightness_pct, night_light, color_filter);
            let Ok(file) = gamma_table_file(&table) else {
                continue;
            };
            ctrl.set_gamma(file.as_fd());
            applied_any = true;
        }
        if self.queue.roundtrip(&mut self.state).is_err() {
            return false;
        }
        applied_any
            && self
                .state
                .outputs
                .iter()
                .any(|o| !o.failed && o.control.is_some())
    }

    fn apply_overlay(&mut self, pixel: u32) -> bool {
        let (Some(compositor), Some(shm), Some(layer_shell)) = (
            self.state.compositor.clone(),
            self.state.shm.clone(),
            self.state.layer_shell.clone(),
        ) else {
            return false;
        };
        let qh = self.queue.handle();
        for entry in &mut self.state.outputs {
            if entry.overlay.is_none() {
                let surface = compositor.create_surface(&qh, ());
                let empty_region = compositor.create_region(&qh, ());
                surface.set_input_region(Some(&empty_region));
                empty_region.destroy();

                let layer_surface = layer_shell.get_layer_surface(
                    &surface,
                    Some(&entry.output),
                    Layer::Overlay,
                    "arenade-display-tint".to_string(),
                    &qh,
                    entry.global_name,
                );
                layer_surface
                    .set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
                layer_surface.set_exclusive_zone(-1);
                layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
                let viewport = self
                    .state
                    .viewporter
                    .as_ref()
                    .map(|vp| vp.get_viewport(&surface, &qh, ()));
                surface.commit();

                entry.overlay = Some(OverlaySurface {
                    surface,
                    layer_surface,
                    viewport,
                    width: 0,
                    height: 0,
                    configured: false,
                    pool: None,
                    buffer: None,
                });
            }
        }
        let deadline = Instant::now() + WAYLAND_TIMEOUT;
        while self
            .state
            .outputs
            .iter()
            .any(|o| o.overlay.as_ref().is_some_and(|ov| !ov.configured))
            && Instant::now() < deadline
        {
            if self.queue.roundtrip(&mut self.state).is_err() {
                return false;
            }
        }

        let px = pixel.to_le_bytes();
        let mut chunk = [0u8; 4096];
        let (chunks, _) = chunk.as_chunks_mut::<4>();
        for c in chunks {
            *c = px;
        }

        let mut any = false;
        for entry in &mut self.state.outputs {
            let Some(ov) = entry.overlay.as_mut() else {
                continue;
            };
            if !ov.configured || ov.width == 0 || ov.height == 0 {
                continue;
            }
            if let Some(vp) = &ov.viewport {
                let Ok(mut file) = tempfile::tempfile() else {
                    continue;
                };
                if file.write_all(&px).is_err() || file.flush().is_err() {
                    continue;
                }
                if let Some(old_buf) = ov.buffer.take() {
                    old_buf.destroy();
                }
                if let Some(old_pool) = ov.pool.take() {
                    old_pool.destroy();
                }
                let pool = shm.create_pool(file.as_fd(), 4, &qh, ());
                let buffer =
                    pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &qh, ());
                vp.set_destination(ov.width as i32, ov.height as i32);
                ov.surface.attach(Some(&buffer), 0, 0);
                ov.surface.damage_buffer(0, 0, 1, 1);
                ov.surface.commit();
                ov.pool = Some(pool);
                ov.buffer = Some(buffer);
                any = true;
                continue;
            }
            let stride = ov.width.saturating_mul(4);
            let total_bytes = (stride as usize).saturating_mul(ov.height as usize);
            let Ok(mut file) = tempfile::tempfile() else {
                continue;
            };
            let mut remaining = total_bytes;
            let mut write_ok = true;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                if file.write_all(&chunk[..n]).is_err() {
                    write_ok = false;
                    break;
                }
                remaining -= n;
            }
            if !write_ok || file.flush().is_err() {
                continue;
            }
            if let Some(old_buf) = ov.buffer.take() {
                old_buf.destroy();
            }
            if let Some(old_pool) = ov.pool.take() {
                old_pool.destroy();
            }
            let pool = shm.create_pool(file.as_fd(), total_bytes as i32, &qh, ());
            let buffer = pool.create_buffer(
                0,
                ov.width as i32,
                ov.height as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
                &qh,
                (),
            );
            ov.surface.attach(Some(&buffer), 0, 0);
            ov.surface
                .damage_buffer(0, 0, ov.width as i32, ov.height as i32);
            ov.surface.commit();
            ov.pool = Some(pool);
            ov.buffer = Some(buffer);
            any = true;
        }
        let _ = self.queue.roundtrip(&mut self.state);
        let _ = self.conn.flush();
        any
    }

    /// Applies brightness (`0..=100`), night light, and color filter across all
    /// active outputs. Uses hardware `zwlr_gamma_control_v1` first and falls
    /// back to a click-through `Layer::Overlay` tint on `vmwgfx`/virtual GPUs.
    pub fn apply(&mut self, brightness_pct: u8, night_light: bool, color_filter: bool) -> bool {
        if self.queue.roundtrip(&mut self.state).is_err() {
            return false;
        }
        let Some(pixel) = compute_overlay_argb(brightness_pct, night_light, color_filter) else {
            self.clear_gamma();
            self.clear_overlays();
            let _ = self.queue.roundtrip(&mut self.state);
            let _ = self.conn.flush();
            return true;
        };
        if self.state.outputs.is_empty() {
            return false;
        }

        if !self.gamma_unsupported {
            if self.try_apply_gamma(brightness_pct, night_light, color_filter) {
                self.clear_overlays();
                let _ = self.queue.roundtrip(&mut self.state);
                let _ = self.conn.flush();
                return true;
            }
            self.clear_gamma();
            self.gamma_unsupported = true;
        }

        self.apply_overlay(pixel)
    }
}

/// Snapshot of a `zwlr_output_head_v1` reported by `zwlr_output_manager_v1`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WlrOutputHead {
    pub name: InlineStr<48>,
    pub enabled: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

struct ModeRecord {
    proxy: ZwlrOutputModeV1,
    width: i32,
    height: i32,
    preferred: bool,
}

struct HeadRecord {
    proxy: ZwlrOutputHeadV1,
    name: InlineStr<48>,
    enabled: bool,
    x: i32,
    y: i32,
    scale: f64,
    current_mode: Option<usize>,
    modes: Vec<ModeRecord>,
}

struct OutputMgrState {
    manager: Option<ZwlrOutputManagerV1>,
    serial: Option<u32>,
    heads: Vec<HeadRecord>,
    config_result: Option<bool>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for OutputMgrState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == ZwlrOutputManagerV1::interface().name {
                let mgr = registry.bind::<ZwlrOutputManagerV1, _, _>(name, version.min(4), qh, ());
                state.manager = Some(mgr);
            }
        }
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for OutputMgrState {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_manager_v1::Event::Done { serial } = event {
            state.serial = Some(serial);
        }
    }

    event_created_child!(OutputMgrState, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for OutputMgrState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idx = match state.heads.iter().position(|h| h.proxy == *proxy) {
            Some(i) => i,
            None => {
                state.heads.push(HeadRecord {
                    proxy: proxy.clone(),
                    name: InlineStr::new(),
                    enabled: false,
                    x: 0,
                    y: 0,
                    scale: 1.0,
                    current_mode: None,
                    modes: Vec::new(),
                });
                state.heads.len() - 1
            }
        };
        let head = &mut state.heads[idx];
        match event {
            zwlr_output_head_v1::Event::Name { name } => {
                head.name = InlineStr::from_str_truncate(&name);
            }
            zwlr_output_head_v1::Event::Enabled { enabled } => {
                head.enabled = enabled != 0;
            }
            zwlr_output_head_v1::Event::Position { x, y } => {
                head.x = x;
                head.y = y;
            }
            zwlr_output_head_v1::Event::Scale { scale } => {
                head.scale = scale;
            }
            zwlr_output_head_v1::Event::Mode { mode } => {
                head.modes.push(ModeRecord {
                    proxy: mode,
                    width: 0,
                    height: 0,
                    preferred: false,
                });
            }
            zwlr_output_head_v1::Event::CurrentMode { mode } => {
                head.current_mode = head.modes.iter().position(|m| m.proxy == mode);
            }
            zwlr_output_head_v1::Event::Finished => {
                state.heads.remove(idx);
            }
            _ => {}
        }
    }

    event_created_child!(OutputMgrState, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for OutputMgrState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        for head in &mut state.heads {
            if let Some(mode) = head.modes.iter_mut().find(|m| m.proxy == *proxy) {
                match event {
                    zwlr_output_mode_v1::Event::Size { width, height } => {
                        mode.width = width;
                        mode.height = height;
                    }
                    zwlr_output_mode_v1::Event::Preferred => {
                        mode.preferred = true;
                    }
                    _ => {}
                }
                break;
            }
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for OutputMgrState {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_configuration_v1::Event::Succeeded => state.config_result = Some(true),
            zwlr_output_configuration_v1::Event::Failed
            | zwlr_output_configuration_v1::Event::Cancelled => state.config_result = Some(false),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for OutputMgrState {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: wayland_protocols_wlr::output_management::v1::client::zwlr_output_configuration_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn connect_output_manager() -> Option<(Connection, EventQueue<OutputMgrState>, OutputMgrState)> {
    let conn = Connection::connect_to_env().ok()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<OutputMgrState>();
    let qh = queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = OutputMgrState {
        manager: None,
        serial: None,
        heads: Vec::new(),
        config_result: None,
    };
    queue.roundtrip(&mut state).ok()?;
    state.manager.as_ref()?;
    let deadline = Instant::now() + WAYLAND_TIMEOUT;
    while state.serial.is_none() && Instant::now() < deadline {
        queue.roundtrip(&mut state).ok()?;
    }
    state.serial?;
    // Built-in panel first; external-only desktops retain compositor order.
    if let Some(i) = state
        .heads
        .iter()
        .position(|h| h.name.as_str().starts_with("eDP") || h.name.as_str().starts_with("LVDS"))
    {
        state.heads.swap(0, i);
    }
    Some((conn, queue, state))
}

fn head_dimensions(head: &HeadRecord) -> (u32, u32) {
    let mode = head
        .current_mode
        .and_then(|idx| head.modes.get(idx))
        .or_else(|| head.modes.iter().find(|m| m.preferred))
        .or_else(|| head.modes.first());
    mode.map(|m| (m.width.max(0) as u32, m.height.max(0) as u32))
        .unwrap_or((0, 0))
}

/// Lists outputs reported by `zwlr_output_manager_v1`, or `None` if unavailable.
#[must_use]
pub fn list_wlr_outputs() -> Option<Vec<WlrOutputHead>> {
    let (_, _, state) = connect_output_manager()?;
    Some(
        state
            .heads
            .iter()
            .map(|h| {
                let (width, height) = head_dimensions(h);
                WlrOutputHead {
                    name: h.name,
                    enabled: h.enabled,
                    x: h.x,
                    y: h.y,
                    width,
                    height,
                    scale: h.scale,
                }
            })
            .collect(),
    )
}

fn commit_configuration(
    conn: &Connection,
    queue: &mut EventQueue<OutputMgrState>,
    state: &mut OutputMgrState,
    config: ZwlrOutputConfigurationV1,
) -> Result<(), &'static str> {
    config.apply();
    let _ = conn.flush();
    let deadline = Instant::now() + WAYLAND_TIMEOUT;
    while state.config_result.is_none() && Instant::now() < deadline {
        if queue.roundtrip(state).is_err() {
            config.destroy();
            return Err("No se pudo aplicar la configuración de pantalla");
        }
    }
    config.destroy();
    if state.config_result == Some(true) {
        Ok(())
    } else {
        Err("El compositor rechazó la configuración de pantalla")
    }
}

/// Applies projection mode (`0`=PC only, `1`=Duplicate, `2`=Extend, `3`=Second
/// only) using `zwlr_output_manager_v1`.
pub fn apply_wlr_projection(mode: usize) -> Result<(), &'static str> {
    let (conn, mut queue, mut state) =
        connect_output_manager().ok_or("Gestión de pantallas no disponible")?;
    if state.heads.len() < 2 {
        return Err("Conecta una segunda pantalla para proyectar");
    }
    let Some(manager) = state.manager.clone() else {
        return Err("Gestión de pantallas no disponible");
    };
    let Some(serial) = state.serial else {
        return Err("Gestión de pantallas no disponible");
    };
    let (w0, _) = head_dimensions(&state.heads[0]);
    if mode == 2 && w0 == 0 {
        return Err("Configura primero la resolución de la pantalla principal");
    }
    let qh = queue.handle();
    let config = manager.create_configuration(serial, &qh, ());
    for (i, head) in state.heads.iter().enumerate() {
        let enable = match (mode, i) {
            (0, 0) => true,
            (0, _) => false,
            (1, 0 | 1) => true,
            (2, 0 | 1) => true,
            (3, 1) => true,
            _ => false,
        };
        if enable {
            let cfg_head = config.enable_head(&head.proxy, &qh, ());
            let x = match (mode, i) {
                (2, 1) => w0 as i32,
                _ => 0,
            };
            cfg_head.set_position(x, 0);
        } else {
            config.disable_head(&head.proxy);
        }
    }
    commit_configuration(&conn, &mut queue, &mut state, config)
}

/// Toggles magnifier zoom on `labwc` / wlroots by scaling the primary enabled
/// output between `1.5` and `1.0`.
pub fn set_wlr_primary_scale(zoomed: bool) -> Result<(), &'static str> {
    let (conn, mut queue, mut state) =
        connect_output_manager().ok_or("Zoom de pantalla no disponible")?;
    let Some(manager) = state.manager.clone() else {
        return Err("Zoom de pantalla no disponible");
    };
    let Some(serial) = state.serial else {
        return Err("Zoom de pantalla no disponible");
    };
    let qh = queue.handle();
    let config = manager.create_configuration(serial, &qh, ());
    let mut set_primary = false;
    for head in &state.heads {
        if head.enabled {
            let cfg_head = config.enable_head(&head.proxy, &qh, ());
            if !set_primary {
                cfg_head.set_scale(if zoomed { 1.5 } else { 1.0 });
                set_primary = true;
            }
        } else {
            config.disable_head(&head.proxy);
        }
    }
    commit_configuration(&conn, &mut queue, &mut state, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vmware_uses_overlay_without_misclassifying_connectors_or_physical_gpus() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        assert!(!prefer_overlay_for_drm(root.path()));
        std::fs::create_dir_all(root.path().join("card0/device")).unwrap();
        symlink("/drivers/vmwgfx", root.path().join("card0/device/driver")).unwrap();
        std::fs::create_dir(root.path().join("card0-Virtual-1")).unwrap();
        std::fs::create_dir(root.path().join("renderD128")).unwrap();
        assert!(prefer_overlay_for_drm(root.path()));
        std::fs::create_dir_all(root.path().join("card1/device")).unwrap();
        symlink("/drivers/i915", root.path().join("card1/device/driver")).unwrap();
        assert!(!prefer_overlay_for_drm(root.path()));
        std::fs::remove_file(root.path().join("card1/device/driver")).unwrap();
        assert!(!prefer_overlay_for_drm(root.path()));
    }

    #[test]
    fn gamma_descriptor_delivers_complete_ramps_from_current_offset() {
        use std::io::Read;

        for (brightness, night, filter) in
            [(100, true, false), (45, true, false), (100, false, true)]
        {
            let table = build_gamma_table(256, brightness, night, filter);
            let file = gamma_table_file(&table).unwrap();
            // A duplicate shares the offset, just like the fd passed over Wayland.
            let mut compositor_fd = file.try_clone().unwrap();
            let mut received = vec![0; table.len()];
            compositor_fd.read_exact(&mut received).unwrap();
            assert_eq!(received, table);
            assert_eq!(compositor_fd.read(&mut [0]).unwrap(), 0);
        }
    }

    #[test]
    fn gamma_table_encodes_brightness_night_and_inversion() {
        let normal = build_gamma_table(4, 100, false, false);
        assert_eq!(normal.len(), 4 * 3 * 2);
        let r_last = u16::from_le_bytes([normal[6], normal[7]]);
        assert_eq!(r_last, 65535);

        let dimmed = build_gamma_table(4, 0, false, false);
        let r_dim = u16::from_le_bytes([dimmed[6], dimmed[7]]);
        assert!(r_dim > 15000 && r_dim < 17000);

        let night = build_gamma_table(4, 100, true, false);
        let r_night = u16::from_le_bytes([night[6], night[7]]);
        let b_night = u16::from_le_bytes([night[22], night[23]]);
        assert!(r_night > b_night);

        let inverted = build_gamma_table(4, 100, false, true);
        let r_first = u16::from_le_bytes([inverted[0], inverted[1]]);
        let r_end = u16::from_le_bytes([inverted[6], inverted[7]]);
        assert_eq!(r_first, 65535);
        assert_eq!(r_end, 0);
    }

    #[test]
    fn overlay_argb_composes_dimming_night_light_and_filter() {
        assert_eq!(compute_overlay_argb(100, false, false), None);

        let dimmed = compute_overlay_argb(50, false, false).unwrap();
        let a_dim = dimmed >> 24;
        assert!(a_dim > 80 && a_dim < 100);
        assert_eq!(dimmed & 0x00FF_FFFF, 0);

        let night = compute_overlay_argb(100, true, false).unwrap();
        let r_night = (night >> 16) & 0xFF;
        let b_night = night & 0xFF;
        assert!(r_night > b_night);

        let filter = compute_overlay_argb(100, false, true).unwrap();
        let b_filter = filter & 0xFF;
        let r_filter = (filter >> 16) & 0xFF;
        assert!(b_filter > r_filter);
    }
}
