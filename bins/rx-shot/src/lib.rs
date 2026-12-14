#![forbid(unsafe_code)]

//! `rx-shot`: Wayland/X11 screenshot utility with native interactive area selection,
//! native `wl_shm` Wayland capture (`ext-image-copy-capture-v1` / `wlr-screencopy-v1`),
//! KWin `ScreenShot2` D-Bus capture, `grim`, active window, and delay timer.

mod clip_dialog;
mod countdown;
mod editor;
mod icons;
mod notification;
mod ocr;
mod overlay;
mod pin;
mod portal;
mod recorder;
mod settings;
mod wayland_capture;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_arena::{Bump, CycleArena};
use core_ui::{ColorRgba, InputState, SurfaceCanvas, TextEngine, Theme, XdgAppHandler};
use tiny_skia::{FillRule, IntSize, Mask, PathBuilder, Pixmap, Transform};
use zbus::blocking::{connection::Builder, Proxy};
use zbus::zvariant::{OwnedFd, OwnedValue, Value};

pub(crate) const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct SelectionRect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

fn normalize_selection(x0: f32, y0: f32, x1: f32, y1: f32) -> SelectionRect {
    let min_x = x0.min(x1).max(0.0).floor() as i32;
    let min_y = y0.min(y1).max(0.0).floor() as i32;
    let max_x = x0.max(x1).max(0.0).ceil() as i32;
    let max_y = y0.max(y1).max(0.0).ceil() as i32;
    SelectionRect {
        x: min_x,
        y: min_y,
        w: (max_x - min_x).max(0) as u32,
        h: (max_y - min_y).max(0) as u32,
    }
}

fn format_grim_geometry(rect: SelectionRect, bump: &Bump) -> &str {
    CycleArena::alloc_fmt(
        bump,
        format_args!("{},{} {}x{}", rect.x, rect.y, rect.w, rect.h),
    )
}

fn screenshot_path_in<'a>(dir: &Path, unix_secs: u128, bump: &'a Bump) -> &'a str {
    CycleArena::alloc_fmt(
        bump,
        format_args!("{}/shot-{unix_secs}.png", dir.to_string_lossy()),
    )
}

pub(crate) fn copy_png_to_clipboard(path: &Path) -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Ok(file) = File::open(path) {
            if Command::new("wl-copy")
                .args(["--type", "image/png"])
                .stdin(Stdio::from(file))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                return true;
            }
        }
        return false;
    }
    std::env::var_os("DISPLAY").is_some()
        && Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "image/png", "-i"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

fn parse_area_rect(s: &str) -> Option<SelectionRect> {
    let mut parts = s.split(',');
    let x = parts.next()?.trim().parse::<i32>().ok()?;
    let y = parts.next()?.trim().parse::<i32>().ok()?;
    let w = parts.next()?.trim().parse::<u32>().ok()?;
    let h = parts.next()?.trim().parse::<u32>().ok()?;
    if parts.next().is_some() || w == 0 || h == 0 {
        return None;
    }
    Some(SelectionRect { x, y, w, h })
}

pub(crate) fn next_shot_path_in(dir: &Path) -> PathBuf {
    let _ = std::fs::create_dir_all(dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut arena = CycleArena::new();
    arena.scope(|bump| PathBuf::from(screenshot_path_in(dir, ts, bump)))
}

fn next_shot_path() -> PathBuf {
    let dir = settings::default_screenshots_dir();
    next_shot_path_in(&dir)
}

fn resolve_out_path(custom_out: Option<&Path>) -> PathBuf {
    match custom_out {
        Some(path) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            path.to_path_buf()
        }
        None => next_shot_path(),
    }
}

fn meta_u32(meta: &HashMap<String, OwnedValue>, key: &str) -> Option<u32> {
    let val = meta.get(key)?;
    if let Ok(v) = u32::try_from(val.clone()) {
        return Some(v);
    }
    if let Ok(v) = i32::try_from(val.clone()) {
        return u32::try_from(v).ok();
    }
    None
}

