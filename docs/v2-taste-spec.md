# Ode v2 Spec: "Ode For You" Local Recommendation Engine

Status: Draft (read-only design)
Target repo: `/Users/bhavy/firstmate/projects/ode`
Constraints: zero LLM, zero external server, zero extra sidecar, `< 2 MB` RAM inside `oded`, pure Rust + existing SQLite (`rusqlite` bundled, WAL, `cache_size = -2000`).

---

## 1. Existing Surfaces Reused (Verified in Source)

### SQLite tables (`src/library/db.rs`)
- `tracks (id, source, source_id, source_url, title, artist, album, duration_secs, artwork_url, music_video_type, updated_at)`
- `history (id, track_id, started_at, ended_at, completion_ratio, skipped, actor)`
- `playlists (id, name, source, source_url, created_at, updated_at)` + `playlist_items (playlist_id, pos, track_id)`
- `yt_sync_cache (kind, scope_id, pos, track_id, payload_min, synced_at)`
- `proposals (token, action, target_json, reason, status, created_at, expires_at, result_json)` (reused for two-phase `taste reset --propose -> --confirm <token>`)
- `audit_log (id, ts, actor, action, params_min, undo_payload, result)`

### YT Music candidate sources (`src/ytmusic/mod.rs`)
- `InnerTubeClient::radio(&self, video_id: &str, count: usize) -> Result<Vec<Track>, YtError>` (up to 100 tracks, 3 continuation hops)
- `InnerTubeClient::related(&self, video_id: &str, limit: usize) -> Result<Vec<Track>, YtError>`
- `InnerTubeClient::mood(&self, vibe: &str, seed: Option<&str>, count: usize) -> Result<(String, Vec<Track>), YtError>`
- `InnerTubeClient::search_songs(&self, query: &str, limit: usize) -> Result<Vec<Track>, YtError>`

The current implementation creates `taste_events`, `taste_affinities`, and `taste_sessions` in the existing schema. There is no `taste_profiles` table; `src/library/db.rs` verifies the v2 tables are present and that the obsolete profile table is absent.

---

## 2. Schema Additions (SQLite, `< 2 MB` RAM)

All tables live in the existing `ode.db` (no new DB file). Use indexes so reranking reads bounded rows without full scans.

```sql
CREATE TABLE IF NOT EXISTS taste_events (
    id INTEGER PRIMARY KEY,
    track_id TEXT NOT NULL,           -- matches tracks.id / history.track_id
    artist_norm TEXT,                 -- lowercased trimmed primary artist
    album_norm TEXT,                  -- lowercased trimmed album
    source TEXT NOT NULL,             -- 'play_end' | 'skip_early' | 'skip_mid' | 'replay' | 'manual_add' | 'like' | 'dislike' | 'for_you_accept' | 'for_you_skip'
    completion_ratio REAL,            -- 0.0..=1.0 (from history.completion_ratio)
    dwell_secs REAL,                  -- ended_at - started_at (clamped >= 0)
    time_bucket TEXT NOT NULL,        -- 'morning' | 'afternoon' | 'evening' | 'late_night'
    mood_tag TEXT,                    -- optional active_mood at event time
    session_id INTEGER,               -- FK -> taste_sessions.id
    weight REAL NOT NULL,             -- signed signal value computed at write time
    ts INTEGER NOT NULL               -- unix seconds
);
CREATE INDEX IF NOT EXISTS idx_taste_events_ts ON taste_events(ts DESC);
CREATE INDEX IF NOT EXISTS idx_taste_events_track ON taste_events(track_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_taste_events_artist ON taste_events(artist_norm, ts DESC);

CREATE TABLE IF NOT EXISTS taste_affinities (
    entity_kind TEXT NOT NULL,        -- 'track' | 'artist' | 'album' | 'mood' | 'seed'
    entity_key TEXT NOT NULL,         -- tracks.id, artist_norm, album_norm, mood, or video_id
    time_bucket TEXT NOT NULL,        -- 'global' | 'morning' | 'afternoon' | 'evening' | 'late_night'
    score REAL NOT NULL DEFAULT 0.0,  -- EWMA affinity score (-3.0..+5.0)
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
```

Retention & memory cap:
- Keep `taste_events` bounded to the last 20,000 rows (prune oldest on daemon start / every 500 writes).
- Never hold full event history in RAM. Reranking queries top `N <= 120` candidate rows + a single batched affinity lookup map (estimated `< 256 KB` transient heap, `< 2 MB` worst case).

---

## 3. Scoring Algorithm

### 3.1 Context Buckets (local wall clock)
- `morning`: 05:00-11:59
- `afternoon`: 12:00-16:59
- `evening`: 17:00-21:59
- `late_night`: 22:00-04:59

