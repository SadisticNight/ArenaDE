//! Desktop dialogs and PipeWire sessions. Portal requests are subscribed before invocation.
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use zbus::blocking::{connection::Builder, Connection, Proxy};
use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};

use crate::SelectionRect;

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
type Results = HashMap<String, OwnedValue>;
type StreamCrop = (u32, u32, u32, u32, u32, u32);

pub(crate) fn connection() -> Result<Connection, String> {
    Builder::session()
        .and_then(|b| b.method_timeout(Duration::from_secs(10)).build())
        .map_err(|e| format!("No se pudo conectar al portal del escritorio: {e}"))
}

fn request<F>(conn: &Connection, call: F) -> Result<Option<Results>, String>
where
    F: FnOnce(&str) -> zbus::Result<OwnedObjectPath>,
{
    let token = format!(
        "shot_{}_{}",
        std::process::id(),
        NEXT_REQUEST.fetch_add(1, Ordering::Relaxed)
    );
    let sender = conn
        .unique_name()
        .ok_or("Conexión sin identificador")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let (ready_tx, ready_rx) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let listen_conn = conn.clone();
    let worker = std::thread::spawn(move || {
        let outcome = (|| -> Result<(u32, Results), String> {
            let proxy = Proxy::new(
                &listen_conn,
                DESTINATION,
                path,
                "org.freedesktop.portal.Request",
            )
            .map_err(|e| e.to_string())?;
            let mut signals = proxy
                .receive_signal("Response")
                .map_err(|e| e.to_string())?;
            let _ = ready_tx.send(());
            let message = signals.next().ok_or("El portal cerró la solicitud")?;
            message
                .body()
                .deserialize::<(u32, Results)>()
                .map_err(|e| e.to_string())
        })();
        let _ = tx.send(outcome);
    });
    let response = (|| {
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "El portal no está disponible".to_string())?;
        call(&token).map_err(|e| format!("El portal rechazó la solicitud: {e}"))?;
        rx.recv_timeout(Duration::from_secs(180))
            .map_err(|_| "Se agotó el tiempo de la solicitud del escritorio".to_string())?
    })();
    if response.is_err() {
        let _ = conn.clone().close();
    }
    let _ = worker.join();
    match response? {
        (0, results) => Ok(Some(results)),
        (1, _) => Ok(None),
        _ => Err("El escritorio no pudo completar la solicitud".into()),
    }
}

fn selected_path(mut results: Results) -> Result<Option<PathBuf>, String> {
    let uris = results
        .remove("uris")
        .ok_or("El selector no devolvió una ruta")?;
    let uris: Vec<String> = uris
        .try_into()
        .map_err(|_| "El selector devolvió rutas inválidas")?;
    uris.first()
        .map(|uri| {
            crate::percent_decode_file_uri(uri)
                .ok_or_else(|| "El selector devolvió una ubicación no local".into())
        })
        .transpose()
}

pub(crate) fn choose_folder(current: &Path) -> Result<Option<PathBuf>, String> {
    let conn = connection()?;
    let proxy = Proxy::new(
        &conn,
        DESTINATION,
        OBJECT,
        "org.freedesktop.portal.FileChooser",
    )
    .map_err(|e| e.to_string())?;
    let mut folder = current.as_os_str().as_encoded_bytes().to_vec();
    folder.push(0);
    let result = request(&conn, |token| {
        let options = HashMap::from([
            ("handle_token", Value::from(token)),
            ("directory", Value::from(true)),
            ("multiple", Value::from(false)),
            ("current_folder", Value::from(folder.as_slice())),
        ]);
        proxy.call("OpenFile", &("", "Elegir carpeta", options))
    })?;
    result.map(selected_path).transpose().map(Option::flatten)
}

pub(crate) fn save_video(current: &Path) -> Result<Option<PathBuf>, String> {
    let conn = connection()?;
    let proxy = Proxy::new(
        &conn,
        DESTINATION,
        OBJECT,
        "org.freedesktop.portal.FileChooser",
    )
    .map_err(|e| e.to_string())?;
    let name = current
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("Grabación.mp4");
    let result = request(&conn, |token| {
        let options = HashMap::from([
            ("handle_token", Value::from(token)),
            ("current_name", Value::from(name)),
        ]);
        proxy.call("SaveFile", &("", "Guardar grabación", options))
    })?;
    result.map(selected_path).transpose().map(Option::flatten)
}

