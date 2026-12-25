# Ode — Vision

## North Star
The fastest, prettiest, most private music player — native Rust, zero bloat, built for **everyone** (intuitive with both mouse and keyboard) and for AI agents.

## Who It's For
Anyone who wants a responsive, distraction-free music player with album art, synced lyrics, and smart local recommendations without giving 500 MB of RAM to Electron or handing listening history to a cloud service. It works effortlessly with a mouse, with keyboard shortcuts, or through a clean JSON CLI for scripts and agents.

## Non-Negotiables
Things `ode` will **not** compromise on:
- **Single tiny native Rust binary** — no Electron, no WebView, no Node/Python runtime.
- **No `tokio`, no external plugin host, no FFT/DSP visualizer sidecar.**
- **No MCP server.** Agents drive `ode <cmd> --json` and the Unix socket directly.
- **Strict memory ceiling:** `<= 68 MB` RSS while playing with the UI open; `0 MB` UI overhead when detached.
- **Privacy by default:** zero telemetry, zero cloud sync of taste/history, `0700` state dirs / `0600` DB & socket, secrets redacted from logs.
- **No Spotify login or Premium dependency.** Spotify stays public playlist import only.
- **Real safety gates:** destructive actions and remote writes require explicit confirmation tokens (`SafetyGate`).

## Scope Boundaries (v0.1 – v0.3)
- **In scope:** Local audio files, YouTube Music (InnerTube + on-demand `yt-dlp`), Spotify public playlist import, local EWMA + UCB1 + MMR recommendations (*Ode For You*), Studio Bento TUI (mouse-complete and keyboard-friendly), agent CLI + opt-in localhost HTTP API.
- **Out of scope (for now):** Cloud accounts, social feeds, mobile apps, podcast/video players, other streaming backends (SoundCloud, Bandcamp, Subsonic/Navidrome).
