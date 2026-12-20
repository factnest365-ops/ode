# Deck v1 — Agent Integration Guide (Zero MCP)

Deck exposes one native Rust binary (`deck`) with three modes:
1. **`deckd`** — wake-on-demand background daemon (`~/.local/state/deck/deck.sock`, mode `0600`).
2. **`deck <cmd> --json`** — machine-first CLI with `--fields a,b,c`, `--limit <n>`, `--timeout <ms>`.
3. **`deck` / `deck ui`** — attachable `ratatui` TUI (0 MB when detached).

## Discovery (One Call)
```sh
deck help --agent
```

## Envelope & Exit Codes
- Success: `{"ok":true,"data":{...}}`
- Error: `{"ok":false,"error":{"code":"...","message":"...","retryable":bool}}`
- Exit codes: `0` ok · `1` runtime error · `2` usage · `3` auth required/expired · `4` confirmation required · `5` not found

## Core Workflows
```sh
# Playback (autonomous)
deck play "https://music.youtube.com/watch?v=4D7u5KF7SP8" --json
deck status --json
deck events --json          # live NDJSON stream (no polling)
deck pause | resume | toggle | stop | next | prev | seek +10
deck volume 60 | eq bass | normalize on | speed 1.0 | crossfade 2 | sleep 45

# YouTube Music discovery & radio (primary — zero Spotify recs)
deck search "late night jazz" --type song --limit 10 --json
deck browse playlist "<id|url>" --json     # flags truncated: true at 100 tracks
deck browse album "<id>" --json
deck browse artist "<id>" --json
deck browse moods [--category "<params>"] --json
deck radio current --count 25 --json
deck related current --limit 20 --json
deck mood "deep focus" --count 25 --json
deck lyrics current --json                 # SQLite cached
deck context --json

# Spotify public playlist import (metadata only -> YT Music ATV)
deck import spotify "https://open.spotify.com/playlist/<id>" --save-as "Mix" --json

# Account-safe YouTube Music cookie mirror & gated writes
deck yt status --json
deck yt sync --scope all                   # rate-limited (<=1 req/s + jitter) -> SQLite
deck yt likes --limit 50 --json            # fast local SQLite read
deck yt like <video_id> --propose --json   # returns exit 4 + proposal token
deck yt apply --confirm <token> --json     # executes strictly once, audited
deck yt reject <token> --json
deck proposals ls --json
deck audit --limit 50 --json
deck undo --last --json
```

## Optional Localhost HTTP/1.1 API (Off by Default)
Set `DECK_HTTP_PORT=<port>` before starting `deckd`. Bearer token is auto-generated at `~/.config/deck/api.token` (mode `0600`).
- `GET /health` · `GET /status` · `GET /events` (NDJSON) · `POST /rpc` (`{"method":"...","params":{...}}`)

## Cookie Setup (Account Safety)
- Store Netscape cookies or header string at `~/.config/deck/cookies.txt` (`chmod 600`) or pass `DECK_YT_COOKIES=/path/to/cookies.txt`.
- Consider a dedicated secondary Google account for zero risk to a primary account.
- Cookie values, `SAPISIDHASH`, and signed `videoplayback?...` query strings are redacted across logs, events, and errors.
