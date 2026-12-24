//! Hybrid YT Music bootstrap ingestion and cold-to-owned local taste takeover.
//!
//! When local history is sparse and the client is online (`Cold`), Ode trusts
//! YT Music's shelf ordering while lightly seeding local affinities from home
//! shelves. As real local events accumulate (`Warm` -> `Owned`), or whenever
//! offline, Ode re-ranks shelves using local EWMA artist affinities.

use crate::taste::{norm_key, TimeBucket, MAX_TASTE_EVENTS};
use crate::ytmusic::home::{HomeShelf, ShelfCard};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

pub const WARM_EVENT_THRESHOLD: i64 = 25;
pub const OWNED_EVENT_THRESHOLD: i64 = 100;

const BOOTSTRAP_SOURCE: &str = "yt_bootstrap";
const BOOTSTRAP_WEIGHT: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TasteMode {
    Cold,
    Warm,
    Owned,
}

/// Decide whether shelf ranking follows YT Music (`Cold`), blends (`Warm`),
/// or is owned by local Ode taste (`Owned`).
pub fn decide_taste_mode(local_events: i64, online: bool) -> TasteMode {
    if !online || local_events >= OWNED_EVENT_THRESHOLD {
        TasteMode::Owned
    } else if local_events >= WARM_EVENT_THRESHOLD {
        TasteMode::Warm
    } else {
        TasteMode::Cold
    }
}

fn card_track_id(card: &ShelfCard) -> Option<String> {
    let raw = card
        .video_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!card.id.trim().is_empty()).then_some(card.id.as_str()))?;
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        Some(trimmed.to_string())
    } else {
        Some(format!("yt:{trimmed}"))
    }
}

