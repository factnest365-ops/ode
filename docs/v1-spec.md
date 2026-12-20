# Deck v1 — Agent-First Music Client Spec & Build Plan

> **Status:** Handoff spec for the executing agent.  
> **Scope rule:** v1 explicitly **excludes** the taste-learning engine, taste profiles, preference-rule DSL, and taste interviews (deferred to v2). Everything else below is in scope for v1.  
> **Existing repo:** `/Users/bhavy/firstmate/projects/deck` (local-only, macOS first). This spec supersedes the MCP/maximalist-plugin direction in `docs/scope.md` and `docs/build-plan.md` when adopted.

---

## 1. Product Definition

One tiny, native **Rust** binary that operates in three modes:

1. **Wake-on-demand engine (`deckd`)** — auto-starts on the first CLI, API, or UI call; owns `mpv`, YouTube Music (InnerTube), `yt-dlp`, Spotify public playlist import, SQLite state, and the safety gate; idles at ~0% CPU when paused and exits after a configurable idle timeout when no playback or UI client is attached.
2. **Agent interface (`deck <cmd> --json` + Unix socket + opt-in localhost HTTP API)** — built for AI agents to play, queue, search, browse the user's YouTube Music library, steer mood/radio playback, read lyrics/context, and import Spotify playlists. **No MCP.**
3. **Beautiful, attachable TUI (`deck` / `deck ui`)** — crisp, productive terminal UI (~3–6 MB while open, 0 MB when detached) connected over the same Unix socket. Closing it never interrupts audio; opening it lets the user watch the agent DJ live and override anything instantly.

### Core Principles
- **YouTube Music is primary** for playback, playlists, albums, artists, search, moods, lyrics, and **recommendations/radio**.
- **Spotify is import-only** — public playlist metadata matched onto YouTube Music official audio (`ATV`). No Spotify login, no Premium, no Spotify playback, no Spotify recommendations.
- **Strict minimum memory** — measured and gated at every phase.
- **Agent-first, human-controlled** — autonomous for playback/queue/browsing; confirmation-token gated for destructive or real YouTube Music account mutations. Human actions always override immediately.

---

## 2. Explicit v1 Non-Goals & v2 Deferrals

Do **not** build these in v1:
- **Taste subsystem (deferred to v2):** no taste-learning engine, no behavioral scoring/re-ranking, no `taste profile` generator, no multi-turn taste interviews, no `"never play X"` rule engine, no time-of-day weighting, no mood-to-seed learning memory. *(In v1, agents can still browse raw YT Music likes/history/playlists directly and check local playback history, and handle their own reasoning.)*
- **No MCP** (`deck mcp` is removed).
- **No Electron, Tauri, WebView, Node, or resident Python runtime.**
- **No `tokio`** (use OS threads + `mpsc` channels + one reducer loop).
- **No external plugin host / dynamic libraries.**
- **No `ffmpeg` PCM sidecar / audio-reactive DSP visualizers.**
- **No ListenBrainz / Last.fm** integrations.
- **No native GUI window** (optional pure Swift/AppKit client is v2+ only if ever needed).
- **No offline audio download library, cloud sync, podcasts, audiobooks, video, or distribution.**
- **No Windows/Linux targets** (macOS first).

---

## 3. Stack & Strict Memory Budget

