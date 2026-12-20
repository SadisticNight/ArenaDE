//! Floating Wayland `Layer::Overlay` screen-recording control bar (Windows 11 Snipping Tool style).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena};
use core_ui::wayland::{Anchor, KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig};
use core_ui::{
    run_layer_app, ColorRgba, InputState, SurfaceCanvas, TextAlign, TextEngine, Theme, UiRect,
};

use crate::icons::{draw_icon, ShotIcon};
use crate::settings::ShotSettings;
use crate::SelectionRect;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RecState {
    Idle,
    Countdown(u8),
    Recording,
    Paused,
}

fn timestamp_filename() -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("Grabación-{stamp}.mp4")
}

fn gst_property(name: &str, value: &str) -> String {
    format!(
        "{name}=\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

fn check_gst_element(name: &str) -> Result<(), String> {
    let status = Command::new("gst-inspect-1.0")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if status.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(format!("Falta el componente de grabación {name}. Instalá GStreamer con los complementos PipeWire, x264 y libav."))
    }
}

enum Backend {
    PipeWire(crate::portal::ScreenCast),
    X11 {
        display: String,
        rect: Option<SelectionRect>,
    },
}

impl Backend {
    fn prepare(rect: Option<SelectionRect>, window: bool) -> Result<Option<Self>, String> {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            for element in ["pipewiresrc", "x264enc", "h264parse", "mp4mux"] {
                check_gst_element(element)?;
            }
            Ok(crate::portal::ScreenCast::start(rect, window)?.map(Self::PipeWire))
        } else {
            let display = std::env::var("DISPLAY")
                .map_err(|_| "No hay una pantalla disponible para grabar")?;
            Ok(Some(Self::X11 { display, rect }))
        }
    }

    fn spawn(&self, path: &Path, mic: bool, system: bool, log: &Path) -> Result<Child, String> {
        let error_log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| e.to_string())?;
        let system_device = if system {
            let output = Command::new("pactl")
                .arg("get-default-sink")
                .output()
                .map_err(|e| format!("No se pudo consultar el audio del sistema: {e}"))?;
            if !output.status.success() {
                return Err("No se pudo consultar la salida de audio del sistema".into());
            }
            Some(format!(
                "{}.monitor",
                String::from_utf8_lossy(&output.stdout).trim()
            ))
        } else {
            None
        };
        match self {
            Self::PipeWire(stream) => {
                if mic || system {
                    for element in ["pulsesrc", "audiomixer", "avenc_aac", "aacparse"] {
                        check_gst_element(element)?;
                    }
                }
                let mut cmd = Command::new("gst-launch-1.0");
                cmd.args([
                    "-e",
                    "-q",
                    "mp4mux",
                    "name=mux",
                    "faststart=true",
                    "!",
                    "filesink",
                ])
                .arg(gst_property("location", &path.to_string_lossy()));
                if mic || system {
                    cmd.args([
                        "audiomixer",
                        "name=audio",
                        "!",
                        "audioconvert",
                        "!",
                        "audioresample",
                        "!",
                        "avenc_aac",
                        "!",
                        "aacparse",
                        "!",
                        "queue",
                        "!",
                        "mux.",
                    ]);
                    if mic {
                        cmd.args(["pulsesrc", "!", "audioconvert", "!", "queue", "!", "audio."]);
                    }
                    if let Some(device) = system_device {
                        cmd.arg("pulsesrc")
                            .arg(gst_property("device", &device))
                            .args(["!", "audioconvert", "!", "queue", "!", "audio."]);
                    }
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(error_log));
                stream.spawn(&mut cmd)
            }
            Self::X11 { display, rect } => {
                let mut cmd = Command::new("ffmpeg");
                cmd.args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-n",
                    "-f",
                    "x11grab",
                    "-framerate",
                    "30",
                ]);
                if let Some(r) = rect {
                    cmd.args([
                        "-video_size",
                        &format!("{}x{}", r.w & !1, r.h & !1),
                        "-i",
                        &format!("{display}+{},{}", r.x, r.y),
                    ]);
                } else {
                    cmd.args(["-i", display]);
                }
                if mic {
                    cmd.args(["-f", "pulse", "-i", "default"]);
                }
                if let Some(device) = system_device {
                    cmd.args(["-f", "pulse", "-i", &device]);
                }
                if mic && system {
                    cmd.args([
                        "-filter_complex",
                        "[1:a][2:a]amix=inputs=2:duration=longest[a]",
                        "-map",
                        "0:v",
                        "-map",
                        "[a]",
                    ]);
                }
                cmd.args([
                    "-vf",
                    "pad=ceil(iw/2)*2:ceil(ih/2)*2",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(error_log));
                cmd.spawn()
                    .map_err(|e| format!("No se pudo iniciar ffmpeg: {e}"))
            }
        }
    }
}