fn extract_artist(subtitle: &str) -> Option<String> {
    let first = subtitle
        .split(['·', '•'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(first.to_string())
}

/// Count real user-driven events, excluding unplayed `yt_bootstrap` rows so
/// bootstrap history never falsely trips `Warm` or `Owned` taste mode.
pub fn real_local_event_count(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM taste_events WHERE source != ?1",
        params![BOOTSTRAP_SOURCE],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// Idempotently record YT Music home shelf cards into `taste_events` as
/// `yt_bootstrap` candidate history **without** mutating `taste_affinities`,
/// so unplayed home cards never poison top artists or skew recommendations.
///
/// Returns the number of newly ingested cards. Calling this again with the
/// same shelves inserts zero duplicate rows, and `taste_events` is pruned to
/// never exceed `MAX_TASTE_EVENTS`.
pub fn ingest_shelf_bootstrap(
    conn: &Connection,
    shelves: &[HomeShelf],
    ts: i64,
) -> Result<usize, String> {
    if shelves.is_empty() {
        return Ok(0);
    }

    let bucket = TimeBucket::from_local_unix_ts(ts);
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut ingested: usize = 0;

    for shelf in shelves {
        for card in &shelf.items {
            let Some(track_id) = card_track_id(card) else {
                continue;
            };
            if !seen_ids.insert(track_id.clone()) {
                continue;
            }

            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM taste_events WHERE track_id=?1 AND source=?2 LIMIT 1",
                    params![track_id, BOOTSTRAP_SOURCE],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if exists.is_some() {
                continue;
            }

            let artist = extract_artist(&card.subtitle);
            let artist_norm = norm_key(artist.as_deref());

            conn.execute(
                "INSERT INTO taste_events
                 (track_id, artist_norm, album_norm, source, completion_ratio, dwell_secs, time_bucket, mood_tag, session_id, weight, ts)
                 VALUES (?1, ?2, NULL, ?3, NULL, NULL, ?4, NULL, NULL, ?5, ?6)",
                params![
                    track_id,
                    artist_norm,
                    BOOTSTRAP_SOURCE,
                    bucket.as_str(),
                    BOOTSTRAP_WEIGHT,
                    ts
                ],
            )
            .map_err(|e| e.to_string())?;

            ingested += 1;
        }
    }

    if ingested > 0 {
        conn.execute(
            "DELETE FROM taste_events
             WHERE id <= COALESCE((
                 SELECT id FROM taste_events ORDER BY id DESC LIMIT 1 OFFSET ?1
             ), -1)",
            params![MAX_TASTE_EVENTS],
        )
        .map_err(|e| e.to_string())?;
    }

    Ok(ingested)
}

/// Deduplicate and rank shelf cards according to `TasteMode`.
///
/// - `Cold`: preserves YT Music order.
/// - `Warm`: blends YT Music position prior with local artist affinity.
/// - `Owned`: local artist affinity dominates (high affinity promoted, negative demoted).
pub fn rank_shelf_cards(
    cards: &[ShelfCard],
    artist_scores: &HashMap<String, f64>,
    mode: TasteMode,
) -> Vec<ShelfCard> {
    let mut seen: HashSet<String> = HashSet::new();
    let deduped: Vec<ShelfCard> = cards
        .iter()
        .filter(|c| seen.insert(c.id.clone()))
        .cloned()
        .collect();

    if mode == TasteMode::Cold || deduped.len() <= 1 || artist_scores.is_empty() {
        return deduped;
    }

    let mut norm_scores: HashMap<String, f64> = HashMap::with_capacity(artist_scores.len());
    for (k, &v) in artist_scores {
        if let Some(nk) = norm_key(Some(k.as_str())) {
            norm_scores.insert(nk, v);
        }
    }

    let n = deduped.len() as f64;
    let mut scored: Vec<(usize, f64, ShelfCard)> = deduped
        .into_iter()
        .enumerate()
        .map(|(idx, card)| {
            let artist_score = extract_artist(&card.subtitle)
                .and_then(|a| norm_key(Some(a.as_str())))
                .and_then(|k| norm_scores.get(&k).copied())
                .unwrap_or(0.0);
            let yt_prior = 1.0 - (idx as f64 / n);
            let combined = match mode {
                TasteMode::Cold => yt_prior,
                TasteMode::Warm => 0.5 * yt_prior + 0.5 * artist_score,
                TasteMode::Owned => artist_score + 0.05 * yt_prior,
            };
            (idx, combined, card)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    scored.into_iter().map(|(_, _, card)| card).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ytmusic::home::{CardKind, ShelfKind};

    fn init_taste_schema(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS taste_events (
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
            CREATE TABLE IF NOT EXISTS taste_affinities (
                entity_kind TEXT NOT NULL,
                entity_key TEXT NOT NULL,
                time_bucket TEXT NOT NULL,
                score REAL NOT NULL DEFAULT 0.0,
                plays INTEGER NOT NULL DEFAULT 0,
                skips INTEGER NOT NULL DEFAULT 0,
                last_ts INTEGER NOT NULL,
                PRIMARY KEY (entity_kind, entity_key, time_bucket)
            );",
        )
        .unwrap();
    }

    fn mk_card(id: &str, title: &str, subtitle: &str) -> ShelfCard {
        ShelfCard {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            artwork_url: None,
            kind: CardKind::Track,
            browse_id: None,
            video_id: Some(id.to_string()),
        }
    }

    #[test]
    fn decide_taste_mode_thresholds_and_offline() {
        assert_eq!(decide_taste_mode(0, true), TasteMode::Cold);
        assert_eq!(decide_taste_mode(24, true), TasteMode::Cold);
        assert_eq!(decide_taste_mode(25, true), TasteMode::Warm);
        assert_eq!(decide_taste_mode(40, true), TasteMode::Warm);
        assert_eq!(decide_taste_mode(99, true), TasteMode::Warm);
        assert_eq!(decide_taste_mode(100, true), TasteMode::Owned);
        assert_eq!(decide_taste_mode(120, true), TasteMode::Owned);
        assert_eq!(decide_taste_mode(0, false), TasteMode::Owned);
        assert_eq!(decide_taste_mode(10, false), TasteMode::Owned);
    }

    #[test]
    fn rank_shelf_cards_cold_warm_owned_and_dedup() {
        let cards = vec![
            mk_card("c1", "First YT", "Skipped Artist · Album 1"),
            mk_card("c2", "Second YT", "Neutral Artist · Album 2"),
            mk_card("c3", "Third YT", "Favorite Artist · Album 3"),
            mk_card("c1", "First YT Dup", "Skipped Artist · Album 1"),
        ];

        let mut scores = HashMap::new();
        scores.insert("favorite artist".to_string(), 3.5);
        scores.insert("skipped artist".to_string(), -2.0);

        let cold = rank_shelf_cards(&cards, &scores, TasteMode::Cold);
        assert_eq!(
            cold.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["c1", "c2", "c3"]
        );

        let warm = rank_shelf_cards(&cards, &scores, TasteMode::Warm);
        assert_eq!(warm.len(), 3);
        assert_eq!(warm[0].id, "c3");
        assert_eq!(warm[2].id, "c1");

        let owned = rank_shelf_cards(&cards, &scores, TasteMode::Owned);
        assert_eq!(
            owned.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["c3", "c2", "c1"]
        );
    }

    #[test]
    fn ingest_shelf_bootstrap_is_idempotent_and_bounded() {
        let conn = Connection::open_in_memory().unwrap();
        init_taste_schema(&conn);

        let shelves = vec![HomeShelf {
            title: "Listen again".to_string(),
            kind: ShelfKind::ListenAgain,
            items: vec![
                mk_card("v1", "Song One", "Artist Alpha · Album"),
                mk_card("v2", "Song Two", "Artist Beta · Single"),
                mk_card("v1", "Song One Dup", "Artist Alpha · Album"),
            ],
        }];

        let ts = 1_700_000_000;
        let first = ingest_shelf_bootstrap(&conn, &shelves, ts).unwrap();
        assert_eq!(first, 2);

        let second = ingest_shelf_bootstrap(&conn, &shelves, ts + 60).unwrap();
        assert_eq!(second, 0);

        let events_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM taste_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(events_count, 2);

        let artist_aff_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM taste_affinities WHERE entity_kind='artist'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            artist_aff_count, 0,
            "bootstrap must not pollute artist affinities for unplayed cards"
        );

        // real_local_event_count excludes yt_bootstrap rows.
        assert_eq!(real_local_event_count(&conn), 0);
        conn.execute(
            "INSERT INTO taste_events
             (track_id, artist_norm, album_norm, source, time_bucket, weight, ts)
             VALUES ('yt:real1', 'artist real', NULL, 'complete', 'global', 1.0, ?1)",
            params![ts],
        )
        .unwrap();
        assert_eq!(real_local_event_count(&conn), 1);

        // Verify empty shelf slice is a no-op.
        assert_eq!(ingest_shelf_bootstrap(&conn, &[], ts).unwrap(), 0);
    }

    #[test]
    fn all_artist_scores_includes_negative_and_more_than_five_artists() {
        let conn = Connection::open_in_memory().unwrap();
        init_taste_schema(&conn);
        let ts = 1_700_000_000;

        for i in 0..8 {
            let score = if i < 6 {
                1.0 + i as f64 * 0.2
            } else {
                -(i as f64 * 0.5)
            };
            conn.execute(
                "INSERT INTO taste_affinities
                 (entity_kind, entity_key, time_bucket, score, plays, skips, last_ts)
                 VALUES ('artist', ?1, 'global', ?2, 1, 0, ?3)",
                params![format!("artist_{i}"), score, ts],
            )
            .unwrap();
        }
        // Non-global bucket should not overwrite global entries.
        conn.execute(
            "INSERT INTO taste_affinities
             (entity_kind, entity_key, time_bucket, score, plays, skips, last_ts)
             VALUES ('artist', 'artist_7', 'morning', 9.9, 1, 0, ?1)",
            params![ts],
        )
        .unwrap();

        let scores = crate::taste::all_artist_scores(&conn);
        assert_eq!(scores.len(), 8);
        assert_eq!(scores.get("artist_6").copied(), Some(-3.0));
        assert_eq!(scores.get("artist_7").copied(), Some(-3.5));
    }

    #[test]
    fn ingest_shelf_bootstrap_respects_max_taste_events() {
        let conn = Connection::open_in_memory().unwrap();
        init_taste_schema(&conn);
        let ts = 1_700_000_000;

        // Pre-seed MAX_TASTE_EVENTS rows directly.
        conn.execute_batch("BEGIN").unwrap();
        for i in 0..MAX_TASTE_EVENTS {
            conn.execute(
                "INSERT INTO taste_events
                 (track_id, artist_norm, album_norm, source, time_bucket, weight, ts)
                 VALUES (?1, 'seed', NULL, 'complete', 'global', 1.0, ?2)",
                params![format!("yt:seed_{i}"), ts - 1000],
            )
            .unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();

        let shelves = vec![HomeShelf {
            title: "Mixed for you".to_string(),
            kind: ShelfKind::Mixes,
            items: vec![mk_card("new_1", "New Song", "New Artist")],
        }];

        let added = ingest_shelf_bootstrap(&conn, &shelves, ts).unwrap();
        assert_eq!(added, 1);

        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM taste_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, MAX_TASTE_EVENTS);
    }
}