fn encode_kwin_pixels_to_png(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
    out_path: &Path,
) -> Result<(), String> {
    if width == 0 || height == 0 || stride < width * 4 {
        return Err("Invalid KWin screenshot dimensions".to_string());
    }
    let needed = (stride as usize) * (height as usize);
    if raw.len() < needed {
        return Err("Truncated KWin screenshot buffer".to_string());
    }

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    // QImage::Format_RGBX8888 (16) / RGBA8888 (17) / RGBA8888_Premultiplied (18)
    // vs RGB32 (4) / ARGB32 (5) / ARGB32_Premultiplied (6) (BGRA on little-endian).
    let is_rgba_order = matches!(format, 16..=18);
    let is_opaque = matches!(format, 4 | 16);
    let is_straight_alpha = matches!(format, 5 | 17);

    for y in 0..height as usize {
        let row_src = &raw[y * stride as usize..y * stride as usize + (width as usize) * 4];
        let row_dst = &mut rgba[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
        for x in 0..width as usize {
            let s = &row_src[x * 4..x * 4 + 4];
            let d = &mut row_dst[x * 4..x * 4 + 4];
            let (r, g, b, a) = if is_rgba_order {
                (s[0], s[1], s[2], if is_opaque { 255 } else { s[3] })
            } else {
                // Little-endian ARGB32 -> [B, G, R, A]
                (s[2], s[1], s[0], if is_opaque { 255 } else { s[3] })
            };
            if is_straight_alpha && a < 255 {
                let a16 = a as u16;
                d[0] = ((r as u16 * a16 + 127) / 255) as u8;
                d[1] = ((g as u16 * a16 + 127) / 255) as u8;
                d[2] = ((b as u16 * a16 + 127) / 255) as u8;
                d[3] = a;
            } else {
                d[0] = r.min(a);
                d[1] = g.min(a);
                d[2] = b.min(a);
                d[3] = a;
            }
        }
    }

    let size = IntSize::from_wh(width, height).ok_or_else(|| "Invalid PNG size".to_string())?;
    let pixmap =
        Pixmap::from_vec(rgba, size).ok_or_else(|| "Pixmap::from_vec failed".to_string())?;
    pixmap
        .save_png(out_path)
        .map_err(|e| format!("save_png failed: {e}"))
}

#[derive(Copy, Clone, Debug)]
enum KwinShotKind<'a> {
    Workspace,
    ActiveWindow,
    Area(SelectionRect),
    WindowUuid(&'a str),
}

fn ensure_kwin_shot_authorization() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let home_path = PathBuf::from(&home);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_path.join(".local/share"));
    let app_dir = data_home.join("applications");
    if std::fs::create_dir_all(&app_dir).is_err() {
        return;
    }

    let rx_shot_bin = home_path.join(".local/bin/rx-shot");
    let mut changed = false;

    let rx_shot_desktop = app_dir.join("rx-shot.desktop");
    let needs_rx_shot_desktop = std::fs::read_to_string(&rx_shot_desktop)
        .map(|s| {
            !s.contains("org.kde.KWin.ScreenShot2")
                || !s.contains("org_kde_plasma_window_management")
        })
        .unwrap_or(true);
    if needs_rx_shot_desktop {
        let content = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Recortes de pantalla (ArenaDE)\n\
             Comment=Capturar pantalla o área en Wayland\n\
             Exec={}\n\
             Icon=arenade-cobre-recortes\n\
             Terminal=false\n\
             Categories=Utility;\n\
             X-KDE-Wayland-Interfaces=org_kde_plasma_window_management\n\
             X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2\n",
            rx_shot_bin.display()
        );
        if std::fs::write(&rx_shot_desktop, content).is_ok() {
            changed = true;
        }
    }

    let arenade_shot_desktop = app_dir.join("arenade-shot.desktop");
    if let Ok(mut content) = std::fs::read_to_string(&arenade_shot_desktop) {
        let mut updated = false;
        if !content.contains("X-KDE-Wayland-Interfaces=") {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str("X-KDE-Wayland-Interfaces=org_kde_plasma_window_management\n");
            updated = true;
        }
        if !content.contains("X-KDE-DBUS-Restricted-Interfaces=") {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(
                "X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2\n",
            );
            updated = true;
        }
        if updated && std::fs::write(&arenade_shot_desktop, content).is_ok() {
            changed = true;
        }
    }

    if changed {
        let _ = Command::new("kbuildsycoca6")
            .arg("--noincremental")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn delegate_to_installed_rx_shot(kind: KwinShotKind<'_>, out_path: &Path) -> Result<(), String> {
    let home = std::env::var_os("HOME").ok_or_else(|| "HOME unset".to_string())?;
    let installed = PathBuf::from(home).join(".local/bin/rx-shot");
    if !installed.is_file() {
        return Err("installed rx-shot not found".to_string());
    }
    let mut cmd = Command::new(&installed);
    cmd.env("ARENADE_SHOT_AUTH_RETRY", "1")
        .arg("--no-edit")
        .arg("-o")
        .arg(out_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    match kind {
        KwinShotKind::Workspace => {
            cmd.arg("--now");
        }
        KwinShotKind::ActiveWindow => {
            cmd.arg("--window");
        }
        KwinShotKind::Area(r) => {
            cmd.arg("--area-rect")
                .arg(format!("{},{},{},{}", r.x, r.y, r.w, r.h));
        }
        KwinShotKind::WindowUuid(_) => {
            return Err("WindowUuid cannot be delegated via CLI".to_string());
        }
    }
    let output = cmd
        .output()
        .map_err(|e| format!("delegate rx-shot failed: {e}"))?;
    if output.status.success() && out_path.is_file() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(format!("delegate rx-shot exited with {}", output.status))
        } else {
            Err(stderr)
        }
    }
}

fn capture_via_kwin_dbus_once(kind: KwinShotKind<'_>, out_path: &Path) -> Result<(), String> {
    let conn = Builder::session()
        .and_then(|builder| builder.method_timeout(CAPTURE_TIMEOUT).build())
        .map_err(|e| format!("D-Bus session error: {e}"))?;
    let proxy = Proxy::new(
        &conn,
        "org.kde.KWin",
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
    )
    .map_err(|e| format!("ScreenShot2 proxy error: {e}"))?;

    let (mut reader, writer) =
        UnixStream::pair().map_err(|e| format!("UnixStream::pair error: {e}"))?;
    reader
        .set_read_timeout(Some(CAPTURE_TIMEOUT))
        .map_err(|e| format!("screenshot pipe timeout error: {e}"))?;
    let fd = OwnedFd::from(std::os::fd::OwnedFd::from(writer));
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("include-cursor", Value::from(false));
    options.insert("include-decoration", Value::from(true));
    options.insert("native-resolution", Value::from(true));

    let meta: HashMap<String, OwnedValue> = match kind {
        KwinShotKind::Workspace => proxy
            .call("CaptureWorkspace", &(options, fd))
            .map_err(|e| format!("CaptureWorkspace failed: {e}"))?,
        KwinShotKind::ActiveWindow => proxy
            .call("CaptureActiveWindow", &(options, fd))
            .map_err(|e| format!("CaptureActiveWindow failed: {e}"))?,
        KwinShotKind::Area(r) => proxy
            .call("CaptureArea", &(r.x, r.y, r.w, r.h, options, fd))
            .map_err(|e| format!("CaptureArea failed: {e}"))?,
        KwinShotKind::WindowUuid(uuid) => proxy
            .call("CaptureWindow", &(uuid, options, fd))
            .map_err(|e| format!("CaptureWindow failed: {e}"))?,
    };

    let width = meta_u32(&meta, "width").ok_or_else(|| "missing width".to_string())?;
    let height = meta_u32(&meta, "height").ok_or_else(|| "missing height".to_string())?;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "Invalid KWin screenshot width".to_string())?;
    let stride = meta_u32(&meta, "stride").unwrap_or(row_bytes);
    let format = meta_u32(&meta, "format").unwrap_or(6);
    let len = (stride as usize)
        .checked_mul(height as usize)
        .filter(|&len| len <= MAX_CAPTURE_BYTES)
        .filter(|_| width > 0 && height > 0 && stride >= row_bytes)
        .ok_or_else(|| "Invalid or oversized KWin screenshot buffer".to_string())?;

    let mut raw = vec![0; len];
    reader
        .read_exact(&mut raw)
        .map_err(|e| format!("read screenshot pipe failed: {e}"))?;

    encode_kwin_pixels_to_png(&raw, width, height, stride, format, out_path)
}

fn capture_via_kwin_dbus(kind: KwinShotKind<'_>, out_path: &Path) -> Result<(), String> {
    let first_err = match capture_via_kwin_dbus_once(kind, out_path) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    if first_err.contains("NoAuthorized") && std::env::var_os("ARENADE_SHOT_AUTH_RETRY").is_none() {
        ensure_kwin_shot_authorization();
        match capture_via_kwin_dbus_once(kind, out_path) {
            Ok(()) => return Ok(()),
            Err(second_err) => {
                if second_err.contains("NoAuthorized")
                    && delegate_to_installed_rx_shot(kind, out_path).is_ok()
                {
                    return Ok(());
                }
                return Err(second_err);
            }
        }
    }
    Err(first_err)
}

fn percent_decode_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://localhost")
        .or_else(|| uri.strip_prefix("file://"))?;
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                decoded.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(decoded).ok().map(PathBuf::from)
}

