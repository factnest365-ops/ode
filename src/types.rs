use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Canonical source name for tracks backed by YouTube Music.
pub const YOUTUBE_MUSIC_SOURCE: &str = "youtube_music";

/// Canonical track persisted in SQLite. Never holds an expiring stream URL:
/// for YouTube, `source_url` is the canonical watch URL; resolution happens
/// fresh at play time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub source: String,
    pub source_id: String,
    pub source_url: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_secs: Option<i64>,
    pub artwork_url: Option<String>,
    pub music_video_type: Option<String>,
    pub updated_at: i64,
}

impl Track {
    pub fn yt(video_id: &str) -> Self {
        Track {
            id: format!("yt:{video_id}"),
            source: YOUTUBE_MUSIC_SOURCE.to_string(),
            source_id: video_id.to_string(),
            source_url: format!("https://music.youtube.com/watch?v={video_id}"),
            title: video_id.to_string(),
            artist: None,
            album: None,
            duration_secs: None,
            artwork_url: None,
            music_video_type: None,
            updated_at: now_unix(),
        }
    }

    pub fn local(path: &str, duration_secs: Option<i64>) -> Self {
        let title = std::path::Path::new(path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
        Track {
            id: format!("local:{}", stable_hash(path)),
            source: "local".to_string(),
            source_id: path.to_string(),
            source_url: path.to_string(),
            title,
            artist: None,
            album: None,
            duration_secs,
            artwork_url: None,
            music_video_type: None,
            updated_at: now_unix(),
        }
    }

    pub fn is_local(&self) -> bool {
        self.source == "local"
    }

    pub fn is_youtube_music(&self) -> bool {
        self.source == YOUTUBE_MUSIC_SOURCE
    }
}

/// Stable FNV-1a hash (no extra dependency) for local file ids.
pub fn stable_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    pub item_id: i64,
    pub pos: i64,
    pub track_id: String,
    pub track: Track,
    pub origin: String,
    pub origin_detail: Option<String>,
    pub added_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    Off,
    One,
    All,
}

impl RepeatMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::One => "one",
            RepeatMode::All => "all",
        }
    }
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "one" => RepeatMode::One,
            "all" => RepeatMode::All,
            _ => RepeatMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayState {
    Stopped,
    Paused,
    Playing,
}

impl PlayState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlayState::Stopped => "stopped",
            PlayState::Paused => "paused",
            PlayState::Playing => "playing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EqPreset {
    Flat,
    Bass,
    Vocal,
    Bright,
    Night,
    Off,
}

impl EqPreset {
    pub const ALL: [EqPreset; 6] = [
        EqPreset::Flat,
        EqPreset::Bass,
        EqPreset::Vocal,
        EqPreset::Bright,
        EqPreset::Night,
        EqPreset::Off,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            EqPreset::Flat => "flat",
            EqPreset::Bass => "bass",
            EqPreset::Vocal => "vocal",
            EqPreset::Bright => "bright",
            EqPreset::Night => "night",
            EqPreset::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "flat" => Some(EqPreset::Flat),
            "bass" => Some(EqPreset::Bass),
            "vocal" => Some(EqPreset::Vocal),
            "bright" => Some(EqPreset::Bright),
            "night" => Some(EqPreset::Night),
            "off" => Some(EqPreset::Off),
            _ => None,
        }
    }

    /// ffmpeg audio-filter fragment for this preset, if any.
    pub fn ffmpeg_filter(&self) -> Option<String> {
        let f = |freq: u32, gain: i32| format!("equalizer=f={freq}:width_type=o:width=2:g={gain}");
        let parts: &[String] = match self {
            EqPreset::Flat | EqPreset::Off => return None,
            EqPreset::Bass => &[f(60, 6), f(150, 5), f(300, 2)],
            EqPreset::Vocal => &[f(300, -2), f(1000, 4), f(3000, 4), f(8000, 1)],
            EqPreset::Bright => &[f(200, -2), f(4000, 3), f(8000, 5), f(12000, 4)],
            EqPreset::Night => &[f(100, -7), f(500, -3), f(4000, -2), f(10000, -8)],
        };
        // Leak-free: build owned strings into one fragment.
        let owned: Vec<String> = parts.to_vec();
        Some(owned.join(","))
    }
}
