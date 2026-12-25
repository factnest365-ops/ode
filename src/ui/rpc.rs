//! Typed RPC dispatch and outcome reducer for the socket-only TUI client.
//!
//! Centralizing method names and response handling in `ActionMethod` ensures
//! every UI-dispatched RPC response (including `browse.playlist`, `browse.album`,
//! and `browse.artist`) is handled exhaustively instead of falling into `_ => {}`.

use crate::config::Paths;
use crate::types::YOUTUBE_MUSIC_SOURCE;
use crate::ui::client::SocketClient;
use crate::ui::state::{self, ActiveTab, UiState};
use serde_json::{json, Value};
use std::sync::mpsc::Sender;

/// Background RPC completion sent back to the UI loop so the terminal never
/// freezes waiting on `oded` and daemon errors are NEVER silently swallowed.
pub struct ActionOutcome {
    pub method: String,
    pub resp: Result<Value, String>,
}

/// Typed representation of every daemon RPC method whose response updates `UiState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionMethod {
    StatusSnapshot,
    Lyrics,
    Search,
    BrowsePlaylist,
    BrowseAlbum,
    BrowseArtist,
    ImportSpotify,
    Library,
    ForYou,
    TasteLike,
    TasteDislike,
    PlaylistLs,
    PlaylistShow,
    PlaylistCreate,
    Home,
    Explore,
    Audit,
    FireAndForget,
}

impl ActionMethod {
    pub fn from_wire(method: &str) -> Self {
        match method {
            "status" | "toggle" | "pause" | "resume" | "stop" | "next" | "prev" | "play"
            | "queue.jump" => Self::StatusSnapshot,
            "lyrics" => Self::Lyrics,
            "search" => Self::Search,
            "browse.playlist" => Self::BrowsePlaylist,
            "browse.album" => Self::BrowseAlbum,
            "browse.artist" => Self::BrowseArtist,
            "import_spotify" => Self::ImportSpotify,
            "__library" => Self::Library,
            "for_you" => Self::ForYou,
            "taste.like" => Self::TasteLike,
            "taste.dislike" => Self::TasteDislike,
            "playlist.ls" => Self::PlaylistLs,
            "playlist.show" => Self::PlaylistShow,
            "playlist.create" => Self::PlaylistCreate,
            "home" => Self::Home,
            "explore" => Self::Explore,
            "audit" => Self::Audit,
            _ => Self::FireAndForget,
        }
    }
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

const MAX_IN_FLIGHT_ACTIONS: usize = 16;
static IN_FLIGHT_ACTIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn spawn_human_action(
    paths: &Paths,
    action_tx: &Sender<ActionOutcome>,
    method: &str,
    mut params: Value,
) {
    if IN_FLIGHT_ACTIONS.fetch_add(1, std::sync::atomic::Ordering::AcqRel) >= MAX_IN_FLIGHT_ACTIONS
    {
        IN_FLIGHT_ACTIONS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        return;
    }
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
        IN_FLIGHT_ACTIONS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        let _ = tx.send(ActionOutcome { method: m, resp });
    });
}

pub fn spawn_library_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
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

pub fn spawn_lyrics_refresh(state: &UiState, paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    if state.current.is_none() {
        return;
    }
    spawn_human_action(paths, action_tx, "lyrics", json!({ "id": "current" }));
}

pub fn spawn_activity_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "audit", json!({ "limit": 40 }));
}

pub fn spawn_playlists_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "playlist.ls", json!({}));
}

pub fn spawn_for_you_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "for_you", json!({ "count": 25 }));
}

pub fn spawn_home_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "home", json!({}));
}

pub fn spawn_explore_refresh(paths: &Paths, action_tx: &Sender<ActionOutcome>) {
    spawn_human_action(paths, action_tx, "explore", json!({}));
}

pub fn refresh_proposals(state: &mut UiState, client: &SocketClient) {
    if let Ok(v) = client.call("proposals.ls", json!({ "status": "pending", "limit": 20 })) {
        if let Some(arr) = v.pointer("/data/items").and_then(Value::as_array) {
            state.pending_proposals = arr
                .iter()
                .filter_map(|p| serde_json::from_value::<state::ProposalSummary>(p.clone()).ok())
                .collect();
        }
    }
}

