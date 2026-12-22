//! PipeWire `Video/Source` stream publisher for `rx-portal`.
//!
//! Runs a dedicated PipeWire `MainLoopBox` thread + Wayland capture thread,
//! publishing `BGRx` frames in 100% safe Rust in ArenaDE.

use std::cell::RefCell;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::time::Duration;

use pipewire as pw;
use pw::spa;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::VideoFormat;
use spa::param::ParamType;
use spa::pod::serialize::PodSerializer;
use spa::pod::{object, property, Pod, Value};
use spa::utils::{Fraction, Rectangle, SpaTypes};

use crate::capture::{run_capture_loop, CaptureTarget, RawFrame};

enum PwCommand {
    Frame(RawFrame),
    CaptureEnded,
    Stop,
}

pub struct PwStreamHandle {
    tx: pw::channel::Sender<PwCommand>,
    stop_flag: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl PwStreamHandle {
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let _ = self.tx.send(PwCommand::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for PwStreamHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct StreamShared {
    latest_frame: Option<RawFrame>,
    streaming: bool,
    dims: (u32, u32),
}

fn build_video_format_pod(width: u32, height: u32) -> Vec<u8> {
    let w = width.max(1);
    let h = height.max(1);
    let obj = object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        property!(FormatProperties::VideoFormat, Id, VideoFormat::BGRx),
        property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: w,
                height: h
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: 16384,
                height: 16384
            }
        ),
        property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 60, denom: 1 }
        )
    );
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .map(|(cursor, _)| cursor.into_inner())
        .unwrap_or_default()
}

fn build_buffers_pod(width: u32, height: u32) -> Vec<u8> {
    let w = crate::verified::clamp_dim_i32(width.min(16384));
    let h = crate::verified::clamp_dim_i32(height.min(16384));
    let stride = w.saturating_mul(4);
    let size = stride.saturating_mul(h);
    let obj = spa::pod::Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_buffers,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                    spa::utils::ChoiceFlags::empty(),
                    spa::utils::ChoiceEnum::Range {
                        default: 4,
                        min: 2,
                        max: 8,
                    },
                ))),
            },
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_blocks,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Int(1),
            },
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_size,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Int(size),
            },
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_stride,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Int(stride),
            },
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_align,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Int(16),
            },
            spa::pod::Property {
                key: spa::sys::SPA_PARAM_BUFFERS_dataType,
                flags: spa::pod::PropertyFlags::empty(),
                value: Value::Int(1i32 << spa::sys::SPA_DATA_MemFd),
            },
        ],
    };
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .map(|(cursor, _)| cursor.into_inner())
        .unwrap_or_default()
}

fn write_frame_to_stream(stream: &pw::stream::Stream, frame: &RawFrame) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    let datas = buffer.datas_mut();
    let Some(data) = datas.first_mut() else {
        return;
    };
    let Some(slice) = data.data() else {
        return;
    };
    let (src_stride, copy_len) = crate::verified::checked_pipewire_copy_len(
        frame.width,
        frame.height,
        slice.len(),
        frame.data.len(),
    );
    if copy_len > 0 {
        slice[..copy_len].copy_from_slice(&frame.data[..copy_len]);
    }
    let chunk = data.chunk_mut();
    *chunk.offset_mut() = 0;
    *chunk.stride_mut() = src_stride as i32;
    *chunk.size_mut() = copy_len as u32;
}

