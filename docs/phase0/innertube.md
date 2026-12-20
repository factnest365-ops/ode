# Phase 0 Spike - YouTube Music InnerTube Feasibility

Date: 2026-12-20. Method: real live HTTP probes from this machine, Python 3 stdlib
only, zero repo dependencies. No cookies were read, hunted, or sent. Every shape
below was observed in a live response (probe dates 2026-12-20, `WEB_REMIX` unless
stated). Verdict: **GO for Phase 2 on `WEB_REMIX`**, with three locked conditions:

1. Synced (timed) lyrics: **NO-GO** - not observed on any probed track in either
   client. Ship plain lyrics only.
2. Playlist browse pagination beyond 100 tracks: **NO-GO as designed** - server
   returns at most 100 tracks in one ~2.9-3.8 MB response and exposes no
   continuation. Ingest the first 100; do not expect full >100-track playlists.
3. `ANDROID_MUSIC`: **NO-GO** - related/next schemas diverge completely
   (`elementRenderer`/`eml`), payloads are 2-4x larger and slower. One client only.

## Go / No-Go per endpoint

| Endpoint / feature | Verdict | Evidence (one line) |
|---|---|---|
| `search` songs (ATV, duration) | GO | 20 items, `MUSIC_VIDEO_TYPE_ATV`, duration in flex run, ~1.07 s / 677 KB |
| `search` videos | GO | OMV/UGC mix, duration, ~0.90 s / 555 KB |
| `search` albums | GO | Correct param is `EgWKAQIYAw%3D%3D` (v24); ~0.72 s / 181 KB, 6 hits |
| `search` artists | GO | `UC...` browseIds, no watch endpoint; ~0.62 s / 37 KB, 4 hits |
| `search` playlists | GO | Item `VL...` browseId; ~0.97 s / 555 KB, 20 hits |
| `search` pagination | GO | `{continuation}` -> `continuationContents.musicShelfContinuation`, 20 more, ~0.99 s / 489 KB; dedupe (3/20 overlap with page 1) |
| `browse` playlist (<=100) | GO | All tracks + durations in one response, 1.07-1.71 s / 0.8-3.8 MB - passes the <3 s / 100-track gate |
| `browse` playlist >100 pagination | NO-GO | 8 playlists (incl. "Top 500"/"TOP1000" titled) all capped at exactly 100, `collapsedItemCount: 100`, no `continuations` |
| `browse` album (`MPREb_...`) | GO | 13 tracks with durations, ~0.90 s / 791 KB; tracks are OMV ids (see gotcha) |
| `browse` artist (`UC...`) | GO | Immersive header + shelves, ~1.05 s / 1.95 MB |
| `browse` moods index | GO | 49 categories with required `params`, ~0.45 s / 55 KB |
| `browse` mood category | GO (heavy) | 310 playlists, ~2.60 s / 8.26 MB, no continuation - take first N client-side |
| `next` radio/automix seed | GO | `RDAMVM<videoId>` + `enablePersistentPlaylistPanel`, 50 items, ~1.50 s / 2.06 MB |
| `next` radio continuation | GO | `{continuation}` -> `continuationContents.playlistPanelContinuation`, 49 new items, ~1.38 s / 1.38 MB |
| `next` video-only (no playlistId) | NO (insufficient) | 1-item panel only, ~0.50 s / 65 KB - not a radio queue |
| `related` tab (WEB_REMIX) | GO | Discovered browseId from `/next` tabs; 28 ATV songs, no durations, ~0.92 s / 1.51 MB |
| `lyrics` tab (WEB_REMIX) | GO (plain only) | Discovered browseId; plain text run, ~0.29-0.35 s / 3.4-6.0 KB |
| Synced/timed lyrics | NO-GO | No `syncedLyricsRenderer` on 3 tracks in `WEB_REMIX`, none in `ANDROID_MUSIC` either |
| `ANDROID_MUSIC` (any) | NO-GO | Different schemas, 2-4x bytes/time (related 2.34 s / 6.48 MB) |
| Unauthenticated library browse | GO (detectable) | HTTP 200 + sign-in `messageRenderer` (not an error) - see cookie section |
| Cookie-auth (`SAPISIDHASH`) | UNTESTED LIVE | Formula documented below; must be validated in Phase 2 with a user-supplied cookie |

