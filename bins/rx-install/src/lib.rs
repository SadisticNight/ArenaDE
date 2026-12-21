#![forbid(unsafe_code)]

//! Native Debian package wizard. Privileged work stays in sudo/APT.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

use core_arena::{Bump, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, RectWidget, ScrollbarWidget,
    SurfaceCanvas, TextEngine, TextInputWidget, Theme, UiRect, WakeHandle, XdgAppHandler,
    XdgWindowConfig,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Select,
    Review,
    Confirm,
    Running,
    Done,
}

struct ResultInfo {
    ok: bool,
    message: InlineStr<4096>,
    path: Option<PathBuf>,
}

fn inspect(path: &Path) -> Result<ResultInfo, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.is_file()
        || !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("deb"))
    {
        return Err("Seleccioná un archivo .deb válido.".into());
    }
    let output = Command::new("/usr/bin/dpkg-deb")
        .arg("--show")
        .arg("--showformat=${Package}\n${Version}\n${Architecture}\n${Installed-Size} KiB\n${Maintainer}\n")
        .arg(&path).output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("El archivo no es un paquete Debian válido.".into());
    }
    Ok(ResultInfo {
        ok: true,
        message: InlineStr::from_str_truncate(String::from_utf8_lossy(&output.stdout).trim()),
        path: Some(path),
    })
}

fn apt_command(path: &Path, askpass: &Path) -> Command {
    let mut cmd = Command::new("/usr/bin/sudo");
    cmd.env("SUDO_ASKPASS", askpass)
        .args([
            "-A",
            "-k",
            "-p",
            "sudo: Contraseña para instalar el paquete",
            "--",
            "/usr/bin/env",
            "DEBIAN_FRONTEND=noninteractive",
            "/usr/bin/apt-get",
            "--assume-yes",
            "--no-remove",
            "-o",
            "Dpkg::Options::=--force-confdef",
            "-o",
            "Dpkg::Options::=--force-confold",
            "install",
            "--",
        ])
        .arg(path)
        .stdin(Stdio::null());
    cmd
}

fn install(path: &Path) -> Result<ResultInfo, String> {
    let askpass = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("rx-askpass");
    if !askpass.is_file() {
        return Err("No se encontró rx-askpass junto al ejecutable ArenaDE.".into());
    }
    // Unlinked private log: APT output cannot fill application memory or leave a log behind.
    let log_path = std::env::temp_dir().join(format!("arenade-install-{}.log", std::process::id()));
    let mut log = std::fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    std::fs::remove_file(&log_path).map_err(|e| e.to_string())?;
    let status = apt_command(path, &askpass)
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log.try_clone().map_err(|e| e.to_string())?)
        .status()
        .map_err(|e| e.to_string())?;
    let size = log.metadata().map_err(|e| e.to_string())?.len();
    log.seek(SeekFrom::Start(size.saturating_sub(4000)))
        .map_err(|e| e.to_string())?;
    let mut bytes = [0u8; 4000];
    let mut used = 0;
    while used < bytes.len() {
        let n = log.read(&mut bytes[used..]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        used += n;
    }
    Ok(ResultInfo {
        ok: status.success(),
        message: InlineStr::from_str_truncate(String::from_utf8_lossy(&bytes[..used]).trim()),
        path: None,
    })
}

// Match the desktop's existing wl-copy integration; all process and pipe I/O stays
// in a worker. The bounded, immutable payload includes off-screen output lines.
fn copy_output(output: &str) -> std::io::Result<()> {
    let mut child = Command::new("wl-copy")
        .args(["--type", "text/plain;charset=utf-8"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("No se pudo abrir el portapapeles"))?
        .write_all(output.as_bytes());
    let status = child.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("No se pudo copiar la salida"))
    }
}

struct Installer {
    step: Step,
    path_text: InlineStr<4096>,
    path: Option<PathBuf>,
    details: InlineStr<4096>,
    ok: bool,
    pending: bool,
    checking: bool,
    receiver: Option<Receiver<ResultInfo>>,
    waker: Option<WakeHandle>,
    output_offset: usize,
    output_dragging: bool,
    copy_pending: bool,
    copy_receiver: Option<Receiver<bool>>,
    copy_status: &'static str,
}

impl Installer {
    fn new(path: &str) -> Self {
        Self {
            step: Step::Select,
            path_text: InlineStr::from_str_truncate(path),
            path: None,
            details: InlineStr::new(),
            ok: false,
            pending: false,
            checking: false,
            receiver: None,
            waker: None,
            output_offset: 0,
            output_dragging: false,
            copy_pending: false,
            copy_receiver: None,
            copy_status: "Copiar salida",
        }
    }
}