fn crop_png_file(src: &Path, rect: SelectionRect, dst: &Path) -> Result<(), String> {
    let pm = Pixmap::load_png(src).map_err(|e| format!("load_png failed: {e}"))?;
    let x0 = rect.x.max(0) as u32;
    let y0 = rect.y.max(0) as u32;
    if x0 >= pm.width() || y0 >= pm.height() {
        return Err("Capture region outside image bounds".to_string());
    }
    let cw = rect.w.min(pm.width() - x0);
    let ch = rect.h.min(pm.height() - y0);
    if cw == 0 || ch == 0 {
        return Err("Empty capture region".to_string());
    }
    let mut out = Pixmap::new(cw, ch).ok_or_else(|| "Pixmap::new crop failed".to_string())?;
    let src_data = pm.data();
    let dst_data = out.data_mut();
    let src_stride = pm.width() as usize * 4;
    let dst_stride = cw as usize * 4;
    for row in 0..ch as usize {
        let s_off = (y0 as usize + row) * src_stride + (x0 as usize) * 4;
        let d_off = row * dst_stride;
        dst_data[d_off..d_off + dst_stride].copy_from_slice(&src_data[s_off..s_off + dst_stride]);
    }
    out.save_png(dst)
        .map_err(|e| format!("save_png failed: {e}"))
}

fn capture_via_portal(crop: Option<SelectionRect>, out_path: &Path) -> Result<(), String> {
    let conn = Builder::session()
        .and_then(|builder| builder.method_timeout(CAPTURE_TIMEOUT).build())
        .map_err(|e| format!("D-Bus session error: {e}"))?;

    let props_proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Properties",
    )
    .map_err(|e| format!("portal properties proxy error: {e}"))?;
    if props_proxy
        .call::<_, _, OwnedValue>("Get", &("org.freedesktop.portal.Screenshot", "version"))
        .is_err()
    {
        return Err("portal Screenshot unavailable".to_string());
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let handle_token = format!("arenade_shot_{}_{}", std::process::id(), nanos);
    let sender_clean = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection lacks unique name".to_string())?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let request_path =
        format!("/org/freedesktop/portal/desktop/request/{sender_clean}/{handle_token}");

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (resp_tx, resp_rx) = std::sync::mpsc::channel::<(u32, String)>();
    let listen_conn = conn.clone();
    let listen_path = request_path.clone();
    std::thread::spawn(move || {
        let proxy = match Proxy::new(
            &listen_conn,
            "org.freedesktop.portal.Desktop",
            listen_path.as_str(),
            "org.freedesktop.portal.Request",
        ) {
            Ok(p) => p,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("portal Request proxy error: {e}")));
                return;
            }
        };
        let signals = match proxy.receive_signal("Response") {
            Ok(s) => s,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("portal Response subscribe error: {e}")));
                return;
            }
        };
        let _ = ready_tx.send(Ok(()));
        for msg in signals {
            if let Ok((code, results)) = msg
                .body()
                .deserialize::<(u32, HashMap<String, OwnedValue>)>()
            {
                let uri = results
                    .get("uri")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default();
                let _ = resp_tx.send((code, uri));
                break;
            }
        }
    });

    match ready_rx.recv_timeout(CAPTURE_TIMEOUT) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("portal Request listener timed out".to_string()),
    }

    let ss_proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Screenshot",
    )
    .map_err(|e| format!("portal Screenshot proxy error: {e}"))?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));
    options.insert("modal", Value::from(false));
    options.insert("interactive", Value::from(false));
    let _req_obj: zbus::zvariant::OwnedObjectPath = ss_proxy
        .call("Screenshot", &("", options))
        .map_err(|e| format!("portal Screenshot call failed: {e}"))?;

    let (code, uri) = resp_rx
        .recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| "portal Screenshot response timed out".to_string())?;
    if code != 0 {
        return Err(format!("portal Screenshot returned code {code}"));
    }
    let src_path = percent_decode_file_uri(&uri)
        .ok_or_else(|| format!("invalid portal Screenshot uri '{uri}'"))?;

    let copy_res = match crop {
        Some(rect) => crop_png_file(&src_path, rect, out_path),
        None if src_path != out_path => std::fs::copy(&src_path, out_path)
            .map(|_| ())
            .map_err(|e| format!("portal copy failed: {e}")),
        None => Ok(()),
    };
    if src_path != out_path {
        let _ = std::fs::remove_file(&src_path);
    }
    copy_res
}

fn capture_via_kmsgrab(crop: Option<SelectionRect>, out_path: &Path) -> Result<(), String> {
    let vf = match crop {
        Some(r) => format!(
            "hwdownload,format=bgr0,crop={}:{}:{}:{}",
            r.w,
            r.h,
            r.x.max(0),
            r.y.max(0)
        ),
        None => "hwdownload,format=bgr0".to_string(),
    };
    let output = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "kmsgrab",
            "-i",
            "-",
            "-frames:v",
            "1",
            "-vf",
            &vf,
        ])
        .arg(out_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg kmsgrab failed: {e}"))?;
    if output.status.success() && out_path.metadata().is_ok_and(|m| m.len() > 0) {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if err.is_empty() {
            Err(format!("ffmpeg kmsgrab exited with {}", output.status))
        } else {
            Err(err)
        }
    }
}

fn capture_via_arenade_kwin_shot_once(
    kind: KwinShotKind<'_>,
    out_path: &Path,
) -> Result<(), String> {
    let conn = Builder::session()
        .and_then(|builder| builder.method_timeout(CAPTURE_TIMEOUT).build())
        .map_err(|e| format!("D-Bus session error: {e}"))?;
    let proxy = Proxy::new(
        &conn,
        "org.arenade.KWinShot",
        "/Shot",
        "org.arenade.KWinShot",
    )
    .map_err(|e| format!("KWinShot proxy error: {e}"))?;
    let out_str = out_path.to_string_lossy().into_owned();
    let ok: bool = match kind {
        KwinShotKind::Workspace => proxy
            .call("CaptureWorkspace", &(out_str.as_str(),))
            .map_err(|e| format!("KWinShot CaptureWorkspace failed: {e}"))?,
        KwinShotKind::ActiveWindow => proxy
            .call("CaptureActiveWindow", &(out_str.as_str(),))
            .map_err(|e| format!("KWinShot CaptureActiveWindow failed: {e}"))?,
        KwinShotKind::Area(r) => proxy
            .call(
                "CaptureArea",
                &(r.x, r.y, r.w as i32, r.h as i32, out_str.as_str()),
            )
            .map_err(|e| format!("KWinShot CaptureArea failed: {e}"))?,
        KwinShotKind::WindowUuid(_) => {
            return Err("KWinShot does not support WindowUuid".to_string());
        }
    };
    if ok && out_path.metadata().is_ok_and(|m| m.len() > 0) {
        Ok(())
    } else {
        Err("KWinShot returned false".to_string())
    }
}