## Common request shape (all probes)

```http
POST https://music.youtube.com/youtubei/v1/{search|browse|next}?alt=json&key=AIzaSyC9XL3ZjWddXya6XTrdJ
Content-Type: application/json
User-Agent: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36
Origin: https://music.youtube.com
X-Origin: https://music.youtube.com
```

- The `key` is **optional**: the same search without `?key=` returned 200
  (1178 ms / 802465 B vs 1047 ms / 802810 B with key). Ship with the key anyway.
- `clientVersion` was extracted live from `https://music.youtube.com/` HTML
  (`INNERTUBE_CLIENT_VERSION`) on 2026-12-20: **`1.20261213.16.00`**. It will
  drift; Phase 2 should re-extract periodically or tolerate server-side bumps.
- Body always merges this context (per-request fields on top):

```json
{
  "context": {
    "client": {
      "clientName": "WEB_REMIX",
      "clientVersion": "1.20261213.16.00",
      "hl": "en",
      "gl": "US",
      "platform": "DESKTOP",
      "utcOffsetMinutes": 0
    },
    "user": { "lockedSafetyMode": false }
  }
}
```

### Minimal payloads per call

```json
// search songs
{"query": "daft punk get lucky", "params": "EgWKAQIIAw%3D%3D"}
// search continuation (page 2+)
{"continuation": "<token from continuations[0].nextContinuationData.continuation>"}
// browse playlist / album / artist (params optional for playlist+album)
{"browseId": "VLPLxA687tYuMWjrFhZTNBtk13YUL2TkwUnU"}
{"browseId": "MPREb_K8qWMWVqXGi"}
// browse artist
{"browseId": "UCRr1xG_2WIDs18a6cIiCxeA"}
// browse moods index, then category (params REQUIRED for category)
{"browseId": "FEmusic_moods_and_genres"}
{"browseId": "FEmusic_moods_and_genres_category", "params": "ggMPOg1uX1JOQWZFeDByc2Jm"}
// radio seed (ATV video id)
{"videoId": "4D7u5KF7SP8", "playlistId": "RDAMVM4D7u5KF7SP8", "enablePersistentPlaylistPanel": true, "isWatchEndpointMusicSupported": true, "playerParams": "0gcJCTcC0OBS9m0t"}
// radio continuation
{"continuation": "<token from continuations[0].nextRadioContinuationData.continuation>"}
// lyrics / related (browseIds discovered from /next tabs tabRenderer endpoints - NOT synthesized)
{"browseId": "MPLYt_K8qWMWVqXGi-8"}
{"browseId": "MPTRt_K8qWMWVqXGi-8"}
```

Do **not** add `videoId` next to a radio `continuation`: that returned a truncated
2-item panel (incl. an `automixPreviewVideoRenderer`) with no further continuation.
`{continuation}` alone and `{playlistId, continuation}` both returned 49 items.

## Search

Endpoint `search`, query probed: `daft punk get lucky`. Filter `params` are a
protobuf field repeated in base64; decoded pattern is `12 05 8a01 02 <field> 03`
so only the field byte changes:

| Filter | params | Field | Result |
|---|---|---|---|
| songs | `EgWKAQIIAw%3D%3D` | 0x08 | 20 ATV songs, duration present |
| videos | `EgWKAQIQAw%3D%3D` | 0x10 | 20 videos, OMV+UGC, duration |
| artists | `EgWKAQIgAw%3D%3D` | 0x20 | 4 artists, no watch endpoint |
| albums | `EgWKAQIYAw%3D%3D` | 24 (0x18) | 6 albums. **Locked by brute force**: v8=songs again, v48/v56=empty 3317 B, v0=unfiltered |
| playlists | `EgWKAQIoAw%3D%3D` | 0x28 | 20 playlists with `VL...` ids |