Entity affinity combines global + context bucket:
`aff(e, b) = 0.65 * score(e, 'global') + 0.35 * score(e, b)` (falls back to `score(e, 'global')` when bucket `plays + skips < 3`).

### 3.2 Implicit Feedback Weights
Computed deterministically from `history` + user actions:
| Event | Condition | Weight |
|---|---|---:|
| Full completion | `completion_ratio >= 0.85` | `+1.0` |
| Partial listen | `0.40 <= completion_ratio < 0.85` | `+0.35` |
| Early skip | `skipped == 1 && dwell_secs < 15.0` | `-1.2` |
| Mid skip | `skipped == 1 && dwell_secs >= 15.0 && completion_ratio < 0.40` | `-0.5` |
| Replay | Same `track_id` played again within 24h with `>= 0.70` completion | `+1.5` |
| Manual add / play | `actor == "human"` or explicit `ode play` / playlist add | `+1.2` |
| Playlist/like presence | Track appears in `playlists`/`yt_sync_cache` (`kind='liked'`) | `+0.8` (prior) |
| Explicit dislike | Future/optional negative flag | `-3.0` |

EWMA update on each event (time-decayed half-life `H = 30 days`):
```
decay = exp(-ln(2) * max(0, now - last_ts) / (30 * 86400))
new_score = clamp(old_score * decay + lr * weight, -3.0, 5.0)   // lr = 0.35
```

Consecutive-skip mood pivot:
- Track `consecutive_skips` in `taste_sessions`.
- When `consecutive_skips >= 3` inside the same session:
  - Downweight the current session's `active_mood` and last 2 skipped `artist_norm` values for 30 minutes (`-1.5` transient session penalty).
  - Increment `mood_pivots`.
  - Swap seed pool to an alternate high-affinity seed/artist or `mood()` bucket from the same `time_bucket`.

### 3.3 Candidate Generation (Reusing Existing YT Music Endpoints)
For `ode for-you --count K [--mood M] [--explore E]`:
1. Select up to 4 seed tracks:
   - If `--mood M` given: 1 seed from `yt.mood(M, None, 25)` + up to 2 top-affinity tracks tagged with `M`.
   - Else: 2 top-affinity exploit seeds (weighted by `aff(track, bucket)`) + 1 rediscovery seed (`last_ts < now - 14d` and `score > 0.8`) + 1 explore seed (low-play artist/related track).
2. Expand candidates (cached in RAM per seed for 15 minutes; background-fetched, never blocking reducer):
   - `yt.radio(seed, 30)` on top 2 seeds
   - `yt.related(seed, 20)` on 1 seed (adjacent discovery)
   - Local library/history rediscovery pool (tracks with `score > 0.5` and `last_ts < now - 14d`)
3. Deduplicate by `track.id` (`yt:<video_id>` or `local:...`). Target candidate pool: `60..=150` unique tracks.

### 3.4 Base Score + Bandit Exploration Bonus
For candidate `c` in context bucket `b` with exploration ratio `explore` (default `0.20`, clamped `0.0..=0.5`):
```
base(c) = 0.45 * aff(track, b)
        + 0.35 * aff(artist, b)
        + 0.10 * aff(album, b)
        + 0.10 * mood_match(c, active_mood)

rediscovery_bonus(c) = if plays >= 1 && score > 0.5 && age_days >= 14.0 { 0.45 } else { 0.0 }

// UCB1 exploration bonus over artist exposure count n_artist (1 + total observations)
ucb_bonus(c) = explore * sqrt(2.0 * ln(total_obs + 2.0) / (n_artist + 1.0))

raw_score(c) = base(c) + rediscovery_bonus(c) + ucb_bonus(c) - cooldown_penalty(c)
```
Cooldown penalty:
- Played in last `6 hours`: `-4.0` (hard push-down)
- Played in last `24 hours`: `-1.5`
- Played in last `72 hours`: `-0.5`

### 3.5 MMR Diversity & Fatigue Control
Greedy Maximal Marginal Relevance selection for output list `S` of size `K`:
```
lambda = 1.0 - 0.5 * explore   // default 0.90 at explore=0.20

sim(c, s) = 0.65 * (c.artist_norm == s.artist_norm)
          + 0.25 * (c.album_norm  == s.album_norm)
          + 0.10 * (c.seed_origin == s.seed_origin)

mmr(c) = lambda * norm(raw_score(c)) - (1.0 - lambda) * max_{s in S} sim(c, s)
```
Hard constraints during greedy pick (relaxed only if pool exhausted):
- No back-to-back same `artist_norm` (`S.last().artist_norm != c.artist_norm`).
- No back-to-back same `album_norm` (when `album_norm` is present).
- At most 2 tracks per `artist_norm` per 10 output slots.

---

## 4. CLI / Daemon / UI Contract

