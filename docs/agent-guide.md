# Ode v1 — Agent Integration Guide (Zero MCP)

Ode exposes one native Rust binary (`ode`) with three modes:
1. **`oded`** — wake-on-demand background daemon (`~/.local/state/ode/ode.sock`, mode `0600`).
2. **`ode <cmd> --json`** — machine-first CLI with `--fields a,b,c`, `--limit <n>`, `--timeout <ms>`.
3. **`ode` / `ode ui`** — attachable `ratatui` TUI (0 MB when detached).

## Discovery (One Call)
```sh
ode help --agent
```

## Envelope & Exit Codes
- Success: `{"ok":true,"data":{...}}`
- Error: `{"ok":false,"error":{"code":"...","message":"...","retryable":bool}}`
- Exit codes: `0` ok · `1` runtime error · `2` usage · `3` auth required/expired · `4` confirmation required · `5` not found

## Core Workflows
```sh
# Playback (autonomous)
ode play "https://music.youtube.com/watch?v=4D7u5KF7SP8" --json
ode status --json
ode events --json          # live NDJSON stream (no polling)
ode pause | resume | toggle | stop | next | prev | seek +10
ode volume 60 | eq bass | normalize on | speed 1.0 | crossfade 2 | sleep 45

# YouTube Music discovery & radio (primary — zero Spotify recs)
ode search "late night jazz" --type song --limit 10 --json
ode browse playlist "<id|url>" --json     # flags truncated: true at 100 tracks
ode browse album "<id>" --json
ode browse artist "<id>" --json
ode browse moods [--category "<params>"] --json
ode radio current --count 25 --json
ode related current --limit 20 --json
ode mood "deep focus" --count 25 --json
ode lyrics current --json                 # SQLite cached
ode context --json

# Spotify public playlist import (metadata only -> YT Music ATV)
ode import spotify "https://open.spotify.com/playlist/<id>" --save-as "Mix" --json

# Local recommendation engine ("Ode For You", pure Rust + SQLite, zero LLM)
ode for-you --count 25 --explore 0.2 --enqueue --json
ode taste status --json
ode taste like current --json              # local signal only (no YT account write)
ode taste dislike current --skip --json    # local signal + skip (3 skips trigger mood pivot)
ode taste reset --propose --json           # exit 4 + proposal token
ode taste reset --confirm <token> --json   # clears local taste tables once

# Account-safe YouTube Music cookie mirror & gated writes
ode yt status --json
ode yt sync --scope all                   # rate-limited (<=1 req/s + jitter) -> SQLite
ode yt likes --limit 50 --json            # fast local SQLite read
ode yt like <video_id> --propose --json   # returns exit 4 + proposal token
ode yt apply --confirm <token> --json     # executes strictly once, audited
ode yt reject <token> --json
ode proposals ls --json
ode audit --limit 50 --json
ode logs --tail 50 --json                  # timestamped redacted flight recorder (works offline)
ode undo --last --json
```

## Optional Localhost HTTP/1.1 API (Off by Default)
Set `ODE_HTTP_PORT=<port>` before starting `oded`. Bearer token is auto-generated at `~/.config/ode/api.token` (mode `0600`).
- `GET /health` · `GET /status` · `GET /events` (NDJSON) · `POST /rpc` (`{"method":"...","params":{...}}`)

## Cookie Setup (Account Safety)
- Store Netscape cookies or header string at `~/.config/ode/cookies.txt` (`chmod 600`) or pass `ODE_YT_COOKIES=/path/to/cookies.txt`.
- Consider a dedicated secondary Google account for zero risk to a primary account.
- Cookie values, `SAPISIDHASH`, and signed `videoplayback?...` query strings are redacted across logs, events, and errors.
