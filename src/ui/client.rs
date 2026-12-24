//! Socket-only IPC client for the attachable TUI.
//!
//! Two Unix socket connections: one short-lived command RPC connection and one
//! background thread subscribing to the live NDJSON `events` stream.

use crate::config::Paths;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum UiEvent {
    DaemonEvent { name: String, data: Value },
    Disconnected(String),
}

pub struct SocketClient {
    paths: Paths,
}

impl SocketClient {
    pub fn new(paths: Paths) -> Self {
        SocketClient { paths }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let mut stream = crate::cli::connect_waking(&self.paths, 5_000, &[])
            .map_err(|e| format!("cannot connect to oded socket: {}", e.message))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(25)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let req = json!({ "method": method, "params": params });
        let line = format!("{}\n", serde_json::to_string(&req).unwrap_or_default());
        stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("socket write failed: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("socket flush failed: {e}"))?;
        let mut reader = BufReader::new(stream);
        let mut resp = String::new();
        reader.read_line(&mut resp).map_err(|e| {
            if matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                "request timed out (YT Music slow or offline — try again)".to_string()
            } else {
                format!("socket read failed: {e}")
            }
        })?;
        serde_json::from_str::<Value>(&resp).map_err(|e| format!("invalid daemon JSON: {e}"))
    }

    pub fn human_call(&self, method: &str, mut params: Value) -> Result<Value, String> {
        if let Some(obj) = params.as_object_mut() {
            obj.entry("actor")
                .or_insert_with(|| Value::String("human".to_string()));
        }
        self.call(method, params)
    }

    pub fn subscribe_events(&self) -> Receiver<UiEvent> {
        let (tx, rx) = channel();
        let sock = self.paths.socket_path();
        std::thread::Builder::new()
            .name("ode-ui-events".to_string())
            .spawn(move || {
                let mut stream = match UnixStream::connect(&sock) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = tx.send(UiEvent::Disconnected(e.to_string()));
                        return;
                    }
                };
                let req = "{\"method\":\"events\",\"params\":{}}\n";
                if stream.write_all(req.as_bytes()).is_err() || stream.flush().is_err() {
                    let _ = tx.send(UiEvent::Disconnected("subscribe write failed".to_string()));
                    return;
                }
                let reader = BufReader::new(stream);
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                                if let Some(name) = v.get("event").and_then(Value::as_str) {
                                    let data = v.get("data").cloned().unwrap_or(json!({}));
                                    if tx
                                        .send(UiEvent::DaemonEvent {
                                            name: name.to_string(),
                                            data,
                                        })
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Disconnected(e.to_string()));
                            break;
                        }
                    }
                }
            })
            .expect("spawn ui events thread");
        rx
    }
}
