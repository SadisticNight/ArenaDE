//! Post-recording quick export/trim dialog (`MP4` trim, `GIF`, `Discord <10 MB`) powered by `ffmpeg`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use core_arena::{Bump, CycleArena, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, RectWidget, SliderWidget, SurfaceCanvas,
    TextEngine, Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

fn probe_duration_secs(path: &Path) -> f32 {
    let Ok(out) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return 10.0;
    };
    if !out.status.success() {
        return 10.0;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|d| d.is_finite() && *d >= 1.0)
        .unwrap_or(10.0)
}

fn derived_path(src: &Path, suffix: &str, ext: &str) -> PathBuf {
    let dir = src.parent().unwrap_or_else(|| Path::new("."));
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Grabación");
    dir.join(format!("{stem}{suffix}.{ext}"))
}

fn run_ffmpeg(
    args: &[&str],
    input: &Path,
    output: &Path,
    extra_after_in: &[&str],
) -> Result<u64, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-y").args(["-hide_banner", "-loglevel", "error"]);
    cmd.args(args);
    cmd.arg("-i").arg(input);
    cmd.args(extra_after_in);
    cmd.arg(output);
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("No se pudo ejecutar ffmpeg: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffmpeg falló: {}",
            msg.lines().next().unwrap_or("error desconocido")
        ));
    }
    Ok(std::fs::metadata(output).map(|m| m.len()).unwrap_or(0))
}

struct ClipDialog {
    path: PathBuf,
    duration: f32,
    file_bytes: u64,
    trim_start: f32,
    trim_end: f32,
    slider_drag: bool,
    status: InlineStr<96>,
    waker: Option<core_ui::WakeHandle>,
    export_rx: Option<std::sync::mpsc::Receiver<Result<InlineStr<96>, String>>>,
}

impl ClipDialog {
    fn set_status(&mut self, msg: &str) {
        self.status = InlineStr::from_str_truncate(msg);
    }

    fn set_status_fmt(&mut self, args: std::fmt::Arguments<'_>) {
        self.status.clear();
        let _ = std::fmt::write(&mut self.status, args);
    }