### Dependencies
| Layer | Choice | Notes |
|---|---|---|
| Language/build | Rust (`opt-level = "s"`, `lto = true`, `strip = true`, `panic = "abort"` optional after testing) | Single binary `deck` containing daemon, CLI, and TUI modes. |
| Concurrency | `std::thread` + `std::sync::mpsc` | No async runtime overhead. |
| YT Music API | Direct InnerTube HTTP client (`ureq` + `rustls`, streaming/scoped JSON parse) | Fast (100–300 ms), tiny RAM; unlocks playlists, albums, artists, search, radio/automix, related, moods, lyrics, continuations. |
| Stream resolver | `yt-dlp` short-lived subprocess (`-f bestaudio -g --no-playlist`) | Handles YouTube n-sig/cipher churn without embedding JS. Reaped immediately after URL resolution. |
| Audio engine | Audio-only `mpv` subprocess via JSON IPC | Required flags: `--no-video --no-audio-display --demuxer-max-bytes=4MiB --demuxer-max-back-bytes=2MiB --cache-secs=20 --idle=yes`. |
| Storage | SQLite via `rusqlite` (bundled) | Disk-backed; paged queries. |
| UI | `ratatui` + `crossterm` + optional `ratatui-image` | Truecolor + 256 + 16 fallback; degrades gracefully over SSH. |
| Local tags | `lofty` (optional feature or small dep) | Local file/folder playback metadata. |
| OS media | `souvlaki` | macOS Now Playing + media keys (graceful no-op if unavailable). |
| Serialization | `serde` + `serde_json` | Used for IPC, API, CLI `--json`, and InnerTube parsing. |
| HTTP API (opt-in) | Minimal `tiny_http` or raw `TcpListener` on `127.0.0.1` | Off by default; bearer token required when enabled. |
| Errors/logs | `anyhow`, `thiserror`, rotating file log at `~/.local/state/deck/deck.log` | Cap log size (e.g., 5 MB). |

### Memory Targets (Hard Gates on macOS)
Measure via `ps -o rss=,vsz=,command=` and `footprint <pid>` on Apple Silicon/Intel macOS:

| Process / Mode | Steady-State RSS Target |
|---|---|
| `deckd` (idle, paused, no UI) | **≤ 12 MB** |
| `deckd` (playing, 500-track queue) | **≤ 18 MB** |
| `mpv` (audio-only, capped demuxer) | **≤ 30–45 MB** |
| `yt-dlp` (idle) | **0 MB** (must never stay resident) |
| `deck ui` (attached) | **+3–6 MB** (**0 MB** detached) |
| **Combined playing (agent-only)** | **≤ 60 MB** |
| **Combined playing (UI open)** | **≤ 68 MB** |

### Memory Rules
1. Store only compact track structs in RAM (`id`, `title`, `artist`, `album`, `duration_secs`, `source`, `source_url`). Never keep expiring stream URLs in persistence, full InnerTube JSON payloads, audio buffers, or full history tables in RAM.
2. Paginate playlists, search results, history, and radio continuations in chunks of **25–50** items.
3. Prefetch **at most 1 track ahead** (~20 s before current track EOF).
4. Artwork: disk cache at `~/.cache/deck/art` with size cap (e.g., 50 MB LRU on disk); **max 4 decoded images** in RAM LRU; skip fetching/decoding when artwork pane is hidden or running over SSH.
5. Do not spawn `ffmpeg` or keep extra sidecar daemons running.
6. Clear transient buffers immediately after InnerTube/Spotify JSON extraction.
7. Run a 2-hour soak check verifying flat RSS across radio playback, skips, playlist loads, and UI attach/detach cycles.

---

## 4. Architecture & Module Layout

