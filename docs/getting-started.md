# Getting Started with Ode

`ode` is a fast, private music player in a single native Rust binary. You can use it with a **mouse**, with **keyboard shortcuts**, or from scripts and AI agents via JSON.

## 1. Install (macOS)

From the latest GitHub Release:
```sh
curl -fsSL https://raw.githubusercontent.com/factnest365-ops/ode/main/install.sh | sh
```

Or build and install from source with Rust (`1.98.1`):
```sh
cargo install --git https://github.com/factnest365-ops/ode.git --locked
```

Check your install:
```sh
ode --version
```

## 2. Launch & Play

Open the **Studio Bento** UI (click anywhere, search with `/`, play/pause with `Space`, quit with `Q`):
```sh
ode
```

Or drive playback directly from the terminal:
```sh
ode play "late night jazz" --json      # replaces the queue by default
ode play "rain sounds" --append        # append instead of replacing
ode status --json
ode pause
ode resume
ode next
```

When `ode` starts playing, the background daemon (`oded`) wakes up automatically and shuts itself down when idle (`ODE_IDLE_TIMEOUT_SECS`, default `300`).

## 3. Mouse & Keyboard Basics

| Control | Action |
| --- | --- |
| Click / `/` | Focus search bar (songs, albums, artists, playlists, or paste a public Spotify playlist URL) |
| Click progress bar / `←` `→` | Seek |
| `Space` | Play / pause |
| `l` / `x` | Like / dislike (+ skip) current track |
| `E` | Toggle EQ preset strip |
| `M` | Toggle compact mini-player |
| `F` | Toggle fullscreen hero + synced lyrics |
| `q` | Toggle queue rail / drawer |
| `b` | Toggle sidebar |
| `:` | Command palette |
| `?` | Help overlay |
| `Q` | Quit TUI (`oded` keeps playing until `ode stop` stops playback, `ode daemon stop` shuts down `oded`, or idle timeout) |

## 4. Connect YouTube Music Cookies (Optional)

YouTube Music public browsing works without login. For personalized shelves and account sync, export your `cookies.txt` and lock down its permissions:
```sh
chmod 600 ~/.config/ode/cookies.txt
export ODE_YT_COOKIES=~/.config/ode/cookies.txt
```
Never paste cookie contents into issues, logs, or chat — `ode` redacts secrets automatically.

## 5. Local Data & Privacy

- State directories are created with mode `0700`; `ode.db` and `ode.sock` use `0600`.
- Audio cache defaults to **256 MB** (`ODE_AUDIO_CACHE_MAX_MB`; disable with `ODE_AUDIO_CACHE=0`).
- Artwork cache defaults to **50 MB**.
- Zero telemetry leaves your machine.

For full architecture and terminology, see [GLOSSARY.md](../GLOSSARY.md) and [docs/architecture.md](architecture.md).
