# Deck - scope

Personal TUI music client. Local-only project, not distributed. macOS first. Maximalist, plugin-driven, agent-readable.

## Decisions

### 2026-12-17

- TUI, not a native GUI. Windowed terminal interface with floating, draggable panes.
- Rust. No GC in the audio path, and the TUI/audio ecosystem is the right fit.
- Personal use only. Not shipped, not sold, no distribution.
- No Spotify Premium, and Spotify is secondary. YouTube Music is the primary source.
- Spotify playlist import is optional and must work without user login or Premium: read public playlists, then match tracks to playable streams.
- Audio engine: mpv subprocess over JSON IPC.
- Resolver: yt-dlp subprocess for metadata, stream URLs, and playlist expansion.
- TUI: ratatui + crossterm, custom floating-window manager, mouse support.
- Persistence: SQLite for history, playlists, settings.
- Radio: ListenBrainz + local listening history; Last.fm only if the captain supplies a free API key; YouTube Music radio via unauthenticated InnerTube as an experiment.

### 2026-12-18

- Maximalist is a requirement. Dense, layered, alive, high-craft. Not a minimal TUI.
- Plugins are a v1 requirement. Plugin kinds: visualizer, theme, source, command, panel.
- Plugin runtime: compiled-in built-ins plus external process plugins over JSON lines on stdio. No native dynamic library loading in v1.
- Smart player is a v1 requirement. Local-first scoring, skip/like learning, queue top-up, and a plain-language explanation for every pick.
- Agent-readable state is a v1 requirement. A local control surface exposes now playing, queue, history, plugin health, and playback state as JSON. Control is opt-in and audited.
- The design direction comes from the design-frontend agent at `/Users/bhavy/vantage/agents/design-frontend`. Design output lives in `/Users/bhavy/firstmate/data/deck-design/` until implementation.

## Six artifacts

### 1. One-sentence job

One terminal app that plays anything you throw at it, looks alive while doing it, and lets your agents see and steer what is happening.

### 2. The three v1 features

1. **Universal playback, one queue.** Paste any link, pick a playlist or local folder, and it plays. Every source lands in the same queue with correct metadata, reorder, skip, repeat, and shuffle.
2. **Maximalist plugin workspace.** Floating panes, themes, album art, audio-reactive visualizers, a command palette, and a plugin host that can add panes, commands, keybinds, themes, visualizers, and sources.
3. **Smart player with an agent-readable control surface.** Radio keeps playing from any seed, learns from likes and skips, explains its picks, and exposes state to agents through `deck ctl` and `deck mcp`.

### 3. Kill list (v1 will not do)

- No cloud sync, no accounts, no login beyond what a source strictly requires.
- No mobile, no web UI, no native GUI.
- No social, sharing, or public profiles.
- No podcasts, audiobooks, or video.
- No offline download library.
- No tag editing or library management.
- No native dynamic plugin loading. External plugins are separate processes, not `.dylib` files.
- No remote plugin marketplace or one-click plugin install. Plugins are local directories the captain points at.
- No Linux or Windows.
- No payments or distribution.
- No Spotify native playback (no Premium, no librespot).
- No LLM API dependency for the smart player. Local heuristics first; an LLM can be an optional plugin later.

### 4. Moment of use

A terminal on macOS, launched with one command, first track playing within 5 seconds, keyboard-first with mouse-draggable windows, usable over SSH with graphics degraded gracefully. Agents can ask what is playing at any time without interrupting playback.

### 5. Testable sentences

- Paste a YouTube Music playlist URL: every track is in the queue within 10 seconds and playback starts with no browser step.
- Paste a SoundCloud track, Bandcamp album, or direct MP3 URL: it plays, with correct title, artist, and duration in the queue.
- Drag the queue window with the mouse, resize it, close and reopen it; the layout survives a restart.
- Press `r` on any track: radio continues for an hour with no repeat in the last 20 and at least two different sources. `deck explain` returns a one-paragraph reason for the current pick.
- Enable the built-in spectrum visualizer plugin, then disable it: the pane appears and disappears without restarting playback, and the enabled set survives a restart.
- Run `deck mcp` and call `deck_status` from an agent: it returns JSON with current track, position, queue, source, and plugin health. With control disabled it refuses `deck_pause`; with control enabled it pauses and writes an audit entry.
- Quit and reopen: current track, position, queue, layout, and enabled plugins restore.
- Optional: paste a public Spotify playlist URL: tracks import and match to playable streams without login.

### 6. Done-line

"I can play any link, make the workspace mine with plugins, let the smart player run for an hour, and ask my agents what is playing without touching a config file."

## Architecture

