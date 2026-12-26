# Design: YouTube Music Parity, OKLCH Color System & Motion Budget

## 1. Visual Principle (20% Effort → 80% Perceived Quality)
Unlike SaaS apps with fixed brand palettes, a music player renders arbitrary unknown artwork. The four levers that carry perceived quality without wasting battery or blowing the 68 MB RSS cap:
1. **Zero-latency cached artwork:** frame-1 synchronous disk lookup + inline `t=d` fallback for embedded `libghostty`/Herdr hosts + deterministic color fallback tile while loading.
2. **OKLCH luminance-normalized accent extraction:** convert sampled cover pixels from sRGB → linear → OKLab → OKLCH, reject near-gray/near-black extremes, clamp lightness `L` into safe dark-mode bands (accent `L ∈ [0.68, 0.78]`, backdrop `L ∈ [0.12, 0.18]`, chroma clamped to avoid neon clipping).
3. **Pre-blurred backdrop (computed once per track):** generate one small blurred PNG / downsampled tint at track load rather than running live blur shaders per frame.
4. **No glass-on-glass:** single opaque dark surface with subtle tonal elevation (`bg_base` → `bg_raise` → `bg_hover`) and crisp hairline dividers.

## 2. Layout Parity Map (from Reference Screenshots)
- **Home (`src/ui/views/home.rs`):**
  - Left sidebar: `Home`, `Explore`, `Library`, `+ New playlist`, pinned playlists (already present; add `auth_state == "unauthenticated"` banner on main stage).
  - Carousel shelf (`Pop`, `Listen again`, etc.) with `More` + `< >` pagination controls.
  - `Song mixes` **3-column × 4-row dense track grid**: left square thumbnail, title + artist/plays/album, inline hover play/like/dislike actions, `Play all` button.
- **Now Playing (`src/ui/views/now_playing.rs` + right rail):**
  - Large clean square hero cover with normalized OKLCH ambient backdrop.
  - Right rail tabs: `UP NEXT | LYRICS | RELATED` (skip `COMMENTS` until/unless needed).
  - Header: `"Playing from <Mix>"` + `Save` button (creates playlist from current queue).
  - Queue filter chips: `All`, `Familiar`, `Popular`, `Discover`, `Deep cuts`, `Downbeat` (local filtering over `taste` affinities / play history / duration / release year).
- **Explore (`src/ui/views.rs`):**
  - 4 top quick-action cards: `New releases`, `Charts`, `Moods & genres`, `Podcasts`.
  - `New albums & singles` horizontal square-cover carousel with `More` + `< >`.
  - `Moods & genres` 6-column × 3-row pill grid with distinct left-edge accent stripes.
  - Compact floating mini-player preview when browsing outside Now Playing while playing.

## 3. Motion & Physics (TUI-Safe)
Implement a tiny pure-Rust critically-damped spring helper (`src/ui/fx.rs`) operating on `f32` values using frame delta `dt`:
- **Tab/carousel offset transitions:** spring toward target offset without blocking input.
- **Scrubber thumb & waveform peak decay:** smooth velocity-damped interpolation + peak-hold drop-off.
- **Kinetic synced lyrics:** smooth scroll easing toward active line, emphasized active line vs dimmed neighbors.
- **Zero idle CPU:** stop animating once spring error `< 0.01` and playback is paused.

## 4. Playback Reliability (`src/player/opus_native.rs`)
- Investigate and fix the recurring `http range bytes=524288-1048575 status 403` at ~32 s intervals logged in `~/.local/state/ode/ode.log`.
- Compare: (a) continuous streaming GET without repeated `Range` splits, (b) refreshing `googlevideo` signed URL proactively on `403` before failing the track, and (c) seamless fallback to `ffmpeg` decoder on persistent `403`.
- Add a regression test simulating a `403` on the second 512 KiB chunk.

## 5. Architecture & Future Native GPU Path
Keep `oded` strictly socket-only and renderer-agnostic. All OKLCH color tokens (`accent_oklch`, `backdrop_oklch`), queue filter chip state, and shelf structures stay renderer-neutral so an **optional future native Metal/SwiftUI or `gpui` frontend** can later deliver GPU fragment shaders, rubber-banding, path morphing, and haptics without rewriting the daemon.