fn finish_child(child: &mut Child) -> Result<(), String> {
    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
        return if status.success() || status.code() == Some(255) {
            Ok(())
        } else {
            Err(format!("El codificador terminó con {status}"))
        };
    }
    // Finalize the container rather than killing an encoder mid-write.
    rustix::process::kill_process(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::INT,
    )
    .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() || status.code() == Some(255) => return Ok(()),
            Some(status) => return Err(format!("El codificador terminó con {status}")),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("El codificador no pudo finalizar la grabación".into());
            }
        }
    }
}

struct RecorderApp {
    state: RecState,
    backend: Backend,
    region_rect: Option<SelectionRect>,
    border_child: Option<Child>,
    work_dir: PathBuf,
    segments: Vec<PathBuf>,
    out_path: PathBuf,
    record_mic: bool,
    record_system_audio: bool,
    child: Option<Child>,
    segment_started: Option<Instant>,
    elapsed_accum: Duration,
    next_tick: Instant,
    error_msg: Option<String>,
    result: Rc<RefCell<Result<Option<PathBuf>, String>>>,
    mic_changed: Rc<RefCell<(bool, bool)>>,
}

impl RecorderApp {
    fn elapsed_secs(&self) -> u64 {
        let cur = match (self.state, self.segment_started) {
            (RecState::Recording, Some(s)) => s.elapsed(),
            _ => Duration::ZERO,
        };
        (self.elapsed_accum + cur).as_secs()
    }

    fn start_segment(&mut self) -> Result<(), String> {
        let path = self
            .work_dir
            .join(format!("segment-{:04}.mp4", self.segments.len()));
        let child = self.backend.spawn(
            &path,
            self.record_mic,
            self.record_system_audio,
            &self.work_dir.join("encoder.log"),
        )?;
        self.segments.push(path);
        self.child = Some(child);
        self.segment_started = Some(Instant::now());
        self.state = RecState::Recording;
        self.next_tick = Instant::now() + Duration::from_secs(1);
        Ok(())
    }

    fn finish_segment(&mut self) -> Result<(), String> {
        if let Some(started) = self.segment_started.take() {
            self.elapsed_accum += started.elapsed();
        }
        if let Some(mut child) = self.child.take() {
            finish_child(&mut child)?;
        }
        self.state = RecState::Paused;
        Ok(())
    }

    fn stop_border(&mut self) {
        if let Some(mut bc) = self.border_child.take() {
            let _ = bc.kill();
            let _ = bc.wait();
        }
    }

    fn spawn_border(&mut self) {
        self.stop_border();
        if let Some(r) = self.region_rect {
            let arg = format!("{},{},{},{}", r.x, r.y, r.w, r.h);
            if let Ok(child) = core_ui::applet_command("rx-shot")
                .args(["--record-border", &arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                self.border_child = Some(child);
            }
        }
    }

    fn stop_recording(&mut self, keep: bool) {
        self.stop_border();
        let result = (|| -> Result<Option<PathBuf>, String> {
            self.finish_segment()?;
            if !keep || self.segments.is_empty() {
                return Ok(None);
            }
            if self.segments.len() == 1 {
                std::fs::rename(&self.segments[0], &self.out_path).map_err(|e| e.to_string())?;
            } else {
                let list = self.work_dir.join("segments.txt");
                let content = (0..self.segments.len())
                    .map(|i| format!("file 'segment-{i:04}.mp4'\n"))
                    .collect::<String>();
                std::fs::write(&list, content).map_err(|e| e.to_string())?;
                let output = Command::new("ffmpeg")
                    .args([
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-n",
                        "-f",
                        "concat",
                        "-safe",
                        "1",
                        "-i",
                    ])
                    .arg(list)
                    .args(["-c", "copy", "-movflags", "+faststart"])
                    .arg(&self.out_path)
                    .output()
                    .map_err(|e| e.to_string())?;
                if !output.status.success() {
                    return Err(format!(
                        "No se pudieron unir los segmentos: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
            }
            if !self.out_path.metadata().is_ok_and(|m| m.len() > 0) {
                return Err("La grabación está vacía".into());
            }
            Ok(Some(self.out_path.clone()))
        })();
        self.state = RecState::Idle;
        if !keep {
            let _ = std::fs::remove_dir_all(&self.work_dir);
        }
        *self.result.borrow_mut() = result;
    }
}

impl Drop for RecorderApp {
    fn drop(&mut self) {
        self.stop_border();
        if let Some(mut child) = self.child.take() {
            let _ = finish_child(&mut child);
        }
    }
}

impl LayerAppHandler for RecorderApp {
    fn on_tick(&mut self) -> bool {
        false
    }
    fn next_timer_timeout(&self) -> Option<Duration> {
        matches!(self.state, RecState::Recording | RecState::Countdown(_))
            .then(|| self.next_tick.saturating_duration_since(Instant::now()))
    }
    fn on_timer_ready(&mut self) -> bool {
        self.next_tick = Instant::now() + Duration::from_secs(1);
        if let RecState::Countdown(n) = self.state {
            if n <= 1 {
                self.spawn_border();
                match self.start_segment() {
                    Ok(()) => self.error_msg = None,
                    Err(e) => {
                        self.stop_border();
                        self.state = RecState::Idle;
                        self.error_msg = Some(e.clone());
                        *self.result.borrow_mut() = Err(e);
                    }
                }
            } else {
                self.state = RecState::Countdown(n - 1);
            }
        }
        true
    }
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if matches!(self.state, RecState::Countdown(_)) {
                self.state = RecState::Idle;
                return true;
            }
            if self.state != RecState::Idle {
                self.stop_recording(true);
            }
            return false;
        }

        // Check if child exited unexpectedly
        if let Some(child) = self.child.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                self.child = None;
                let log =
                    std::fs::read_to_string(self.work_dir.join("encoder.log")).unwrap_or_default();
                *self.result.borrow_mut() = Err(format!(
                    "No se pudo grabar ({status}): {}",
                    log.chars().take(300).collect::<String>()
                ));
                return false;
            }
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));

