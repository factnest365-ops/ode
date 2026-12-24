# Ode v3 — Studio Bento Max Design Spec

Date: 2026-12-24
Repo: `/Users/bhavy/firstmate/projects/ode` (`main @ d54cc46`)
Target terminal: Native **Ghostty** (`t=f` zero-copy local PNG Kitty Graphics Protocol, with automatic `t=d` inline fallback inside Herdr/Orca).

## Product Philosophy (4 Pillars)

Every UI, animation, and feed change in `ode` must maximize all four:
1. **Beauty / Design:** Rich Spotify-like Bento shelves, animated, crisp inline artwork, dynamic album-cover accent color.
2. **Fun:** Tactile micro-interactions, responsive animations, live music-reactive waveform, rewarding mouse + keyboard feel.
3. **Max Memory Efficiency:** Single tiny Rust binary, strict RAM/VRAM caps (`<= 68 MB` combined playing + UI open), zero extra subprocesses/sidecars, off-screen Kitty image IDs evicted immediately (`d=I`).
4. **Max Productivity:** Instant startup (any key/click skips intro), zero stale queue clutter, full mouse-only control, sharp keyboard shortcuts, frictionless search & playback.

## Non-Negotiable Constraints (from `AGENTS.md`)

- No `tokio`, no Electron/WebView/Node/Python, no MCP server, no FFT/DSP visualizer sidecar.
- Zero expiring stream URLs persisted to disk.
- Cookie-auth YouTube Music reads remain rate-limited (`<= 1 req/s` + jitter + backoff + circuit breaker) and cached in SQLite (`yt_sync_cache`).
- Real YouTube Music writes stay SafetyGate-protected (`--propose` -> `--confirm <token>`, exit `4`).
- Release profile stays `opt-level = "s"`, `lto = true`, `strip = true`.
- Known local environment note: `/etc/hosts` currently sinkholes `www.youtube.com` to `127.0.0.1` / `::1`, which blocks `yt-dlp` stream resolution until lifted or routed around. InnerTube HTTP against `music.youtube.com` works.

## 1. Visual Shell & Screen Layouts

### Startup Intro (0.0s to ~0.9s, skippable)
- Pure-Rust `tachyonfx` shader-like reveal: dissolve + horizontal soundwave sweep forming the **ODE** mark, settling straight into Home Bento.
- Any keypress or mouse click skips immediately to frame 0 of Home Bento.
- Never plays when running headless CLI commands (`ode <cmd> --json`).

### Home Bento (fresh session = empty queue, no right rail)
- **Top bar:** collapse sidebar toggle (`[=]`), interactive Search box (`/`), auth/sync status pill.
- **Left sidebar:** Home, Explore, Search, Library, personal YT Music playlists. **Zero album art in the sidebar.**
- **Center stage:** horizontal mood/filter chips (`All`, `Energy`, `Chill`, `Focus`, `Workout`, `Mood`), followed by scrollable **Bento shelves**:
  1. Listen Again
  2. Song Mixes
  3. Music Videos
  4. Albums
  5. Playlists (personal + similar public playlists matching listening taste)
  6. Podcasts / Shows (from YT Music account when authenticated)
  7. Covers & Remixes
- **Card anatomy:** cover thumbnail docked on the **left side of each card** (`[art] Title / Artist / meta badge`), dynamic subtle border/hover accent, click anywhere to play or open.
- **Right queue rail:** **hidden** on a fresh session. No restored ancient queue.

### Big Now Playing View (auto-opens on clicking any track)
- **Left sidebar:** stays visible (collapsible). **Zero art in sidebar.**
- **Center stage:** **>= 60% of the center area** occupied by the hero cover image (`256px+` zero-copy PNG on Ghostty), followed by Track Title, Artist, Album, duration, and quick Like/Dislike controls.
- **Right panel:** `Up Next | Lyrics` toggleable rail. `Up Next` holds **only the song-specific queue** seeded from the clicked track's YT Music `radio()` / `next` (with inline left-side card thumbnails).
- **Bottom player bar:** Play/Pause, Prev/Next, interactive mouse scrubber with timestamps, **live 30 fps music-reactive braille/block waveform**, Shuffle, Repeat, Volume control (click + wheel).
- Navigating back to Home keeps music playing in the bottom bar with the live wave active.

