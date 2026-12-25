# Ode — Repo Operating Contract (`AGENTS.md`)

Local-only, macOS-first, **agent-first music client** written in Rust.
Canonical spec: `docs/v1-spec.md`. (Supersedes `docs/scope.md` and `docs/build-plan.md`.)

## Product Philosophy (4 Pillars)
1. **Beauty / Design:** Studio Bento layout, zero sidebar clutter, hero cover art, restrained motion, crisp typography.
2. **Fun:** Joyful music discovery, live music-reactive waveform, smooth transitions, zero friction from launch to listening.
3. **Max Memory Efficiency:** Single tiny native Rust binary, strict RSS ceiling (`<= 68 MB` playing + UI open), zero sidecars, zero leaks.
4. **Max Productivity:** Intuitive with both mouse and keyboard, fast CLI JSON envelope for agents, wake-on-demand daemon, instant cold start.

## Hard Product & Technical Invariants
1. **One tiny native Rust binary** (`ode`):
   - `oded` wake-on-demand daemon (auto-starts on first CLI/API/UI call, idle auto-exit).
   - `ode <cmd> --json` CLI + Unix socket (`0600`) + NDJSON events (`ode events --json`) + opt-in localhost HTTP/1.1 API.
   - `ode` / `ode ui` attachable `ratatui` TUI (socket-only client; zero direct DB/mpv ownership).
2. **NO MCP.** Do not add `ode mcp` or any MCP server.
3. **NO `tokio`, NO Electron/WebView/Node/Python, NO FFT/DSP visualizer sidecar, NO external plugin host.** Use `std::thread` + `std::sync::mpsc` + one single-threaded reducer loop (`app.rs`).
4. **Taste subsystem (v2 amendment):** v1 shipped with no taste engine; v2 (`src/taste/mod.rs`, `docs/v2-taste-spec.md`) adds local-only EWMA + UCB1 + MMR recommendations (`taste_events`, `taste_affinities`, `taste_sessions`, no `taste_profiles` table, zero LLM/server, `< 2 MB` RAM). Destructive resets remain SafetyGate-protected (exit `4`).
5. **YouTube Music is primary** (direct InnerTube HTTP via `ureq` + `rustls`, `yt-dlp -f bestaudio -g --no-playlist` strictly on-demand and reaped immediately).
6. **Spotify is public playlist import ONLY** (no login, no Premium, no Spotify playback, no Spotify recommendations). Match onto YT Music official audio (`MUSIC_VIDEO_TYPE_ATV`).
7. **Account safety:** Cookie-auth reads are rate-limited (`<= 1 req/s` + jitter + backoff + circuit breaker) and cached in SQLite (`yt_sync_cache`). Real YT Music writes are single-action only and MUST fail with exit code `4` unless confirmed via `--propose` -> `--confirm <token>`. Never print/log cookie headers or values.
8. **Strict memory budget (hard gate every phase, measured on macOS via `ps`/`footprint`):**
   - `oded` idle <= 12 MB, playing (500-track queue) <= 18 MB
   - `mpv` audio-only (capped demuxer) <= 30-45 MB
   - `yt-dlp` idle = **0 MB** (reaped immediately)
   - `ode ui` open = +3-6 MB (0 MB detached)
   - Combined playing headless <= **60 MB**; UI open <= **68 MB**
9. **Audio engine (`opus_native` primary + `ffmpeg` fallback, see `docs/phase0/summary.md`):** On macOS 27.2.1, Homebrew `mpv 0.41.0_9` and `0.42.0_1` both fail the RSS gate (113 MB idle, +15 MB/s unbounded `Malloc Large`). Ode uses `opus_native` (`src/player/opus_native.rs`) as the primary decode path with `ffmpeg` (`src/player/ffmpeg_audio.rs`, 48 kHz stereo PCM stdout pipe, **20.1 MB RSS / 5.5 MB dirty flat**, **0 MB idle**) as fallback into native Rust `cpal` CoreAudio behind an `AudioBackend` trait (with `--ao=null`/silent test sink support). Keep `mpv` out until upstream fixes the leak; never add an FFT/visualizer sidecar.
10. **Never persist expiring stream URLs.** Store canonical `source_url` / `video_id`; resolve at play time + prefetch at most 1 track ahead; retry once on 403/playback error.
11. **Release profile:** `opt-level = "s"`, `lto = true`, `strip = true` (single binary).

## CLI Envelope & Exit Codes
- Success: `{"ok":true,"data":{...}}`
- Error: `{"ok":false,"error":{"code":"...","message":"...","retryable":bool}}`
- Global flags: `--json`, `--fields a,b,c`, `--limit <n>`, `--timeout <ms>`
- Exit codes: `0` ok, `1` runtime error, `2` usage/bad args, `3` auth required/expired, `4` confirmation required, `5` not found.

## Mandatory Boundaries
- Stay strictly inside your assigned worktree and path lease.
- Never touch your host orchestrator's `state/`, `data/`, or `config/` directories.
- Never weaken test assertions, clippy rules, or RSS gates to fake green.
- Verification commands before claiming done (once Cargo.toml exists):
  - `cargo fmt --check`
  - `cargo clippy --all-targets -- -D warnings`
  - `cargo test`
  - Measure RSS with `ps -o pid=,rss=,vsz=,command=` and `footprint <pid>` for any runtime/playback change.
- **Anti-regression wiring gate:** keep `tests/wiring_invariants.rs` green in `.githooks/pre-commit` and CI; add a new assertion whenever a feature is found unwired or an IPC param mismatches.
- **Recommendation integrity:** treat YT Music as a bootstrap/candidate source only; keep `yt_bootstrap` out of real-event thresholds and never boost affinities for unplayed cards.