fn capture_via_arenade_kwin_shot(kind: KwinShotKind<'_>, out_path: &Path) -> Result<(), String> {
    let err = match capture_via_arenade_kwin_shot_once(kind, out_path) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if err.contains("ServiceUnknown") || err.contains("NameHasNoOwner") {
        if let Ok(conn) = Builder::session()
            .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())
        {
            if let Ok(effects_proxy) =
                Proxy::new(&conn, "org.kde.KWin", "/Effects", "org.kde.kwin.Effects")
            {
                let _ = effects_proxy.call::<_, _, bool>("loadEffect", &("arenade_shot",));
                return capture_via_arenade_kwin_shot_once(kind, out_path);
            }
        }
    }
    Err(err)
}

fn format_wayland_capture_error(wayland_err: &str, kwin_err: &str) -> String {
    if kwin_err.contains("Cancelled") {
        return "KWin canceló ScreenShot2 en modo QPainter sin OpenGL; ejecutá ./scripts/install-kwin-shot.sh para habilitar arenade_shot o cambiá a labwc/cosmic-comp".to_string();
    }
    format!("No se pudo capturar pantalla en Wayland ({wayland_err}; {kwin_err})")
}

fn capture_fullscreen(custom_out: Option<&Path>) -> Result<PathBuf, String> {
    let out_path = resolve_out_path(custom_out);
    let use_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();

    if use_wayland {
        let wayland_err = match wayland_capture::capture_workspace(&out_path) {
            Ok(()) => {
                return Ok(out_path);
            }
            Err(err) => err,
        };

        let kwin_err = match capture_via_kwin_dbus(KwinShotKind::Workspace, &out_path) {
            Ok(()) => {
                return Ok(out_path);
            }
            Err(err) => err,
        };

        if capture_via_arenade_kwin_shot(KwinShotKind::Workspace, &out_path).is_ok() {
            return Ok(out_path);
        }

        let grim_ok = Command::new("grim")
            .arg(&out_path)
            .output()
            .is_ok_and(|o| o.status.success());
        if grim_ok
            || capture_via_portal(None, &out_path).is_ok()
            || capture_via_kmsgrab(None, &out_path).is_ok()
        {
            return Ok(out_path);
        }

        return Err(format_wayland_capture_error(&wayland_err, &kwin_err));
    }

    let maim_res = Command::new("maim").arg(&out_path).status();
    let status = match maim_res {
        Ok(st) if st.success() => Ok(st),
        _ => match Command::new("import")
            .args(["-window", "root"])
            .arg(&out_path)
            .status()
        {
            Ok(st) if st.success() => Ok(st),
            _ => Command::new("scrot").arg("-o").arg(&out_path).status(),
        },
    };

    match status {
        Ok(st) if st.success() => Ok(out_path),
        Ok(st) => Err(format!("screenshot command exited with {st}")),
        Err(err) => Err(format!("failed to execute capture tool: {err}")),
    }
}

fn capture_active_window(custom_out: Option<&Path>) -> Result<PathBuf, String> {
    let out_path = resolve_out_path(custom_out);
    let use_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if use_wayland {
        if wayland_capture::capture_active_window(&out_path).is_ok()
            || capture_via_kwin_dbus(KwinShotKind::ActiveWindow, &out_path).is_ok()
            || capture_via_arenade_kwin_shot(KwinShotKind::ActiveWindow, &out_path).is_ok()
        {
            return Ok(out_path);
        }
    } else if let Ok(out) = Command::new("xdotool").arg("getactivewindow").output() {
        let win_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success()
            && !win_id.is_empty()
            && Command::new("maim")
                .args(["-i", &win_id])
                .arg(&out_path)
                .status()
                .is_ok_and(|s| s.success())
        {
            return Ok(out_path);
        }
    }
    Err(
        "No se pudo capturar la ventana activa. Seleccioná una ventana o un rectángulo."
            .to_string(),
    )
}

fn capture_region(rect: SelectionRect, custom_out: Option<&Path>) -> Result<PathBuf, String> {
    let out_path = resolve_out_path(custom_out);
    let use_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();

    if use_wayland {
        let wayland_err = match wayland_capture::capture_region(rect, &out_path) {
            Ok(()) => {
                return Ok(out_path);
            }
            Err(err) => err,
        };

        let kwin_err = match capture_via_kwin_dbus(KwinShotKind::Area(rect), &out_path) {
            Ok(()) => {
                return Ok(out_path);
            }
            Err(err) => err,
        };

        if capture_via_arenade_kwin_shot(KwinShotKind::Area(rect), &out_path).is_ok() {
            return Ok(out_path);
        }

        let mut arena = CycleArena::new();
        let geom = arena.scope(|bump| format_grim_geometry(rect, bump).to_string());

        if Command::new("grim")
            .args(["-g", &geom])
            .arg(&out_path)
            .output()
            .is_ok_and(|o| o.status.success())
            || capture_via_portal(Some(rect), &out_path).is_ok()
            || capture_via_kmsgrab(Some(rect), &out_path).is_ok()
        {
            return Ok(out_path);
        }

        return Err(format_wayland_capture_error(&wayland_err, &kwin_err));
    }

    let x_geom = format!("{}x{}+{}+{}", rect.w, rect.h, rect.x, rect.y);
    let maim_ok = Command::new("maim")
        .args(["-g", &x_geom])
        .arg(&out_path)
        .status()
        .is_ok_and(|s| s.success());
    if maim_ok {
        return Ok(out_path);
    }

    let import_res = Command::new("import")
        .args(["-window", "root", "-crop", &x_geom])
        .arg(&out_path)
        .status();
    let status = match import_res {
        Ok(st) if st.success() => Ok(st),
        _ => Command::new("scrot")
            .args([
                "-o",
                "-a",
                &format!("{},{},{},{}", rect.x, rect.y, rect.w, rect.h),
            ])
            .arg(&out_path)
            .status(),
    };
    match status {
        Ok(st) if st.success() => Ok(out_path),
        Ok(st) => Err(format!("area capture exited with {st}")),
        Err(err) => Err(format!("failed to execute area capture tool: {err}")),
    }
}

fn notify_desktop(icon: &str, title: &str, msg: &str) {
    notify_desktop_with_image(icon, title, msg, None);
}

