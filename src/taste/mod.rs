//! Pure-Rust local recommendation engine ("Ode For You").
//! Zero LLM, zero external server, bounded SQLite storage (20k events max),
//! EWMA affinity decay, UCB1 exploration, rediscovery boost, cooldowns, and MMR diversity.

use crate::types::Track;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub mod distill;

pub const MAX_TASTE_EVENTS: i64 = 20_000;
const HALF_LIFE_SECS: f64 = 30.0 * 86_400.0;
const EWMA_LR: f64 = 0.35;
const SCORE_MIN: f64 = -3.0;
const SCORE_MAX: f64 = 5.0;
const CONSECUTIVE_SKIP_PIVOT_THRESHOLD: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeBucket {
    Global,
    Morning,
    Afternoon,
    Evening,
    LateNight,
}

impl TimeBucket {
    pub fn as_str(self) -> &'static str {
        match self {
            TimeBucket::Global => "global",
            TimeBucket::Morning => "morning",
            TimeBucket::Afternoon => "afternoon",
            TimeBucket::Evening => "evening",
            TimeBucket::LateNight => "late_night",
        }
    }

    /// Bucket from unix timestamp using UTC hour (0..=23) for deterministic tests.
    pub fn from_unix_ts(ts: i64) -> Self {
        let secs_in_day = ts.rem_euclid(86_400);
        let hour = secs_in_day / 3600;
        Self::from_hour(hour)
    }

    /// Bucket from unix timestamp using local wall-clock hour via `localtime_r`.
    #[cfg(unix)]
    pub fn from_local_unix_ts(ts: i64) -> Self {
        let t = ts as libc::time_t;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        let ptr = unsafe { libc::localtime_r(&t, tm.as_mut_ptr()) };
        if ptr.is_null() {
            return Self::from_unix_ts(ts);
        }
        let tm = unsafe { tm.assume_init() };
        Self::from_hour(tm.tm_hour as i64)
    }

    #[cfg(not(unix))]
    pub fn from_local_unix_ts(ts: i64) -> Self {
        Self::from_unix_ts(ts)
    }

    fn from_hour(hour: i64) -> Self {
        match hour {
            5..=11 => TimeBucket::Morning,
            12..=16 => TimeBucket::Afternoon,
            17..=21 => TimeBucket::Evening,
            _ => TimeBucket::LateNight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    Complete,
    EarlySkip,
    MidSkip,
    Replay,
    ManualAdd,
    Like,
    Dislike,
}

impl SignalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SignalKind::Complete => "complete",
            SignalKind::EarlySkip => "early_skip",
            SignalKind::MidSkip => "mid_skip",
            SignalKind::Replay => "replay",
            SignalKind::ManualAdd => "manual_add",
            SignalKind::Like => "like",
            SignalKind::Dislike => "dislike",
        }
    }

    pub fn weight(self) -> f64 {
        match self {
            SignalKind::Complete => 1.0,
            SignalKind::EarlySkip => -1.2,
            SignalKind::MidSkip => -0.5,
            SignalKind::Replay => 1.5,
            SignalKind::ManualAdd => 1.2,
            SignalKind::Like => 0.8,
            SignalKind::Dislike => -3.0,
        }
    }

    pub fn is_skip(self) -> bool {
        matches!(self, SignalKind::EarlySkip | SignalKind::MidSkip)
    }
}

