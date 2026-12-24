//! Isolated YouTube Music InnerTube (`WEB_REMIX`) HTTP client.
//!
//! Enforces rate limiting (`<= 1 req/s` with jitter for cookie-auth reads),
//! exponential backoff on `429`/`5xx`, a circuit breaker on repeated auth
//! failures, HTTP 200 sign-in detection, a bounded in-RAM transient stream URL
//! TTL cache, and strict secret redaction.

pub mod auth;
pub mod explore;
pub mod home;
pub mod mutate;
pub mod parse;
pub mod sync;
pub mod url_cache;

use crate::redact::redact;
use crate::types::Track;
use auth::{AuthState, CookieAuth, YT_MUSIC_ORIGIN};
use parse::{
    is_signin_required, parse_album_browse, parse_artist_browse, parse_lyrics,
    parse_mood_category_playlists, parse_moods_index, parse_playlist_browse, parse_radio_next,
    parse_related_tracks, parse_responsive_item, parse_search, parse_watch_tabs, AlbumPage,
    ArtistPage, LyricsResult, MoodCategory, PlaylistPage, SearchItem, SearchPage,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url_cache::UrlTtlCache;

pub const DEFAULT_CLIENT_VERSION: &str = "1.20261213.16.00";
pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Phase 0 verified search filter params (`docs/phase0/innertube.md` & `spotify.md`).
pub const SEARCH_PARAMS_SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";
pub const SEARCH_PARAMS_SONGS_LEGACY: &str = "EgWKAQIIAw%3D%3D";
pub const SEARCH_PARAMS_VIDEOS: &str = "EgWKAQIQAw%3D%3D";
pub const SEARCH_PARAMS_ALBUMS: &str = "EgWKAQIYAw%3D%3D";
pub const SEARCH_PARAMS_ARTISTS: &str = "EgWKAQIgAw%3D%3D";
pub const SEARCH_PARAMS_PLAYLISTS: &str = "EgWKAQIoAw%3D%3D";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchFilter {
    All,
    Song,
    Video,
    Album,
    Artist,
    Playlist,
}

impl SearchFilter {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "all" => Some(SearchFilter::All),
            "song" | "songs" => Some(SearchFilter::Song),
            "video" | "videos" => Some(SearchFilter::Video),
            "album" | "albums" => Some(SearchFilter::Album),
            "artist" | "artists" => Some(SearchFilter::Artist),
            "playlist" | "playlists" => Some(SearchFilter::Playlist),
            "podcast" | "podcasts" => Some(SearchFilter::All),
            _ => None,
        }
    }

    pub fn params(&self) -> Option<&'static str> {
        match self {
            SearchFilter::All => None,
            SearchFilter::Song => Some(SEARCH_PARAMS_SONGS),
            SearchFilter::Video => Some(SEARCH_PARAMS_VIDEOS),
            SearchFilter::Album => Some(SEARCH_PARAMS_ALBUMS),
            SearchFilter::Artist => Some(SEARCH_PARAMS_ARTISTS),
            SearchFilter::Playlist => Some(SEARCH_PARAMS_PLAYLISTS),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YtError {
    AuthRequired(String),
    ConfirmationRequired(String),
    RateLimited(String),
    CircuitOpen(String),
    NotFound(String),
    Http { status: u16, message: String },
    Network(String),
    Parse(String),
    Storage(String),
}

impl YtError {
    pub fn code(&self) -> &'static str {
        match self {
            YtError::AuthRequired(_) => "auth_required",
            YtError::ConfirmationRequired(_) => "confirmation_required",
            YtError::RateLimited(_) => "rate_limited",
            YtError::CircuitOpen(_) => "circuit_open",
            YtError::NotFound(_) => "not_found",
            YtError::Http { .. } => "http_error",
            YtError::Network(_) => "network_error",
            YtError::Parse(_) => "parse_error",
            YtError::Storage(_) => "storage_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            YtError::AuthRequired(_) => 3,
            YtError::ConfirmationRequired(_) => 4,
            YtError::NotFound(_) => 5,
            _ => 1,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, YtError::RateLimited(_) | YtError::Network(_))
    }

    pub fn message(&self) -> String {
        match self {
            YtError::AuthRequired(m)
            | YtError::ConfirmationRequired(m)
            | YtError::RateLimited(m)
            | YtError::CircuitOpen(m)
            | YtError::NotFound(m)
            | YtError::Network(m)
            | YtError::Parse(m)
            | YtError::Storage(m) => redact(m),
            YtError::Http { status, message } => redact(&format!("HTTP {status}: {message}")),
        }
    }
}

