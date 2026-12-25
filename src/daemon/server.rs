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
    EnrichedTrack(Track),
    ForYouCandidates(Vec<Track>),
    HomeResult {
        reply: Sender<Value>,
        result: Result<Vec<crate::ytmusic::home::HomeShelf>, crate::ytmusic::YtError>,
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
        let mut subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
        subs.retain(|_, tx| tx.send(line.clone()).is_ok());
    }
    fn subscriber_count(&self) -> usize {
        self.subs.lock().unwrap_or_else(|e| e.into_inner()).len()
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

enum NowPlayingUpdate {
    Metadata {
        title: String,
        artist: Option<String>,
        album: Option<String>,
        duration_secs: Option<u64>,
        cover_url: Option<String>,
    },
    Playback {
        playing: bool,
        pos_secs: Option<f64>,
    },
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
struct RunLoopHandle(*mut std::ffi::c_void);
#[cfg(target_os = "macos")]
unsafe impl Send for RunLoopHandle {}
#[cfg(target_os = "macos")]
unsafe impl Sync for RunLoopHandle {}

#[cfg(target_os = "macos")]
impl RunLoopHandle {
    fn current() -> Self {
        extern "C" {
            fn CFRunLoopGetCurrent() -> *mut std::ffi::c_void;
            fn CFRetain(cf: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        unsafe { RunLoopHandle(CFRetain(CFRunLoopGetCurrent())) }
    }
    fn stop(&self) {
        extern "C" {
            fn CFRunLoopStop(rl: *mut std::ffi::c_void);
            fn CFRunLoopWakeUp(rl: *mut std::ffi::c_void);
        }
        unsafe {
            CFRunLoopStop(self.0);
            CFRunLoopWakeUp(self.0);
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for RunLoopHandle {
    fn drop(&mut self) {
        extern "C" {
            fn CFRelease(cf: *mut std::ffi::c_void);
        }
        unsafe {
            if !self.0.is_null() {
                CFRelease(self.0);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn pump_macos_runloop(seconds: f64) {
    extern "C" {
        static kCFRunLoopDefaultMode: *const std::ffi::c_void;
        fn CFRunLoopRunInMode(
            mode: *const std::ffi::c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
    }
    unsafe {
        // return_after_source_handled=1 wakes immediately on media key / CFRunLoopStop
        // while keeping idle wakeups near 0/sec.
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 1);
    }
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
struct RunLoopHandle;
#[cfg(not(target_os = "macos"))]
impl RunLoopHandle {
    fn current() -> Self {
        RunLoopHandle
    }
    fn stop(&self) {}
}

#[cfg(not(target_os = "macos"))]
fn pump_macos_runloop(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds.max(0.01)));
}

#[derive(Clone)]
struct NowPlayingSender {
    tx: Sender<NowPlayingUpdate>,
    rl: RunLoopHandle,
}
impl NowPlayingSender {
    fn send(&self, upd: NowPlayingUpdate) {
        let _ = self.tx.send(upd);
        self.rl.stop();
    }
}

struct PrefetchDone {
    for_item_id: i64,
    next_item_id: i64,
    video_id: String,
    source: String,
    duration: Option<f64>,
}

struct PendingLoad {
    gen: u64,
    item: QueueItem,
    pos: f64,
    max_attempts: usize,
    attempts: usize,
    rx: std::sync::mpsc::Receiver<Result<String, Fail>>,
    reply: Option<Sender<Value>>,
    /// If true, resolve failure advances to next candidate automatically.
    chain_skip: bool,
    /// Preserve `current_retried = true` when this load is a RetryOnce attempt.
    is_retry: bool,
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
    prefetch_rx: Option<std::sync::mpsc::Receiver<Option<PrefetchDone>>>,
    pending_load: Option<PendingLoad>,
    load_gen: u64,
    autoplay_gen: Arc<AtomicU64>,
    last_progress: Instant,
    yt: Arc<crate::ytmusic::InnerTubeClient>,
    active_radio_seed: Option<String>,
    active_mood: Option<String>,
    taste_session_id: Option<i64>,
    np_tx: NowPlayingSender,
    req_tx: Sender<Msg>,
    enrich_in_flight: Vec<String>,
    last_for_you_fetch_at: i64,
    last_rpc_latency_us: u64,
    last_load_to_play_ms: Option<u64>,
    load_started_at: Option<Instant>,
    prefetch_hits: u64,
    prefetch_misses: u64,
    audio_cache_hits: u64,
}

impl Reducer {
    fn persist(&mut self) {
        if let Err(e) = self.db.save_queue_with_context(
            &self.app,
            self.active_radio_seed.as_deref(),
            self.active_mood.as_deref(),
        ) {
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
        let daemon_fp_kb = phys_footprint_kb(std::process::id());
        let (cache_files, cache_bytes) = crate::player::audio_cache::stats(&self.paths);
        let env = self.backend.envelope();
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
            "audio_bands": env.bands,
            "audio_active": env.active,
            "pid": std::process::id(),
            "rss_kb": daemon_kb,
            "daemon_rss_kb": daemon_kb,
            "daemon_phys_footprint_kb": daemon_fp_kb,
            "decoder_rss_kb": decoder_kb,
            "decoder_pids": self.backend.child_pids(),
            "audio_sink": std::env::var("ODE_AUDIO_SINK").unwrap_or_else(|_| "coreaudio".to_string()),
            "subscribers": self.hub.subscriber_count(),
            "active_radio_seed": self.active_radio_seed,
            "active_mood": self.active_mood,
            "metrics": {
                "last_rpc_latency_us": self.last_rpc_latency_us,
                "last_load_to_play_ms": self.last_load_to_play_ms,
                "prefetch_hits": self.prefetch_hits,
                "prefetch_misses": self.prefetch_misses,
                "audio_cache_hits": self.audio_cache_hits,
                "audio_cache_files": cache_files,
                "audio_cache_bytes": cache_bytes,
            },
        })
    }

    fn emit_state(&self) {
        self.emit("state_changed", self.status_data());
    }

    fn emit_queue_updated(&self) {
        let items_json: Vec<Value> = self
            .app
            .queue
            .iter()
            .take(200)
            .map(Self::item_json)
            .collect();
        self.emit(
            "queue_updated",
            json!({
                "items": items_json,
                "total": self.app.queue.len(),
                "current_item_id": self.app.current_item_id,
                "shuffle": self.app.shuffle,
            }),
        );
    }

    fn finish_history(&mut self, ratio: f64, skipped: bool) {
        let clamped = ratio.clamp(0.0, 1.0);
        if let Some(hid) = self.app.current_history_id.take() {
            let _ = self.db.history_finish(hid, clamped, skipped);
        }
        if let Some(item) = self.app.current_item().cloned_track() {
            let pos = self.app.position_secs;
            let signal = if skipped && pos < 15.0 {
                crate::taste::SignalKind::EarlySkip
            } else if skipped {
                crate::taste::SignalKind::MidSkip
            } else if clamped >= 0.80 {
                crate::taste::SignalKind::Complete
            } else {
                crate::taste::SignalKind::MidSkip
            };
            let ev = crate::taste::TasteEvent {
                track_id: item.id.clone(),
                artist: item.artist.clone(),
                album: item.album.clone(),
                signal,
                completion_ratio: Some(clamped),
                dwell_secs: Some(pos),
                mood_tag: self.active_mood.clone(),
                session_id: self.taste_session_id,
                ts: crate::types::now_unix(),
            };
            if let Ok(outcome) = crate::taste::record_event(self.db.conn(), &ev) {
                self.taste_session_id = Some(outcome.session_id);
            }
        }
    }

    fn load_local_candidates(&self, limit: usize) -> Vec<crate::taste::Candidate> {
        let mut stmt = match self.db.conn().prepare(
            "SELECT id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at
             FROM tracks
             ORDER BY updated_at DESC
             LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map([limit as i64], |r| {
            Ok(Track {
                id: r.get(0)?,
                source: r.get(1)?,
                source_id: r.get(2)?,
                source_url: r.get(3)?,
                title: r.get(4)?,
                artist: r.get(5)?,
                album: r.get(6)?,
                duration_secs: r.get(7)?,
                artwork_url: r.get(8)?,
                music_video_type: r.get(9)?,
                updated_at: r.get(10)?,
            })
        }) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        rows.filter_map(|r| r.ok())
            .map(|track| crate::taste::Candidate {
                track,
                mood_tag: None,
                seed_origin: Some("local".to_string()),
            })
            .collect()
    }

    /// Pick a YouTube Music seed for background recommendation expansion.
    ///
    /// `Track::yt` and all InnerTube parsers use `youtube_music` as the source
    /// value. Keep this predicate centralized so legacy short-source-name
    /// checks cannot silently disable the refresh path again.
    fn select_for_you_seed(
        current: Option<&Track>,
        candidates: &[crate::taste::Candidate],
    ) -> Option<String> {
        current
            .filter(|track| track.is_youtube_music())
            .map(|track| track.source_id.clone())
            .or_else(|| {
                candidates
                    .iter()
                    .find(|candidate| candidate.track.is_youtube_music())
                    .map(|candidate| candidate.track.source_id.clone())
            })
    }

    fn start_history(&mut self) {
        if let Some(item) = self.app.current_item().cloned_track() {
            if let Ok(hid) = self.db.history_start(&item.id, "agent") {
                self.app.current_history_id = Some(hid);
            }
        }
    }

    /// Cancel any in-flight background resolve (e.g., user hit pause/stop/skip).
    fn cancel_pending_load(&mut self, reason: &str) {
        self.load_gen = self.load_gen.wrapping_add(1);
        self.autoplay_gen.fetch_add(1, Ordering::Relaxed);
        if let Some(mut pl) = self.pending_load.take() {
            if let Some(tx) = pl.reply.take() {
                let _ = tx.send(err("cancelled", reason, false));
            }
        }
    }

    /// Finish loading a resolved stream URL on the reducer thread (fast: spawns decoder).
    fn finish_load_item(&mut self, item: &QueueItem, source: &str, pos: f64) -> Result<(), Fail> {
        let duration = item.track.duration_secs.map(|d| d as f64);
        self.app.set_current(Some(item.item_id), pos);
        if source.starts_with("http://") || source.starts_with("https://") {
            crate::player::opus_native::register_cache_target(
                source,
                &self.paths,
                &item.track.source_id,
            );
        }
        self.backend
            .load(source, pos, duration)
            .map_err(Fail::from_backend)?;
        self.backend.play().map_err(Fail::from_backend)?;
        self.app.state = PlayState::Playing;
        self.autoplay_gen.fetch_add(1, Ordering::Relaxed);
        self.app.position_secs = pos;
        self.pending_next = None;
        self.prefetched_for = None;
        self.np_tx.send(NowPlayingUpdate::Metadata {
            title: item.track.title.clone(),
            artist: item.track.artist.clone(),
            album: item.track.album.clone(),
            duration_secs: item.track.duration_secs.map(|d| d.max(0) as u64),
            cover_url: item.track.artwork_url.clone(),
        });
        self.np_tx.send(NowPlayingUpdate::Playback {
            playing: true,
            pos_secs: Some(pos),
        });
        self.start_history();
        crate::config::append_log(
            &self.paths,
            &format!(
                "track_started item={} track={} title={} pos={:.1}",
                item.item_id, item.track.source_id, item.track.title, pos
            ),
        );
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

    /// Begin loading queue index `idx` at `pos` WITHOUT blocking the reducer on `yt-dlp`.
    /// If already local or cached, finishes synchronously and answers `reply` immediately.
    fn begin_load_at(
        &mut self,
        idx: usize,
        pos: f64,
        attempts: usize,
        max_attempts: usize,
        reply: Option<Sender<Value>>,
        chain_skip: bool,
    ) {
        self.begin_load_at_inner(idx, pos, attempts, max_attempts, reply, chain_skip, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_load_at_inner(
        &mut self,
        idx: usize,
        pos: f64,
        attempts: usize,
        max_attempts: usize,
        reply: Option<Sender<Value>>,
        chain_skip: bool,
        is_retry: bool,
    ) {
        let item = match self.app.queue.get(idx) {
            Some(i) => i.clone(),
            None => {
                if let Some(tx) = reply {
                    let _ = tx.send(err("not_found", "queue index out of range", false));
                }
                return;
            }
        };
        // Fast path: local file, disk LRU audio cache, or RAM-cached URL finishes synchronously (<10 ms).
        let fast_source = if item.track.is_local() {
            let path = item.track.source_url.clone();
            if std::path::Path::new(&path).is_file() {
                Some(Ok(path))
            } else {
                Some(Err(Fail::new(
                    "not_found",
                    format!("local file not found: {path}"),
                    false,
                )))
            }
        } else if let Some(cached_path) =
            crate::player::audio_cache::lookup(&self.paths, &item.track.source_id)
        {
            self.audio_cache_hits = self.audio_cache_hits.saturating_add(1);
            Some(Ok(cached_path.to_string_lossy().to_string()))
        } else {
            self.yt
                .resolve_stream_fast(&item.track.source_id)
                .map(|(u, _)| Ok(u))
        };
        self.load_started_at = Some(Instant::now());

        if let Some(res) = fast_source {
            match res.and_then(|src| self.finish_load_item(&item, &src, pos)) {
                Ok(()) => {
                    if let Some(t0) = self.load_started_at.take() {
                        self.last_load_to_play_ms = Some(t0.elapsed().as_millis() as u64);
                    }
                    if is_retry {
                        self.app.current_retried = true;
                    }
                    if let Some(tx) = reply {
                        let _ = tx.send(ok(self.status_data()));
                    }
                }
                Err(f) => {
                    self.handle_load_failure(item, f, attempts, max_attempts, reply, chain_skip)
                }
            }
            return;
        }

        // Cold path: stop any prior ended/playing decoder immediately so tick()
        // cannot fire a stale EOF cascade while resolving via yt-dlp on a
        // background thread (keeps pause/vol/seek/status/F8 instant!).
        self.cancel_pending_load("superseded by newer track request");
        self.backend.stop();
        self.app.set_current(Some(item.item_id), pos);
        if is_retry {
            self.app.current_retried = true;
        }
        let gen = self.load_gen;
        let canonical = item.track.source_url.clone();
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("ode-resolve".to_string())
            .spawn(move || {
                let res = resolve_stream_url(&canonical).map_err(Fail::from_resolve);
                let _ = tx.send(res);
            })
            .ok();
        self.pending_load = Some(PendingLoad {
            gen,
            item,
            pos,
            max_attempts,
            attempts,
            rx,
            reply,
            chain_skip,
            is_retry,
        });
    }

    fn handle_load_failure(
        &mut self,
        item: QueueItem,
        f: Fail,
        attempts: usize,
        max_attempts: usize,
        reply: Option<Sender<Value>>,
        chain_skip: bool,
    ) {
        crate::config::append_log(
            &self.paths,
            &format!(
                "load_failed item={} track={} code={} attempt={}/{} msg={}",
                item.item_id,
                item.track.source_id,
                f.code,
                attempts + 1,
                max_attempts.min(3),
                crate::redact::redact(&f.message)
            ),
        );
        self.app.set_current(Some(item.item_id), 0.0);
        self.emit(
            "error",
            json!({
                "code": f.code,
                "message": f.message,
                "retryable": f.retryable,
                "item_id": item.item_id,
            }),
        );
        // Stop after 3 consecutive failures so a blocked network never burns through the whole queue.
        let cap = max_attempts.min(3);
        if !chain_skip
            || self.app.queue.len() <= 1
            || f.code == "missing_binary"
            || attempts + 1 >= cap
        {
            self.app.state = PlayState::Paused;
            self.persist();
            self.emit_state();
            if let Some(tx) = reply {
                let _ = tx.send(f.to_envelope());
            }
            return;
        }
        match self.app.candidate_after_error() {
            Some(next) => {
                self.begin_load_at(next, 0.0, attempts + 1, max_attempts, reply, true);
            }
            None => {
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.persist();
                self.emit_state();
                if let Some(tx) = reply {
                    let _ = tx.send(f.to_envelope());
                }
            }
        }
    }

    fn poll_pending_load(&mut self) {
        let Some(pl) = self.pending_load.as_ref() else {
            return;
        };
        let res = match pl.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(Fail::new(
                "resolve_failed",
                "resolver thread exited unexpectedly".to_string(),
                true,
            )),
        };
        let pl = self.pending_load.take().unwrap();
        if pl.gen != self.load_gen {
            if let Some(tx) = pl.reply {
                let _ = tx.send(err("cancelled", "superseded by newer request", false));
            }
            return;
        }
        match res {
            Ok(source) => {
                if !pl.item.track.is_local() {
                    self.yt
                        .cache_stream_url(&pl.item.track.source_id, source.clone());
                }
                match self.finish_load_item(&pl.item, &source, pl.pos) {
                    Ok(()) => {
                        if pl.is_retry {
                            self.app.current_retried = true;
                        }
                        if let Some(tx) = pl.reply {
                            let _ = tx.send(ok(self.status_data()));
                        }
                    }
                    Err(f) => self.handle_load_failure(
                        pl.item,
                        f,
                        pl.attempts,
                        pl.max_attempts,
                        pl.reply,
                        pl.chain_skip,
                    ),
                }
            }
            Err(f) => self.handle_load_failure(
                pl.item,
                f,
                pl.attempts,
                pl.max_attempts,
                pl.reply,
                pl.chain_skip,
            ),
        }
    }

    fn handle_eof(&mut self) {
        let last_yt_seed = self
            .app
            .current_item()
            .filter(|c| !c.track.is_local())
            .map(|c| c.track.source_id.clone());
        if let Some(cur) = self.app.current_item() {
            crate::config::append_log(
                &self.paths,
                &format!(
                    "eof item={} track={} pos={:.1} dur={:?}",
                    cur.item_id,
                    cur.track.source_id,
                    self.app.position_secs,
                    cur.track.duration_secs
                ),
            );
        }
        self.finish_history(1.0, false);
        match self.app.advance_after_eof() {
            Some(idx) => {
                let max = self.app.queue.len().max(1);
                self.begin_load_at(idx, 0.0, 0, max, None, true);
            }
            None => {
                let autoplay = std::env::var("ODE_AUTOPLAY")
                    .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                if autoplay {
                    if let Some(seed_id) = last_yt_seed {
                        crate::config::append_log(
                            &self.paths,
                            &format!("autoplay_radio seed={seed_id} queue_end=true"),
                        );
                        // Stop ended backend immediately so tick() won't re-fire handle_eof
                        // while the background radio request fetches similar tracks.
                        self.backend.stop();
                        self.app.state = PlayState::Paused;
                        self.app.position_secs = 0.0;
                        self.persist();
                        self.emit_state();
                        let gen_snapshot = self.autoplay_gen.load(Ordering::Relaxed);
                        let gen_ref = self.autoplay_gen.clone();
                        // Non-blocking: fetch similar YT Music tracks and resume cleanly.
                        let tx = self.req_tx.clone();
                        let paths_log = self.paths.clone();
                        std::thread::Builder::new()
                            .name("ode-autoplay".to_string())
                            .spawn(move || {
                                let (rtx, rrx) = channel();
                                let _ = tx.send(Msg::Request {
                                    method: "radio".to_string(),
                                    params: json!({ "id": seed_id, "count": 12 }),
                                    reply: rtx,
                                });
                                if let Ok(v) = rrx.recv_timeout(Duration::from_secs(20)) {
                                    // Abort if user started another track or paused/stopped during fetch.
                                    if gen_ref.load(Ordering::Relaxed) != gen_snapshot {
                                        crate::config::append_log(
                                            &paths_log,
                                            "autoplay_aborted: user changed playback state",
                                        );
                                        return;
                                    }
                                    if v.get("ok").and_then(Value::as_bool) == Some(true)
                                        && v.pointer("/data/added")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0)
                                            > 0
                                    {
                                        let (ntx, _) = channel();
                                        let _ = tx.send(Msg::Request {
                                            method: "next".to_string(),
                                            params: json!({}),
                                            reply: ntx,
                                        });
                                    } else {
                                        crate::config::append_log(
                                            &paths_log,
                                            &format!(
                                                "autoplay_empty seed={seed_id} resp_ok={:?}",
                                                v.get("ok")
                                            ),
                                        );
                                    }
                                } else {
                                    crate::config::append_log(
                                        &paths_log,
                                        &format!("autoplay_timeout seed={seed_id}"),
                                    );
                                }
                            })
                            .ok();
                        return;
                    }
                }
                crate::config::append_log(&self.paths, "queue_end: stopping playback");
                self.backend.stop();
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.np_tx.send(NowPlayingUpdate::Playback {
                    playing: false,
                    pos_secs: Some(0.0),
                });
                self.persist();
                self.emit_state();
            }
        }
    }

    fn handle_playback_error(&mut self, message: String) {
        crate::config::append_log(
            &self.paths,
            &format!(
                "playback_error item={:?} pos={:.1} msg={}",
                self.app.current_item_id,
                self.app.position_secs,
                crate::redact::redact(&message)
            ),
        );
        self.emit("error", json!({
            "code": "playback_error", "message": crate::redact::redact(&message), "retryable": false,
            "item_id": self.app.current_item_id,
        }));
        match self.app.on_playback_error() {
            ErrorAction::RetryOnce => {
                // Evict stale/403 signed URL so the retry resolves a fresh stream.
                if let Some(cur) = self.app.current_item() {
                    if !cur.track.is_local() {
                        self.yt.invalidate_stream_url(&cur.track.source_id);
                    }
                }
                let idx = self.app.current_index();
                let pos = self.app.position_secs;
                if let Some(idx) = idx {
                    let max = self.app.queue.len().max(1);
                    self.begin_load_at_inner(idx, pos, 0, max, None, true, true);
                }
            }
            ErrorAction::Skip => {
                if let Some(cur) = self.app.current_item() {
                    if !cur.track.is_local() {
                        self.yt.invalidate_stream_url(&cur.track.source_id);
                    }
                }
                self.skip_after_error();
            }
        }
    }

    fn skip_after_error(&mut self) {
        self.finish_history(0.0, true);
        match self.app.candidate_after_error() {
            Some(idx) => {
                let max = self.app.queue.len().max(1);
                self.begin_load_at(idx, 0.0, 0, max, None, true);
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
        // First harvest any completed background prefetch (non-blocking!).
        let done = if let Some(rx) = &self.prefetch_rx {
            match rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.prefetch_rx = None;
                    return;
                }
            }
        } else {
            None
        };
        if let Some(res) = done {
            self.prefetch_rx = None;
            if let Some(pf) = res {
                // Only attach if the current track hasn't changed while resolving.
                if self.app.current_item_id == Some(pf.for_item_id) {
                    if !pf.video_id.is_empty() {
                        self.yt.cache_stream_url(&pf.video_id, pf.source.clone());
                        crate::player::opus_native::register_cache_target(
                            &pf.source,
                            &self.paths,
                            &pf.video_id,
                        );
                    }
                    if self.backend.load_next(&pf.source, pf.duration).is_ok() {
                        self.pending_next = Some(PendingNext {
                            item_id: pf.next_item_id,
                        });
                        self.prefetch_hits = self.prefetch_hits.saturating_add(1);
                    } else {
                        self.prefetch_misses = self.prefetch_misses.saturating_add(1);
                    }
                }
            } else {
                self.prefetch_misses = self.prefetch_misses.saturating_add(1);
            }
            return;
        }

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
        let candidate_idx = self.app.plan_next_index(now_millis() ^ 0x9e37_u64);
        let candidate_idx = match candidate_idx {
            Some(i) => i,
            None => {
                self.prefetched_for = Some(cur_id);
                return;
            }
        };
        let item = self.app.queue[candidate_idx].clone();
        self.prefetched_for = Some(cur_id);
        let dur = item.track.duration_secs.map(|d| d as f64);

        // Local file, LRU disk audio cache, or RAM-cached stream URL: attach immediately.
        if item.track.is_local() {
            let path = item.track.source_url.clone();
            if std::path::Path::new(&path).is_file() && self.backend.load_next(&path, dur).is_ok() {
                self.pending_next = Some(PendingNext {
                    item_id: item.item_id,
                });
                self.prefetch_hits = self.prefetch_hits.saturating_add(1);
            }
            return;
        }
        if let Some(cached_path) =
            crate::player::audio_cache::lookup(&self.paths, &item.track.source_id)
        {
            let p = cached_path.to_string_lossy().to_string();
            if self.backend.load_next(&p, dur).is_ok() {
                self.pending_next = Some(PendingNext {
                    item_id: item.item_id,
                });
                self.prefetch_hits = self.prefetch_hits.saturating_add(1);
                self.audio_cache_hits = self.audio_cache_hits.saturating_add(1);
            }
            return;
        }
        if let Some((cached, _)) = self.yt.resolve_stream_fast(&item.track.source_id) {
            if self.backend.load_next(&cached, dur).is_ok() {
                self.pending_next = Some(PendingNext {
                    item_id: item.item_id,
                });
                self.prefetch_hits = self.prefetch_hits.saturating_add(1);
            }
            return;
        }

        // Resolve via yt-dlp on a background thread (with 1 retry on transient error)
        // so pause/vol/seek/F8 NEVER stall!
        let (tx, rx) = channel();
        let canonical = item.track.source_url.clone();
        let vid = item.track.source_id.clone();
        let next_item_id = item.item_id;
        let paths_pf = self.paths.clone();
        std::thread::Builder::new()
            .name("ode-prefetch".to_string())
            .spawn(move || {
                let mut out = None;
                for attempt in 0..2 {
                    if attempt > 0 {
                        std::thread::sleep(Duration::from_millis(350));
                    }
                    match resolve_stream_url(&canonical) {
                        Ok(source) => {
                            out = Some(PrefetchDone {
                                for_item_id: cur_id,
                                next_item_id,
                                video_id: vid.clone(),
                                source,
                                duration: dur,
                            });
                            break;
                        }
                        Err(e) => {
                            crate::config::append_log(
                                &paths_pf,
                                &format!(
                                    "prefetch_failed attempt={}/2 item={next_item_id} track={vid} code={} msg={}",
                                    attempt + 1,
                                    e.code(),
                                    e.message()
                                ),
                            );
                            if !e.retryable() {
                                break;
                            }
                        }
                    }
                }
                let _ = tx.send(out);
            })
            .ok();
        self.prefetch_rx = Some(rx);
    }

    /// Returns true when the daemon should shut down (idle timeout).
    fn tick(&mut self) -> bool {
        // Harvest any completed non-blocking track resolve first.
        self.poll_pending_load();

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
            if self.pending_load.is_none() {
                self.app.position_secs = self.backend.position_secs();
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
                        self.np_tx.send(NowPlayingUpdate::Metadata {
                            title: item.track.title.clone(),
                            artist: item.track.artist.clone(),
                            album: item.track.album.clone(),
                            duration_secs: item.track.duration_secs.map(|d| d.max(0) as u64),
                            cover_url: item.track.artwork_url.clone(),
                        });
                        self.np_tx.send(NowPlayingUpdate::Playback {
                            playing: true,
                            pos_secs: Some(0.0),
                        });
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
                } else if let Some(msg) = self.backend.take_error() {
                    self.handle_playback_error(msg);
                } else if self.backend.is_ended() {
                    self.handle_eof();
                } else {
                    self.maybe_prefetch();
                }
            }

            if self.hub.subscriber_count() > 0
                && self.last_progress.elapsed() >= Duration::from_millis(400)
            {
                self.last_progress = Instant::now();
                let env = self.backend.envelope();
                self.emit(
                    "progress",
                    json!({
                        "position_secs": self.backend.position_secs(),
                        "duration_secs": self.app.current_duration(),
                        "state": self.app.state.as_str(),
                        "current_item_id": self.app.current_item_id,
                        "audio_bands": env.bands,
                        "audio_active": env.active,
                    }),
                );
            }
            return false;
        }

        // Not playing: idle auto-exit when nobody is attached.
        if self.pending_load.is_some() {
            return false;
        }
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

    fn maybe_enrich_track(&mut self, track: &Track) {
        if track.is_local() {
            return;
        }
        // Only enrich bare stub tracks (e.g. from `ode play <id|url>`).
        let is_bare = track.title == track.source_id && track.artist.is_none();
        if !is_bare
            || self
                .enrich_in_flight
                .iter()
                .any(|id| id == &track.source_id)
        {
            return;
        }
        let vid = track.source_id.clone();
        self.enrich_in_flight.push(vid.clone());
        let tx = self.req_tx.clone();
        // Metadata enrichment is also a YouTube Music read: keep the daemon's
        // cookie auth, limiter, circuit breaker, and URL cache in the worker.
        let yt = self.yt.clone();
        std::thread::Builder::new()
            .name("ode-enrich".to_string())
            .spawn(move || {
                if let Ok(enriched) = yt.fetch_track_metadata(&vid) {
                    crate::ytmusic::release_unused_heap();
                    let _ = tx.send(Msg::EnrichedTrack(enriched));
                } else {
                    crate::ytmusic::release_unused_heap();
                }
            })
            .ok();
    }

    fn apply_enriched_track(&mut self, enriched: Track) {
        self.enrich_in_flight.retain(|id| id != &enriched.source_id);
        let _ = self.db.upsert_track(&enriched);
        let mut touched = false;
        let mut touched_current = false;
        for item in &mut self.app.queue {
            if item.track.source_id == enriched.source_id {
                item.track = enriched.clone();
                touched = true;
                if self.app.current_item_id == Some(item.item_id) {
                    touched_current = true;
                }
            }
        }
        if touched {
            self.persist();
            self.emit_queue_updated();
        }
        if touched_current {
            self.np_tx.send(NowPlayingUpdate::Metadata {
                title: enriched.title.clone(),
                artist: enriched.artist.clone(),
                album: enriched.album.clone(),
                duration_secs: enriched.duration_secs.map(|d| d.max(0) as u64),
                cover_url: enriched.artwork_url.clone(),
            });
            self.emit(
                "track_changed",
                json!({
                    "item_id": self.app.current_item_id,
                    "track": Self::track_json(&enriched),
                    "position_secs": self.current_position(),
                }),
            );
            self.emit_state();
        }
    }

    fn track_from_input(&self, input: &str) -> Result<Track, Fail> {
        track_from_input(input)
    }

    /// Resolve URL/ID/local file directly, OR fall back to `kew`-style top ATV song search.
    fn resolve_input_or_query(&self, input: &str) -> Result<Track, Fail> {
        let trimmed = input.trim();
        if let Ok(t) = self.track_from_input(trimmed) {
            return Ok(t);
        }
        // Reject bare playlist URLs explicitly instead of searching for URL text.
        if trimmed.contains("http://") || trimmed.contains("https://") || trimmed.contains("list=")
        {
            return Err(Fail::new(
                "invalid_argument",
                format!(
                    "unsupported URL (expected a video URL, video id, local path, or search query): {}",
                    crate::redact::redact(trimmed)
                ),
                false,
            ));
        }
        if trimmed.is_empty() {
            return Err(Fail::new(
                "invalid_argument",
                "empty track input".to_string(),
                false,
            ));
        }
        let hits = self
            .yt
            .search_songs(trimmed, 5)
            .map_err(|e| Fail::new(e.code(), e.message(), e.retryable()))?;
        hits.iter()
            .find(|t| t.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV"))
            .or_else(|| hits.first())
            .cloned()
            .ok_or_else(|| Fail::new("not_found", format!("no song found for '{trimmed}'"), false))
    }

    fn do_pause(&mut self) -> Value {
        self.cancel_pending_load("paused");
        if self.app.state == PlayState::Playing {
            self.app.position_secs = self.backend.position_secs();
            self.backend.pause();
        }
        self.app.state = if self.app.current_item_id.is_some() {
            PlayState::Paused
        } else {
            PlayState::Stopped
        };
        self.np_tx.send(NowPlayingUpdate::Playback {
            playing: false,
            pos_secs: Some(self.app.position_secs),
        });
        self.persist();
        self.emit_state();
        ok(self.status_data())
    }

    fn do_resume(&mut self, reply: Sender<Value>) -> Option<Value> {
        if self.app.state == PlayState::Playing {
            return Some(ok(self.status_data()));
        }
        let idx = match self.app.current_index() {
            Some(i) => i,
            None => {
                if self.app.queue.is_empty() {
                    return Some(err("not_found", "queue is empty", false));
                }
                0
            }
        };
        if self.backend.has_source() {
            match self.backend.resume() {
                Ok(()) => {
                    self.app.state = PlayState::Playing;
                    self.np_tx.send(NowPlayingUpdate::Playback {
                        playing: true,
                        pos_secs: Some(self.app.position_secs),
                    });
                    self.persist();
                    self.emit_state();
                    Some(ok(self.status_data()))
                }
                Err(m) => Some(Fail::from_backend(m).to_envelope()),
            }
        } else {
            let pos = self.app.position_secs;
            let max = self.app.queue.len().max(1);
            self.begin_load_at(idx, pos, 0, max, Some(reply), true);
            None
        }
    }

    fn handle(
        &mut self,
        method: &str,
        params: &Value,
        reply: Sender<Value>,
    ) -> (Option<Value>, bool) {
        let mut shutdown_after = false;
        let _ = &reply;
        let actor = params
            .get("actor")
            .and_then(|v| v.as_str())
            .unwrap_or("agent");
        let is_human = actor == "human";
        if is_human
            && matches!(
                method,
                "play"
                    | "pause"
                    | "resume"
                    | "toggle"
                    | "stop"
                    | "next"
                    | "prev"
                    | "seek"
                    | "queue.rm"
                    | "queue_rm"
                    | "queue.mv"
                    | "queue_mv"
                    | "queue.clear"
                    | "queue_clear"
            )
        {
            self.emit(
                "human_override",
                json!({ "method": method, "actor": actor }),
            );
        }
        let norm_method = match method {
            "queue_ls" => "queue.ls",
            "queue_add" => "queue.add",
            "queue_rm" => "queue.rm",
            "queue_mv" => "queue.mv",
            "queue_clear" => "queue.clear",
            "queue_shuffle" => "queue.shuffle",
            "queue_repeat" => "queue.repeat",
            "queue_save" => "queue.save",
            "yt_apply" => "yt.apply",
            "yt_reject" => "yt.reject",
            "import_spotify" => "import.spotify",
            "events" => "events.subscribe",
            other => other,
        };
        let resp: Value = match norm_method {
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
            _ => {
                let handled = self
                    .handle_playback(norm_method, params, &reply)
                    .or_else(|| self.handle_queue(norm_method, params))
                    .or_else(|| self.handle_playlist(norm_method, params))
                    .or_else(|| self.handle_discovery(norm_method, params, &reply))
                    .or_else(|| self.handle_taste(norm_method, params, actor))
                    .or_else(|| self.handle_meta_yt_safety(norm_method, params, actor));
                match handled {
                    Some(Some(v)) => v,
                    Some(None) => {
                        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                        return (None, false);
                    }
                    None => err(
                        "unknown_method",
                        &format!("unknown method: {method}"),
                        false,
                    ),
                }
            }
        };
        // Touch activity on every handled request.
        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
        (Some(resp), shutdown_after)
    }

    fn handle_playback(
        &mut self,
        method: &str,
        params: &Value,
        reply: &Sender<Value>,
    ) -> Option<Option<Value>> {
        let reply = reply.clone();
        let resp = match method {
            "play" => {
                let input = params.get("input").and_then(|v| v.as_str());
                match input {
                    None => match self.do_resume(reply) {
                        Some(v) => v,
                        None => {
                            self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                            return Some(None);
                        }
                    },
                    Some(inp) => match self.resolve_input_or_query(inp) {
                        Ok(track) => {
                            let replace_queue = params
                                .get("replace_queue")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let _ = self.db.upsert_track(&track);
                            self.maybe_enrich_track(&track);
                            self.finish_history(0.0, true);
                            if replace_queue {
                                self.app.clear(false);
                                self.app.repeat = RepeatMode::Off;
                            }
                            let _item = self.app.add_item(track, "agent", false);
                            self.audit("play", &format!("input={}", crate::redact::redact(inp)));
                            self.persist();
                            self.emit_queue_updated();
                            let idx = self.app.queue.len() - 1;
                            let max = self.app.queue.len().max(1);
                            // Explicit user play: never silently skip to a different track on failure.
                            self.begin_load_at(idx, 0.0, 0, max, Some(reply), false);
                            self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                            return Some(None);
                        }
                        Err(f) => f.to_envelope(),
                    },
                }
            }
            "pause" => self.do_pause(),
            "resume" => match self.do_resume(reply) {
                Some(v) => v,
                None => {
                    self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                    return Some(None);
                }
            },
            "toggle" => {
                if self.app.state == PlayState::Playing {
                    self.do_pause()
                } else if self.pending_load.is_some() {
                    // Toggling while a track is still resolving cancels the load cleanly instead of
                    // superseding itself with a duplicate resolve request.
                    self.cancel_pending_load("paused");
                    self.app.state = PlayState::Paused;
                    self.emit_state();
                    ok(self.status_data())
                } else {
                    match self.do_resume(reply) {
                        Some(v) => v,
                        None => {
                            self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                            return Some(None);
                        }
                    }
                }
            }
            "stop" => {
                self.cancel_pending_load("stopped");
                let ratio = completion_ratio(self.app.position_secs, self.app.current_duration());
                self.finish_history(ratio, ratio < 0.95);
                self.backend.stop();
                self.app.state = PlayState::Stopped;
                self.app.position_secs = 0.0;
                self.np_tx.send(NowPlayingUpdate::Playback {
                    playing: false,
                    pos_secs: Some(0.0),
                });
                self.persist();
                self.emit_state();
                ok(self.status_data())
            }
            "queue.jump" => {
                let sel = params
                    .get("item_id")
                    .and_then(|v| v.as_i64())
                    .or_else(|| params.get("index").and_then(|v| v.as_i64()));
                let idx = sel.and_then(|id| {
                    self.app
                        .queue
                        .iter()
                        .position(|q| q.item_id == id)
                        .or_else(|| {
                            if id >= 1 && (id as usize) <= self.app.queue.len() {
                                Some((id - 1) as usize)
                            } else {
                                None
                            }
                        })
                });
                match idx {
                    Some(i) => {
                        let target_track = self.app.queue.get(i).map(|q| q.track.clone());
                        let is_replay = self
                            .app
                            .current_item()
                            .zip(target_track.as_ref())
                            .map(|(cur, tgt)| {
                                cur.track.id == tgt.id && self.current_position() > 15.0
                            })
                            .unwrap_or(false);
                        if is_replay {
                            if let Some(t) = target_track {
                                let _ = crate::taste::record_event(
                                    self.db.conn(),
                                    &crate::taste::TasteEvent {
                                        track_id: t.id,
                                        artist: t.artist,
                                        album: t.album,
                                        signal: crate::taste::SignalKind::Replay,
                                        completion_ratio: Some(completion_ratio(
                                            self.current_position(),
                                            self.app.current_duration(),
                                        )),
                                        dwell_secs: Some(self.current_position()),
                                        mood_tag: self.active_mood.clone(),
                                        session_id: None,
                                        ts: crate::types::now_unix(),
                                    },
                                );
                            }
                        } else {
                            let ratio = completion_ratio(
                                self.current_position(),
                                self.app.current_duration(),
                            );
                            let skipped = ratio < 0.80;
                            self.finish_history(ratio, skipped);
                        }
                        let max = self.app.queue.len().max(1);
                        self.begin_load_at(i, 0.0, 0, max, Some(reply), true);
                        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                        return Some(None);
                    }
                    None => err("not_found", "queue item not found", false),
                }
            }
            "next" => {
                let seed = now_millis() ^ 0x5eed_u64;
                match self.app.next_index(seed) {
                    Some(idx) => {
                        self.finish_history(0.0, true);
                        let max = self.app.queue.len().max(1);
                        self.begin_load_at(idx, 0.0, 0, max, Some(reply), true);
                        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                        return Some(None);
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
                            let max = self.app.queue.len().max(1);
                            self.begin_load_at(idx, 0.0, 0, max, Some(reply), true);
                            self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                            return Some(None);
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
                    return Some(Some(err(
                        "invalid_argument",
                        "volume requires value or delta",
                        false,
                    )));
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
            _ => return None,
        };
        Some(Some(resp))
    }

    fn handle_queue(&mut self, method: &str, params: &Value) -> Option<Option<Value>> {
        let resp = match method {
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
                match self.resolve_input_or_query(input) {
                    Ok(track) => {
                        let _ = self.db.upsert_track(&track);
                        self.maybe_enrich_track(&track);
                        let _ = crate::taste::record_event(
                            self.db.conn(),
                            &crate::taste::TasteEvent {
                                track_id: track.id.clone(),
                                artist: track.artist.clone(),
                                album: track.album.clone(),
                                signal: crate::taste::SignalKind::ManualAdd,
                                completion_ratio: None,
                                dwell_secs: None,
                                mood_tag: self.active_mood.clone(),
                                session_id: None,
                                ts: crate::types::now_unix(),
                            },
                        );
                        let item = self.app.add_item(track, "agent", next);
                        self.audit("queue_add", input);
                        self.persist();
                        self.emit_queue_updated();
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
                                    self.cancel_pending_load("current track removed");
                                    self.finish_history(0.0, true);
                                    self.backend.stop();
                                }
                                match self.app.remove_by_item_id(id) {
                                    Some(_) => {
                                        if was_current {
                                            self.app.state = PlayState::Stopped;
                                            self.app.position_secs = 0.0;
                                            self.np_tx.send(NowPlayingUpdate::Playback {
                                                playing: false,
                                                pos_secs: Some(0.0),
                                            });
                                        }
                                        self.audit("queue_rm", &id.to_string());
                                        self.persist();
                                        self.emit_queue_updated();
                                        if was_current {
                                            self.emit_state();
                                        }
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
                            self.emit_queue_updated();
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
                    self.cancel_pending_load("queue cleared");
                    self.finish_history(0.0, true);
                    self.backend.stop();
                    self.np_tx.send(NowPlayingUpdate::Playback {
                        playing: false,
                        pos_secs: Some(0.0),
                    });
                } else if let Some(idx) = self.app.current_index() {
                    let _ = idx;
                }
                self.app.clear(played);
                self.audit("queue_clear", if played { "played" } else { "all" });
                self.persist();
                self.emit_queue_updated();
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
                self.emit_queue_updated();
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
                            Err(e) => {
                                return Some(Some(err("runtime_error", &e.to_string(), true)))
                            }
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
            _ => return None,
        };
        Some(Some(resp))
    }

    fn handle_playlist(&mut self, method: &str, params: &Value) -> Option<Option<Value>> {
        let resp = match method {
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
                let actor = params
                    .get("actor")
                    .and_then(|v| v.as_str())
                    .unwrap_or("agent");
                let confirm_token = params
                    .get("confirm")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match self.db.find_playlist(sel) {
                    Ok(Some(p)) => {
                        if p.item_count > 0 {
                            let target_json =
                                json!({"playlist_id": p.id, "name": p.name}).to_string();
                            match confirm_token {
                                None => {
                                    match crate::safety::SafetyGate::create_proposal(
                                        self.db.conn(),
                                        "playlist_delete",
                                        &target_json,
                                        "deleting a non-empty playlist requires confirmation",
                                        crate::safety::DEFAULT_PROPOSAL_TTL_SECS,
                                    ) {
                                        Ok(prop) => {
                                            self.audit(
                                                "playlist_delete_proposed",
                                                &format!("{sel} token={}", prop.token),
                                            );
                                            self.emit(
                                                "proposal_created",
                                                json!({
                                                    "token": prop.token,
                                                    "action": "playlist_delete",
                                                    "playlist_id": p.id
                                                }),
                                            );
                                            crate::safety::SafetyGate::confirmation_required_error(
                                                "playlist_delete",
                                                &prop.token,
                                            )
                                        }
                                        Err(e) => err(e.code(), &e.to_string(), false),
                                    }
                                }
                                Some(token) => {
                                    match crate::safety::SafetyGate::claim_for_apply(
                                        self.db.conn(),
                                        token,
                                    ) {
                                        Ok(prop) => {
                                            let target_pid =
                                                serde_json::from_str::<Value>(&prop.target_json)
                                                    .ok()
                                                    .and_then(|v| {
                                                        v.get("playlist_id").and_then(Value::as_i64)
                                                    });
                                            if prop.action != "playlist_delete"
                                                || target_pid != Some(p.id)
                                            {
                                                let _ = crate::safety::SafetyGate::mark_applied(
                                                    self.db.conn(),
                                                    token,
                                                    "target or action mismatch",
                                                );
                                                return Some(Some(err(
                                                    "invalid_argument",
                                                    "confirmation token does not match this playlist deletion",
                                                    false,
                                                )));
                                            }
                                            match self.db.playlist_delete(p.id) {
                                                Ok(()) => {
                                                    let _ = crate::safety::SafetyGate::mark_applied(
                                                        self.db.conn(),
                                                        token,
                                                        &target_json,
                                                    );
                                                    let _ = crate::safety::SafetyGate::record_audit(
                                                        self.db.conn(),
                                                        actor,
                                                        "playlist_delete",
                                                        &target_json,
                                                        None,
                                                        Some("applied"),
                                                    );
                                                    self.emit(
                                                        "proposal_applied",
                                                        json!({
                                                            "token": token,
                                                            "action": "playlist_delete",
                                                            "playlist_id": p.id
                                                        }),
                                                    );
                                                    ok(json!({"deleted": true, "id": p.id}))
                                                }
                                                Err(e) => {
                                                    let _ = crate::safety::SafetyGate::mark_applied(
                                                        self.db.conn(),
                                                        token,
                                                        &e.to_string(),
                                                    );
                                                    err("runtime_error", &e.to_string(), true)
                                                }
                                            }
                                        }
                                        Err(e) => err(e.code(), &e.to_string(), false),
                                    }
                                }
                            }
                        } else {
                            match self.db.playlist_delete(p.id) {
                                Ok(()) => {
                                    self.audit("playlist_delete", sel);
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
            _ => return None,
        };
        Some(Some(resp))
    }

    fn handle_discovery(
        &mut self,
        method: &str,
        params: &Value,
        reply: &Sender<Value>,
    ) -> Option<Option<Value>> {
        let reply = reply.clone();
        let resp = match method {
            "search" => {
                let query = params
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let filter_str = params
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("song");
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                let filter = crate::ytmusic::SearchFilter::parse(filter_str)
                    .unwrap_or(crate::ytmusic::SearchFilter::Song);
                let yt = self.yt.clone();
                let tx = reply;
                std::thread::Builder::new()
                    .name("ode-search".to_string())
                    .spawn(move || {
                        let resp = match yt.search(&query, filter, limit) {
                            Ok(page) => ok(serde_json::to_value(page).unwrap_or(json!({}))),
                            Err(e) => err(e.code(), &e.message(), e.retryable()),
                        };
                        let _ = tx.send(resp);
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "browse.playlist" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let tok = params
                    .get("page_token")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let yt = self.yt.clone();
                let tx = reply;
                std::thread::Builder::new()
                    .name("ode-browse-playlist".to_string())
                    .spawn(move || {
                        let resp = match yt.browse_playlist(&id, tok.as_deref()) {
                            Ok(page) => ok(serde_json::to_value(page).unwrap_or(json!({}))),
                            Err(e) => err(e.code(), &e.message(), e.retryable()),
                        };
                        let _ = tx.send(resp);
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "browse.album" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let yt = self.yt.clone();
                let tx = reply;
                std::thread::Builder::new()
                    .name("ode-browse-album".to_string())
                    .spawn(move || {
                        let resp = match yt.browse_album(&id) {
                            Ok(page) => ok(serde_json::to_value(page).unwrap_or(json!({}))),
                            Err(e) => err(e.code(), &e.message(), e.retryable()),
                        };
                        let _ = tx.send(resp);
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "browse.artist" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let yt = self.yt.clone();
                let tx = reply;
                std::thread::Builder::new()
                    .name("ode-browse-artist".to_string())
                    .spawn(move || {
                        let resp = match yt.browse_artist(&id) {
                            Ok(page) => ok(serde_json::to_value(page).unwrap_or(json!({}))),
                            Err(e) => err(e.code(), &e.message(), e.retryable()),
                        };
                        let _ = tx.send(resp);
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "browse.moods" => {
                let cat = params.get("category").and_then(|v| v.as_str());
                match self.yt.browse_moods(cat) {
                    Ok(v) => ok(v),
                    Err(e) => err(e.code(), &e.message(), e.retryable()),
                }
            }
            "radio" => {
                let seed_in = params.get("id").and_then(|v| v.as_str());
                let count = params.get("count").and_then(|v| v.as_u64()).unwrap_or(25) as usize;
                let replace = params
                    .get("replace")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let vid = match seed_in {
                    Some(s) if s != "current" => extract_video_id(s),
                    _ => self
                        .app
                        .current_item()
                        .filter(|q| !q.track.is_local())
                        .map(|q| q.track.source_id.clone()),
                };
                match vid {
                    Some(seed_id) => match self.yt.radio(&seed_id, count) {
                        Ok(tracks) => {
                            if replace {
                                self.cancel_pending_load("queue replaced by radio");
                                self.finish_history(0.0, true);
                                self.backend.stop();
                                self.app.clear(false);
                                self.np_tx.send(NowPlayingUpdate::Playback {
                                    playing: false,
                                    pos_secs: Some(0.0),
                                });
                            }
                            let cur_vid =
                                self.app.current_item().map(|q| q.track.source_id.clone());
                            let mut added = 0usize;
                            for t in tracks {
                                // Never duplicate the currently playing seed right behind itself.
                                if cur_vid.as_deref() == Some(t.source_id.as_str()) {
                                    continue;
                                }
                                let _ = self.db.upsert_track(&t);
                                self.app.add_item(t, "radio", false);
                                if let Some(last) = self.app.queue.last_mut() {
                                    last.origin_detail = Some(format!("seed:{seed_id}"));
                                }
                                added += 1;
                            }
                            self.active_radio_seed = Some(seed_id.clone());
                            self.audit("radio", &format!("seed={seed_id} count={added}"));
                            self.persist();
                            self.emit_queue_updated();
                            if replace {
                                self.emit_state();
                            }
                            ok(
                                json!({"seed": seed_id, "added": added, "queue_len": self.app.queue.len()}),
                            )
                        }
                        Err(e) => err(e.code(), &e.message(), e.retryable()),
                    },
                    None => err("not_found", "no seed video id available for radio", false),
                }
            }
            "related" => {
                let seed_in = params.get("id").and_then(|v| v.as_str());
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                let vid = match seed_in {
                    Some(s) if s != "current" => extract_video_id(s),
                    _ => self
                        .app
                        .current_item()
                        .filter(|q| !q.track.is_local())
                        .map(|q| q.track.source_id.clone()),
                };
                match vid {
                    Some(v) => match self.yt.related(&v, limit) {
                        Ok(tracks) => ok(json!({"seed": v, "items": tracks})),
                        Err(e) => err(e.code(), &e.message(), e.retryable()),
                    },
                    None => err("not_found", "no seed video id available for related", false),
                }
            }
            "mood" => {
                let vibe = params.get("vibe").and_then(|v| v.as_str()).unwrap_or("");
                let seed = params.get("seed").and_then(|v| v.as_str());
                let count = params.get("count").and_then(|v| v.as_u64()).unwrap_or(25) as usize;
                if vibe.trim().is_empty() {
                    err("invalid_argument", "mood requires a vibe string", false)
                } else {
                    match self.yt.mood(vibe, seed, count) {
                        Ok((seed_id, tracks)) => {
                            let added = tracks.len();
                            for t in tracks {
                                let _ = self.db.upsert_track(&t);
                                self.app.add_item(t, "radio", false);
                            }
                            self.active_mood = Some(vibe.to_string());
                            self.active_radio_seed = Some(seed_id.clone());
                            self.audit(
                                "mood",
                                &format!("vibe={vibe} seed={seed_id} count={added}"),
                            );
                            self.persist();
                            self.emit_queue_updated();
                            ok(json!({"vibe": vibe, "seed": seed_id, "added": added}))
                        }
                        Err(e) => err(e.code(), &e.message(), e.retryable()),
                    }
                }
            }
            "home" => {
                let yt = self.yt.clone();
                let req_tx = self.req_tx.clone();
                let rl = self.np_tx.rl.clone();
                std::thread::Builder::new()
                    .name("ode-home-fetch".to_string())
                    .spawn(move || {
                        let result = yt.browse_home();
                        let _ = req_tx.send(Msg::HomeResult { reply, result });
                        rl.stop();
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "explore" => {
                let now = crate::types::now_unix();
                let top_artists: Vec<String> = crate::taste::taste_status(self.db.conn(), now)
                    .map(|st| st.top_artists.into_iter().map(|a| a.entity_key).collect())
                    .unwrap_or_default();
                let mood = params
                    .get("mood")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(self.active_mood.as_deref());
                let queries =
                    crate::ytmusic::explore::build_niche_explore_queries(&top_artists, mood);
                let yt = self.yt.clone();
                let tx = reply;
                std::thread::Builder::new()
                    .name("ode-explore-fetch".to_string())
                    .spawn(move || {
                        let (shelves, offline, error) = match yt.browse_explore() {
                            Ok(fetched) => (fetched, false, None),
                            Err(e) => (Vec::new(), true, Some(e.message())),
                        };
                        let _ = tx.send(ok(json!({
                            "offline": offline,
                            "error": error,
                            "queries": queries,
                            "shelves": shelves,
                        })));
                    })
                    .ok();
                self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
                return Some(None);
            }
            "for_you" => {
                let count = params
                    .get("count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(25)
                    .clamp(1, 100) as usize;
                let explore = params
                    .get("explore")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.20)
                    .clamp(0.0, 1.0);
                let mood = params
                    .get("mood")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let enqueue = params
                    .get("enqueue")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                let candidates = self.load_local_candidates(300);
                let now = crate::types::now_unix();
                let ctx = match crate::taste::RankContext::from_db(self.db.conn(), now) {
                    Ok(c) => c,
                    Err(e) => return Some(Some(err("db_error", &e.to_string(), false))),
                };
                let time_bucket = ctx
                    .time_bucket
                    .unwrap_or_else(|| crate::taste::TimeBucket::from_local_unix_ts(now));
                let pivot_needed = crate::taste::taste_status(self.db.conn(), now)
                    .map(|s| s.pivot_needed)
                    .unwrap_or(false);
                // On a 3-consecutive-skip mood pivot, automatically widen exploration like Reels/YT.
                let effective_explore = if pivot_needed {
                    explore.max(0.45)
                } else {
                    explore
                };

                let seed = Self::select_for_you_seed(
                    self.app.current_item().map(|item| &item.track),
                    &candidates,
                );

                // Never block the reducer thread on YT Music HTTP calls during `for_you`.
                // Refresh from YT Music when local pool is short, mood pivoted, or cache is >5 min old.
                let needs_fresh_yt = candidates.len() < count
                    || pivot_needed
                    || now.saturating_sub(self.last_for_you_fetch_at) >= 300;
                if needs_fresh_yt {
                    if let Some(seed_id) = seed {
                        self.last_for_you_fetch_at = now;
                        let extra_target = count.saturating_mul(2).min(40);
                        let mood_bg = mood.clone();
                        let tx = self.req_tx.clone();
                        let rl = self.np_tx.rl.clone();
                        // Reuse the daemon client so cookie auth, the shared
                        // rate limiter, circuit breaker, and in-memory URL
                        // cache apply to background recommendation fetches too.
                        let yt = self.yt.clone();
                        std::thread::Builder::new()
                            .name("ode-for-you-fetch".to_string())
                            .spawn(move || {
                                let mut fetched = Vec::new();
                                if let Some(vibe) = mood_bg.as_deref() {
                                    if let Ok((_, tracks)) =
                                        yt.mood(vibe, Some(&seed_id), extra_target)
                                    {
                                        fetched.extend(tracks);
                                    }
                                }
                                if let Ok(tracks) = yt.radio(&seed_id, extra_target) {
                                    fetched.extend(tracks);
                                }
                                if fetched.len() < extra_target {
                                    if let Ok(tracks) = yt.related(&seed_id, extra_target) {
                                        fetched.extend(tracks);
                                    }
                                }
                                if !fetched.is_empty() {
                                    let _ = tx.send(Msg::ForYouCandidates(fetched));
                                    rl.stop();
                                }
                            })
                            .ok();
                    }
                }

                let opts = crate::taste::ForYouOptions {
                    count,
                    explore: effective_explore,
                    mood,
                    seed_artist: None,
                };
                let mut ranked = crate::taste::rank_candidates(&candidates, &ctx, &opts);
                // Prefer fresh tracks not already sitting in the active queue.
                let in_queue: std::collections::HashSet<&str> =
                    self.app.queue.iter().map(|q| q.track.id.as_str()).collect();
                let deduped: Vec<crate::taste::RankedTrack> = ranked
                    .iter()
                    .filter(|r| !in_queue.contains(r.track.id.as_str()))
                    .cloned()
                    .collect();
                if !deduped.is_empty() {
                    ranked = deduped;
                }
                let entropy = crate::taste::artist_entropy(&ranked);
                if enqueue && !ranked.is_empty() {
                    for r in &ranked {
                        self.app.add_item(r.track.clone(), "for_you", false);
                    }
                    self.persist();
                    self.emit_queue_updated();
                    self.audit("for_you", &format!("enqueued={}", ranked.len()));
                }
                ok(json!({
                    "items": ranked,
                    "count": ranked.len(),
                    "entropy": entropy,
                    "time_bucket": time_bucket.as_str(),
                    "pivot_needed": pivot_needed,
                    "explore": effective_explore,
                    "enqueued": enqueue,
                }))
            }
            _ => return None,
        };
        Some(Some(resp))
    }

    fn handle_taste(&mut self, method: &str, params: &Value, actor: &str) -> Option<Option<Value>> {
        let resp = match method {
            "taste.status" => {
                let now = crate::types::now_unix();
                match crate::taste::taste_status(self.db.conn(), now) {
                    Ok(status) => ok(serde_json::to_value(status).unwrap_or(json!({}))),
                    Err(e) => err("db_error", &e.to_string(), false),
                }
            }
            "taste.like" | "taste.dislike" => {
                let is_like = method == "taste.like";
                let signal = if is_like {
                    crate::taste::SignalKind::Like
                } else {
                    crate::taste::SignalKind::Dislike
                };
                let target_id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty() && *s != "current");
                let track = match target_id {
                    None => self.app.current_item().cloned_track(),
                    Some(id) => self
                        .app
                        .queue
                        .iter()
                        .find(|q| q.track.id == id || q.track.source_id == id)
                        .map(|q| q.track.clone())
                        .or_else(|| self.db.get_track(id).ok().flatten())
                        .or_else(|| self.db.get_track(&format!("yt:{id}")).ok().flatten()),
                };
                let Some(track) = track else {
                    return Some(Some(err("not_found", "no track found to rate", false)));
                };
                let ratio = completion_ratio(self.current_position(), self.app.current_duration());
                let ev = crate::taste::TasteEvent {
                    track_id: track.id.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    signal,
                    completion_ratio: Some(ratio),
                    dwell_secs: Some(self.current_position()),
                    mood_tag: self.active_mood.clone(),
                    session_id: self.taste_session_id,
                    ts: crate::types::now_unix(),
                };
                match crate::taste::record_event(self.db.conn(), &ev) {
                    Ok(outcome) => {
                        self.taste_session_id = Some(outcome.session_id);
                        let skip_now = !is_like
                            && params
                                .get("skip")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                            && self
                                .app
                                .current_item()
                                .map(|c| c.track.id == track.id)
                                .unwrap_or(false);
                        self.audit(
                            if is_like {
                                "taste_like"
                            } else {
                                "taste_dislike"
                            },
                            &track.id,
                        );
                        if skip_now {
                            let max = self.app.queue.len().max(1);
                            if let Some(next_idx) = self.app.advance_after_eof() {
                                self.begin_load_at(next_idx, 0.0, 0, max, None, true);
                            }
                        }
                        ok(json!({
                            "track_id": track.id,
                            "title": track.title,
                            "signal": signal.as_str(),
                            "pivot_needed": outcome.pivot_needed,
                            "consecutive_skips": outcome.consecutive_skips,
                            "skipped": skip_now,
                        }))
                    }
                    Err(e) => err("db_error", &e.to_string(), false),
                }
            }
            "taste.reset" => {
                let confirm = params
                    .get("confirm")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());
                match confirm {
                    None => {
                        match crate::safety::SafetyGate::create_proposal(
                            self.db.conn(),
                            "taste_reset",
                            "{}",
                            "Reset local taste history and affinities",
                            crate::safety::DEFAULT_PROPOSAL_TTL_SECS,
                        ) {
                            Ok(p) => {
                                self.emit(
                                    "proposal_created",
                                    serde_json::to_value(&p).unwrap_or(json!({})),
                                );
                                crate::safety::SafetyGate::confirmation_required_error(
                                    "taste_reset",
                                    &p.token,
                                )
                            }
                            Err(e) => err(e.code(), &e.to_string(), false),
                        }
                    }
                    Some(token) => {
                        match crate::safety::SafetyGate::claim_for_apply(self.db.conn(), token) {
                            Ok(prop) => {
                                if prop.action != "taste_reset" {
                                    let _ = crate::safety::SafetyGate::mark_applied(
                                        self.db.conn(),
                                        token,
                                        "action mismatch",
                                    );
                                    return Some(Some(err(
                                        "invalid_argument",
                                        "proposal token is not for taste_reset",
                                        false,
                                    )));
                                }
                                match crate::taste::reset_taste(self.db.conn()) {
                                    Ok(()) => {
                                        let _ = crate::safety::SafetyGate::mark_applied(
                                            self.db.conn(),
                                            token,
                                            "{\"reset\":true}",
                                        );
                                        let _ = crate::safety::SafetyGate::record_audit(
                                            self.db.conn(),
                                            actor,
                                            "taste_reset",
                                            "{}",
                                            None,
                                            Some("applied"),
                                        );
                                        self.emit(
                                            "proposal_applied",
                                            json!({"token": token, "action": "taste_reset"}),
                                        );
                                        ok(json!({"reset": true, "token": token}))
                                    }
                                    Err(e) => {
                                        let _ = crate::safety::SafetyGate::mark_applied(
                                            self.db.conn(),
                                            token,
                                            &e.to_string(),
                                        );
                                        err("db_error", &e.to_string(), false)
                                    }
                                }
                            }
                            Err(e) => err(e.code(), &e.to_string(), false),
                        }
                    }
                }
            }
            _ => return None,
        };
        Some(Some(resp))
    }

    fn handle_meta_yt_safety(
        &mut self,
        method: &str,
        params: &Value,
        actor: &str,
    ) -> Option<Option<Value>> {
        let resp = match method {
            "lyrics" => {
                let seed_in = params.get("id").and_then(|v| v.as_str());
                let vid = match seed_in {
                    Some(s) if s != "current" => extract_video_id(s),
                    _ => self
                        .app
                        .current_item()
                        .filter(|q| !q.track.is_local())
                        .map(|q| q.track.source_id.clone()),
                };
                match vid {
                    Some(v) => {
                        let tid = format!("yt:{v}");
                        if let Ok(Some(cached)) =
                            crate::ytmusic::sync::read_cached_lyrics(self.db.conn(), &tid)
                        {
                            if cached.synced_lrc.is_some() {
                                return Some(Some(ok(
                                    json!({"video_id": v, "cached": true, "synced_lrc": cached.synced_lrc, "plain_text": cached.plain_text}),
                                )));
                            }
                        }
                        let mut lyr =
                            self.yt
                                .lyrics(&v)
                                .unwrap_or(crate::ytmusic::parse::LyricsResult {
                                    synced_lrc: None,
                                    plain_text: None,
                                });
                        // Fallback to LRCLIB when YT Music only has plain (or no) lyrics.
                        if lyr.synced_lrc.is_none() {
                            let meta =
                                self.app
                                    .queue
                                    .iter()
                                    .find(|q| q.track.source_id == v)
                                    .map(|q| {
                                        (
                                            q.track.title.clone(),
                                            q.track.artist.clone(),
                                            q.track.duration_secs,
                                        )
                                    });
                            if let Some((title, artist, dur)) = meta {
                                if title != v {
                                    if let Some(lrc) =
                                        crate::ytmusic::fetch_lrclib_lyrics_with_agent(
                                            &self.yt.shared_agent(),
                                            &title,
                                            artist.as_deref(),
                                            dur,
                                        )
                                    {
                                        if lrc.synced_lrc.is_some() {
                                            lyr.synced_lrc = lrc.synced_lrc;
                                        }
                                        if lyr.plain_text.is_none() {
                                            lyr.plain_text = lrc.plain_text;
                                        }
                                    }
                                }
                            }
                        }
                        if lyr.synced_lrc.is_some() || lyr.plain_text.is_some() {
                            let _ = crate::ytmusic::sync::cache_lyrics(self.db.conn(), &tid, &lyr);
                        }
                        ok(
                            json!({"video_id": v, "cached": false, "synced_lrc": lyr.synced_lrc, "plain_text": lyr.plain_text}),
                        )
                    }
                    None => err("not_found", "no track video id available for lyrics", false),
                }
            }
            "context" => {
                let cur = self.app.current_item().cloned();
                match cur {
                    Some(item) => {
                        let plays: i64 = self
                            .db
                            .conn()
                            .query_row(
                                "SELECT COUNT(*) FROM history WHERE track_id = ?1",
                                rusqlite::params![item.track.id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        ok(json!({
                            "track": Self::track_json(&item.track),
                            "origin": item.origin,
                            "origin_detail": item.origin_detail,
                            "active_radio_seed": self.active_radio_seed,
                            "active_mood": self.active_mood,
                            "local_play_count": plays,
                        }))
                    }
                    None => err("not_found", "no current track", false),
                }
            }
            "import.spotify" => {
                let url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let save_as = params.get("save_as").and_then(|v| v.as_str());
                let auto_accept = params
                    .get("auto_accept")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match crate::spotify::fetch_public_playlist(url) {
                    Ok(pl) => {
                        let report = crate::spotify::import_playlist(&pl, |q| {
                            self.yt.search_songs(q, 5).unwrap_or_default()
                        });
                        let mut saved_id = None;
                        if let Some(name) = save_as {
                            if let Ok(pid) = self.db.create_playlist(name, "spotify_import") {
                                for m in &report.matched {
                                    let _ = self.db.playlist_add_track(pid, &m.track);
                                }
                                if auto_accept {
                                    for m in &report.low_confidence {
                                        let _ = self.db.playlist_add_track(pid, &m.track);
                                    }
                                }
                                saved_id = Some(pid);
                            }
                        }
                        self.audit(
                            "import_spotify",
                            &format!("{} matched={}", pl.title, report.matched.len()),
                        );
                        ok(json!({
                            "playlist_title": report.playlist_title,
                            "source_url": report.source_url,
                            "truncated": report.truncated,
                            "total_tracks": report.total_tracks,
                            "matched": report.matched,
                            "low_confidence": report.low_confidence,
                            "unmatched": report.unmatched,
                            "playlist_id": saved_id,
                        }))
                    }
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "local.scan" => {
                let path_str = params.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
                let tracks =
                    crate::library::local::scan_path(std::path::Path::new(path_str), limit);
                ok(json!({"count": tracks.len(), "items": tracks}))
            }
            "yt.status" => {
                let st = self.yt.status();
                let last_sync = crate::ytmusic::sync::last_sync_time(self.db.conn())
                    .ok()
                    .flatten();
                ok(json!({
                    "auth_state": st.auth_state,
                    "mode_warning": st.mode_warning,
                    "auth_failures": st.auth_failures,
                    "circuit_open": st.circuit_open,
                    "url_cache_entries": st.url_cache_entries,
                    "last_sync_at": last_sync,
                }))
            }
            "yt.sync" => {
                let scope_s = params
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("all");
                let scope = crate::ytmusic::sync::SyncScope::parse(scope_s)
                    .unwrap_or(crate::ytmusic::sync::SyncScope::All);
                match crate::ytmusic::sync::sync_account(&self.yt, self.db.conn(), scope) {
                    Ok(rep) => {
                        self.emit(
                            "sync_complete",
                            serde_json::to_value(&rep).unwrap_or(json!({})),
                        );
                        ok(serde_json::to_value(rep).unwrap_or(json!({})))
                    }
                    Err(e) => err(e.code(), &e.message(), e.retryable()),
                }
            }
            "yt.likes" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match crate::ytmusic::sync::read_likes(self.db.conn(), limit) {
                    Ok(items) => ok(json!({"items": items})),
                    Err(e) => err(e.code(), &e.message(), false),
                }
            }
            "yt.history" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match crate::ytmusic::sync::read_history(self.db.conn(), limit) {
                    Ok(items) => ok(json!({"items": items})),
                    Err(e) => err(e.code(), &e.message(), false),
                }
            }
            "yt.playlists" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match crate::ytmusic::sync::read_playlists(self.db.conn(), limit) {
                    Ok(items) => ok(json!({"items": items})),
                    Err(e) => err(e.code(), &e.message(), false),
                }
            }
            "yt.propose" => {
                let action = params.get("action").and_then(|v| v.as_str()).unwrap_or("");
                let target = params.get("target").cloned().unwrap_or(json!({}));
                let reason = params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("requested via CLI");
                let target_str =
                    serde_json::to_string(&target).unwrap_or_else(|_| "{}".to_string());
                match crate::safety::SafetyGate::create_proposal(
                    self.db.conn(),
                    action,
                    &target_str,
                    reason,
                    crate::safety::DEFAULT_PROPOSAL_TTL_SECS,
                ) {
                    Ok(p) => {
                        self.emit(
                            "proposal_created",
                            serde_json::to_value(&p).unwrap_or(json!({})),
                        );
                        crate::safety::SafetyGate::confirmation_required_error(action, &p.token)
                    }
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "yt.apply" => {
                let token = params.get("token").and_then(|v| v.as_str()).unwrap_or("");
                match crate::safety::SafetyGate::claim_for_apply(self.db.conn(), token) {
                    Ok(prop) => {
                        let target: Value =
                            serde_json::from_str(&prop.target_json).unwrap_or(json!({}));
                        let res = match prop.action.as_str() {
                            "yt_like" => {
                                let vid = target
                                    .get("video_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                crate::ytmusic::mutate::like(&self.yt, vid, token)
                            }
                            "yt_unlike" => {
                                let vid = target
                                    .get("video_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                crate::ytmusic::mutate::unlike(&self.yt, vid, token)
                            }
                            "yt_playlist_create" => {
                                let title =
                                    target.get("title").and_then(|v| v.as_str()).unwrap_or("");
                                let desc = target.get("description").and_then(|v| v.as_str());
                                crate::ytmusic::mutate::create_playlist(
                                    &self.yt, title, desc, token,
                                )
                            }
                            "yt_playlist_add" => {
                                let pid = target
                                    .get("playlist_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let vid = target
                                    .get("video_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                crate::ytmusic::mutate::add_to_playlist(&self.yt, pid, vid, token)
                            }
                            "yt_playlist_rm" => {
                                let pid = target
                                    .get("playlist_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let sid = target
                                    .get("set_video_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let vid = target.get("video_id").and_then(|v| v.as_str());
                                crate::ytmusic::mutate::remove_from_playlist(
                                    &self.yt, pid, sid, vid, token,
                                )
                            }
                            other => {
                                return Some(Some(err(
                                    "invalid_argument",
                                    &format!("unknown proposal action: {other}"),
                                    false,
                                )))
                            }
                        };
                        match res {
                            Ok(val) => {
                                let rs = serde_json::to_string(&val)
                                    .unwrap_or_else(|_| "{}".to_string());
                                let _ = crate::safety::SafetyGate::mark_applied(
                                    self.db.conn(),
                                    token,
                                    &rs,
                                );
                                let _ = crate::safety::SafetyGate::record_audit(
                                    self.db.conn(),
                                    actor,
                                    &prop.action,
                                    &prop.target_json,
                                    None,
                                    Some("applied"),
                                );
                                self.emit(
                                    "proposal_applied",
                                    json!({"token": token, "action": prop.action}),
                                );
                                ok(json!({"token": token, "action": prop.action, "applied": true}))
                            }
                            Err(e) => {
                                let _ = crate::safety::SafetyGate::mark_applied(
                                    self.db.conn(),
                                    token,
                                    &e.message(),
                                );
                                err(e.code(), &e.message(), e.retryable())
                            }
                        }
                    }
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "yt.reject" => {
                let token = params.get("token").and_then(|v| v.as_str()).unwrap_or("");
                match crate::safety::SafetyGate::reject_proposal(self.db.conn(), token) {
                    Ok(()) => {
                        self.emit("proposal_rejected", json!({"token": token}));
                        ok(json!({"token": token, "rejected": true}))
                    }
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "proposals.ls" => {
                let status = params.get("status").and_then(|v| v.as_str());
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match crate::safety::SafetyGate::list_proposals(self.db.conn(), status, limit) {
                    Ok(items) => ok(json!({"items": items})),
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "audit" => {
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                match crate::safety::SafetyGate::list_audit(self.db.conn(), limit) {
                    Ok(items) => ok(json!({"items": items})),
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            "undo" => {
                let audit_id = params.get("id").and_then(|v| v.as_i64());
                match crate::safety::SafetyGate::get_undo_target(self.db.conn(), audit_id) {
                    Ok(Some((id, act))) => {
                        match &act {
                            crate::safety::UndoAction::SetVolume { prev } => {
                                self.app.set_volume(*prev as i64);
                                self.backend.set_volume(*prev);
                            }
                            crate::safety::UndoAction::SetSpeed { prev } => {
                                self.app.set_speed(*prev);
                                let _ = self.backend.set_speed(*prev);
                            }
                            crate::safety::UndoAction::SetEq { prev } => {
                                if let Some(p) = EqPreset::parse(prev) {
                                    self.app.eq = p;
                                    let _ = self.backend.set_eq(p);
                                }
                            }
                            crate::safety::UndoAction::SetNormalize { prev } => {
                                self.app.normalize = *prev;
                                let _ = self.backend.set_normalize(*prev);
                            }
                            crate::safety::UndoAction::SetCrossfade { prev } => {
                                self.app.set_crossfade(*prev);
                                self.backend.set_crossfade(*prev);
                            }
                            crate::safety::UndoAction::RemoveQueueItem { item_id } => {
                                self.app.remove_by_item_id(*item_id);
                            }
                            crate::safety::UndoAction::DeletePlaylist { playlist_id } => {
                                let _ = self.db.playlist_delete(*playlist_id);
                            }
                            _ => {}
                        }
                        let _ = crate::safety::SafetyGate::mark_undone(self.db.conn(), id);
                        self.persist();
                        self.emit_state();
                        ok(json!({"undone_audit_id": id, "action": act}))
                    }
                    Ok(None) => err("not_found", "no undoable action found", false),
                    Err(e) => err(e.code(), &e.to_string(), false),
                }
            }
            _ => return None,
        };
        Some(Some(resp))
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
    let looks_like_path =
        s.starts_with('/') || s.starts_with("./") || s.starts_with("../") || s.starts_with("~/");
    if looks_like_path {
        return Err(Fail::new(
            "not_found",
            format!("file not found: {}", crate::redact::redact(s)),
            false,
        ));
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

/// True macOS physical memory footprint (`ri_phys_footprint`, excluding shared
/// frameworks and reclaimable Image IO / malloc cache). Matches `footprint <pid>`.
fn phys_footprint_kb(pid: u32) -> i64 {
    #[cfg(target_os = "macos")]
    {
        const RUSAGE_INFO_V2: libc::c_int = 2;
        const RUSAGE_INFO_V2_SIZE: usize = 160;
        const RI_PHYS_FOOTPRINT_OFFSET: usize = 72;
        extern "C" {
            fn proc_pid_rusage(
                pid: libc::c_int,
                flavor: libc::c_int,
                buffer: *mut libc::c_void,
            ) -> libc::c_int;
        }
        let mut buf = [0u8; RUSAGE_INFO_V2_SIZE];
        let ret = unsafe {
            proc_pid_rusage(
                pid as libc::c_int,
                RUSAGE_INFO_V2,
                buf.as_mut_ptr() as *mut libc::c_void,
            )
        };
        if ret == 0 {
            let bytes = u64::from_ne_bytes([
                buf[RI_PHYS_FOOTPRINT_OFFSET],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 1],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 2],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 3],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 4],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 5],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 6],
                buf[RI_PHYS_FOOTPRINT_OFFSET + 7],
            ]);
            (bytes / 1024) as i64
        } else {
            0
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let (kb, _) = rss_for(pid, &[]);
        kb
    }
}

fn rss_for(daemon_pid: u32, decoder_pids: &[i32]) -> (i64, i64) {
    #[cfg(target_os = "macos")]
    fn read_kb(pid: i32) -> i64 {
        if pid <= 0 {
            return 0;
        }
        // In-process Mach proc_pidinfo(PROC_PIDTASKINFO): ~1 µs, zero fork/exec energy spike.
        const PROC_PIDTASKINFO: libc::c_int = 4;
        extern "C" {
            fn proc_pidinfo(
                pid: libc::c_int,
                flavor: libc::c_int,
                arg: u64,
                buffer: *mut libc::c_void,
                buffersize: libc::c_int,
            ) -> libc::c_int;
        }
        #[repr(C)]
        struct ProcTaskInfo {
            pti_virtual_size: u64,
            pti_resident_size: u64,
            pti_total_user: u64,
            pti_total_system: u64,
            pti_threads_user: u64,
            pti_threads_system: u64,
            pti_policy: i32,
            pti_faults: i32,
            pti_pageins: i32,
            pti_cow_faults: i32,
            pti_messages_sent: i32,
            pti_messages_received: i32,
            pti_syscalls_mach: i32,
            pti_syscalls_unix: i32,
            pti_csw: i32,
            pti_threadnum: i32,
            pti_numrunning: i32,
            pti_priority: i32,
        }
        let mut info = std::mem::MaybeUninit::<ProcTaskInfo>::zeroed();
        let sz = std::mem::size_of::<ProcTaskInfo>() as libc::c_int;
        let ret = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr() as *mut libc::c_void,
                sz,
            )
        };
        if ret == sz {
            let info = unsafe { info.assume_init() };
            (info.pti_resident_size / 1024) as i64
        } else {
            0
        }
    }
    #[cfg(not(target_os = "macos"))]
    fn read_kb(pid: i32) -> i64 {
        if pid <= 0 {
            return 0;
        }
        std::fs::read_to_string(format!("/proc/{pid}/statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<i64>().ok())
            .map(|pages| pages * 4)
            .unwrap_or(0)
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

const MAX_IPC_LINE_BYTES: usize = 1024 * 1024; // 1 MiB cap matching HTTP API

fn read_ipc_line_bounded<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<String, &'static str> {
    let mut buf = Vec::new();
    let mut limited = std::io::Read::take(reader, (max_bytes + 1) as u64);
    match limited.read_until(b'\n', &mut buf) {
        Ok(0) => Err("eof"),
        Ok(_) if buf.len() > max_bytes => Err("line_too_large"),
        Ok(_) => String::from_utf8(buf).map_err(|_| "invalid_utf8"),
        Err(_) => Err("io_error"),
    }
}

fn handle_conn(
    stream: UnixStream,
    req_tx: Sender<Msg>,
    hub: Hub,
    shutdown: Arc<AtomicBool>,
    activity: Arc<AtomicU64>,
) {
    // macOS accepted sockets inherit listener's O_NONBLOCK; clear it so
    // replies >16 KB (e.g., 100-track playlists) never truncate on EAGAIN.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let read_half = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = BufWriter::new(stream);
    let line = match read_ipc_line_bounded(&mut reader, MAX_IPC_LINE_BYTES) {
        Ok(s) => s,
        Err("line_too_large") => {
            let resp = err(
                "invalid_argument",
                "request line exceeds 1 MiB limit",
                false,
            );
            let _ = writeln!(writer, "{resp}");
            let _ = writer.flush();
            return;
        }
        Err("invalid_utf8") => {
            let resp = err("invalid_argument", "request must be valid UTF-8", false);
            let _ = writeln!(writer, "{resp}");
            let _ = writer.flush();
            return;
        }
        Err(_) => return,
    };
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

    if method == "events.subscribe" || method == "events" {
        let id = hub.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel::<String>();
        hub.subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        let resp = ok(json!({"subscribed": true}));
        if writeln!(writer, "{resp}").is_err() || writer.flush().is_err() {
            hub.subs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return;
        }
        loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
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
        hub.subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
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
    // Keep accept() blocking so idle CPU wakeups are literally 0/sec.
    // On shutdown we connect once to self-wake the accept thread.
    let _ = listener.set_nonblocking(false);

    crate::config::append_log(
        &paths,
        &format!("oded started pid={} sink={}", std::process::id(), sink),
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
    let cookie_auth = std::env::var("ODE_YT_COOKIES")
        .ok()
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let p = paths.config_dir.join("cookies.txt");
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        })
        .and_then(|p| crate::ytmusic::auth::CookieAuth::from_file(&p));
    let yt = Arc::new(crate::ytmusic::InnerTubeClient::new(cookie_auth));
    // Keep NowPlayingBridge on the main thread so macOS MPRemoteCommandCenter
    // (F8 / Play-Pause / Next / Prev / AirPods) receives CFRunLoop callbacks!
    let main_rl = RunLoopHandle::current();
    let media_rl = main_rl.clone();
    let mut now_playing = crate::media::NowPlayingBridge::with_waker(move || media_rl.stop());
    let (raw_np_tx, np_rx) = channel::<NowPlayingUpdate>();
    let np_tx = NowPlayingSender {
        tx: raw_np_tx,
        rl: main_rl.clone(),
    };

    // Opt-in localhost-only HTTP/1.1 API (off by default unless ODE_HTTP_PORT is set).
    let http_srv = std::env::var("ODE_HTTP_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .and_then(|port| {
            let tok =
                crate::daemon::http::load_or_create_token(&paths.config_dir.join("api.token"))
                    .ok()?;
            let rpc_tx = req_tx.clone();
            let rpc_fn: crate::daemon::http::RpcHandler = Arc::new(move |method, params| {
                let (reply_tx, reply_rx) = channel();
                if rpc_tx
                    .send(Msg::Request {
                        method: method.to_string(),
                        params,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return err("runtime_error", "daemon shutting down", true);
                }
                reply_rx
                    .recv_timeout(Duration::from_secs(60))
                    .unwrap_or_else(|_| err("runtime_error", "timeout", true))
            });
            let ev_hub = hub.clone();
            let ev_fn: crate::daemon::http::EventSubFn = Arc::new(move || {
                let id = ev_hub.next_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = channel();
                ev_hub
                    .subs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, tx);
                rx
            });
            crate::daemon::http::start_http_server(port, tok, rpc_fn, ev_fn).ok()
        });

    let reducer_rl = main_rl.clone();
    let reducer_sock = paths.socket_path();
    let reducer_req_tx = req_tx.clone();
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
            prefetch_rx: None,
            pending_load: None,
            load_gen: 0,
            autoplay_gen: Arc::new(AtomicU64::new(0)),
            last_progress: Instant::now(),
            yt,
            active_radio_seed: row.active_radio_seed,
            active_mood: row.active_mood,
            taste_session_id: None,
            np_tx,
            req_tx: reducer_req_tx,
            enrich_in_flight: Vec::new(),
            last_for_you_fetch_at: 0,
            last_rpc_latency_us: 0,
            last_load_to_play_ms: None,
            load_started_at: None,
            prefetch_hits: 0,
            prefetch_misses: 0,
            audio_cache_hits: 0,
        };
        // Auto-enrich restored bare current track on boot (e.g. raw video ID).
        if let Some(cur) = reducer.app.current_item().map(|q| q.track.clone()) {
            reducer.maybe_enrich_track(&cur);
        }
        loop {
            let wait_ms = if reducer.pending_load.is_some() {
                25
            } else if reducer.app.state == PlayState::Playing {
                400
            } else if reducer.hub.subscriber_count() == 0 {
                // Sleep cleanly up to the idle-timeout deadline (max 30 s) when paused/stopped.
                let last = reducer.last_activity_ms.load(Ordering::Relaxed);
                let timeout_ms = reducer.idle_timeout_secs.saturating_mul(1000);
                let elapsed = now_millis().saturating_sub(last);
                timeout_ms.saturating_sub(elapsed).clamp(100, 30_000)
            } else {
                30_000
            };
            match req_rx.recv_timeout(Duration::from_millis(wait_ms)) {
                Ok(Msg::Request {
                    method,
                    params,
                    reply,
                }) => {
                    let rpc_t0 = Instant::now();
                    let (resp, shutdown_after) = reducer.handle(&method, &params, reply.clone());
                    reducer.last_rpc_latency_us = rpc_t0.elapsed().as_micros() as u64;
                    if let Some(r) = resp {
                        let _ = reply.send(r);
                    }
                    if shutdown_after {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        reducer_rl.stop();
                        let _ = UnixStream::connect(&reducer_sock);
                        break;
                    }
                    if reducer.tick() {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        reducer_rl.stop();
                        let _ = UnixStream::connect(&reducer_sock);
                        break;
                    }
                }
                Ok(Msg::ForYouCandidates(tracks)) => {
                    let mut added = 0usize;
                    for t in tracks {
                        if reducer.db.upsert_track(&t).is_ok() {
                            added += 1;
                        }
                    }
                    if added > 0 {
                        reducer.emit("for_you_updated", json!({ "added": added }));
                    }
                }
                Ok(Msg::HomeResult { reply, result }) => {
                    let now = crate::types::now_unix();
                    let (mut shelves, online, auth_required, error) = match result {
                        Ok(fetched) => {
                            let _ = crate::taste::distill::ingest_shelf_bootstrap(
                                reducer.db.conn(),
                                &fetched,
                                now,
                            );
                            (fetched, true, false, None)
                        }
                        Err(e) => {
                            let auth_req = matches!(e, crate::ytmusic::YtError::AuthRequired(_));
                            let msg = e.message();
                            crate::config::append_log(
                                &reducer.paths,
                                &format!("browse_home failed auth_required={auth_req}: {msg}"),
                            );
                            (Vec::new(), false, auth_req, Some(msg))
                        }
                    };
                    let local_events =
                        crate::taste::distill::real_local_event_count(reducer.db.conn());
                    let artist_scores = crate::taste::all_artist_scores(reducer.db.conn());
                    let mode = crate::taste::distill::decide_taste_mode(local_events, online);
                    for shelf in &mut shelves {
                        shelf.items = crate::taste::distill::rank_shelf_cards(
                            &shelf.items,
                            &artist_scores,
                            mode,
                        );
                    }
                    let mode_str = match mode {
                        crate::taste::distill::TasteMode::Cold => "cold",
                        crate::taste::distill::TasteMode::Warm => "warm",
                        crate::taste::distill::TasteMode::Owned => "owned",
                    };
                    let _ = reply.send(ok(json!({
                        "mode": mode_str,
                        "offline": !online,
                        "auth_required": auth_required,
                        "error": error,
                        "shelves": shelves,
                    })));
                }
                Ok(Msg::EnrichedTrack(track)) => {
                    reducer.apply_enriched_track(track);
                }
                Ok(Msg::Shutdown) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if reducer_shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    if reducer.tick() {
                        reducer_shutdown.store(true, Ordering::Relaxed);
                        reducer_rl.stop();
                        let _ = UnixStream::connect(&reducer_sock);
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        reducer.backend.stop();
        reducer.persist();
    });

    // Accept loop runs on a background thread so the main thread stays free to
    // pump the macOS CFRunLoop for MPRemoteCommandCenter (F8 / media keys).
    let accept_tx = req_tx.clone();
    let accept_hub = hub.clone();
    let accept_sd = shutdown.clone();
    let accept_act = activity.clone();
    let accept_handle = std::thread::spawn(move || loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if accept_sd.load(Ordering::Relaxed) {
                    break;
                }
                let tx = accept_tx.clone();
                let h = accept_hub.clone();
                let sd = accept_sd.clone();
                let act = accept_act.clone();
                std::thread::spawn(move || handle_conn(stream, tx, h, sd, act));
            }
            Err(_) => {
                if accept_sd.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });

    // Main thread: pump macOS CFRunLoop + bridge Now Playing & media keys.
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        while let Ok(upd) = np_rx.try_recv() {
            match upd {
                NowPlayingUpdate::Metadata {
                    title,
                    artist,
                    album,
                    duration_secs,
                    cover_url,
                } => {
                    // Use bounded local 128px cached PNG when available to avoid ~13 MB
                    // reclaimable remote Image IO inside macOS Now Playing.
                    let local_cover = cover_url.as_deref().and_then(|url| {
                        crate::ui::kitty_art::ensure_art_png_sized(&paths.cache_dir, url, 128)
                            .ok()
                            .map(|p| format!("file://{}", p.to_string_lossy()))
                    });
                    now_playing.update_metadata(
                        &title,
                        artist.as_deref(),
                        album.as_deref(),
                        duration_secs,
                        local_cover.as_deref().or(cover_url.as_deref()),
                    );
                }
                NowPlayingUpdate::Playback { playing, pos_secs } => {
                    now_playing.update_playback(playing, pos_secs);
                }
            }
        }
        while let Some(ev) = now_playing.try_recv() {
            let method = match ev {
                crate::media::MediaKeyEvent::Play => "resume",
                crate::media::MediaKeyEvent::Pause => "pause",
                crate::media::MediaKeyEvent::Toggle => "toggle",
                crate::media::MediaKeyEvent::Next => "next",
                crate::media::MediaKeyEvent::Previous => "prev",
                crate::media::MediaKeyEvent::Stop => "stop",
            };
            let (reply_tx, _reply_rx) = channel();
            let _ = req_tx.send(Msg::Request {
                method: method.to_string(),
                params: json!({ "actor": "human" }),
                reply: reply_tx,
            });
        }
        pump_macos_runloop(30.0);
    }

    hub.closed.store(true, Ordering::Relaxed);
    hub.subs.lock().unwrap().clear();
    let _ = UnixStream::connect(paths.socket_path());
    drop(http_srv);
    drop(req_tx);
    let _ = accept_handle.join();
    let _ = reducer_handle.join();
    let _ = std::fs::remove_file(paths.socket_path());
    crate::config::append_log(&paths, "oded stopped");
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
        std::fs::write("/tmp/ode-test-input.flac", b"fake").unwrap();
        let local = track_from_input("/tmp/ode-test-input.flac").unwrap();
        assert_eq!(local.source, "local");
        assert!(track_from_input("some random query words").is_err());
        assert!(track_from_input("https://music.youtube.com/playlist?list=PLxxxx").is_err());
    }

    #[test]
    fn for_you_seed_uses_canonical_youtube_music_source() {
        let current = Track::yt("current_seed");
        assert_eq!(current.source, crate::types::YOUTUBE_MUSIC_SOURCE);
        assert!(current.is_youtube_music());
        assert_eq!(
            Reducer::select_for_you_seed(Some(&current), &[]),
            Some("current_seed".to_string())
        );

        let candidate = crate::taste::Candidate {
            track: Track::yt("candidate_seed"),
            mood_tag: None,
            seed_origin: Some("local".to_string()),
        };
        let local_current = Track::local("/tmp/ode-local-seed.flac", None);
        assert_eq!(
            Reducer::select_for_you_seed(Some(&local_current), std::slice::from_ref(&candidate)),
            Some("candidate_seed".to_string())
        );

        let mut legacy_current = Track::yt("legacy_current");
        legacy_current.source = "yt".to_string();
        let mut legacy_candidate = Track::yt("legacy_candidate");
        legacy_candidate.source = "yt".to_string();
        let legacy = crate::taste::Candidate {
            track: legacy_candidate,
            mood_tag: None,
            seed_origin: Some("local".to_string()),
        };
        assert_eq!(
            Reducer::select_for_you_seed(Some(&legacy_current), std::slice::from_ref(&legacy)),
            None
        );
    }

    #[test]
    fn hub_broadcast_prunes_disconnected_subscribers() {
        let hub = Hub::new();
        let (tx1, rx1) = channel();
        let (tx2, _rx2) = channel();
        {
            let mut subs = hub.subs.lock().unwrap();
            subs.insert(1, tx1);
            subs.insert(2, tx2);
        }
        assert_eq!(hub.subscriber_count(), 2);
        drop(rx1);
        hub.broadcast("{\"event\":\"ping\"}".to_string());
        assert_eq!(hub.subscriber_count(), 1);
    }

    #[test]
    fn ipc_bounded_line_rejects_oversized_and_allows_valid() {
        let ok_data = b"{\"method\":\"status\"}\n";
        let mut cursor = std::io::Cursor::new(&ok_data[..]);
        assert!(read_ipc_line_bounded(&mut cursor, 64).is_ok());

        let big_data = [b'a'; 128];
        let mut big_cursor = std::io::Cursor::new(&big_data[..]);
        assert_eq!(
            read_ipc_line_bounded(&mut big_cursor, 64),
            Err("line_too_large")
        );
    }
}