pub(crate) fn open_with(path: &Path) -> Result<(), String> {
    let conn = connection()?;
    let proxy = Proxy::new(&conn, DESTINATION, OBJECT, "org.freedesktop.portal.OpenURI")
        .map_err(|e| e.to_string())?;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let fd = OwnedFd::from(std::os::fd::OwnedFd::from(file));
    let outcome = request(&conn, |token| {
        let options = HashMap::from([
            ("handle_token", Value::from(token)),
            ("ask", Value::from(true)),
        ]);
        proxy.call("OpenFile", &("", fd, options))
    })?;
    let _ = outcome;
    Ok(())
}

pub(crate) struct ScreenCast {
    conn: Connection,
    session: OwnedObjectPath,
    node: u32,
    crop: Option<StreamCrop>,
}

impl ScreenCast {
    pub(crate) fn start(rect: Option<SelectionRect>, window: bool) -> Result<Option<Self>, String> {
        let conn = connection()?;
        let proxy = Proxy::new(
            &conn,
            DESTINATION,
            OBJECT,
            "org.freedesktop.portal.ScreenCast",
        )
        .map_err(|e| e.to_string())?;
        let session_token = format!(
            "shot_session_{}_{}",
            std::process::id(),
            NEXT_REQUEST.fetch_add(1, Ordering::Relaxed)
        );
        let Some(created) = request(&conn, |token| {
            let options = HashMap::from([
                ("handle_token", Value::from(token)),
                ("session_handle_token", Value::from(session_token.as_str())),
            ]);
            proxy.call("CreateSession", &(options,))
        })?
        else {
            return Ok(None);
        };
        // The portal specifies session_handle as a string, rather than an object-path variant.
        let session: &str = created
            .get("session_handle")
            .ok_or("El portal no creó la sesión")?
            .try_into()
            .map_err(|_| "Sesión de captura inválida")?;
        let session = OwnedObjectPath::try_from(session.to_owned()).map_err(|e| e.to_string())?;
        let mut capture = Self {
            conn: conn.clone(),
            session,
            node: 0,
            crop: None,
        };
        let Some(_) = request(&conn, |token| {
            let options = HashMap::from([
                ("handle_token", Value::from(token)),
                ("types", Value::from(if window { 2u32 } else { 1u32 })),
                ("multiple", Value::from(false)),
                ("cursor_mode", Value::from(2u32)),
            ]);
            proxy.call("SelectSources", &(&capture.session, options))
        })?
        else {
            return Ok(None);
        };
        let Some(mut started) = request(&conn, |token| {
            let options = HashMap::from([("handle_token", Value::from(token))]);
            proxy.call("Start", &(&capture.session, "", options))
        })?
        else {
            return Ok(None);
        };
        let streams: Vec<(u32, Results)> = started
            .remove("streams")
            .ok_or("No hay una fuente de vídeo")?
            .try_into()
            .map_err(|_| "Fuente de vídeo inválida")?;
        let (node, mut props) = streams
            .into_iter()
            .next()
            .ok_or("No se eligió una fuente de vídeo")?;
        capture.node = node;
        if window {
            if let Some(value) = props.remove("size") {
                let size: (i32, i32) =
                    value.try_into().map_err(|_| "Tamaño de ventana inválido")?;
                if size.0 > 0 && size.1 > 0 {
                    capture.crop = Some(crop_for_stream(
                        SelectionRect {
                            x: 0,
                            y: 0,
                            w: size.0 as u32,
                            h: size.1 as u32,
                        },
                        (0, 0),
                        size,
                    )?);
                }
            }
        } else if let Some(r) = rect {
            let size: (i32, i32) = props
                .remove("size")
                .ok_or("El escritorio no informó el tamaño del monitor para recortarlo")?
                .try_into()
                .map_err(|_| "Tamaño del monitor inválido")?;
            let position: (i32, i32) = props
                .remove("position")
                .map(TryInto::try_into)
                .transpose()
                .map_err(|_| "Posición del monitor inválida")?
                .unwrap_or((0, 0));
            capture.crop = Some(crop_for_stream(r, position, size)?);
        }
        Ok(Some(capture))
    }

