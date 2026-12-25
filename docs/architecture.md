# Ode Architecture

Single native Rust binary (`ode`, release target ~4.9 MB) for local-only, macOS-first music playback with an agent-first CLI and a Studio Bento Max TUI in native Ghostty.

Canonical requirements: [AGENTS.md](../AGENTS.md)
Current UX spec: [docs/superpowers/specs/2026-12-24-studio-bento-max-design.md](superpowers/specs/2026-12-24-studio-bento-max-design.md)

## System overview

```mermaid
flowchart TD
    User["User (Ghostty / Herdr)"] --> TUI["Studio Bento TUI (src/ui/)"]
    Agent["Agent / Script"] --> CLI["ode <cmd> --json (src/cli/)"]

    TUI -- "Unix socket (0600) + NDJSON events" --> Daemon["oded daemon (src/daemon/server.rs)"]
    CLI -- "Unix socket (0600) / HTTP opt-in" --> Daemon

    Daemon --> App["Reducer state (src/app.rs)"]
    Daemon --> Safety["SafetyGate (src/safety.rs)"]
    Daemon --> DB["SQLite store (src/library/db.rs)"]
    Daemon --> Audio["AudioBackend (src/player/)"]
    Daemon --> YT["InnerTube client (src/ytmusic/)"]
    Daemon --> Taste["Local taste engine (src/taste/)"]
    Daemon --> Resolve["yt-dlp on-demand (src/resolve/)"]
    Daemon --> Spotify["Spotify public import (src/spotify/)"]

    Audio --> Opus["opus_native (primary)"]
    Audio --> Ffmpeg["ffmpeg PCM fallback"]
    Audio --> Envelope["EnvelopeMeter (12-band atomics)"]
    Envelope -. "audio_bands (0 alloc, 0 sidecar)" .-> TUI

    YT --> Home["home.rs (FEmusic_home)"]
    YT --> Explore["explore.rs (FEmusic_explore)"]
    YT --> Sync["sync.rs (yt_sync_cache)"]
    YT -- "bootstrap + candidates" --> Taste
    Taste --> Distill["distill.rs (Cold / Warm / Owned)"]
```

## Module map

| Module | Owns | Key invariants |
| --- | --- | --- |
| `src/cli/` | Agent CLI envelope (`--json`, `--fields`, `--limit`), exit codes `0..5` | No MCP server. Consistent JSON error shape. |
| `src/daemon/server.rs` | `oded` wake-on-demand daemon, Unix socket (`0600`), NDJSON event stream, RPC dispatch | Idle auto-exit; known refactor debt (currently ~3.6k lines, target split by domain). |
| `src/daemon/http.rs` | Opt-in localhost HTTP/1.1 API | Bound to localhost only. |
| `src/app.rs` | Core playback & queue state transitions | Single-threaded reducer logic; stale EOF guards. |
| `src/player/` | `AudioBackend` trait, `opus_native` primary, `ffmpeg` fallback, LRU `audio_cache`, atomic `envelope.rs` | Pre-allocated scratch buffer (short mutex in callback, no resize in steady state); zero FFT sidecar. |
| `src/resolve/` | On-demand `yt-dlp` stream resolution | Reaped immediately (0 MB idle); never persist expiring URLs. |
| `src/ytmusic/` | Direct InnerTube HTTP (`ureq` + `rustls`), `home.rs`, `explore.rs`, `sync.rs`, `mutate.rs`, `url_cache.rs` | Cookie reads rate-limited (`<= 1 req/s` + jitter + backoff); writes require `--confirm` (exit `4`). |
| `src/spotify/` | Public playlist import & YT Music matcher | No Spotify login, playback, or recommendations. |
| `src/taste/` | Pure-Rust EWMA + UCB1 + MMR engine + `distill.rs` YT Music bootstrap handoff | Zero LLM/server, `< 2 MB` RAM, bounded `taste_events` (`<= 20k`). |
| `src/library/` | SQLite schema, local library scanner, sync cache | Single DB owner (`oded`). |
| `src/safety.rs` & `src/redact.rs` | Confirmation tokens (`--propose` -> `--confirm`), cookie/secret redaction | Never print/log cookie headers or values. |
| `src/ui/` | Socket-only `ratatui` client: `art_grid.rs`, `fx.rs`, `kitty_art.rs`, `state.rs`, `hit.rs`, `views/{home,now_playing,footer}.rs` | Zero sidebar art; inline left-side card thumbnails; 60%+ hero cover; empty fresh session queue; `d=I` VRAM eviction. |

## Data flow: recommendations & session queue

1. Fresh `ode` TUI session launches with `session_queue_active = false` and no right queue rail.
2. `ytmusic::home` (`FEmusic_home`) and `ytmusic::explore` (`FEmusic_explore`) provide shelves and candidate pools.
3. `taste::distill` records bootstrap signals into `taste_events` / `taste_affinities` and chooses the active mode:
   - `Cold` (`online && local_events < 25`): YT Music shelf order leads.
   - `Warm` (`online && 25 <= local_events < 100`): blended ranking.
   - `Owned` (`!online || local_events >= 100`): Ode local algorithm leads ranking and diversity.
4. Clicking any track sets `session_queue_active = true`, opens the Now Playing hero view (`>= 60%` cover area), and seeds the right-hand queue from that track's radio/next pool.

## Verification & quality gates

- Local pre-commit hook: `.githooks/pre-commit` (`cargo fmt --check` + `cargo clippy --all-targets -- -D warnings`). Enable with `git config core.hooksPath .githooks`.
- CI: `.github/workflows/ci.yml` runs `fmt`, `clippy -D warnings`, `cargo test`, and `cargo build --release` on `macos-latest`.
- Release: `.github/workflows/release.yml` packages and checksums tagged `v*` macOS binaries.
- Memory gate: measure with `ps` / `footprint` on macOS (`<= 68 MB` combined playing + UI open).