Unknown/invalid params are **silently ignored** (server returns unfiltered mixed
results, HTTP 200). Phase 2 must validate a filtered response by its label /
`browseId` prefix / video type, never trust `params`.

Paths (`contents.tabbedSearchResultsRenderer.tabs[0].tabRenderer.content`):

- Filtered: `sectionListRenderer.contents[0].musicShelfRenderer`
  `{contents[], continuations[0].nextContinuationData.continuation (560 chars)}`.
  Page 2+ response instead puts items under
  `continuationContents.musicShelfContinuation{contents[], continuations[]}`.
- Unfiltered: `sectionListRenderer.contents[]` = 29 sections, first is a
  `musicCardShelfRenderer`, rest are 1-item `itemSectionRenderer`s whose type
  label lives in `flexColumns[1]` (`Song • ...`, `Video • ...`, `Album • ...`).

Per-item (`musicResponsiveListItemRenderer`):

- Title: `flexColumns[0].text.runs[0].text`
- Artists/album/duration (filtered songs/videos): `flexColumns[1].text.runs[]`
  joined on `" • "`; **duration is the last run** (e.g. `"6:10"`). Unfiltered
  songs have no duration: flexColumns[1] is `"Song • <artists>"`, flexColumns[2]
  is `"1.9B plays"`.
- Video id + type (canonical path, use this one):
  `overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.videoId`
  and sibling `.watchEndpointMusicSupportedConfigs.watchEndpointMusicConfig.musicVideoType`
  (`MUSIC_VIDEO_TYPE_ATV` | `..._OMV` | `..._UGC` | `..._PODCAST_EPISODE`).
  The same endpoint is duplicated on the flexColumns[0] title run.
- Artwork: `thumbnail.musicThumbnailRenderer.thumbnail.thumbnails[]`
  `{url,width,height}` - songs 60/120, videos 400x225, playlists 192/576/1200,
  artists 60/120.
- Album item: `navigationEndpoint.browseEndpoint.browseId = MPREb_...` (pageType
  `MUSIC_PAGE_TYPE_ALBUM`), plus `watchPlaylistEndpoint.playlistId = OLAK5uy_...`
  in the same item's navigation endpoint.
- Playlist item: item-level `navigationEndpoint.browseEndpoint.browseId = VL<id>`
  (pageType `MUSIC_PAGE_TYPE_PLAYLIST`); also `watchPlaylistEndpoint.playlistId =
  PL...` (no `VL` prefix). **Use the item-level endpoint** - flexColumns[1] runs
  carry the *owner's* `UC...`, not the playlist.
- Artist item: no `watchEndpoint`; `navigationEndpoint.browseEndpoint.browseId =
  UC...`, pageType `MUSIC_PAGE_TYPE_ARTIST`; flexColumns[1] = `"Artist • 75.3M
  monthly audience"`.

Verified seed track used throughout: `4D7u5KF7SP8` = "Get Lucky (feat. Pharrell
Williams and Nile Rodgers)", ATV, 6:10, album `MPREb_K8qWMWVqXGi`.

## Browse

### Playlist (`VL...` / `RDCLAK5uy_...`)

`contents...musicPlaylistShelfRenderer{playlistId (PL...), collapsedItemCount,
contents[], targetId}`. Top-level `header` is `null`; playlist title/owner/artwork
come from `microformat.microformatDataRenderer{title, description ("Playlist •
Revive Music"), thumbnail.thumbnails[] (1200), urlCanonical}`.

Track item: flexColumns = `[title, artist, "" (empty album col)]`; duration in
`fixedColumns[0].musicResponsiveListItemFixedColumnRenderer.text.runs[0].text`
(accessibility label `"4 minutes, 36 seconds"`); watch endpoint carries
`{videoId, playlistId, playlistSetVideoId, musicVideoType: MUSIC_VIDEO_TYPE_OMV}`,
thumbs `i.ytimg` 400x225.

