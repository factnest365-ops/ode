//! Pure UI state & event reducer for the attachable `ratatui` client.
//!
//! Zero direct DB, mpv, or ffmpeg ownership — mirrors daemon JSON events only.

use crate::player::envelope::ENVELOPE_BANDS;
use crate::types::{EqPreset, PlayState, QueueItem, RepeatMode, Track};
use crate::ui::fx::DEFAULT_ACCENT_RGB;
use crate::ui::theme::ThemeKind;
use crate::ytmusic::home::HomeShelf;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    NowPlaying,
    Queue,
    Lyrics,
    Explore,
    Search,
    Library,
    Activity,
    Playlist,
}

impl ActiveTab {
    pub const ALL: [ActiveTab; 8] = [
        ActiveTab::NowPlaying,
        ActiveTab::Queue,
        ActiveTab::Lyrics,
        ActiveTab::Explore,
        ActiveTab::Search,
        ActiveTab::Library,
        ActiveTab::Activity,
        ActiveTab::Playlist,
    ];

    pub fn index(self) -> usize {
        match self {
            ActiveTab::NowPlaying => 0,
            ActiveTab::Queue => 1,
            ActiveTab::Lyrics => 2,
            ActiveTab::Explore => 3,
            ActiveTab::Search => 4,
            ActiveTab::Library => 5,
            ActiveTab::Activity => 6,
            ActiveTab::Playlist => 7,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            ActiveTab::NowPlaying => "Home",
            ActiveTab::Queue => "Queue",
            ActiveTab::Lyrics => "Lyrics",
            ActiveTab::Explore => "Explore",
            ActiveTab::Search => "Search",
            ActiveTab::Library => "Library",
            ActiveTab::Activity => "Activity",
            ActiveTab::Playlist => "Playlist",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LrcLine {
    pub time_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalSummary {
    pub token: String,
    pub action: String,
    pub target_json: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditLine {
    pub id: i64,
    pub actor: String,
    pub action: String,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowseResult {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub section: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    UpNext,
    Lyrics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub item_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<i64>,
    pub input: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivePlaylist {
    pub id: i64,
    pub name: String,
    pub tracks: Vec<PlaylistTrack>,
}

pub const MOOD_CHIPS: [&str; 6] = [
    "For You",
    "Energize",
    "Focus",
    "Relax",
    "Workout",
    "Late Night",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchFilterChip {
    #[default]
    All,
    Songs,
    Playlists,
    Albums,
    Videos,
    Podcasts,
}

impl SearchFilterChip {
    pub const ALL: [SearchFilterChip; 6] = [
        SearchFilterChip::All,
        SearchFilterChip::Songs,
        SearchFilterChip::Playlists,
        SearchFilterChip::Albums,
        SearchFilterChip::Videos,
        SearchFilterChip::Podcasts,
    ];

    pub fn index(self) -> usize {
        match self {
            SearchFilterChip::All => 0,
            SearchFilterChip::Songs => 1,
            SearchFilterChip::Playlists => 2,
            SearchFilterChip::Albums => 3,
            SearchFilterChip::Videos => 4,
            SearchFilterChip::Podcasts => 5,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(SearchFilterChip::All)
    }

    pub fn label(self) -> &'static str {
        match self {
            SearchFilterChip::All => "All",
            SearchFilterChip::Songs => "Songs",
            SearchFilterChip::Playlists => "Playlists",
            SearchFilterChip::Albums => "Albums",
            SearchFilterChip::Videos => "Videos",
            SearchFilterChip::Podcasts => "Podcasts",
        }
    }

    pub fn filter_param(self) -> Option<&'static str> {
        match self {
            SearchFilterChip::All => None,
            SearchFilterChip::Songs => Some("songs"),
            SearchFilterChip::Playlists => Some("playlists"),
            SearchFilterChip::Albums => Some("albums"),
            SearchFilterChip::Videos => Some("videos"),
            SearchFilterChip::Podcasts => Some("podcasts"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForYouItem {
    pub track_id: String,
    pub source: String,
    pub input: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<i64>,
    pub reason: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PaletteAction {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

pub fn default_palette_actions() -> Vec<PaletteAction> {
    vec![
        PaletteAction {
            id: "toggle",
            label: "Playback: Play / Pause",
            hint: "Space",
        },
        PaletteAction {
            id: "next",
            label: "Playback: Next Track",
            hint: "n",
        },
        PaletteAction {
            id: "prev",
            label: "Playback: Previous Track",
            hint: "p",
        },
        PaletteAction {
            id: "stop",
            label: "Playback: Stop",
            hint: "s",
        },
        PaletteAction {
            id: "eq:flat",
            label: "EQ Preset: Flat",
            hint: "",
        },
        PaletteAction {
            id: "eq:bass",
            label: "EQ Preset: Bass",
            hint: "",
        },
        PaletteAction {
            id: "eq:vocal",
            label: "EQ Preset: Vocal",
            hint: "",
        },
        PaletteAction {
            id: "eq:bright",
            label: "EQ Preset: Bright",
            hint: "",
        },
        PaletteAction {
            id: "eq:night",
            label: "EQ Preset: Night",
            hint: "",
        },
        PaletteAction {
            id: "eq:off",
            label: "EQ Preset: Off",
            hint: "",
        },
        PaletteAction {
            id: "normalize:toggle",
            label: "Audio: Toggle Loudness Normalize",
            hint: "",
        },
        PaletteAction {
            id: "sleep:30",
            label: "Sleep Timer: 30 minutes",
            hint: "",
        },
        PaletteAction {
            id: "sleep:60",
            label: "Sleep Timer: 60 minutes",
            hint: "",
        },
        PaletteAction {
            id: "sleep:off",
            label: "Sleep Timer: Off",
            hint: "",
        },
        PaletteAction {
            id: "shuffle:toggle",
            label: "Queue: Toggle Shuffle",
            hint: "S",
        },
        PaletteAction {
            id: "for_you:enqueue",
            label: "For You: Enqueue 25 Tracks",
            hint: "",
        },
        PaletteAction {
            id: "taste:like",
            label: "Taste: Like Current Track (local)",
            hint: "l",
        },
        PaletteAction {
            id: "taste:dislike",
            label: "Taste: Dislike & Skip Current (local)",
            hint: "x",
        },
        PaletteAction {
            id: "view:now_playing",
            label: "View: Now Playing",
            hint: "1",
        },
        PaletteAction {
            id: "view:for_you",
            label: "View: For You",
            hint: "F",
        },
        PaletteAction {
            id: "view:lyrics",
            label: "View: Lyrics",
            hint: "L",
        },
        PaletteAction {
            id: "sidebar:toggle",
            label: "View: Toggle Left Sidebar",
            hint: "b",
        },
        PaletteAction {
            id: "queue:toggle",
            label: "Queue: Toggle Rail / Drawer",
            hint: "q",
        },
        PaletteAction {
            id: "art:toggle",
            label: "View: Toggle Album Artwork",
            hint: "A",
        },
        PaletteAction {
            id: "repeat:cycle",
            label: "Queue: Cycle Repeat Mode",
            hint: "r",
        },
        PaletteAction {
            id: "clear:played",
            label: "Queue: Clear Played Items",
            hint: "c",
        },
        PaletteAction {
            id: "theme:bakelite",
            label: "Theme: Studio Dark",
            hint: "",
        },
        PaletteAction {
            id: "theme:light",
            label: "Theme: Studio Light",
            hint: "",
        },
        PaletteAction {
            id: "theme:native",
            label: "Theme: Terminal Native",
            hint: "",
        },
        PaletteAction {
            id: "undo",
            label: "Activity: Undo Last Action",
            hint: "u",
        },
        PaletteAction {
            id: "browse",
            label: "Browse: Search YT Music / Import Spotify",
            hint: "/",
        },
    ]
}

#[derive(Debug, Clone)]
pub struct UiState {
    pub state: PlayState,
    pub current: Option<QueueItem>,
    pub queue: Vec<QueueItem>,
    pub queue_cursor: usize,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    pub volume: u8,
    pub speed: f32,
    pub eq: EqPreset,
    pub normalize: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub liked_current: bool,
    pub active_mood: Option<String>,
    pub active_radio_seed: Option<String>,
    pub rss_kb: Option<u64>,
    pub tab: ActiveTab,
    pub theme_kind: ThemeKind,
    pub synced_lyrics: Vec<LrcLine>,
    pub plain_lyrics: Option<String>,
    pub browse_query: String,
    pub browse_editing: bool,
    pub browse_results: Vec<BrowseResult>,
    pub browse_cursor: usize,
    pub search_filter: SearchFilterChip,
    pub home_shelves: Vec<HomeShelf>,
    pub home_scroll: usize,
    pub explore_shelves: Vec<HomeShelf>,
    pub session_queue_active: bool,
    pub audio_bands: [f32; ENVELOPE_BANDS],
    pub audio_active: bool,
    pub accent_rgb: (u8, u8, u8),
    pub fullscreen_mode: bool,
    pub mini_mode: bool,
    pub eq_open: bool,
    pub eq_index: usize,
    pub library_items: Vec<LibraryEntry>,
    pub library_cursor: usize,
    pub for_you_items: Vec<ForYouItem>,
    pub for_you_cursor: usize,
    pub for_you_loading: bool,
    pub for_you_context: Option<String>,
    pub sidebar_open: bool,
    pub sidebar_playlists: Vec<PlaylistSummary>,
    pub active_playlist: Option<ActivePlaylist>,
    pub active_playlist_cursor: usize,
    pub creating_playlist: bool,
    pub new_playlist_name: String,
    pub right_tab: RightTab,
    pub active_mood_chip: usize,
    pub queue_rail_open: bool,
    pub queue_drawer_open: bool,
    pub queue_focus: bool,
    pub show_artwork: bool,
    pub audit_log: Vec<AuditLine>,
    pub pending_proposals: Vec<ProposalSummary>,
    pub inspect_proposal: bool,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_cursor: usize,
    pub help_open: bool,
    pub status_message: Option<String>,
    pub connected: bool,
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            state: PlayState::Stopped,
            current: None,
            queue: Vec::new(),
            queue_cursor: 0,
            position_secs: 0.0,
            duration_secs: None,
            volume: 80,
            speed: 1.0,
            eq: EqPreset::Flat,
            normalize: true,
            shuffle: false,
            repeat: RepeatMode::Off,
            liked_current: false,
            active_mood: None,
            active_radio_seed: None,
            rss_kb: None,
            tab: ActiveTab::NowPlaying,
            theme_kind: ThemeKind::Bakelite,
            synced_lyrics: Vec::new(),
            plain_lyrics: None,
            browse_query: String::new(),
            browse_editing: false,
            browse_results: Vec::new(),
            browse_cursor: 0,
            search_filter: SearchFilterChip::All,
            home_shelves: Vec::new(),
            home_scroll: 0,
            explore_shelves: Vec::new(),
            session_queue_active: false,
            audio_bands: [0.0; ENVELOPE_BANDS],
            audio_active: false,
            accent_rgb: DEFAULT_ACCENT_RGB,
            fullscreen_mode: false,
            mini_mode: false,
            eq_open: false,
            eq_index: 0,
            library_items: Vec::new(),
            library_cursor: 0,
            for_you_items: Vec::new(),
            for_you_cursor: 0,
            for_you_loading: false,
            for_you_context: None,
            sidebar_open: true,
            sidebar_playlists: Vec::new(),
            active_playlist: None,
            active_playlist_cursor: 0,
            creating_playlist: false,
            new_playlist_name: String::new(),
            right_tab: RightTab::UpNext,
            active_mood_chip: 0,
            queue_rail_open: true,
            queue_drawer_open: false,
            queue_focus: false,
            show_artwork: true,
            audit_log: Vec::new(),
            pending_proposals: Vec::new(),
            inspect_proposal: false,
            palette_open: false,
            palette_query: String::new(),
            palette_cursor: 0,
            help_open: false,
            status_message: None,
            connected: false,
        }
    }
}

impl UiState {
    pub fn apply_status(&mut self, data: &Value) {
        self.connected = true;
        if let Some(s) = data.get("state").and_then(Value::as_str) {
            self.state = match s {
                "playing" => PlayState::Playing,
                "paused" => PlayState::Paused,
                _ => PlayState::Stopped,
            };
        }
        if let Some(pos) = data.get("position_secs").and_then(Value::as_f64) {
            self.position_secs = pos;
        }
        if let Some(dur) = data.get("duration_secs").and_then(Value::as_f64) {
            self.duration_secs = Some(dur);
        }
        if let Some(v) = data.get("volume").and_then(Value::as_u64) {
            self.volume = v.min(100) as u8;
        }
        if let Some(sp) = data.get("speed").and_then(Value::as_f64) {
            self.speed = sp as f32;
        }
        if let Some(eq) = data.get("eq").and_then(Value::as_str) {
            if let Some(p) = EqPreset::parse(eq) {
                self.eq = p;
                self.eq_index = EqPreset::ALL.iter().position(|x| *x == p).unwrap_or(0);
            }
        }
        if let Some(n) = data.get("normalize").and_then(Value::as_bool) {
            self.normalize = n;
        }
        if let Some(sh) = data.get("shuffle").and_then(Value::as_bool) {
            self.shuffle = sh;
        }
        if let Some(rep) = data.get("repeat").and_then(Value::as_str) {
            self.repeat = RepeatMode::from_str_lossy(rep);
        }
        if let Some(rss) = data.get("rss_kb").and_then(Value::as_u64) {
            self.rss_kb = Some(rss);
        }
        if let Some(mood) = data.get("active_mood") {
            self.active_mood = mood.as_str().map(|s| s.to_string());
        }
        if let Some(seed) = data.get("active_radio_seed") {
            self.active_radio_seed = seed.as_str().map(|s| s.to_string());
        }
        if let Some(arr) = data.get("audio_bands").and_then(Value::as_array) {
            for (i, v) in arr.iter().take(ENVELOPE_BANDS).enumerate() {
                if let Some(f) = v.as_f64() {
                    self.audio_bands[i] = (f as f32).clamp(0.0, 1.0);
                }
            }
        }
        if let Some(act) = data.get("audio_active").and_then(Value::as_bool) {
            self.audio_active = act;
        }
        if let Some(cur) = data.get("current") {
            let prev_id = self.current.as_ref().map(|c| c.track.id.clone());
            if cur.is_null() {
                self.current = None;
                self.duration_secs = None;
                self.position_secs = 0.0;
                self.liked_current = false;
            } else if let Ok(item) = serde_json::from_value::<QueueItem>(cur.clone()) {
                if prev_id.as_deref() != Some(item.track.id.as_str()) {
                    self.liked_current = false;
                }
                self.duration_secs = self
                    .duration_secs
                    .or_else(|| item.track.duration_secs.map(|d| d as f64));
                self.current = Some(item);
            }
        }
    }

    pub fn apply_event(&mut self, event_name: &str, data: &Value) {
        self.connected = true;
        match event_name {
            "state_changed" => self.apply_status(data),
            "progress" => {
                if let Some(pos) = data.get("position_secs").and_then(Value::as_f64) {
                    self.position_secs = pos;
                }
                if let Some(dur) = data.get("duration_secs").and_then(Value::as_f64) {
                    self.duration_secs = Some(dur);
                }
                if let Some(arr) = data.get("audio_bands").and_then(Value::as_array) {
                    for (i, v) in arr.iter().take(ENVELOPE_BANDS).enumerate() {
                        if let Some(f) = v.as_f64() {
                            self.audio_bands[i] = (f as f32).clamp(0.0, 1.0);
                        }
                    }
                }
                if let Some(act) = data.get("audio_active").and_then(Value::as_bool) {
                    self.audio_active = act;
                }
            }
            "track_changed" => {
                self.position_secs = data
                    .get("position_secs")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if let Some(track_val) = data.get("track") {
                    if let Ok(track) = serde_json::from_value::<Track>(track_val.clone()) {
                        let prev_id = self.current.as_ref().map(|c| c.track.id.as_str());
                        if prev_id != Some(track.id.as_str()) {
                            self.liked_current = false;
                        }
                        self.duration_secs = track.duration_secs.map(|d| d as f64);
                        let item_id = data.get("item_id").and_then(Value::as_i64).unwrap_or(0);
                        self.current = Some(QueueItem {
                            item_id,
                            pos: 0,
                            track_id: track.id.clone(),
                            track,
                            origin: "agent".to_string(),
                            origin_detail: None,
                            added_at: 0,
                        });
                    }
                }
                self.synced_lyrics.clear();
                self.plain_lyrics = None;
            }
            "queue_updated" => {
                if let Some(sh) = data.get("shuffle").and_then(Value::as_bool) {
                    self.shuffle = sh;
                }
                if let Some(arr) = data.get("items").and_then(Value::as_array) {
                    let parsed: Vec<QueueItem> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<QueueItem>(v.clone()).ok())
                        .collect();
                    if !parsed.is_empty() || arr.is_empty() {
                        self.queue = parsed;
                        if self.queue_cursor >= self.queue.len() {
                            self.queue_cursor = self.queue.len().saturating_sub(1);
                        }
                    }
                }
            }
            "proposal_created" => {
                if let Ok(p) = serde_json::from_value::<ProposalSummary>(data.clone()) {
                    if !self.pending_proposals.iter().any(|x| x.token == p.token) {
                        self.pending_proposals.push(p);
                    }
                }
            }
            "proposal_applied" | "proposal_rejected" => {
                if let Some(tok) = data.get("token").and_then(Value::as_str) {
                    self.pending_proposals.retain(|p| p.token != tok);
                    if self.pending_proposals.is_empty() {
                        self.inspect_proposal = false;
                    }
                }
            }
            "human_override" => {
                self.status_message = Some("Human override applied".to_string());
            }
            "error" => {
                if let Some(msg) = data.get("message").and_then(Value::as_str) {
                    self.status_message = Some(format!("ERR: {msg}"));
                }
            }
            _ => {}
        }
    }

    pub fn active_lyric_index(&self) -> Option<usize> {
        if self.synced_lyrics.is_empty() {
            return None;
        }
        let mut idx = 0usize;
        for (i, line) in self.synced_lyrics.iter().enumerate() {
            if line.time_secs <= self.position_secs {
                idx = i;
            } else {
                break;
            }
        }
        Some(idx)
    }

    /// Populate `browse_results` from a `search` RPC `data` payload.
    /// Accepts `"title"` (Track/Album/Playlist) or `"name"` (Artist).
    pub fn apply_search_results(&mut self, data: &Value) {
        if let Some(arr) = data.get("items").and_then(Value::as_array) {
            self.browse_results = arr
                .iter()
                .filter_map(|it| {
                    Some(BrowseResult {
                        kind: it.get("kind")?.as_str()?.to_string(),
                        id: it
                            .get("source_id")
                            .or_else(|| it.get("browse_id"))?
                            .as_str()?
                            .to_string(),
                        title: it
                            .get("title")
                            .or_else(|| it.get("name"))?
                            .as_str()?
                            .to_string(),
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
            self.browse_cursor = 0;
            self.status_message = Some(format!("Found {} results", self.browse_results.len()));
        }
    }

    /// Populate `active_playlist` from a `browse.playlist`, `browse.album`, or `browse.artist` RPC payload.
    pub fn apply_browse_page(&mut self, method: &str, data: &Value) {
        let name = data
            .get("title")
            .or_else(|| data.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(match method {
                "browse.album" => "Album",
                "browse.artist" => "Artist",
                _ => "Playlist",
            })
            .to_string();
        let arr = data
            .get("tracks")
            .or_else(|| data.get("top_tracks"))
            .or_else(|| data.get("items"))
            .and_then(Value::as_array);
        let tracks = arr
            .map(|items| {
                items
                    .iter()
                    .filter_map(crate::ui::rpc::parse_playlist_track)
                    .collect()
            })
            .unwrap_or_default();
        self.active_playlist = Some(ActivePlaylist {
            id: 0,
            name: name.clone(),
            tracks,
        });
        self.active_playlist_cursor = 0;
        self.tab = ActiveTab::Playlist;
        self.queue_focus = false;
        self.status_message = Some(format!("Opened: {name}"));
    }

    pub fn has_overlay(&self) -> bool {
        self.inspect_proposal
            || self.palette_open
            || self.help_open
            || self.queue_drawer_open
            || self.creating_playlist
    }

    /// Cover art URL to display in the sidebar hero slot for the active tab:
    /// selected search result on Browse, selected recommendation on Home/For You,
    /// falling back to the currently playing track's artwork everywhere.
    pub fn active_artwork_url(&self) -> Option<String> {
        let tab_art = match self.tab {
            ActiveTab::Search => self
                .browse_results
                .get(self.browse_cursor)
                .and_then(|r| r.artwork_url.clone()),
            ActiveTab::NowPlaying | ActiveTab::Explore => self
                .for_you_items
                .get(self.for_you_cursor)
                .and_then(|r| r.artwork_url.clone()),
            _ => None,
        };
        tab_art.or_else(|| {
            self.current
                .as_ref()
                .and_then(|c| c.track.artwork_url.clone())
        })
    }

    pub fn filtered_palette(&self) -> Vec<PaletteAction> {
        let all = default_palette_actions();
        let q = self.palette_query.trim();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|a| fuzzy_matches(q, a.label) || fuzzy_matches(q, a.id))
            .collect()
    }
}

pub fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

/// Parse standard `[mm:ss.xx]` or `[mm:ss]` LRC lines into sorted `LrcLine`s.
pub fn parse_lrc(lrc: &str) -> Vec<LrcLine> {
    let mut out = Vec::new();
    for raw in lrc.lines() {
        let line = raw.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(end) = line.find(']') else {
            continue;
        };
        let stamp = &line[1..end];
        let text = line[end + 1..].trim().to_string();
        if let Some((m_str, s_str)) = stamp.split_once(':') {
            if let (Ok(m), Ok(s)) = (m_str.parse::<u64>(), s_str.parse::<f64>()) {
                out.push(LrcLine {
                    time_secs: (m as f64) * 60.0 + s,
                    text,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Case-insensitive subsequence fuzzy match.
pub fn fuzzy_matches(query: &str, candidate: &str) -> bool {
    let q = query.to_ascii_lowercase();
    let c = candidate.to_ascii_lowercase();
    let mut it = c.chars();
    for ch in q.chars().filter(|ch| !ch.is_whitespace()) {
        if !it.any(|x| x == ch) {
            return false;
        }
    }
    true
}
