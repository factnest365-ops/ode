# Proposal: YouTube Music UI Parity, Color Calibration, and Playback Reliability

## Why
User feedback and three live YouTube Music reference screenshots exposed the gap between `ode` today and native YouTube Music:
1. Home renders logged-out geo-default playlists when `ODE_YT_COOKIES` is absent, with no auth prompt in the UI.
2. Home lacks the 3-column × 4-row `Song mixes` dense track grid, carousel `< >` arrows, and `Play all` / `More` controls.
3. Now Playing right rail lacks `UP NEXT | LYRICS | COMMENTS | RELATED` tab parity, `"Playing from <Mix>"` + `Save`, and mood/familiarity filter chips (`All`, `Familiar`, `Popular`, `Discover`, `Deep cuts`, `Downbeat`).
4. Explore lacks the 4 quick-action cards (`New releases`, `Charts`, `Moods & genres`, `Podcasts`), `New albums & singles` carousel, and color-accented `Moods & genres` pill grid.
5. Artwork color extraction uses raw RGB scaling (`ar / 8, ag / 8, ab / 8`) instead of perceptual luminance-normalized OKLCH extraction, so extreme dark/bright covers degrade contrast.
6. Playback logs show recurring `512 KiB` HTTP `Range` `403` errors at ~32 s intervals in `src/player/opus_native.rs`.

## Scope
### In Scope (Terminal TUI — zero Electron/WebView, `<= 68 MB` RSS)
- Perceptual **OKLCH dominant color extraction** with luminance normalization and guaranteed foreground contrast.
- **Pre-blurred low-res ambient backdrop** computed once per track on load (not per frame) — zero glass-on-glass layering.
- **Spring / velocity-aware TUI easing** for tab transitions, carousel paging, scrubber thumb motion, active lyric line scrolling, and waveform peak decay.
- Layout parity across **Home**, **Now Playing**, and **Explore** matching the three YouTube Music reference screenshots.
- Unauthenticated Home banner + `ode auth cookies --path <file>` (`0600` chmod + live reload).
- Fix `opus_native.rs` recurring 512 KiB `403` mid-song range stutter.

### Explicitly Out of Scope (Requires Native GPU Window)
The following require a separate optional native renderer (`wgpu`/Metal/SwiftUI/`gpui`) talking to `oded`'s Unix socket, not the `ratatui` TUI:
- Real-time GPU fragment shaders / radial twist canvases at 120 Hz.
- Multi-layer glass-on-glass Gaussian blur (excluded intentionally for battery life and contrast clarity).
- Continuous sub-pixel gesture physics / rubber-banding overscroll.
- SF Symbol / SVG path morphing and CoreHaptics.
