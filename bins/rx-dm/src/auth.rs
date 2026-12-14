#![forbid(unsafe_code)]

//! Autenticación PAM en Linux para `Kruel-DM` mediante `unix_chkpwd`.

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};

/// X11 desktops need their own X server after the Wayland greeter exits.
/// Keep the desktop Exec intact in the environment: startx splits client arguments.
pub fn session_command(session: &crate::core::SessionEntry) -> Vec<String> {
    if session.kind == crate::core::SessionKind::Wayland {
        return vec!["/bin/sh".into(), "-c".into(), session.exec.clone()];
    }
    let client = core_ui::applet_command("rx-dm");
    let mut command = vec![
        "/usr/bin/env".into(),
        "-u".into(),
        "WAYLAND_DISPLAY".into(),
        "-u".into(),
        "WAYLAND_SOCKET".into(),
        "-u".into(),
        "DISPLAY".into(),
        "-u".into(),
        "XAUTHORITY".into(),
        "-u".into(),
        "DBUS_SESSION_BUS_ADDRESS".into(),
        "-u".into(),
        "XDG_CURRENT_DESKTOP".into(),
        "XDG_SESSION_TYPE=x11".into(),
        "QT_QPA_PLATFORM=xcb".into(),
        "GDK_BACKEND=x11".into(),
        format!("ARENADE_X11_COMMAND={}", session.exec),
        "/usr/bin/startx".into(),
        client.get_program().to_string_lossy().into_owned(),
    ];
    command.extend(
        client
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    command.extend(["--x11-client".into(), "--".into(), "-keeptty".into()]);
    command
}

/// Invoked by xinit once DISPLAY and its Xauthority cookie are ready.
pub fn run_x11_client() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let desktop = env::var("ARENADE_X11_COMMAND")
        .map_err(|_| "Falta el comando de la sesión X11".to_string())?;
    if desktop.trim().is_empty() || env::var("DISPLAY").unwrap_or_default().is_empty() {
        return Err("La sesión X11 necesita un comando y DISPLAY".into());
    }
    let err = Command::new("/usr/bin/dbus-run-session")
        .args(["--", "/bin/sh", "-c", &desktop])
        .env_remove("ARENADE_X11_COMMAND")
        .env_remove("GREETD_SOCK")
        .exec();
    Err(format!("No se pudo iniciar la sesión X11: {err}"))
}

pub fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_string())
}

fn find_chkpwd_helper() -> Option<&'static str> {
    ["/usr/sbin/unix_chkpwd", "/sbin/unix_chkpwd"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
}