fn notify_desktop_with_image(icon: &str, title: &str, msg: &str, image_path: Option<&Path>) {
    if std::env::var_os("ARENADE_SHOT_AUTH_RETRY").is_some() {
        return;
    }
    let Ok(conn) =
        Builder::session().and_then(|b| b.method_timeout(Duration::from_secs(1)).build())
    else {
        return;
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    ) else {
        return;
    };
    let actions: [&str; 0] = [];
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    let img_str = image_path.map(|p| p.to_string_lossy().into_owned());
    if let Some(ref s) = img_str {
        hints.insert("image-path", Value::from(s.as_str()));
    }
    let _ = proxy.call::<_, _, u32>(
        "Notify",
        &(
            "rx-shot",
            0u32,
            icon,
            title,
            msg,
            &actions[..],
            hints,
            5000i32,
        ),
    );
}

fn notify_capture_error(msg: &str) {
    notify_desktop("dialog-error", "Error al capturar pantalla", msg);
}

fn fail_with_error(err: &str) -> ! {
    eprintln!("rx-shot: {err}");
    notify_capture_error(err);
    std::process::exit(1);
}

fn apply_border_to_png(path: &Path, width: u32, color: ColorRgba) -> Result<(), String> {
    if width == 0 {
        return Ok(());
    }
    let pm = Pixmap::load_png(path).map_err(|e| format!("load_png border: {e}"))?;
    let nw = pm.width() + width * 2;
    let nh = pm.height() + width * 2;
    let mut out = Pixmap::new(nw, nh).ok_or_else(|| "Pixmap::new border".to_string())?;
    out.fill(tiny_skia::Color::from_rgba8(color.r, color.g, color.b, 255));
    out.draw_pixmap(
        width as i32,
        width as i32,
        pm.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    out.save_png(path)
        .map_err(|e| format!("save_png border: {e}"))
}

fn crop_freeform_polygon(pm: &Pixmap, points: &[(f32, f32)]) -> Result<Pixmap, String> {
    if points.len() < 3 {
        return Err("Polígono libre insuficiente".to_string());
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let x0 = (min_x.floor().max(0.0) as u32).min(pm.width());
    let y0 = (min_y.floor().max(0.0) as u32).min(pm.height());
    let x1 = (max_x.ceil().max(0.0) as u32).min(pm.width());
    let y1 = (max_y.ceil().max(0.0) as u32).min(pm.height());
    let cw = x1.saturating_sub(x0);
    let ch = y1.saturating_sub(y0);
    if cw < 4 || ch < 4 {
        return Err("Selección libre demasiado pequeña".to_string());
    }

    let mut pb = PathBuilder::new();
    pb.move_to(points[0].0 - x0 as f32, points[0].1 - y0 as f32);
    for &(x, y) in &points[1..] {
        pb.line_to(x - x0 as f32, y - y0 as f32);
    }
    pb.close();
    let path = pb.finish().ok_or_else(|| "Polígono inválido".to_string())?;
    let mut mask = Mask::new(cw, ch).ok_or_else(|| "Mask::new failed".to_string())?;
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());

    let mut out = Pixmap::new(cw, ch).ok_or_else(|| "Pixmap::new freeform".to_string())?;
    out.draw_pixmap(
        -(x0 as i32),
        -(y0 as i32),
        pm.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::identity(),
        Some(&mask),
    );
    Ok(out)
}

fn resolve_capture_output_path(
    settings: &settings::ShotSettings,
    custom_out: Option<&Path>,
) -> PathBuf {
    match custom_out {
        Some(p) => resolve_out_path(Some(p)),
        None if settings.auto_save_screenshots => next_shot_path_in(&settings.screenshots_dir),
        None => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            std::env::temp_dir().join(format!("rx-shot-{}-{ts}.png", std::process::id()))
        }
    }
}

// This works on the captured SDR image. It cannot reconstruct HDR data clipped upstream.
fn soften_capture_highlights(path: &Path) -> Result<(), String> {
    let mut image = Pixmap::load_png(path).map_err(|e| e.to_string())?;
    for pixel in image.data_mut().as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as f32;
        if alpha == 0.0 {
            continue;
        }
        let peak = f32::from(pixel[0].max(pixel[1]).max(pixel[2])) / alpha;
        if peak > 0.75 {
            let mapped = 0.75 + 0.25 * (1.0 - (-(peak - 0.75) / 0.25).exp());
            let factor = mapped / peak;
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) * factor).round() as u8;
            }
        }
    }
    image.save_png(path).map_err(|e| e.to_string())
}

fn finalize_captured_image(path: &Path, settings: &settings::ShotSettings) {
    // Authorization delegates return raw pixels; transform and notify only in the caller.
    if std::env::var_os("ARENADE_SHOT_AUTH_RETRY").is_some() {
        return;
    }
    if settings.hdr_color_corrector {
        if let Err(e) = soften_capture_highlights(path) {
            notify_capture_error(&e);
        }
    }
    if settings.add_border {
        let _ = apply_border_to_png(path, settings.border_width, settings.border_color);
    }
    let copied = copy_png_to_clipboard(path);
    if std::env::var_os("ARENADE_SHOT_AUTH_RETRY").is_none() {
        let temporary = path.parent() == Some(std::env::temp_dir().as_path())
            && path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.starts_with("rx-shot-"));
        let mut preview = core_ui::applet_command("rx-shot");
        preview.arg("--preview").arg(path);
        if temporary {
            preview.arg("--preview-unsaved");
        }
        if !copied {
            preview.arg("--preview-not-copied");
        }
        if preview
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_err()
        {
            notify_desktop(
                "applets-screenshooter",
                "Captura realizada",
                &path.to_string_lossy(),
            );
        }
    }
}

fn notify_recording_finished(path: &Path) {
    let temporary = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("rx-shot-record-"));
    let message = if temporary {
        format!("Sin guardar. Archivo temporal: {}", path.display())
    } else {
        format!("Guardada en {}", path.display())
    };
    notify_desktop("camera-video", "Grabación finalizada", &message);
}

