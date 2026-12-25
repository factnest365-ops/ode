//! Defensive InnerTube `WEB_REMIX` JSON parsers matching `docs/phase0/innertube.md`.
//!
//! Drops raw JSON immediately and keeps only compact `Track` / DTO structs.

use crate::types::{now_unix, Track, YOUTUBE_MUSIC_SOURCE};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchPage {
    pub items: Vec<SearchItem>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchItem {
    Track(Box<Track>),
    Album {
        browse_id: String,
        title: String,
        subtitle: String,
        artwork_url: Option<String>,
    },
    Artist {
        browse_id: String,
        name: String,
        subtitle: String,
        artwork_url: Option<String>,
    },
    Playlist {
        browse_id: String,
        title: String,
        subtitle: String,
        artwork_url: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistPage {
    pub playlist_id: String,
    pub title: String,
    pub description: Option<String>,
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
    /// Phase 0 finding: YT Music playlist browse hard-caps at 100 items with no continuation.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlbumPage {
    pub browse_id: String,
    pub title: String,
    pub description: Option<String>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtistPage {
    pub browse_id: String,
    pub name: String,
    pub description: Option<String>,
    pub top_tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoodCategory {
    pub title: String,
    pub params: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadioPage {
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchTabs {
    pub lyrics_browse_id: Option<String>,
    pub related_browse_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsResult {
    pub synced_lrc: Option<String>,
    pub plain_text: Option<String>,
}

/// Phase 0 finding: unauth library browse returns HTTP 200 with a sign-in
/// `messageRenderer` instead of HTTP 401/403.
pub fn is_signin_required(root: &Value) -> bool {
    let mut found = false;
    walk(root, &mut |v| {
        if found {
            return;
        }
        if let Some(mr) = v.get("messageRenderer") {
            let text = runs_text(mr.get("text"))
                .or_else(|| runs_text(mr.get("subtext")))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let has_signin_btn = mr
                .get("button")
                .and_then(|b| b.pointer("/buttonRenderer/navigationEndpoint/signInEndpoint"))
                .is_some();
            if has_signin_btn
                || text.contains("sign in to view")
                || text.contains("keep track of your music")
                || text.contains("sign in to see")
                || text.contains("sign in to save")
            {
                found = true;
            }
        }
    });
    found
}

pub fn parse_duration_secs(text: &str) -> Option<i64> {
    let s = text.trim();
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit() || c == ':') {
        return None;
    }
    let parts: Vec<i64> = s.split(':').filter_map(|p| p.parse::<i64>().ok()).collect();
    match parts.as_slice() {
        [m, sec] if *sec < 60 => Some(m * 60 + sec),
        [h, m, sec] if *m < 60 && *sec < 60 => Some(h * 3600 + m * 60 + sec),
        _ => None,
    }
}

pub fn parse_search(root: &Value) -> SearchPage {
    let mut items = Vec::new();
    let mut continuation = None;

    if let Some(cont) = root.pointer("/continuationContents/musicShelfContinuation") {
        parse_shelf_items(cont.get("contents"), &mut items);
        continuation = extract_continuation(cont.get("continuations"));
        return SearchPage {
            items,
            continuation,
        };
    }

    if let Some(sections) = root
        .pointer("/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
        .and_then(Value::as_array)
    {
        for sec in sections {
            if let Some(shelf) = sec.get("musicShelfRenderer") {
                parse_shelf_items(shelf.get("contents"), &mut items);
                if continuation.is_none() {
                    continuation = extract_continuation(shelf.get("continuations"));
                }
            } else if let Some(item_sec) = sec.get("itemSectionRenderer") {
                parse_shelf_items(item_sec.get("contents"), &mut items);
            }
        }
    }

    SearchPage {
        items,
        continuation,
    }
}

fn parse_shelf_items(contents: Option<&Value>, out: &mut Vec<SearchItem>) {
    let Some(arr) = contents.and_then(Value::as_array) else {
        return;
    };
    for entry in arr {
        let Some(r) = entry.get("musicResponsiveListItemRenderer") else {
            continue;
        };
        if let Some(item) = parse_responsive_item(r) {
            out.push(item);
        }
    }
}

pub fn parse_responsive_item(r: &Value) -> Option<SearchItem> {
    let title = flex_col_text(r, 0)?;
    let subtitle = flex_col_text(r, 1).unwrap_or_default();
    let artwork_url =
        largest_thumbnail(r.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails"));

    // Check watchEndpoint (songs/videos) via canonical overlay path first, then flexColumns[0].
    let watch = r
        .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint")
        .or_else(|| r.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint"));
    if let Some(w) = watch {
        if let Some(video_id) = w.get("videoId").and_then(Value::as_str) {
            let music_video_type = w
                .pointer(
                    "/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType",
                )
                .and_then(Value::as_str)
                .map(str::to_string);
            let (artist, album, duration_secs) = parse_meta_segments(r, &subtitle);
            let track = Track {
                id: format!("yt:{video_id}"),
                source: YOUTUBE_MUSIC_SOURCE.to_string(),
                source_id: video_id.to_string(),
                source_url: format!("https://music.youtube.com/watch?v={video_id}"),
                title,
                artist,
                album,
                duration_secs,
                artwork_url,
                music_video_type,
                updated_at: now_unix(),
            };
            return Some(SearchItem::Track(Box::new(track)));
        }
    }

    // Item-level browseEndpoint (album, artist, playlist) — NEVER read flexColumns[1] for playlists.
    if let Some(b) = r.pointer("/navigationEndpoint/browseEndpoint") {
        let browse_id = b.get("browseId").and_then(Value::as_str)?.to_string();
        let page_type = b
            .pointer(
                "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
            )
            .and_then(Value::as_str)
            .unwrap_or("");
        if browse_id.starts_with("MPREb_") || page_type == "MUSIC_PAGE_TYPE_ALBUM" {
            return Some(SearchItem::Album {
                browse_id,
                title,
                subtitle,
                artwork_url,
            });
        }
        if browse_id.starts_with("UC") || page_type == "MUSIC_PAGE_TYPE_ARTIST" {
            return Some(SearchItem::Artist {
                browse_id,
                name: title,
                subtitle,
                artwork_url,
            });
        }
        if browse_id.starts_with("VL") || page_type == "MUSIC_PAGE_TYPE_PLAYLIST" {
            return Some(SearchItem::Playlist {
                browse_id,
                title,
                subtitle,
                artwork_url,
            });
        }
    }
    None
}

fn parse_meta_segments(r: &Value, subtitle: &str) -> (Option<String>, Option<String>, Option<i64>) {
    let mut parts: Vec<&str> = subtitle
        .split(" • ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut duration_secs = None;
    if let Some(last) = parts.last() {
        if let Some(d) = parse_duration_secs(last) {
            duration_secs = Some(d);
            parts.pop();
        }
    }
    if duration_secs.is_none() {
        if let Some(fixed) = r
            .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs/0/text")
            .and_then(Value::as_str)
        {
            duration_secs = parse_duration_secs(fixed);
        }
    }
    if let Some(first) = parts.first() {
        if matches!(
            *first,
            "Song" | "Video" | "Album" | "Artist" | "Playlist" | "Episode"
        ) {
            parts.remove(0);
        }
    }
    let artist = parts.first().map(|s| (*s).to_string());
    let album = parts.get(1).map(|s| (*s).to_string());
    (artist, album, duration_secs)
}

pub fn parse_playlist_browse(root: &Value, fallback_id: &str) -> PlaylistPage {
    let mf = root.pointer("/microformat/microformatDataRenderer");
    let title = mf
        .and_then(|m| m.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| runs_text(root.pointer("/header/musicDetailHeaderRenderer/title")))
        .unwrap_or_else(|| fallback_id.to_string());
    let description = mf
        .and_then(|m| m.get("description"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut tracks = Vec::new();
    let mut continuation = None;
    let mut playlist_id = fallback_id.to_string();

    walk(root, &mut |v| {
        if let Some(shelf) = v.get("musicPlaylistShelfRenderer") {
            if let Some(pid) = shelf.get("playlistId").and_then(Value::as_str) {
                playlist_id = pid.to_string();
            }
            if let Some(arr) = shelf.get("contents").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(r) = entry.get("musicResponsiveListItemRenderer") {
                        if let Some(SearchItem::Track(t)) = parse_responsive_item(r) {
                            tracks.push(*t);
                        }
                    }
                }
            }
            if continuation.is_none() {
                continuation = extract_continuation(shelf.get("continuations"));
            }
        }
    });

    let truncated = tracks.len() == 100 && continuation.is_none();
    PlaylistPage {
        playlist_id,
        title,
        description,
        tracks,
        continuation,
        truncated,
    }
}

pub fn parse_album_browse(root: &Value, browse_id: &str) -> AlbumPage {
    let mf = root.pointer("/microformat/microformatDataRenderer");
    let title = mf
        .and_then(|m| m.get("title"))
        .and_then(Value::as_str)
        .unwrap_or(browse_id)
        .to_string();
    let description = mf
        .and_then(|m| m.get("description"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut tracks = Vec::new();
    walk(root, &mut |v| {
        if let Some(shelf) = v.get("musicShelfRenderer") {
            if let Some(arr) = shelf.get("contents").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(r) = entry.get("musicResponsiveListItemRenderer") {
                        if let Some(SearchItem::Track(t)) = parse_responsive_item(r) {
                            tracks.push(*t);
                        }
                    }
                }
            }
        }
    });
    AlbumPage {
        browse_id: browse_id.to_string(),
        title,
        description,
        tracks,
    }
}

pub fn parse_artist_browse(root: &Value, browse_id: &str) -> ArtistPage {
    let name = runs_text(root.pointer("/header/musicImmersiveHeaderRenderer/title"))
        .or_else(|| runs_text(root.pointer("/header/musicVisualHeaderRenderer/title")))
        .or_else(|| {
            root.pointer("/microformat/microformatDataRenderer/title")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| browse_id.to_string());
    let description = runs_text(root.pointer("/header/musicImmersiveHeaderRenderer/description"));
    let mut top_tracks = Vec::new();
    walk(root, &mut |v| {
        if let Some(shelf) = v.get("musicShelfRenderer") {
            if let Some(arr) = shelf.get("contents").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(r) = entry.get("musicResponsiveListItemRenderer") {
                        if let Some(SearchItem::Track(t)) = parse_responsive_item(r) {
                            top_tracks.push(*t);
                        }
                    }
                }
            }
        }
    });
    ArtistPage {
        browse_id: browse_id.to_string(),
        name,
        description,
        top_tracks,
    }
}

pub fn parse_moods_index(root: &Value) -> Vec<MoodCategory> {
    let mut out = Vec::new();
    walk(root, &mut |v| {
        if let Some(btn) = v.get("musicNavigationButtonRenderer") {
            let title = runs_text(btn.get("buttonText"));
            let params = btn
                .pointer("/clickCommand/browseEndpoint/params")
                .and_then(Value::as_str);
            if let (Some(title), Some(params)) = (title, params) {
                out.push(MoodCategory {
                    title,
                    params: params.to_string(),
                });
            }
        }
    });
    out
}

pub fn parse_mood_category_playlists(root: &Value, limit: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    walk(root, &mut |v| {
        if out.len() >= limit {
            return;
        }
        if let Some(card) = v.get("musicTwoRowItemRenderer") {
            let title = runs_text(card.get("title"));
            let browse_id = card
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str);
            if let (Some(title), Some(bid)) = (title, browse_id) {
                if bid.starts_with("VL") || bid.starts_with("RDCLAK") {
                    out.push((bid.to_string(), title));
                }
            }
        }
    });
    out
}

pub fn parse_radio_next(root: &Value) -> RadioPage {
    let mut tracks = Vec::new();
    let mut continuation = None;

    let panel = root
        .pointer("/continuationContents/playlistPanelContinuation")
        .or_else(|| {
            root.pointer(
                "/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs/0/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer",
            )
        });

    if let Some(p) = panel {
        if let Some(arr) = p.get("contents").and_then(Value::as_array) {
            for entry in arr {
                let Some(r) = entry.get("playlistPanelVideoRenderer") else {
                    continue;
                };
                if let Some(t) = parse_panel_video(r) {
                    tracks.push(t);
                }
            }
        }
        continuation = extract_continuation(p.get("continuations"));
    }

    RadioPage {
        tracks,
        continuation,
    }
}

fn parse_panel_video(r: &Value) -> Option<Track> {
    let video_id = r.get("videoId").and_then(Value::as_str)?;
    let title = runs_text(r.get("title")).unwrap_or_else(|| video_id.to_string());
    let long_by = runs_text(r.get("longBylineText"))
        .or_else(|| runs_text(r.get("shortBylineText")))
        .unwrap_or_default();
    let mut parts: Vec<&str> = long_by
        .split(" • ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let artist = if parts.is_empty() {
        None
    } else {
        Some(parts.remove(0).to_string())
    };
    let album = parts.first().map(|s| (*s).to_string());
    let duration_secs = runs_text(r.get("lengthText")).and_then(|s| parse_duration_secs(&s));
    let artwork_url = largest_thumbnail(r.pointer("/thumbnail/thumbnails"));
    let music_video_type = r
        .pointer("/navigationEndpoint/watchEndpoint/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(Track {
        id: format!("yt:{video_id}"),
        source: YOUTUBE_MUSIC_SOURCE.to_string(),
        source_id: video_id.to_string(),
        source_url: format!("https://music.youtube.com/watch?v={video_id}"),
        title,
        artist,
        album,
        duration_secs,
        artwork_url,
        music_video_type,
        updated_at: now_unix(),
    })
}

pub fn parse_watch_tabs(root: &Value) -> WatchTabs {
    let mut lyrics_browse_id = None;
    let mut related_browse_id = None;
    if let Some(tabs) = root
        .pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
        .and_then(Value::as_array)
    {
        for tab in tabs {
            if let Some(tr) = tab.get("tabRenderer") {
                let title = tr
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if let Some(bid) = tr
                    .pointer("/endpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str)
                {
                    if title.contains("lyric") || bid.starts_with("MPLYt_") {
                        lyrics_browse_id = Some(bid.to_string());
                    } else if title.contains("related") || bid.starts_with("MPTRt_") {
                        related_browse_id = Some(bid.to_string());
                    }
                }
            }
        }
    }
    WatchTabs {
        lyrics_browse_id,
        related_browse_id,
    }
}

pub fn parse_lyrics(root: &Value) -> LyricsResult {
    let mut synced_lines: Vec<String> = Vec::new();
    let mut plain_text: Option<String> = None;

    walk(root, &mut |v| {
        if let Some(synced) = v.get("timedLyricsData").and_then(Value::as_array) {
            for item in synced {
                let line = item
                    .get("lyricLine")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let start_ms = item
                    .pointer("/cueRange/startTimeMilliseconds")
                    .and_then(|x| {
                        x.as_str()
                            .and_then(|s| s.parse::<i64>().ok())
                            .or_else(|| x.as_i64())
                    });
                if let Some(ms) = start_ms {
                    let mins = ms / 60_000;
                    let secs = (ms % 60_000) / 1000;
                    let centis = (ms % 1000) / 10;
                    synced_lines.push(format!("[{mins:02}:{secs:02}.{centis:02}] {line}"));
                }
            }
        }
        if plain_text.is_none() {
            if let Some(shelf) = v.get("musicDescriptionShelfRenderer") {
                if let Some(txt) = runs_text(shelf.get("description")) {
                    if !txt.trim().is_empty() {
                        plain_text = Some(txt);
                    }
                }
            }
        }
    });

    let synced_lrc = if synced_lines.is_empty() {
        None
    } else {
        Some(synced_lines.join("\n"))
    };
    LyricsResult {
        synced_lrc,
        plain_text,
    }
}

pub fn parse_related_tracks(root: &Value, limit: usize) -> Vec<Track> {
    let mut tracks = Vec::new();
    walk(root, &mut |v| {
        if tracks.len() >= limit {
            return;
        }
        if let Some(r) = v.get("musicResponsiveListItemRenderer") {
            if let Some(SearchItem::Track(t)) = parse_responsive_item(r) {
                if !tracks.iter().any(|x: &Track| x.source_id == t.source_id) {
                    tracks.push(*t);
                }
            }
        }
    });
    tracks
}

/// Extract an unencrypted audio stream URL (`audio/webm` or `audio/mp4`)
/// from an InnerTube `player` response, preferring highest bitrate.
pub fn parse_player_stream_url(root: &Value) -> Option<(String, Option<i64>)> {
    let formats = root.pointer("/streamingData/adaptiveFormats")?.as_array()?;
    let mut best: Option<(i64, String)> = None;
    for f in formats {
        // Ciphered formats require yt-dlp.
        if f.get("signatureCipher").is_some() || f.get("cipher").is_some() {
            continue;
        }
        let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
        if !mime.starts_with("audio/webm") && !mime.starts_with("audio/mp4") {
            continue;
        }
        let Some(url) = f.get("url").and_then(Value::as_str) else {
            continue;
        };
        let bitrate = f.get("bitrate").and_then(Value::as_i64).unwrap_or(0);
        let bonus = if mime.starts_with("audio/webm") {
            50_000
        } else {
            0
        };
        let score = bitrate + bonus;
        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, url.to_string()));
        }
    }
    let url = best?.1;
    let exp = crate::ytmusic::url_cache::parse_expire_param(&url);
    Some((url, exp))
}

fn extract_continuation(v: Option<&Value>) -> Option<String> {
    let arr = v?.as_array()?;
    for entry in arr {
        if let Some(tok) = entry
            .pointer("/nextContinuationData/continuation")
            .or_else(|| entry.pointer("/nextRadioContinuationData/continuation"))
            .and_then(Value::as_str)
        {
            return Some(tok.to_string());
        }
    }
    None
}

fn flex_col_text(r: &Value, idx: usize) -> Option<String> {
    runs_text(r.pointer(&format!(
        "/flexColumns/{idx}/musicResponsiveListItemFlexColumnRenderer/text"
    )))
}

fn runs_text(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(simple) = v.get("simpleText").and_then(Value::as_str) {
        return Some(simple.to_string());
    }
    let arr = v.get("runs").and_then(Value::as_array)?;
    let joined: String = arr
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn largest_thumbnail(v: Option<&Value>) -> Option<String> {
    let arr = v?.as_array()?;
    arr.iter()
        .max_by_key(|t| t.get("width").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|t| t.get("url").and_then(Value::as_str))
        .map(str::to_string)
}

fn walk<F: FnMut(&Value)>(v: &Value, f: &mut F) {
    match v {
        Value::Object(map) => {
            f(v);
            for val in map.values() {
                walk(val, f);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk(item, f);
            }
        }
        _ => {}
    }
}
