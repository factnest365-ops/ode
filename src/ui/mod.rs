//! Attachable `ratatui` TUI client (zero direct DB/mpv/ffmpeg ownership).
//!
//! Connects purely over `<state>/ode.sock`. Closing the UI leaves `oded`
//! playing uninterrupted at 0 MB UI overhead.

pub mod art_grid;
pub mod client;
pub mod fx;
pub mod hit;
pub mod kitty_art;
pub mod state;
pub mod theme;
pub mod views;

use crate::config::Paths;
use client::{SocketClient, UiEvent};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as CEvent, KeyCode, KeyEvent,
    KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use serde_json::{json, Value};
pub use state::{ActiveTab, UiState};
use std::io;
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
pub use theme::{ColorMode, Theme, ThemeKind};
pub use views::{artwork_layout, render, render_with_hits};

/// Background RPC completion sent back to the UI loop so the terminal never
/// freezes waiting on `oded` and daemon errors are NEVER silently swallowed.
pub struct ActionOutcome {
    pub method: String,
    pub resp: Result<Value, String>,
}

/// Canonical parameter builder shared between keybinds, palette, and tests.
/// Guarantees UI payloads ALWAYS match `src/daemon/server.rs` contracts.
pub fn build_action_params(action: &str) -> Option<(&'static str, Value)> {
    match action {
        "toggle" => Some(("toggle", json!({}))),
        "next" => Some(("next", json!({}))),
        "prev" => Some(("prev", json!({}))),
        "stop" => Some(("stop", json!({}))),
        "undo" => Some(("undo", json!({}))),
        "seek:back" => Some(("seek", json!({ "delta": -10.0 }))),
        "seek:fwd" => Some(("seek", json!({ "delta": 10.0 }))),
        "vol:up" => Some(("volume", json!({ "delta": 5 }))),
        "vol:down" => Some(("volume", json!({ "delta": -5 }))),
        "normalize:on" => Some(("normalize", json!({ "value": "on" }))),
        "normalize:off" => Some(("normalize", json!({ "value": "off" }))),
        "shuffle:toggle" => Some(("queue_shuffle", json!({ "mode": "toggle" }))),
        "for_you:enqueue" => Some(("for_you", json!({ "count": 25, "enqueue": true }))),
        "clear:played" => Some(("queue_clear", json!({ "played": true }))),
        "sleep:30" => Some(("sleep", json!({ "minutes": 30 }))),
        "sleep:60" => Some(("sleep", json!({ "minutes": 60 }))),
        "sleep:off" => Some(("sleep", json!({ "minutes": null }))),
        s if s.starts_with("eq:") => Some(("eq", json!({ "preset": &s[3..] }))),
        _ => None,
    }
}

fn spawn_human_action(
    paths: &Paths,
    action_tx: &Sender<ActionOutcome>,
    method: &str,
    mut params: Value,
) {
    if let Some(obj) = params.as_object_mut() {
        obj.entry("actor")
            .or_insert_with(|| Value::String("human".to_string()));
    }
    let p = paths.clone();
    let tx = action_tx.clone();
    let m = method.to_string();
    std::thread::spawn(move || {
        let client = SocketClient::new(p);
        let resp = client.call(&m, params);
        let _ = tx.send(ActionOutcome { method: m, resp });
    });
}

fn spawn_library_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    let p = paths.clone();
    let tx = action_tx.clone();
    std::thread::spawn(move || {
        let client = SocketClient::new(p);
        let playlists = client.call("playlist.ls", json!({}));
        let likes = client.call("yt.likes", json!({ "limit": 30 }));
        let mut items = Vec::new();
        if let Ok(v) = playlists {
            if let Some(arr) = v.pointer("/data/items").and_then(Value::as_array) {
                for pl in arr {
                    if let (Some(id), Some(name)) = (
                        pl.get("id").and_then(Value::as_i64),
                        pl.get("name").and_then(Value::as_str),
                    ) {
                        let count = pl.get("item_count").and_then(Value::as_i64).unwrap_or(0);
                        items.push(json!({
                            "section": "playlist",
                            "id": id.to_string(),
                            "title": name,
                            "subtitle": format!("{count} tracks"),
                        }));
                    }
                }
            }
        }
        if let Ok(v) = likes {
            if let Some(arr) = v.pointer("/data/items").and_then(Value::as_array) {
                for t in arr {
                    if let (Some(id), Some(title)) = (
                        t.get("source_id").and_then(Value::as_str),
                        t.get("title").and_then(Value::as_str),
                    ) {
                        items.push(json!({
                            "section": "like",
                            "id": id,
                            "title": title,
                            "subtitle": t.get("artist").and_then(Value::as_str).unwrap_or(""),
                        }));
                    }
                }
            }
        }
        let _ = tx.send(ActionOutcome {
            method: "__library".to_string(),
            resp: Ok(json!({ "ok": true, "data": { "items": items } })),
        });
    });
}

fn spawn_lyrics_refresh(state: &UiState, paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    if state.current.is_none() {
        return;
    }
    spawn_human_action(paths, action_tx, "lyrics", json!({ "id": "current" }));
}

fn spawn_activity_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "audit", json!({ "limit": 40 }));
}

fn spawn_playlists_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "playlist.ls", json!({}));
}

fn spawn_for_you_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "for_you", json!({ "count": 25 }));
}

fn spawn_home_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "home", json!({}));
}

fn spawn_explore_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "explore", json!({}));
}