        let bar = UiRect::new(2.0, 2.0, w - 4.0, h - 4.0);
        let bg = ColorRgba::rgba(theme.bg_panel.r, theme.bg_panel.g, theme.bg_panel.b, 245);
        canvas.fill_rounded_rect(bar, 10.0, bg);
        canvas.stroke_rounded_rect(bar, 10.0, 1.0, theme.border);

        let px = input.pointer_pos.0;
        let py = input.pointer_pos.1;
        let cy = bar.y + bar.h * 0.5;
        let mut x = bar.x + 12.0;

        // Status dot + MM:SS timer
        let dot_color = match self.state {
            RecState::Idle => theme.text_secondary,
            RecState::Countdown(_) => ColorRgba::rgb(0xF5, 0x9E, 0x0B),
            RecState::Recording => ColorRgba::rgb(0xEF, 0x44, 0x44),
            RecState::Paused => ColorRgba::rgb(0xF5, 0x9E, 0x0B),
        };
        canvas.fill_circle(x + 4.0, cy, 4.5, dot_color);
        x += 14.0;

        let secs = self.elapsed_secs();
        let timer_str = match self.state {
            RecState::Countdown(n) => CycleArena::alloc_fmt(bump, format_args!("En {n}...")),
            _ => CycleArena::alloc_fmt(bump, format_args!("{:02}:{:02}", secs / 60, secs % 60)),
        };
        canvas.draw_text(
            text,
            timer_str,
            UiRect::new(x, cy - 9.0, 46.0, 18.0),
            theme.text_primary,
            13.0,
        );
        x += 48.0;

        // Primary action: Iniciar / Cancelar / Detener
        let btn_h = 28.0;
        let btn_y = cy - btn_h * 0.5;
        let is_idle_or_cd = matches!(self.state, RecState::Idle | RecState::Countdown(_));
        let primary_w = if is_idle_or_cd { 84.0 } else { 32.0 };
        let primary_r = UiRect::new(x, btn_y, primary_w, btn_h);
        let primary_bg = match self.state {
            RecState::Idle => theme.accent,
            RecState::Countdown(_) => theme.bg_hover,
            _ if primary_r.contains(px, py) => ColorRgba::rgb(0xDC, 0x26, 0x26),
            _ => ColorRgba::rgb(0xB9, 0x1C, 0x1C),
        };
        canvas.fill_rounded_rect(primary_r, 6.0, primary_bg);
        if let Some(lbl) = match self.state {
            RecState::Idle => Some("Iniciar"),
            RecState::Countdown(_) => Some("Cancelar"),
            _ => None,
        } {
            canvas.draw_text_aligned(
                text,
                lbl,
                primary_r,
                if self.state == RecState::Idle {
                    ColorRgba::rgb(0xFF, 0xFF, 0xFF)
                } else {
                    theme.text_primary
                },
                12.5,
                18.0,
                TextAlign::Center,
            );
        } else {
            draw_icon(
                canvas,
                ShotIcon::Stop,
                UiRect::new(primary_r.x + 4.0, primary_r.y + 2.0, 24.0, 24.0),
                ColorRgba::rgb(0xFF, 0xFF, 0xFF),
                theme.accent,
            );
        }
        x += primary_w + 6.0;