    pub(crate) fn spawn(&self, command: &mut Command) -> Result<Child, String> {
        let proxy = Proxy::new(
            &self.conn,
            DESTINATION,
            OBJECT,
            "org.freedesktop.portal.ScreenCast",
        )
        .map_err(|e| e.to_string())?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        let fd: OwnedFd = proxy
            .call("OpenPipeWireRemote", &(&self.session, options))
            .map_err(|e| format!("No se pudo abrir PipeWire: {e}"))?;
        let flags = rustix::io::fcntl_getfd(&fd).map_err(|e| e.to_string())?;
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).map_err(|e| e.to_string())?;
        command.args([
            "pipewiresrc",
            &format!("fd={}", fd.as_raw_fd()),
            &format!("path={}", self.node),
            "do-timestamp=true",
            "!",
            "videoconvert",
            "!",
        ]);
        if let Some((width, height, left, top, right, bottom)) = self.crop {
            command.args([
                "videoscale",
                "!",
                &format!("video/x-raw,width={width},height={height}"),
                "!",
                "videocrop",
                &format!("left={left}"),
                &format!("top={top}"),
                &format!("right={right}"),
                &format!("bottom={bottom}"),
                "!",
            ]);
        }
        command.args([
            "videoconvert",
            "!",
            "video/x-raw,format=I420",
            "!",
            "x264enc",
            "tune=zerolatency",
            "speed-preset=ultrafast",
            "!",
            "h264parse",
            "!",
            "mux.",
        ]);
        let spawned = command
            .spawn()
            .map_err(|e| format!("No se pudo iniciar la grabación: {e}"));
        let _ = rustix::io::fcntl_setfd(&fd, flags);
        spawned
    }
}

impl Drop for ScreenCast {
    fn drop(&mut self) {
        if let Ok(proxy) = Proxy::new(
            &self.conn,
            DESTINATION,
            self.session.as_str(),
            "org.freedesktop.portal.Session",
        ) {
            let _ = proxy.call::<_, _, ()>("Close", &());
        }
    }
}

fn crop_for_stream(
    rect: SelectionRect,
    position: (i32, i32),
    size: (i32, i32),
) -> Result<StreamCrop, String> {
    let x = i64::from(rect.x) - i64::from(position.0);
    let y = i64::from(rect.y) - i64::from(position.1);
    if size.0 <= 0
        || size.1 <= 0
        || x < 0
        || y < 0
        || x + i64::from(rect.w) > i64::from(size.0)
        || y + i64::from(rect.h) > i64::from(size.1)
        || rect.w == 0
        || rect.h == 0
    {
        return Err(
            "La región debe quedar dentro del monitor elegido en el selector de pantalla".into(),
        );
    }
    // I420/H.264 requires even dimensions; never expand beyond the requested region.
    let width = rect.w & !1;
    let height = rect.h & !1;
    if width < 2 || height < 2 {
        return Err("La región de grabación es demasiado pequeña".into());
    }
    Ok((
        size.0 as u32,
        size.1 as u32,
        x as u32,
        y as u32,
        size.0 as u32 - x as u32 - width,
        size.1 as u32 - y as u32 - height,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chooser_decodes_owned_uri_arrays() {
        let value =
            OwnedValue::try_from(Value::from(
                vec!["file:///tmp/captura%20uno.png".to_owned()],
            ))
            .unwrap();
        let results = HashMap::from([("uris".to_owned(), value)]);
        assert_eq!(
            selected_path(results).unwrap(),
            Some(PathBuf::from("/tmp/captura uno.png"))
        );
    }

    #[test]
    fn region_is_relative_to_selected_monitor_and_never_silently_expands() {
        let rect = SelectionRect {
            x: 2020,
            y: 20,
            w: 201,
            h: 101,
        };
        assert_eq!(
            crop_for_stream(rect, (1920, 0), (1920, 1080)).unwrap(),
            (1920, 1080, 100, 20, 1620, 960)
        );
        assert!(crop_for_stream(rect, (0, 0), (1920, 1080)).is_err());
    }
}