**100-track cap (hard evidence):** "Top 100 Songs of 2025" (1269 ms / 3.07 MB),
"Today's Hits" (1290 ms / 3.05 MB), and six titled 500/1000 track lists
("500 Greatest Love Songs", "Spotify Top 500...", "Rolling Stone 500...",
"Tomorrowland TOP1000", "THE LONGEST MIXTAPE - 1000 Songs") **all** returned
`collapsedItemCount: 100`, 101 shelf contents (=100 tracks + 1), and **no
`continuations` key at all** (1186-1935 ms, 2.87-3.84 MB). There is no token to
paginate with. `collapsedItemCount` is therefore not a trustworthy total either.
Phase 2: ingest first 100, mark `truncated: true` when count == 100.

### Album (`MPREb_...`)

`browseId` alone suffices (the `params` variant `ggMrGilpTEFLNXV5X...` = base64
of the `OLAK5uy_...` id returned a byte-identical 790 KB body). `header` is
`null`; title from `microformat.microformatDataRenderer{title: "Random Access
Memories", description: "Album • Daft Punk", ogType: "music.album",
urlCanonical: ...playlist?list=OLAK5uy_kNhM2ya...}`. Shelf is
`musicShelfRenderer` with 13 tracks: flexColumns `[title, artist, "plays"]`,
duration again in `fixedColumns[0]...runs[0].text`. The same response also embeds
11 related-album `musicTwoRowItemRenderer`s - drop them.

**OMV gotcha:** album-browse track ids are OMV versions and differ from search:
browse "Get Lucky" = `IluRBvnYMoY` (OMV) vs search ATV `4D7u5KF7SP8`. The
Spotify matcher (which requires ATV official audio) must take ids from
**filtered song search**, not from album/playlist browse.

### Artist (`UC...`)

`header.musicImmersiveHeaderRenderer.title.runs[0].text`,
`.subscriptionButton.subscribeButtonRenderer{subscriberCountText "7.24M",
channelId}`. Note: `channelId` (`UC_kRDKYrUlrbtrSiyu5Tflg`) differs from the
requested browseId (`UCRr1xG_2WIDs18a6cIiCxeA`) - browse with the search-result
id, not the header channelId. Contents hold many shelves; the "Top songs" shelf
title run links to a `VLOLAK5uy_...` playlist with `params: "ggMCCAI%3D"` for
"Show all". Discography `musicTwoRowItemRenderer`s navigate via
`MPREb_...` + `params` (base64 of OLAK id); direct MPREb browse without params
works, so the params can be dropped.

### Moods & genres

Index: `contents.singleColumnBrowseResultsRenderer.tabs[0].tabRenderer.content.
sectionListRenderer.contents[].gridRenderer.items[]` = 49
`musicNavigationButtonRenderer{buttonText.runs[0].text, clickCommand.
browseEndpoint{browseId: "FEmusic_moods_and_genres_category", params}}`.
First entries: Chill `ggMPOg1uX1JOQWZFeDByc2Jm`, Commute `ggMPOg1uX044Z2o5WERLckpU`,
Energize `ggMPOg1uX2lRZUZiMnNrQnJW`, Feel good `ggMPOg1uXzZQbDB5eThLRTQ3`, Focus
`ggMPOg1uX0NvNGNhWThMYWRh`. Category browse (params required) returns
`header.musicHeaderRenderer.title.runs[0].text = "Chill"` plus 310
`musicTwoRowItemRenderer` playlists (`VL`+`RDCLAK5uy_...` ids, subtitle
`"Playlist • YouTube Music"`), no continuation, 8.26 MB - parse scoped and keep N.

## Next: radio, tabs, lyrics, related

Radio seed payload above (`RDAMVM<videoId>`, `enablePersistentPlaylistPanel:
true`) returns `contents...playlistPanelRenderer`:

- `contents[]` of `playlistPanelVideoRenderer`: `title.runs[0].text`,
  `lengthText.runs[0].text` (duration), `navigationEndpoint.watchEndpoint.videoId`,
  `selected: bool` on the seed item, `longBylineText.runs[]` = artist (UC nav) •
  album (MPREb nav) • year, thumbnails 60/120.
- `playlistId: "RDAMVM..."`, `isInfinite: true`, and
  `continuations[0].nextRadioContinuationData.continuation` (82 chars,
  e.g. prefix `CDISNRILUHZNNzlESjJQbU0iEVJEQU1WTTREN3U1S0Y3U1A4...`).
- Continuation POST `{continuation}` -> top-level `continuationContents.
  playlistPanelContinuation{contents[49], playlistId, isInfinite,
  continuations[0].nextRadioContinuationData...}` (~1.38 s / 1.38 MB per page).
- `next` with only `{videoId}` returns a 1-item panel (0.50 s / 65 KB) - looks
  like a radio response but is not. Always seed with `RDAMVM<id>`.
- `currentVideoEndpoint.watchEndpoint{videoId, playlistId, index,
  playlistSetVideoId}` echoes the seed; use it to verify.

Tab browseIds are discovered **inside the `/next` response** as nested
`tabRenderer.endpoint.browseEndpoint` values (there is no `tabsSheetRenderer` key
in WEB_REMIX JSON text):

- Lyrics: `MPLYt_<albumShortId>-<n>`, pageType `MUSIC_PAGE_TYPE_TRACK_LYRICS`
- Related: `MPTRt_<albumShortId>-<n>`, pageType `MUSIC_PAGE_TYPE_TRACK_RELATED`

The suffix is **not** a videoId (Get Lucky: `MPLYt_K8qWMWVqXGi-8` =
`MPREb_K8qWMWVqXGi` minus prefix, plus `-8`). Other tracks confirmed the pattern:
Weeknd `MPLYt_FWIMEPTHFsY-18`, Coldplay `MPLYt_U4m9ZEeYxdi-5`. Synthesized ids
(`MPLYt_4D7u5KF7SP8`) return HTTP 200 with a ~1.9 KB `messageRenderer`-only body -
a silent failure shape; Phase 2 must discover per track and treat
messageRenderer-only as miss.

Lyrics body (all 3 tracks, WEB_REMIX): `contents.sectionListRenderer.contents[0].
musicDescriptionShelfRenderer.description.runs[0].text` - one run, plain text
(lines separated by `\n`; the Weeknd body used `\r\n` - normalize). Sizes
5970 B / 5084 B / 3357 B, 286-350 ms. No `lyricsRenderer`, no
`syncedLyricsRenderer`, in WEB_REMIX **or** ANDROID_MUSIC (same browseId, 8271 B,
same plain shape). Timed lyrics are not available through either probed client.

Related body (WEB_REMIX): 28 `musicResponsiveListItemRenderer` songs, flexColumns
`[title, artist, album]`, **no duration anywhere**, all ATV, plus 32 playlist
twoRows (drop). ANDROID_MUSIC same id: completely different schema
(`contents...elementRenderer` -> `newElement` -> `music_list_item_carousel.eml`
-> `model.musicListItemCarouselModel.items[]` with onTap watch commands), 2.34 s /
6.48 MB. This divergence is why ANDROID_MUSIC is NO-GO.

## Cookie-auth contract and unauthenticated fallback

**Not live-tested** (no cookie may be read from disk in this spike). The contract
below is the documented YouTube Music web contract; Phase 2 must validate it with
a user-supplied cookie before relying on library sync. Required headers:

```http
Cookie: SAPISID=<sapid>; __Secure-3PAPISID=<...>; SID=<...>; HSID=<...>; SSID=<...>; APISID=<...>; __Secure-1PSID=<...>
Authorization: SAPISIDHASH <unix_seconds>_<sha1_hex>
Origin: https://music.youtube.com
X-Origin: https://music.youtube.com
X-Goog-AuthUser: 0
X-Goog-Api-Key: AIzaSyC9XL3ZjWddXya6XTrdJ
```