        // Pause/Resume when recording or paused
        let pause_r = UiRect::new(x, btn_y, 32.0, btn_h);
        if matches!(self.state, RecState::Recording | RecState::Paused) {
            if pause_r.contains(px, py) {
                canvas.fill_rounded_rect(pause_r, 6.0, theme.bg_hover);
            }
            let ic = if self.state == RecState::Paused {
                ShotIcon::Play
            } else {
                ShotIcon::Pause
            };
            draw_icon(
                canvas,
                ic,
                UiRect::new(pause_r.x + 4.0, pause_r.y + 2.0, 24.0, 24.0),
                theme.text_primary,
                theme.accent,
            );
            x += 38.0;
        }

        // Mic & System audio toggles (editable while idle)
        let mic_r = UiRect::new(x, btn_y, 30.0, btn_h);
        if self.record_mic {
            canvas.fill_rounded_rect(mic_r, 6.0, theme.bg_active);
        } else if mic_r.contains(px, py) && self.state == RecState::Idle {
            canvas.fill_rounded_rect(mic_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::Mic,
            UiRect::new(mic_r.x + 3.0, mic_r.y + 2.0, 24.0, 24.0),
            if self.record_mic {
                theme.accent
            } else {
                theme.text_secondary
            },
            theme.accent,
        );
        x += 34.0;

        let sys_r = UiRect::new(x, btn_y, 30.0, btn_h);
        if self.record_system_audio {
            canvas.fill_rounded_rect(sys_r, 6.0, theme.bg_active);
        } else if sys_r.contains(px, py) && self.state == RecState::Idle {
            canvas.fill_rounded_rect(sys_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::SystemAudio,
            UiRect::new(sys_r.x + 3.0, sys_r.y + 2.0, 24.0, 24.0),
            if self.record_system_audio {
                theme.accent
            } else {
                theme.text_secondary
            },
            theme.accent,
        );

        // Close button at right edge
        let close_r = UiRect::new(bar.x + bar.w - 38.0, btn_y, 30.0, btn_h);
        if close_r.contains(px, py) {
            canvas.fill_rounded_rect(close_r, 6.0, theme.bg_hover);
        }
        draw_icon(
            canvas,
            ShotIcon::Close,
            UiRect::new(close_r.x + 3.0, close_r.y + 2.0, 24.0, 24.0),
            theme.text_primary,
            theme.accent,
        );

        if let Some(err) = self.error_msg.as_deref() {
            canvas.draw_text(
                text,
                err,
                UiRect::new(bar.x + 12.0, bar.y + bar.h - 14.0, bar.w - 24.0, 12.0),
                ColorRgba::rgb(0xF8, 0x71, 0x71),
                10.5,
            );
        }

        if input.pointer_just_released {
            if close_r.contains(px, py) {
                if matches!(self.state, RecState::Recording | RecState::Paused) {
                    self.stop_recording(false);
                } else {
                    self.state = RecState::Idle;
                }
                return false;
            }
            if primary_r.contains(px, py) {
                if self.state == RecState::Idle {
                    self.state = RecState::Countdown(3);
                    self.next_tick = Instant::now() + Duration::from_secs(1);
                    self.error_msg = None;
                } else if matches!(self.state, RecState::Countdown(_)) {
                    self.state = RecState::Idle;
                } else {
                    self.stop_recording(true);
                    return false;
                }
            } else if matches!(self.state, RecState::Recording | RecState::Paused)
                && pause_r.contains(px, py)
            {
                let outcome = if self.state == RecState::Recording {
                    self.finish_segment()
                } else {
                    self.start_segment()
                };
                if let Err(e) = outcome {
                    self.error_msg = Some(e);
                }
            } else if self.state == RecState::Idle && mic_r.contains(px, py) {
                self.record_mic = !self.record_mic;
                *self.mic_changed.borrow_mut() = (self.record_mic, self.record_system_audio);
            } else if self.state == RecState::Idle && sys_r.contains(px, py) {
                self.record_system_audio = !self.record_system_audio;
                *self.mic_changed.borrow_mut() = (self.record_mic, self.record_system_audio);
            }
        }

        true
    }
}

pub fn run_recording_bar(
    settings: &mut ShotSettings,
    rect: Option<SelectionRect>,
    window: bool,
) -> Result<Option<PathBuf>, String> {
    crate::icons::prepare_icons();
    let Some(backend) = Backend::prepare(rect, window)? else {
        return Ok(None);
    };
    let filename = timestamp_filename();
    let work_dir =
        std::env::temp_dir().join(format!("rx-shot-record-{}-{filename}", std::process::id()));
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&work_dir)
        .map_err(|e| e.to_string())?;
    let out_path = work_dir.join(&filename);
    let result = Rc::new(RefCell::new(Ok(None)));
    let mic_changed = Rc::new(RefCell::new((
        settings.record_mic,
        settings.record_system_audio,
    )));
    let app = RecorderApp {
        state: RecState::Idle,
        backend,
        region_rect: rect,
        border_child: None,
        work_dir: work_dir.clone(),
        segments: Vec::new(),
        out_path,
        record_mic: settings.record_mic,
        record_system_audio: settings.record_system_audio,
        child: None,
        segment_started: None,
        elapsed_accum: Duration::ZERO,
        next_tick: Instant::now() + Duration::from_secs(1),
        error_msg: None,
        result: result.clone(),
        mic_changed: mic_changed.clone(),
    };
    let cfg = LayerSurfaceConfig {
        namespace: "rx-shot-recorder",
        layer: Layer::Overlay,
        anchor: Anchor::TOP,
        width: 390,
        height: 46,
        exclusive_zone: -1,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        margin: (12, 0, 0, 0),
        tick_interval: Duration::from_secs(60),
    };
    run_layer_app(cfg, app).map_err(|e| format!("Error de barra de grabación: {e}"))?;
    let (mic, sys) = *mic_changed.borrow();
    if mic != settings.record_mic || sys != settings.record_system_audio {
        settings.record_mic = mic;
        settings.record_system_audio = sys;
        settings.save();
    }
    let outcome = result.borrow().clone();
    let Some(recording) =
        outcome.map_err(|e| format!("{e}. Archivos de recuperación: {}", work_dir.display()))?
    else {
        let _ = std::fs::remove_dir_all(work_dir);
        return Ok(None);
    };
    let target = if settings.auto_save_recordings {
        std::fs::create_dir_all(&settings.recordings_dir).map_err(|e| e.to_string())?;
        Some(settings.recordings_dir.join(filename))
    } else {
        crate::portal::save_video(&recording)
            .map_err(|e| format!("{e}. Grabación conservada en {}", recording.display()))?
    };
    let Some(target) = target else {
        // Cancelling Save As leaves the completed clip available, just like an unsaved screenshot.
        return Ok(Some(recording));
    };
    std::fs::copy(&recording, &target).map_err(|e| {
        format!(
            "No se pudo guardar: {e}. Grabación conservada en {}",
            recording.display()
        )
    })?;
    let _ = std::fs::remove_dir_all(work_dir);
    Ok(Some(target))
}

