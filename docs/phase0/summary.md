# Phase 0 Summary — Go / No-Go & Architecture Locks

Date: 2026-12-20 | Host: macOS 27.2.1 (26B131), arm64, 32 GB RAM

## Overall Matrix

| Component | Verdict | Key Evidence / Gotcha | Detail Report |
|---|---|---|---|
| YouTube Music InnerTube (`WEB_REMIX`) | **GO** | Search (albums param `EgWKAQIYAw%3D%3D`), browse, `next` radio + continuation, related/lyrics tabs all live-verified. Gotchas: playlist `browse` hard-caps at **100 tracks** (flag truncated when len == 100); lyrics plain-only on sampled tracks (support optional synced LRC + plain fallback); unauth library returns **HTTP 200** with sign-in `messageRenderer` (map to `auth_required`, exit `3`); `ANDROID_MUSIC` NO-GO. | [innertube.md](innertube.md) |
| Spotify public playlist import | **GO** | Unauth embed `__NEXT_DATA__` extracts full track metadata (title, artists, `duration_ms`, track id; no album), hard-caps at **100 tracks** (surface `truncated: true` when count == 100). Anonymous Pathfinder route blocked (HTTP 400). Songs-filter InnerTube search matched **20/20** Top Hits to `MUSIC_VIDEO_TYPE_ATV` (0.36 s mean duration delta, 0.86 s/track). | [spotify.md](spotify.md) |
| `yt-dlp` on-demand URL resolver | **GO** | Use **`--ignore-config --no-js-runtimes`** — cuts resolve latency **3.9–4.9 s → 2.0–3.0 s** and transient peak RSS **~290 MiB (deno) → 86–89 MiB** (**0 MB idle** after immediate reap). Bare URL plays directly with 6.00 h expiry. Must canonicalize to `watch?v=<id>` because bare playlist URLs ignore `--no-playlist`. | [ytdlp.md](ytdlp.md) |
| `mpv` (Homebrew `0.41.0_9` & `0.42.0_1`) | **NO-GO (memory)** | IPC works, but BOTH `0.41.0_9` and `0.42.0_1` (matching FFmpeg 9.0.2) sit at **112–117 MB RSS idle** (45 MB dirty) and grow **+15 MB/s unbounded** in `Malloc Large (empty)` while playing (local FLAC, Opus, WAV 8 kHz mono, and YT stream; invariant across CoreAudio, AVFoundation, `--ao=null`, `--gapless-audio=no`, `--audio-buffer=0.05`, `--ad-lavc-threads=1`). Reached **912 MB RSS / 841 MB dirty** in ~50 s. | [mpv.md](mpv.md) |
| `ffplay -nodisp` (comparison) | Backup ref | Dead flat **34.2 MB RSS / 8.7 MB dirty footprint** (`+64 KB` over 10 s). | inline check |
| **`ffmpeg` PCM decoder → Rust `cpal` CoreAudio** | **GO (CHOSEN v1 backend)** | Live YT Music Opus HTTPS stream: **20.0–20.1 MB RSS / 5.45–5.56 MB dirty footprint** over 15 s (flat!). Seeking (`-ss`), `loudnorm`, multi-band `equalizer`, and `atempo` verified in one `-af` graph (`960000` bytes for 5 s 48 kHz stereo `s16le`). Reaped when paused/idle (**0 MB**). Enables zero-gap pre-spawn handoff and true in-Rust crossfade (`0–12 s`). | inline check |

## Phase 0 Architecture Amendment (Audio Engine)

- Replace the `mpv` subprocess backend with a clean `AudioBackend` abstraction in `src/player/` backed by **`ffmpeg` on-demand decode (`s16le`/`f32le` 48 kHz stereo stdout pipe) → Rust `cpal` CoreAudio output**.
- This is **NOT** an extra DSP/visualizer sidecar — it is the sole audio decoder, replacing a leaking 115–912 MB `mpv` with a **20 MB RSS (5.5 MB dirty) playing / 0 MB idle** decoder.
- Keep `src/player/backend.rs` clean so an `mpv` backend can be plugged in later if macOS 27.2.1 / upstream `mpv` resolves the `Malloc Large` growth.
- Never log resolved stream URLs or decoder stderr URLs; redact `videoplayback?...` query strings before logging/broadcasting.
- **Projected combined RSS:** `deckd` (6–12 MB) + `ffmpeg` (20 MB playing / 0 MB idle) ≈ **26–32 MB headless**, **~32–38 MB with TUI open** — well under the **≤ 60 MB / ≤ 68 MB** hard gates!

## Remaining External Provisioning
- Cookie-auth live verification for `deck yt sync` and `deck yt like/playlist` writes requires a user-supplied cookie file (`chmod 600`) or Keychain entry. Phase 2 implements full cookie/SAPISIDHASH support, redaction, rate limiter, circuit breaker, unauth HTTP 200 sign-in detection, and unit/fixture tests without blocking Phases 1–6.
