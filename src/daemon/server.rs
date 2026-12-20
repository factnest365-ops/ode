//! Wake-on-demand daemon: Unix socket (0600) JSON-line server, singleton
//! flock, idle auto-exit, NDJSON event broadcast.
//!
//! Threading (no tokio): the accept loop runs on the main thread, each
//! connection gets a thread, and ONE reducer thread owns all mutable state
//! (AppState + SQLite connection + audio backend), fed over mpsc.

use crate::app::{AppState, ErrorAction};
use crate::config::Paths;
use crate::library::db::state_from_row;
use crate::library::Db;
use crate::player::backend::{AudioBackend, AudioSettings};
use crate::player::{FfmpegCpalBackend, NullAudioSink};
use crate::resolve::{extract_video_id, probe_duration_secs, resolve_stream_url, ResolveError};
use crate::types::{now_unix, EqPreset, PlayState, QueueItem, RepeatMode, Track};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub paths: Paths,
    pub idle_timeout_secs: u64,
    pub audio_sink: String,
}

enum Msg {
    Request {
        method: String,
        params: Value,
        reply: Sender<Value>,
    },
    #[allow(dead_code)]
    Shutdown,
}

#[derive(Clone)]
struct Hub {
    subs: Arc<Mutex<HashMap<u64, Sender<String>>>>,
    next_id: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
}