impl std::fmt::Display for YtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for YtError {}

#[derive(Debug)]
struct LimiterState {
    last_req: Option<Instant>,
    auth_failures: u32,
    circuit_open_until: Option<Instant>,
    rng_state: u64,
}

impl LimiterState {
    fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        LimiterState {
            last_req: None,
            auth_failures: 0,
            circuit_open_until: None,
            rng_state: seed.max(1),
        }
    }

    fn next_jitter_ms(&mut self, max_ms: u64) -> u64 {
        if max_ms == 0 {
            return 0;
        }
        // Simple xorshift64 (no extra crates).
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x % max_ms
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientStatus {
    pub auth_state: String,
    pub mode_warning: Option<String>,
    pub auth_failures: u32,
    pub circuit_open: bool,
    pub url_cache_entries: usize,
}

pub struct InnerTubeClient {
    agent: ureq::Agent,
    client_version: String,
    auth: Option<CookieAuth>,
    min_interval: Duration,
    jitter_max_ms: u64,
    limiter: Mutex<LimiterState>,
    url_cache: Mutex<UrlTtlCache>,
    circuit_threshold: u32,
}

impl InnerTubeClient {
    pub fn new(auth: Option<CookieAuth>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(6))
            .timeout(Duration::from_secs(15))
            .build();
        Self::with_agent(auth, agent)
    }

    pub fn with_agent(auth: Option<CookieAuth>, agent: ureq::Agent) -> Self {
        InnerTubeClient {
            agent,
            client_version: DEFAULT_CLIENT_VERSION.to_string(),
            auth,
            min_interval: Duration::from_millis(1000),
            jitter_max_ms: 250,
            limiter: Mutex::new(LimiterState::new()),
            url_cache: Mutex::new(UrlTtlCache::default()),
            circuit_threshold: 3,
        }
    }

    /// Clone the underlying shared `ureq::Agent` (reuses TLS root certs + pool).
    pub fn shared_agent(&self) -> ureq::Agent {
        self.agent.clone()
    }

    pub fn with_rate_limit(mut self, min_interval: Duration, jitter_max_ms: u64) -> Self {
        self.min_interval = min_interval;
        self.jitter_max_ms = jitter_max_ms;
        self
    }

    pub fn auth_state(&self) -> AuthState {
        match &self.auth {
            Some(a) => {
                let lim = self.limiter.lock().unwrap();
                if lim.auth_failures >= self.circuit_threshold {
                    AuthState::Expired {
                        reason: "repeated auth failures; circuit breaker open".to_string(),
                    }
                } else {
                    a.state()
                }
            }
            None => AuthState::Unauthenticated,
        }
    }

    pub fn status(&self) -> ClientStatus {
        let lim = self.limiter.lock().unwrap();
        let circuit_open = lim
            .circuit_open_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false);
        let url_cache_entries = self.url_cache.lock().unwrap().len();
        ClientStatus {
            auth_state: match &self.auth {
                Some(_) if lim.auth_failures >= self.circuit_threshold => {
                    "auth_expired".to_string()
                }
                Some(a) => a.state().as_str().to_string(),
                None => "unauthenticated".to_string(),
            },
            mode_warning: self.auth.as_ref().and_then(|a| a.mode_warning.clone()),
            auth_failures: lim.auth_failures,
            circuit_open,
            url_cache_entries,
        }
    }

    pub fn require_auth(&self) -> Result<(), YtError> {
        if self.auth.is_none() {
            return Err(YtError::AuthRequired(
                "YouTube Music cookie auth is not configured".to_string(),
            ));
        }
        Ok(())
    }

    pub fn context(&self) -> Value {
        json!({
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": self.client_version,
                "hl": "en",
                "gl": "US",
                "platform": "DESKTOP",
                "utcOffsetMinutes": 0
            },
            "user": { "lockedSafetyMode": false }
        })
    }

    fn wait_rate_limit(&self, authenticated: bool) -> Result<(), YtError> {
        let sleep_dur = {
            let mut lim = self.limiter.lock().unwrap();
            if authenticated {
                if let Some(until) = lim.circuit_open_until {
                    if Instant::now() < until {
                        return Err(YtError::CircuitOpen(
                            "auth circuit breaker open after repeated failures".to_string(),
                        ));
                    }
                    lim.circuit_open_until = None;
                }
            }
            let min = if authenticated {
                self.min_interval
            } else {
                Duration::from_millis(120).min(self.min_interval)
            };
            let jitter = if authenticated {
                Duration::from_millis(lim.next_jitter_ms(self.jitter_max_ms))
            } else {
                Duration::ZERO
            };
            let wait = lim
                .last_req
                .map(|last| (min + jitter).saturating_sub(last.elapsed()))
                .unwrap_or(Duration::ZERO);
            lim.last_req = Some(Instant::now() + wait);
            wait
        };
        if !sleep_dur.is_zero() {
            std::thread::sleep(sleep_dur);
        }
        Ok(())
    }

    pub fn post_json(
        &self,
        endpoint: &str,
        mut body: Value,
        send_auth: bool,
    ) -> Result<Value, YtError> {
        if let Some(obj) = body.as_object_mut() {
            obj.entry("context").or_insert_with(|| self.context());
        }
        let use_auth = send_auth && self.auth.is_some();
        let url = format!("https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false");

        let mut attempt = 0u32;
        loop {
            self.wait_rate_limit(use_auth)?;
            let mut req = self
                .agent
                .post(&url)
                .set("Content-Type", "application/json")
                .set("User-Agent", USER_AGENT)
                .set("Origin", YT_MUSIC_ORIGIN)
                .set("Referer", "https://music.youtube.com/")
                .set("X-Youtube-Client-Name", "67")
                .set("X-Youtube-Client-Version", &self.client_version);
            if use_auth {
                if let Some(auth) = &self.auth {
                    req = auth.apply_headers(req);
                }
            }
            match req.send_json(body.clone()) {
                Ok(resp) => {
                    let parsed = {
                        let val: Value = resp
                            .into_json()
                            .map_err(|e| YtError::Parse(e.to_string()))?;
                        if is_signin_required(&val) {
                            if use_auth {
                                self.record_auth_failure();
                            }
                            return Err(YtError::AuthRequired(
                                "YouTube Music sign-in required (cookies missing or expired)"
                                    .to_string(),
                            ));
                        }
                        if use_auth {
                            self.limiter.lock().unwrap().auth_failures = 0;
                        }
                        val
                    };
                    release_unused_heap();
                    return Ok(parsed);
                }
                Err(ureq::Error::Status(status, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    if status == 401 || status == 403 {
                        if use_auth {
                            self.record_auth_failure();
                        }
                        return Err(YtError::AuthRequired(format!(
                            "HTTP {status} from {endpoint}: {}",
                            redact(&text.chars().take(160).collect::<String>())
                        )));
                    }
                    if (status == 429 || status >= 500) && attempt < 3 {
                        attempt += 1;
                        let backoff_ms = 500u64 * (1u64 << attempt);
                        std::thread::sleep(Duration::from_millis(backoff_ms));
                        continue;
                    }
                    if status == 429 {
                        return Err(YtError::RateLimited(format!(
                            "HTTP 429 from {endpoint} after retries"
                        )));
                    }
                    if status == 404 {
                        return Err(YtError::NotFound(format!("{endpoint} returned 404")));
                    }
                    return Err(YtError::Http {
                        status,
                        message: text.chars().take(160).collect(),
                    });
                }
                Err(ureq::Error::Transport(t)) => {
                    if attempt < 2 {
                        attempt += 1;
                        std::thread::sleep(Duration::from_millis(300 * u64::from(attempt)));
                        continue;
                    }
                    return Err(YtError::Network(t.to_string()));
                }
            }
        }
    }

    fn record_auth_failure(&self) {
        let mut lim = self.limiter.lock().unwrap();
        lim.auth_failures += 1;
        if lim.auth_failures >= self.circuit_threshold {
            lim.circuit_open_until = Some(Instant::now() + Duration::from_secs(60));
        }
    }

    pub fn search(
        &self,
        query: &str,
        filter: SearchFilter,
        limit: usize,
    ) -> Result<SearchPage, YtError> {
        let mut payload = json!({ "query": query });
        if let Some(params) = filter.params() {
            payload["params"] = Value::String(params.to_string());
        }
        let val = self.post_json("search", payload, false)?;
        let mut page = parse_search(&val);
        // Validate songs filter didn't silently rot (Phase 0 warning).
        if matches!(filter, SearchFilter::Song) {
            let tracks_only: Vec<SearchItem> = page
                .items
                .into_iter()
                .filter(|it| matches!(it, SearchItem::Track(_)))
                .collect();
            page.items = tracks_only;
        }
        page.items.truncate(limit.max(1));
        Ok(page)
    }

    pub fn search_songs(&self, query: &str, limit: usize) -> Result<Vec<Track>, YtError> {
        let page = self.search(query, SearchFilter::Song, limit)?;
        Ok(page
            .items
            .into_iter()
            .filter_map(|it| match it {
                SearchItem::Track(t) => Some(*t),
                _ => None,
            })
            .collect())
    }

    pub fn browse_playlist(
        &self,
        id: &str,
        page_token: Option<&str>,
    ) -> Result<PlaylistPage, YtError> {
        let browse_id = normalize_playlist_browse_id(id);
        let payload = if let Some(tok) = page_token {
            json!({ "continuation": tok })
        } else {
            json!({ "browseId": browse_id })
        };
        let send_auth = browse_id.starts_with("FEmusic_");
        let val = self.post_json("browse", payload, send_auth)?;
        Ok(parse_playlist_browse(&val, &browse_id))
    }

    pub fn browse_album(&self, id: &str) -> Result<AlbumPage, YtError> {
        let val = self.post_json("browse", json!({ "browseId": id }), false)?;
        Ok(parse_album_browse(&val, id))
    }

    pub fn browse_artist(&self, id: &str) -> Result<ArtistPage, YtError> {
        let val = self.post_json("browse", json!({ "browseId": id }), false)?;
        Ok(parse_artist_browse(&val, id))
    }

    pub fn browse_moods(&self, category_params: Option<&str>) -> Result<Value, YtError> {
        match category_params {
            None => {
                let val = self.post_json(
                    "browse",
                    json!({ "browseId": "FEmusic_moods_and_genres" }),
                    false,
                )?;
                let cats: Vec<MoodCategory> = parse_moods_index(&val);
                Ok(serde_json::to_value(cats).unwrap_or(json!([])))
            }
            Some(params) => {
                let val = self.post_json(
                    "browse",
                    json!({
                        "browseId": "FEmusic_moods_and_genres_category",
                        "params": params
                    }),
                    false,
                )?;
                let playlists: Vec<Value> = parse_mood_category_playlists(&val, 40)
                    .into_iter()
                    .map(|(browse_id, title)| json!({ "browse_id": browse_id, "title": title }))
                    .collect();
                Ok(Value::Array(playlists))
            }
        }
    }

    pub fn browse_history(&self) -> Result<Vec<Track>, YtError> {
        let val = self.post_json("browse", json!({ "browseId": "FEmusic_history" }), true)?;
        let mut tracks = Vec::new();
        collect_responsive_tracks(&val, &mut tracks, 100);
        Ok(tracks)
    }

    pub fn browse_home(&self) -> Result<Vec<home::HomeShelf>, YtError> {
        let val = self.post_json("browse", json!({ "browseId": "FEmusic_home" }), true)?;
        Ok(home::parse_home_shelves(&val))
    }

    pub fn browse_explore(&self) -> Result<Vec<home::HomeShelf>, YtError> {
        let val = self.post_json("browse", json!({ "browseId": "FEmusic_explore" }), true)?;
        Ok(explore::parse_explore_shelves(&val))
    }

    pub fn browse_library_playlists(&self) -> Result<Vec<SearchItem>, YtError> {
        let val = self.post_json(
            "browse",
            json!({ "browseId": "FEmusic_library_landing" }),
            true,
        )?;
        let mut items = Vec::new();
        collect_playlists(&val, &mut items, 100);
        Ok(items)
    }

    pub fn radio(&self, video_id: &str, count: usize) -> Result<Vec<Track>, YtError> {
        let want = count.clamp(1, 100);
        let mut out: Vec<Track> = Vec::new();
        let initial = self.post_json(
            "next",
            json!({
                "videoId": video_id,
                "playlistId": format!("RDAMVM{video_id}"),
                "enablePersistentPlaylistPanel": true,
                "isWatchEndpointMusicSupported": true
            }),
            false,
        )?;
        let first = parse_radio_next(&initial);
        for t in first.tracks {
            if !out.iter().any(|x| x.source_id == t.source_id) {
                out.push(t);
            }
        }
        let mut cont = first.continuation;
        let mut hops = 0u32;
        while out.len() < want && cont.is_some() && hops < 3 {
            hops += 1;
            let tok = cont.take().unwrap();
            // Phase 0 gotcha: do NOT send videoId alongside continuation!
            let next_val = self.post_json("next", json!({ "continuation": tok }), false)?;
            let page = parse_radio_next(&next_val);
            for t in page.tracks {
                if !out.iter().any(|x| x.source_id == t.source_id) {
                    out.push(t);
                }
            }
            cont = page.continuation;
        }
        out.truncate(want);
        Ok(out)
    }

    pub fn related(&self, video_id: &str, limit: usize) -> Result<Vec<Track>, YtError> {
        let next_val = self.post_json("next", json!({ "videoId": video_id }), false)?;
        let tabs = parse_watch_tabs(&next_val);
        let Some(bid) = tabs.related_browse_id else {
            return Ok(Vec::new());
        };
        let rel_val = self.post_json("browse", json!({ "browseId": bid }), false)?;
        Ok(parse_related_tracks(&rel_val, limit.max(1)))
    }

    pub fn lyrics(&self, video_id: &str) -> Result<LyricsResult, YtError> {
        let next_val = self.post_json("next", json!({ "videoId": video_id }), false)?;
        let tabs = parse_watch_tabs(&next_val);
        let Some(bid) = tabs.lyrics_browse_id else {
            return Ok(LyricsResult {
                synced_lrc: None,
                plain_text: None,
            });
        };
        let lyr_val = self.post_json("browse", json!({ "browseId": bid }), false)?;
        Ok(parse_lyrics(&lyr_val))
    }

    /// Enrich a bare YouTube video id with real title/artist/album/duration/artwork.
    pub fn fetch_track_metadata(&self, video_id: &str) -> Result<Track, YtError> {
        let val = self.post_json(
            "next",
            json!({
                "videoId": video_id,
                "playlistId": format!("RDAMVM{video_id}"),
                "enablePersistentPlaylistPanel": true,
                "isWatchEndpointMusicSupported": true
            }),
            false,
        )?;
        let page = parse_radio_next(&val);
        if let Some(t) = page.tracks.into_iter().find(|t| t.source_id == video_id) {
            return Ok(t);
        }
        // Fallback: search by videoId in case watch panel omitted it.
        let hits = self.search_songs(video_id, 5)?;
        hits.into_iter()
            .find(|t| t.source_id == video_id)
            .ok_or_else(|| YtError::NotFound(format!("metadata not found for '{video_id}'")))
    }

    /// Direct v1 mood seed (NO taste DB/learning): searches mood query, picks
    /// the top ATV song (or uses caller `seed`), and expands YT Music radio.
    pub fn mood(
        &self,
        vibe: &str,
        seed: Option<&str>,
        count: usize,
    ) -> Result<(String, Vec<Track>), YtError> {
        let seed_id = if let Some(s) = seed {
            s.to_string()
        } else {
            let hits = self.search_songs(vibe, 5)?;
            let best = hits
                .iter()
                .find(|t| t.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV"))
                .or_else(|| hits.first())
                .ok_or_else(|| YtError::NotFound(format!("no mood seed found for '{vibe}'")))?;
            best.source_id.clone()
        };
        let tracks = self.radio(&seed_id, count)?;
        Ok((seed_id, tracks))
    }

    /// Fast-path transient stream URL lookup: checks RAM-only 6 h TTL cache.
    /// Live probe on 2026-12-20 confirmed unauth `player` returns UNPLAYABLE /
    /// LOGIN_REQUIRED / 403 across WEB_REMIX, ANDROID_VR, and TVHTML5, so we
    /// skip the wasted +300 ms HTTP round-trip and fall straight back to yt-dlp.
    pub fn resolve_stream_fast(&self, video_id: &str) -> Option<(String, Option<i64>)> {
        let cached = self.url_cache.lock().unwrap().get(video_id)?;
        let exp = url_cache::parse_expire_param(&cached);
        Some((cached, exp))
    }

    pub fn cache_stream_url(&self, video_id: &str, url: String) {
        let exp = url_cache::parse_expire_param(&url);
        self.url_cache.lock().unwrap().insert(video_id, url, exp);
    }

    pub fn invalidate_stream_url(&self, video_id: &str) {
        self.url_cache.lock().unwrap().remove(video_id);
    }
}

/// Minimal percent-encoder for query parameters (avoids adding a crate).
pub fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Fetch timestamped LRC lyrics from LRCLIB as a fallback when YT Music only
/// returns plain (unsynced) lyrics. Graceful best-effort with 4s timeout.
pub fn fetch_lrclib_lyrics(
    title: &str,
    artist: Option<&str>,
    duration_secs: Option<i64>,
) -> Option<LyricsResult> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(4))
        .build();
    fetch_lrclib_lyrics_with_agent(&agent, title, artist, duration_secs)
}

