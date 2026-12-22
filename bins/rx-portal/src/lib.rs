#![forbid(unsafe_code)]
#![recursion_limit = "512"]

//! `rx-portal`: Native `xdg-desktop-portal` ScreenCast backend for ArenaDE on Wayland.
//!
//! Provides both individual window sharing (`ext-foreign-toplevel-list-v1` +
//! `ext-image-copy-capture-v1`) and monitor sharing (`ext-output-image-capture-source-manager-v1`
//! with `zwlr-screencopy-unstable-v1` fallback) over PipeWire + `core-ui`.

pub mod capture;
pub mod picker;
pub mod portal;
pub mod pw_stream;
pub mod verified;

use std::sync::mpsc;

use zbus::blocking::connection::Builder as ConnBuilder;

use crate::picker::run_picker_dialog;
use crate::portal::{PickerJob, ScreenCastPortal};

const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.arenade";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

pub fn run_main() {
    pipewire::init();
    let (tx, rx) = mpsc::channel::<PickerJob>();

    let portal = ScreenCastPortal::new(tx);
    let _conn = match ConnBuilder::session()
        .and_then(|b| b.name(BUS_NAME))
        .and_then(|b| b.serve_at(PORTAL_PATH, portal))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rx-portal: failed to register D-Bus portal {BUS_NAME}: {err}");
            std::process::exit(1);
        }
    };

    while let Ok(job) = rx.recv() {
        let selected = run_picker_dialog(job.request);
        job.reply.send(selected);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::sync::{atomic::AtomicBool, Arc};

    use core_arena::CycleArena;
    use core_ui::wayland::wayland_client::protocol::wl_shm;
    use core_ui::{InputState, SurfaceCanvas, TextEngine, Theme, XdgAppHandler};
    use zbus::zvariant::{OwnedValue, Value};

    use crate::capture::{shm_to_bgrx, CaptureTarget, OutputEntry, WindowEntry};
    use crate::picker::{PickerApp, PickerRequest};
    use crate::portal::{
        build_streams_result, parse_source_options, CURSOR_EMBEDDED, CURSOR_HIDDEN, SOURCE_MONITOR,
        SOURCE_WINDOW,
    };

    #[test]
    fn parse_source_options_handles_defaults_and_masks() {
        let empty = HashMap::new();
        let def = parse_source_options(&empty);
        assert_eq!(def.types, SOURCE_MONITOR | SOURCE_WINDOW);
        assert_eq!(def.cursor_mode, CURSOR_EMBEDDED);
        assert!(!def.multiple);

        let mut custom: HashMap<String, OwnedValue> = HashMap::new();
        custom.insert("types".to_string(), Value::from(SOURCE_WINDOW | 4u32).into());
        custom.insert("cursor_mode".to_string(), Value::from(CURSOR_HIDDEN).into());
        custom.insert("multiple".to_string(), Value::from(true).into());
        let parsed = parse_source_options(&custom);
        assert_eq!(parsed.types, SOURCE_WINDOW);
        assert_eq!(parsed.cursor_mode, CURSOR_HIDDEN);
        assert!(parsed.multiple);
    }

    #[test]
    fn build_streams_result_encodes_node_id_and_metadata() {
        let res = build_streams_result(42, SOURCE_WINDOW, 1280, 720);
        let streams = res.get("streams").expect("streams key");
        let parsed: Vec<(u32, HashMap<String, OwnedValue>)> =
            streams.try_clone().unwrap().try_into().unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, 42);
        let st = u32::try_from(parsed[0].1.get("source_type").unwrap()).unwrap();
        assert_eq!(st, SOURCE_WINDOW);
        let size: (i32, i32) = parsed[0].1.get("size").unwrap().try_clone().unwrap().try_into().unwrap();
        assert_eq!(size, (1280, 720));
    }

    #[test]
    fn shm_to_bgrx_converts_xbgr_and_y_invert_and_validates_bounds() {
        let src = [
            10u8, 20, 30, 0, // row 0, px 0 (R,G,B,A)
            40, 50, 60, 0, // row 0, px 1
            70, 80, 90, 0, // row 1, px 0
            100, 110, 120, 0, // row 1, px 1
        ];
        let mut out = Vec::new();
        shm_to_bgrx(&src, 2, 2, 8, wl_shm::Format::Xbgr8888, true, &mut out).unwrap();
        // Row 1 becomes row 0, and R/B are swapped to BGRx with alpha=255.
        assert_eq!(
            out,
            [
                90, 80, 70, 255, 120, 110, 100, 255, 30, 20, 10, 255, 60, 50, 40, 255
            ]
        );
        assert!(shm_to_bgrx(&src, 2, 2, 4, wl_shm::Format::Xrgb8888, false, &mut out).is_err());
        assert!(shm_to_bgrx(&src, 0, 2, 8, wl_shm::Format::Xrgb8888, false, &mut out).is_err());
    }

    #[test]
    fn picker_app_selects_window_and_cancels_on_escape() {
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(520, 400).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let make_req = || PickerRequest {
            app_id: "brave-browser-nightly".to_string(),
            allow_monitors: true,
            allow_windows: true,
            windows: vec![
                WindowEntry {
                    identifier: "id-1".to_string(),
                    app_id: "brave-browser".to_string(),
                    title: "Brave".to_string(),
                },
                WindowEntry {
                    identifier: "id-2".to_string(),
                    app_id: "rx-terminal".to_string(),
                    title: "Terminal".to_string(),
                },
            ],
            monitors: vec![OutputEntry {
                name: "Virtual-1".to_string(),
                description: "Virtual Display".to_string(),
                width: 1920,
                height: 1080,
            }],
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };

        let result = Rc::new(RefCell::new(None));
        let mut app = PickerApp::new(make_req(), Rc::clone(&result));
        let mut down_enter = InputState::new();
        down_enter.key_down = true;
        down_enter.key_enter = true;
        let cont = arena.scope(|bump| app.frame(&mut canvas, &mut text, &down_enter, &theme, bump));
        assert!(!cont);
        assert_eq!(
            result.borrow().as_ref(),
            Some(&CaptureTarget::Window {
                identifier: "id-2".to_string(),
                app_id: "rx-terminal".to_string(),
                title: "Terminal".to_string(),
            })
        );

        let result2 = Rc::new(RefCell::new(None));
        let mut app2 = PickerApp::new(make_req(), Rc::clone(&result2));
        let mut esc = InputState::new();
        esc.key_escape = true;
        let cont2 = arena.scope(|bump| app2.frame(&mut canvas, &mut text, &esc, &theme, bump));
        assert!(!cont2);
        assert!(result2.borrow().is_none());
    }
}
