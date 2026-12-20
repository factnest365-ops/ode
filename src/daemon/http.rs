//! Opt-in localhost-only HTTP/1.1 API (`127.0.0.1:<port>`, off by default).
//!
//! Zero `tokio`: uses `std::net::TcpListener` + bounded request handling.
//! Every route requires a `Bearer <token>` header validated in constant time.

use crate::redact::redact;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub const MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MiB

pub type RpcHandler = Arc<dyn Fn(&str, Value) -> Value + Send + Sync + 'static>;
pub type EventSubFn = Arc<dyn Fn() -> Receiver<String> + Send + Sync + 'static>;

pub struct HttpServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl HttpServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the accept loop cleanly.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

impl Drop for HttpServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Load bearer token from `<path>` or generate a mode-`0600` 32-byte hex token.
pub fn load_or_create_token(path: &Path) -> Result<String, String> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        let trimmed = existing.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create token dir: {e}"))?;
    }
    let token = format!(
        "{}{}",
        crate::safety::SafetyGate::generate_token(),
        crate::safety::SafetyGate::generate_token()
    );
    std::fs::write(path, format!("{token}\n")).map_err(|e| format!("write api token: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(token)
}

/// Constant-time equality comparison for bearer tokens.
pub fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Start the localhost-only HTTP/1.1 API server strictly on `127.0.0.1:<port>`.
pub fn start_http_server(
    port: u16,
    bearer_token: String,
    rpc: RpcHandler,
    subscribe_events: EventSubFn,
) -> Result<HttpServerHandle, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("bind 127.0.0.1:{port} failed: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let token = Arc::new(bearer_token);

    let join = std::thread::Builder::new()
        .name("deck-http".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = incoming else {
                    continue;
                };
                let rpc = rpc.clone();
                let sub = subscribe_events.clone();
                let tok = token.clone();
                let stop_conn = stop_bg.clone();
                std::thread::spawn(move || {
                    handle_conn(stream, &tok, rpc, sub, stop_conn);
                });
            }
        })
        .map_err(|e| format!("spawn http thread: {e}"))?;

    Ok(HttpServerHandle {
        addr,
        stop,
        join: Some(join),
    })
}

fn handle_conn(
    stream: TcpStream,
    expected_token: &str,
    rpc: RpcHandler,
    subscribe_events: EventSubFn,
    stop: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_json(
            &mut writer,
            400,
            "Bad Request",
            &json!({"ok":false,"error":{"code":"invalid_request","message":"malformed request line","retryable":false}}),
        );
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut auth_header: Option<String> = None;
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap_or(0);
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "authorization" {
                auth_header = Some(val.to_string());
            } else if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
        }
    }

    let provided = auth_header.as_deref().and_then(|h| {
        h.strip_prefix("Bearer ")
            .or_else(|| h.strip_prefix("bearer "))
    });
    match provided {
        Some(t) if ct_eq(t, expected_token) => {}
        _ => {
            write_json(
                &mut writer,
                401,
                "Unauthorized",
                &json!({"ok":false,"error":{"code":"auth_required","message":"valid Bearer token required","retryable":false}}),
            );
            return;
        }
    }

    if content_length > MAX_BODY_BYTES {
        write_json(
            &mut writer,
            413,
            "Payload Too Large",
            &json!({"ok":false,"error":{"code":"payload_too_large","message":"body exceeds 1 MiB limit","retryable":false}}),
        );
        return;
    }

    match (method, path) {
        ("GET", "/health") => {
            write_json(
                &mut writer,
                200,
                "OK",
                &json!({"ok":true,"data":{"alive":true}}),
            );
        }
        ("GET", "/status") => {
            let val = rpc("status", json!({}));
            write_json(&mut writer, 200, "OK", &val);
        }
        ("GET", "/events") => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            if writer.write_all(head.as_bytes()).is_err() {
                return;
            }
            let _ = writer.flush();
            let rx = subscribe_events();
            while !stop.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(line) => {
                        let safe = redact(&line);
                        if writer.write_all(safe.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                            || writer.flush().is_err()
                        {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        ("POST", "/rpc") => {
            let mut body = vec![0u8; content_length];
            if content_length > 0 && reader.read_exact(&mut body).is_err() {
                write_json(
                    &mut writer,
                    400,
                    "Bad Request",
                    &json!({"ok":false,"error":{"code":"invalid_request","message":"incomplete request body","retryable":false}}),
                );
                return;
            }
            let parsed: Result<Value, _> = serde_json::from_slice(&body);
            let Ok(v) = parsed else {
                write_json(
                    &mut writer,
                    400,
                    "Bad Request",
                    &json!({"ok":false,"error":{"code":"invalid_request","message":"invalid JSON body","retryable":false}}),
                );
                return;
            };
            let Some(rpc_method) = v.get("method").and_then(Value::as_str) else {
                write_json(
                    &mut writer,
                    400,
                    "Bad Request",
                    &json!({"ok":false,"error":{"code":"invalid_request","message":"missing 'method' field","retryable":false}}),
                );
                return;
            };
            let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
            let resp = rpc(rpc_method, params);
            write_json(&mut writer, 200, "OK", &resp);
        }
        _ => {
            write_json(
                &mut writer,
                404,
                "Not Found",
                &json!({"ok":false,"error":{"code":"not_found","message":"unknown route","retryable":false}}),
            );
        }
    }
}

fn write_json(writer: &mut TcpStream, status: u16, reason: &str, body: &Value) {
    let safe_str = redact(&serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string()));
    let payload = safe_str.as_bytes();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = writer.write_all(header.as_bytes());
    let _ = writer.write_all(payload);
    let _ = writer.flush();
}