pub fn start_pipewire_stream(
    target: CaptureTarget,
    include_cursor: bool,
    initial_w: u32,
    initial_h: u32,
    on_closed: Box<dyn FnOnce() + Send>,
) -> Result<(u32, PwStreamHandle), String> {
    let (pw_tx, pw_rx) = pw::channel::channel::<PwCommand>();
    let (node_tx, node_rx) = mpsc::channel::<Result<u32, String>>();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_for_pw = Arc::clone(&stop_flag);
    let tx_for_handle = pw_tx.clone();

    let join = std::thread::Builder::new()
        .name("rx-portal-pw".to_string())
        .spawn(move || {
            let mainloop = match pw::main_loop::MainLoopRc::new(None) {
                Ok(m) => m,
                Err(e) => {
                    let _ = node_tx.send(Err(format!("PipeWire MainLoop failed: {e}")));
                    return;
                }
            };
            let context = match pw::context::ContextBox::new(mainloop.loop_(), None) {
                Ok(c) => c,
                Err(e) => {
                    let _ = node_tx.send(Err(format!("PipeWire Context failed: {e}")));
                    return;
                }
            };
            let core = match context.connect(None) {
                Ok(c) => c,
                Err(e) => {
                    let _ = node_tx.send(Err(format!("PipeWire connect failed: {e}")));
                    return;
                }
            };

            let stream = match pw::stream::StreamBox::new(
                &core,
                "arenade-screencast",
                pw::properties::properties! {
                    *pw::keys::MEDIA_TYPE => "Video",
                    *pw::keys::MEDIA_CATEGORY => "Source",
                    *pw::keys::MEDIA_ROLE => "Screen",
                    *pw::keys::MEDIA_CLASS => "Video/Source",
                },
            ) {
                Ok(s) => s,
                Err(e) => {
                    let _ = node_tx.send(Err(format!("PipeWire Stream failed: {e}")));
                    return;
                }
            };

            let shared = Rc::new(RefCell::new(StreamShared {
                latest_frame: None,
                streaming: false,
                dims: (initial_w.max(1), initial_h.max(1)),
            }));
            let shared_state = Rc::clone(&shared);
            let shared_param = Rc::clone(&shared);
            let shared_proc = Rc::clone(&shared);
            let node_tx_cell = RefCell::new(Some(node_tx));

            let _listener = match stream
                .add_local_listener::<()>()
                .state_changed(move |stream, _user_data, _old, new| {
                    let node_id = stream.node_id();
                    if node_id != pw::constants::ID_ANY {
                        if let Some(tx) = node_tx_cell.borrow_mut().take() {
                            let _ = tx.send(Ok(node_id));
                        }
                    }
                    let mut st = shared_state.borrow_mut();
                    st.streaming = matches!(new, pw::stream::StreamState::Streaming);
                    if let pw::stream::StreamState::Error(msg) = new {
                        if let Some(tx) = node_tx_cell.borrow_mut().take() {
                            let _ = tx.send(Err(format!("PipeWire stream error: {msg}")));
                        }
                    }
                })
                .param_changed(move |stream, _user_data, id, param| {
                    if id != ParamType::Format.as_raw() || param.is_none() {
                        return;
                    }
                    let (w, h) = shared_param.borrow().dims;
                    let buf_pod = build_buffers_pod(w, h);
                    if let Some(pod) = Pod::from_bytes(&buf_pod) {
                        let mut params = [pod];
                        let _ = stream.update_params(&mut params);
                    }
                })
                .process(move |stream, _user_data| {
                    let st = shared_proc.borrow();
                    if let Some(ref frame) = st.latest_frame {
                        write_frame_to_stream(stream, frame);
                    }
                })
                .register()
            {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("rx-portal: PipeWire listener failed: {e}");
                    return;
                }
            };

            let fmt_bytes = build_video_format_pod(initial_w, initial_h);
            let Some(fmt_pod) = Pod::from_bytes(&fmt_bytes) else {
                return;
            };
            let mut params = [fmt_pod];
            if let Err(e) = stream.connect(
                spa::utils::Direction::Output,
                None,
                pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::ALLOC_BUFFERS,
                &mut params,
            ) {
                eprintln!("rx-portal: PipeWire stream.connect failed: {e}");
                return;
            }

            let cap_stop = Arc::clone(&stop_for_pw);
            let cap_tx = pw_tx.clone();
            let capture_join = std::thread::Builder::new()
                .name("rx-portal-cap".to_string())
                .spawn(move || {
                    let _ = run_capture_loop(target, include_cursor, cap_stop, |frame| {
                        cap_tx.send(PwCommand::Frame(frame)).is_ok()
                    });
                    let _ = cap_tx.send(PwCommand::CaptureEnded);
                })
                .ok();

            let stream_rc = Rc::new(stream);
            let stream_cmd = Rc::clone(&stream_rc);
            let shared_cmd = Rc::clone(&shared);
            let mainloop_quit = mainloop.clone();
            let on_closed_cell = RefCell::new(Some(on_closed));

            let _rx_watch = pw_rx.attach(mainloop.loop_(), move |cmd| match cmd {
                PwCommand::Frame(frame) => {
                    let new_dims = (frame.width.max(1), frame.height.max(1));
                    let (dims_changed, is_streaming) = {
                        let mut st = shared_cmd.borrow_mut();
                        let changed = st.dims != new_dims;
                        st.dims = new_dims;
                        st.latest_frame = Some(frame);
                        (changed, st.streaming)
                    };
                    if dims_changed {
                        let fmt_b = build_video_format_pod(new_dims.0, new_dims.1);
                        let buf_b = build_buffers_pod(new_dims.0, new_dims.1);
                        if let (Some(f_pod), Some(b_pod)) =
                            (Pod::from_bytes(&fmt_b), Pod::from_bytes(&buf_b))
                        {
                            let mut params = [f_pod, b_pod];
                            let _ = stream_cmd.update_params(&mut params);
                        }
                    }
                    if is_streaming {
                        let st = shared_cmd.borrow();
                        if let Some(ref f) = st.latest_frame {
                            write_frame_to_stream(&stream_cmd, f);
                        }
                    }
                }
                PwCommand::CaptureEnded => {
                    let _ = stream_cmd.disconnect();
                    if let Some(cb) = on_closed_cell.borrow_mut().take() {
                        cb();
                    }
                    mainloop_quit.quit();
                }
                PwCommand::Stop => {
                    let _ = stream_cmd.disconnect();
                    mainloop_quit.quit();
                }
            });

            mainloop.run();
            stop_for_pw.store(true, Ordering::Relaxed);
            if let Some(cj) = capture_join {
                let _ = cj.join();
            }
        })
        .map_err(|e| format!("Failed to spawn PipeWire thread: {e}"))?;

    match node_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(node_id)) => Ok((
            node_id,
            PwStreamHandle {
                tx: tx_for_handle,
                stop_flag,
                join: Some(join),
            },
        )),
        Ok(Err(err)) => {
            stop_flag.store(true, Ordering::Relaxed);
            let _ = tx_for_handle.send(PwCommand::Stop);
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            stop_flag.store(true, Ordering::Relaxed);
            let _ = tx_for_handle.send(PwCommand::Stop);
            let _ = join.join();
            Err("Timed out waiting for PipeWire stream node ID".to_string())
        }
    }
}