```text
src/
  main.rs            Mode dispatch: `deck` / `deck ui` (TUI), `deck daemon`, `deck <cmd>` (CLI)
  config.rs          Paths (~/.config/deck, ~/.local/state/deck, ~/.cache/deck), settings, idle timeout
  daemon/
    mod.rs           Wake-on-demand startup, singleton lock, idle auto-exit, client hub
    server.rs        Unix socket (0600) JSON-RPC/NDJSON + event broadcast
    http.rs          Optional localhost-only HTTP/1.1 API (bearer token, off by default)
  app.rs             Single-threaded state reducer: AppState, Command, Event (testable without terminal/mpv)
  player/
    mod.rs           Player handle, prefetch-1 scheduler, retry-on-403, gapless/crossfade/EQ/speed/sleep
    mpv.rs           mpv spawn, capped flags, JSON IPC protocol, observed properties, clean reap
  resolve/
    mod.rs           Track resolution queue, cancellation by request id
    ytdlp.rs         On-demand `-f bestaudio -g` URL resolution, immediate reap, fallback metadata
  ytmusic/
    mod.rs           Isolated InnerTube HTTP client, rate limiter, jitter, exponential backoff
    auth.rs          Cookie file / macOS Keychain loader, redaction, safe unauth fallback
    parse.rs         Parsers for search, playlist, album, artist, mood, radio (`next`), related, lyrics
    sync.rs          Rate-limited read-only sync of likes, history, library playlists -> SQLite
    mutate.rs        Single-action gated writes (like/unlike, playlist create/add/rm)
  spotify/
    mod.rs           Public playlist URL/URI parser + metadata reader (embed/anon; optional client-creds env)
    matcher.rs       YT Music ATV matching scorer (title, artist, duration delta, anti-cover/karaoke)
  library/
    db.rs            SQLite schema, migrations, paged queries, bounded history
    local.rs         Optional local audio file/folder scan via `lofty`
  safety.rs          Proposal tokens, confirmation gate, audit log writer, undo handlers
  cli/
    mod.rs           All subcommands, `--json`, `--fields`, `--limit`, exit codes, `help --agent`
  ui/
    mod.rs           Attachable ratatui client over Unix socket (zero direct state ownership)
    theme.rs         Truecolor + 256 + 16 palettes
    views/           now_playing, queue, lyrics, browse, library, audit, help, palette
  media/
    mod.rs           Disk-first artwork cache + souvlaki Now Playing / media keys
```

### Runtime Invariants
- `app.rs` owns mutable playback/queue/session state inside `deckd`. UI and CLI are pure clients over the Unix socket.
- `player::mpv` is the sole owner of the mpv socket; track end, pause, seek, position, duration, and errors derive from mpv property events (not blind polling).
- Stream URLs expire: store only canonical `source_url` / `video_id`; resolve fresh stream URL at play time (+1 prefetch); on HTTP 403/playback error, re-resolve once before marking item failed and skipping.
- Failed/unavailable/region-locked tracks emit a structured error event and skip cleanly; they never wedge the queue or panic `deckd`.
- Every network call uses a cancellable request id; stale responses are dropped.

---

## 5. YouTube Music Auth & Account-Safety Protocol

Browser cookies allow agents to read the user's real YouTube Music likes, history, and private playlists — and optionally perform confirmed writes. To minimize throttling, session invalidation, or account flags:

1. **Read/Write Separation:**
   - **Reads (sync/browse):** Allowed via cookie auth, strictly rate-limited (default ≤ 1 req/s with random jitter, exponential backoff on `429`/`403`, circuit breaker on repeated auth errors). Cached in SQLite with TTL so agents query local SQLite rather than hammering Google.
   - **Writes (like/unlike, create/edit/delete real YT Music playlists):** **Disabled without confirmation token.** Single-action only (no bulk loops). Rate-limited and audited.
2. **Secret Hygiene:**
   - Load cookies from explicit user-configured file path (`chmod 600`) or macOS Keychain.
   - Never print cookie headers/values in logs, CLI output, errors, or API responses.
   - On invalid/expired cookies, emit a clear `auth_expired` status and degrade gracefully to unauthenticated InnerTube rather than crashing or retrying aggressively.
3. **Optional Account Isolation:**
   - Document supporting a dedicated/secondary Google account path for zero risk to a primary account.
4. **Data Scope:**
   - `deck yt sync` mirrors the user's YT Music likes, recent history, and library playlists into SQLite (`yt_sync_cache`) so agents can browse them quickly and offline/repeatedly with zero extra network load.

---

## 6. Agent Interface Specification (CLI + JSON API, Zero MCP)

### Transport
- **Primary:** Unix domain socket at `~/.local/state/deck/deck.sock` (permissions `0600`). Connecting auto-spawns `deckd` if not running (wake-on-demand).
- **Optional:** Localhost HTTP/1.1 API (`127.0.0.1:<port>`, bearer token in `~/.config/deck/api.token`, **off by default**). Same JSON request/response shapes as Unix socket.
- **Event stream:** `deck events --json` (and `GET /events` NDJSON) emits live events (`track_changed`, `state_changed`, `queue_updated`, `progress`, `error`, `human_override`, `proposal_created`, `proposal_applied`, `sync_complete`) so agents don't poll.