#[derive(Debug, Clone)]
pub struct TasteEvent {
    pub track_id: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub signal: SignalKind,
    pub completion_ratio: Option<f64>,
    pub dwell_secs: Option<f64>,
    pub mood_tag: Option<String>,
    pub session_id: Option<i64>,
    pub ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventOutcome {
    pub event_id: i64,
    pub session_id: i64,
    pub consecutive_skips: i64,
    pub pivot_needed: bool,
    pub time_bucket: TimeBucket,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffinityEntry {
    pub entity_key: String,
    pub score: f64,
    pub plays: i64,
    pub skips: i64,
    pub last_ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TasteStatus {
    pub enabled: bool,
    pub events_count: i64,
    pub affinities_count: i64,
    pub sessions_count: i64,
    pub time_bucket: TimeBucket,
    pub pivot_needed: bool,
    pub consecutive_skips: i64,
    pub top_artists: Vec<AffinityEntry>,
    pub top_tracks: Vec<AffinityEntry>,
    pub explore_default: f64,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub track: Track,
    pub mood_tag: Option<String>,
    pub seed_origin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RankContext {
    pub now_ts: i64,
    pub time_bucket: Option<TimeBucket>,
    /// Keyed by `(entity_kind, entity_key, bucket_str)`.
    pub affinities: HashMap<(String, String, String), AffinityEntry>,
    /// Total observed plays+skips across artists for UCB1.
    pub total_obs: u64,
    /// Recently skipped artists during an active 30m mood pivot (`-1.5` transient penalty).
    pub pivot_artists: Vec<String>,
    /// Active mood being pivoted away from for 30m (`-1.5` transient penalty).
    pub pivot_mood: Option<String>,
}

impl RankContext {
    /// Load affinity snapshot for `candidates` from SQLite without holding event history in RAM.
    pub fn from_db(conn: &Connection, now_ts: i64) -> rusqlite::Result<Self> {
        let mut stmt = conn.prepare(
            "SELECT entity_kind, entity_key, time_bucket, score, plays, skips, last_ts
             FROM taste_affinities",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ),
                AffinityEntry {
                    entity_key: r.get(1)?,
                    score: r.get(3)?,
                    plays: r.get(4)?,
                    skips: r.get(5)?,
                    last_ts: r.get(6)?,
                },
            ))
        })?;
        let mut affinities = HashMap::new();
        let mut total_obs = 0u64;
        for row in rows {
            let (key, entry) = row?;
            if key.0 == "artist" && key.2 == "global" {
                total_obs =
                    total_obs.saturating_add((entry.plays.max(0) + entry.skips.max(0)) as u64);
            }
            affinities.insert(key, entry);
        }
        // Load active 30-minute mood-pivot transient penalties when consecutive_skips >= 3.
        let mut pivot_artists: Vec<String> = Vec::new();
        let mut pivot_mood: Option<String> = None;
        let session_row: Option<(i64, i64, Option<String>)> = conn
            .query_row(
                "SELECT id, consecutive_skips, active_mood FROM taste_sessions ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((sid, consec, s_mood)) = session_row {
            if consec >= CONSECUTIVE_SKIP_PIVOT_THRESHOLD {
                let mut ev_stmt = conn.prepare(
                    "SELECT artist_norm, ts FROM taste_events
                     WHERE session_id = ?1 AND source IN ('early_skip','mid_skip','dislike')
                     ORDER BY ts DESC, id DESC LIMIT 6",
                )?;
                let ev_rows = ev_stmt.query_map(params![sid], |r| {
                    Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
                })?;
                let mut within_window = false;
                for er in ev_rows {
                    let (a_opt, ts) = er?;
                    if now_ts.saturating_sub(ts) <= 1800 {
                        within_window = true;
                        if let Some(a) = a_opt {
                            if !pivot_artists.contains(&a) && pivot_artists.len() < 2 {
                                pivot_artists.push(a);
                            }
                        }
                    }
                }
                if within_window {
                    pivot_mood = norm_key(s_mood.as_deref());
                }
            }
        }
        Ok(RankContext {
            now_ts,
            time_bucket: Some(TimeBucket::from_local_unix_ts(now_ts)),
            affinities,
            total_obs,
            pivot_artists,
            pivot_mood,
        })
    }

    fn blended_score(&self, kind: &str, key: &str, bucket: TimeBucket) -> (f64, i64, i64, i64) {
        let global =
            self.affinities
                .get(&(kind.to_string(), key.to_string(), "global".to_string()));
        let g_score = global.map(|e| e.score).unwrap_or(0.0);
        let g_plays = global.map(|e| e.plays).unwrap_or(0);
        let g_skips = global.map(|e| e.skips).unwrap_or(0);
        let g_last = global.map(|e| e.last_ts).unwrap_or(0);

        if bucket == TimeBucket::Global {
            return (g_score, g_plays, g_skips, g_last);
        }
        let b_entry = self.affinities.get(&(
            kind.to_string(),
            key.to_string(),
            bucket.as_str().to_string(),
        ));
        if let Some(b) = b_entry {
            if b.plays + b.skips >= 3 {
                return (
                    0.65 * g_score + 0.35 * b.score,
                    g_plays,
                    g_skips,
                    g_last.max(b.last_ts),
                );
            }
        }
        (g_score, g_plays, g_skips, g_last)
    }
}

#[derive(Debug, Clone)]
pub struct ForYouOptions {
    pub count: usize,
    pub explore: f64,
    pub mood: Option<String>,
    pub seed_artist: Option<String>,
}

impl Default for ForYouOptions {
    fn default() -> Self {
        ForYouOptions {
            count: 25,
            explore: 0.20,
            mood: None,
            seed_artist: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedTrack {
    pub track: Track,
    pub score: f64,
    pub base: f64,
    pub ucb: f64,
    pub rediscovery: f64,
    pub cooldown: f64,
    pub reason: String,
}

pub fn norm_key(s: Option<&str>) -> Option<String> {
    let v = s?.trim().to_ascii_lowercase();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn ewma_update(old_score: f64, old_ts: i64, weight: f64, now_ts: i64) -> f64 {
    let dt = (now_ts - old_ts).max(0) as f64;
    let decay = (-std::f64::consts::LN_2 * dt / HALF_LIFE_SECS).exp();
    (old_score * decay + EWMA_LR * weight).clamp(SCORE_MIN, SCORE_MAX)
}

pub(crate) fn upsert_affinity(
    conn: &Connection,
    kind: &str,
    key: &str,
    bucket: TimeBucket,
    weight: f64,
    is_skip: bool,
    ts: i64,
) -> rusqlite::Result<()> {
    let b_str = bucket.as_str();
    let existing: Option<(f64, i64, i64, i64)> = conn
        .query_row(
            "SELECT score, plays, skips, last_ts FROM taste_affinities
             WHERE entity_kind=?1 AND entity_key=?2 AND time_bucket=?3",
            params![kind, key, b_str],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (old_score, old_plays, old_skips, old_ts) = existing.unwrap_or((0.0, 0, 0, ts));
    let new_score = ewma_update(old_score, old_ts, weight, ts);
    let new_plays = old_plays + i64::from(!is_skip);
    let new_skips = old_skips + i64::from(is_skip);
    conn.execute(
        "INSERT INTO taste_affinities (entity_kind, entity_key, time_bucket, score, plays, skips, last_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(entity_kind, entity_key, time_bucket) DO UPDATE SET
           score=excluded.score,
           plays=excluded.plays,
           skips=excluded.skips,
           last_ts=excluded.last_ts",
        params![kind, key, b_str, new_score, new_plays, new_skips, ts.max(old_ts)],
    )?;
    Ok(())
}

/// Record a taste event, update EWMA affinities (`global` + context bucket),
/// update session consecutive-skip state, and prune `taste_events` beyond 20,000 rows.
pub fn record_event(conn: &Connection, ev: &TasteEvent) -> rusqlite::Result<EventOutcome> {
    let bucket = TimeBucket::from_local_unix_ts(ev.ts);
    let artist_norm = norm_key(ev.artist.as_deref());
    let album_norm = norm_key(ev.album.as_deref());
    let weight = ev.signal.weight();
    let is_skip = ev.signal.is_skip();

    let session_id = match ev.session_id {
        Some(id) => id,
        None => {
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM taste_sessions WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = existing {
                id
            } else {
                conn.execute(
                    "INSERT INTO taste_sessions (started_at, time_bucket, active_mood, seed_track_id)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![ev.ts, bucket.as_str(), ev.mood_tag, ev.track_id],
                )?;
                conn.last_insert_rowid()
            }
        }
    };

    conn.execute(
        "INSERT INTO taste_events
         (track_id, artist_norm, album_norm, source, completion_ratio, dwell_secs, time_bucket, mood_tag, session_id, weight, ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            ev.track_id,
            artist_norm,
            album_norm,
            ev.signal.as_str(),
            ev.completion_ratio,
            ev.dwell_secs,
            bucket.as_str(),
            ev.mood_tag,
            session_id,
            weight,
            ev.ts
        ],
    )?;
    let event_id = conn.last_insert_rowid();

    for b in [TimeBucket::Global, bucket] {
        upsert_affinity(conn, "track", &ev.track_id, b, weight, is_skip, ev.ts)?;
        if let Some(ref a) = artist_norm {
            upsert_affinity(conn, "artist", a, b, weight, is_skip, ev.ts)?;
        }
        if let Some(ref al) = album_norm {
            upsert_affinity(conn, "album", al, b, weight, is_skip, ev.ts)?;
        }
        if let Some(ref m) = norm_key(ev.mood_tag.as_deref()) {
            upsert_affinity(conn, "mood", m, b, weight, is_skip, ev.ts)?;
        }
    }

    let (prev_consec, prev_pivots, prev_played, prev_skipped): (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT consecutive_skips, mood_pivots, tracks_played, tracks_skipped
             FROM taste_sessions WHERE id=?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((0, 0, 0, 0));
    let consec = if is_skip { prev_consec + 1 } else { 0 };
    let pivot_needed = consec >= CONSECUTIVE_SKIP_PIVOT_THRESHOLD;
    let pivots =
        prev_pivots + i64::from(pivot_needed && prev_consec < CONSECUTIVE_SKIP_PIVOT_THRESHOLD);
    let played = prev_played + i64::from(!is_skip);
    let skipped = prev_skipped + i64::from(is_skip);

    conn.execute(
        "UPDATE taste_sessions
         SET consecutive_skips=?1, mood_pivots=?2, tracks_played=?3, tracks_skipped=?4
         WHERE id=?5",
        params![consec, pivots, played, skipped, session_id],
    )?;

    // Bound taste_events table size.
    conn.execute(
        "DELETE FROM taste_events
         WHERE id <= COALESCE((
             SELECT id FROM taste_events ORDER BY id DESC LIMIT 1 OFFSET ?1
         ), -1)",
        params![MAX_TASTE_EVENTS],
    )?;

    Ok(EventOutcome {
        event_id,
        session_id,
        consecutive_skips: consec,
        pivot_needed,
        time_bucket: bucket,
    })
}

fn top_affinities(
    conn: &Connection,
    kind: &str,
    limit: usize,
) -> rusqlite::Result<Vec<AffinityEntry>> {
    let mut stmt = conn.prepare(
        "SELECT entity_key, score, plays, skips, last_ts
         FROM taste_affinities
         WHERE entity_kind=?1 AND time_bucket='global'
         ORDER BY score DESC, last_ts DESC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![kind, limit as i64], |r| {
        Ok(AffinityEntry {
            entity_key: r.get(0)?,
            score: r.get(1)?,
            plays: r.get(2)?,
            skips: r.get(3)?,
            last_ts: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Return all global artist affinity scores (including negative scores from skips/dislikes).
pub fn all_artist_scores(conn: &Connection) -> HashMap<String, f64> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT entity_key, score FROM taste_affinities
         WHERE entity_kind='artist' AND time_bucket='global'",
    ) else {
        return HashMap::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for row in rows.flatten() {
        out.insert(row.0, row.1);
    }
    out
}

pub fn taste_status(conn: &Connection, now_ts: i64) -> rusqlite::Result<TasteStatus> {
    let events_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM taste_events", [], |r| r.get(0))?;
    let affinities_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM taste_affinities", [], |r| r.get(0))?;
    let sessions_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM taste_sessions", [], |r| r.get(0))?;
    let consecutive_skips: i64 = conn
        .query_row(
            "SELECT consecutive_skips FROM taste_sessions WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    Ok(TasteStatus {
        enabled: true,
        events_count,
        affinities_count,
        sessions_count,
        time_bucket: TimeBucket::from_local_unix_ts(now_ts),
        pivot_needed: consecutive_skips >= CONSECUTIVE_SKIP_PIVOT_THRESHOLD,
        consecutive_skips,
        top_artists: top_affinities(conn, "artist", 5)?,
        top_tracks: top_affinities(conn, "track", 5)?,
        explore_default: 0.20,
    })
}

/// Clear all 3 taste tables atomically in a single transaction.
pub fn reset_taste(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM taste_events", [])?;
    tx.execute("DELETE FROM taste_affinities", [])?;
    tx.execute("DELETE FROM taste_sessions", [])?;
    tx.commit()?;
    Ok(())
}

fn cooldown_penalty(age_secs: f64) -> f64 {
    if age_secs < 0.0 {
        return 0.0;
    }
    if age_secs < 6.0 * 3600.0 {
        4.0
    } else if age_secs < 24.0 * 3600.0 {
        1.5
    } else if age_secs < 72.0 * 3600.0 {
        0.5
    } else {
        0.0
    }
}

fn similarity(a: &Candidate, b: &Candidate) -> f64 {
    let mut s = 0.0;
    if let (Some(aa), Some(ab)) = (
        norm_key(a.track.artist.as_deref()),
        norm_key(b.track.artist.as_deref()),
    ) {
        if aa == ab {
            s += 0.65;
        }
    }
    if let (Some(la), Some(lb)) = (
        norm_key(a.track.album.as_deref()),
        norm_key(b.track.album.as_deref()),
    ) {
        if la == lb {
            s += 0.25;
        }
    }
    if let (Some(oa), Some(ob)) = (&a.seed_origin, &b.seed_origin) {
        if oa == ob {
            s += 0.10;
        }
    }
    s
}

/// Rank candidates with EWMA affinity, UCB1 exploration, rediscovery bonus,
/// cooldown penalties, and greedy MMR diversity.
pub fn rank_candidates(
    candidates: &[Candidate],
    ctx: &RankContext,
    opts: &ForYouOptions,
) -> Vec<RankedTrack> {
    if candidates.is_empty() || opts.count == 0 {
        return Vec::new();
    }
    let explore = opts.explore.clamp(0.0, 0.5);
    let bucket = ctx
        .time_bucket
        .unwrap_or_else(|| TimeBucket::from_local_unix_ts(ctx.now_ts));
    let target_mood = norm_key(opts.mood.as_deref());
    let seed_artist = norm_key(opts.seed_artist.as_deref());
    let total_ln = ((ctx.total_obs as f64) + 2.0).ln();

    struct Scored<'a> {
        cand: &'a Candidate,
        artist_norm: Option<String>,
        album_norm: Option<String>,
        raw: f64,
        base: f64,
        ucb: f64,
        rediscovery: f64,
        cooldown: f64,
        reason: String,
    }

    let mut pool: Vec<Scored<'_>> = candidates
        .iter()
        .map(|cand| {
            let artist_norm = norm_key(cand.track.artist.as_deref());
            let album_norm = norm_key(cand.track.album.as_deref());
            let (t_score, t_plays, _t_skips, t_last) =
                ctx.blended_score("track", &cand.track.id, bucket);
            let (a_score, a_plays, a_skips, _a_last) = artist_norm
                .as_deref()
                .map(|a| ctx.blended_score("artist", a, bucket))
                .unwrap_or((0.0, 0, 0, 0));
            let al_score = album_norm
                .as_deref()
                .map(|al| ctx.blended_score("album", al, bucket).0)
                .unwrap_or(0.0);
            let mood_match = match (&target_mood, norm_key(cand.mood_tag.as_deref())) {
                (Some(want), Some(have)) if *want == have => 1.0,
                _ => 0.0,
            };
            let seed_boost = match (&seed_artist, &artist_norm) {
                (Some(want), Some(have)) if want == have => 0.25,
                _ => 0.0,
            };

            let base =
                0.45 * t_score + 0.35 * a_score + 0.10 * al_score + 0.10 * mood_match + seed_boost;
            let age_secs = if t_last > 0 {
                (ctx.now_ts - t_last).max(0) as f64
            } else {
                f64::INFINITY
            };
            let rediscovery = if t_plays >= 1 && t_score > 0.5 && age_secs >= 14.0 * 86_400.0 {
                0.45
            } else {
                0.0
            };
            let n_artist = (a_plays.max(0) + a_skips.max(0)) as f64;
            let ucb = explore * (2.0 * total_ln / (n_artist + 1.0)).sqrt();
            let mut cooldown = if t_last > 0 {
                cooldown_penalty(age_secs)
            } else {
                0.0
            };
            // Apply 30-minute transient mood-pivot penalty (-1.5) to skipped artists/mood.
            let pivot_artist_hit = artist_norm
                .as_ref()
                .map(|a| ctx.pivot_artists.iter().any(|p| p == a))
                .unwrap_or(false);
            let pivot_mood_hit = matches!(
                (&ctx.pivot_mood, norm_key(cand.mood_tag.as_deref())),
                (Some(bad), Some(have)) if *bad == have
            );
            if pivot_artist_hit || pivot_mood_hit {
                cooldown += 1.5;
            }
            let raw = base + rediscovery + ucb - cooldown;
            let reason = if rediscovery > 0.0 {
                "rediscovery"
            } else if n_artist < 1.0 && explore > 0.0 {
                "explore"
            } else if mood_match > 0.0 {
                "mood"
            } else {
                "favorite"
            }
            .to_string();

            Scored {
                cand,
                artist_norm,
                album_norm,
                raw,
                base,
                ucb,
                rediscovery,
                cooldown,
                reason,
            }
        })
        .collect();

    let min_raw = pool.iter().map(|p| p.raw).fold(f64::INFINITY, f64::min);
    let max_raw = pool.iter().map(|p| p.raw).fold(f64::NEG_INFINITY, f64::max);
    let span = (max_raw - min_raw).max(1e-9);
    let lambda = 1.0 - 0.5 * explore;

    let want = opts.count.min(pool.len());
    let mut selected: Vec<Scored<'_>> = Vec::with_capacity(want);
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    let max_per_artist = want.div_ceil(10).max(1) * 2;

    while selected.len() < want && !pool.is_empty() {
        let last_artist = selected.last().and_then(|s| s.artist_norm.as_deref());
        let last_album = selected.last().and_then(|s| s.album_norm.as_deref());

        let mut pick_idx: Option<usize> = None;
        let mut pick_score = f64::NEG_INFINITY;

        // First pass honors hard diversity constraints; second pass relaxes if exhausted.
        for enforce_hard in [true, false] {
            for (idx, item) in pool.iter().enumerate() {
                if enforce_hard {
                    if let (Some(la), Some(ca)) = (last_artist, item.artist_norm.as_deref()) {
                        if la == ca {
                            continue;
                        }
                    }
                    if let (Some(lb), Some(cb)) = (last_album, item.album_norm.as_deref()) {
                        if lb == cb {
                            continue;
                        }
                    }
                    if let Some(ref ca) = item.artist_norm {
                        if artist_counts.get(ca).copied().unwrap_or(0) >= max_per_artist {
                            continue;
                        }
                    }
                }
                let norm_raw = (item.raw - min_raw) / span;
                let max_sim = selected
                    .iter()
                    .map(|s| similarity(item.cand, s.cand))
                    .fold(0.0f64, f64::max);
                let mmr = lambda * norm_raw - (1.0 - lambda) * max_sim;
                if mmr > pick_score {
                    pick_score = mmr;
                    pick_idx = Some(idx);
                }
            }
            if pick_idx.is_some() {
                break;
            }
        }

        let idx = pick_idx.unwrap_or(0);
        let chosen = pool.swap_remove(idx);
        if let Some(ref a) = chosen.artist_norm {
            *artist_counts.entry(a.clone()).or_insert(0) += 1;
        }
        selected.push(chosen);
    }

    selected
        .into_iter()
        .map(|s| RankedTrack {
            track: s.cand.track.clone(),
            score: s.raw,
            base: s.base,
            ucb: s.ucb,
            rediscovery: s.rediscovery,
            cooldown: s.cooldown,
            reason: s.reason,
        })
        .collect()
}

/// Normalized Shannon entropy over primary artist distribution (0.0..=1.0).
pub fn artist_entropy(items: &[RankedTrack]) -> f64 {
    if items.len() <= 1 {
        return 0.0;
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in items {
        let key = norm_key(item.track.artist.as_deref()).unwrap_or_else(|| "unknown".to_string());
        *counts.entry(key).or_insert(0) += 1;
    }
    if counts.len() <= 1 {
        return 0.0;
    }
    let n = items.len() as f64;
    let h: f64 = counts
        .values()
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.ln()
        })
        .sum();
    let max_h = (counts.len() as f64).ln();
    if max_h <= 0.0 {
        0.0
    } else {
        (h / max_h).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Db;
    use std::time::Instant;

    fn mk_cand(id: &str, artist: &str, album: &str) -> Candidate {
        let mut t = Track::yt(id);
        t.artist = Some(artist.to_string());
        t.album = Some(album.to_string());
        Candidate {
            track: t,
            mood_tag: None,
            seed_origin: None,
        }
    }

    #[test]
    fn ewma_decay_and_signal_weights() {
        assert_eq!(SignalKind::Complete.weight(), 1.0);
        assert_eq!(SignalKind::EarlySkip.weight(), -1.2);
        assert_eq!(SignalKind::Replay.weight(), 1.5);
        assert_eq!(SignalKind::Dislike.weight(), -3.0);

        let now = 1_700_000_000;
        let half = ewma_update(2.0, now, 0.0, now + 30 * 86_400);
        assert!(
            (half - 1.0).abs() < 1e-6,
            "expected 1.0 after one half-life, got {half}"
        );

        let db = Db::open_in_memory().unwrap();
        let out = record_event(
            db.conn(),
            &TasteEvent {
                track_id: "yt:AAA".to_string(),
                artist: Some("Artist A".to_string()),
                album: Some("Album A".to_string()),
                signal: SignalKind::Complete,
                completion_ratio: Some(0.95),
                dwell_secs: Some(180.0),
                mood_tag: Some("focus".to_string()),
                session_id: None,
                ts: now,
            },
        )
        .unwrap();
        assert!(!out.pivot_needed);
        let status = taste_status(db.conn(), now).unwrap();
        assert_eq!(status.events_count, 1);
        assert!(status.top_tracks[0].score > 0.3);
    }

    #[test]
    fn three_consecutive_skips_trigger_mood_pivot() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_700_000_000;
        for i in 0..2 {
            let out = record_event(
                db.conn(),
                &TasteEvent {
                    track_id: format!("yt:skip{i}"),
                    artist: Some("Same Artist".to_string()),
                    album: None,
                    signal: SignalKind::EarlySkip,
                    completion_ratio: Some(0.05),
                    dwell_secs: Some(6.0),
                    mood_tag: Some("hype".to_string()),
                    session_id: None,
                    ts: now + i * 10,
                },
            )
            .unwrap();
            assert!(!out.pivot_needed);
        }
        let third = record_event(
            db.conn(),
            &TasteEvent {
                track_id: "yt:skip2".to_string(),
                artist: Some("Same Artist".to_string()),
                album: None,
                signal: SignalKind::MidSkip,
                completion_ratio: Some(0.20),
                dwell_secs: Some(25.0),
                mood_tag: Some("hype".to_string()),
                session_id: None,
                ts: now + 30,
            },
        )
        .unwrap();
        assert_eq!(third.consecutive_skips, 3);
        assert!(third.pivot_needed);
        let status = taste_status(db.conn(), now + 30).unwrap();
        assert!(status.pivot_needed);
    }

    #[test]
    fn mmr_prevents_back_to_back_artist_and_hits_entropy_gate() {
        let mut cands = Vec::new();
        for a in 0..10 {
            for t in 0..4 {
                cands.push(mk_cand(
                    &format!("id_{a}_{t}"),
                    &format!("Artist {a}"),
                    &format!("Album {a}_{t}"),
                ));
            }
        }
        let mut ctx = RankContext {
            now_ts: 1_700_000_000,
            time_bucket: Some(TimeBucket::Evening),
            affinities: HashMap::new(),
            total_obs: 50,
            pivot_artists: Vec::new(),
            pivot_mood: None,
        };
        // Strongly bias Artist 0 so naive ranking would put all 4 back-to-back.
        ctx.affinities.insert(
            (
                "artist".to_string(),
                "artist 0".to_string(),
                "global".to_string(),
            ),
            AffinityEntry {
                entity_key: "artist 0".to_string(),
                score: 4.5,
                plays: 20,
                skips: 0,
                last_ts: ctx.now_ts - 10 * 86_400,
            },
        );
        let ranked = rank_candidates(
            &cands,
            &ctx,
            &ForYouOptions {
                count: 20,
                explore: 0.20,
                mood: None,
                seed_artist: None,
            },
        );
        assert_eq!(ranked.len(), 20);
        for w in ranked.windows(2) {
            assert_ne!(
                w[0].track.artist, w[1].track.artist,
                "back-to-back artist found"
            );
        }
        let ent = artist_entropy(&ranked);
        assert!(ent >= 0.80, "expected entropy >= 0.80, got {ent}");
    }

    #[test]
    fn ucb1_explore_surfaces_unseen_candidates() {
        let seen = mk_cand("seen_1", "Known Artist", "Known Album");
        let unseen = mk_cand("unseen_1", "New Artist", "New Album");
        let mut ctx = RankContext {
            now_ts: 1_700_000_000,
            time_bucket: Some(TimeBucket::Afternoon),
            affinities: HashMap::new(),
            total_obs: 100,
            pivot_artists: Vec::new(),
            pivot_mood: None,
        };
        ctx.affinities.insert(
            (
                "artist".to_string(),
                "known artist".to_string(),
                "global".to_string(),
            ),
            AffinityEntry {
                entity_key: "known artist".to_string(),
                score: 0.1,
                plays: 50,
                skips: 0,
                last_ts: ctx.now_ts - 10 * 86_400,
            },
        );
        let ranked = rank_candidates(
            &[seen, unseen],
            &ctx,
            &ForYouOptions {
                count: 2,
                explore: 0.30,
                mood: None,
                seed_artist: None,
            },
        );
        assert_eq!(ranked[0].track.source_id, "unseen_1");
        assert!(ranked[0].ucb > ranked[1].ucb);
        assert_eq!(ranked[0].reason, "explore");
    }

    #[test]
    fn rerank_500_candidates_under_200ms() {
        let cands: Vec<Candidate> = (0..500)
            .map(|i| {
                mk_cand(
                    &format!("vid_{i}"),
                    &format!("Artist {}", i % 40),
                    &format!("Album {}", i % 80),
                )
            })
            .collect();
        let ctx = RankContext {
            now_ts: 1_700_000_000,
            time_bucket: Some(TimeBucket::LateNight),
            affinities: HashMap::new(),
            total_obs: 200,
            pivot_artists: Vec::new(),
            pivot_mood: None,
        };
        let t0 = Instant::now();
        let ranked = rank_candidates(&cands, &ctx, &ForYouOptions::default());
        let elapsed = t0.elapsed();
        assert_eq!(ranked.len(), 25);
        // Debug builds on shared CI runners can exceed 200ms; enforce the strict
        // 200ms budget in release builds and a wide regression ceiling in debug.
        let budget_ms = if cfg!(debug_assertions) { 2_000 } else { 200 };
        assert!(
            elapsed.as_millis() < budget_ms,
            "rerank took {} ms (budget {budget_ms} ms)",
            elapsed.as_millis()
        );
    }

    #[test]
    fn reset_taste_clears_tables_cleanly() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_700_000_000;
        record_event(
            db.conn(),
            &TasteEvent {
                track_id: "yt:r1".to_string(),
                artist: Some("Artist R".to_string()),
                album: None,
                signal: SignalKind::Like,
                completion_ratio: Some(1.0),
                dwell_secs: None,
                mood_tag: None,
                session_id: None,
                ts: now,
            },
        )
        .unwrap();
        assert!(taste_status(db.conn(), now).unwrap().events_count > 0);
        reset_taste(db.conn()).unwrap();
        let after = taste_status(db.conn(), now).unwrap();
        assert_eq!(after.events_count, 0);
        assert_eq!(after.affinities_count, 0);
        assert_eq!(after.sessions_count, 0);
        assert!(!after.pivot_needed);
    }

    #[test]
    fn pivot_penalizes_recently_skipped_artists_for_30m() {
        let db = Db::open_in_memory().unwrap();
        let conn = db.conn();
        let now = 1_798_000_000i64;
        let mut sid = None;
        for i in 0..3 {
            let out = record_event(
                conn,
                &TasteEvent {
                    track_id: format!("yt:pb{i}"),
                    artist: Some("PivotBad".into()),
                    album: None,
                    signal: SignalKind::EarlySkip,
                    completion_ratio: Some(0.05),
                    dwell_secs: Some(5.0),
                    mood_tag: Some("hype".into()),
                    session_id: sid,
                    ts: now - 120 + i,
                },
            )
            .unwrap();
            sid = Some(out.session_id);
        }
        let ctx_active = RankContext::from_db(conn, now).unwrap();
        assert!(ctx_active.pivot_artists.iter().any(|a| a == "pivotbad"));
        assert_eq!(ctx_active.pivot_mood.as_deref(), Some("hype"));

        // Verify the penalty applies inside rank_candidates (-1.5 folded into cooldown).
        let c_bad = mk_cand("pb_x", "PivotBad", "Noise");
        let c_good = mk_cand("good_x", "FreshGood", "Calm");
        let ranked = rank_candidates(
            &[c_bad, c_good],
            &ctx_active,
            &ForYouOptions {
                count: 2,
                explore: 0.2,
                mood: None,
                seed_artist: None,
            },
        );
        let bad_entry = ranked.iter().find(|r| r.track.source_id == "pb_x").unwrap();
        assert!(
            bad_entry.cooldown >= 1.5,
            "expected >= 1.5 pivot penalty, got {}",
            bad_entry.cooldown
        );

        // After 31 minutes, transient pivot penalty expires cleanly.
        let ctx_expired = RankContext::from_db(conn, now + 31 * 60).unwrap();
        assert!(ctx_expired.pivot_artists.is_empty());
        assert!(ctx_expired.pivot_mood.is_none());
    }
}