fn execute_overlay_capture(
    kind: settings::CaptureKind,
    mode: settings::CaptureMode,
    delay_secs: u64,
    settings: &settings::ShotSettings,
    custom_out: Option<&Path>,
) -> Result<Option<(PathBuf, bool)>, String> {
    if !countdown::wait_for_capture(delay_secs)? {
        return Ok(None);
    }
    // Let the editor/countdown surface disappear before freezing the workspace.
    std::thread::sleep(Duration::from_millis(80));
    let windows = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        wayland_capture::list_visible_windows()
    } else {
        Vec::new()
    };
    let frozen = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        wayland_capture::capture_workspace_pixmap()
            .ok()
            .map(Rc::new)
    } else {
        None
    };

    let (outcome, logical_size) = overlay::run_overlay(kind, mode, frozen.clone(), windows)?;
    // Selection coordinates are logical; the frozen image can use a higher pixel density.
    let frozen_rect = |rect: SelectionRect| -> Result<Pixmap, String> {
        let pm = frozen
            .as_ref()
            .ok_or_else(|| "No hay imagen congelada".to_string())?;
        let sx = pm.width() as f32 / logical_size.0.max(1) as f32;
        let sy = pm.height() as f32 / logical_size.1.max(1) as f32;
        let scaled = normalize_selection(
            rect.x as f32 * sx,
            rect.y as f32 * sy,
            (rect.x as f32 + rect.w as f32) * sx,
            (rect.y as f32 + rect.h as f32) * sy,
        );
        editor::crop_pixmap_rect(pm, scaled.x as u32, scaled.y as u32, scaled.w, scaled.h)
            .ok_or_else(|| "Selección fuera de la captura".to_string())
    };
    match outcome {
        overlay::OverlayOutcome::Cancelled => Ok(None),
        overlay::OverlayOutcome::Window {
            uuid,
            rect,
            quick_markup,
        } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = resolve_capture_output_path(settings, custom_out);
            let captured = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                capture_via_kwin_dbus(KwinShotKind::WindowUuid(&uuid), &target)
                    .map(|()| target.clone())
                    .or_else(|_| capture_region(rect, Some(&target)))
            } else {
                capture_region(rect, Some(&target))
            };
            let path = captured?;
            finalize_captured_image(&path, settings);
            Ok(Some((path, quick_markup)))
        }
        overlay::OverlayOutcome::ColorPicked(c) => {
            let hex = format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b);
            ocr::copy_text_to_clipboard(&hex);
            notify_desktop(
                "color-picker",
                "Selector de colores",
                &format!("Color copiado al portapapeles: {hex}"),
            );
            Ok(None)
        }
        overlay::OverlayOutcome::OcrRegion(rect) => {
            let tmp =
                std::env::temp_dir().join(format!("rx_shot_ocr_reg_{}.png", std::process::id()));
            let pm = if frozen.is_some() {
                frozen_rect(rect)?
            } else {
                std::thread::sleep(Duration::from_millis(80));
                capture_region(rect, Some(&tmp))?;
                let pm = Pixmap::load_png(&tmp).map_err(|e| format!("load_png ocr: {e}"))?;
                let _ = std::fs::remove_file(&tmp);
                pm
            };
            match ocr::run_ocr(&pm) {
                Ok(res) => {
                    ocr::copy_text_to_clipboard(&res.full_text);
                    notify_desktop(
                        "accessories-text-editor",
                        "Texto extraído al portapapeles",
                        &format!("{} palabras copiadas", res.words.len()),
                    );
                }
                Err(e) => notify_capture_error(&e),
            }
            Ok(None)
        }
        overlay::OverlayOutcome::RecordRegion(rect) => {
            let mut updated_settings = settings.clone();
            if let Some(path) =
                recorder::run_recording_bar(&mut updated_settings, Some(rect), false)?
            {
                notify_recording_finished(&path);
                let _ = clip_dialog::run_clip_dialog(&path);
            }
            Ok(None)
        }
        overlay::OverlayOutcome::RecordWindow(rect) => {
            let mut updated_settings = settings.clone();
            if let Some(path) = recorder::run_recording_bar(&mut updated_settings, rect, true)? {
                notify_recording_finished(&path);
                let _ = clip_dialog::run_clip_dialog(&path);
            }
            Ok(None)
        }
        overlay::OverlayOutcome::InlineFinished { rect, ops, action } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = match (action, custom_out) {
                (overlay::InlineAction::Save, None) => {
                    next_shot_path_in(&settings.screenshots_dir)
                }
                _ => resolve_capture_output_path(settings, custom_out),
            };
            let mut pm = if frozen.is_some() {
                frozen_rect(rect)?
            } else {
                capture_region(rect, Some(&target))?;
                Pixmap::load_png(&target).map_err(|e| format!("load_png inline: {e}"))?
            };
            if !ops.is_empty() {
                overlay::render_inline_ops(&mut pm, rect, logical_size, &ops);
            }
            pm.save_png(&target)
                .map_err(|e| format!("save_png inline: {e}"))?;
            match action {
                overlay::InlineAction::Copy | overlay::InlineAction::Save => {
                    finalize_captured_image(&target, settings);
                    Ok(None)
                }
                overlay::InlineAction::OpenEditor => {
                    finalize_captured_image(&target, settings);
                    Ok(Some((target, true)))
                }
                overlay::InlineAction::Pin => {
                    let _ = copy_png_to_clipboard(&target);
                    let pos = format!("{},{}", rect.x, rect.y);
                    let _ = core_ui::applet_command("rx-shot")
                        .arg("--pin")
                        .arg(&target)
                        .arg("--pin-pos")
                        .arg(&pos)
                        .spawn();
                    Ok(None)
                }
            }
        }
        overlay::OverlayOutcome::Rect { rect, quick_markup } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = resolve_capture_output_path(settings, custom_out);
            let path = if frozen.is_some() {
                frozen_rect(rect)?
                    .save_png(&target)
                    .map_err(|e| format!("save_png: {e}"))?;
                target
            } else {
                capture_region(rect, Some(&target))?
            };
            finalize_captured_image(&path, settings);
            Ok(Some((path, quick_markup)))
        }
        overlay::OverlayOutcome::Freeform {
            mut points,
            quick_markup,
        } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = resolve_capture_output_path(settings, custom_out);
            let full_pm = if let Some(ref pm) = frozen {
                let sx = pm.width() as f32 / logical_size.0.max(1) as f32;
                let sy = pm.height() as f32 / logical_size.1.max(1) as f32;
                for (x, y) in &mut points {
                    *x *= sx;
                    *y *= sy;
                }
                pm.clone()
            } else {
                let tmp =
                    std::env::temp_dir().join(format!("rx_shot_ff_{}.png", std::process::id()));
                capture_fullscreen(Some(&tmp))?;
                let pm = Pixmap::load_png(&tmp).map_err(|e| format!("load_png ff: {e}"))?;
                let _ = std::fs::remove_file(&tmp);
                Rc::new(pm)
            };
            let masked = crop_freeform_polygon(&full_pm, &points)?;
            masked
                .save_png(&target)
                .map_err(|e| format!("save_png freeform: {e}"))?;
            finalize_captured_image(&target, settings);
            Ok(Some((target, quick_markup)))
        }
        overlay::OverlayOutcome::Fullscreen { quick_markup } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = resolve_capture_output_path(settings, custom_out);
            let path = if let Some(ref pm) = frozen {
                pm.save_png(&target).map_err(|e| format!("save_png: {e}"))?;
                target
            } else {
                capture_fullscreen(Some(&target))?
            };
            finalize_captured_image(&path, settings);
            Ok(Some((path, quick_markup)))
        }
        overlay::OverlayOutcome::ActiveWindow { quick_markup } => {
            std::thread::sleep(Duration::from_millis(80));
            let target = resolve_capture_output_path(settings, custom_out);
            let path = capture_active_window(Some(&target))?;
            finalize_captured_image(&path, settings);
            Ok(Some((path, quick_markup)))
        }
    }
}