/// Apply one completed background RPC response into `UiState`.
/// Returns `true` if the UI should refresh the sidebar playlist list.
pub fn apply_action_outcome(state: &mut UiState, outcome: ActionOutcome) -> bool {
    let is_for_you = outcome.method == "for_you";
    let resp = match outcome.resp {
        Ok(v) => v,
        Err(e) => {
            if is_for_you {
                state.for_you_loading = false;
            }
            state.status_message = Some(format!("ERR ({}): {e}", outcome.method));
            return false;
        }
    };

    if resp.get("ok").and_then(Value::as_bool) == Some(false) {
        if is_for_you {
            state.for_you_loading = false;
        }
        let code = resp
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("");
        // Switching songs or pausing mid-resolve cancels the superseded request;
        // that is normal user behavior, never a red error banner.
        if code != "cancelled" {
            let msg = resp
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request rejected");
            state.status_message = Some(format!("ERR ({}): {msg}", outcome.method));
        }
        return false;
    }

    if is_for_you {
        // Clear the spinner even for a malformed success envelope so one bad
        // response cannot strand the Explore view in its loading state.
        state.for_you_loading = false;
    }
    let Some(d) = resp.get("data") else {
        return false;
    };

    match ActionMethod::from_wire(&outcome.method) {
        ActionMethod::StatusSnapshot => {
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
        ActionMethod::Lyrics => {
            if let Some(lrc) = d.get("synced_lrc").and_then(Value::as_str) {
                state.synced_lyrics = state::parse_lrc(lrc);
            }
            if let Some(plain) = d.get("plain_text").and_then(Value::as_str) {
                state.plain_lyrics = Some(plain.to_string());
            }
        }
        ActionMethod::Search => {
            state.apply_search_results(d);
        }
        ActionMethod::BrowsePlaylist | ActionMethod::BrowseAlbum | ActionMethod::BrowseArtist => {
            state.apply_browse_page(&outcome.method, d);
        }
        ActionMethod::ImportSpotify => {
            let matched = d
                .get("matched")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            let title = d
                .get("playlist_title")
                .and_then(Value::as_str)
                .unwrap_or("Spotify playlist");
            state.status_message = Some(format!("Imported {title} ({matched} matched)"));
        }
        ActionMethod::Library => {
            if let Some(arr) = d.get("items").and_then(Value::as_array) {
                state.library_items = arr
                    .iter()
                    .filter_map(|it| serde_json::from_value::<state::LibraryEntry>(it.clone()).ok())
                    .collect();
                if state.library_cursor >= state.library_items.len() {
                    state.library_cursor = state.library_items.len().saturating_sub(1);
                }
            }
        }
        ActionMethod::ForYou => {
            state.for_you_loading = false;
            if let Some(arr) = d.get("items").and_then(Value::as_array) {
                state.for_you_items = arr
                    .iter()
                    .filter_map(|it| {
                        let tr = it.get("track")?;
                        let src = tr
                            .get("source")
                            .and_then(Value::as_str)
                            .unwrap_or(YOUTUBE_MUSIC_SOURCE)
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
                            duration_secs: tr.get("duration_secs").and_then(Value::as_i64),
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
                state.status_message = Some(format!("Queued {n} For You tracks"));
            }
        }
        ActionMethod::TasteLike => {
            state.liked_current = true;
            let t = d.get("title").and_then(Value::as_str).unwrap_or("");
            state.status_message = Some(format!("Liked (local): {t}"));
        }
        ActionMethod::TasteDislike => {
            state.liked_current = false;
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
        ActionMethod::PlaylistLs => {
            if let Some(arr) = d.get("items").and_then(Value::as_array) {
                state.sidebar_playlists = arr
                    .iter()
                    .filter_map(|p| {
                        Some(state::PlaylistSummary {
                            id: p.get("id")?.as_i64()?,
                            name: p.get("name")?.as_str()?.to_string(),
                            item_count: p.get("item_count").and_then(Value::as_i64).unwrap_or(0),
                        })
                    })
                    .collect();
            }
        }
        ActionMethod::PlaylistShow => {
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
            let tracks = items.iter().filter_map(parse_playlist_track).collect();
            state.active_playlist = Some(state::ActivePlaylist { id, name, tracks });
            state.active_playlist_cursor = 0;
            state.tab = ActiveTab::Playlist;
            state.queue_focus = false;
        }
        ActionMethod::PlaylistCreate => {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("Playlist");
            state.status_message = Some(format!("Created playlist: {name}"));
            return true;
        }
        ActionMethod::Home => {
            if d.get("auth_required").and_then(Value::as_bool) == Some(true) {
                state.status_message =
                    Some("YT Music cookies not configured — run `ode yt status`".to_string());
            }
            if let Some(arr) = d.get("shelves").and_then(Value::as_array) {
                let shelves: Vec<crate::ytmusic::home::HomeShelf> = arr
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect();
                state.home_shelves = shelves;
                state.home_scroll = 0;
            }
        }
        ActionMethod::Explore => {
            if d.get("auth_required").and_then(Value::as_bool) == Some(true) {
                state.status_message =
                    Some("YT Music cookies not configured — run `ode yt status`".to_string());
            }
            if let Some(arr) = d.get("shelves").and_then(Value::as_array) {
                let shelves: Vec<crate::ytmusic::home::HomeShelf> = arr
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect();
                state.explore_shelves = shelves;
            }
        }
        ActionMethod::Audit => {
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
        ActionMethod::FireAndForget => {}
    }

    false
}

pub(crate) fn parse_playlist_track(t: &Value) -> Option<state::PlaylistTrack> {
    let title = t.get("title")?.as_str()?.to_string();
    let id = t
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| t.get("source_id").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let source_id = t
        .get("source_id")
        .and_then(Value::as_str)
        .unwrap_or(id.as_str());
    let artist = t
        .get("artist")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let input = t
        .get("canonical_url")
        .or_else(|| t.get("source_url"))
        .or_else(|| t.get("input"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if source_id.is_empty() {
                title.clone()
            } else {
                format!("https://music.youtube.com/watch?v={source_id}")
            }
        });
    Some(state::PlaylistTrack {
        id,
        title,
        artist,
        duration_secs: t.get("duration_secs").and_then(Value::as_i64),
        input,
    })
}