## 2. Session Queue Contract

- Fresh `ode` TUI session starts with an **empty session queue** and hidden right rail.
- Clicking any track seeds a **new queue for that session** from that track's YT Music `radio()` / `next` endpoint (falling back to local `src/taste` recommendations if logged out or offline).
- Existing CLI `ode queue` commands continue to work unchanged for scripts and agents.
- Stale EOF guards (`d54cc46`) remain active so switching tracks rapidly never triggers cascade skips.

## 3. Hybrid Recommendation Engine (YT Music Bootstrap -> Ode Taste Takes Over)

YouTube Music is the **initial taste bootstrap and candidate source**, not the permanent driver. Once Ode has enough local signal, **our own local algorithm (`src/taste`) owns ranking, exploration, and playlist blending**.

### Stage 1 — YT Music Bootstrap & Candidate Fetching
- **`src/ytmusic/home.rs`:** Fetch `FEmusic_home` via existing `InnerTubeClient`, parse shelves into typed `HomeShelf` buckets (`ListenAgain`, `Mixes`, `MusicVideos`, `Albums`, `Playlists`, `Shows`, `CoversRemixes`, `Other`). Cache snapshots in SQLite for instant cold open.
- **`src/ytmusic/explore.rs`:** Fetch `FEmusic_explore` and blend with mood/genre queries biased by user history/likes for **niche-viral discovery** instead of generic top-40.
- **Personal playlists:** Surface existing `InnerTubeClient::browse_library_playlists()` (`src/ytmusic/mod.rs:527`) directly in the sidebar and Library/Home with artwork.
- **Search:** Add filter chips (`All | Songs | Playlists | Albums | Videos | Podcasts`). Use existing `SEARCH_PARAMS_PLAYLISTS` (`src/ytmusic/mod.rs:38`) with `limit >= 25` so broad queries return rich sets of public playlists.
- **Similar public playlists:** Fetch related/community playlists matching the active track, artist, or mood chip.

### Stage 2 — Ode Local Algorithm Ownership (`src/taste/distill.rs`)
- **Bootstrap ingestion:** Import YT Music history, likes, saved shows/podcasts, and served shelf items into `taste_events` / `taste_affinities` SQLite tables (zero LLM, zero server, `< 2 MB` RAM).
- **Confidence handoff (cold -> warm -> owned):**
  - **Cold start (low local event count):** YT Music shelves dominate while recording every play, completion, like, skip, and replay.
  - **Warm / Owned (once local signal threshold is crossed):** `src/taste` (EWMA + UCB1 + MMR) **re-ranks, filters, and blends** candidates from both YT Music and local history/public playlists — prioritizing your real completion/skip signals, niche-viral discoveries, and mood pivots over generic YT Music repeats.
  - **Logged out / offline:** `src/taste` runs 100% locally using the distilled SQLite graph to populate the exact same `HomeShelf` structs.

## 4. FX, Animations & Zero-Sidecar Audio Wave

### FX Engine (`src/ui/fx.rs` via `tachyonfx`)
- Add `tachyonfx` crate (pure Rust, operates directly on the `ratatui` `Buffer`).
- **Startup sequence:** dissolve + horizontal soundwave sweep (~0.9s, skippable).
- **Tab transitions:** ~160ms horizontal slide or fade-dissolve between Home, Explore, Search, Library, Playlist, and Now Playing.
- **Micro-interactions:** tactile hover/click pulse on Bento cards, mood chips, and transport buttons; subtle animated accent ring on the playing card.
- **Dynamic cover accent:** extract dominant vibrant RGB color from a downsampled copy of the active cover PNG (cached alongside the PNG), subtly tinting active borders, scrubber, and waveform.

### Live Audio Wave (In-Process, Zero Sidecar)
- Compute **RMS peak + 10–12 compact energy bands** directly inside the existing Rust audio decode/playback loop (`src/player/`) over a tiny fixed-size lock-free buffer (`< 64 KB` RAM, zero extra threads or subprocesses).
- Daemon exposes the latest compact band snapshot to the attached UI (no disk writes, no log spam).
- UI renders smooth braille/block waveform bars at **~30 fps while playing**, dropping to **0 fps / 0 CPU when paused or detached**.