### Output & Ergonomics
- Global flags on CLI commands: `--json`, `--fields a,b,c`, `--limit <n>`, `--timeout <ms>`.
- Consistent envelope:
  - Success: `{"ok":true,"data":{...}}`
  - Error: `{"ok":false,"error":{"code":"...","message":"...","retryable":bool}}`
- Exit codes: `0` ok, `1` runtime error, `2` usage/bad args, `3` auth required/expired, `4` confirmation required, `5` not found.
- `deck help --agent` emits a compact machine-readable command schema (flags, args, return shapes) so any AI agent can discover the entire API in one call.

### Command Surface (v1)

```text
# Lifecycle & discovery
deck daemon [start|stop|status|pid]
deck ui                                 # Attach beautiful TUI (same as bare `deck`)
deck status --json                      # Current track, state, pos, dur, vol, eq, mode, active seed/mood, pending proposals, rss_kb
deck events --json                      # NDJSON event stream
deck help --agent                       # Compact machine-readable CLI reference

# Playback & audio (autonomous)
deck play [<url|video_id|query|path>]   # Play immediately (or resume if omitted)
deck pause | resume | toggle | stop
deck next | prev | seek <sec|+10|-10>
deck volume <0-100|+5|-5>
deck speed <0.5-2.0>
deck eq <preset|off|list>               # Presets applied via mpv af=
deck normalize <on|off>                 # Loudness normalization via mpv
deck crossfade <0-12>                   # Crossfade seconds (0 = gapless)
deck sleep <minutes|off>

# Unified queue (autonomous)
deck queue ls [--limit 50] --json
deck queue add <url|id|query|path> [--next]
deck queue rm <index|item_id>
deck queue mv <from> <to>
deck queue clear [--played]
deck queue shuffle <on|off|toggle>
deck queue repeat <off|one|all>
deck queue save <name>                  # Save current queue as local SQLite playlist

# YouTube Music browsing, search, radio & mood (primary — zero Spotify recs)
deck search "<query>" [--type song|album|artist|playlist|all] [--limit 20] --json
deck browse playlist <id|url> [--page-token <tok>] --json
deck browse album <id|url> --json
deck browse artist <id|url> --json
deck browse moods [--category <id>] --json
deck radio [<id|url|current>] [--append|--replace] [--count 25]
deck related [<id|url|current>] [--limit 20] --json
deck mood "<vibe>" [--seed <id>] [--count 25]   # v1: direct YT Music mood shelf/search/radio seed (no learned taste DB)
deck lyrics [<id|current>] [--synced] --json
deck context [<id|current>] --json      # Track metadata, source, radio seed/origin, local play count
deck history [--limit 50] --json

# Local playlists (SQLite — autonomous)
deck playlist ls --json
deck playlist show <id|name> [--limit 50] --json
deck playlist create <name>
deck playlist add <playlist> <id|url|query>
deck playlist rm-item <playlist> <index>
deck playlist rename <playlist> <new_name>
deck playlist delete <playlist>         # Requires --confirm <token> if non-empty, or undoable

# Spotify public playlist import (metadata only -> YT Music ATV)
deck import spotify <url|uri> [--save-as <name>] [--auto-accept] --json
# Returns: { matched: [...], low_confidence: [...], unmatched: [...], playlist_id? }

# Real YouTube Music account (cookie-auth, safety-gated)
deck yt status --json                   # Auth state (never prints secrets), last sync time, rate-limit state
deck yt sync [--scope likes|history|playlists|all]
deck yt likes [--limit 50] --json       # Reads SQLite mirror (fast, zero network unless --refresh)
deck yt history [--limit 50] --json     # Reads SQLite mirror
deck yt playlists [--limit 50] --json   # Reads SQLite mirror
deck yt like <video_id> --propose --json
deck yt unlike <video_id> --propose --json
deck yt playlist create "<title>" [--desc "..."] --propose --json
deck yt playlist add <playlist_id> <video_id> --propose --json
deck yt playlist rm <playlist_id> <set_video_id> --propose --json
deck yt apply --confirm <token> --json
deck yt reject <token> --json

# Proposals, audit & undo
deck proposals ls --json
deck audit [--limit 50] --json
deck undo [--last|<audit_id>] --json
```