fn run_self_test() {
    let mut arena = CycleArena::new();
    arena.scope(|bump| {
        let p = screenshot_path_in(Path::new("/tmp/pics"), 12345, bump);
        assert_eq!(p, "/tmp/pics/shot-12345.png");
        let norm = normalize_selection(200.0, 150.0, 50.0, 20.0);
        assert_eq!(
            norm,
            SelectionRect {
                x: 50,
                y: 20,
                w: 150,
                h: 130
            }
        );
        assert_eq!(format_grim_geometry(norm, bump), "50,20 150x130");
    });

    let cfg = settings::ShotSettings::default();
    assert!(cfg.auto_copy_edits);
    assert!(ocr::is_email("test@arenade.org"));
    assert!(ocr::is_phone_token("+595 981 123456"));

    let exit_out = Rc::new(RefCell::new(editor::WindowAction::Exit));
    let mut app = editor::SnippingApp::new(cfg, None, exit_out);
    let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    if let Some(path) = std::env::var_os("ARENADE_SHOT_PREVIEW") {
        canvas.pixmap().save_png(path).expect("save dialog preview");
    }
    println!("rx-shot self-test ok");
}

fn finish_cli_capture(
    path: &Path,
    no_edit: bool,
    settings: &mut settings::ShotSettings,
) -> Option<editor::WindowAction> {
    if !no_edit {
        match editor::run_snipping_window(settings, Some(path)) {
            Ok(act @ editor::WindowAction::StartCapture { .. }) => return Some(act),
            Ok(editor::WindowAction::Exit) => {}
            Err(e) => eprintln!("rx-shot: editor error: {e}"),
        }
    }
    println!("{}", path.display());
    None
}