impl XdgAppHandler for Installer {
    fn close_requested(&mut self) -> bool {
        self.step != Step::Running
    }
    fn set_waker(&mut self, waker: WakeHandle) {
        self.waker = Some(waker);
    }
    fn poll_background(&mut self) -> bool {
        if self.copy_pending {
            self.copy_pending = false;
            let payload = self.details;
            let (tx, rx) = mpsc::channel();
            self.copy_receiver = Some(rx);
            let waker = self.waker.clone();
            std::thread::spawn(move || {
                let _ = tx.send(copy_output(payload.as_str()).is_ok());
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        }
        let mut changed = false;
        if let Some(ok) = self
            .copy_receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.copy_receiver = None;
            self.copy_status = if ok {
                "Salida copiada"
            } else {
                "Error al copiar"
            };
            changed = true;
        }
        if self.pending {
            self.pending = false;
            let checking = self.checking;
            let path = if checking {
                PathBuf::from(self.path_text.as_str())
            } else if let Some(path) = &self.path {
                path.clone()
            } else {
                return false;
            };
            let (tx, rx) = mpsc::channel();
            self.receiver = Some(rx);
            let waker = self.waker.clone();
            std::thread::spawn(move || {
                let result = if checking {
                    inspect(&path)
                } else {
                    install(&path)
                };
                let result = result.unwrap_or_else(|error| ResultInfo {
                    ok: false,
                    message: InlineStr::from_str_truncate(&error),
                    path: None,
                });
                let _ = tx.send(result);
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        }
        if let Some(result) = self.receiver.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.receiver = None;
            self.ok = result.ok;
            self.details = result.message;
            self.output_offset = self.details.as_str().lines().count().saturating_sub(9);
            self.copy_status = "Copiar salida";
            if self.checking {
                self.path = result.path;
                self.step = if self.ok { Step::Review } else { Step::Select };
            } else {
                self.step = Step::Done;
            }
            return true;
        }
        changed
    }
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape && self.step != Step::Running {
            return false;
        }
        canvas.clear_window(theme.bg_window);
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let title = match self.step {
            Step::Select => "1. Seleccionar paquete",
            Step::Review => "2. Información del paquete",
            Step::Confirm => "3. Listo para instalar",
            Step::Running => "Instalando…",
            Step::Done if self.ok => "Instalación completada",
            Step::Done => "No se pudo completar la instalación",
        };
        canvas.draw_text(
            text,
            title,
            UiRect::new(20.0, 18.0, w - 40.0, 32.0),
            theme.text_primary,
            theme.font_size + 3.0,
        );
        if self.step == Step::Select {
            canvas.draw_text(
                text,
                "Ruta del archivo .deb:",
                UiRect::new(20.0, 68.0, w - 40.0, 26.0),
                theme.text_secondary,
                theme.font_size,
            );
            TextInputWidget {
                rect: UiRect::new(20.0, 100.0, w - 40.0, 34.0),
                placeholder: "/home/usuario/Descargas/paquete.deb",
                password_mode: false,
                focused: true,
            }
            .show(canvas, text, input, theme, bump, &mut self.path_text);
        }
        let body = match self.step {
            Step::Confirm => "Se instalará el paquete y APT resolverá sus dependencias.\nPuede necesitar conexión a Internet.\n\nSe pedirá tu contraseña en una ventana independiente.\nInstalá únicamente paquetes de una fuente de confianza.\nSe conservarán las configuraciones existentes.\nAPT no eliminará otros paquetes.",
            Step::Running if self.checking => "Leyendo información del paquete…",
            Step::Running => "Autenticando, descargando dependencias e instalando…\n\nEsperá a que termine. Esta ventana se actualizará\nautomáticamente al completar la operación.\n\nNo apagues el equipo durante la instalación.",
            _ => self.details.as_str(),
        };
        let start = if self.step == Step::Select {
            154.0
        } else {
            72.0
        };
        if self.step == Step::Done {
            let rect = UiRect::new(20.0, start, w - 40.0, h - start - 104.0);
            RectWidget::bordered(rect, theme.bg_widget, theme.border).draw(canvas, theme);
            let visible = ((rect.h - 12.0) / 23.0).floor().max(1.0) as usize;
            let count = body.lines().count();
            let max = count.saturating_sub(visible);
            if rect.contains(input.pointer_pos.0, input.pointer_pos.1) {
                self.output_offset = (self.output_offset as f32 + input.scroll_delta_y)
                    .clamp(0.0, max as f32) as usize;
            }
            if input.key_up {
                self.output_offset = self.output_offset.saturating_sub(1);
            }
            if input.key_down {
                self.output_offset = self.output_offset.saturating_add(1);
            }
            self.output_offset = self.output_offset.min(max);
            ScrollbarWidget {
                rect: UiRect::new(rect.x + rect.w - 14.0, rect.y + 6.0, 8.0, rect.h - 12.0),
                total_items: count,
                visible_items: visible,
            }
            .show(
                canvas,
                input,
                theme,
                &mut self.output_offset,
                &mut self.output_dragging,
            );
            for (i, line) in body
                .lines()
                .skip(self.output_offset)
                .take(visible)
                .enumerate()
            {
                canvas.draw_text(
                    text,
                    line,
                    UiRect::new(
                        rect.x + 8.0,
                        rect.y + 6.0 + i as f32 * 23.0,
                        rect.w - 30.0,
                        23.0,
                    ),
                    theme.text_primary,
                    theme.font_size - 1.0,
                );
            }
            let copy = ButtonWidget {
                rect: UiRect::new(20.0, h - 94.0, 170.0, 32.0),
                label: self.copy_status,
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: self.details.is_empty()
                    || self.copy_pending
                    || self.copy_receiver.is_some(),
            }
            .show(canvas, text, input, theme)
            .clicked;
            if copy {
                self.copy_pending = true;
                if let Some(waker) = &self.waker {
                    waker.wake();
                }
            }
        } else {
            for (i, line) in body.lines().take(10).enumerate() {
                canvas.draw_text(
                    text,
                    line,
                    UiRect::new(20.0, start + i as f32 * 23.0, w - 40.0, 23.0),
                    theme.text_primary,
                    theme.font_size - 1.0,
                );
            }
        }
        let busy = self.step == Step::Running;
        let cancel = ButtonWidget {
            rect: UiRect::new(20.0, h - 50.0, 100.0, 32.0),
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: busy,
        }
        .show(canvas, text, input, theme)
        .clicked;
        if cancel {
            return false;
        }
        if matches!(self.step, Step::Review | Step::Confirm)
            && (ButtonWidget {
                rect: UiRect::new(w - 246.0, h - 50.0, 100.0, 32.0),
                label: "Atrás",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
        {
            self.step = if self.step == Step::Confirm {
                Step::Review
            } else {
                Step::Select
            };
            return true;
        }
        let clicked = (ButtonWidget {
            rect: UiRect::new(w - 132.0, h - 50.0, 112.0, 32.0),
            label: if self.step == Step::Confirm {
                "Instalar"
            } else if self.step == Step::Done {
                "Finalizar"
            } else {
                "Siguiente"
            },
            variant: ButtonVariant::Accent,
            focused: self.step != Step::Select,
            disabled: busy,
        })
        .show(canvas, text, input, theme)
        .clicked;
        if clicked || (input.key_enter && !busy) {
            match self.step {
                Step::Select | Step::Confirm => {
                    self.checking = self.step == Step::Select;
                    self.pending = true;
                    self.step = Step::Running;
                    if let Some(waker) = &self.waker {
                        waker.wake();
                    }
                }
                Step::Review => self.step = Step::Confirm,
                Step::Done => return false,
                Step::Running => {}
            }
        }
        true
    }
}

pub fn run_main() {
    let args: Vec<String> = core_arena::applet_args().collect();
    if args.first().is_some_and(|s| s == "--self-test") {
        assert_eq!(Installer::new("").step as u8, Step::Select as u8);
        assert!(inspect(Path::new("/nonexistent/arenade-test.deb")).is_err());
        println!("rx-install self-test ok");
        return;
    }
    if args.first().is_some_and(|s| s == "--help" || s == "-h") {
        println!("Uso: rx-install [archivo.deb]");
        return;
    }
    if args.len() > 1 {
        eprintln!("Uso: rx-install [archivo.deb]");
        return;
    }
    let app = Installer::new(args.first().map(String::as_str).unwrap_or(""));
    if let Err(error) = run_xdg_app(
        XdgWindowConfig {
            title: "Instalar paquete — ArenaDE",
            app_id: "rx-install",
            width: 620,
            height: 400,
            resizable: false,
        },
        app,
    ) {
        eprintln!("rx-install: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apt_uses_absolute_path_as_single_argument() {
        let path = Path::new("/tmp/paquete con espacios.deb");
        let command = apt_command(path, Path::new("/usr/bin/rx-askpass"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args.last().copied(), Some(path.as_os_str()));
        assert!(args.contains(&std::ffi::OsStr::new("--no-remove")));
        assert!(args.contains(&std::ffi::OsStr::new("-A")));
    }
}
