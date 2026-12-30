#![forbid(unsafe_code)]

//! Nested Winit backend for `rx-comp` development and windowed testing.

use std::time::Duration;

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::EventLoop;
use smithay::utils::{Rectangle, Transform};

use crate::state::{CalloopData, RxComp};

/// Initializes the nested Winit window, registers an output, and drives event-driven redraws.
pub fn init_winit(
    event_loop: &mut EventLoop<'_, CalloopData>,
    data: &mut CalloopData,
) -> Result<(), String> {
    let (mut backend, winit) = winit::init::<GlesRenderer>()
        .map_err(|err| format!("failed to initialize winit backend: {err}"))?;

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };

    let output = Output::new(
        "rx-comp-winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "ArenaDE".into(),
            model: "rx-comp".into(),
        },
    );
    let _global = output.create_global::<RxComp>(&data.display.handle());
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    data.state.space.map_output(&output, (0, 0));
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    std::env::set_var("WAYLAND_DISPLAY", &data.state.socket_name);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, data| match event {
            WinitEvent::Resized { size, .. } => {
                output.change_current_state(
                    Some(Mode {
                        size,
                        refresh: 60_000,
                    }),
                    None,
                    None,
                    None,
                );
                data.state.needs_redraw = true;
            }
            WinitEvent::Input(input_event) => {
                data.state.process_input_event(input_event);
            }
            WinitEvent::Redraw => {
                let state = &mut data.state;
                let size = backend.window_size();
                let damage = Rectangle::from_size(size);

                state.frame_arena.scope(|_| {
                    if let Ok((renderer, mut framebuffer)) = backend.bind() {
                        let _ = smithay::desktop::space::render_output::<
                            _,
                            WaylandSurfaceRenderElement<GlesRenderer>,
                            _,
                            _,
                        >(
                            &output,
                            renderer,
                            &mut framebuffer,
                            1.0,
                            0,
                            [&state.space],
                            &[],
                            &mut damage_tracker,
                            [0.08, 0.09, 0.12, 1.0],
                        );
                    }
                });

                let _ = backend.submit(Some(&[damage]));

                let elapsed = state.start_time.elapsed();
                state.space.elements().for_each(|window| {
                    window.send_frame(
                        &output,
                        elapsed,
                        Some(Duration::ZERO),
                        |_, _| Some(output.clone()),
                    );
                });

                state.space.refresh();
                state.popups.cleanup();
                state.needs_redraw = false;
                let _ = data.display.flush_clients();

                backend.window().request_redraw();
            }
            WinitEvent::CloseRequested => {
                data.state.loop_signal.stop();
            }
            WinitEvent::Focus(_) => {}
        })
        .map_err(|err| format!("failed to register winit event source: {err}"))?;

    Ok(())
}