/// Attach the interactive TUI to the running daemon over Unix socket.
pub fn run_tui(paths: &Paths) -> Result<(), String> {
    let client = SocketClient::new(paths.clone());
    let mut state = UiState::default();

    // Initial snapshot before entering alt screen.
    if let Ok(resp) = client.call("status", json!({})) {
        if let Some(d) = resp.get("data") {
            state.apply_status(d);
        }
    }
    if let Ok(resp) = client.call("queue_ls", json!({ "limit": 100 })) {
        if let Some(arr) = resp
            .pointer("/data/items")
            .or_else(|| resp.get("data"))
            .and_then(Value::as_array)
        {
            state.apply_event("queue_updated", &json!({ "items": arr }));
        }
    }
    refresh_proposals(&mut state, &client);
    let rx = client.subscribe_events();
    let (action_tx, action_rx) = channel::<ActionOutcome>();
    spawn_lyrics_refresh(&state, paths, &action_tx);
    spawn_playlists_refresh(paths, &action_tx);
    spawn_for_you_refresh(paths, &action_tx);
    spawn_home_refresh(paths, &action_tx);
    let mode = ColorMode::detect();
    let use_kitty_art = kitty_art::supports_kitty_graphics();
    let cache_dir = paths.cache_dir.clone();
    let mut last_art_url: Option<String> = None;
    let mut last_accent_url: Option<String> = None;
    let mut cached_art_path: Option<(String, std::path::PathBuf)> = None;
    let mut last_art_state: Option<(String, u16, u16, u16, u16)> = None;
    let mut art_visible = false;
    let mut hits = hit::HitMap::new();
    let mut fx = fx::StudioFx::new_with_intro();
    let mut art_pool = art_grid::ArtGridPool::new(24);
    let mut in_flight_grid_art: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let (grid_art_tx, grid_art_rx) = channel::<String>();
    let mut last_tick = std::time::Instant::now();
    let mut pending_art: Option<(
        String,
        std::sync::mpsc::Receiver<Option<std::path::PathBuf>>,
    )> = None;

    enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("enter alt screen: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("init terminal: {e}"))?;

    let result = (|| -> Result<(), String> {
        loop {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    UiEvent::DaemonEvent { name, data } => {
                        let is_track_change = name == "track_changed";
                        let is_for_you_update = name == "for_you_updated";
                        state.apply_event(&name, &data);
                        if is_track_change {
                            if state
                                .status_message
                                .as_deref()
                                .map(|m| m.starts_with("ERR") || m.starts_with("Loading:"))
                                .unwrap_or(false)
                            {
                                state.status_message = None;
                            }
                            spawn_lyrics_refresh(&state, paths, &action_tx);
                        } else if is_for_you_update && !state.for_you_loading {
                            state.for_you_loading = true;
                            spawn_for_you_refresh(paths, &action_tx);
                        }
                    }
                    UiEvent::Disconnected(msg) => {
                        state.connected = false;
                        state.status_message = Some(format!("Disconnected: {msg}"));
                    }
                }
            }
            // Handle all background RPC outcomes without blocking the UI thread
            // and without silently swallowing daemon errors.
            while let Ok(outcome) = action_rx.try_recv() {
                match outcome.resp {
                    Ok(v) => {
                        if v.get("ok").and_then(Value::as_bool) == Some(false) {
                            let code = v
                                .pointer("/error/code")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            // Switching songs or pausing mid-resolve cancels the superseded request;
                            // that is normal user behavior, never a red error banner.
                            if code != "cancelled" {
                                let msg = v
                                    .pointer("/error/message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("request rejected");
                                state.status_message =
                                    Some(format!("ERR ({}): {msg}", outcome.method));
                            }
                        } else if let Some(d) = v.get("data") {
                            match outcome.method.as_str() {
                                "status" | "toggle" | "pause" | "resume" | "stop" | "next"
                                | "prev" | "play" | "queue.jump" => {
                                    state.apply_status(d);
                                    if state
                                        .status_message
                                        .as_deref()
                                        .map(|m| m.starts_with("ERR") || m.starts_with("Loading:"))
                                        .unwrap_or(false)
                                    {
                                        state.status_message = None;
                                    }
                                }
                                "lyrics" => {
                                    if let Some(lrc) = d.get("synced_lrc").and_then(Value::as_str) {
                                        state.synced_lyrics = state::parse_lrc(lrc);
                                    }
                                    if let Some(plain) = d.get("plain_text").and_then(Value::as_str)
                                    {
                                        state.plain_lyrics = Some(plain.to_string());
                                    }
                                }
                                "search" => {
                                    if let Some(arr) = d.get("items").and_then(Value::as_array) {
                                        state.browse_results = arr
                                            .iter()
                                            .filter_map(|it| {
                                                Some(state::BrowseResult {
                                                    kind: it.get("kind")?.as_str()?.to_string(),
                                                    id: it
                                                        .get("source_id")
                                                        .or_else(|| it.get("browse_id"))?
                                                        .as_str()?
                                                        .to_string(),
                                                    title: it.get("title")?.as_str()?.to_string(),
                                                    subtitle: it
                                                        .get("artist")
                                                        .or_else(|| it.get("subtitle"))
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    artwork_url: it
                                                        .get("artwork_url")
                                                        .and_then(Value::as_str)
                                                        .map(|s| s.to_string()),
                                                })
                                            })
                                            .collect();
                                        state.browse_cursor = 0;
                                        state.status_message = Some(format!(
                                            "Found {} results",
                                            state.browse_results.len()
                                        ));
                                    }
                                }
                                "import_spotify" => {
                                    let matched = d
                                        .get("matched")
                                        .and_then(Value::as_array)
                                        .map(|a| a.len())
                                        .unwrap_or(0);
                                    let title = d
                                        .get("playlist_title")
                                        .and_then(Value::as_str)
                                        .unwrap_or("Spotify playlist");
                                    state.status_message =
                                        Some(format!("Imported {title} ({matched} matched)"));
                                }
                                "__library" => {
                                    if let Some(arr) = d.get("items").and_then(Value::as_array) {
                                        state.library_items = arr
                                            .iter()
                                            .filter_map(|it| {
                                                serde_json::from_value::<state::LibraryEntry>(
                                                    it.clone(),
                                                )
                                                .ok()
                                            })
                                            .collect();
                                        if state.library_cursor >= state.library_items.len() {
                                            state.library_cursor =
                                                state.library_items.len().saturating_sub(1);
                                        }
                                    }
                                }
                                "for_you" => {
                                    state.for_you_loading = false;
                                    if let Some(arr) = d.get("items").and_then(Value::as_array) {
                                        state.for_you_items = arr
                                            .iter()
                                            .filter_map(|it| {
                                                let tr = it.get("track")?;
                                                let src = tr
                                                    .get("source")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("yt")
                                                    .to_string();
                                                let input = if src == "local" {
                                                    tr.get("source_url")?.as_str()?.to_string()
                                                } else {
                                                    tr.get("source_id")?.as_str()?.to_string()
                                                };
                                                Some(state::ForYouItem {
                                                    track_id: tr.get("id")?.as_str()?.to_string(),
                                                    source: src,
                                                    input,
                                                    title: tr.get("title")?.as_str()?.to_string(),
                                                    artist: tr
                                                        .get("artist")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("Unknown")
                                                        .to_string(),
                                                    duration_secs: tr
                                                        .get("duration_secs")
                                                        .and_then(Value::as_i64),
                                                    reason: it
                                                        .get("reason")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("taste")
                                                        .to_string(),
                                                    artwork_url: tr
                                                        .get("artwork_url")
                                                        .and_then(Value::as_str)
                                                        .map(|s| s.to_string()),
                                                })
                                            })
                                            .collect();
                                        state.for_you_cursor = 0;
                                    }
                                    if let Some(b) = d.get("time_bucket").and_then(Value::as_str) {
                                        let pivot = d
                                            .get("pivot_needed")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        state.for_you_context = Some(if pivot {
                                            format!("{b} · mood pivot active")
                                        } else {
                                            format!("{b} · local taste")
                                        });
                                    }
                                    if d.get("enqueued").and_then(Value::as_bool) == Some(true) {
                                        let n = d.get("count").and_then(Value::as_u64).unwrap_or(0);
                                        state.status_message =
                                            Some(format!("Queued {n} For You tracks"));
                                    }
                                }
                                "taste.like" => {
                                    let t = d.get("title").and_then(Value::as_str).unwrap_or("");
                                    state.status_message = Some(format!("Liked (local): {t}"));
                                }
                                "taste.dislike" => {
                                    let t = d.get("title").and_then(Value::as_str).unwrap_or("");
                                    let pivot = d
                                        .get("pivot_needed")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    state.status_message = Some(if pivot {
                                        format!("Skipped & pivoting vibe: {t}")
                                    } else {
                                        format!("Disliked (local): {t}")
                                    });
                                }
                                "playlist.ls" => {
                                    if let Some(arr) = d.get("items").and_then(Value::as_array) {
                                        state.sidebar_playlists = arr
                                            .iter()
                                            .filter_map(|p| {
                                                Some(state::PlaylistSummary {
                                                    id: p.get("id")?.as_i64()?,
                                                    name: p.get("name")?.as_str()?.to_string(),
                                                    item_count: p
                                                        .get("item_count")
                                                        .and_then(Value::as_i64)
                                                        .unwrap_or(0),
                                                })
                                            })
                                            .collect();
                                    }
                                }
                                "playlist.show" => {
                                    let id = d.get("id").and_then(Value::as_i64).unwrap_or(0);
                                    let name = d
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("Playlist")
                                        .to_string();
                                    let items = d
                                        .get("items")
                                        .and_then(Value::as_array)
                                        .cloned()
                                        .unwrap_or_default();
                                    let tracks: Vec<state::PlaylistTrack> = items
                                        .iter()
                                        .filter_map(|t| {
                                            let title = t.get("title")?.as_str()?.to_string();
                                            let id = t.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                                            let artist = t.get("artist").and_then(Value::as_str).unwrap_or("").to_string();
                                            let input = t.get("canonical_url").and_then(Value::as_str)
                                                .map(|s| s.to_string())
                                                .filter(|s| !s.is_empty())
                                                .or_else(|| t.get("input").and_then(Value::as_str).map(|s| s.to_string()))
                                                .unwrap_or_else(|| if id.is_empty() { title.clone() } else { format!("https://music.youtube.com/watch?v={id}") });
                                            Some(state::PlaylistTrack {
                                                id,
                                                title,
                                                artist,
                                                duration_secs: t.get("duration_secs").and_then(Value::as_i64),
                                                input,
                                            })
                                        })
                                        .collect();
                                    state.active_playlist =
                                        Some(state::ActivePlaylist { id, name, tracks });
                                    state.active_playlist_cursor = 0;
                                    state.tab = ActiveTab::Playlist;
                                    state.queue_focus = false;
                                }
                                "playlist.create" => {
                                    let name =
                                        d.get("name").and_then(Value::as_str).unwrap_or("Playlist");
                                    state.status_message =
                                        Some(format!("Created playlist: {name}"));
                                    spawn_playlists_refresh(paths, &action_tx);
                                }
                                "home" | "explore" => {
                                    if d.get("auth_required").and_then(Value::as_bool) == Some(true)
                                    {
                                        state.status_message = Some(
                                            "YT Music cookies not configured — run `ode yt status`"
                                                .to_string(),
                                        );
                                    }
                                    if let Some(arr) = d.get("shelves").and_then(Value::as_array) {
                                        let shelves: Vec<crate::ytmusic::home::HomeShelf> = arr
                                            .iter()
                                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                            .collect();
                                        if !shelves.is_empty() || outcome.method == "home" {
                                            state.home_shelves = shelves;
                                            state.home_scroll = 0;
                                        }
                                    }
                                }
                                "audit" => {
                                    if let Some(arr) = d.get("items").and_then(Value::as_array) {
                                        state.audit_log = arr
                                            .iter()
                                            .filter_map(|a| {
                                                Some(state::AuditLine {
                                                    id: a.get("id")?.as_i64()?,
                                                    actor: a.get("actor")?.as_str()?.to_string(),
                                                    action: a.get("action")?.as_str()?.to_string(),
                                                    result: a
                                                        .get("result")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("ok")
                                                        .to_string(),
                                                })
                                            })
                                            .collect();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(e) => {
                        state.status_message = Some(format!("ERR ({}): {e}", outcome.method));
                    }
                }
            }
            let theme = Theme::build(state.theme_kind, mode);
            let now = std::time::Instant::now();
            let elapsed = now.saturating_duration_since(last_tick);
            last_tick = now;
            let mut drew_size = (0u16, 0u16);
            terminal
                .draw(|f| {
                    let a = f.area();
                    drew_size = (a.width, a.height);
                    render_with_hits(f, &state, &theme, &mut hits);
                    fx.process(elapsed, f.buffer_mut(), a);
                })
                .map_err(|e| format!("draw error: {e}"))?;

            if use_kitty_art {
                while let Ok(done_url) = grid_art_rx.try_recv() {
                    in_flight_grid_art.remove(&done_url);
                }

                let full_area = ratatui::layout::Rect::new(0, 0, drew_size.0, drew_size.1);
                // Virtualized inline card art pool (Home Bento shelves and Search cards; cleared on tab switch/scroll).
                let grid_slots = if fx.intro_active() || state.mini_mode {
                    Vec::new()
                } else if state.tab == ActiveTab::NowPlaying
                    && !state.session_queue_active
                    && !state.fullscreen_mode
                {
                    let center = views::center_stage_rect(full_area, &state);
                    views::home::collect_art_slots(center, &state)
                } else if state.tab == ActiveTab::ForYou {
                    let center = views::center_stage_rect(full_area, &state);
                    views::collect_for_you_art_slots(center, &state)
                } else if state.tab == ActiveTab::Browse {
                    let center = views::center_stage_rect(full_area, &state);
                    views::collect_browse_art_slots(center, &state)
                } else {
                    Vec::new()
                };

                // Only commit slots whose PNG is already cached on disk so newly
                // downloaded thumbnails are NEVER permanently skipped by the pool.
                let mut ready_slots = Vec::with_capacity(grid_slots.len());
                for slot in grid_slots {
                    if kitty_art::cached_art_png_sized(&cache_dir, &slot.url, slot.size_px)
                        .is_some()
                    {
                        ready_slots.push(slot);
                    } else if in_flight_grid_art.insert(slot.url.clone()) {
                        let cd = cache_dir.clone();
                        let u_bg = slot.url.clone();
                        let sz = slot.size_px;
                        let gtx = grid_art_tx.clone();
                        std::thread::spawn(move || {
                            let _ = kitty_art::ensure_art_png_sized(&cd, &u_bg, sz);
                            let _ = gtx.send(u_bg);
                        });
                    }
                }

                let (to_draw, to_evict) = art_pool.sync_visible(&ready_slots);
                if !to_evict.is_empty() {
                    art_grid::emit_slot_clear_commands(terminal.backend_mut(), &to_evict);
                }
                for (id, slot) in to_draw {
                    if let Some(path) =
                        kitty_art::cached_art_png_sized(&cache_dir, &slot.url, slot.size_px)
                    {
                        kitty_art::emit_kitty_art(
                            terminal.backend_mut(),
                            &path,
                            slot.rect.x + 1,
                            slot.rect.y + 1,
                            slot.rect.width,
                            slot.rect.height,
                            id,
                        );
                    }
                }

                let art_slot = if fx.intro_active() {
                    None
                } else {
                    artwork_layout(full_area, &state)
                };
                let cur_url = state.active_artwork_url();
                let art_px = kitty_art::preferred_art_size_px();
                if cur_url != last_art_url {
                    last_art_url = cur_url.clone();
                    pending_art = None;
                    cached_art_path = None;
                    last_art_state = None;
                    if let Some(u) = cur_url.clone() {
                        // Fast path: cached PNG paints synchronously on frame 1!
                        if let Some(p) = kitty_art::cached_art_png_sized(&cache_dir, &u, art_px) {
                            if last_accent_url.as_deref() != Some(u.as_str()) {
                                state.accent_rgb = fx::extract_accent_from_png(&p);
                                last_accent_url = Some(u.clone());
                            }
                            cached_art_path = Some((u, p));
                        } else {
                            let (atx, arx) = std::sync::mpsc::channel();
                            let cd = cache_dir.clone();
                            let u_bg = u.clone();
                            std::thread::spawn(move || {
                                let _ = atx
                                    .send(kitty_art::ensure_art_png_sized(&cd, &u_bg, art_px).ok());
                            });
                            pending_art = Some((u, arx));
                        }
                    } else if art_visible {
                        kitty_art::clear_kitty_art(terminal.backend_mut(), 777);
                        art_visible = false;
                    }
                }
                if let Some((u, arx)) = &pending_art {
                    if let Ok(opt_path) = arx.try_recv() {
                        let key = u.clone();
                        pending_art = None;
                        if let Some(p) = opt_path {
                            if last_accent_url.as_deref() != Some(key.as_str()) {
                                state.accent_rgb = fx::extract_accent_from_png(&p);
                                last_accent_url = Some(key.clone());
                            }
                            cached_art_path = Some((key, p));
                        }
                    }
                }
                match (art_slot, &cached_art_path) {
                    (Some(slot), Some((url, path))) => {
                        let want = (url.clone(), slot.x, slot.y, slot.width, slot.height);
                        if last_art_state.as_ref() != Some(&want) {
                            kitty_art::emit_kitty_art(
                                terminal.backend_mut(),
                                path,
                                slot.x + 1,
                                slot.y + 1,
                                slot.width,
                                slot.height,
                                777,
                            );
                            last_art_state = Some(want);
                            art_visible = true;
                        }
                    }
                    _ => {
                        if art_visible {
                            kitty_art::clear_kitty_art(terminal.backend_mut(), 777);
                            art_visible = false;
                            last_art_state = None;
                        }
                    }
                }
            }

            let poll_ms = if fx.intro_active() || state.state == crate::types::PlayState::Playing {
                33
            } else if pending_art.is_some() || !in_flight_grid_art.is_empty() {
                40
            } else {
                500
            };
            if event::poll(Duration::from_millis(poll_ms)).map_err(|e| e.to_string())? {
                let area = ratatui::layout::Rect::new(0, 0, drew_size.0, drew_size.1);
                let wide = views::is_wide_layout(area);
                let prev_tab = state.tab;
                match event::read().map_err(|e| e.to_string())? {
                    CEvent::Key(key) => {
                        fx.skip_intro();
                        if handle_key(&mut state, paths, &action_tx, key, wide) {
                            break;
                        }
                    }
                    CEvent::Mouse(mouse) => {
                        if matches!(mouse.kind, MouseEventKind::Down(_)) {
                            fx.skip_intro();
                        }
                        handle_mouse(
                            &mut state, paths, &action_tx, mouse, area, wide, &hits, &mut fx,
                        );
                    }
                    _ => {}
                }
                if state.tab != prev_tab {
                    fx.trigger_tab_transition();
                }
            }
        }
        Ok(())
    })();

    if use_kitty_art {
        let cleared = art_pool.clear_all();
        art_grid::emit_slot_clear_commands(terminal.backend_mut(), &cleared);
        kitty_art::clear_kitty_art(terminal.backend_mut(), 777);
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = terminal.show_cursor();
    result
}

#[allow(clippy::too_many_arguments)]
fn handle_mouse(
    state: &mut UiState,
    paths: &Paths,
    action_tx: &Sender<ActionOutcome>,
    mouse: MouseEvent,
    area: ratatui::layout::Rect,
    wide: bool,
    hits: &hit::HitMap,
    fx: &mut fx::StudioFx,
) {
    use hit::HitTarget;
    match mouse.kind {
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
            let Some((rect, target)) = hits.hit(mouse.column, mouse.row) else {
                return;
            };
            match target {
                HitTarget::OverlayClose => {
                    state.palette_open = false;
                    state.help_open = false;
                    state.inspect_proposal = false;
                }
                HitTarget::PaletteRow(idx) => {
                    state.palette_cursor = idx;
                    let matches = state.filtered_palette();
                    if let Some(act) = matches.get(idx) {
                        run_palette_action(state, paths, action_tx, act.id);
                    }
                    state.palette_open = false;
                }
                HitTarget::ToggleSidebar => {
                    state.sidebar_open = !state.sidebar_open;
                }
                HitTarget::FocusSearch => {
                    state.browse_editing = true;
                }
                HitTarget::ToggleRightPanel => {
                    if wide {
                        state.queue_rail_open = !state.queue_rail_open;
                        if !state.queue_rail_open {
                            state.queue_focus = false;
                        }
                    } else {
                        state.queue_drawer_open = !state.queue_drawer_open;
                        state.queue_focus = state.queue_drawer_open;
                    }
                }
                HitTarget::ToggleFullscreen => {
                    state.fullscreen_mode = !state.fullscreen_mode;
                    if state.fullscreen_mode {
                        state.mini_mode = false;
                        state.tab = ActiveTab::NowPlaying;
                    }
                    fx.trigger_tab_transition();
                }
                HitTarget::ToggleMini => {
                    state.mini_mode = !state.mini_mode;
                    if state.mini_mode {
                        state.fullscreen_mode = false;
                    }
                    fx.trigger_tab_transition();
                }
                HitTarget::ToggleEq => {
                    state.eq_open = !state.eq_open;
                }
                HitTarget::EqPreset(idx) => {
                    if let Some(&preset) = crate::types::EqPreset::ALL.get(idx) {
                        state.eq_index = idx;
                        state.eq = preset;
                        let p = preset.as_str();
                        spawn_human_action(paths, action_tx, "eq", json!({ "preset": p }));
                        state.status_message = Some(format!("EQ: {p}"));
                    }
                }
                HitTarget::NavTab(tab) => {
                    state.tab = tab;
                    state.queue_focus = tab == ActiveTab::Queue;
                    match tab {
                        ActiveTab::Lyrics => spawn_lyrics_refresh(state, paths, action_tx),
                        ActiveTab::ForYou => {
                            spawn_explore_refresh(paths, action_tx);
                            if state.for_you_items.is_empty() {
                                state.for_you_loading = true;
                                spawn_for_you_refresh(paths, action_tx);
                            }
                        }
                        ActiveTab::Library => spawn_library_refresh(paths, action_tx),
                        ActiveTab::Activity => spawn_activity_refresh(paths, action_tx),
                        _ => {}
                    }
                }
                HitTarget::Playlist(pl_id) => {
                    state.status_message = Some(format!("Loading playlist #{pl_id}…"));
                    spawn_human_action(
                        paths,
                        action_tx,
                        "playlist.show",
                        json!({ "playlist": pl_id.to_string() }),
                    );
                }
                HitTarget::NewPlaylist => {
                    state.creating_playlist = true;
                    state.new_playlist_name.clear();
                }
                HitTarget::PlaylistPlayAll => {
                    if let Some(pl) = &state.active_playlist {
                        if let Some(first) = pl.tracks.first() {
                            state.session_queue_active = true;
                            spawn_human_action(
                                paths,
                                action_tx,
                                "play",
                                json!({ "input": first.input }),
                            );
                            for t in pl.tracks.iter().skip(1) {
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "queue.add",
                                    json!({ "input": t.input, "next": false }),
                                );
                            }
                            state.status_message = Some(format!("Playing: {}", pl.name));
                        }
                    }
                }
                HitTarget::PlaylistTrackRow(idx) => {
                    if let Some(pl) = &state.active_playlist {
                        if let Some(t) = pl.tracks.get(idx) {
                            state.session_queue_active = true;
                            fx.trigger_pulse(rect);
                            spawn_human_action(
                                paths,
                                action_tx,
                                "play",
                                json!({ "input": t.input }),
                            );
                            state.status_message = Some(format!("Loading: {}", t.title));
                            state.active_playlist_cursor = idx;
                        }
                    }
                }
                HitTarget::RightTab(rt) => {
                    state.right_tab = rt;
                    if rt == state::RightTab::Lyrics {
                        spawn_lyrics_refresh(state, paths, action_tx);
                    }
                }
                HitTarget::ShelfCard { shelf, item } => {
                    fx.trigger_pulse(rect);
                    if let Some(card) = state
                        .home_shelves
                        .get(shelf)
                        .and_then(|s| s.items.get(item))
                        .cloned()
                    {
                        if let Some(vid) = card.video_id {
                            state.session_queue_active = true;
                            state.tab = ActiveTab::NowPlaying;
                            state.queue_focus = false;
                            spawn_human_action(
                                paths,
                                action_tx,
                                "play",
                                json!({ "input": vid, "replace_queue": true }),
                            );
                            state.status_message = Some(format!("Loading: {}", card.title));
                        } else if let Some(bid) = card.browse_id {
                            let rpc = match card.kind {
                                crate::ytmusic::home::CardKind::Album => "browse.album",
                                crate::ytmusic::home::CardKind::Artist => "browse.artist",
                                _ => "browse.playlist",
                            };
                            state.status_message = Some(format!("Opening: {}", card.title));
                            spawn_human_action(paths, action_tx, rpc, json!({ "id": bid }));
                        }
                    }
                }
                HitTarget::SearchFilter(idx) => {
                    let chip = state::SearchFilterChip::from_index(idx);
                    state.search_filter = chip;
                    fx.trigger_pulse(rect);
                    let q = state.browse_query.trim().to_string();
                    if !q.is_empty() {
                        let limit = if chip == state::SearchFilterChip::Playlists {
                            25
                        } else {
                            20
                        };
                        let mut params = json!({ "query": q, "limit": limit });
                        if let Some(f) = chip.filter_param() {
                            if let Some(obj) = params.as_object_mut() {
                                obj.insert("type".to_string(), Value::String(f.to_string()));
                            }
                        }
                        spawn_human_action(paths, action_tx, "search", params);
                        state.status_message = Some(format!("Searching {} ({q})...", chip.label()));
                    }
                }
                HitTarget::MoodChip(idx) => {
                    state.active_mood_chip = idx;
                    let mood = if idx == 0 {
                        None
                    } else {
                        state::MOOD_CHIPS.get(idx).map(|s| s.to_lowercase())
                    };
                    state.for_you_loading = true;
                    spawn_human_action(
                        paths,
                        action_tx,
                        "for_you",
                        json!({ "count": 25, "mood": mood }),
                    );
                }
                HitTarget::SeekBar => {
                    if let Some(dur) = state.duration_secs {
                        if dur > 0.0 {
                            let rel = (mouse.column.saturating_sub(rect.x)) as f64
                                / rect.width.max(1) as f64;
                            let target_pos = (rel.clamp(0.0, 1.0) * dur).round();
                            spawn_human_action(
                                paths,
                                action_tx,
                                "seek",
                                json!({ "sec": target_pos }),
                            );
                            state.position_secs = target_pos;
                        }
                    }
                }
                HitTarget::Prev => spawn_human_action(paths, action_tx, "prev", json!({})),
                HitTarget::Toggle => spawn_human_action(paths, action_tx, "toggle", json!({})),
                HitTarget::Next => spawn_human_action(paths, action_tx, "next", json!({})),
                HitTarget::Like => {
                    spawn_human_action(paths, action_tx, "taste.like", json!({ "id": "current" }))
                }
                HitTarget::Dislike => spawn_human_action(
                    paths,
                    action_tx,
                    "taste.dislike",
                    json!({ "id": "current", "skip": true }),
                ),
                HitTarget::Shuffle => spawn_human_action(
                    paths,
                    action_tx,
                    "queue_shuffle",
                    json!({ "mode": "toggle" }),
                ),
                HitTarget::Repeat => {
                    let next = match state.repeat {
                        crate::types::RepeatMode::Off => "all",
                        crate::types::RepeatMode::All => "one",
                        crate::types::RepeatMode::One => "off",
                    };
                    spawn_human_action(paths, action_tx, "queue_repeat", json!({ "mode": next }));
                }
                HitTarget::Volume => {
                    // Clicking volume toggles gentle +5 step (scroll wheel adjusts ±5 anywhere over deck).
                    if let Some((m, p)) = build_action_params("vol:up") {
                        spawn_human_action(paths, action_tx, m, p);
                    }
                }
                HitTarget::QueueRow(idx) => {
                    state.queue_focus = true;
                    if state.queue_cursor == idx {
                        if let Some(item) = state.queue.get(idx) {
                            let id = item.item_id;
                            let title = item.track.title.clone();
                            spawn_human_action(
                                paths,
                                action_tx,
                                "queue.jump",
                                json!({ "item_id": id }),
                            );
                            state.status_message = Some(format!("Loading: {title}"));
                        }
                    } else {
                        state.queue_cursor = idx;
                    }
                }
                HitTarget::ForYouRow(idx) => {
                    state.queue_focus = false;
                    fx.trigger_pulse(rect);
                    if state.for_you_cursor == idx {
                        if let Some(item) = state.for_you_items.get(idx).cloned() {
                            state.session_queue_active = true;
                            spawn_human_action(
                                paths,
                                action_tx,
                                "play",
                                json!({ "input": item.input, "replace_queue": true }),
                            );
                            state.status_message = Some(format!("Loading: {}", item.title));
                        }
                    } else {
                        state.for_you_cursor = idx;
                    }
                }
                HitTarget::BrowseRow(idx) => {
                    state.queue_focus = false;
                    fx.trigger_pulse(rect);
                    if state.browse_cursor == idx {
                        if let Some(res) = state.browse_results.get(idx).cloned() {
                            if res.kind == "track" || res.kind == "song" || res.kind == "video" {
                                state.session_queue_active = true;
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "play",
                                    json!({ "input": res.id, "replace_queue": true }),
                                );
                                state.status_message = Some(format!("Loading: {}", res.title));
                            } else {
                                let rpc = match res.kind.as_str() {
                                    "album" => "browse.album",
                                    "artist" => "browse.artist",
                                    _ => "browse.playlist",
                                };
                                state.status_message = Some(format!("Opening: {}", res.title));
                                spawn_human_action(paths, action_tx, rpc, json!({ "id": res.id }));
                            }
                        }
                    } else {
                        state.browse_cursor = idx;
                    }
                }
                HitTarget::LibraryRow(idx) => {
                    state.queue_focus = false;
                    fx.trigger_pulse(rect);
                    if state.library_cursor == idx {
                        if let Some(item) = state.library_items.get(idx).cloned() {
                            if item.section == "like" || item.section == "history" {
                                state.session_queue_active = true;
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "play",
                                    json!({ "input": item.id }),
                                );
                                state.status_message = Some(format!("Loading: {}", item.title));
                            }
                        }
                    } else {
                        state.library_cursor = idx;
                    }
                }
            }
        }
        MouseEventKind::ScrollDown => {
            let over_deck = mouse.row >= area.height.saturating_sub(3);
            let over_right =
                wide && state.queue_rail_open && mouse.column >= area.width.saturating_sub(38);
            if over_deck {
                if let Some((m, p)) = build_action_params("vol:down") {
                    spawn_human_action(paths, action_tx, m, p);
                }
            } else if over_right || state.queue_focus || state.tab == ActiveTab::Queue {
                if state.queue_cursor + 1 < state.queue.len() {
                    state.queue_cursor += 1;
                }
            } else if state.tab == ActiveTab::NowPlaying
                && !state.session_queue_active
                && !state.home_shelves.is_empty()
            {
                if state.home_scroll + 1 < state.home_shelves.len() {
                    state.home_scroll += 1;
                }
            } else if (state.tab == ActiveTab::ForYou || state.tab == ActiveTab::NowPlaying)
                && state.for_you_cursor + 1 < state.for_you_items.len()
            {
                state.for_you_cursor += 1;
            } else if state.tab == ActiveTab::Playlist {
                if let Some(pl) = &state.active_playlist {
                    if state.active_playlist_cursor + 1 < pl.tracks.len() {
                        state.active_playlist_cursor += 1;
                    }
                }
            } else if state.tab == ActiveTab::Browse
                && state.browse_cursor + 1 < state.browse_results.len()
            {
                state.browse_cursor += 1;
            } else if state.tab == ActiveTab::Library
                && state.library_cursor + 1 < state.library_items.len()
            {
                state.library_cursor += 1;
            }
        }
        MouseEventKind::ScrollUp => {
            let over_deck = mouse.row >= area.height.saturating_sub(3);
            let over_right =
                wide && state.queue_rail_open && mouse.column >= area.width.saturating_sub(38);
            if over_deck {
                if let Some((m, p)) = build_action_params("vol:up") {
                    spawn_human_action(paths, action_tx, m, p);
                }
            } else if over_right || state.queue_focus || state.tab == ActiveTab::Queue {
                state.queue_cursor = state.queue_cursor.saturating_sub(1);
            } else if state.tab == ActiveTab::NowPlaying
                && !state.session_queue_active
                && !state.home_shelves.is_empty()
            {
                state.home_scroll = state.home_scroll.saturating_sub(1);
            } else if state.tab == ActiveTab::ForYou || state.tab == ActiveTab::NowPlaying {
                state.for_you_cursor = state.for_you_cursor.saturating_sub(1);
            } else if state.tab == ActiveTab::Playlist {
                state.active_playlist_cursor = state.active_playlist_cursor.saturating_sub(1);
            } else if state.tab == ActiveTab::Browse {
                state.browse_cursor = state.browse_cursor.saturating_sub(1);
            } else if state.tab == ActiveTab::Library {
                state.library_cursor = state.library_cursor.saturating_sub(1);
            }
        }
        _ => {}
    }
}

fn handle_key(
    state: &mut UiState,
    paths: &Paths,
    action_tx: &Sender<ActionOutcome>,
    key: KeyEvent,
    wide: bool,
) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }
    if state.creating_playlist {
        match key.code {
            KeyCode::Esc => {
                state.creating_playlist = false;
                state.new_playlist_name.clear();
            }
            KeyCode::Enter => {
                let name = state.new_playlist_name.trim().to_string();
                if !name.is_empty() {
                    spawn_human_action(
                        paths,
                        action_tx,
                        "playlist.create",
                        json!({ "name": name }),
                    );
                    state.status_message = Some(format!("Creating playlist: {name}"));
                }
                state.creating_playlist = false;
                state.new_playlist_name.clear();
            }
            KeyCode::Backspace => {
                state.new_playlist_name.pop();
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && state.new_playlist_name.chars().count() < 60 =>
            {
                state.new_playlist_name.push(c);
            }
            KeyCode::Char(_) => {}
            _ => {}
        }
        return false;
    }
    if state.palette_open {
        match key.code {
            KeyCode::Esc => {
                state.palette_open = false;
            }
            KeyCode::Backspace => {
                state.palette_query.pop();
                state.palette_cursor = 0;
            }
            KeyCode::Up => {
                state.palette_cursor = state.palette_cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                let len = state.filtered_palette().len();
                if state.palette_cursor + 1 < len {
                    state.palette_cursor += 1;
                }
            }
            KeyCode::Enter => {
                let matches = state.filtered_palette();
                if let Some(act) = matches.get(state.palette_cursor) {
                    run_palette_action(state, paths, action_tx, act.id);
                }
                state.palette_open = false;
            }
            KeyCode::Char(c) => {
                state.palette_query.push(c);
                state.palette_cursor = 0;
            }
            _ => {}
        }
        return false;
    }
    if state.browse_editing {
        match key.code {
            KeyCode::Esc => state.browse_editing = false,
            KeyCode::Backspace => {
                state.browse_query.pop();
            }
            KeyCode::Enter => {
                state.browse_editing = false;
                let q = state.browse_query.trim().to_string();
                if !q.is_empty() {
                    if q.contains("spotify.com/playlist/") || q.starts_with("spotify:playlist:") {
                        spawn_human_action(paths, action_tx, "import_spotify", json!({ "url": q }));
                        state.status_message = Some("Importing Spotify playlist...".to_string());
                    } else {
                        let limit = if state.search_filter == state::SearchFilterChip::Playlists {
                            25
                        } else {
                            20
                        };
                        let mut params = json!({ "query": q, "limit": limit });
                        if let Some(f) = state.search_filter.filter_param() {
                            if let Some(obj) = params.as_object_mut() {
                                obj.insert("type".to_string(), Value::String(f.to_string()));
                            }
                        }
                        spawn_human_action(paths, action_tx, "search", params);
                        state.status_message = Some(format!("Searching: {q}..."));
                    }
                }
            }
            KeyCode::Char(c) => state.browse_query.push(c),
            _ => {}
        }
        return false;
    }
    if state.help_open && matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
        state.help_open = false;
        return false;
    }
    if state.inspect_proposal && key.code == KeyCode::Esc {
        state.inspect_proposal = false;
        return false;
    }
    if state.queue_drawer_open && key.code == KeyCode::Esc {
        state.queue_drawer_open = false;
        return false;
    }
    if key.code == KeyCode::Esc && state.tab != ActiveTab::NowPlaying {
        state.tab = ActiveTab::NowPlaying;
        state.queue_focus = false;
        return false;
    }

    match key.code {
        KeyCode::Char('Q') => return true,
        KeyCode::Char('q') => {
            if wide {
                state.queue_rail_open = !state.queue_rail_open;
                if !state.queue_rail_open {
                    state.queue_focus = false;
                }
            } else {
                state.queue_drawer_open = !state.queue_drawer_open;
                state.queue_focus = state.queue_drawer_open;
            }
        }
        KeyCode::Char('b') => {
            state.sidebar_open = !state.sidebar_open;
        }
        KeyCode::Char('A') => {
            state.show_artwork = !state.show_artwork;
        }
        KeyCode::Char('?') => state.help_open = !state.help_open,
        KeyCode::Char(':') => {
            state.palette_open = true;
            state.palette_query.clear();
            state.palette_cursor = 0;
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.palette_open = true;
            state.palette_query.clear();
            state.palette_cursor = 0;
        }
        KeyCode::Char(' ') => {
            spawn_human_action(paths, action_tx, "toggle", json!({}));
        }
        KeyCode::Char('n') if state.pending_proposals.is_empty() => {
            spawn_human_action(paths, action_tx, "next", json!({}));
        }
        KeyCode::Char('n') => {
            if let Some(p) = state.pending_proposals.first() {
                let tok = p.token.clone();
                spawn_human_action(paths, action_tx, "yt_reject", json!({ "token": tok }));
                state.pending_proposals.remove(0);
            }
        }
        KeyCode::Char('y') if !state.pending_proposals.is_empty() => {
            if let Some(p) = state.pending_proposals.first() {
                let tok = p.token.clone();
                spawn_human_action(paths, action_tx, "yt_apply", json!({ "token": tok }));
                state.pending_proposals.remove(0);
            }
        }
        KeyCode::Char('v') if !state.pending_proposals.is_empty() => {
            state.inspect_proposal = !state.inspect_proposal;
        }
        KeyCode::Char('p') => {
            spawn_human_action(paths, action_tx, "prev", json!({}));
        }
        KeyCode::Char('s') => {
            spawn_human_action(paths, action_tx, "stop", json!({}));
        }
        KeyCode::Left => {
            if let Some((m, p)) = build_action_params("seek:back") {
                spawn_human_action(paths, action_tx, m, p);
            }
        }
        KeyCode::Right => {
            if let Some((m, p)) = build_action_params("seek:fwd") {
                spawn_human_action(paths, action_tx, m, p);
            }
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            if let Some((m, p)) = build_action_params("vol:up") {
                spawn_human_action(paths, action_tx, m, p);
            }
        }
        KeyCode::Char('-') => {
            if let Some((m, p)) = build_action_params("vol:down") {
                spawn_human_action(paths, action_tx, m, p);
            }
        }
        KeyCode::Char('1') => {
            state.tab = ActiveTab::NowPlaying;
            state.queue_focus = false;
        }
        KeyCode::Char('2') => {
            state.tab = ActiveTab::Queue;
            state.queue_focus = true;
        }
        KeyCode::Char('L') => {
            if wide && state.queue_rail_open {
                state.right_tab = if state.right_tab == state::RightTab::Lyrics {
                    state::RightTab::UpNext
                } else {
                    spawn_lyrics_refresh(state, paths, action_tx);
                    state::RightTab::Lyrics
                };
            } else {
                state.tab = ActiveTab::Lyrics;
                state.queue_focus = false;
                spawn_lyrics_refresh(state, paths, action_tx);
            }
        }
        KeyCode::Char('P') => {
            state.creating_playlist = true;
            state.new_playlist_name.clear();
        }
        KeyCode::Char('3') => {
            state.tab = ActiveTab::Lyrics;
            state.queue_focus = false;
            spawn_lyrics_refresh(state, paths, action_tx);
        }
        KeyCode::Char('4') => {
            state.tab = ActiveTab::ForYou;
            state.queue_focus = false;
            spawn_explore_refresh(paths, action_tx);
            if state.for_you_items.is_empty() && !state.for_you_loading {
                state.for_you_loading = true;
                spawn_for_you_refresh(paths, action_tx);
            }
        }
        KeyCode::Char('f') | KeyCode::Char('F') => {
            state.fullscreen_mode = !state.fullscreen_mode;
            if state.fullscreen_mode {
                state.mini_mode = false;
                state.tab = ActiveTab::NowPlaying;
            }
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            state.mini_mode = !state.mini_mode;
            if state.mini_mode {
                state.fullscreen_mode = false;
            }
        }
        KeyCode::Char('e') | KeyCode::Char('E') => {
            state.eq_open = !state.eq_open;
        }
        KeyCode::Char('R') if state.tab == ActiveTab::ForYou => {
            state.for_you_loading = true;
            spawn_for_you_refresh(paths, action_tx);
            spawn_explore_refresh(paths, action_tx);
        }
        KeyCode::Char('R') if state.tab == ActiveTab::NowPlaying => {
            spawn_home_refresh(paths, action_tx);
        }
        KeyCode::Char('5') => {
            state.tab = ActiveTab::Browse;
            state.queue_focus = false;
        }
        KeyCode::Char('6') => {
            state.tab = ActiveTab::Library;
            state.queue_focus = false;
            spawn_library_refresh(paths, action_tx);
        }
        KeyCode::Char('7') => {
            state.tab = ActiveTab::Activity;
            state.queue_focus = false;
            spawn_activity_refresh(paths, action_tx);
        }
        KeyCode::Tab => {
            if wide && state.queue_rail_open && state.tab != ActiveTab::Queue {
                state.queue_focus = !state.queue_focus;
            } else {
                state.tab = state.tab.next();
                match state.tab {
                    ActiveTab::Lyrics => spawn_lyrics_refresh(state, paths, action_tx),
                    ActiveTab::ForYou if state.for_you_items.is_empty() => {
                        state.for_you_loading = true;
                        spawn_for_you_refresh(paths, action_tx);
                    }
                    ActiveTab::Library => spawn_library_refresh(paths, action_tx),
                    ActiveTab::Activity => spawn_activity_refresh(paths, action_tx),
                    _ => {}
                }
            }
        }
        KeyCode::BackTab => {
            state.queue_focus = false;
            state.tab = state.tab.prev();
            match state.tab {
                ActiveTab::Lyrics => spawn_lyrics_refresh(state, paths, action_tx),
                ActiveTab::ForYou if state.for_you_items.is_empty() => {
                    state.for_you_loading = true;
                    spawn_for_you_refresh(paths, action_tx);
                }
                ActiveTab::Library => spawn_library_refresh(paths, action_tx),
                ActiveTab::Activity => spawn_activity_refresh(paths, action_tx),
                _ => {}
            }
        }
        KeyCode::Char('/') => {
            state.queue_focus = false;
            state.tab = ActiveTab::Browse;
            state.browse_editing = true;
        }
        KeyCode::Enter => {
            if state.queue_focus || state.tab == ActiveTab::Queue {
                if let Some(item) = state.queue.get(state.queue_cursor) {
                    let id = item.item_id;
                    let title = item.track.title.clone();
                    spawn_human_action(paths, action_tx, "queue.jump", json!({ "item_id": id }));
                    state.status_message = Some(format!("Loading: {title}"));
                }
            } else {
                match state.tab {
                    ActiveTab::Playlist => {
                        if let Some(pl) = &state.active_playlist {
                            if let Some(t) = pl.tracks.get(state.active_playlist_cursor) {
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "play",
                                    json!({ "input": t.input }),
                                );
                                state.status_message = Some(format!("Loading: {}", t.title));
                            }
                        }
                    }
                    ActiveTab::ForYou => {
                        if let Some(item) = state.for_you_items.get(state.for_you_cursor).cloned() {
                            spawn_human_action(
                                paths,
                                action_tx,
                                "play",
                                json!({ "input": item.input, "replace_queue": true }),
                            );
                            state.status_message = Some(format!("Loading: {}", item.title));
                        }
                    }
                    ActiveTab::Browse => {
                        if let Some(res) = state.browse_results.get(state.browse_cursor).cloned() {
                            if res.kind == "track" || res.kind == "song" || res.kind == "video" {
                                state.session_queue_active = true;
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "play",
                                    json!({ "input": res.id, "replace_queue": true }),
                                );
                                state.status_message = Some(format!("Loading: {}", res.title));
                            } else {
                                let rpc = match res.kind.as_str() {
                                    "album" => "browse.album",
                                    "artist" => "browse.artist",
                                    _ => "browse.playlist",
                                };
                                state.status_message = Some(format!("Opening: {}", res.title));
                                spawn_human_action(paths, action_tx, rpc, json!({ "id": res.id }));
                            }
                        }
                    }
                    ActiveTab::Library => {
                        if let Some(item) = state.library_items.get(state.library_cursor).cloned() {
                            if item.section == "like" || item.section == "history" {
                                spawn_human_action(
                                    paths,
                                    action_tx,
                                    "play",
                                    json!({ "input": item.id }),
                                );
                                state.status_message = Some(format!("Loading: {}", item.title));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Char('a') if state.tab == ActiveTab::Browse => {
            if let Some(res) = state.browse_results.get(state.browse_cursor).cloned() {
                if res.kind == "track" || res.kind == "song" {
                    spawn_human_action(
                        paths,
                        action_tx,
                        "queue.add",
                        json!({ "input": res.id, "next": true }),
                    );
                    state.status_message = Some(format!("Queued next: {}", res.title));
                }
            }
        }
        KeyCode::Char('a') if state.tab == ActiveTab::ForYou => {
            if let Some(item) = state.for_you_items.get(state.for_you_cursor).cloned() {
                spawn_human_action(
                    paths,
                    action_tx,
                    "queue.add",
                    json!({ "input": item.input, "next": true }),
                );
                state.status_message = Some(format!("Queued next: {}", item.title));
            }
        }
        KeyCode::Char('a') if state.tab == ActiveTab::Playlist => {
            if let Some(pl) = &state.active_playlist {
                if let Some(item) = pl.tracks.get(state.active_playlist_cursor) {
                    spawn_human_action(
                        paths,
                        action_tx,
                        "queue.add",
                        json!({ "input": item.input, "next": true }),
                    );
                    state.status_message = Some(format!("Queued next: {}", item.title));
                }
            }
        }
        KeyCode::Char('J') => {
            if (state.queue_focus || state.tab == ActiveTab::Queue)
                && state.queue_cursor + 1 < state.queue.len()
            {
                let from = state.queue_cursor + 1;
                let to = from + 1;
                state.queue.swap(state.queue_cursor, state.queue_cursor + 1);
                state.queue_cursor += 1;
                spawn_human_action(
                    paths,
                    action_tx,
                    "queue.mv",
                    json!({ "from": from, "to": to }),
                );
            }
        }
        KeyCode::Char('K') => {
            if (state.queue_focus || state.tab == ActiveTab::Queue) && state.queue_cursor > 0 {
                let from = state.queue_cursor + 1;
                let to = from - 1;
                state.queue.swap(state.queue_cursor, state.queue_cursor - 1);
                state.queue_cursor -= 1;
                spawn_human_action(
                    paths,
                    action_tx,
                    "queue.mv",
                    json!({ "from": from, "to": to }),
                );
            }
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if state.queue_focus || state.tab == ActiveTab::Queue {
                if state.queue_cursor + 1 < state.queue.len() {
                    state.queue_cursor += 1;
                }
            } else {
                match state.tab {
                    ActiveTab::Playlist => {
                        if let Some(pl) = &state.active_playlist {
                            if state.active_playlist_cursor + 1 < pl.tracks.len() {
                                state.active_playlist_cursor += 1;
                            }
                        }
                    }
                    ActiveTab::ForYou => {
                        if state.for_you_cursor + 1 < state.for_you_items.len() {
                            state.for_you_cursor += 1;
                        }
                    }
                    ActiveTab::Browse => {
                        if state.browse_cursor + 1 < state.browse_results.len() {
                            state.browse_cursor += 1;
                        }
                    }
                    ActiveTab::Library => {
                        if state.library_cursor + 1 < state.library_items.len() {
                            state.library_cursor += 1;
                        }
                    }
                    _ => {
                        if state.queue_cursor + 1 < state.queue.len() {
                            state.queue_cursor += 1;
                        }
                    }
                }
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if state.queue_focus || state.tab == ActiveTab::Queue {
                state.queue_cursor = state.queue_cursor.saturating_sub(1);
            } else {
                match state.tab {
                    ActiveTab::Playlist => {
                        state.active_playlist_cursor =
                            state.active_playlist_cursor.saturating_sub(1);
                    }
                    ActiveTab::ForYou => {
                        state.for_you_cursor = state.for_you_cursor.saturating_sub(1);
                    }
                    ActiveTab::Browse => {
                        state.browse_cursor = state.browse_cursor.saturating_sub(1);
                    }
                    ActiveTab::Library => {
                        state.library_cursor = state.library_cursor.saturating_sub(1);
                    }
                    _ => {
                        state.queue_cursor = state.queue_cursor.saturating_sub(1);
                    }
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(item) = state.queue.get(state.queue_cursor) {
                let id = item.item_id;
                spawn_human_action(paths, action_tx, "queue_rm", json!({ "item_id": id }));
            }
        }
        KeyCode::Char('c') => {
            spawn_human_action(paths, action_tx, "queue_clear", json!({ "played": true }));
        }
        KeyCode::Char('S') => {
            spawn_human_action(
                paths,
                action_tx,
                "queue_shuffle",
                json!({ "mode": "toggle" }),
            );
        }
        KeyCode::Char('r') => {
            let next = match state.repeat {
                crate::types::RepeatMode::Off => "all",
                crate::types::RepeatMode::All => "one",
                crate::types::RepeatMode::One => "off",
            };
            spawn_human_action(paths, action_tx, "queue_repeat", json!({ "mode": next }));
        }
        KeyCode::Char('u') => {
            spawn_human_action(paths, action_tx, "undo", json!({}));
        }
        KeyCode::Char('t') => {
            state.theme_kind = state.theme_kind.next();
            state.status_message = Some(format!("Theme: {}", state.theme_kind.as_str()));
        }
        KeyCode::Char('l') => {
            spawn_human_action(paths, action_tx, "taste.like", json!({ "id": "current" }));
        }
        KeyCode::Char('x') => {
            spawn_human_action(
                paths,
                action_tx,
                "taste.dislike",
                json!({ "id": "current", "skip": true }),
            );
        }
        _ => {}
    }
    false
}

fn run_palette_action(
    state: &mut UiState,
    paths: &Paths,
    action_tx: &Sender<ActionOutcome>,
    id: &str,
) {
    if let Some((method, params)) = build_action_params(id) {
        spawn_human_action(paths, action_tx, method, params);
        return;
    }
    match id {
        "repeat:cycle" => {
            let next = match state.repeat {
                crate::types::RepeatMode::Off => "all",
                crate::types::RepeatMode::All => "one",
                crate::types::RepeatMode::One => "off",
            };
            spawn_human_action(paths, action_tx, "queue_repeat", json!({ "mode": next }));
        }
        "normalize:toggle" => {
            let next = if state.normalize { "off" } else { "on" };
            spawn_human_action(paths, action_tx, "normalize", json!({ "value": next }));
        }
        "browse" => {
            state.tab = ActiveTab::Browse;
            state.browse_editing = true;
        }
        "view:now_playing" => {
            state.tab = ActiveTab::NowPlaying;
            state.queue_focus = false;
        }
        "view:for_you" => {
            state.tab = ActiveTab::ForYou;
            state.queue_focus = false;
            if state.for_you_items.is_empty() {
                state.for_you_loading = true;
                spawn_for_you_refresh(paths, action_tx);
            }
        }
        "view:lyrics" => {
            state.tab = ActiveTab::Lyrics;
            state.queue_focus = false;
            spawn_lyrics_refresh(state, paths, action_tx);
        }
        "sidebar:toggle" => {
            state.sidebar_open = !state.sidebar_open;
        }
        "queue:toggle" => {
            state.queue_rail_open = !state.queue_rail_open;
        }
        "art:toggle" => {
            state.show_artwork = !state.show_artwork;
        }
        "taste:like" => {
            spawn_human_action(paths, action_tx, "taste.like", json!({ "id": "current" }));
        }
        "taste:dislike" => {
            spawn_human_action(
                paths,
                action_tx,
                "taste.dislike",
                json!({ "id": "current", "skip": true }),
            );
        }
        "theme:native" => {
            state.theme_kind = ThemeKind::Native;
            state.status_message = Some("Theme: native".to_string());
        }
        s if s.starts_with("theme:") => {
            if let Some(k) = ThemeKind::parse(&s[6..]) {
                state.theme_kind = k;
                state.status_message = Some(format!("Theme: {}", k.as_str()));
            }
        }
        _ => {}
    }
}

fn refresh_proposals(state: &mut UiState, client: &SocketClient) {
    if let Ok(v) = client.call("proposals.ls", json!({ "status": "pending", "limit": 20 })) {
        if let Some(arr) = v.pointer("/data/items").and_then(Value::as_array) {
            state.pending_proposals = arr
                .iter()
                .filter_map(|p| serde_json::from_value::<state::ProposalSummary>(p.clone()).ok())
                .collect();
        }
    }
}
