# Phase 0 Spike - Spotify Public Playlist Import and YT Music ATV Matching

Date: 2026-12-20. Method: real unauthenticated HTTP probes (Python 3 stdlib `urllib`, no cookies, no login, no playback). Throwaway probe scripts and saved responses live in `/tmp/deck-p0-spotify/` (not committed). This document is the only deliverable in the repo.

## Verdict: GO, with one hard limitation to surface in UX

| Question | Answer |
|---|---|
| Can Deck import a public Spotify playlist with zero login/cookies/Premium? | **Yes.** One unauthenticated GET to the embed page returns full track metadata in embedded JSON. |
| Does it work past 100 tracks? | **No.** Embed `trackList` is hard-capped at exactly 100 (proven on three ~500-track playlists, below). The anonymous-token Pathfinder route that could paginate is currently blocked (HTTP 400) for plain HTTP clients. |
| YT Music ATV match accuracy (20 tracks, Today's Top Hits)? | **20/20 high-confidence, 20/20 MUSIC_VIDEO_TYPE_ATV**, avg duration delta 0.36 s, avg search latency 0.86 s/track. Sample is flagship editorial (major labels); expect lower on obscure user playlists. |

Ship v1 on the embed endpoint. When `len(trackList) == 100`, tell the user the playlist may be truncated at 100 tracks. Do not build the Pathfinder/TOTP route in v1 (see below).

Compliance with Deck invariants: no Spotify login, no cookies sent or stored, no Spotify playback (preview URLs are never fetched), no Spotify recommendations/search used. One GET per playlist import.

---

## 1. Spotify extraction

### 1.1 Accepted input forms (parse locally, then call embed once)

Both forms reduce to the bare 22-char playlist id:

- `spotify:playlist:<id>` - regex `^spotify:playlist:([0-9A-Za-z]{22})$`
- `https://open.spotify.com/playlist/<id>` - regex allows an optional `intl-xx/` locale prefix and any `?si=...` / `utm_*` query or fragment suffix.

All four forms verified against the parser during the spike (canonical, URI, query-string, `intl-de` variants all yield `37i9dQZF1DXcBWIGoYBM5M`).

### 1.2 Working method (the only one needed)

```
GET https://open.spotify.com/embed/playlist/<id>
User-Agent: any browser-like UA. No Cookie, no Authorization.
```

HTTP 200, `text/html`, ~90 KB for a 50-track playlist. The track data is server-rendered into a Next.js JSON blob:

```
<script id="__NEXT_DATA__" type="application/json"> ... </script>
```

Exact JSON paths (verified Dec 2026):

| Data | JSON path |
|---|---|
| Playlist title | `props.pageProps.state.data.entity.name` |
| Playlist URI | `props.pageProps.state.data.entity.uri` (`spotify:playlist:<id>`) |
| Tracks (array, in playlist order) | `props.pageProps.state.data.entity.trackList[]` |

Per-track fields actually present:

| Field | JSON path in `trackList[i]` | Notes |
|---|---|---|
| Title | `.title` | Verbatim, includes `(feat. ...)` and `[...]` suffixes |
| Artists | `.subtitle` | Comma-joined string, e.g. `Don Toliver`. **Separator is `,\u00a0` (comma + non-breaking space)** - normalize `\u00a0` to space before splitting, or multi-artist splits silently fail |
| Duration | `.duration` | Integer **milliseconds** (e.g. `198840` = 3:18.84) |
| Track id | `.uri` | `spotify:track:<22-char id>`; take segment after last `:` |
| Explicit flag | `.isExplicit` | Bool; also `.contentRatings.labels` may contain `"EXPLICIT"` |
| (ignore) | `.audioPreview.url`, `.uid`, `.isPlayable`, `.entityType` | Preview MP3 URLs must not be fetched or stored (no Spotify playback, expiring URLs) |

What is **absent** in embed tracks: album name, separate artist objects/ids, album art per track, and any playlist-level total track count. Playlist-level `entity` also carries `coverArt`, `attributes` (id/value pairs; `episode_description` holds the editorial blurb), and useless fields for our purposes (`entity.subtitle` is literally `"Spotify"`, `entity.duration` is `0`). Matching does not need album, so this shapes only the import record, not accuracy.

Failure shape to handle: a dead/invalid playlist id still returns HTTP 200, but `pageProps` has **no `state` key** (keys are `status, title, description, links, locale, rtl, ...`). Rule for Rust: if `props.pageProps.state.data.entity.trackList` is absent, fail as not-found (CLI exit 5). Never panic on missing `__NEXT_DATA__`.

### 1.3 The 100-track cap (proven, not guessed)

`trackList` length by playlist (all HTTP 200, one GET each):

| Playlist | Embed tracks | True total |
|---|---|---|
| Today's Top Hits (`37i9dQZF1DXcBWIGoYBM5M`) | 50 | 50 (`episode_description`: "The hottest 50") |
| RapCaviar (`37i9dQZF1DX0XUsuxWHRQd`) | 50 | 50-class editorial |
| Viva Latino (`37i9dQZF1DX10zKzsJ2jva`) | 50 | 50-class editorial |
| Chill Hits (`37i9dQZF1DX4WYpdgoIcn6`) | **100** | at cap |
| MARROW rock editorial (`37i9dQZF1DXcF6B6QPhFDv`) | 85 | under cap, complete |
| `500 songs` (`2FgzOT6Ry4Ps7XoNRnqhtk`) | **100** | **507 items** (search-index snippet) |
| `500 Songs that Shaped Rock and Roll` (`4XlfbFbN83tJBWPasixqWC`) | **100** | **494 items** |
| `500 Songs of the Noughties` (`1PrfOWnkqRtmKz4WDRxKPE`) | **100** | **505 items** |

Three independent ~500-track playlists all return exactly 100, first track in playlist order. This is an endpoint cap, not curation. Because embed exposes no total count, the only truncation signal available is `len(trackList) == 100` - treat that as "possibly truncated" in UX/API output (a `truncated: true` flag), never silently claim completeness.

### 1.4 Main playlist page does not work unauthenticated

`GET https://open.spotify.com/playlist/<id>` returns HTTP 200 with an identical ~190 KB JS app shell (`<title>Spotify - Web Player</title>`) for every playlist: no `__NEXT_DATA__`, no track data, no token. Tracks load client-side via GraphQL after boot. Embed is therefore the only practical unauthenticated surface for a tiny Rust binary.

### 1.5 Pathfinder / anonymous token: investigated, currently blocked - do not build in v1

Because embed caps at 100, the task asked for the anonymous-token Pathfinder check. Findings:

1. Legacy `GET https://open.spotify.com/get_access_token?reason=transport&productType=web_player` returns **HTTP 403 "URL Blocked"** (Varnish) from this machine, with and without session cookies.
2. Current flow (reverse-engineered by open-source clients, e.g. tryliner/desktop `spotifyAuth.ts`): scrape the TOTP secret from the web-player JS bundle (`web-player.<hash>.js`, ~5.3 MB, regex `\{secret:'...',version:N\}`, XOR each char with `((i % 33) + 9)`, HMAC-SHA1 TOTP), then `GET https://open.spotify.com/api/token?reason=init&productType=web-player&totp=..&totpServer=..&totpVer=..`, then `POST https://api-partner.spotify.com/pathfinder/v1/query` with operation `fetchPlaylistContents` and a persisted-query SHA-256 hash (hashes rotate; the one circulating in Dec 2026 clients is `86dde7b9d9356e2369414647cf6950cfed96e778e129cfdfc99aea6c1613b3b0`, paginated 100/page).
3. **Live result:** secret extraction works (picked version 61 from `web-player.c46c3d13.js`), `/api/server-time` works, TOTP math verified - but `/api/token` returns **HTTP 400** `{"error":{"code":400,"message":"Unauthorized request","extra":{"_notes":"Usage of this endpoint is not permitted under the Spotify Developer Terms and Developer Policy, and applicable law"}}}`. Reproduced identically via Python `urllib` and via `curl` with a warmed cookie jar and full browser headers. Spotify is refusing token minting to non-browser clients.

Conclusion: no Bearer token, no Pathfinder, no pagination past 100 from a plain HTTP client today. Even if the 400 lifted tomorrow, the route needs a 5 MB JS scrape plus a rotating persisted hash - brittle, and it leans on a private API against an explicit Developer Terms note. Recommendation: **embed-only for v1**; revisit only if >100 imports become a demonstrated user need. (Also note: ureq will look like these clients, not like a browser.)

---

## 2. YT Music InnerTube matching

### 2.1 Request shape (verified live)

```
POST https://music.youtube.com/youtubei/v1/search?key=<INNERTUBE_API_KEY>&prettyPrint=false
Headers: Content-Type: application/json, Origin/Referer: https://music.youtube.com/,
         X-Goog-Api-Key: <same key>, X-Youtube-Client-Name: 67, X-Youtube-Client-Version: <from ytcfg>
Body: {"context":{"client":{"clientName":"WEB_REMIX","clientVersion":"<ver>","hl":"en","gl":"US"}},
       "query":"<spotify title> <spotify artists>", "params":"<songs filter>"}
```

- API key + client version: extracted at probe time from `https://music.youtube.com/` HTML (`ytcfg` `"INNERTUBE_API_KEY"` / `"INNERTUBE_CLIENT_VERSION"`, observed version `1.20261213.16.00`). The key is a public web-client key shipped to every browser; reproduce the full key in **no** committed file from this spike - the Rust binary should carry it as a build-time constant (as all OSS YTM clients do) and treat key/version rotation as a maintenance item. Client version is echoed in request + header; a stale version still worked during probing, but pin to a recent one.
- **Songs filter (current, working):** `params = "EgWKAQIIAWoMEA4QChADEAQQCRAF"`, constructed as `"EgWKAQ" + "II" + "AWoMEA4QChADEAQQCRAF"` (ytmusicapi master `get_search_params`; `II`=songs, `IQ`=videos, `IY`=albums, etc.).
- **Rot warning:** the older widely-copied value `EgWKAQIIAWoKEAoQAxAAEAUQoSAAEAUg==` (both raw and `%3D%3D` forms) is now **silently ignored** - the server returns the unfiltered mixed tab (videos, artists, playlists, episodes). Verified three ways (body params, URL params, `WEB` client). Filter params rot without errors; the parser must not assume filtering worked (see fallback in 2.3).

### 2.2 Candidate fields (songs-filter response)

Walk the JSON for `musicResponsiveListItemRenderer` items (20 per query). Per item:

| Data | Path |
|---|---|
| Video id | `playlistItemData.videoId` |
| Title | `flexColumns[0]` runs text |
| Artists / album / duration | `flexColumns[1]` runs text, segments split on ` \u2022 `: `Artist \u2022 Album \u2022 3:20` - duration is the **last** segment (`m:ss`), artists are the segment(s) before album. Note multi-artist YTM strings use `, ` and ` & ` (Spotify embed uses `,\u00a0`) |
| Type | regex `"musicVideoType":"MUSIC_VIDEO_TYPE_ATV"` inside the item (appears in both the title-run `watchEndpoint.watchEndpointMusicSupportedConfigs.watchEndpointMusicConfig.musicVideoType` and the thumbnail overlay play button) |
| (ignore) | `flexColumns[2]` is a plays count (`186M plays`), thumbnails, menu |

Unfiltered-search layout differs (song items there show `Song \u2022 Artist` and **no duration**), which is why the working songs filter matters.

### 2.3 Scoring used for the measurement (also the recommendation)

For each of the top 5 candidates vs the Spotify track:

- Normalize: NFKD, strip combining accents, lowercase, `&` to `and`, punctuation to spaces.
- Title core: cut at `feat.`/`ft.`, strip trailing `- Remastered.../Live.../Radio.../Edit.../Version.../Mix...` suffixes, drop `(...)` and `[...]` groups. Token-set F1 = `title_sim`.
- Artist overlap: token-set F1 between Spotify `subtitle` artists and YTM artist segment = `artist_overlap`.
- Duration: `delta = |ytm_seconds - spotify_ms/1000|`; `duration_score = 1` at delta <= 2 s, linearly to 0 at 15 s.
- Penalty: `-0.25` if normalized YTM title contains any of `live, karaoke, cover, remix, acoustic, piano, instrumental, sped up, slowed, nightcore, lyrics, tribute, 8d`.
- `score = 0.5*title_sim + 0.3*artist_overlap + 0.2*duration_score - penalty`. Pick argmax over top 5 (not blindly rank 1).

Classification thresholds that produced the table below:

- **HIGH:** `score >= 0.85` AND `delta <= 5 s` AND `title_sim >= 0.9` AND `artist_overlap >= 0.5` AND `musicVideoType == MUSIC_VIDEO_TYPE_ATV` AND no penalty keyword.
- **LOW:** `score >= 0.6` but fails any HIGH condition (plausible match, needs review/fallback).
- **UNMATCHED:** best `score < 0.6`.

Threshold sensitivity note: track 4 (`VOGUE`, Don Toliver) scores artist F1 exactly 0.50 because YTM credits only the primary artist while Spotify lists featured acts in `subtitle`. For Rust, prefer primary-artist recall (first listed Spotify artist present in YTM artist string) or relax to `artist_overlap >= 0.34` when `title_sim == 1.0` - do not let featured-artist bookkeeping demote exact title+duration ATV hits.

Fallback if songs-filter params rot again: parse the unfiltered response, keep only items whose `flexColumns[1]` segment starts with `Song` **and** whose `musicVideoType` is ATV; duration is then unavailable from search, so rank on title+artist only and mark matches LOW. Log a metric when the filtered response contains non-song items (filter ignored) so rot is detected in the field.

### 2.4 Results - first 20 tracks of Today's Top Hits

Spotify source: embed trackList order. YTM: best-scoring candidate in songs-filter top 5. All 20 picks are `MUSIC_VIDEO_TYPE_ATV`.

| # | Spotify track | YTM match | ATV delta | Score | Rank | Class | Video id |
|---|---|---|---|---|---|---|---|
| 1 | Stop The Wedding! - Ashe | Stop The Wedding! - Ashe | 1.2 s | 1.000 | 1 | HIGH | `BVR3k32x9h0` |
| 2 | Housewife - Tate McRae | Housewife - Tate McRae | 0.2 s | 1.000 | 1 | HIGH | `FXk4oLgkKL0` |
| 3 | BbY WOW - KAROL G, Judeline, rusowsky | BbY WOW - KAROL G, Judeline & rusowsky | 0.2 s | 0.967 | 1 | HIGH | `ljAH6jNaApU` |
| 4 | VOGUE (feat. Tame Impala & FKA Twigs) - Don Toliver | VOGUE (feat. Tame Impala & FKA Twigs) - Don Toliver | 0.1 s | 0.850 | 1 | HIGH | `3WRzO0nFX4A` |
| 5 | Flower In A Hurricane (feat. ...) [GTAVI Score] - Justice | Flower In A Hurricane [From GTAVI: Original Score] (feat. King Gizzard...) - Justice, Tame Impala, SZA & GTA VI | 0.1 s | 0.935 | 2 | HIGH | `JWxoRY7AFSw` |
| 6 | Nicole Kidman - ADELA | Nicole Kidman - ADELA | 0.7 s | 1.000 | 1 | HIGH | `h-zuG75Ds-w` |
| 7 | the cure - Olivia Rodrigo | the cure - Olivia Rodrigo | 0.9 s | 1.000 | 1 | HIGH | `cmzCwz4NkOA` |
| 8 | Babydoll - Jamie Miller | Babydoll - Jamie Miller | 0.2 s | 1.000 | 1 | HIGH | `7MAs5b7EJyc` |
| 9 | Great Expectation - SIENNA SPIRO | Great Expectation - SIENNA SPIRO | 0.0 s | 1.000 | 1 | HIGH | `_5-Dzam3jPU` |
| 10 | Coming Up Roses - Harry Styles | Coming Up Roses - Harry Styles | 0.1 s | 1.000 | 1 | HIGH | `fO_Z9W1OEfs` |
| 11 | Earrings - Malcolm Todd | Earrings - Malcolm Todd | 0.5 s | 1.000 | 1 | HIGH | `BI9HQCzpDgQ` |
| 12 | Loser - Tame Impala | Loser - Tame Impala | 0.9 s | 1.000 | 1 | HIGH | `MX7FSAnRPug` |
| 13 | hate that i made you love me - Ariana Grande | hate that i made you love me - Ariana Grande | 0.1 s | 1.000 | 1 | HIGH | `-YOpbOA8-5o` |
| 14 | Go Easy (from GTAVI: The Album) - Dua Lipa | Go Easy (from GTAVI: The Album) - Dua Lipa & GTA VI | 0.5 s | 0.977 | 1 | HIGH | `eqQRPRcoIYo` |
| 15 | Man I Need - Olivia Dean | Man I Need - Olivia Dean | 0.0 s | 1.000 | 1 | HIGH | `fsGjRf-N71I` |
| 16 | Choosin' Texas - Ella Langley | Choosin' Texas - Ella Langley | 0.2 s | 1.000 | 1 | HIGH | `xukbqwRuN5w` |
| 17 | Patient Zero - Taylor Swift | Patient Zero - Taylor Swift | 0.1 s | 1.000 | 1 | HIGH | `V-uIp-WuD60` |
| 18 | DtMF - Bad Bunny | DtMF - Bad Bunny | 0.9 s | 1.000 | 1 | HIGH | `TiebZllW8As` |
| 19 | Self Aware - Temper City | Self Aware - Temper City | 0.3 s | 1.000 | 1 | HIGH | `R-hYM3BqTbA` |
| 20 | My Only Vice (feat. The Weeknd) - Justice | My Only Vice (feat. The Weeknd) - Justice, The Weeknd & GTA VI | 0.1 s | 0.980 | 1 | HIGH | `Vb8V7o5TUyg` |

Aggregates:

| Metric | Value |
|---|---|
| HIGH / LOW / UNMATCHED | **20 / 0 / 0** |
| ATV hit rate (pick is MUSIC_VIDEO_TYPE_ATV) | **20/20 (100%)** |
| Avg \|duration delta\| (HIGH) | **0.36 s** (max 1.2 s; YTM durations are whole seconds, Spotify is ms - deltas are rounding-scale) |
| Rank-1-is-best | 19/20 - scoring earned its keep on #5, where rank 1 was a messy duplicate-feat variant and the clean album candidate at rank 2 won on artist+duration |
| Latency per track (1 search POST) | avg **0.86 s**, median 0.82 s, max 1.04 s (sequential, residential connection, Dec 2026) |

Caveat on generalisation: Today's Top Hits is the easiest possible sample (current major-label masters present identically on YTM). User playlists with obscure, regional, sped-up, or officially-unavailable tracks will score lower and produce LOW/UNMATCHED rows. Re-measure accuracy on one long-tail user playlist in Phase 1 before tuning thresholds further; do not over-fit the constants below to this sample.

---

## 3. Recommendations for `src/spotify/` (Rust, ureq + serde_json)

1. **Parse:** accept `spotify:playlist:<id>` and `https://open.spotify.com/[intl-xx/]playlist/<id>[?...]`; validate `[0-9A-Za-z]{22}`; single GET to `/embed/playlist/<id>`; extract `__NEXT_DATA__` JSON; fail not-found (exit 5) if `state.data.entity.trackList` absent. No cookies, no auth headers, ever.
2. **Record per track:** `{spotify_track_id, title, artists: Vec<String>, duration_ms, explicit}`. Normalize `\u00a0` before splitting `subtitle` on commas; also split YTM artist strings on `, ` / ` & ` / ` x `. Store no preview URLs, no album (embed has none).
3. **Truncation honesty:** `track_count = len(trackList)`, `truncated = track_count == 100` (cap heuristic - a genuine exactly-100 playlist will false-positive; wording must say "may be truncated"). Surface in CLI `--json` output and TUI.
4. **Matching:** one InnerTube songs-filter search per track (query = `"{title} {artists joined}"`, params pinned to the Dec 2026 construction, with the unfiltered-fallback parser for filter rot). Score top 5 with the section 2.3 weights (0.5 / 0.3 / 0.2, penalty -0.25), prefer ATV, classify HIGH/LOW/UNMATCHED per thresholds there. Persist the chosen `videoId` + score + class; never persist expiring stream URLs (Deck invariant 10 already covers resolution at play time).
5. **Pacing:** sequential matching costs ~0.86 s/track (~86 s per 100-track import). Use bounded parallelism (start at 4 worker threads; Deck already mandates `std::thread`) plus the SQLite cache so re-imports are free. Respect `Retry-After` on 429; back off on repeated 5xx. Keep every response body out of logs beyond ids/scores.
6. **Watch items:** (a) embed JSON path is an unversioned Next.js internal - snapshot-test the parser against a recorded embed fixture and fail loudly on shape change; (b) songs-filter params rot silently - assert response items are song-type, else fall back and log; (c) InnerTube client version/key rotation - centralize both constants with a dated comment.

## 4. Limitations summary

- Embed trackList hard-caps at 100 tracks; no total-count field to detect it cleanly; Pathfinder pagination blocked (403/400) for non-browser clients as of Dec 2026.
- Embed tracks carry no album or artist ids; `subtitle` artist separator is comma+NBSP.
- Main `open.spotify.com/playlist/...` page contains no unauthenticated track data.
- Songs-filter `params` value is an unversioned protobuf blob; the previously widespread value stopped working without any error signal.
- Search song results carry duration but no album-independent stable id beyond `videoId`; ATV preference relies on `musicVideoType` inside `watchEndpointMusicSupportedConfigs`.
- Accuracy measured on one flagship 20-track sample (20/20 HIGH); long-tail accuracy unmeasured.

## 5. Reproduction

Probe scripts (Python 3 stdlib only) were run from `/tmp/deck-p0-spotify/`: embed extraction + cap tests, `pf_probe.py` (TOTP/token/Pathfinder attempt), `yt_probe*.py` (InnerTube shape + filter rot), `match20.py` (20-track scoring table; raw output `match20_out.txt`, structured `match20.json`). Re-running `match20.py` today may return a rotated playlist tracklist (Today's Top Hits updates weekly) - ids/durations in section 2.4 are the Dec 2026 snapshot.
