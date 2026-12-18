# Deck - build plan

Plan only. No product code until approved.

## Target

Personal TUI music client for macOS, Rust single binary, local-only. Plays YouTube Music, SoundCloud, Bandcamp, local files, and any yt-dlp-supported URL from one queue, with a maximalist plugin-driven workspace, a smart player that explains its picks, and an agent-readable control surface. Full scope, kill list, and done-line are in [scope.md](scope.md).

## Stack and dependencies

- Rust 1.98 (installed), single binary `deck`.
- TUI: `ratatui` + `crossterm`, custom floating window manager, mouse + keyboard.
- Audio: `mpv` subprocess (0.41.0 installed) controlled over a JSON IPC Unix socket.
- Resolver: `yt-dlp` subprocess (2026.10.26 installed) for metadata (`-J`), stream URLs (`-g`), and playlist expansion (`--flat-playlist -J`).
- Storage: SQLite via `rusqlite` (bundled) for history, playlists, layout, settings, plugin state, control audit.
- Local tags: `lofty`.
- HTTP: `reqwest` blocking client with rustls (ListenBrainz, optional Last.fm, Spotify public playlist import).
- Artwork: `ratatui-image` (kitty/iterm/sixel with halfblock fallback).
- Plugins: `serde` + `serde_json` + `toml` for manifests and the process protocol. No native dynamic library loading in v1.
- Control surface: `std::os::unix::net::UnixListener` for the local socket; hand-rolled MCP JSON-RPC over stdio with `serde_json`.
- Visualizer data: Phase 0 spike compares an `ffmpeg` PCM sidecar for FFT against a beat-grid/procedural fallback. Do not block the player on visualizer data.
- OS media integration (Phase 5): `souvlaki` for macOS Now Playing and media keys.
- Errors/logging: `anyhow`, `thiserror`; debug log at `~/.local/state/deck/deck.log`.
- No async runtime unless a concrete need appears: threads + `mpsc` channels, one event loop owning app state.

## Architecture

```
src/
  main.rs            arg parsing (optional URL/path), config load, event loop start
  app.rs             App state, Command enum, Event enum, reducer
  input.rs           key + mouse mapping to actions, command palette
  tui/
    mod.rs           draw loop, terminal init/restore, panic hook
    wm.rs            floating window manager: z-order, drag, resize, snap, focus
    layout.rs        serialize/restore window geometry
    theme.rs         theme engine, truecolor + 256 + 16 fallbacks
    widgets/         now_playing, queue, library, search, status, help, explain
  player/
    mod.rs           Player handle, position ticks, volume, repeat/shuffle
    mpv.rs           spawn mpv, JSON IPC line protocol, observed properties
    levels.rs        optional PCM sidecar -> FFT bands, degraded when unavailable
  resolve/
    mod.rs           ResolveRequest/ResolvedTrack, job worker pool, cancellation
    ytdlp.rs         metadata, stream URL, playlist expansion, search
    spotify.rs       public playlist read + track matching
  library/
    mod.rs           playlists, folders, scan, metadata normalization
    db.rs            SQLite migrations + queries
  smart/
    mod.rs           radio engine, candidate scoring, no-repeat filter, explanations
    listenbrainz.rs  similar artists/recordings client
    local.rs         co-play graph from history and skips
    ytmusic.rs       unauthenticated InnerTube radio experiment
  plugin/
    mod.rs           Plugin trait, registry, lifecycle, capabilities
    manifest.rs      plugin.toml parsing and validation
    host.rs          external process host: JSON lines, frame budget, restart policy
    builtin/         spectrum, oscilloscope, particles, themes, panel examples
  control/
    mod.rs           Unix socket JSON API, auth, read-only default, audit log
    mcp.rs           MCP stdio server, tool schema, resources
    events.rs        live event stream for agents
  media/
    mod.rs           artwork fetch/cache, now playing, media keys (later)
  config.rs          paths, settings, keybindings, enabled plugins
```

Rules:

- `app.rs` holds all mutable UI/queue state; widgets only render. Background workers send `Event`s back; no locks shared with the render thread.
- `player` is the only owner of the mpv socket. Track end, pause, position, duration, and errors come from mpv property events, not polls.
- Stream URLs expire. Store the canonical source URL in the queue; resolve to a fresh stream URL at play time and cache briefly. Never persist a stream URL as identity.
- Every resolve/network call is a cancellable job with a request id; stale results are dropped.
- A failed track shows an actionable one-line error and skips; it never panics or wedges the queue.
- All state mutations go through `Command` -> reducer -> persistence/effects so tests can drive the app without a terminal.
- A plugin runs out of process. A crash, hang, or frame-budget violation disables that plugin and leaves playback untouched.
- Control is read-only unless the captain explicitly enables it. Every mutation is audited with caller, action, and timestamp.

## Core data model

- `Track`: id (stable hash of source + source_id/url), title, artist, album, duration, artwork_url, source (`Local`, `YouTube`, `YouTubeMusic`, `SoundCloud`, `Bandcamp`, `SpotifyImport`, `Other`), source_url, local_path, stream_url (transient), source_id.
- `Queue`: ordered `Vec<QueueItem>` plus cursor, repeat mode, shuffle order, history stack.
- `SmartScore`: track_id, total, factors (`like`, `skip`, `completion`, `recency`, `seed_similarity`, `source_diversity`, `listenbrainz`, `co_play`), explanation text.
- `PluginManifest`: id, name, version, kind, executable, capabilities, panes, commands, settings schema.
- `PluginState`: id, enabled, last_error, restart_count, last_frame_ms.
- SQLite tables: `tracks`, `playlists`, `playlist_items`, `history` (track_id, started_at, ended_at, source, completion_ratio, skipped), `settings`, `layout` (window id, x, y, w, h, visible, z), `artwork_cache`, `plugin_state`, `control_audit`.
- Layout, queue/position, enabled plugins, and plugin pane geometry persist on change and clean shutdown; restore on launch but start paused.

## Phases and tasks

### Phase 0 - Feasibility spike (research, throwaway scripts only)

Goal: retire technical unknowns before product code.

1. mpv IPC: spawn mpv with `--input-ipc-server`, load a local file, observe properties, seek/pause/quit.
2. yt-dlp: confirm metadata, stream URL resolution, playlist expansion for YouTube Music, SoundCloud, Bandcamp.
3. Radio sources: probe ListenBrainz similar-artists/recordings and YT Music unauthenticated radio for response shape and match rate.
4. Spotify public playlist read without user login; verify track matching through yt-dlp search.
5. ratatui floating window prototype: drag, resize, z-order, mouse capture, layout persistence.
6. Plugin process protocol: write one external plugin that speaks newline JSON, render a pane, survive a kill, and measure frame budget.
7. Visualizer data: test an `ffmpeg` PCM sidecar for FFT bands; if too heavy or fragile, define the procedural/beat-grid fallback.
8. Control surface: test a Unix socket JSON request and a minimal MCP `initialize` + `tools/list` + `tools/call` exchange.
9. Prior-art check: confirm no existing TUI already covers these three features.

Done: short written go/no-go per item with exact commands, outputs, and fallback for any no-go. No product code retained.

### Phase 1 - Walking skeleton

Goal: play a local file and any yt-dlp URL in a minimal TUI; expose read-only state; quit and restore.

Tasks:

1. Cargo project, modules, config paths, error/log setup.
2. `resolve::ytdlp`: URL detection, metadata fetch, stream URL fetch, playlist flat expansion; unit tests with recorded JSON fixtures.
3. `player::mpv`: spawn/lifecycle, JSON IPC write/read, property events, error mapping, local-file and URL play; fake-mpv integration test.
4. Minimal UI: Now Playing line, Queue list, Status/error line, key help overlay; keys: space, n/p, arrows, enter, +/- volume, q.
5. Queue reducer: add URL/path, play/pause, next/prev, seek, remove, error skip.
6. SQLite bootstrap: migrations, settings, queue + current track persistence on change; restore paused on launch.
7. Control socket read-only: `deck ctl status --json`, `deck ctl queue --json`, `deck ctl plugins --json`; no mutation yet.
8. Plugin registry skeleton: load manifests, validate capabilities, expose enabled/disabled state, no external panes yet.
9. Integration test with generated silent audio fixture through real mpv; verify progress, quit, and read-only status.