/// Shared-agent variant so `oded` never allocates a second TLS cert store.
pub fn fetch_lrclib_lyrics_with_agent(
    agent: &ureq::Agent,
    title: &str,
    artist: Option<&str>,
    duration_secs: Option<i64>,
) -> Option<LyricsResult> {
    let clean_title = title.trim();
    if clean_title.is_empty() {
        return None;
    }
    let mut url = format!(
        "https://lrclib.net/api/get?track_name={}",
        url_encode_component(clean_title)
    );
    if let Some(a) = artist.map(str::trim).filter(|s| !s.is_empty()) {
        url.push_str("&artist_name=");
        url.push_str(&url_encode_component(a));
    }
    if let Some(d) = duration_secs.filter(|d| *d > 0) {
        url.push_str(&format!("&duration={d}"));
    }
    let resp = agent
        .get(&url)
        .timeout(Duration::from_secs(4))
        .set("User-Agent", "ode/0.1 (local music client)")
        .call()
        .ok()?;
    let val: Value = resp.into_json().ok()?;
    let synced = val
        .get("syncedLyrics")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let plain = val
        .get("plainLyrics")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    drop(val);
    release_unused_heap();
    if synced.is_none() && plain.is_none() {
        return None;
    }
    Some(LyricsResult {
        synced_lrc: synced,
        plain_text: plain,
    })
}