struct RecordBorderApp;

impl LayerAppHandler for RecordBorderApp {
    fn on_tick(&mut self) -> bool {
        false
    }

    fn input_region_rect(&self) -> Option<UiRect> {
        Some(UiRect::new(0.0, 0.0, 0.0, 0.0))
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        _text: &mut TextEngine,
        _input: &InputState,
        _theme: &Theme,
        _bump: &Bump,
    ) -> bool {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(ColorRgba::rgba(0, 0, 0, 0));
        canvas.stroke_rect(
            UiRect::new(1.5, 1.5, (w - 3.0).max(1.0), (h - 3.0).max(1.0)),
            2.5,
            ColorRgba::rgb(0xEF, 0x44, 0x44),
        );
        true
    }
}

pub fn run_record_border(rect: SelectionRect) -> Result<(), String> {
    let margin_left = (rect.x - 3).max(0);
    let margin_top = (rect.y - 3).max(0);
    run_layer_app(
        LayerSurfaceConfig {
            namespace: "rx-shot-record-border",
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::LEFT,
            width: rect.w.saturating_add(6),
            height: rect.h.saturating_add(6),
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::None,
            margin: (margin_top, 0, 0, margin_left),
            tick_interval: Duration::from_secs(60),
        },
        RecordBorderApp,
    )
    .map_err(|e| format!("Error de borde de grabación: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pipeline_file_paths_keep_spaces_and_quotes_inside_one_property() {
        assert_eq!(
            gst_property("location", "/tmp/captura uno.mp4"),
            "location=\"/tmp/captura uno.mp4\""
        );
        assert_eq!(
            gst_property("location", "/tmp/a\"b.mp4"),
            "location=\"/tmp/a\\\"b.mp4\""
        );
    }
}