### CLI commands
- `ode for-you [--count 25] [--mood <str>] [--explore 0.2] --json`
  - Returns ranked queueable list with explainable per-track score breakdown (`base`, `ucb`, `rediscovery`, `cooldown`, `reason`).
  - Optional `--enqueue` flag appends to queue and starts non-blocking load via `begin_load_at` (never blocks reducer).
- `ode taste status --json`
  - Returns: `enabled`, `events_count`, `affinities_count`, `sessions_count`, `time_bucket`, `top_artists[]`, `top_tracks[]`, `recent_mood_pivots`, `explore_default`.
- `ode taste reset --propose`
  - Inserts row in existing `proposals` table (`action = 'taste_reset'`, 1h expiry) and returns `{ "token": "...", "summary": { "events": N, "affinities": M, "sessions": S } }`.
- `ode taste reset --confirm <token>`
  - Verifies pending unexpired token in `proposals`, truncates `taste_events`, `taste_affinities`, `taste_sessions`, marks proposal `confirmed`, logs to `audit_log`.

### Daemon RPC methods (Unix socket + opt-in HTTP API)
- `for_you` -> params `{ count?, mood?, explore?, enqueue? }`
- `taste.status` -> params `{}`
- `taste.reset` -> params `{ confirm? }` (missing `confirm` issues a 1h proposal token in `proposals` and returns exit `4`; passing `confirm` claims and clears all 3 taste tables once)

### UI integration (minimal)
- Single view/hotkey listing "For You" tracks with 1-line reason tag (`rediscovery`, `explore`, `mood`, `favorite`).
- No background polling when idle; refreshes only on command or explicit mood pivot.

---

## 5. Invariants & Local-Only Privacy Guarantees

1. **Zero exfiltration:** `taste_*` tables never leave `~/.local/state/ode/ode.db`. Only standard video IDs / mood strings are sent to YT Music `radio`/`related`/`mood` endpoints (same as v1).
2. **Non-blocking reducer:** Candidate network fetches (`radio`/`related`/`mood`) run on a background worker thread; local SQLite rerank runs inline in `< 20 ms` (hard budget `< 200 ms` p99).
3. **Bounded memory:** `oded` RSS delta `< 2 MB` from taste engine (no embeddings, no matrices, no event vecs kept resident).
4. **Deterministic & inspectable:** Given the same DB snapshot, `time_bucket`, `explore`, and candidate pool, `for-you` produces identical output with numeric reason breakdown.
5. **Reversible reset:** Destructive taste wipe always requires `proposals` two-phase token (`--propose` -> `--confirm <token>`).
6. **Graceful cold start:** When `taste_events` is empty, falls back cleanly to `playlists` / `yt_sync_cache` priors, or `yt.mood("popular chill", ...)` if library is empty.

---

## 6. Phased Vertical-Slice Build Plan & Eval Metrics

### Phase 1: Schema + Passive Event Ingestion (`src/taste/mod.rs`, `src/library/db.rs`)
- Add v2 migration creating `taste_events`, `taste_affinities`, `taste_sessions`.
- Hook `Reducer::finish_history` + manual queue add/play to record weighted events and update EWMA affinities + `consecutive_skips`.
- Add `ode taste status --json` and `ode taste reset --propose/--confirm`.
- **Gate:** unit tests for EWMA decay, context bucketing, skip-penalty weights, 20k row cap, two-phase reset via `proposals`.

### Phase 2: Local Reranker + MMR + Bandit (`src/taste/mod.rs`)
- Implement `rank_candidates(db, candidates, opts)` with UCB exploration, rediscovery bonus, cooldown penalties, and MMR diversity constraints.
- Wire `ode for-you [--count 25] [--mood ...] [--explore 0.2] --json` (background candidate fetch + non-blocking reply).
- **Gate:** offline deterministic eval harness on synthetic 500-event user history:
  - Rerank latency (150 candidates): **p99 < 200 ms** (target `< 20 ms`)
  - Back-to-back same artist violations: **0**
  - Artist diversity (normalized Shannon entropy over 25 tracks): **>= 0.80** at `explore=0.20`
  - Rediscovery recall: at least 1 track aged `>= 14d` with `score > 0.5` surfaces in top 25 when eligible
  - Cold-start safety: returns valid non-empty list with 0 taste events and mocked candidates

### Phase 3: Session Mood Pivot + UI Surface
- Trigger automatic mood pivot after `consecutive_skips >= 3` inside a session (transient 30m session penalty + alternate seed pool).
- Add CLI `--enqueue` and minimal TUI "For You" view with 1-line reason tags.
- **Gate:**
  - Simulated 3-consecutive-skip sequence shifts top-5 next artists away from skipped artist/mood
  - 2-hour `ode` soak RSS delta with simulated taste writes: **< 2 MB**
  - Skip-rate proxy in replay simulation strictly lower than unranked `yt.radio` baseline