/// Verifica la contraseña del usuario contra PAM usando `unix_chkpwd`.
pub fn verify_password(user: &str, password: &str) -> Result<bool, String> {
    let helper = find_chkpwd_helper()
        .ok_or_else(|| "No se encontró el binario unix_chkpwd en el sistema".to_string())?;

    let mut child = Command::new(helper)
        .args([user, "nullok"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("No se pudo ejecutar {helper}: {err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
        let _ = stdin.write_all(&[0u8]);
        let _ = stdin.flush();
    }

    let status = child
        .wait()
        .map_err(|err| format!("Error esperando a {helper}: {err}"))?;
    if status.code().is_none() {
        return Err(format!("{helper} terminó de forma inesperada: {status}"));
    }
    Ok(status.success())
}

/// Autentica e inicia sesión contra `greetd` usando el socket `GREETD_SOCK` en Rust puro.
pub fn greetd_login(user: &str, password: &str, cmd: &[String]) -> Result<(), String> {
    let sock_path = env::var("GREETD_SOCK")
        .map_err(|_| "GREETD_SOCK no está definido en el entorno".to_string())?;
    let mut stream = UnixStream::connect(&sock_path)
        .map_err(|err| format!("No se pudo conectar a greetd ({sock_path}): {err}"))?;

    let create_req = format!(
        "{{\"type\":\"create_session\",\"username\":\"{}\"}}",
        escape_json(user)
    );
    send_greetd_msg(&mut stream, &create_req)?;
    let resp = recv_greetd_msg(&mut stream)?;

    if resp.contains("\"type\":\"auth_message\"") {
        let auth_req = format!(
            "{{\"type\":\"post_auth_message_response\",\"response\":\"{}\"}}",
            escape_json(password)
        );
        send_greetd_msg(&mut stream, &auth_req)?;
        let auth_resp = recv_greetd_msg(&mut stream)?;
        if !auth_resp.contains("\"type\":\"success\"") {
            let _ = send_greetd_msg(&mut stream, "{\"type\":\"cancel_session\"}");
            return Err(extract_greetd_error(&auth_resp));
        }
    } else if !resp.contains("\"type\":\"success\"") {
        let _ = send_greetd_msg(&mut stream, "{\"type\":\"cancel_session\"}");
        return Err(extract_greetd_error(&resp));
    }

    let cmd_json: Vec<String> = cmd
        .iter()
        .map(|arg| format!("\"{}\"", escape_json(arg)))
        .collect();
    let start_req = format!(
        "{{\"type\":\"start_session\",\"cmd\":[{}],\"env\":[]}}",
        cmd_json.join(",")
    );
    send_greetd_msg(&mut stream, &start_req)?;
    let start_resp = recv_greetd_msg(&mut stream)?;
    if start_resp.contains("\"type\":\"success\"") {
        Ok(())
    } else {
        let _ = send_greetd_msg(&mut stream, "{\"type\":\"cancel_session\"}");
        Err(extract_greetd_error(&start_resp))
    }
}

fn send_greetd_msg(stream: &mut UnixStream, json: &str) -> Result<(), String> {
    let bytes = json.as_bytes();
    let len = (bytes.len() as u32).to_le_bytes();
    stream
        .write_all(&len)
        .and_then(|_| stream.write_all(bytes))
        .and_then(|_| stream.flush())
        .map_err(|err| format!("Error enviando mensaje a greetd: {err}"))
}

fn recv_greetd_msg(stream: &mut UnixStream) -> Result<String, String> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|err| format!("Error leyendo longitud de greetd: {err}"))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > 1024 * 1024 {
        return Err("Respuesta de greetd demasiado grande".to_string());
    }
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .map_err(|err| format!("Error leyendo respuesta de greetd: {err}"))?;
    String::from_utf8(buf).map_err(|err| format!("UTF-8 inválido de greetd: {err}"))
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn extract_greetd_error(json: &str) -> String {
    if let Some(pos) = json.find("\"description\":\"") {
        let rest = &json[pos + 15..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    "Autenticación fallida".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_session_starts_a_server_and_preserves_exec_as_one_value() {
        let session = crate::core::SessionEntry {
            name: "LXQt".into(),
            exec: "startlxqt --example 'two words'".into(),
            kind: crate::core::SessionKind::X11,
        };
        let command = session_command(&session);
        assert!(command.iter().any(|arg| arg == "/usr/bin/startx"));
        assert!(command
            .iter()
            .any(|arg| arg == "ARENADE_X11_COMMAND=startlxqt --example 'two words'"));
        assert!(command.iter().any(|arg| arg == "XDG_SESSION_TYPE=x11"));
        assert_eq!(
            &command[command.len() - 3..],
            &["--x11-client", "--", "-keeptty"]
        );
        let wayland = crate::core::SessionEntry {
            kind: crate::core::SessionKind::Wayland,
            ..session
        };
        assert_eq!(
            session_command(&wayland),
            ["/bin/sh", "-c", "startlxqt --example 'two words'"]
        );
    }

    #[test]
    fn json_escape_handles_quotes_and_slashes() {
        assert_eq!(escape_json(r#"a"b\c"#), r#"a\"b\\c"#);
    }
}
