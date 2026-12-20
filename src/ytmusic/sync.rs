//! Rate-limited read-only YouTube Music account sync -> SQLite `yt_sync_cache`.
//!
//! Agents browse local SQLite rows with zero network load unless `--refresh`
//! or `deck yt sync` is explicitly requested.

use crate::types::{now_unix, Track};
use crate::ytmusic::parse::{LyricsResult, SearchItem};
use crate::ytmusic::{InnerTubeClient, YtError};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncScope {
    Likes,
    History,
    Playlists,
    All,
}

impl SyncScope {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "likes" => Some(SyncScope::Likes),
            "history" => Some(SyncScope::History),
            "playlists" => Some(SyncScope::Playlists),
            "all" => Some(SyncScope::All),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub likes_count: usize,
    pub history_count: usize,
    pub playlists_count: usize,
    pub synced_at: i64,
    pub truncated_scopes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPlaylist {
    pub browse_id: String,
    pub title: String,
    pub subtitle: String,
    pub artwork_url: Option<String>,
}

pub fn sync_account(
    client: &InnerTubeClient,
    conn: &Connection,
    scope: SyncScope,
) -> Result<SyncReport, YtError> {
    let ts = now_unix();
    let mut report = SyncReport {
        synced_at: ts,
        ..Default::default()
    };

    if matches!(scope, SyncScope::Likes | SyncScope::All) {
        let page = client.browse_playlist("FEmusic_liked_videos", None)?;
        write_track_cache(conn, "like", "FEmusic_liked_videos", &page.tracks, ts)?;
        report.likes_count = page.tracks.len();
        if page.truncated {
            report.truncated_scopes.push("likes".to_string());
        }
    }

    if matches!(scope, SyncScope::History | SyncScope::All) {
        let tracks = client.browse_history()?;
        write_track_cache(conn, "history", "FEmusic_history", &tracks, ts)?;
        report.history_count = tracks.len();
    }

    if matches!(scope, SyncScope::Playlists | SyncScope::All) {
        let items = client.browse_library_playlists()?;
        write_playlist_cache(conn, &items, ts)?;
        report.playlists_count = items.len();
    }

    Ok(report)
}

pub fn write_track_cache(
    conn: &Connection,
    kind: &str,
    scope_id: &str,
    tracks: &[Track],
    ts: i64,
) -> Result<(), YtError> {
    conn.execute(
        "DELETE FROM yt_sync_cache WHERE kind = ?1 AND scope_id = ?2",
        params![kind, scope_id],
    )
    .map_err(|e| YtError::Storage(e.to_string()))?;

    for (pos, t) in tracks.iter().enumerate() {
        conn.execute(
            "INSERT INTO tracks (id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(id) DO UPDATE SET title=excluded.title, artist=excluded.artist, album=excluded.album, duration_secs=excluded.duration_secs, artwork_url=excluded.artwork_url, music_video_type=excluded.music_video_type, updated_at=excluded.updated_at",
            params![
                t.id,
                t.source,
                t.source_id,
                t.source_url,
                t.title,
                t.artist,
                t.album,
                t.duration_secs,
                t.artwork_url,
                t.music_video_type,
                ts
            ],
        )
        .map_err(|e| YtError::Storage(e.to_string()))?;
        let payload_min = serde_json::to_string(t).unwrap_or_default();
        conn.execute(
            "INSERT INTO yt_sync_cache (kind, scope_id, pos, track_id, payload_min, synced_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![kind, scope_id, pos as i64, t.id, payload_min, ts],
        )
        .map_err(|e| YtError::Storage(e.to_string()))?;
    }
    Ok(())
}

pub fn write_playlist_cache(
    conn: &Connection,
    items: &[SearchItem],
    ts: i64,
) -> Result<(), YtError> {
    conn.execute(
        "DELETE FROM yt_sync_cache WHERE kind = 'playlist' AND scope_id = 'FEmusic_library_landing'",
        [],
    )
    .map_err(|e| YtError::Storage(e.to_string()))?;

    for (pos, item) in items.iter().enumerate() {
        if let SearchItem::Playlist {
            browse_id,
            title,
            subtitle,
            artwork_url,
        } = item
        {
            let pl = CachedPlaylist {
                browse_id: browse_id.clone(),
                title: title.clone(),
                subtitle: subtitle.clone(),
                artwork_url: artwork_url.clone(),
            };
            let payload = serde_json::to_string(&pl).unwrap_or_default();
            conn.execute(
                "INSERT INTO yt_sync_cache (kind, scope_id, pos, track_id, payload_min, synced_at)
                 VALUES ('playlist','FEmusic_library_landing',?1,?2,?3,?4)",
                params![pos as i64, browse_id, payload, ts],
            )
            .map_err(|e| YtError::Storage(e.to_string()))?;
        }
    }
    Ok(())
}

pub fn read_likes(conn: &Connection, limit: usize) -> Result<Vec<Track>, YtError> {
    read_tracks_by_kind(conn, "like", limit)
}

pub fn read_history(conn: &Connection, limit: usize) -> Result<Vec<Track>, YtError> {
    read_tracks_by_kind(conn, "history", limit)
}

pub fn read_playlists(conn: &Connection, limit: usize) -> Result<Vec<CachedPlaylist>, YtError> {
    let mut stmt = conn
        .prepare(
            "SELECT payload_min FROM yt_sync_cache WHERE kind = 'playlist' ORDER BY pos ASC LIMIT ?1",
        )
        .map_err(|e| YtError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![limit.max(1) as i64], |r| r.get::<_, String>(0))
        .map_err(|e| YtError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        let json_str = row.map_err(|e| YtError::Storage(e.to_string()))?;
        if let Ok(pl) = serde_json::from_str::<CachedPlaylist>(&json_str) {
            out.push(pl);
        }
    }
    Ok(out)
}

pub fn last_sync_time(conn: &Connection) -> Result<Option<i64>, YtError> {
    conn.query_row("SELECT MAX(synced_at) FROM yt_sync_cache", [], |r| r.get(0))
        .map_err(|e| YtError::Storage(e.to_string()))
}

pub fn cache_lyrics(
    conn: &Connection,
    track_id: &str,
    lyrics: &LyricsResult,
) -> Result<(), YtError> {
    conn.execute(
        "INSERT INTO lyrics_cache (track_id, synced_lrc, plain_text, fetched_at)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT(track_id) DO UPDATE SET synced_lrc=excluded.synced_lrc, plain_text=excluded.plain_text, fetched_at=excluded.fetched_at",
        params![track_id, lyrics.synced_lrc, lyrics.plain_text, now_unix()],
    )
    .map_err(|e| YtError::Storage(e.to_string()))?;
    Ok(())
}

pub fn read_cached_lyrics(
    conn: &Connection,
    track_id: &str,
) -> Result<Option<LyricsResult>, YtError> {
    let res = conn.query_row(
        "SELECT synced_lrc, plain_text FROM lyrics_cache WHERE track_id = ?1",
        params![track_id],
        |r| {
            Ok(LyricsResult {
                synced_lrc: r.get(0)?,
                plain_text: r.get(1)?,
            })
        },
    );
    match res {
        Ok(l) => Ok(Some(l)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(YtError::Storage(e.to_string())),
    }
}

fn read_tracks_by_kind(conn: &Connection, kind: &str, limit: usize) -> Result<Vec<Track>, YtError> {
    let mut stmt = conn
        .prepare("SELECT payload_min FROM yt_sync_cache WHERE kind = ?1 ORDER BY pos ASC LIMIT ?2")
        .map_err(|e| YtError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![kind, limit.max(1) as i64], |r| {
            r.get::<_, String>(0)
        })
        .map_err(|e| YtError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        let json_str = row.map_err(|e| YtError::Storage(e.to_string()))?;
        if let Ok(t) = serde_json::from_str::<Track>(&json_str) {
            out.push(t);
        }
    }
    Ok(out)
}