## 5. Multi-Art Grid & Memory Discipline

- **`src/ui/art_grid.rs`:** Extends `src/ui/kitty_art.rs` from a single hero image ID to a **virtualized pool of Kitty image IDs**:
  - Each visible Bento card, queue row, and hero cover claims a pooled ID.
  - Off-screen IDs (after scroll or tab change) are immediately cleared with `d=I` so Ghostty GPU/VRAM stays flat.
  - Native Ghostty uses zero-copy `t=f` local PNG paths (`128px` for cards, `256px+` for Now Playing hero).
  - Embedded terminals (Herdr/Orca) automatically fall back to `t=d` chunked inline with a smaller visible card cap.
- Existing disk artwork LRU cache handles all thumbnails; expired/missing artwork falls back cleanly to a styled tinted placeholder block (never blank flicker).

## 6. Module Boundaries & Mouse Control

Split the existing UI monoliths (`src/ui/views.rs` at 2,290 lines, `src/ui/mod.rs` at 1,545 lines) as we implement:
- `src/ytmusic/home.rs` — `FEmusic_home` client + typed shelf parser.
- `src/ytmusic/explore.rs` — `FEmusic_explore` + niche-viral query builder.
- `src/taste/distill.rs` — teacher-student signal ingestion + offline shelf fallback.
- `src/ui/art_grid.rs` — virtualized multi-ID Kitty/Ghostty image manager.
- `src/ui/fx.rs` — `tachyonfx` effects + cover accent extractor.
- `src/ui/views/{home,now_playing,explore,search,library,playlist,footer}.rs` — one focused module per screen.
- `src/ui/input/{mouse,keys}.rs` — complete `HitMap` registration + mouse wheel scrolling on every shelf, grid, playlist, search result list, and right queue rail. **100% mouse-only usable.**

## 7. Phased Rollout & Verification Gates

Every phase must pass:
- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`
- Live macOS RSS check via `ps -o pid=,rss=,vsz=,command=` and `footprint <pid>` (`<= 68 MB` combined playing + UI open).

1. **Phase 1 — Startup FX, Empty Session Queue, Live Footer Wave:** `tachyonfx` intro/transitions, empty queue on fresh TUI start, in-process RMS/band wave in bottom bar, update `AGENTS.md` with the 4 pillars.
2. **Phase 2 — Hybrid Recommendation Engine (`home`, `explore`, search, local takeover):** `FEmusic_home` & `FEmusic_explore` parsers with fixture unit tests, personal playlists surfaced, playlist-rich Search filter chips, `taste/distill.rs` bootstrap ingestion + cold/warm/owned handoff.
3. **Phase 3 — Studio Bento Home & 60%+ Hero Now Playing:** `art_grid.rs` virtualized Kitty ID pool, zero sidebar art, inline left-side card thumbnails, dynamic cover accent, auto-opening Big Now Playing with song-specific radio queue.
4. **Phase 4 — Full Mouse Polish & Verification:** complete `HitMap` coverage, wheel scroll everywhere, end-to-end visual + RSS verification on native Ghostty.

## Test Plan

- **Unit tests:** `FEmusic_home` / `FEmusic_explore` / podcast shelf JSON fixtures; `art_grid` pool allocation and `d=I` eviction on scroll/tab switch; audio envelope band math (silence = 0, full-scale = clamped 1.0); cover accent extraction; `taste/distill` signal weighting and cold-to-owned handoff threshold.
- **Integration tests:** fresh TUI session starts with empty queue and hidden right rail; clicking a track seeds radio queue and switches to Now Playing; Search playlist filter returns playlist items; `HitMap` hit-testing for every card, chip, shelf scroll arrow, and footer control.
- **Live Ghostty verification:** launch `ode`, verify skippable intro, Home Bento inline card thumbnails (no sidebar art), click song -> 60%+ hero cover + live wave + right radio queue, measure `footprint` and confirm `<= 68 MB`.