---

## 7. SQLite Schema (v1)

Disk-backed at `~/.local/state/deck/deck.db` (WAL mode, capped page cache):

- `tracks`: `id TEXT PRIMARY KEY` (canonical e.g. `yt:<videoId>` or `local:<hash>`), `source TEXT`, `source_id TEXT`, `source_url TEXT`, `title TEXT`, `artist TEXT`, `album TEXT`, `duration_secs INT`, `artwork_url TEXT`, `music_video_type TEXT`, `updated_at INT`.
- `queue_items`: `item_id INTEGER PRIMARY KEY`, `pos INT`, `track_id TEXT`, `origin TEXT` (`human`|`agent`|`radio`|`playlist`|`spotify_import`), `origin_detail TEXT` (e.g. seed ID or mood string), `added_at INT`.
- `queue_state`: single row (`current_item_id`, `position_secs`, `repeat_mode`, `shuffle`, `volume`, `speed`, `eq_preset`, `normalize`, `crossfade_secs`, `active_radio_seed`, `active_mood`).
- `playlists`: `id INTEGER PRIMARY KEY`, `name TEXT UNIQUE`, `source TEXT` (`local`|`spotify_import`|`yt_import`), `source_url TEXT`, `created_at INT`, `updated_at INT`.
- `playlist_items`: `playlist_id INT`, `pos INT`, `track_id TEXT`.
- `history`: `id INTEGER PRIMARY KEY`, `track_id TEXT`, `started_at INT`, `ended_at INT`, `completion_ratio REAL`, `skipped INT`, `actor TEXT` (`human`|`agent`).
- `yt_sync_cache`: `kind TEXT` (`like`|`history`|`playlist`|`playlist_item`), `scope_id TEXT`, `pos INT`, `track_id TEXT`, `payload_min TEXT`, `synced_at INT`.
- `lyrics_cache`: `track_id TEXT PRIMARY KEY`, `synced_lrc TEXT`, `plain_text TEXT`, `fetched_at INT`.
- `proposals`: `token TEXT PRIMARY KEY`, `action TEXT`, `target_json TEXT`, `reason TEXT`, `status TEXT` (`pending`|`applied`|`rejected`|`expired`), `created_at INT`, `expires_at INT`, `result_json TEXT`.
- `audit_log`: `id INTEGER PRIMARY KEY`, `ts INT`, `actor TEXT` (`human`|`agent:<name>`|`daemon`), `action TEXT`, `params_min TEXT`, `undo_payload TEXT`, `result TEXT`.
- `settings`: `key TEXT PRIMARY KEY`, `value TEXT`.

*(No `taste_*` tables in v1.)*

---

## 8. Beautiful, Productive Attachable TUI (`deck` / `deck ui`)

Renders purely from Unix socket state + NDJSON events (no direct DB/mpv ownership).

- **Responsive layout** (clean at `80×24`, richer at `120×40+`):
  - **Now Playing panel:** optional downscaled artwork (`ratatui-image` with halfblock/off fallback over SSH), title/artist/album, smooth progress bar, codec/source/volume/EQ/speed badges, and one-line **context/origin note** (e.g., `radio from "X" · mood: late night focus · via agent`).
  - **Queue pane:** distinct badges for human / agent / radio / playlist picks; reorder, remove, jump, play next, clear played.
  - **Toggleable drawer/tabs:**
    - `Lyrics` (synced highlight following mpv position; plain fallback),
    - `Search & Browse` (YT Music songs/albums/artists/playlists/moods + Spotify URL import),
    - `Library` (local playlists + synced YT Music likes/history/playlists mirror),
    - `Activity` (live agent audit log + `u` to undo last action).
  - **Approval banner:** appears only when a real YT Music write proposal is pending (`y` approve / `n` reject / `v` inspect).
  - **Command palette (`:` or `Ctrl+P`):** fuzzy access to playback, moods, playlists, EQ, sleep timer, Spotify import, and theme switch.