Done: test sentences 2, 5 (read-only half), and 7 pass from the terminal. `deck <url>` starts playing with correct metadata in the queue, `deck ctl status --json` answers while playing, and relaunch restores queue and position.

### Phase 2 - Maximalist shell

Goal: the floating, plugin-driven workspace that makes Deck distinct.

Tasks:

1. Window manager: rectangles, z-order, focus, drag by title bar, resize by corner/edge, min size, snap to edges, close/reopen, tiled fallback key.
2. Mouse capture and hit testing; keyboard equivalents for every mouse action.
3. Layout persistence per window id; restore and clamp to current terminal size; reset-layout command.
4. Theme engine with at least three built-in themes (dark maximalist, light high-contrast, terminal-native), truecolor + 256 + 16 fallbacks.
5. Now Playing window with progress, volume, source badge, artwork via ratatui-image with fallback; Queue window with reorder and highlight; Info/Help window.
6. Plugin pane host: external process lifecycle, manifest panes, capability enforcement, crash isolation, enable/disable from the UI.
7. Built-in visualizer plugins: spectrum bars, oscilloscope, particle field. Each has a no-graphics/no-truecolor fallback.
8. Command palette: fuzzy commands, plugin commands, keybinding hints, recent actions.
9. Motion and timing: focus transitions, pane open/close, progress easing, reduced-motion setting.
10. Snapshot/geometry unit tests for drag, resize, snap, z-order; visual manual pass at common terminal sizes.

Done: test sentences 3 and 5 pass across a quit/relaunch cycle, including mouse drag, resize, plugin enable/disable, and visualizer fallback.

### Phase 3 - Playlists, search, unified queue

Goal: everything lands in one queue with correct metadata.

Tasks:

1. YouTube Music playlist URL expansion into queue (bounded concurrency, per-item error rows, progress count); test sentence 1.
2. Local folder scan with `lofty` tags and filename fallback; drag/paste path or `deck <folder>`.
3. SoundCloud set/track and Bandcamp album/track URL handling; metadata normalization and dedupe by source id.
4. Unified queue operations: add next/last, reorder, shuffle, repeat one/all/off, clear played, history.
5. Search across sources (yt-dlp `ytsearch` + local index) with a Search window; add result to queue/play next.
6. Playlists in SQLite: save/load/rename/delete, import playlist URLs.
7. Optional Spotify public playlist import: client-credentials or anonymous public endpoint, match each track to top yt-dlp result, show unmatched rows for approval; no login or Premium.

Done: test sentences 1 and 2 pass; a 50-track playlist reaches ready state within 10 seconds and starts playback with no browser step.

### Phase 4 - Smart player

Goal: keep playing similar music across sources, learn from behavior, and explain every pick.

Tasks:

1. History recording with start/end timestamps, completion ratio, and skip detection.
2. Local co-play graph: score candidates from recent history, playlist co-occurrence, likes, and skips.
3. ListenBrainz client: similar artists/recordings lookup, rate-limit handling, caching; no account required.
4. Resolver bridge: candidate (title/artist) -> playable stream via yt-dlp search with confidence threshold and source diversity; reject low-confidence matches.
5. Scoring engine: weighted factors, no-repeat last 20, source diversity, time-of-day, queue top-up threshold.
6. Explanation generator: top factors in plain language for `deck explain` and the "why this track" panel.
7. Radio engine: seed track, candidate scoring, queue top-up, minimum two sources over a session.
8. YT Music radio experiment via unauthenticated InnerTube; feature-flagged, does not block startup or playback when it fails.
9. Command: `r` on any track or `deck radio <url>` to seed; UI indicator for radio-added rows.

Done: test sentence 4 passes: radio runs an hour with no config edits and no repeat in the last 20, drawing from at least two sources, and `deck explain` gives a useful reason.

### Phase 5 - Agent surface and polish

Goal: meet the done-line end to end.

Tasks:

1. Control mutation mode: `--allow-control` or config flag, per-action authorization, audit log, clear read-only errors.
2. MCP server: `initialize`, `tools/list`, `tools/call`; tools `deck_status`, `deck_queue`, `deck_history`, `deck_plugins`, `deck_explain`, `deck_play`, `deck_pause`, `deck_next`, `deck_seek`.
3. Event stream: `deck events --json` for state changes, track changes, errors, and plugin health.
4. macOS Now Playing + media keys via souvlaki; graceful no-op on failure.
5. Gapless playback and optional crossfade through mpv; verify track transitions.
6. Optional Last.fm scrobbling only when a free API key is supplied; ListenBrainz scrobbling optional.
7. Performance: startup under 500 ms to usable UI, no blocking on artwork, bounded memory under a 500-track queue, visualizer frame budget under 16 ms.
8. Packaging: `cargo install --path .` and Homebrew formula or tap; single binary check on a clean macOS account with mpv and yt-dlp present; clear error if either is missing.
9. Full acceptance run of every test sentence in scope.md on a fresh config.

Done: scope.md done-line passes without editing a config file or running a CLI command during use; an agent can read state and, with control enabled, pause and resume playback with an audit trail.

## Dependencies and risks

| Risk | Impact | Mitigation |
|---|---|---|
| yt-dlp changes or breaks a source | Playback/search fails for that source | Pin minimum version; surface yt-dlp stderr in status line; update resolver without touching core; per-source fallback |
| YouTube stream URLs expire | Mid-session playback failure | Re-resolve canonical URL on error and resume queue item once |
| mpv JSON IPC event ordering | Stuck or duplicate track end | Event protocol tests against fake mpv + small real-mpv integration suite; generation ids on tracks |
| ListenBrainz sparse matches | Radio stalls or repeats | Combine local co-play graph, multiple candidate pools, minimum 2-source guarantee; cache lookups |
| Spotify public playlist access limited | Optional import fails | Keep optional; clear error; anonymous public read first, credentials env fallback |
| Floating window manager complexity | Layout regressions | Pure geometry functions with unit tests; keyboard path as first-class; snapshot tests |
| External plugin crashes or hangs | UI stalls or data loss | Out-of-process host, frame budget, restart limit, disable on repeated failure, playback unaffected |
| Visualizer FFT sidecar is too heavy | Audio or UI stutter | Phase 0 spike; make FFT optional; procedural/beat-grid fallback; frame budget |
| Control surface is abused by a local process | Unwanted playback changes | Read-only default, explicit `--allow-control`, local socket permissions, audit log |
| MCP implementation drifts from spec | Agents cannot connect | Phase 0 handshake spike; keep tool schema small; contract tests against a real client |
| Smart player picks low-quality matches | Bad radio | Confidence threshold, source diversity, skip feedback, explanation panel, easy undo |

## Test strategy

- Unit: queue reducer, window geometry, DB migrations/queries, candidate scoring, URL classification, metadata normalization, manifest validation.
- Contract fixtures: recorded yt-dlp JSON for YouTube Music playlist/track, SoundCloud, Bandcamp, local tags; fake mpv over a temp socket; fake plugin process over stdio; fake control client over a temp socket.
- Integration: local silent audio file through real mpv; plugin enable/disable and crash recovery; read-only vs control-mode socket tests; MCP handshake and tool-call tests.
- Visual: snapshot tests for pane geometry and theme tokens; manual pass at 80x24, 120x40, and 200x60.
- Live-network tests marked `ignored` by default and run manually.
- Acceptance: the testable sentences in scope.md are the release checklist; every phase ends with its sentences re-run.

## Immediate start order (when approved)

1. Phase 0 spike, no product code, written go/no-go. Include the plugin process protocol, visualizer data, and MCP handshake.
2. Phase 1 tasks 1-4: Cargo skeleton, yt-dlp resolver, mpv player, minimal TUI.
3. Phase 1 tasks 5-9: queue reducer, SQLite persistence, read-only control socket, plugin registry, integration test.
4. Stop for review against test sentences 2, 5, and 7 before Phase 2.