`SAPISIDHASH` formula (verified computationally with a dummy value, not a real
cookie): `sha1("<ts> <SAPISID> https://music.youtube.com")` hex, header value
`SAPISIDHASH <ts>_<hex>`. Dummy check: ts `1700000000`, SAPISID
`EXAMPLE_SAPISID_VALUE_NOT_REAL` -> `SAPISIDHASH
1700000000_5c020344c5720d1c3af9787c6d3b420cc571ea2a`. Never log/print the cookie or
the hash input; keep the existing spec rules (<=1 req/s + jitter + backoff +
circuit breaker, results cached in `yt_sync_cache`).

Unauthenticated fallback (verified live, all HTTP 200, no `error` key):

| browseId | ms / B | Prompt text |
|---|---|---|
| `FEmusic_liked_videos` | 262 / 4139 | "Explore your favorites" |
| `FEmusic_history` | 278 / 4258 | "Sign in to view your history" |
| `FEmusic_library_landing` | 305 / 4144 | (same shape) |

Shape: `contents.singleColumnBrowseResultsRenderer.tabs[0].tabRenderer.content.
sectionListRenderer.contents[0].itemSectionRenderer.contents[0].messageRenderer`
`{text.runs[0].text, subtext..."Sign in to access tracks that you liked or
saved", button.buttonRenderer.navigationEndpoint.signInEndpoint: {hack: true}}`.
Detection rule for `sync.rs`: presence of `signInEndpoint` / "Sign in" text =
auth-required state (exit code 3 path), **not** an empty library. The same
messageRenderer-only shape is also the silent-miss signal for bad browseIds.

## JSON paths for `src/ytmusic/parse.rs` (compact structs)

```rust
// shared item core (search songs/videos/albums/playlists/artists, related)
struct RespItem {
    title: String,                 // flexColumns[0].text.runs[0].text
    flex1: Vec<String>,            // flexColumns[1].text.runs[].text (artists/album/duration-or-plays by position)
    flex_last_is_duration: bool,   // true only for filtered songs/videos; last run matches ^\d+:\d{2}$
    video_id: Option<String>,      // overlay...musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.videoId
    video_type: Option<String>,    // ...watchEndpointMusicConfig.musicVideoType (ATV|OMV|UGC|...)
    browse_id: Option<String>,     // item-level navigationEndpoint.browseEndpoint.browseId (VL|MPREb|UC)
    playlist_id: Option<String>,   // watchPlaylistEndpoint.playlistId (PL|OLAK) when present
    thumb: Option<String>,         // thumbnail.musicThumbnailRenderer.thumbnail.thumbnails[] - pick ~120/544/576 by width
}
// playlist/album shelf track
struct ShelfTrack {
    title: String, artist: String,        // flexColumns[0..2]
    duration: String,                      // fixedColumns[0]...text.runs[0].text
    video_id: String, video_type: String,  // OMV on browse - do not feed ATV matcher
}
// radio panel item
struct PanelTrack {
    title: String,                 // playlistPanelVideoRenderer.title.runs[0].text
    duration: String,              // .lengthText.runs[0].text
    video_id: String,              // .navigationEndpoint.watchEndpoint.videoId
    byline: Vec<String>,           // .longBylineText.runs[].text (artist • album • year)
    selected: bool,
}
// containers
// search p1:   contents.tabbedSearchResultsRenderer.tabs[0].tabRenderer.content.sectionListRenderer.contents[0].musicShelfRenderer (+ .continuations[0].nextContinuationData.continuation)
// search p2+:  continuationContents.musicShelfContinuation.{contents, continuations}
// playlist:    contents...musicPlaylistShelfRenderer.{contents, collapsedItemCount} (+ microformat.microformatDataRenderer for title/art)
// album:       contents...musicShelfRenderer.contents (+ microformat...)
// artist:      header.musicImmersiveHeaderRenderer.title.runs[0].text
// moods idx:   ...gridRenderer.items[].musicNavigationButtonRenderer.{buttonText.runs[0].text, clickCommand.browseEndpoint.{browseId,params}}
// mood cat:    header.musicHeaderRenderer.title.runs[0].text + grid of musicTwoRowItemRenderer (nav browseId)
// radio p1:    contents...playlistPanelRenderer (continuations[0].nextRadioContinuationData.continuation)
// radio p2+:   continuationContents.playlistPanelContinuation (same fields)
// lyrics:      contents.sectionListRenderer.contents[0].musicDescriptionShelfRenderer.description.runs[0].text
// unauth:      ...messageRenderer.button...signInEndpoint -> AuthRequired
```

