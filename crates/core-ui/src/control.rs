#![forbid(unsafe_code)]

//! Private same-user Unix domain socket control/inspection server for ArenaDE.

use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::commands::DESKTOP_COMMANDS;
use crate::security::{bind_private_socket, connect_private_socket, runtime_dir, same_user};

/// Maximum accepted request line in bytes.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Maximum concurrent client connections served at once.
pub const MAX_CONCURRENT_CONNS: usize = 8;
/// Read/write timeout per connection.
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Returns `$XDG_RUNTIME_DIR/arenade-control.sock` when `XDG_RUNTIME_DIR` is private (`0700`).
#[must_use]
pub fn default_control_socket_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("arenade-control.sock"))
}

fn read_bounded_line(stream: &UnixStream, limit: usize) -> Result<String, &'static str> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|_| "clone failed")?);
    let mut buf = Vec::new();
    let mut limited = (&mut reader).take((limit + 1) as u64);
    let n = limited
        .read_until(b'\n', &mut buf)
        .map_err(|_| "read failed")?;
    if n == 0 {
        return Err("empty request");
    }
    if buf.len() > limit {
        return Err("line too long");
    }
    let s = std::str::from_utf8(&buf).map_err(|_| "invalid utf-8")?;
    Ok(s.trim_end_matches(['\r', '\n']).trim().to_string())
}

/// Private `0600` Unix socket listener with `SO_PEERCRED` same-user verification.
pub struct ControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl ControlServer {
    /// Starts listening on `path` (removing any stale socket file first) and dispatches
    /// single-line requests (`ping`, `commands`, or custom `handler` methods).
    pub fn start<F>(path: PathBuf, handler: F) -> std::io::Result<Self>
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let listener = bind_private_socket(&path)?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let loop_stop = Arc::clone(&stop);
        let active_conns = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        std::thread::Builder::new()
            .name("arenade-control".into())
            .spawn(move || {
                while !loop_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if !same_user(&stream) {
                                continue;
                            }
                            if active_conns.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
                                let mut s = stream;
                                let _ = s.write_all(b"ERR busy\n");
                                continue;
                            }
                            active_conns.fetch_add(1, Ordering::Relaxed);
                            let conns = Arc::clone(&active_conns);
                            let h = Arc::clone(&handler);
                            let _ = std::thread::Builder::new()
                                .name("arenade-ctrl-conn".into())
                                .spawn(move || {
                                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                                    let reply = match read_bounded_line(&stream, MAX_LINE_BYTES) {
                                        Ok(line) if line == "ping" => "OK pong".to_string(),
                                        Ok(line) if line == "commands" => {
                                            let ids: Vec<&str> =
                                                DESKTOP_COMMANDS.iter().map(|c| c.id).collect();
                                            format!("OK {}", ids.join(","))
                                        }
                                        Ok(line) if line.is_empty() => {
                                            "ERR empty request".to_string()
                                        }
                                        Ok(line) => h(&line),
                                        Err(msg) => format!("ERR {msg}"),
                                    };
                                    let mut s = stream;
                                    let _ = s.write_all(reply.as_bytes());
                                    if !reply.ends_with('\n') {
                                        let _ = s.write_all(b"\n");
                                    }
                                    conns.fetch_sub(1, Ordering::Relaxed);
                                });
                        }
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self { path, stop })
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Sends one single-line request to a running [`ControlServer`] and returns its trimmed reply.
pub fn send_control_request(path: &Path, request: &str) -> Result<String, String> {
    let mut stream = connect_private_socket(path).map_err(|e| format!("connect failed: {e}"))?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|e| format!("timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|e| format!("timeout failed: {e}"))?;
    stream
        .write_all(request.trim_end_matches(['\r', '\n']).as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("write failed: {e}"))?;

    let mut reply = String::new();
    let mut reader = BufReader::new(stream).take(MAX_LINE_BYTES as u64);
    reader
        .read_line(&mut reply)
        .map_err(|e| format!("read failed: {e}"))?;
    Ok(reply.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn control_server_roundtrip_ping_commands_inspect_and_rejects_oversized_line() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("arenade-test.sock");

        let _srv = ControlServer::start(sock_path.clone(), |req| {
            if req == "inspect" {
                "OK daemon=alive".to_string()
            } else {
                "ERR unknown".to_string()
            }
        })
        .unwrap();

        let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        assert_eq!(send_control_request(&sock_path, "ping").unwrap(), "OK pong");
        let cmds = send_control_request(&sock_path, "commands").unwrap();
        assert!(
            cmds.starts_with("OK ") && cmds.contains("shot.area") && cmds.contains("session.lock")
        );
        assert_eq!(
            send_control_request(&sock_path, "inspect").unwrap(),
            "OK daemon=alive"
        );
        assert_eq!(
            send_control_request(&sock_path, "bogus").unwrap(),
            "ERR unknown"
        );

        let oversized = "x".repeat(MAX_LINE_BYTES + 64);
        assert_eq!(
            send_control_request(&sock_path, &oversized).unwrap(),
            "ERR line too long"
        );
    }
}