```
Rust single binary
├─ tui        ratatui + crossterm, floating window manager, mouse, command palette
├─ player     mpv subprocess over JSON IPC (audio, seek, filters, gapless)
├─ resolve    yt-dlp subprocess: metadata (-J), stream URLs (-g), playlists
├─ spotify    public playlist import only (Web API client credentials, matched to streams)
├─ library    lofty (local tags), SQLite (history, playlists, settings)
├─ smart      local-first scoring, skip/like learning, radio, explanations
├─ plugin     plugin registry, manifests, process host, built-in plugins
├─ control    local Unix socket JSON API, audit log, MCP stdio server
└─ media      souvlaki (macOS Now Playing + media keys), ratatui-image (album art)
```

Why these:

- mpv handles every codec, HLS streams from yt-dlp, gapless, EQ filters, and speed. A native decoder would reimplement HLS and codec edge cases for no user-visible gain.
- yt-dlp already covers YouTube, YouTube Music, SoundCloud, Bandcamp, and hundreds of sites. Per-site extractors are a losing game.
- Single binary, core as a library. No daemon in v1. The library boundary allows a daemon or second frontend later without a rewrite.
- The window manager and plugin host are the differentiators: floating panes with title-bar drag, corner resize, z-order, snap, and a tiled fallback.
- External plugins are processes, not native libraries. A crash is isolated, a bad plugin cannot corrupt the audio path, and plugins can be written in any language.

## Plugin model

A plugin is a directory with `plugin.toml` and an executable. The host speaks newline-delimited JSON over stdin/stdout. The manifest declares:

- `id`, `name`, `version`, `kind` (`visualizer`, `theme`, `source`, `command`, `panel`)
- `capabilities` (`read_state`, `control_playback`, `network`)
- `panes` (id, title, default size, min size)
- `commands` (id, title, keybinding)
- `settings` schema with defaults

The host owns the frame loop. A plugin receives events (`tick`, `track_changed`, `playback_state`, `audio_levels`, `key`, `resize`, `shutdown`) and returns draw commands or a text grid. The host enforces a frame budget and disables a plugin that misses it repeatedly. Built-in plugins use the same trait, so the built-in visualizers and themes are also the reference implementations.

## Smart player

Inputs: likes, skips, completion ratio, recency, time of day, source diversity, seed similarity, ListenBrainz candidates, and local co-play. Outputs: ordered candidates with a score and a factor breakdown. The queue tops up when remaining play time drops below a threshold. Every automatic pick is explainable through `deck explain` and the UI's "why this track" panel.

## Agent control surface

- Local Unix socket at `~/.local/state/deck/deck.sock`, JSON-RPC style requests.
- `deck ctl status|queue|history|plugins|play|pause|next|prev|seek|explain`.
- `deck mcp` speaks MCP over stdio and exposes tools: `deck_status`, `deck_queue`, `deck_history`, `deck_plugins`, `deck_explain`, `deck_play`, `deck_pause`, `deck_next`, `deck_seek`.
- Read-only by default. `--allow-control` or a config flag enables mutations. Every control call appends to an audit log with caller, action, and timestamp.
- `deck events --json` streams state changes for agents that want to watch instead of poll.

## Phases

| Phase | What ships | Proven by |
|---|---|---|
| 0. Feasibility spike | mpv IPC, yt-dlp sources, YT Music radio, ratatui draggable windows, plugin process protocol, visualizer frame budget, control socket and MCP spike, prior-art audit | Written go/no-go per item, no product code |
| 1. Walking skeleton | Local file + any yt-dlp URL plays. Minimal TUI: now playing, queue, keys. Read-only `deck ctl status --json`. | Test sentences 2, 5, and 7 |
| 2. Maximalist shell | Floating, draggable, resizable windows; themes; album art; plugin panes; built-in visualizers; command palette; motion. | Test sentences 3 and 5 |
| 3. Playlists and search | YouTube Music playlists, search across sources, unified queue, optional Spotify import. | Test sentences 1 and 2 |
| 4. Smart player | History DB, ListenBrainz candidates, cross-source resolution, scoring, explanations, YT Music radio experiment. | Test sentence 4 |
| 5. Agent surface and polish | MCP tools, control mode, audit log, media keys, Now Playing, gapless, packaging. | Test sentence 6, done-line end to end |

## Parking lot

Lyrics, ReplayGain, sleep timer, smart playlists, listen-later, mini-player, MPRIS for Linux, native GUI frontend, remote plugin registry, LLM DJ plugin.

## Legal note

Personal use only. yt-dlp and Spotify playlist reading depend on third-party services and may break without notice. Nothing here is built for distribution.