Drop on parse: `trackingParams`, `clickTrackingParams`, menus, `loggingContext`,
`serializedShareEntity`, accessibility labels (except duration fallback). Responses
run 0.5-8.3 MB; parse scoped and release the raw body immediately (memory gate).

## Measured latency / size (selected, WEB_REMIX unauth)

| Call | ms | Bytes |
|---|---|---|
| search unfiltered | 1067 | 725303 |
| search songs (+page 2) | 1074 (986) | 677342 (489468) |
| search videos / artists | 898 / 622 | 555379 / 36517 |
| search albums (v24 param) | 717 | 180696 |
| search playlists | 972 | 554518 |
| browse playlist 100 tracks | 1186-1935 | 2873906-3835815 |
| browse album MPREb (13 tracks) | 897 | 790578 |
| browse artist | 1054 | 1946104 |
| browse moods index / category Chill | 447 / 2604 | 54544 / 8255642 |
| next radio seed / continuation | 1497 / 1379 | 2057011 / 1379809 |
| browse lyrics (3 tracks) | 286-350 | 3357-5970 |
| browse related | 924 | 1509033 |
| browse library unauth (3 ids) | 262-305 | 4139-4258 |
| (contrast) ANDROID_MUSIC next / related | 2787 / 2343 | 4211966 / 6477254 |

Probe scripts and raw responses were throwaway-only (`/tmp/deck-p0-innertube/`),
not committed.

## Gotchas / fallbacks for Phase 2

1. Invalid search `params` silently degrade to unfiltered (HTTP 200). Validate
   by label/type/prefix; albums param is `EgWKAQIYAw%3D%3D`.
2. Browse playlist/album tracks are OMV ids; only filtered song search yields
   ATV. Spotify matching must search, not browse.
3. Playlist browse caps at 100 tracks with no continuation - set a truncated
   flag at exactly 100; the spec's <3 s budget still holds (max seen 1.94 s).
4. Duration location varies by surface: filtered-search flexColumns[1] last run;
   browse shelves `fixedColumns[0]`; radio `lengthText`; related/unfiltered/top-artist
   items have none (resolve later via stream, never persist URLs).
5. Lyrics/related browseIds must be discovered from `/next` tabs
   (`MPLYt_`/`MPTRt_` + album short id + `-<n>`); synthesized ids fail silently
   (200 + messageRenderer). Same silent shape = unauth library. One detector
   (`messageRenderer` + signInEndpoint) covers auth-expired and bad-id.
6. Radio seed needs `playlistId: RDAMVM<videoId>`; videoId-only gives a 1-item
   panel. Never mix `videoId` into a continuation POST. Search continuations
   overlap page 1 (3/20) - dedupe by videoId.
7. Album/playlist browse `header` is null - take title/artwork from
   `microformat.microformatDataRenderer`. Artist browseId != header channelId.
8. Normalize lyric line endings (`\n` and `\r\n` both observed).
9. Payloads are fat (menus/tracking per item). Scoped serde extraction only;
   mood category (8.26 MB) and artist (1.95 MB) must not be retained whole.
10. `clientVersion` drifts - re-extract from the homepage HTML when the server
    starts rejecting the pinned value; keep the 1 req/s cached discipline for
    all cookie-auth reads (untested live - validate first in Phase 2).