- **Themes:** at least 3 built-in (dark refined default, high-contrast light, terminal-native), truecolor + 256 + 16 fallbacks.
- **Human always wins:** manual skip, pause, stop, seek, or queue edit immediately preempts the agent and emits a `human_override` event.
- **Zero wasted work:** when terminal isn't attached, `deckd` sends no UI frames and decodes no artwork.

---

## 9. Phased Execution Plan

### Phase 0 — Feasibility, Safety & Memory Spike (throwaway scripts, no product code)
1. Verify InnerTube unauthenticated **and** cookie-authenticated responses: `search`, `browse` (playlist, album, artist, moods, library), `next` (radio/automix, related, lyrics), and continuation tokens.
2. Verify `yt-dlp -f bestaudio -g --no-playlist` latency and peak RSS; confirm clean immediate reap.
3. Verify audio-only `mpv` IPC with capped demuxer flags; measure steady-state RSS, seek, pause, gapless EOF transitions, EQ filter, and loudness normalization.
4. Verify Spotify public playlist reader (embed/anonymous JSON first, optional client-credentials env fallback) + YT Music `ATV` matching accuracy on a 20-track playlist.
5. Record baseline go/no-go doc + measured RSS table.

**Gate:** Go/no-go for every external dependency with real macOS RSS numbers.

### Phase 1 — Wake-on-Demand Daemon, Playback & Agent CLI Spine
1. Cargo workspace/single binary (`deckd` + `deck` CLI), `app.rs` reducer, Unix socket (`0600`) with auto-spawn & idle shutdown timer.
2. `player::mpv` owner with strict memory caps + `resolve::ytdlp` on-demand resolver (1-track prefetch + retry-once on 403).
3. SQLite migrations + queue/playback persistence (restores paused on relaunch).
4. Core CLI (`daemon`, `status`, `events`, `help --agent`, `play/pause/resume/toggle/stop/next/prev/seek/volume/speed/eq/normalize/crossfade/sleep`, `queue *`, `history`).
5. Integration test with generated silent audio fixture + fake-mpv contract tests.

**Gate:** Cold `deck play <url> --json` wakes `deckd`, plays audio, streams `deck events --json`, exits `yt-dlp` (0 MB idle), combined RSS **≤ 60 MB**.

### Phase 2 — Full YouTube Music Engine & Safe Cookie Sync
1. Isolated `src/ytmusic/` client with rate limiter, jitter, exponential backoff, circuit breaker.
2. Search (`song|album|artist|playlist|all`), browse (`playlist`, `album`, `artist`, `moods`), paginated continuations.
3. YT Music **radio/automix** (`next`), **related** (`browse`), **mood** (`deck mood` mapping directly to mood shelves/search/radio seeds), **lyrics** (synced/plain + SQLite cache), **context**.
4. Cookie/Keychain loader (redacted everywhere, unauth fallback) + rate-limited `deck yt sync` into `yt_sync_cache` + `deck yt likes|history|playlists`.
5. Local SQLite playlists CRUD + recorded JSON fixture tests.

**Gate:** 100-track YT Music playlist expands in <3 s without spawning `yt-dlp` for metadata; `deck radio` plays continuously with no immediate repeats; lyrics/search/browse/sync all work safely with redacted secrets.

### Phase 3 — Spotify Public Playlist Import (Metadata Only)
1. Parse `open.spotify.com/playlist/...` and `spotify:playlist:...` without login or Premium.
2. Match `(title, artist, album, duration)` via InnerTube search:
   - Score token similarity + duration delta (≤ 5 s strongly preferred).
   - Strongly prefer official audio (`MUSIC_VIDEO_TYPE_ATV`) over live/cover/karaoke/extended versions.
3. Structured output: `matched`, `low_confidence`, `unmatched`; optional `--save-as` and `--auto-accept`.
4. Confirm zero Spotify playback and zero Spotify recommendations.

**Gate:** Public Spotify playlist imports to playable YT Music playlist without login; radio from an imported track uses YT Music exclusively.

