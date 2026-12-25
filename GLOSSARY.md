# Ode — Glossary & Shared Language

Canonical vocabulary for humans and AI agents working on `ode`. Use these exact terms in code, PRs, issues, specs, and docs.

See also: [VISION.md](VISION.md), [ROADMAP.md](ROADMAP.md), [docs/architecture.md](docs/architecture.md).

## Core Components

| Term | Meaning | Do **not** call it |
| --- | --- | --- |
| **`ode`** | The single native Rust binary and CLI entrypoint (`ode <cmd> --json`). Bare `ode` (or `ode ui`) launches the TUI. | "the app server", "CLI wrapper" |
| **`oded`** | The wake-on-demand background daemon that owns audio playback, SQLite (`ode.db`), network clients, and the Unix socket (`ode.sock`, mode `0600`). Auto-exits when idle. | "MCP server", "background service" |
| **Studio Bento** (TUI) | The attachable `ratatui` terminal UI. Socket-only client: zero direct DB or audio ownership, `0 MB` UI overhead when detached. Built for **everyone** (mouse + keyboard). | "keyboard-first TUI", "GUI", "web view" |
| **CLI Envelope** | Standard JSON output contract: `{"ok":true,"data":{...}}` or `{"ok":false,"error":{"code":"...","message":"...","retryable":bool}}`, paired with exit codes `0..5`. | "custom JSON", "stdout text" |
| **NDJSON Event Stream** | Line-delimited JSON events emitted by `oded` (`ode events --json`): `progress`, `track_changed`, `state_changed`, `queue_updated`, `proposal_created`, `proposal_applied`, `for_you_updated`. | "websocket", "SSE" |
| **Local HTTP API** | Opt-in localhost-only HTTP/1.1 API enabled via `ODE_HTTP_PORT`, protected by a `0600` bearer token. | "public API", "MCP endpoint" |

## Playback & Queue

| Term | Meaning |
| --- | --- |
| **`AudioBackend`** | Trait behind which audio playback runs into native CoreAudio (`cpal`), with a silent `null` sink for headless tests. |
| **`opus_native`** | Primary pure-Rust WebM/Opus decoding path (no external player process). |
| **`ffmpeg` fallback** | Secondary PCM stdout pipe decoder used when native Opus isn't selected or fails. (`mpv` is intentionally excluded.) |
| **EnvelopeMeter** | 12-band atomic amplitude meter feeding `audio_bands` and `audio_active` inside the `progress` event to drive the live waveform without an FFT sidecar. |
| **Queue** | The daemon's ordered list of playable items (`queue ls`, `queue add`, `queue rm`, `queue mv`, `queue clear`). |
| **`replace_queue`** | Default behavior for `ode play <input>` and TUI track clicks: replaces the current queue instead of endlessly appending. Pass `--append` or `--queue` on CLI to append. |
| **Session Queue** | TUI state (`session_queue_active`) tracking whether the user started listening in the current session. Fresh sessions start with an empty queue and hidden right rail. |
| **Prefetch** | Resolving and attaching at most **one** upcoming track before EOF so track transitions stay gapless. Expiring stream URLs are never persisted to SQLite. |

## Sources & Authentication

| Term | Canonical ID / Rule |
| --- | --- |
| **YouTube Music** | Always use **`youtube_music`** (`YOUTUBE_MUSIC_SOURCE` / `is_youtube_music()`) in code and payloads — **never** the legacy short string `"yt"`. |
| **InnerTube** | Direct YouTube Music HTTP API client (`src/ytmusic/`) using `ureq` + `rustls`. Background workers must clone and reuse the daemon's shared client so auth, rate limiting, circuit breaker, and URL cache apply everywhere. |
| **Cookie Auth** | Optional YouTube Music session cookies loaded from `ODE_YT_COOKIES` (mode `0600` recommended). Reads are rate-limited (`<= 1 req/s` + jitter + backoff + circuit breaker). Never log or print cookie values. |
| **`yt-dlp` Resolver** | Strictly on-demand subprocess (`yt-dlp -f bestaudio -g --no-playlist`) reaped immediately after resolving a stream URL (`0 MB` idle). |
| **Spotify Public Import** | Public playlist import **only** (no Spotify login, no Premium, no Spotify playback). Tracks are matched onto YouTube Music official audio (`MUSIC_VIDEO_TYPE_ATV`) via `self.yt.search_songs`. |
| **Local Library** | Audio files scanned from local directories (`src/library/local.rs`). Symlinks are not followed and recursion is depth-capped. |

## Recommendations (*Ode For You*)

| Term | Meaning |
| --- | --- |
| **Ode For You** | Local-only recommendation engine (`src/taste/`) combining EWMA affinities, UCB1 exploration, and MMR diversity reranking. Zero cloud LLM, `< 2 MB` RAM. |
| **`taste_events` / `taste_affinities` / `taste_sessions`** | The three SQLite tables backing the v2 taste engine. (There is **no** `taste_profiles` table.) |
| **`yt_bootstrap`** | Initial recommendation seeds ingested from YouTube Music shelves. Kept separate from real user-event thresholds and never boosts affinities for unplayed tracks. |
| **Cold / Warm / Owned** | Recommendation blend modes in `taste::distill`: **Cold** (`online && local_events < 25`), **Warm** (`online && 25 <= local_events < 100`), **Owned** (`!online || local_events >= 100`). |

## Safety, Privacy & Persistence

| Term | Meaning |
| --- | --- |
| **`SafetyGate`** | Two-step confirmation gate (`src/safety.rs`) for destructive actions and remote writes (`taste.reset`, non-empty `playlist.delete`). Returns exit code **`4`** (`confirmation_required`) with a proposal token bound to the exact action and target. |
| **Proposal Token** | Single-use token issued by `SafetyGate::create_proposal` and consumed via `SafetyGate::claim_for_apply`. Bare `--confirm` without a matching token is rejected. |
| **Audit Log** | Durable record of safety-gated actions and human overrides stored in SQLite. |
| **Redaction** | `src/redact.rs` strips cookies, `SAPISIDHASH` headers, and signed `videoplayback` URLs before errors or logs are emitted. |
| **Schema Migration** | Versioned SQLite upgrades tracked via `PRAGMA user_version` in `src/library/db.rs`, with an automatic `ode.db.bak` (`0600`) backup created before migrating an existing file database. |

## Naming & Framing Rules

1. **Always say `youtube_music`**, never `"yt"` in source checks or new contracts.
2. **Position `ode` for everyone** — intuitive with both **mouse and keyboard**, never exclusively "keyboard-first".
3. **Never add or reference MCP** — `ode` is explicitly no-MCP.
4. **Never persist expiring stream URLs** — store canonical `source_url` / `video_id`.
5. **Exit codes are a public contract:** `0` ok, `1` runtime error, `2` usage/bad args, `3` auth required/expired, `4` confirmation required, `5` not found.