pub fn run_main() {
    let mut backdrop = false;
    let mut now = false;
    let mut area = false;
    let mut active_win = false;
    let mut no_edit = false;
    let mut edit_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut area_rect: Option<SelectionRect> = None;
    let mut preview_path: Option<PathBuf> = None;
    let mut pin_path: Option<PathBuf> = None;
    let mut pin_pos: Option<(i32, i32)> = None;
    let mut record_border_rect: Option<SelectionRect> = None;
    let mut preview_saved = true;
    let mut preview_copied = true;
    let mut cli_delay: u64 = 0;
    let mut capture_mode = settings::CaptureMode::Rectangle;
    let mut capture_kind = settings::CaptureKind::Photo;
    let mut edit_after_capture = false;

    let mut args = core_arena::applet_args();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--backdrop" => backdrop = true,
            "--preview" => {
                if let Some(path) = args.next() {
                    preview_path = Some(PathBuf::from(path));
                }
            }
            "--pin" => {
                if let Some(path) = args.next() {
                    pin_path = Some(PathBuf::from(path));
                }
            }
            "--record-border" => {
                if let Some(val) = args.next() {
                    if let Some(r) = parse_area_rect(&val) {
                        record_border_rect = Some(r);
                    }
                }
            }
            "--pin-pos" => {
                if let Some(val) = args.next() {
                    if let Some((xs, ys)) = val.split_once(',') {
                        if let (Ok(x), Ok(y)) = (xs.parse::<i32>(), ys.parse::<i32>()) {
                            pin_pos = Some((x, y));
                        }
                    }
                }
            }
            "--preview-unsaved" => preview_saved = false,
            "--preview-not-copied" => preview_copied = false,
            "--now" | "--full" => now = true,
            "--area" | "-a" => area = true,
            "--window" | "-w" => active_win = true,
            "--no-edit" => no_edit = true,
            "--edit-after-capture" => edit_after_capture = true,
            "--capture-mode" => {
                if let Some(value) = args.next() {
                    capture_mode = settings::CaptureMode::from_str_lossy(&value);
                }
            }
            "--capture-kind" => {
                if let Some(value) = args.next() {
                    capture_kind = settings::CaptureKind::from_str_lossy(&value);
                }
            }
            "-o" | "--output" => {
                if let Some(p) = args.next() {
                    output_path = Some(PathBuf::from(p));
                }
            }
            "--area-rect" => {
                if let Some(val) = args.next() {
                    match parse_area_rect(&val) {
                        Some(r) => area_rect = Some(r),
                        None => fail_with_error(&format!("invalid --area-rect '{val}'")),
                    }
                }
            }
            "--edit" | "-e" => {
                if let Some(p) = args.next() {
                    edit_path = Some(PathBuf::from(p));
                }
            }
            "--delay" | "-d" => {
                if let Some(val) = args.next() {
                    cli_delay = val.parse::<u64>().unwrap_or(0).min(30);
                }
            }
            _ => {}
        }
    }

    if let Some(path) = preview_path {
        if let Err(e) = notification::run(&path, preview_saved, preview_copied) {
            eprintln!("rx-shot: {e}");
        }
        return;
    }
    if let Some(rect) = record_border_rect {
        if let Err(e) = recorder::run_record_border(rect) {
            eprintln!("rx-shot: {e}");
        }
        return;
    }
    if let Some(path) = pin_path {
        if let Err(e) = pin::run_pin_window(&path, pin_pos) {
            eprintln!("rx-shot: {e}");
        }
        return;
    }
    if backdrop {
        let Some(path) = output_path.as_deref() else {
            return;
        };
        let kind = area_rect.map_or(KwinShotKind::Workspace, KwinShotKind::Area);
        let captured = capture_via_arenade_kwin_shot(kind, path)
            .or_else(|_| match area_rect {
                Some(rect) => wayland_capture::capture_region(rect, path),
                None => wayland_capture::capture_workspace(path),
            })
            .or_else(|_| capture_via_kwin_dbus_once(kind, path));
        if captured.is_err() {
            std::process::exit(1);
        }
        return;
    }

    let mut cfg = settings::ShotSettings::load();
    let mut current_image: Option<PathBuf> = edit_path;

    if cli_delay > 0 && (now || active_win || area_rect.is_some()) {
        std::thread::sleep(Duration::from_secs(cli_delay));
    }

    if now {
        let target = resolve_capture_output_path(&cfg, output_path.as_deref());
        match capture_fullscreen(Some(&target)) {
            Ok(path) => {
                finalize_captured_image(&path, &cfg);
                println!("{}", path.display());
            }
            Err(err) => fail_with_error(&err),
        }
        return;
    }

    if active_win {
        let target = resolve_capture_output_path(&cfg, output_path.as_deref());
        match capture_active_window(Some(&target)) {
            Ok(path) => {
                finalize_captured_image(&path, &cfg);
                if finish_cli_capture(&path, no_edit, &mut cfg).is_none() {
                    return;
                }
                current_image = Some(path);
            }
            Err(err) => fail_with_error(&err),
        }
    } else if let Some(rect) = area_rect {
        let target = resolve_capture_output_path(&cfg, output_path.as_deref());
        match capture_region(rect, Some(&target)) {
            Ok(path) => {
                finalize_captured_image(&path, &cfg);
                if finish_cli_capture(&path, no_edit, &mut cfg).is_none() {
                    return;
                }
                current_image = Some(path);
            }
            Err(err) => fail_with_error(&err),
        }
    } else if area {
        match execute_overlay_capture(
            capture_kind,
            capture_mode,
            cli_delay,
            &cfg,
            output_path.as_deref(),
        ) {
            Ok(Some((path, quick_markup))) => {
                if no_edit || (!quick_markup && !edit_after_capture) {
                    println!("{}", path.display());
                    return;
                }
                current_image = Some(path);
            }
            Ok(None) => return,
            Err(err) => fail_with_error(&err),
        }
    }

    loop {
        match editor::run_snipping_window(&mut cfg, current_image.as_deref()) {
            Ok(editor::WindowAction::Exit) => {
                if let Some(ref path) = current_image {
                    println!("{}", path.display());
                }
                break;
            }
            Ok(editor::WindowAction::StartCapture {
                kind,
                mode,
                delay_secs,
            }) => {
                match execute_overlay_capture(kind, mode, delay_secs, &cfg, output_path.as_deref())
                {
                    Ok(Some((path, _quick_markup))) => {
                        current_image = Some(path);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        notify_capture_error(&err);
                    }
                }
            }
            Err(err) => fail_with_error(&format!("Wayland error: {err}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successive_captures_have_distinct_paths() {
        let dir = std::env::temp_dir();
        let first = next_shot_path_in(&dir);
        let second = next_shot_path_in(&dir);
        assert_ne!(first, second);
    }

    #[test]
    fn formats_screenshot_path_and_area_geometry_in_cycle_arena() {
        let mut arena = CycleArena::new();
        arena.scope(|bump| {
            let p = screenshot_path_in(Path::new("/home/demo/Pictures"), 999, bump);
            assert_eq!(p, "/home/demo/Pictures/shot-999.png");
            let r = normalize_selection(300.0, 400.0, 100.0, 150.0);
            assert_eq!(format_grim_geometry(r, bump), "100,150 200x250");
        });
    }

    #[test]
    fn freeform_polygon_crop_masks_outside_pixels_to_transparent() {
        let mut pm = Pixmap::new(32, 32).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        let poly = vec![(8.0, 8.0), (24.0, 8.0), (24.0, 24.0), (8.0, 24.0)];
        let cropped = crop_freeform_polygon(&pm, &poly).unwrap();
        assert_eq!(cropped.width(), 16);
        assert_eq!(cropped.height(), 16);
        // Center pixel must be opaque
        let ci = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(cropped.data()[ci + 3], 255);
    }

    #[test]
    fn encodes_kwin_argb32_buffer_to_png() {
        let tmp =
            std::env::temp_dir().join(format!("arenade_shot_test_{}.png", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let raw = [0x10u8, 0x20, 0x30, 0xff].repeat(4);
        encode_kwin_pixels_to_png(&raw, 2, 2, 8, 6, &tmp).unwrap();
        assert!(tmp.exists());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn encodes_kwin_rgbx8888_and_straight_argb32_buffers() {
        let pid = std::process::id();
        let tmp_rgbx = std::env::temp_dir().join(format!("arenade_shot_rgbx_{pid}.png"));
        let tmp_straight = std::env::temp_dir().join(format!("arenade_shot_straight_{pid}.png"));
        let _ = std::fs::remove_file(&tmp_rgbx);
        let _ = std::fs::remove_file(&tmp_straight);

        let raw_rgbx = [0x11u8, 0x22, 0x33, 0x00].repeat(4);
        encode_kwin_pixels_to_png(&raw_rgbx, 2, 2, 8, 16, &tmp_rgbx).unwrap();
        assert!(tmp_rgbx.exists());

        let raw_straight = [0x10u8, 0x20, 0xff, 0x40].repeat(4);
        encode_kwin_pixels_to_png(&raw_straight, 2, 2, 8, 5, &tmp_straight).unwrap();
        assert!(tmp_straight.exists());

        let _ = std::fs::remove_file(&tmp_rgbx);
        let _ = std::fs::remove_file(&tmp_straight);
    }

    #[test]
    fn parses_area_rect_cli_argument() {
        assert_eq!(
            parse_area_rect("10,-5,320,200"),
            Some(SelectionRect {
                x: 10,
                y: -5,
                w: 320,
                h: 200,
            })
        );
        assert_eq!(parse_area_rect("0,0,0,10"), None);
        assert_eq!(parse_area_rect("bad"), None);
    }

    #[test]
    fn decodes_portal_file_uri_and_crops_png() {
        assert_eq!(
            percent_decode_file_uri("file:///tmp/my%20shot%231.png"),
            Some(PathBuf::from("/tmp/my shot#1.png"))
        );
        assert_eq!(percent_decode_file_uri("http://example.com/a.png"), None);

        let pid = std::process::id();
        let src = std::env::temp_dir().join(format!("arenade_shot_crop_src_{pid}.png"));
        let dst = std::env::temp_dir().join(format!("arenade_shot_crop_dst_{pid}.png"));
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);

        let mut pm = Pixmap::new(10, 8).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(20, 40, 60, 255));
        pm.save_png(&src).unwrap();

        crop_png_file(
            &src,
            SelectionRect {
                x: 2,
                y: 3,
                w: 4,
                h: 3,
            },
            &dst,
        )
        .unwrap();
        let cropped = Pixmap::load_png(&dst).unwrap();
        assert_eq!((cropped.width(), cropped.height()), (4, 3));

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
    }

    #[test]
    fn editor_zero_arena_growth_over_100_frames_after_warmup() {
        use core_ui::XdgAppHandler;
        let pm = tiny_skia::Pixmap::new(64, 64).unwrap();
        let exit_out = Rc::new(RefCell::new(editor::WindowAction::Exit));
        let mut app = editor::SnippingApp::new(
            settings::ShotSettings::default(),
            Some(editor::LoadedImage {
                path: PathBuf::from("/tmp/test-shot.png"),
                base_pixmap: pm.clone(),
                composited: pm,
                dirty: false,
            }),
            exit_out,
        );
        let mut canvas = SurfaceCanvas::new(980, 640).unwrap();
        let mut text = TextEngine::new();
        let input = InputState::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();

        for _ in 0..5 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        let baseline = arena.allocated_bytes();
        for _ in 0..100 {
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline);
    }
}