    fn start_export<F>(&mut self, job: F)
    where
        F: FnOnce(PathBuf, f32, f32) -> Result<InlineStr<96>, String> + Send + 'static,
    {
        if self.export_rx.is_some() {
            return;
        }
        self.set_status("Exportando...");
        let path = self.path.clone();
        let trim_start = self.trim_start;
        let trim_end = self.trim_end;
        let waker = self.waker.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.export_rx = Some(rx);
        std::thread::spawn(move || {
            let res = job(path, trim_start, trim_end);
            let _ = tx.send(res);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn export_trim_mp4(&mut self) {
        self.start_export(|path, trim_start, trim_end| {
            let out = derived_path(&path, "-recorte", "mp4");
            let ss = format!("{trim_start:.2}");
            let to = format!("{trim_end:.2}");
            let bytes = run_ffmpeg(
                &["-ss", &ss, "-to", &to],
                &path,
                &out,
                &["-c", "copy", "-movflags", "+faststart"],
            )?;
            let kb = (bytes / 1024).max(1);
            let mut msg = InlineStr::new();
            let _ = std::fmt::write(&mut msg, format_args!("Recorte guardado ({kb} KB)"));
            Ok(msg)
        });
    }

    fn export_gif(&mut self) {
        self.start_export(|path, trim_start, trim_end| {
            let out = derived_path(&path, "", "gif");
            let ss = format!("{trim_start:.2}");
            let to = format!("{trim_end:.2}");
            let bytes = run_ffmpeg(
                &["-ss", &ss, "-to", &to],
                &path,
                &out,
                &[
                    "-vf",
                    "fps=15,scale=640:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse",
                ],
            )?;
            let kb = (bytes / 1024).max(1);
            let mut msg = InlineStr::new();
            let _ = std::fmt::write(&mut msg, format_args!("GIF exportado ({kb} KB)"));
            Ok(msg)
        });
    }

    fn export_discord(&mut self) {
        self.start_export(|path, trim_start, trim_end| {
            let out = derived_path(&path, "-discord", "mp4");
            let ss = format!("{trim_start:.2}");
            let to = format!("{trim_end:.2}");
            let clip_dur = (trim_end - trim_start).max(1.0);
            let target_kbps = ((9.2 * 8192.0 / clip_dur) - 96.0).clamp(150.0, 4000.0) as u32;
            let bv = format!("{target_kbps}k");
            let buf = format!("{}k", target_kbps * 2);
            let bytes = run_ffmpeg(
                &["-ss", &ss, "-to", &to],
                &path,
                &out,
                &[
                    "-c:v",
                    "libx264",
                    "-b:v",
                    &bv,
                    "-maxrate",
                    &bv,
                    "-bufsize",
                    &buf,
                    "-preset",
                    "veryfast",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "96k",
                    "-movflags",
                    "+faststart",
                ],
            )?;
            let mb = bytes as f32 / (1024.0 * 1024.0);
            let mut msg = InlineStr::new();
            let _ = std::fmt::write(&mut msg, format_args!("Discord MP4 listo ({mb:.2} MB)"));
            Ok(msg)
        });
    }
}

impl XdgAppHandler for ClipDialog {
    fn set_waker(&mut self, waker: core_ui::WakeHandle) {
        self.waker = Some(waker);
    }

    fn poll_background(&mut self) -> bool {
        let Some(rx) = self.export_rx.as_ref() else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(res) => res,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("La exportación se interrumpió".to_string())
            }
        };
        self.export_rx = None;
        match result {
            Ok(msg) => self.status = msg,
            Err(e) => self.set_status_fmt(format_args!("{e}")),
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
            return false;
        }
        let w = canvas.width() as f32;
        canvas.clear_window(theme.bg_window);

        let card = UiRect::new(14.0, 14.0, w - 28.0, 282.0);
        RectWidget::rounded_bordered(card, theme.bg_panel, theme.border, 10.0).draw(canvas, theme);

        let fname = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Grabación.mp4");
        canvas.draw_text(
            text,
            "Grabación lista",
            UiRect::new(card.x + 16.0, card.y + 12.0, card.w - 32.0, 22.0),
            theme.text_primary,
            15.0,
        );
        let dur_s = self.duration.round() as u32;
        let mb = self.file_bytes as f32 / (1024.0 * 1024.0);
        let meta = CycleArena::alloc_fmt(
            bump,
            format_args!("{fname} • {:02}:{:02} • {mb:.2} MB", dur_s / 60, dur_s % 60),
        );
        canvas.draw_text(
            text,
            meta,
            UiRect::new(card.x + 16.0, card.y + 38.0, card.w - 32.0, 18.0),
            theme.text_secondary,
            12.0,
        );

        let s_lbl = CycleArena::alloc_fmt(bump, format_args!("Inicio: {:.1}s", self.trim_start));
        canvas.draw_text(
            text,
            s_lbl,
            UiRect::new(card.x + 16.0, card.y + 72.0, 100.0, 18.0),
            theme.text_primary,
            12.0,
        );
        SliderWidget::new(
            UiRect::new(card.x + 120.0, card.y + 70.0, card.w - 138.0, 22.0),
            0.0,
            (self.duration - 0.5).max(0.5),
        )
        .show(
            canvas,
            input,
            theme,
            &mut self.trim_start,
            &mut self.slider_drag,
        );
        if self.trim_end < self.trim_start + 0.5 {
            self.trim_end = (self.trim_start + 0.5).min(self.duration);
        }

        let e_lbl = CycleArena::alloc_fmt(bump, format_args!("Fin: {:.1}s", self.trim_end));
        canvas.draw_text(
            text,
            e_lbl,
            UiRect::new(card.x + 16.0, card.y + 104.0, 100.0, 18.0),
            theme.text_primary,
            12.0,
        );
        SliderWidget::new(
            UiRect::new(card.x + 120.0, card.y + 102.0, card.w - 138.0, 22.0),
            0.5,
            self.duration.max(1.0),
        )
        .show(
            canvas,
            input,
            theme,
            &mut self.trim_end,
            &mut self.slider_drag,
        );
        if self.trim_end < self.trim_start + 0.5 {
            self.trim_start = (self.trim_end - 0.5).max(0.0);
        }

        let btn_w = (card.w - 48.0) / 3.0;
        let b1 = UiRect::new(card.x + 16.0, card.y + 142.0, btn_w, 34.0);
        let b2 = UiRect::new(b1.x + btn_w + 8.0, card.y + 142.0, btn_w, 34.0);
        let b3 = UiRect::new(b2.x + btn_w + 8.0, card.y + 142.0, btn_w, 34.0);

        let exporting = self.export_rx.is_some();
        if (ButtonWidget {
            rect: b1,
            label: "Recortar MP4",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: exporting,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.export_trim_mp4();
        }
        if (ButtonWidget {
            rect: b2,
            label: "Exportar GIF",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: exporting,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.export_gif();
        }
        if (ButtonWidget {
            rect: b3,
            label: "Discord (<10 MB)",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: exporting,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.export_discord();
        }

        let status_txt = if self.status.is_empty() {
            "Ajustá inicio/fin para recortar o exportar al instante."
        } else {
            self.status.as_str()
        };
        canvas.draw_text(
            text,
            status_txt,
            UiRect::new(card.x + 16.0, card.y + 188.0, card.w - 32.0, 20.0),
            theme.text_secondary,
            12.0,
        );

        let u1 = UiRect::new(card.x + 16.0, card.y + 226.0, 128.0, 32.0);
        let u2 = UiRect::new(u1.x + 136.0, card.y + 226.0, 128.0, 32.0);
        let u3 = UiRect::new(card.x + card.w - 104.0, card.y + 226.0, 88.0, 32.0);

        if (ButtonWidget {
            rect: u1,
            label: "Abrir carpeta",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            if let Some(dir) = self.path.parent() {
                let _ = core_ui::applet_command("rx-fm").arg(dir).spawn();
            }
        }
        if (ButtonWidget {
            rect: u2,
            label: "Copiar ruta",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            crate::ocr::copy_text_to_clipboard(&self.path.to_string_lossy());
            self.set_status("Ruta copiada al portapapeles");
        }
        !(ButtonWidget {
            rect: u3,
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

pub fn run_clip_dialog(path: &Path) -> Result<(), String> {
    let duration = probe_duration_secs(path);
    let file_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let app = ClipDialog {
        path: path.to_path_buf(),
        duration,
        file_bytes,
        trim_start: 0.0,
        trim_end: duration,
        slider_drag: false,
        status: InlineStr::new(),
        waker: None,
        export_rx: None,
    };
    run_xdg_app(
        XdgWindowConfig {
            title: "Grabación lista — rx-shot",
            app_id: "rx-shot-clip",
            width: 460,
            height: 310,
            resizable: false,
        },
        app,
    )
    .map_err(|e| format!("No se pudo abrir ventana de grabación: {e}"))
}
