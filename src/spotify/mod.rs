//! Public Spotify playlist metadata import ONLY (zero login, zero Premium,
//! zero Spotify playback, zero Spotify recommendations).
//!
//! Reads the unauthenticated embed page `https://open.spotify.com/embed/playlist/<id>`
//! (`__NEXT_DATA__`), flags `truncated: true` at exactly 100 tracks (Phase 0
//! finding), and matches each track onto YouTube Music official audio (`ATV`).

pub mod matcher;

use crate::types::Track;
pub use matcher::{pick_best_match, score_candidate, MatchOutcome, MatchScore, MatchedTrack};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotifyError {
    InvalidUrl(String),
    NotFound(String),
    Network(String),
    Parse(String),
}

impl SpotifyError {
    pub fn code(&self) -> &'static str {
        match self {
            SpotifyError::InvalidUrl(_) => "invalid_argument",
            SpotifyError::NotFound(_) => "not_found",
            SpotifyError::Network(_) => "network_error",
            SpotifyError::Parse(_) => "parse_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            SpotifyError::InvalidUrl(_) => 2,
            SpotifyError::NotFound(_) => 5,
            _ => 1,
        }
    }
}

impl std::fmt::Display for SpotifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpotifyError::InvalidUrl(m)
            | SpotifyError::NotFound(m)
            | SpotifyError::Network(m)
            | SpotifyError::Parse(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for SpotifyError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotifyTrack {
    pub track_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotifyPlaylist {
    pub playlist_id: String,
    pub title: String,
    pub source_url: String,
    pub tracks: Vec<SpotifyTrack>,
    /// Phase 0 finding: Spotify embed hard-caps at exactly 100 tracks.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub playlist_title: String,
    pub source_url: String,
    pub truncated: bool,
    pub total_tracks: usize,
    pub matched: Vec<MatchedTrack>,
    pub low_confidence: Vec<MatchedTrack>,
    pub unmatched: Vec<SpotifyTrack>,
}

/// Parse `open.spotify.com/playlist/<id>`, `/embed/playlist/<id>`, `intl-xx/`,
/// query params, or `spotify:playlist:<id>` into a bare 22-char base62 ID.
pub fn parse_playlist_id(input: &str) -> Result<String, SpotifyError> {
    let s = input.trim();
    if let Some(rest) = s.strip_prefix("spotify:playlist:") {
        let id = rest.split(':').next().unwrap_or(rest);
        if is_spotify_id(id) {
            return Ok(id.to_string());
        }
        return Err(SpotifyError::InvalidUrl(format!(
            "invalid spotify playlist URI id: '{id}'"
        )));
    }
    if s.starts_with("spotify:") {
        return Err(SpotifyError::InvalidUrl(
            "only spotify:playlist:<id> URIs are supported".to_string(),
        ));
    }
    let no_scheme = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    if !no_scheme.starts_with("open.spotify.com/") {
        return Err(SpotifyError::InvalidUrl(
            "expected https://open.spotify.com/playlist/<id> or spotify:playlist:<id>".to_string(),
        ));
    }
    let path = no_scheme
        .split('?')
        .next()
        .unwrap_or(no_scheme)
        .split('#')
        .next()
        .unwrap_or(no_scheme);
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(pos) = segs.iter().position(|seg| *seg == "playlist") {
        if let Some(id) = segs.get(pos + 1) {
            if is_spotify_id(id) {
                return Ok((*id).to_string());
            }
        }
    }
    Err(SpotifyError::InvalidUrl(
        "URL does not contain a valid /playlist/<22-char-id>".to_string(),
    ))
}

fn is_spotify_id(s: &str) -> bool {
    s.len() == 22 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Extract playlist metadata from Spotify embed HTML (`<script id="__NEXT_DATA__">`).
pub fn extract_embed_playlist(html: &str) -> Result<SpotifyPlaylist, SpotifyError> {
    let marker = r#"<script id="__NEXT_DATA__" type="application/json">"#;
    let start = html.find(marker).ok_or_else(|| {
        SpotifyError::Parse("missing __NEXT_DATA__ script in embed HTML".to_string())
    })?;
    let after = &html[start + marker.len()..];
    let end = after
        .find("</script>")
        .ok_or_else(|| SpotifyError::Parse("unterminated __NEXT_DATA__ script tag".to_string()))?;
    let json_str = &after[..end];
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| SpotifyError::Parse(e.to_string()))?;

    let entity = root
        .pointer("/props/pageProps/state/data/entity")
        .ok_or_else(|| {
            SpotifyError::NotFound("Spotify playlist not found or unavailable".to_string())
        })?;
    let track_list = entity
        .get("trackList")
        .and_then(Value::as_array)
        .ok_or_else(|| SpotifyError::NotFound("Spotify playlist trackList missing".to_string()))?;

    let title = entity
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Spotify Playlist")
        .to_string();
    let uri = entity.get("uri").and_then(Value::as_str).unwrap_or("");
    let playlist_id = uri.rsplit(':').next().unwrap_or("").to_string();

    let mut tracks = Vec::with_capacity(track_list.len());
    for entry in track_list {
        let t_title = entry
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if t_title.is_empty() {
            continue;
        }
        // Phase 0 gotcha: embed subtitle uses ",\u{00a0}" (comma + NBSP)!
        let subtitle = entry
            .get("subtitle")
            .and_then(Value::as_str)
            .unwrap_or("")
            .replace('\u{00a0}', " ");
        let artists: Vec<String> = subtitle
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let duration_ms = entry.get("duration").and_then(Value::as_u64).unwrap_or(0);
        let t_uri = entry.get("uri").and_then(Value::as_str).unwrap_or("");
        let track_id = t_uri.rsplit(':').next().unwrap_or("").to_string();
        tracks.push(SpotifyTrack {
            track_id,
            title: t_title,
            artists,
            album: None,
            duration_ms,
        });
    }

    let truncated = tracks.len() == 100;
    let source_url = format!("https://open.spotify.com/playlist/{playlist_id}");
    Ok(SpotifyPlaylist {
        playlist_id,
        title,
        source_url,
        tracks,
        truncated,
    })
}

/// Fetch a public Spotify playlist via the unauthenticated embed endpoint.
/// Zero cookies, zero Authorization, zero preview URL fetching.
pub fn fetch_public_playlist(url_or_uri: &str) -> Result<SpotifyPlaylist, SpotifyError> {
    let id = parse_playlist_id(url_or_uri)?;
    let embed_url = format!("https://open.spotify.com/embed/playlist/{id}");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout(Duration::from_secs(15))
        .build();
    let resp = agent
        .get(&embed_url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => {
                SpotifyError::NotFound(format!("playlist {id} not found"))
            }
            other => SpotifyError::Network(other.to_string()),
        })?;
    let html = resp
        .into_string()
        .map_err(|e| SpotifyError::Network(e.to_string()))?;
    let mut pl = extract_embed_playlist(&html)?;
    if pl.playlist_id.is_empty() {
        pl.playlist_id = id.clone();
        pl.source_url = format!("https://open.spotify.com/playlist/{id}");
    }
    Ok(pl)
}

/// Decoupled importer with bounded 4-thread parallel matching (~4x faster
/// than sequential imports on 50-100 track playlists).
pub fn import_playlist<F>(playlist: &SpotifyPlaylist, search_fn: F) -> ImportReport
where
    F: Fn(&str) -> Vec<Track> + Sync,
{
    let workers = 4usize.min(playlist.tracks.len().max(1));
    let mut outcomes: Vec<MatchOutcome> = Vec::with_capacity(playlist.tracks.len());
    let chunk_size = playlist.tracks.len().div_ceil(workers);

    if playlist.tracks.len() <= 2 {
        for sp in &playlist.tracks {
            let query = if sp.artists.is_empty() {
                sp.title.clone()
            } else {
                format!("{} {}", sp.title, sp.artists.join(" "))
            };
            outcomes.push(pick_best_match(sp, &search_fn(&query)));
        }
    } else {
        let mut buckets: Vec<Vec<MatchOutcome>> = Vec::with_capacity(workers);
        std::thread::scope(|s| {
            let handles: Vec<_> = playlist
                .tracks
                .chunks(chunk_size)
                .map(|slice| {
                    let sf = &search_fn;
                    s.spawn(move || {
                        slice
                            .iter()
                            .map(|sp| {
                                let query = if sp.artists.is_empty() {
                                    sp.title.clone()
                                } else {
                                    format!("{} {}", sp.title, sp.artists.join(" "))
                                };
                                pick_best_match(sp, &sf(&query))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for h in handles {
                if let Ok(part) = h.join() {
                    buckets.push(part);
                }
            }
        });
        for b in buckets {
            outcomes.extend(b);
        }
    }

    let mut matched = Vec::new();
    let mut low_confidence = Vec::new();
    let mut unmatched = Vec::new();
    for outcome in outcomes {
        match outcome {
            MatchOutcome::Matched(m) => matched.push(m),
            MatchOutcome::LowConfidence(m) => low_confidence.push(m),
            MatchOutcome::Unmatched(u) => unmatched.push(u),
        }
    }

    ImportReport {
        playlist_title: playlist.title.clone(),
        source_url: playlist.source_url.clone(),
        truncated: playlist.truncated,
        total_tracks: playlist.tracks.len(),
        matched,
        low_confidence,
        unmatched,
    }
}
