//! Opt-in localhost-only HTTP/1.1 API (`127.0.0.1:<port>`, off by default).
//!
//! Zero `tokio`: uses `std::net::TcpListener` + bounded request handling.
//! Every route requires a `Bearer <token>` header validated in constant time.

use crate::redact::redact;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub const MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MiB
pub const MAX_LINE_BYTES: usize = 8192;
pub const MAX_HEADERS: usize = 64;
pub const MAX_CONNS: usize = 32;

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
    let payload = format!("{token}\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("write api token: {e}"))?;
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("write api token: {e}"))?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, payload).map_err(|e| format!("write api token: {e}"))?;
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
    let active_conns = Arc::new(AtomicUsize::new(0));

    let join = std::thread::Builder::new()
        .name("ode-http".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    continue;
                };
                if !try_acquire_conn(&active_conns, MAX_CONNS) {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    write_json(
                        &mut stream,
                        503,
                        "Service Unavailable",
                        &json!({"ok":false,"error":{"code":"busy","message":"too many concurrent connections","retryable":true}}),
                    );
                    continue;
                }
                let guard = ConnGuard {
                    active: active_conns.clone(),
                };
                let rpc = rpc.clone();
                let sub = subscribe_events.clone();
                let tok = token.clone();
                let stop_conn = stop_bg.clone();
                std::thread::spawn(move || {
                    let _guard = guard;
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

struct ConnGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_conn(active: &AtomicUsize, limit: usize) -> bool {
    let mut cur = active.load(Ordering::Acquire);
    loop {
        if cur >= limit {
            return false;
        }
        match active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(observed) => cur = observed,
        }
    }
}

enum ReadLineResult {
    Eof,
    Line(String),
    TooLong,
}

fn read_line_bounded<R: BufRead>(reader: &mut R, max_bytes: usize) -> ReadLineResult {
    let mut buf = Vec::new();
    let n = match reader
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
    {
        Ok(n) => n,
        Err(_) => return ReadLineResult::Eof,
    };
    if n == 0 {
        return ReadLineResult::Eof;
    }
    if buf.len() > max_bytes {
        return ReadLineResult::TooLong;
    }
    ReadLineResult::Line(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_strict_content_length(val: &str) -> Result<usize, ()> {
    if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    val.parse::<usize>().map_err(|_| ())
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

    let req_line = match read_line_bounded(&mut reader, MAX_LINE_BYTES) {
        ReadLineResult::Eof => return,
        ReadLineResult::TooLong => {
            write_json(
                &mut writer,
                431,
                "Request Header Fields Too Large",
                &json!({"ok":false,"error":{"code":"header_too_large","message":"request line exceeds limit","retryable":false}}),
            );
            return;
        }
        ReadLineResult::Line(s) => s,
    };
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
    let mut content_length: Option<usize> = None;
    let mut header_count: usize = 0;
    loop {
        let line = match read_line_bounded(&mut reader, MAX_LINE_BYTES) {
            ReadLineResult::Eof => break,
            ReadLineResult::TooLong => {
                write_json(
                    &mut writer,
                    431,
                    "Request Header Fields Too Large",
                    &json!({"ok":false,"error":{"code":"header_too_large","message":"header line exceeds limit","retryable":false}}),
                );
                return;
            }
            ReadLineResult::Line(s) => s,
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            write_json(
                &mut writer,
                431,
                "Request Header Fields Too Large",
                &json!({"ok":false,"error":{"code":"header_too_large","message":"too many headers","retryable":false}}),
            );
            return;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "authorization" {
                auth_header = Some(val.to_string());
            } else if key == "content-length" {
                if content_length.is_some() {
                    write_json(
                        &mut writer,
                        400,
                        "Bad Request",
                        &json!({"ok":false,"error":{"code":"invalid_request","message":"duplicate Content-Length header","retryable":false}}),
                    );
                    return;
                }
                match parse_strict_content_length(val) {
                    Ok(n) => content_length = Some(n),
                    Err(()) => {
                        write_json(
                            &mut writer,
                            400,
                            "Bad Request",
                            &json!({"ok":false,"error":{"code":"invalid_request","message":"invalid Content-Length header","retryable":false}}),
                        );
                        return;
                    }
                }
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                write_json(
                    &mut writer,
                    400,
                    "Bad Request",
                    &json!({"ok":false,"error":{"code":"invalid_request","message":"Transfer-Encoding: chunked is not supported","retryable":false}}),
                );
                return;
            }
        }
    }
    let content_length = content_length.unwrap_or(0);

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
                match rx.recv_timeout(Duration::from_secs(5)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn start_test_server() -> (HttpServerHandle, String) {
        let token = "test-bearer-token-123".to_string();
        let rpc: RpcHandler = Arc::new(|m, _p| json!({"ok":true,"data":{"method":m}}));
        let sub: EventSubFn = Arc::new(|| {
            let (_tx, rx) = std::sync::mpsc::channel();
            rx
        });
        let srv = start_http_server(0, token.clone(), rpc, sub).unwrap();
        (srv, token)
    }

    fn send_raw(addr: SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let _ = s.flush();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    #[test]
    fn rejects_invalid_duplicate_and_chunked_headers() {
        let (srv, tok) = start_test_server();
        let addr = srv.addr();

        for cl in ["abc", "-5", "+10", "999999999999999999999999999999"] {
            let resp = send_raw(
                addr,
                &format!("POST /rpc HTTP/1.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: {cl}\r\n\r\n"),
            );
            assert!(resp.starts_with("HTTP/1.1 400 "), "cl={cl} got: {resp}");
            assert!(resp.contains("invalid_request"), "cl={cl} got: {resp}");
        }

        let dup = send_raw(
            addr,
            &format!("POST /rpc HTTP/1.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{{}}"),
        );
        assert!(dup.starts_with("HTTP/1.1 400 "), "dup got: {dup}");
        assert!(dup.contains("duplicate Content-Length"), "dup got: {dup}");

        let chunked = send_raw(
            addr,
            &format!("POST /rpc HTTP/1.1\r\nAuthorization: Bearer {tok}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
        );
        assert!(
            chunked.starts_with("HTTP/1.1 400 "),
            "chunked got: {chunked}"
        );
        assert!(chunked.contains("chunked"), "chunked got: {chunked}");
    }

    #[test]
    fn rejects_oversized_lines_and_too_many_headers() {
        let (srv, tok) = start_test_server();
        let addr = srv.addr();

        let long_path = "a".repeat(MAX_LINE_BYTES + 10);
        let resp_line = send_raw(addr, &format!("GET /{long_path} HTTP/1.1\r\n\r\n"));
        assert!(resp_line.starts_with("HTTP/1.1 431 "), "got: {resp_line}");

        let long_val = "x".repeat(MAX_LINE_BYTES + 10);
        let resp_hdr = send_raw(
            addr,
            &format!(
                "GET /health HTTP/1.1\r\nAuthorization: Bearer {tok}\r\nX-Big: {long_val}\r\n\r\n"
            ),
        );
        assert!(resp_hdr.starts_with("HTTP/1.1 431 "), "got: {resp_hdr}");

        let mut many = format!("GET /health HTTP/1.1\r\nAuthorization: Bearer {tok}\r\n");
        for i in 0..=MAX_HEADERS {
            many.push_str(&format!("X-H{i}: v\r\n"));
        }
        many.push_str("\r\n");
        let resp_many = send_raw(addr, &many);
        assert!(resp_many.starts_with("HTTP/1.1 431 "), "got: {resp_many}");
    }

    #[test]
    fn conn_limit_enforces_cap() {
        let active = AtomicUsize::new(0);
        assert!(try_acquire_conn(&active, 2));
        assert!(try_acquire_conn(&active, 2));
        assert!(!try_acquire_conn(&active, 2));
        assert_eq!(active.load(Ordering::Acquire), 2);
        drop(ConnGuard {
            active: Arc::new(AtomicUsize::new(1)),
        });
        active.fetch_sub(1, Ordering::AcqRel);
        assert!(try_acquire_conn(&active, 2));
    }

    #[cfg(unix)]
    #[test]
    fn token_created_with_0600_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ode-http-tok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("token");
        let tok = load_or_create_token(&path).unwrap();
        assert!(!tok.is_empty());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