/// Hint macOS libmalloc to release freed 1-3 MB InnerTube JSON pages right away
/// so `oded` stays lean even after heavy search/radio sessions.
#[cfg(target_os = "macos")]
pub fn release_unused_heap() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn release_unused_heap() {}

pub fn normalize_playlist_browse_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.starts_with("FEmusic_")
        || trimmed.starts_with("VL")
        || trimmed.starts_with("RDCLAK")
        || trimmed.starts_with("MPREb_")
    {
        return trimmed.to_string();
    }
    if let Some(idx) = trimmed.find("list=") {
        let rest = &trimmed[idx + 5..];
        let pid = rest.split('&').next().unwrap_or(rest);
        if pid.starts_with("VL") || pid.starts_with("RDCLAK") {
            return pid.to_string();
        }
        return format!("VL{pid}");
    }
    format!("VL{trimmed}")
}

fn collect_responsive_tracks(v: &Value, out: &mut Vec<Track>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    match v {
        Value::Object(map) => {
            if let Some(r) = map.get("musicResponsiveListItemRenderer") {
                if let Some(SearchItem::Track(t)) = parse_responsive_item(r) {
                    if !out.iter().any(|x| x.source_id == t.source_id) {
                        out.push(*t);
                    }
                }
            }
            for val in map.values() {
                collect_responsive_tracks(val, out, limit);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_responsive_tracks(item, out, limit);
            }
        }
        _ => {}
    }
}

fn collect_playlists(v: &Value, out: &mut Vec<SearchItem>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    match v {
        Value::Object(map) => {
            if let Some(card) = map.get("musicTwoRowItemRenderer") {
                let bid = card
                    .pointer("/navigationEndpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str);
                let title = card
                    .pointer("/title/runs/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let subtitle = card
                    .pointer("/subtitle/runs/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(bid) = bid {
                    if (bid.starts_with("VL") || bid.starts_with("FEmusic_"))
                        && !title.is_empty()
                        && !out.iter().any(|x| {
                            matches!(x, SearchItem::Playlist { browse_id, .. } if browse_id == bid)
                        })
                    {
                        out.push(SearchItem::Playlist {
                            browse_id: bid.to_string(),
                            title,
                            subtitle,
                            artwork_url: None,
                        });
                    }
                }
            }
            for val in map.values() {
                collect_playlists(val, out, limit);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_playlists(item, out, limit);
            }
        }
        _ => {}
    }
}