### Phase 4 — Proposal Gate, Audit/Undo, HTTP API & Media Keys
1. Confirmation-token gate (`--propose` -> `deck yt apply --confirm <token>` / `reject`) for all real YT Music mutations (like/unlike, create/add/rm playlist) and non-empty playlist deletes.
2. Complete `audit_log` + `deck undo` for queue/playlist/playback mutations.
3. Opt-in `127.0.0.1` HTTP/1.1 API with bearer token (off by default).
4. Optional local file/folder scan (`lofty`) + macOS Now Playing / media keys (`souvlaki`).

**Gate:** Automated mutation without `--confirm` fails with exit code `4` and creates a pending proposal; applying with valid token executes once and audits cleanly; `deck undo` reverses local mutations.

### Phase 5 — Beautiful Attachable TUI (`deck` / `deck ui`)
1. Socket-only TUI client (`ratatui` + `crossterm`): Now Playing, Queue, Lyrics, Search & Browse, Library (incl. synced YT Music mirror), Activity/Audit, Approval Banner, Command Palette.
2. Disk-first artwork cache (`ratatui-image`, max 4 decoded in RAM, SSH fallback).
3. Themes (dark refined, light high-contrast, terminal-native; truecolor/256/16 fallback).
4. Verify human override emits `human_override` and detaching leaves `deckd` playing at 0 MB UI overhead.

**Gate:** Visual pass at `80×24`, `120×40`, `200×60`; combined RSS playing with UI open **≤ 68 MB**; attach/detach cycles leak 0 MB.

### Phase 6 — Soak Testing, Hardening & Packaging
1. **2-hour memory soak test:** continuous radio, skips, playlist loads, lyrics, artwork toggle, UI attach/detach, idle auto-exit. Confirm flat RSS.
2. Contract & unit test suite green (reducer, InnerTube fixtures, fake mpv, Spotify matcher, CLI JSON envelope & exit codes, proposal/audit/undo, secret redaction).
3. Release build check (`opt-level = "s"`, `lto = true`, `strip = true`), clear missing-binary errors for `mpv`/`yt-dlp`, `deck help --agent` + concise `docs/agent-guide.md`.

---

## 10. Key Risks & Mitigations
| Risk | Mitigation |
|---|---|
| InnerTube schema drift | Isolate in `src/ytmusic/parse.rs` with recorded fixtures; fallback to `yt-dlp` metadata for broken endpoints. |
| Cookie throttling / account flags | Read-only cached sync, ≤1 req/s + jitter + backoff + circuit breaker, single-action confirmed writes only, never bulk mutate, document optional secondary account. |
| Expiring stream URLs | Never persist them; resolve at play time + prefetch 1; auto re-resolve once on 403/playback failure. |
| Spotify public endpoint breakage | Decoupled optional importer; clear structured error without affecting YT Music core. |
| Memory creep | Hard RSS gate every phase; no `tokio`, no `ffmpeg`, no plugins, capped `mpv` demuxer, bounded artwork LRU, 2-hour soak test. |
| Unwanted agent writes | Confirmation token required for real YT Music mutations, full audit log, `deck undo`, human override always wins. |

---

## 11. Acceptance Checklist (v1 Done)
- [ ] Cold `deck play <yt-music-url> --json` wakes `deckd` and starts audio.
- [ ] 100-track YT Music playlist loads in <3 s via InnerTube; `yt-dlp` stays at 0 MB idle.
- [ ] `deck radio`, `deck related`, `deck mood`, `deck lyrics`, `deck context` all work from YouTube Music (zero Spotify recommendations).
- [ ] `deck yt sync` safely mirrors likes/history/playlists to SQLite with secrets redacted and rate limits enforced.
- [ ] `deck yt like/playlist --propose` refuses unconfirmed execution (exit `4`) and executes once on `--confirm <token>`.
- [ ] Public Spotify playlist imports without login/Premium and matches onto YT Music `ATV` tracks.
- [ ] `deck` / `deck ui` attaches cleanly, looks polished down to `80×24`, detaches with zero audio interruption.
- [ ] RSS stays **≤ 60 MB** headless / **≤ 68 MB** with UI open across a 2-hour soak test.
- [ ] Zero MCP code, zero taste-engine code.
