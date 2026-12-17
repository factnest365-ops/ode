# Deck - scope

Personal TUI music client. Local-only project, not distributed. macOS first.

## Decisions (2026-12-17)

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

## Six artifacts

### 1. One-sentence job

One terminal app that plays anything you throw at it (YouTube Music playlists, SoundCloud, Bandcamp, local files, any URL) from a single queue, and keeps playing similar music when you stop choosing.

### 2. The three v1 features

1. Universal playback: paste any link, or pick a playlist or local folder, and it plays.
2. One unified queue: every source lands in the same queue with correct metadata, reorder, skip, repeat, shuffle.
3. Cross-source radio: seed from any track and it keeps going using ListenBrainz and local history, resolving candidates to playable sources.

### 3. Kill list (v1 will not do)

- No cloud sync, no accounts, no login beyond what a source strictly requires.
- No mobile, no web UI, no native GUI.
- No social, sharing, or public profiles.
- No podcasts, audiobooks, or video.
- No offline download library.
- No tag editing or library management.
- No plugins.
- No EQ or visualizer.
- No Linux or Windows.
- No payments or distribution.
- No Spotify native playback (no Premium, no librespot).

### 4. Moment of use

A terminal on macOS, launched with one command, first track playing within 5 seconds, keyboard-first with mouse-draggable windows, usable over SSH.

### 5. Testable sentences

- Paste a YouTube Music playlist URL: every track is in the queue within 10 seconds and playback starts with no browser step.
- Paste a SoundCloud track, Bandcamp album, or direct MP3 URL: it plays, with correct title, artist, and duration in the queue.
- Drag the queue window with the mouse, resize it, close and reopen it; the layout survives a restart.
- Press `r` on any track: radio continues with similar tracks from at least two different sources, with no repeat in the last 20.
- Quit and reopen: current track, position, and queue restore.
- Optional: paste a public Spotify playlist URL: tracks import and match to playable streams without login.

### 6. Done-line

"I can play any link or playlist from one windowed terminal app, drag its windows around, and let radio run for an hour without editing a config file or running a CLI command."

## Architecture

```
Rust single binary
├─ tui        ratatui + crossterm, floating window manager, mouse
├─ player     mpv subprocess over JSON IPC (audio, seek, filters, gapless)
├─ resolve    yt-dlp subprocess: metadata (-J), stream URLs (-g), playlists
├─ spotify    public playlist import only (Web API client credentials, matched to streams)
├─ library    lofty (local tags), SQLite (history, playlists, settings)
├─ recommend  ListenBrainz similar + local co-play graph; YT Music radio experiment
└─ media      souvlaki (macOS Now Playing + media keys), ratatui-image (album art)
```

Why these:

- mpv handles every codec, HLS streams from yt-dlp, gapless, EQ filters, and speed. A native decoder would reimplement HLS and codec edge cases for no user-visible gain.
- yt-dlp already covers YouTube, YouTube Music, SoundCloud, Bandcamp, and hundreds of sites. Per-site extractors are a losing game.
- Single binary, core as a library. No daemon in v1. The library boundary allows a daemon or second frontend later without a rewrite.
- The window manager is the differentiator: floating windows with title-bar drag, corner resize, z-order, snap, and a tiled fallback.

## Phases

| Phase | What ships | Proven by |
|---|---|---|
| 0. Feasibility spike | mpv IPC, yt-dlp sources, YT Music radio, ratatui draggable windows, prior-art audit | Written go/no-go per source, no product code |
| 1. Walking skeleton | Local file + any yt-dlp URL plays. Minimal TUI: now playing, queue, keys. | Test sentences 2 and 5 |
| 2. Windowed shell | Floating, draggable, resizable windows; themes; album art; mouse and keyboard. | Test sentence 3 |
| 3. Playlists and search | YouTube Music playlists, search across sources, unified queue, optional Spotify import. | Test sentences 1 and 2 |
| 4. Radio | History DB, ListenBrainz candidates, cross-source resolution, smart queue, YT Music radio experiment. | Test sentence 4 |
| 5. Polish | Scrobbling, media keys, Now Playing, gapless, crossfade, Homebrew packaging. | Done-line, end to end |

## Parking lot

EQ, visualizer, lyrics, ReplayGain, sleep timer, smart playlists, listen-later, mini-player, MPRIS for Linux, native GUI frontend.

## Legal note

Personal use only. yt-dlp and Spotify playlist reading depend on third-party services and may break without notice. Nothing here is built for distribution.