impl Hub {
    fn new() -> Self {
        Hub {
            subs: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }
    fn broadcast(&self, line: String) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        let subs = self.subs.lock().unwrap();
        for tx in subs.values() {
            let _ = tx.send(line.clone());
        }
    }
    fn subscriber_count(&self) -> usize {
        self.subs.lock().unwrap().len()
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ok(data: Value) -> Value {
    json!({"ok": true, "data": data})
}

fn err(code: &str, message: &str, retryable: bool) -> Value {
    json!({"ok": false, "error": {"code": code, "message": crate::redact::redact(message), "retryable": retryable}})
}

#[derive(Debug, Clone)]
struct Fail {
    code: String,
    message: String,
    retryable: bool,
}

impl Fail {
    fn new(code: &str, message: String, retryable: bool) -> Self {
        Fail {
            code: code.to_string(),
            message,
            retryable,
        }
    }
    fn from_resolve(e: ResolveError) -> Self {
        Fail::new(e.code(), e.message(), e.retryable())
    }
    fn from_backend(msg: String) -> Self {
        if let Some(rest) = msg.strip_prefix("missing_binary") {
            Fail::new("missing_binary", format!("missing_binary{rest}"), false)
        } else {
            Fail::new("playback_failed", msg, false)
        }
    }
    fn to_envelope(&self) -> Value {
        err(&self.code, &self.message, self.retryable)
    }
}

#[derive(Clone)]
struct PendingNext {
    item_id: i64,
}

struct Reducer {
    db: Db,
    app: AppState,
    backend: Box<dyn AudioBackend>,
    hub: Hub,
    paths: Paths,
    last_activity_ms: Arc<AtomicU64>,
    idle_timeout_secs: u64,
    pending_next: Option<PendingNext>,
    prefetched_for: Option<i64>,
    last_progress: Instant,
    proposal_counter: u64,
}

impl Reducer {
    fn persist(&mut self) {
        if let Err(e) = self.db.save_queue(&self.app) {
            crate::config::append_log(&self.paths, &format!("persist failed: {e}"));
        }
    }

    fn audit(&self, action: &str, params_min: &str) {
        let _ = self
            .db
            .audit("agent", action, &crate::redact::redact(params_min));
    }

    fn emit(&self, event: &str, data: Value) {
        let line = json!({"event": event, "ts": now_unix(), "data": data}).to_string();
        self.hub.broadcast(line);
    }

    fn track_json(track: &Track) -> Value {
        serde_json::to_value(track).unwrap_or(Value::Null)
    }

    fn item_json(item: &QueueItem) -> Value {
        json!({
            "item_id": item.item_id,
            "pos": item.pos,
            "track_id": item.track_id,
            "origin": item.origin,
            "origin_detail": item.origin_detail,
            "added_at": item.added_at,
            "track": Self::track_json(&item.track),
        })
    }

    fn current_position(&self) -> f64 {
        if self.app.state == PlayState::Playing || self.backend.has_source() {
            let p = self.backend.position_secs();
            if self.app.state == PlayState::Playing {
                return p;
            }
            // Paused with a loaded decoder: backend position is authoritative
            // only while playing; paused position is kept in app state.
            return self.app.position_secs;
        }
        self.app.position_secs
    }

    fn status_data(&self) -> Value {
        let (daemon_kb, decoder_kb) = rss_for(std::process::id(), &self.backend.child_pids());
        let current = self.app.current_item().map(Self::item_json);
        json!({
            "state": self.app.state.as_str(),
            "position_secs": self.current_position(),
            "duration_secs": self.app.current_duration(),
            "volume": self.app.volume,
            "speed": self.app.speed,
            "eq": self.app.eq.as_str(),
            "normalize": self.app.normalize,
            "crossfade_secs": self.app.crossfade_secs,
            "repeat": self.app.repeat.as_str(),
            "shuffle": self.app.shuffle,
            "queue_len": self.app.queue.len(),
            "current_item_id": self.app.current_item_id,
            "current": current,
            "sleep_until": self.app.sleep_until,
            "pid": std::process::id(),
            "rss_kb": daemon_kb,
            "daemon_rss_kb": daemon_kb,
            "decoder_rss_kb": decoder_kb,
            "decoder_pids": self.backend.child_pids(),
            "audio_sink": std::env::var("DECK_AUDIO_SINK").unwrap_or_else(|_| "coreaudio".to_string()),
            "subscribers": self.hub.subscriber_count(),
        })
    }

    fn emit_state(&self) {
        self.emit("state_changed", self.status_data());
    }

    fn finish_history(&mut self, ratio: f64, skipped: bool) {
        if let Some(hid) = self.app.current_history_id.take() {
            let _ = self.db.history_finish(hid, ratio.clamp(0.0, 1.0), skipped);
        }
    }

    fn start_history(&mut self) {
        if let Some(item) = self.app.current_item().cloned_track() {
            if let Ok(hid) = self.db.history_start(&item.id, "agent") {
                self.app.current_history_id = Some(hid);
            }
        }
    }

    fn resolve_source(&self, item: &QueueItem) -> Result<String, Fail> {
        if item.track.is_local() {
            let path = item.track.source_url.clone();
            if !std::path::Path::new(&path).is_file() {
                return Err(Fail::new(
                    "not_found",
                    format!("local file not found: {path}"),
                    false,
                ));
            }
            Ok(path)
        } else {
            let canonical = item.track.source_url.clone();
            resolve_stream_url(&canonical).map_err(Fail::from_resolve)
        }
    }

    /// One load+play attempt for queue index `idx` at `pos`.
    fn start_item_at(&mut self, idx: usize, pos: f64) -> Result<(), Fail> {
        let item = match self.app.queue.get(idx) {
            Some(i) => i.clone(),
            None => {
                return Err(Fail::new(
                    "not_found",
                    "queue index out of range".to_string(),
                    false,
                ))
            }
        };
        self.app.set_current(Some(item.item_id), pos);
        let source = self.resolve_source(&item)?;
        let duration = item.track.duration_secs.map(|d| d as f64);
        self.backend
            .load(&source, pos, duration)
            .map_err(Fail::from_backend)?;
        self.backend.play().map_err(Fail::from_backend)?;
        self.app.state = PlayState::Playing;
        self.app.position_secs = pos;
        self.pending_next = None;
        self.prefetched_for = None;
        self.start_history();
        self.persist();
        self.emit(
            "track_changed",
            json!({
                "item_id": item.item_id,
                "track": Self::track_json(&item.track),
                "position_secs": pos,
            }),
        );
        self.emit_state();
        Ok(())
    }

    /// Start at `idx`, skipping cleanly past broken tracks (bounded).
    fn start_chain_from(&mut self, mut idx: usize, pos: f64) -> Result<(), Fail> {
        let mut attempts = 0usize;
        let max_attempts = self.app.queue.len().max(1);
        loop {
            match self.start_item_at(idx, pos) {
                Ok(()) => return Ok(()),
                Err(f) => {
                    self.emit(
                        "error",
                        json!({
                            "code": f.code, "message": f.message, "retryable": f.retryable,
                            "item_id": self.app.current_item_id,
                        }),
                    );
                    if f.code == "missing_binary" || attempts >= max_attempts {
                        self.app.state = PlayState::Paused;
                        self.persist();
                        return Err(f);
                    }
                    attempts += 1;
                    match self.app.candidate_after_error() {
                        Some(next) => idx = next,
                        None => {
                            self.app.state = PlayState::Stopped;
                            self.app.position_secs = 0.0;
                            self.persist();
                            self.emit_state();
                            return Err(f);
                        }
                    }
                }
            }
        }
    }

    fn handle_eof(&mut self) {
        self.finish_history(1.0, false);
        match self.app.advance_after_eof() {
            Some(idx) => {
                let _ = self.start_chain_from(idx, 0.0);
            }
            None => {
                self.backend.stop();
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.persist();
                self.emit_state();
            }
        }
    }

    fn handle_playback_error(&mut self, message: String) {
        self.emit("error", json!({
            "code": "playback_error", "message": crate::redact::redact(&message), "retryable": false,
            "item_id": self.app.current_item_id,
        }));
        match self.app.on_playback_error() {
            ErrorAction::RetryOnce => {
                let idx = self.app.current_index();
                let pos = self.app.position_secs;
                if let Some(idx) = idx {
                    match self.start_item_at(idx, pos) {
                        Ok(()) => {
                            // Keep the retry consumed for this instance.
                            self.app.current_retried = true;
                        }
                        Err(f) => {
                            if f.code == "missing_binary" {
                                self.app.state = PlayState::Paused;
                                self.persist();
                                return;
                            }
                            self.skip_after_error();
                        }
                    }
                }
            }
            ErrorAction::Skip => self.skip_after_error(),
        }
    }

    fn skip_after_error(&mut self) {
        self.finish_history(0.0, true);
        match self.app.candidate_after_error() {
            Some(idx) => {
                let _ = self.start_chain_from(idx, 0.0);
            }
            None => {
                self.backend.stop();
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.persist();
                self.emit_state();
            }
        }
    }

    fn maybe_prefetch(&mut self) {
        if self.pending_next.is_some() || self.prefetched_for == self.app.current_item_id {
            return;
        }
        let cur_id = match self.app.current_item_id {
            Some(id) => id,
            None => return,
        };
        let duration = self
            .backend
            .duration_secs()
            .or_else(|| self.app.current_duration());
        let pos = self.backend.position_secs();
        if !self.app.should_prefetch(pos, duration) {
            return;
        }
        let candidate_idx = if self.app.repeat == RepeatMode::One {
            self.app.current_index()
        } else if let Some(ci) = self.app.current_index() {
            if ci + 1 < self.app.queue.len() {
                Some(ci + 1)
            } else if self.app.repeat == RepeatMode::All && !self.app.queue.is_empty() {
                Some(0)
            } else {
                None
            }
        } else {
            None
        };
        let candidate_idx = match candidate_idx {
            Some(i) => i,
            None => {
                self.prefetched_for = Some(cur_id);
                return;
            }
        };
        let item = self.app.queue[candidate_idx].clone();
        // Mark attempted first: a slow/blocking yt-dlp resolve must not be
        // re-entered on every tick.
        self.prefetched_for = Some(cur_id);
        if let Ok(source) = self.resolve_source(&item) {
            let dur = item.track.duration_secs.map(|d| d as f64);
            if self.backend.load_next(&source, dur).is_ok() {
                self.pending_next = Some(PendingNext {
                    item_id: item.item_id,
                });
            }
        }
    }

    /// Returns true when the daemon should shut down (idle timeout).
    fn tick(&mut self) -> bool {
        let now = now_unix();
        if self.app.state == PlayState::Playing && self.app.sleep_expired(now) {
            self.app.sleep_until = None;
            self.app.position_secs = self.backend.position_secs();
            self.backend.pause();
            self.app.state = PlayState::Paused;
            self.persist();
            self.emit_state();
        }

        if self.app.state == PlayState::Playing {
            self.app.position_secs = self.backend.position_secs();
            if self.app.position_secs > 1.0 {
                self.app.current_retried = false;
            }
            if self.backend.take_promotion() {
                self.finish_history(1.0, false);
                let next_id = self
                    .pending_next
                    .take()
                    .map(|p| p.item_id)
                    .or(self.app.current_item_id);
                self.app.set_current(next_id, 0.0);
                self.app.state = PlayState::Playing;
                self.start_history();
                self.pending_next = None;
                self.prefetched_for = None;
                self.persist();
                if let Some(item) = self.app.current_item() {
                    let item = item.clone();
                    self.emit(
                        "track_changed",
                        json!({
                            "item_id": item.item_id,
                            "track": Self::track_json(&item.track),
                            "position_secs": 0.0,
                        }),
                    );
                }
                self.emit_state();
            } else if self.backend.is_ended() {
                self.handle_eof();
            } else if let Some(msg) = self.backend.take_error() {
                self.handle_playback_error(msg);
            } else {
                self.maybe_prefetch();
            }

            if self.hub.subscriber_count() > 0
                && self.last_progress.elapsed() >= Duration::from_millis(400)
            {
                self.last_progress = Instant::now();
                self.emit(
                    "progress",
                    json!({
                        "position_secs": self.backend.position_secs(),
                        "duration_secs": self.app.current_duration(),
                        "state": self.app.state.as_str(),
                        "current_item_id": self.app.current_item_id,
                    }),
                );
            }
            return false;
        }

        // Not playing: idle auto-exit when nobody is attached.
        if self.hub.subscriber_count() == 0 {
            let last = self.last_activity_ms.load(Ordering::Relaxed);
            if last > 0
                && now_millis().saturating_sub(last) > self.idle_timeout_secs.saturating_mul(1000)
            {
                crate::config::append_log(&self.paths, "idle timeout: exiting");
                return true;
            }
        }
        false
    }

    fn track_from_input(&self, input: &str) -> Result<Track, Fail> {
        track_from_input(input)
    }

    fn do_pause(&mut self) -> Value {
        if self.app.state == PlayState::Playing {
            self.app.position_secs = self.backend.position_secs();
            self.backend.pause();
        }
        self.app.state = if self.app.current_item_id.is_some() {
            PlayState::Paused
        } else {
            PlayState::Stopped
        };
        self.persist();
        self.emit_state();
        ok(self.status_data())
    }

    fn do_resume(&mut self) -> Value {
        if self.app.state == PlayState::Playing {
            return ok(self.status_data());
        }
        let idx = match self.app.current_index() {
            Some(i) => i,
            None => {
                if self.app.queue.is_empty() {
                    return err("not_found", "queue is empty", false);
                }
                0
            }
        };
        if self.backend.has_source() {
            match self.backend.resume() {
                Ok(()) => {
                    self.app.state = PlayState::Playing;
                    self.persist();
                    self.emit_state();
                    ok(self.status_data())
                }
                Err(m) => Fail::from_backend(m).to_envelope(),
            }
        } else {
            let pos = self.app.position_secs;
            match self.start_chain_from(idx, pos) {
                Ok(()) => ok(self.status_data()),
                Err(f) => f.to_envelope(),
            }
        }
    }

    fn handle(&mut self, method: &str, params: &Value) -> (Value, bool) {
        let mut shutdown_after = false;
        let resp: Value = match method {
            "ping" => ok(json!({"pid": std::process::id(), "version": env!("CARGO_PKG_VERSION")})),
            "daemon.info" => ok(self.status_data()),
            "daemon.shutdown" => {
                shutdown_after = true;
                self.persist();
                ok(json!({"stopping": true}))
            }
            "status" => {
                if self.app.state == PlayState::Playing {
                    self.app.position_secs = self.backend.position_secs();
                }
                ok(self.status_data())
            }
            "play" => {
                let input = params.get("input").and_then(|v| v.as_str());
                match input {
                    None => self.do_resume(),
                    Some(inp) => match self.track_from_input(inp) {
                        Ok(track) => {
                            let _ = self.db.upsert_track(&track);
                            self.finish_history(0.0, true);
                            let item = self.app.add_item(track, "agent", false);
                            self.audit("play", &format!("input={}", crate::redact::redact(inp)));
                            match self.start_chain_from(self.app.queue.len() - 1, 0.0) {
                                Ok(()) => {
                                    let _ = item;
                                    ok(self.status_data())
                                }
                                Err(f) => f.to_envelope(),
                            }
                        }
                        Err(f) => f.to_envelope(),
                    },
                }
            }
            "pause" => self.do_pause(),
            "resume" => self.do_resume(),
            "toggle" => {
                if self.app.state == PlayState::Playing {
                    self.do_pause()
                } else {
                    self.do_resume()
                }
            }
            "stop" => {
                let ratio = completion_ratio(self.app.position_secs, self.app.current_duration());
                self.finish_history(ratio, ratio < 0.95);
                self.backend.stop();
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.persist();
                self.emit_state();
                ok(self.status_data())
            }
            "next" => {
                let seed = now_millis() ^ 0x5eed_u64;
                match self.app.next_index(seed) {
                    Some(idx) => {
                        self.finish_history(0.0, true);
                        match self.start_chain_from(idx, 0.0) {
                            Ok(()) => ok(self.status_data()),
                            Err(f) => f.to_envelope(),
                        }
                    }
                    None => {
                        ok(json!({"state": self.app.state.as_str(), "message": "end of queue"}))
                    }
                }
            }
            "prev" => {
                if self.app.position_secs > 3.0 {
                    self.do_seek_abs(0.0)
                } else {
                    match self.app.prev_index() {
                        Some(idx) => {
                            self.finish_history(0.0, true);
                            match self.start_chain_from(idx, 0.0) {
                                Ok(()) => ok(self.status_data()),
                                Err(f) => f.to_envelope(),
                            }
                        }
                        None => self.do_seek_abs(0.0),
                    }
                }
            }
            "seek" => {
                if let Some(delta) = params.get("delta").and_then(|v| v.as_f64()) {
                    let target = self.current_position() + delta;
                    self.do_seek_abs(target)
                } else if let Some(sec) = params.get("sec").and_then(|v| v.as_f64()) {
                    self.do_seek_abs(sec)
                } else {
                    err("invalid_argument", "seek requires sec or delta", false)
                }
            }
            "volume" => {
                let new_vol: i64 = if let Some(d) = params.get("delta").and_then(|v| v.as_i64()) {
                    self.app.volume as i64 + d
                } else if let Some(v) = params.get("value").and_then(|v| v.as_i64()) {
                    v
                } else {
                    return (
                        err("invalid_argument", "volume requires value or delta", false),
                        false,
                    );
                };
                let vol = self.app.set_volume(new_vol);
                self.backend.set_volume(vol);
                self.persist();
                self.emit_state();
                ok(json!({"volume": vol}))
            }
            "speed" => {
                let v = params.get("value").and_then(|v| v.as_f64());
                match v {
                    Some(v) if (0.5..=2.0).contains(&v) => {
                        let s = self.app.set_speed(v as f32);
                        match self.backend.set_speed(s) {
                            Ok(()) => {
                                self.persist();
                                self.emit_state();
                                ok(json!({"speed": s}))
                            }
                            Err(m) => Fail::from_backend(m).to_envelope(),
                        }
                    }
                    _ => err(
                        "invalid_argument",
                        "speed must be between 0.5 and 2.0",
                        false,
                    ),
                }
            }
            "eq" => {
                let preset = params.get("preset").and_then(|v| v.as_str()).unwrap_or("");
                if preset == "list" {
                    let names: Vec<&str> = EqPreset::ALL.iter().map(|e| e.as_str()).collect();
                    ok(json!({"presets": names, "current": self.app.eq.as_str()}))
                } else {
                    match EqPreset::parse(preset) {
                        Some(eq) => {
                            self.app.eq = eq;
                            match self.backend.set_eq(eq) {
                                Ok(()) => {
                                    self.persist();
                                    self.emit_state();
                                    ok(json!({"eq": eq.as_str()}))
                                }
                                Err(m) => Fail::from_backend(m).to_envelope(),
                            }
                        }
                        None => err(
                            "invalid_argument",
                            &format!("unknown eq preset: {preset}"),
                            false,
                        ),
                    }
                }
            }
            "normalize" => {
                let on = parse_on_off(params.get("value"));
                match on {
                    Some(on) => {
                        self.app.normalize = on;
                        match self.backend.set_normalize(on) {
                            Ok(()) => {
                                self.persist();
                                self.emit_state();
                                ok(json!({"normalize": on}))
                            }
                            Err(m) => Fail::from_backend(m).to_envelope(),
                        }
                    }
                    None => err("invalid_argument", "normalize requires on|off", false),
                }
            }
            "crossfade" => {
                let v = params.get("value").and_then(|x| x.as_f64());
                match v {
                    Some(v) if (0.0..=12.0).contains(&v) => {
                        let s = self.app.set_crossfade(v as f32);
                        self.backend.set_crossfade(s);
                        self.persist();
                        self.emit_state();
                        ok(json!({"crossfade_secs": s}))
                    }
                    _ => err(
                        "invalid_argument",
                        "crossfade must be between 0 and 12 seconds",
                        false,
                    ),
                }
            }
            "sleep" => match params.get("minutes").and_then(|x| x.as_f64()) {
                Some(mins) if mins > 0.0 => {
                    self.app.arm_sleep(mins);
                    self.persist();
                    self.emit_state();
                    ok(json!({"sleep_until": self.app.sleep_until}))
                }
                _ => {
                    self.app.sleep_until = None;
                    self.persist();
                    self.emit_state();
                    ok(json!({"sleep_until": null}))
                }
            },
            "queue.ls" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
                let items: Vec<Value> = self
                    .app
                    .queue
                    .iter()
                    .take(limit)
                    .map(Self::item_json)
                    .collect();
                ok(
                    json!({"items": items, "total": self.app.queue.len(), "current_item_id": self.app.current_item_id}),
                )
            }
            "queue.add" => {
                let input = params.get("input").and_then(|v| v.as_str()).unwrap_or("");
                let next = params
                    .get("next")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match self.track_from_input(input) {
                    Ok(track) => {
                        let _ = self.db.upsert_track(&track);
                        let item = self.app.add_item(track, "agent", next);
                        self.audit("queue_add", input);
                        self.persist();
                        self.emit("queue_updated", json!({"items": self.app.queue.len()}));
                        ok(Self::item_json(&item))
                    }
                    Err(f) => f.to_envelope(),
                }
            }
            "queue.rm" => {
                let selector = params
                    .get("item_id")
                    .and_then(|v| v.as_i64())
                    .or_else(|| params.get("selector").and_then(|v| v.as_i64()));
                match selector {
                    Some(sel) => {
                        // item_id wins (stable); fall back to 1-based position.
                        let target_id = if self.app.queue.iter().any(|q| q.item_id == sel) {
                            Some(sel)
                        } else if sel >= 1 && (sel as usize) <= self.app.queue.len() {
                            Some(self.app.queue[(sel - 1) as usize].item_id)
                        } else {
                            None
                        };
                        match target_id {
                            Some(id) => {
                                let was_current = self.app.current_item_id == Some(id);
                                if was_current {
                                    self.finish_history(0.0, true);
                                    self.backend.stop();
                                }
                                match self.app.remove_by_item_id(id) {
                                    Some(_) => {
                                        self.audit("queue_rm", &id.to_string());
                                        self.persist();
                                        self.emit(
                                            "queue_updated",
                                            json!({"items": self.app.queue.len()}),
                                        );
                                        ok(json!({"removed_item_id": id}))
                                    }
                                    None => err("not_found", "queue item not found", false),
                                }
                            }
                            None => err("not_found", "queue item not found", false),
                        }
                    }
                    None => err("invalid_argument", "queue.rm requires item_id", false),
                }
            }
            "queue.mv" => {
                let from = params.get("from").and_then(|v| v.as_i64());
                let to = params.get("to").and_then(|v| v.as_i64());
                match (from, to) {
                    (Some(f), Some(t)) if f >= 1 && t >= 1 => {
                        if self.app.move_item((f - 1) as usize, (t - 1) as usize) {
                            self.audit("queue_mv", &format!("{f}->{t}"));
                            self.persist();
                            self.emit("queue_updated", json!({"items": self.app.queue.len()}));
                            ok(json!({"from": f, "to": t}))
                        } else {
                            err("not_found", "queue index out of range", false)
                        }
                    }
                    _ => err(
                        "invalid_argument",
                        "queue.mv requires from and to (1-based)",
                        false,
                    ),
                }
            }
            "queue.clear" => {
                let played = params
                    .get("played")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !played {
                    self.finish_history(0.0, true);
                    self.backend.stop();
                } else if let Some(idx) = self.app.current_index() {
                    let _ = idx;
                }
                self.app.clear(played);
                self.audit("queue_clear", if played { "played" } else { "all" });
                self.persist();
                self.emit("queue_updated", json!({"items": self.app.queue.len()}));
                self.emit_state();
                ok(json!({"queue_len": self.app.queue.len()}))
            }
            "queue.shuffle" => {
                let mode = params
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("toggle");
                let on = match mode {
                    "on" => true,
                    "off" => false,
                    _ => !self.app.shuffle,
                };
                self.app.shuffle = on;
                if on {
                    let seed = now_millis() ^ 0x51ab;
                    self.app.shuffle_queue(seed);
                }
                self.persist();
                self.emit("queue_updated", json!({"shuffle": on}));
                ok(json!({"shuffle": on}))
            }
            "queue.repeat" => {
                let mode = params.get("mode").and_then(|v| v.as_str()).unwrap_or("off");
                self.app.repeat = RepeatMode::from_str_lossy(mode);
                self.persist();
                self.emit_state();
                ok(json!({"repeat": self.app.repeat.as_str()}))
            }
            "queue.save" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if name.is_empty() {
                    err("invalid_argument", "queue.save requires a name", false)
                } else {
                    let pid = match self.db.find_playlist(name) {
                        Ok(Some(p)) => p.id,
                        _ => match self.db.create_playlist(name, "local") {
                            Ok(id) => id,
                            Err(e) => return (err("runtime_error", &e.to_string(), true), false),
                        },
                    };
                    let tracks: Vec<Track> =
                        self.app.queue.iter().map(|q| q.track.clone()).collect();
                    for t in &tracks {
                        let _ = self.db.playlist_add_track(pid, t);
                    }
                    self.audit("queue_save", name);
                    ok(json!({"playlist_id": pid, "name": name, "items": tracks.len()}))
                }
            }
            "history" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match self.db.history_list(limit) {
                    Ok(rows) => ok(json!({"items": rows})),
                    Err(e) => err("runtime_error", &e.to_string(), true),
                }
            }
            "playlist.ls" => match self.db.list_playlists() {
                Ok(list) => {
                    let items: Vec<Value> = list.iter().map(|p| json!({
                        "id": p.id, "name": p.name, "source": p.source,
                        "item_count": p.item_count, "created_at": p.created_at, "updated_at": p.updated_at,
                    })).collect();
                    ok(json!({"items": items}))
                }
                Err(e) => err("runtime_error", &e.to_string(), true),
            },
            "playlist.show" => {
                let sel = params
                    .get("playlist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
                match self.db.find_playlist(sel) {
                    Ok(Some(p)) => match self.db.playlist_items(p.id, limit) {
                        Ok(tracks) => {
                            let items: Vec<Value> = tracks.iter().map(Self::track_json).collect();
                            ok(json!({
                                "id": p.id, "name": p.name, "source": p.source, "items": items,
                            }))
                        }
                        Err(e) => err("runtime_error", &e.to_string(), true),
                    },
                    Ok(None) => err("not_found", "playlist not found", false),
                    Err(e) => err("runtime_error", &e.to_string(), true),
                }
            }
            "playlist.create" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if name.is_empty() {
                    err("invalid_argument", "playlist.create requires a name", false)
                } else if matches!(self.db.find_playlist(name), Ok(Some(_))) {
                    err(
                        "already_exists",
                        &format!("playlist already exists: {name}"),
                        false,
                    )
                } else {
                    match self.db.create_playlist(name, "local") {
                        Ok(id) => {
                            self.audit("playlist_create", name);
                            ok(json!({"id": id, "name": name}))
                        }
                        Err(e) => err("runtime_error", &e.to_string(), true),
                    }
                }
            }
            "playlist.add" => {
                let sel = params
                    .get("playlist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let input = params.get("input").and_then(|v| v.as_str()).unwrap_or("");
                match (self.db.find_playlist(sel), self.track_from_input(input)) {
                    (Ok(Some(p)), Ok(track)) => match self.db.playlist_add_track(p.id, &track) {
                        Ok(()) => {
                            self.audit("playlist_add", &format!("{sel}:{input}"));
                            ok(json!({"playlist_id": p.id, "track": Self::track_json(&track)}))
                        }
                        Err(e) => err("runtime_error", &e.to_string(), true),
                    },
                    (Ok(None), _) => err("not_found", "playlist not found", false),
                    (_, Err(f)) => f.to_envelope(),
                    (Err(e), _) => err("runtime_error", &e.to_string(), true),
                }
            }
            "playlist.rm-item" => {
                let sel = params
                    .get("playlist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let index = params.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                match self.db.find_playlist(sel) {
                    Ok(Some(p)) => {
                        if index < 1 {
                            err("invalid_argument", "index must be >= 1", false)
                        } else {
                            match self.db.playlist_rm_item(p.id, index - 1) {
                                Ok(true) => {
                                    self.audit("playlist_rm_item", &format!("{sel}:{index}"));
                                    ok(json!({"removed": true}))
                                }
                                Ok(false) => {
                                    err("not_found", "playlist item index out of range", false)
                                }
                                Err(e) => err("runtime_error", &e.to_string(), true),
                            }
                        }
                    }
                    Ok(None) => err("not_found", "playlist not found", false),
                    Err(e) => err("runtime_error", &e.to_string(), true),
                }
            }
            "playlist.rename" => {
                let sel = params
                    .get("playlist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let new_name = params
                    .get("new_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match self.db.find_playlist(sel) {
                    Ok(Some(p)) => match self.db.playlist_rename(p.id, new_name) {
                        Ok(()) => {
                            self.audit("playlist_rename", &format!("{sel}->{new_name}"));
                            ok(json!({"id": p.id, "name": new_name}))
                        }
                        Err(e) => err("runtime_error", &e.to_string(), true),
                    },
                    Ok(None) => err("not_found", "playlist not found", false),
                    Err(e) => err("runtime_error", &e.to_string(), true),
                }
            }
            "playlist.delete" => {
                let sel = params
                    .get("playlist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let confirm_val = params.get("confirm");
                let confirm_bool = confirm_val.and_then(|v| v.as_bool()).unwrap_or(false);
                let confirm_token = confirm_val.and_then(|v| v.as_str());
                match self.db.find_playlist(sel) {
                    Ok(Some(p)) => {
                        let confirmed = confirm_bool
                            || confirm_token.map(|t| {
                                matches!(self.db.proposal_status(t), Ok(Some(s)) if s == "pending")
                            }).unwrap_or(false);
                        if p.item_count > 0 && !confirmed {
                            self.proposal_counter += 1;
                            let token = format!("conf_{}_{}", now_unix(), self.proposal_counter);
                            let target = json!({"playlist_id": p.id, "name": p.name}).to_string();
                            let _ = self.db.proposal_insert(
                                &token,
                                "playlist_delete",
                                &target,
                                "deleting a non-empty playlist requires confirmation",
                            );
                            self.audit("playlist_delete_proposed", &format!("{sel} token={token}"));
                            self.emit("proposal_created", json!({"token": token, "action": "playlist_delete", "playlist_id": p.id}));
                            err(
                                "confirmation_required",
                                &format!("confirmation required for deleting non-empty playlist '{sel}'; retry with --confirm {token}"),
                                false,
                            )
                        } else {
                            if let Some(t) = confirm_token {
                                let _ = self.db.proposal_set_status(t, "applied");
                            }
                            match self.db.playlist_delete(p.id) {
                                Ok(()) => {
                                    self.audit("playlist_delete", sel);
                                    self.emit(
                                        "proposal_applied",
                                        json!({"action": "playlist_delete", "playlist_id": p.id}),
                                    );
                                    ok(json!({"deleted": true, "id": p.id}))
                                }
                                Err(e) => err("runtime_error", &e.to_string(), true),
                            }
                        }
                    }
                    Ok(None) => err("not_found", "playlist not found", false),
                    Err(e) => err("runtime_error", &e.to_string(), true),
                }
            }
            _ => err(
                "unknown_method",
                &format!("unknown method: {method}"),
                false,
            ),
        };
        // Touch activity on every handled request.
        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
        (resp, shutdown_after)
    }

    fn do_seek_abs(&mut self, target: f64) -> Value {
        let clamped = self.app.seek_clamped(target);
        if self.backend.has_source() {
            if let Err(m) = self.backend.seek(clamped) {
                return Fail::from_backend(m).to_envelope();
            }
        }
        self.app.position_secs = clamped;
        self.pending_next = None;
        self.prefetched_for = None;
        self.persist();
        self.emit(
            "progress",
            json!({
                "position_secs": clamped,
                "duration_secs": self.app.current_duration(),
                "state": self.app.state.as_str(),
                "current_item_id": self.app.current_item_id,
            }),
        );
        ok(json!({"position_secs": clamped}))
    }
}

trait ClonedTrack {
    fn cloned_track(&self) -> Option<Track>;
}
impl ClonedTrack for Option<&QueueItem> {
    fn cloned_track(&self) -> Option<Track> {
        self.map(|i| i.track.clone())
    }
}

fn completion_ratio(pos: f64, duration: Option<f64>) -> f64 {
    match duration {
        Some(d) if d > 0.0 => (pos / d).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

fn parse_on_off(v: Option<&Value>) -> Option<bool> {
    match v {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => Some(true),
            "off" | "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn track_from_input(input: &str) -> Result<Track, Fail> {
    let s = input.trim();
    // Local file (must exist to be treated as a path).
    let path = std::path::Path::new(s);
    if path.is_file() {
        let abs = if path.is_absolute() {
            s.to_string()
        } else {
            std::env::current_dir()
                .map(|d| d.join(path).to_string_lossy().into_owned())
                .unwrap_or_else(|_| s.to_string())
        };
        let duration = probe_duration_secs(&abs);
        return Ok(Track::local(&abs, duration));
    }
    if let Some(vid) = extract_video_id(s) {
        return Ok(Track::yt(&vid));
    }
    Err(Fail::new(
        "invalid_argument",
        format!(
            "unsupported input (expected a local file path, video id, or YouTube URL): {}",
            crate::redact::redact(s)
        ),
        false,
    ))
}

fn rss_for(daemon_pid: u32, decoder_pids: &[i32]) -> (i64, i64) {
    fn read_kb(pid: i32) -> i64 {
        if pid <= 0 {
            return 0;
        }
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output();
        match out {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<i64>()
                .unwrap_or(0),
            _ => 0,
        }
    }
    let daemon = read_kb(daemon_pid as i32);
    let decoder: i64 = decoder_pids.iter().map(|p| read_kb(*p)).sum();
    (daemon, decoder)
}

// ---------------------------------------------------------------------------
// Server / connection handling
// ---------------------------------------------------------------------------

fn touch(activity: &Arc<AtomicU64>) {
    activity.store(now_millis(), Ordering::Relaxed);
}

fn handle_conn(
    stream: UnixStream,
    req_tx: Sender<Msg>,
    hub: Hub,
    shutdown: Arc<AtomicBool>,
    activity: Arc<AtomicU64>,
) {
    let read_half = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = BufWriter::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => return,
        Ok(_) => {}
    }
    touch(&activity);
    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => {
            let resp = err("invalid_argument", &format!("bad request JSON: {e}"), false);
            let _ = writeln!(writer, "{resp}");
            let _ = writer.flush();
            return;
        }
    };
    let method = req
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    if method == "events.subscribe" {
        let id = hub.next_id.load(Ordering::Relaxed);
        hub.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel::<String>();
        hub.subs.lock().unwrap().insert(id, tx);
        let resp = ok(json!({"subscribed": true}));
        if writeln!(writer, "{resp}").is_err() || writer.flush().is_err() {
            hub.subs.lock().unwrap().remove(&id);
            return;
        }
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(ev_line) => {
                    touch(&activity);
                    if writeln!(writer, "{ev_line}").is_err() || writer.flush().is_err() {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if shutdown.load(Ordering::Relaxed) || hub.closed.load(Ordering::Relaxed) {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        hub.subs.lock().unwrap().remove(&id);
        return;
    }

    let (reply_tx, reply_rx) = channel::<Value>();
    if req_tx
        .send(Msg::Request {
            method: method.clone(),
            params,
            reply: reply_tx,
        })
        .is_err()
    {
        let resp = err("runtime_error", "daemon is shutting down", true);
        let _ = writeln!(writer, "{resp}");
        let _ = writer.flush();
        return;
    }
    let resp = match reply_rx.recv_timeout(Duration::from_secs(180)) {
        Ok(v) => v,
        Err(_) => err("runtime_error", "daemon did not reply in time", true),
    };
    let is_shutdown =
        method == "daemon.shutdown" && resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let _ = writeln!(writer, "{resp}");
    let _ = writer.flush();
    if is_shutdown {
        shutdown.store(true, Ordering::Relaxed);
    }
}

pub fn run_foreground(cfg: DaemonConfig) -> Result<(), String> {
    let paths = cfg.paths.clone();
    paths
        .ensure()
        .map_err(|e| format!("cannot create state dirs: {e}"))?;

    // Singleton lock (held for the daemon's whole life).
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock_path())
        .map_err(|e| format!("cannot open lock file: {e}"))?;
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err("daemon already running (lock held)".to_string());
        }
    }
    let _ = std::fs::remove_file(paths.socket_path());

    let db = Db::open(&paths.db_path()).map_err(|e| format!("cannot open db: {e}"))?;
    let (queue, row) = db
        .load_queue()
        .map_err(|e| format!("cannot load queue: {e}"))?;
    let app = state_from_row(&row, queue);

    let settings = AudioSettings {
        volume: app.volume,
        speed: app.speed,
        eq: app.eq,
        normalize: app.normalize,
        crossfade_secs: app.crossfade_secs,
    };
    let sink = cfg.audio_sink.to_ascii_lowercase();
    let backend: Box<dyn AudioBackend> = if sink == "null" {
        Box::new(NullAudioSink::new(settings))
    } else {
        Box::new(FfmpegCpalBackend::new(settings))
    };

    let listener =
        UnixListener::bind(paths.socket_path()).map_err(|e| format!("cannot bind socket: {e}"))?;
    std::fs::set_permissions(paths.socket_path(), std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot chmod socket: {e}"))?;
    listener.set_nonblocking(true).ok();

    crate::config::append_log(
        &paths,
        &format!("deckd started pid={} sink={}", std::process::id(), sink),
    );

    let hub = Hub::new();
    let shutdown = Arc::new(AtomicBool::new(false));
    let activity = Arc::new(AtomicU64::new(now_millis()));
    let (req_tx, req_rx) = channel::<Msg>();

    let reducer_paths = paths.clone();
    let reducer_hub = hub.clone();
    let reducer_shutdown = shutdown.clone();
    let reducer_activity = activity.clone();
    let idle_secs = cfg.idle_timeout_secs;
    let reducer_handle = std::thread::spawn(move || {
        let mut reducer = Reducer {
            db,
            app,
            backend,
            hub: reducer_hub,
            paths: reducer_paths,
            last_activity_ms: reducer_activity,
            idle_timeout_secs: idle_secs,
            pending_next: None,
            prefetched_for: None,
            last_progress: Instant::now(),
            proposal_counter: 0,
        };
        loop {
            match req_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Msg::Request {
                    method,
                    params,
                    reply,
                }) => {
                    let (resp, shutdown_after) = reducer.handle(&method, &params);
                    let _ = reply.send(resp);
                    if shutdown_after {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        break;
                    }
                    if reducer.tick() {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                Ok(Msg::Shutdown) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if reducer_shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    if reducer.tick() {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        reducer.backend.stop();
        reducer.persist();
    });

    // Accept loop (main thread).
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let tx = req_tx.clone();
                let h = hub.clone();
                let sd = shutdown.clone();
                let act = activity.clone();
                std::thread::spawn(move || handle_conn(stream, tx, h, sd, act));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    hub.closed.store(true, Ordering::Relaxed);
    drop(req_tx);
    let _ = reducer_handle.join();
    let _ = std::fs::remove_file(paths.socket_path());
    crate::config::append_log(&paths, "deckd stopped");
    // lock_file dropped here -> flock released.
    drop(lock_file);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_from_input_classifies() {
        let yt =
            track_from_input("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVMx").unwrap();
        assert_eq!(yt.source_id, "dQw4w9WgXcQ");
        assert_eq!(
            yt.source_url,
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        let bare = track_from_input("dQw4w9WgXcQ").unwrap();
        assert_eq!(bare.id, "yt:dQw4w9WgXcQ");
        std::fs::write("/tmp/deck-test-input.flac", b"fake").unwrap();
        let local = track_from_input("/tmp/deck-test-input.flac").unwrap();
        assert_eq!(local.source, "local");
        assert!(track_from_input("some random query words").is_err());
        assert!(track_from_input("https://music.youtube.com/playlist?list=PLxxxx").is_err());
    }
}
