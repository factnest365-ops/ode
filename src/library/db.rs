//! SQLite persistence (rusqlite bundled, WAL, capped page cache).
//! The current schema includes the v2 local taste tables alongside the v1
//! playback, library, sync, safety, and audit tables. There is intentionally
//! no `taste_profiles` table: taste state is represented by events,
//! affinities, and sessions.

use crate::app::AppState;
use crate::types::{now_unix, PlayState, QueueItem, Track};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tracks (
    id TEXT PRIMARY KEY,
    source TEXT,
    source_id TEXT,
    source_url TEXT,
    title TEXT,
    artist TEXT,
    album TEXT,
    duration_secs INT,
    artwork_url TEXT,
    music_video_type TEXT,
    updated_at INT
);
CREATE TABLE IF NOT EXISTS queue_items (
    item_id INTEGER PRIMARY KEY,
    pos INT,
    track_id TEXT,
    origin TEXT,
    origin_detail TEXT,
    added_at INT
);
CREATE TABLE IF NOT EXISTS queue_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    current_item_id INT,
    position_secs REAL,
    repeat_mode TEXT,
    shuffle INT,
    volume INT,
    speed REAL,
    eq_preset TEXT,
    normalize INT,
    crossfade_secs REAL,
    active_radio_seed TEXT,
    active_mood TEXT,
    sleep_until INT,
    play_state TEXT
);
CREATE TABLE IF NOT EXISTS playlists (
    id INTEGER PRIMARY KEY,
    name TEXT UNIQUE,
    source TEXT,
    source_url TEXT,
    created_at INT,
    updated_at INT
);
CREATE TABLE IF NOT EXISTS playlist_items (
    playlist_id INT,
    pos INT,
    track_id TEXT
);
CREATE TABLE IF NOT EXISTS history (
    id INTEGER PRIMARY KEY,
    track_id TEXT,
    started_at INT,
    ended_at INT,
    completion_ratio REAL,
    skipped INT,
    actor TEXT
);
CREATE TABLE IF NOT EXISTS yt_sync_cache (
    kind TEXT,
    scope_id TEXT,
    pos INT,
    track_id TEXT,
    payload_min TEXT,
    synced_at INT
);
CREATE TABLE IF NOT EXISTS lyrics_cache (
    track_id TEXT PRIMARY KEY,
    synced_lrc TEXT,
    plain_text TEXT,
    fetched_at INT
);
CREATE TABLE IF NOT EXISTS proposals (
    token TEXT PRIMARY KEY,
    action TEXT,
    target_json TEXT,
    reason TEXT,
    status TEXT,
    created_at INT,
    expires_at INT,
    result_json TEXT
);
CREATE TABLE IF NOT EXISTS audit_log (
    id INTEGER PRIMARY KEY,
    ts INT,
    actor TEXT,
    action TEXT,
    params_min TEXT,
    undo_payload TEXT,
    result TEXT
);
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT
);
CREATE TABLE IF NOT EXISTS taste_events (
    id INTEGER PRIMARY KEY,
    track_id TEXT NOT NULL,
    artist_norm TEXT,
    album_norm TEXT,
    source TEXT NOT NULL,
    completion_ratio REAL,
    dwell_secs REAL,
    time_bucket TEXT NOT NULL,
    mood_tag TEXT,
    session_id INTEGER,
    weight REAL NOT NULL,
    ts INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_taste_events_ts ON taste_events(ts DESC);
CREATE INDEX IF NOT EXISTS idx_taste_events_track ON taste_events(track_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_taste_events_artist ON taste_events(artist_norm, ts DESC);
CREATE TABLE IF NOT EXISTS taste_affinities (
    entity_kind TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    time_bucket TEXT NOT NULL,
    score REAL NOT NULL DEFAULT 0.0,
    plays INTEGER NOT NULL DEFAULT 0,
    skips INTEGER NOT NULL DEFAULT 0,
    last_ts INTEGER NOT NULL,
    PRIMARY KEY (entity_kind, entity_key, time_bucket)
);
CREATE INDEX IF NOT EXISTS idx_taste_aff_kind_bucket ON taste_affinities(entity_kind, time_bucket, score DESC);
CREATE TABLE IF NOT EXISTS taste_sessions (
    id INTEGER PRIMARY KEY,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    time_bucket TEXT NOT NULL,
    active_mood TEXT,
    seed_track_id TEXT,
    consecutive_skips INTEGER NOT NULL DEFAULT 0,
    mood_pivots INTEGER NOT NULL DEFAULT 0,
    tracks_played INTEGER NOT NULL DEFAULT 0,
    tracks_skipped INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO queue_state (id) VALUES (1);
";

pub struct Db {
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct QueueStateRow {
    pub current_item_id: Option<i64>,
    pub position_secs: f64,
    pub repeat_mode: String,
    pub shuffle: bool,
    pub volume: i64,
    pub speed: f64,
    pub eq_preset: String,
    pub normalize: bool,
    pub crossfade_secs: f64,
    pub sleep_until: Option<i64>,
    pub play_state: String,
    pub active_radio_seed: Option<String>,
    pub active_mood: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub source: String,
    pub source_url: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub item_count: i64,
}

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CURRENT_SCHEMA_VERSION: i64 = 1;

fn run_migrations(conn: &Connection, db_path: Option<&Path>) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current >= CURRENT_SCHEMA_VERSION {
        return Ok(());
    }
    // Back up an existing non-empty file database before running migrations.
    if let Some(path) = db_path {
        if path.is_file() {
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.len() > 0 {
                    let bak = path.with_extension("db.bak");
                    let _ = std::fs::copy(path, &bak);
                    crate::config::set_private_mode(&bak, 0o600);
                }
            }
        }
    }
    if current < 1 {
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", 1)?;
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
            crate::config::set_private_mode(parent, 0o700);
        }
        let conn = Connection::open(path)?;
        crate::config::set_private_mode(path, 0o600);
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "cache_size", -2000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run_migrations(&conn, Some(path))?;
        Ok(Db { conn })
    }

    /// In-memory DB for unit tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "cache_size", -2000)?;
        run_migrations(&conn, None)?;
        Ok(Db { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn upsert_track(&self, t: &Track) -> Result<()> {
        self.conn.execute(
            "INSERT INTO tracks (id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(id) DO UPDATE SET source=excluded.source, source_id=excluded.source_id, source_url=excluded.source_url, title=excluded.title, artist=excluded.artist, album=excluded.album, duration_secs=excluded.duration_secs, artwork_url=excluded.artwork_url, music_video_type=excluded.music_video_type, updated_at=excluded.updated_at",
            params![t.id, t.source, t.source_id, t.source_url, t.title, t.artist, t.album, t.duration_secs, t.artwork_url, t.music_video_type, t.updated_at],
        )?;
        Ok(())
    }

    pub fn get_track(&self, id: &str) -> Result<Option<Track>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at FROM tracks WHERE id=?1",
                params![id],
                |r| {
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
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Replace queue_items wholesale and persist queue_state. Cheap for the
    /// bounded (hundreds of items) queues ode holds.
    pub fn save_queue(&self, state: &AppState) -> Result<()> {
        self.save_queue_with_context(state, None, None)
    }

    pub fn save_queue_with_context(
        &self,
        state: &AppState,
        active_radio_seed: Option<&str>,
        active_mood: Option<&str>,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for item in &state.queue {
            tx.execute(
                "INSERT OR REPLACE INTO tracks (id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![item.track.id, item.track.source, item.track.source_id, item.track.source_url, item.track.title, item.track.artist, item.track.album, item.track.duration_secs, item.track.artwork_url, item.track.music_video_type, item.track.updated_at],
            )?;
        }
        tx.execute("DELETE FROM queue_items", [])?;
        for item in &state.queue {
            tx.execute(
                "INSERT INTO queue_items (item_id, pos, track_id, origin, origin_detail, added_at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![item.item_id, item.pos, item.track_id, item.origin, item.origin_detail, item.added_at],
            )?;
        }
        tx.execute(
            "INSERT INTO queue_state (id, current_item_id, position_secs, repeat_mode, shuffle, volume, speed, eq_preset, normalize, crossfade_secs, sleep_until, play_state, active_radio_seed, active_mood)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET current_item_id=excluded.current_item_id, position_secs=excluded.position_secs, repeat_mode=excluded.repeat_mode, shuffle=excluded.shuffle, volume=excluded.volume, speed=excluded.speed, eq_preset=excluded.eq_preset, normalize=excluded.normalize, crossfade_secs=excluded.crossfade_secs, sleep_until=excluded.sleep_until, play_state=excluded.play_state, active_radio_seed=excluded.active_radio_seed, active_mood=excluded.active_mood",
            params![
                state.current_item_id,
                state.position_secs,
                state.repeat.as_str(),
                state.shuffle as i64,
                state.volume as i64,
                state.speed as f64,
                state.eq.as_str(),
                state.normalize as i64,
                state.crossfade_secs as f64,
                state.sleep_until,
                state.state.as_str(),
                active_radio_seed,
                active_mood,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_queue(&self) -> Result<(Vec<QueueItem>, QueueStateRow)> {
        let mut stmt = self.conn.prepare(
            "SELECT qi.item_id, qi.pos, qi.track_id, qi.origin, qi.origin_detail, qi.added_at,
                    t.source, t.source_id, t.source_url, t.title, t.artist, t.album, t.duration_secs, t.artwork_url, t.music_video_type, t.updated_at
             FROM queue_items qi LEFT JOIN tracks t ON t.id = qi.track_id
             ORDER BY qi.pos ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let track_id: String = r.get(2)?;
            let source: Option<String> = r.get(6)?;
            let track = Track {
                id: track_id.clone(),
                source: source.unwrap_or_else(|| "unknown".to_string()),
                source_id: r.get(7).unwrap_or_default(),
                source_url: r.get(8).unwrap_or_default(),
                title: r.get(9).unwrap_or_default(),
                artist: r.get(10)?,
                album: r.get(11)?,
                duration_secs: r.get(12)?,
                artwork_url: r.get(13)?,
                music_video_type: r.get(14)?,
                updated_at: r.get(15).unwrap_or(0),
            };
            Ok(QueueItem {
                item_id: r.get(0)?,
                pos: r.get(1)?,
                track_id,
                track,
                origin: r.get(3)?,
                origin_detail: r.get(4)?,
                added_at: r.get(5)?,
            })
        })?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        drop(stmt);

        let state = self.conn.query_row(
            "SELECT current_item_id, position_secs, repeat_mode, shuffle, volume, speed, eq_preset, normalize, crossfade_secs, sleep_until, play_state, active_radio_seed, active_mood FROM queue_state WHERE id=1",
            [],
            |r| {
                Ok(QueueStateRow {
                    current_item_id: r.get(0)?,
                    position_secs: r.get(1).unwrap_or(0.0),
                    repeat_mode: r.get(2).unwrap_or_else(|_| "off".to_string()),
                    shuffle: r.get::<_, i64>(3).unwrap_or(0) != 0,
                    volume: r.get(4).unwrap_or(80),
                    speed: r.get(5).unwrap_or(1.0),
                    eq_preset: r.get(6).unwrap_or_else(|_| "flat".to_string()),
                    normalize: r.get::<_, i64>(7).unwrap_or(1) != 0,
                    crossfade_secs: r.get(8).unwrap_or(0.0),
                    sleep_until: r.get(9)?,
                    play_state: r.get(10).unwrap_or_else(|_| "stopped".to_string()),
                    active_radio_seed: r.get(11)?,
                    active_mood: r.get(12)?,
                })
            },
        )?;
        Ok((items, state))
    }

    // -- playlists ---------------------------------------------------------

    pub fn create_playlist(&self, name: &str, source: &str) -> Result<i64> {
        let now = now_unix();
        self.conn.execute(
            "INSERT INTO playlists (name, source, source_url, created_at, updated_at) VALUES (?1,?2,NULL,?3,?3)",
            params![name, source, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>> {
        let mut stmt = self.conn.prepare(
            "SELECT p.id, p.name, p.source, p.source_url, p.created_at, p.updated_at, COUNT(pi.track_id)
             FROM playlists p LEFT JOIN playlist_items pi ON pi.playlist_id = p.id
             GROUP BY p.id ORDER BY p.name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Playlist {
                id: r.get(0)?,
                name: r.get(1)?,
                source: r.get(2)?,
                source_url: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
                item_count: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Resolve a playlist by numeric id or by exact name.
    pub fn find_playlist(&self, selector: &str) -> Result<Option<Playlist>> {
        let all = self.list_playlists()?;
        if let Ok(id) = selector.parse::<i64>() {
            if let Some(p) = all.iter().find(|p| p.id == id) {
                return Ok(Some(p.clone()));
            }
        }
        Ok(all.into_iter().find(|p| p.name == selector))
    }

    pub fn playlist_items(&self, playlist_id: i64, limit: usize) -> Result<Vec<Track>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.source, t.source_id, t.source_url, t.title, t.artist, t.album, t.duration_secs, t.artwork_url, t.music_video_type, t.updated_at
             FROM playlist_items pi JOIN tracks t ON t.id = pi.track_id
             WHERE pi.playlist_id=?1 ORDER BY pi.pos ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![playlist_id, limit as i64], |r| {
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
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn playlist_add_track(&self, playlist_id: i64, track: &Track) -> Result<()> {
        self.upsert_track(track)?;
        let pos: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(pos), -1) + 1 FROM playlist_items WHERE playlist_id=?1",
            params![playlist_id],
            |r| r.get(0),
        )?;
        self.conn.execute(
            "INSERT INTO playlist_items (playlist_id, pos, track_id) VALUES (?1,?2,?3)",
            params![playlist_id, pos, track.id],
        )?;
        self.conn.execute(
            "UPDATE playlists SET updated_at=?1 WHERE id=?2",
            params![now_unix(), playlist_id],
        )?;
        Ok(())
    }

    pub fn playlist_rm_item(&self, playlist_id: i64, pos_zero_based: i64) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM playlist_items WHERE playlist_id=?1 AND pos=?2",
            params![playlist_id, pos_zero_based],
        )?;
        // Reindex remaining positions densely.
        let mut stmt = self
            .conn
            .prepare("SELECT track_id FROM playlist_items WHERE playlist_id=?1 ORDER BY pos ASC")?;
        let rows = stmt.query_map(params![playlist_id], |r| r.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        drop(stmt);
        self.conn.execute(
            "DELETE FROM playlist_items WHERE playlist_id=?1",
            params![playlist_id],
        )?;
        for (i, tid) in ids.iter().enumerate() {
            self.conn.execute(
                "INSERT INTO playlist_items (playlist_id, pos, track_id) VALUES (?1,?2,?3)",
                params![playlist_id, i as i64, tid],
            )?;
        }
        Ok(n > 0)
    }

    pub fn playlist_rename(&self, playlist_id: i64, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE playlists SET name=?1, updated_at=?2 WHERE id=?3",
            params![name, now_unix(), playlist_id],
        )?;
        Ok(())
    }

    pub fn playlist_delete(&self, playlist_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM playlist_items WHERE playlist_id=?1",
            params![playlist_id],
        )?;
        self.conn
            .execute("DELETE FROM playlists WHERE id=?1", params![playlist_id])?;
        Ok(())
    }

    // -- history / audit / proposals / settings ----------------------------

    pub fn history_start(&self, track_id: &str, actor: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO history (track_id, started_at, ended_at, completion_ratio, skipped, actor) VALUES (?1,?2,NULL,NULL,0,?3)",
            params![track_id, now_unix(), actor],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn history_finish(&self, id: i64, ratio: f64, skipped: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE history SET ended_at=?1, completion_ratio=?2, skipped=?3 WHERE id=?4",
            params![now_unix(), ratio, skipped as i64, id],
        )?;
        Ok(())
    }

    pub fn history_list(&self, limit: usize) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT h.id, h.track_id, h.started_at, h.ended_at, h.completion_ratio, h.skipped, h.actor, t.title, t.artist
             FROM history h LEFT JOIN tracks t ON t.id = h.track_id
             ORDER BY h.id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "track_id": r.get::<_, String>(1)?,
                "started_at": r.get::<_, i64>(2)?,
                "ended_at": r.get::<_, Option<i64>>(3)?,
                "completion_ratio": r.get::<_, Option<f64>>(4)?,
                "skipped": r.get::<_, i64>(5).unwrap_or(0) != 0,
                "actor": r.get::<_, String>(6)?,
                "title": r.get::<_, Option<String>>(7)?,
                "artist": r.get::<_, Option<String>>(8)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn audit(&self, actor: &str, action: &str, params_min: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audit_log (ts, actor, action, params_min, undo_payload, result) VALUES (?1,?2,?3,?4,NULL,NULL)",
            params![now_unix(), actor, action, crate::redact::redact(params_min)],
        )?;
        Ok(())
    }

    pub fn proposal_insert(
        &self,
        token: &str,
        action: &str,
        target_json: &str,
        reason: &str,
    ) -> Result<()> {
        let now = now_unix();
        self.conn.execute(
            "INSERT INTO proposals (token, action, target_json, reason, status, created_at, expires_at, result_json) VALUES (?1,?2,?3,?4,'pending',?5,?6,NULL)",
            params![token, action, target_json, reason, now, now + 3600],
        )?;
        Ok(())
    }

    pub fn proposal_status(&self, token: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT status FROM proposals WHERE token=?1",
                params![token],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn proposal_set_status(&self, token: &str, status: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE proposals SET status=?1 WHERE token=?2",
            params![status, token],
        )?;
        Ok(())
    }

    pub fn setting_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn setting_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Play state string stored for restore decisions (tests).
    pub fn stored_play_state(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT play_state FROM queue_state WHERE id=1", [], |r| {
                r.get::<_, Option<String>>(0)
            })?
            .unwrap_or_else(|| "stopped".to_string()))
    }
}

pub fn state_from_row(row: &QueueStateRow, queue: Vec<QueueItem>) -> AppState {
    let mut s = AppState {
        queue,
        current_item_id: row.current_item_id,
        position_secs: row.position_secs,
        repeat: crate::types::RepeatMode::from_str_lossy(&row.repeat_mode),
        shuffle: row.shuffle,
        volume: row.volume.clamp(0, 100) as u8,
        speed: (row.speed as f32).clamp(0.5, 2.0),
        eq: crate::types::EqPreset::parse(&row.eq_preset).unwrap_or(crate::types::EqPreset::Flat),
        normalize: row.normalize,
        crossfade_secs: (row.crossfade_secs as f32).clamp(0.0, 12.0),
        sleep_until: row.sleep_until,
        // Restore paused, never autoplaying (v1 invariant).
        state: if row.current_item_id.is_some() {
            PlayState::Paused
        } else {
            PlayState::Stopped
        },
        ..Default::default()
    };
    s.reindex();
    if s.current_item().is_none() {
        s.current_item_id = None;
        s.position_secs = 0.0;
        s.state = PlayState::Stopped;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_has_v2_taste_tables_and_persists_queue() {
        let db = Db::open_in_memory().unwrap();
        for table in ["taste_events", "taste_affinities", "taste_sessions"] {
            let count: i64 = db
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "fresh {table} table should be empty");
        }
        // `taste_profiles` was never part of the v2 schema.
        let profiles: Result<i64> = db
            .conn
            .query_row("SELECT COUNT(*) FROM taste_profiles", [], |r| r.get(0))
            .map_err(|e| Box::new(e) as _);
        assert!(profiles.is_err());

        let mut s = AppState::default();
        let item = s.add_item(Track::yt("dQw4w9WgXcQ"), "agent", false);
        s.set_current(Some(item.item_id), 12.5);
        s.volume = 55;
        s.state = PlayState::Playing;
        db.save_queue(&s).unwrap();

        let (_items, row) = db.load_queue().unwrap();
        assert_eq!(row.current_item_id, Some(item.item_id));
        assert_eq!(row.volume, 55);
        assert_eq!(row.position_secs, 12.5);

        let restored = state_from_row(&row, _items);
        assert_eq!(restored.state, PlayState::Paused);
        assert_eq!(restored.queue.len(), 1);
        assert_eq!(
            restored.queue[0].track.source_url,
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn playlist_crud_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let id = db.create_playlist("Focus", "local").unwrap();
        db.playlist_add_track(id, &Track::yt("AAAAAAAAAAA"))
            .unwrap();
        db.playlist_add_track(id, &Track::local("/tmp/a.flac", Some(4)))
            .unwrap();
        let items = db.playlist_items(id, 50).unwrap();
        assert_eq!(items.len(), 2);
        let pl = db.find_playlist("Focus").unwrap().unwrap();
        assert_eq!(pl.item_count, 2);
        assert!(db.playlist_rm_item(id, 0).unwrap());
        assert_eq!(db.playlist_items(id, 50).unwrap().len(), 1);
        db.playlist_rename(id, "Deep Focus").unwrap();
        assert!(db.find_playlist("Deep Focus").unwrap().is_some());
        db.playlist_delete(id).unwrap();
        assert!(db.find_playlist("Deep Focus").unwrap().is_none());
    }

    #[test]
    fn history_and_proposals() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_track(&Track::yt("AAAAAAAAAAA")).unwrap();
        let hid = db.history_start("yt:AAAAAAAAAAA", "agent").unwrap();
        db.history_finish(hid, 1.0, false).unwrap();
        let hist = db.history_list(10).unwrap();
        assert_eq!(hist.len(), 1);
        db.proposal_insert("tok1", "playlist_delete", "{}", "test")
            .unwrap();
        assert_eq!(
            db.proposal_status("tok1").unwrap().as_deref(),
            Some("pending")
        );
        db.setting_set("k", "v").unwrap();
        assert_eq!(db.setting_get("k").unwrap().as_deref(), Some("v"));
    }
}
