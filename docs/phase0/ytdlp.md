# Phase 0 Spike - yt-dlp On-Demand Resolution and Peak RSS

- Date: 2026-12-20, 17:31-17:39 IST, this Mac
- Host: macOS 27.2.1 (26B131), Darwin 27.2.0 arm64, Apple Silicon (arm64)
- `yt-dlp 2026.10.26` at `/opt/homebrew/bin/yt-dlp` (pip build, `stable@2026.10.26 [c91f8de0b]`)
- Python 3.15.2 (CPython arm64), `mpv v0.41.0` at `/opt/homebrew/bin/mpv`
- `deno 2.9.8`, `node v26.8.2` both on PATH (`/opt/homebrew/bin/`)
- Throwaway scripts and raw logs: `/tmp/deck-p0-ytdlp/measure.py`, `measure2.py`, `raw.txt`, `raw2.txt` (not committed)
- Spec reference: `docs/v1-spec.md` sections 3, 9 Phase 0 item 2, invariant 5/10 in `AGENTS.md`

## Verdict

GO, with two mandatory Phase 1 safeguards:

1. Transient peak RSS during a resolve is large (see RSS section): ~86-89 MiB with `--no-js-runtimes`, ~290 MiB max-single-process (Python + deno tree peaking at ~403 MiB summed `ps` RSS) with the default JS runtime path. Idle after exit is 0 MB - the process is fully reaped every time. Deck must serialize resolves (never run two in parallel) and must not count the transient spike against the playing-RSS budget, only against a separate resolve-spike budget.
2. JS challenge solving is NOT clean on this host today: both the `deno` and `node` providers in `yt_dlp_ejs 0.8.0` fail against the current player JS, and resolution only succeeds via fallback player clients (visionos / tv / m3u8). The fast path `--no-js-runtimes` gives the same `bestaudio` URL in roughly half the time and a third of the peak RSS. Use it as primary, retry once without it on failure.

## 1. Main measurement - 3 tracks x 3 runs (as tasked)

Command per run (exact):

```sh
/usr/bin/time -l yt-dlp -f bestaudio -g --no-playlist --no-warnings https://music.youtube.com/watch?v=<id>
```

Wall time is the Python `time.time()` around the subprocess; RSS is the macOS `time -l` line `maximum resident set size` (bytes). MiB = bytes / 1048576. Run 1 per track is the first resolve of the script (cold-ish: OS page cache and DNS already warmed by earlier pilot runs; no `purge` was run because that needs sudo - see Limitations). Runs 2-3 are warm. Every run: exit 0, exactly 1 stdout line (the URL), empty stderr, zero lingering yt-dlp processes afterwards.

| Track | Run | Wall (s) | Peak RSS (bytes) | Peak RSS (MiB) | Exit |
|---|---|---:|---:|---:|---:|
| `dQw4w9WgXcQ` | 1 (cold-ish) | 4.21 | 305,577,984 | 291.42 | 0 |
| `dQw4w9WgXcQ` | 2 | 4.04 | 306,774,016 | 292.56 | 0 |
| `dQw4w9WgXcQ` | 3 | 4.16 | 305,070,080 | 290.94 | 0 |
| `60ItHLz5WEA` | 1 (cold-ish) | 4.16 | 305,627,136 | 291.47 | 0 |
| `60ItHLz5WEA` | 2 | 4.07 | 306,790,400 | 292.58 | 0 |
| `60ItHLz5WEA` | 3 | 4.71 | 304,611,328 | 290.50 | 0 |
| `hLQl3WQQoQ0` | 1 (cold-ish) | 4.20 | 305,627,136 | 291.47 | 0 |
| `hLQl3WQQoQ0` | 2 | 3.89 | 306,118,656 | 291.94 | 0 |
| `hLQl3WQQoQ0` | 3 | 4.92 | 304,480,256 | 290.38 | 0 |

Range: wall 3.89-4.92 s (median 4.16 s, mean 4.26 s), peak RSS 304,480,256-306,790,400 bytes (290.38-292.58 MiB). Cold vs warm difference is negligible (no run is an outlier) - yt-dlp is a fresh Python process per invoke, so per-process startup dominates and the network calls dominate the rest.

Startup-only baseline, same method, `yt-dlp --version` x5: wall 0.33 s every run, peak RSS 56,721,408-57,032,704 bytes (54.09-54.39 MiB). So ~0.33 s / ~54 MiB is the interpreter + import floor; everything above that is extraction + JS challenge work.

Important: these 9 runs used the host's default yt-dlp config (see User Config Hazard). The `--ignore-config` variant below is within noise of these numbers.

## 2. Variant matrix - what actually moves latency and RSS

Same track (`dQw4w9WgXcQ`), 3 runs each, `/usr/bin/time -l`:

| Variant | Args added | Wall (s) | Peak RSS (bytes / MiB) | Exit | URL itag |
|---|---|---|---|---|---|
| B: ignore config | `--ignore-config` | 3.45, 3.69, 4.10 | 303,284,224-305,774,592 (289.23-291.61 MiB) | 0 | 251 |
| C: no JS runtimes | `--ignore-config --no-js-runtimes` | 2.25, 2.10, 2.00 | 90,554,368-92,979,200 (86.36-88.67 MiB) | 0 | 251 |
| D: node JS runtime | `--ignore-config --js-runtimes node` | 5.17, 6.77, 4.42 | 304,201,728-306,102,272 (290.11-291.92 MiB) | 0 | 251 |

Variant C generalised to the other two tracks (1 run each, with `--` before the URL): `60ItHLz5WEA` 2.95 s / 93,208,576 bytes (88.89 MiB), `hLQl3WQQoQ0` 2.29 s / 91,488,256 bytes (87.25 MiB), both exit 0, 1 line, itag 251.

Why the RSS cliff: with a JS runtime enabled, yt-dlp spawns `deno` (and `node` too in variant D) to solve JS challenges. Tree-only sampling (poll `ps` every 20 ms, follow descendants of the yt-dlp root pid):

| Variant | Python peak | deno peak | node peak | Max summed tree RSS in one poll |
|---|---|---|---|---|
| B ignore-config | 120,528 KB (117.7 MiB) | 295,040 KB (288.1 MiB) | - | 412,576 KB (402.9 MiB) |
| D + node | 128,560 KB (125.5 MiB) | 294,832 KB (287.9 MiB) | 281,264 KB (274.7 MiB) | 413,776 KB (404.1 MiB) |
| Default config | 120,080 KB (117.3 MiB) | 295,968 KB (289.0 MiB) | - (not spawned) | 413,648 KB (404.0 MiB) |

Notes on the two RSS numbers:

- `/usr/bin/time -l` on macOS reports roughly the max single-process peak (deno ~288 MiB), not the tree sum. The summed `ps` RSS (~403 MiB) double-counts shared pages between Python and deno, so treat it as an upper-bound footprint of the resolve spike, not a precise footprint. Either way the spike is transient and the tree is gone at exit.
- A trivial `uname`/`file` grandchild (yt-dlp probing the platform) appeared in samples at <= 0.4 MiB.
- Variant D tried deno first, failed, then node, failed (section 3), so it pays both spikes and the most wall time. There is no benefit to `--js-runtimes node` on this host today.

Deck implication: serialize resolves. Two concurrent default-path resolves could transiently sum to ~800 MiB of `ps` RSS. With variant C the spike is ~87 MiB and short, but serialize anyway - it also protects against IP-level throttling.

## 3. JS / n-sig / cipher - NOT clean on this host

Verbose run (`-v`, `--ignore-config`, default JS path), relevant lines verbatim (challenge payloads elided):

```text
[debug] JS runtimes: deno-2.9.8
[debug] [youtube] [jsc] JS Challenge Providers: bun (unavailable), deno, node (unavailable), quickjs (unavailable)
[youtube] dQw4w9WgXcQ: Downloading tv samsung player API JSON
[youtube] dQw4w9WgXcQ: Downloading visionos player API JSON
[youtube] [jsc:deno] Solving JS challenges using deno
[debug] [youtube] [jsc:deno] Using challenge solver lib script v0.8.0 (source: python package, variant: minified)
[debug] [youtube] [jsc:deno] Running deno: deno run --ext=js --no-code-cache --no-prompt --no-remote --no-lock --node-modules-dir=none --no-config --no-npm --cached-only -
WARNING: [youtube] [jsc] Error solving 2 challenge requests using "deno" provider: Error running deno process (returncode: 1): error: Uncaught (in promise) TypeError: a.addOnDisposeCallback is not a function
WARNING: [youtube] dQw4w9WgXcQ: Signature solving failed: Some formats may be missing.
WARNING: [youtube] dQw4w9WgXcQ: n challenge solving failed: Some formats may be missing.
[youtube] dQw4w9WgXcQ: Downloading m3u8 information
[info] dQw4w9WgXcQ: Downloading 1 format(s): 251
```

- Player JS at test time: `/s/player/32ecd6ef/player_es6_tcl.vflset/en_US/base.js` (variant forced to "main").
- Only `deno` is enabled by default in this yt-dlp build. `node` is present on PATH but listed unavailable until `--js-runtimes node` is passed (variant D then lists `JS runtimes: deno-2.9.8, node-26.8.2`).
- Variant D: deno fails with the same `addOnDisposeCallback` TypeError, then node is tried (`node --permission -`, solver lib v0.8.0) and also fails: `Error running node process (returncode: 1): <anonymous_script>:4265 ...` (stack truncated in capture; same solver-core failure). Then the same Signature/n warnings, then m3u8 fallback, then format 251.
- Resolution still succeeds (exit 0, correct audio URL) because the visionos/tv player API JSON and the m3u8 manifest provide formats that do not need the solved sig/n challenges. `--no-warnings` (used in the main matrix) hides all of this - Deck will see clean stderr and a good URL.
- Variant C (`--no-js-runtimes`) skips the doomed solver entirely: `JS runtimes: none (disabled)`, one deprecation WARNING ("YouTube extraction without a JS runtime has been deprecated, and some formats may be missing"), then visionos + m3u8, format 251. This is the fastest and leanest path today, but upstream explicitly deprecates it - some future player/client combination may require JS solving. Hence the recommended retry-once-with-JS fallback in Phase 1, and a re-test of this spike on every yt-dlp/deno/ejs upgrade. The deno failure looks like version skew between deno 2.9.8 and the ejs 0.8.0 core script, not a Deck problem.

## 4. Output URL format and expiry

All 9 main runs and all variant runs returned exactly one line matching:

```text
https://rr10---sn-ci5gup-pmjes.googlevideo.com/videoplayback?expire=1797789756&ei=<redacted>&ip=<redacted>&id=<redacted>&itag=251&source=youtube&requiressl=yes&...
```

(Full signed URLs are deliberately not committed: they embed the client IP and die in ~6 h. Structure and parameters are what Phase 1 needs.)

- Host: `*.googlevideo.com` (`rr10---sn-ci5gup-pmjes`, `rr4---sn-ci5gup-pmjr`, `rr6---sn-ci5gup-pmjk` observed across tracks).
- `itag=251`, `mime=audio/webm` on every run. Per `--dump-single-json` (section 7): format 251 = webm, `acodec=opus`, `vcodec=none`, abr 128.93 kbps, asr 48000 Hz, protocol https, filesize_approx 3,433,744 bytes for `dQw4w9WgXcQ` (213 s).
- Expiry: `expire` minus resolve time was 21,597-21,598 s in every main run, i.e. URLs are issued with `expire = issue_time + 21600 s` = exactly 6.00 h. The `curl -I` capture later showed `Cache-Control: private, max-age=21219` consistent with that window counting down.
- Query parameters present (39-41 keys): `bui c clen cps dur ei epbp expire fexp fvip gir id initcwndbps ip itag keepalive lmt lsig lsparams met mh mime mm mn ms mt mv mvi pcm2 pl requiressl rms rqh sig source sparams spc svpuc txp vprv xpc` (plus `pcm2cms` on `hLQl3WQQoQ0`).
- Deck rule confirmed: never persist these. Store canonical video id / watch URL only, resolve at play time, prefetch at most 1 ahead, re-resolve once on 403/playback error. A 6 h expiry also means a pre-resolved URL used promptly is safe, but persisting across sessions is still wrong (IP binding via `ip=` param).

## 5. Errors - exit codes and exact stderr (for Phase 1 mapping)

yt-dlp itself only distinguishes 0 / 1 / 2 here. Deck must map by stderr substring, not by exit code alone. Success criterion for the resolver: exit 0 AND exactly one non-empty stdout line starting with `https://`.

| Case | Command URL | Wall | yt-dlp exit | stderr (verbatim) | Recommended Deck mapping |
|---|---|---:|---:|---|---|
| Nonexistent id | `watch?v=AAAAAAAAAAA` | 1.38 s | 1 | `ERROR: [youtube] AAAAAAAAAAA: This video is unavailable` | exit 5 (not found), skip track cleanly |
| Nonexistent id 2 | `watch?v=ZZZZZZZZZZZ` | 1.58 s | 1 | `ERROR: [youtube] ZZZZZZZZZZZ: This video is unavailable` | exit 5 |
| Malformed id | `watch?v=!!!invalid!!!` | 3.58 s | 1 | `ERROR: Unsupported URL: https://music.youtube.com/watch?v=!!!invalid!!!` | exit 2 - but Deck validates `[A-Za-z0-9_-]{11}` before spawn, so this should never reach yt-dlp |
| No URL argument | (none) | instant | 2 | `yt-dlp: error: You must provide at least one URL.` | exit 2 (usage) |
| Bare radio playlist | `playlist?list=RDAMVM60ItHLz5WEA` | 0.97 s | 1 | `ERROR: [youtube:tab] RDAMVM60ItHLz5WEA: YouTube said: This playlist type is unviewable.` | exit 5 / structured resolver error - and see section 6: Deck must never pass bare playlist URLs to the resolver at all |

All error runs left zero lingering processes.

## 6. Playlist semantics - `--no-playlist` does NOT protect a bare playlist URL

Test playlist: `https://music.youtube.com/playlist?list=PLMC9KNkIncKtPzgY-5rmhvj7fax8fdxoj` (public, 200 entries).

| Case | Result |
|---|---|
| Bare PL URL, `--flat-playlist --playlist-items 1,2,3 --print id` | exit 0, 1.70 s, 3 ids (`kPa7bsKwL-c`, ...) |
| Bare PL URL, same WITH `--no-playlist` | exit 0, 1.96 s, identical 3 ids - `--no-playlist` is ignored for bare playlist URLs |
| Bare PL URL, `--no-playlist -f bestaudio -g` (no items limit) | TIMEOUT at 120 s - it iterates all ~200 entries resolving each (~4 s apiece). This is the single most dangerous resolver footgun |
| Bare PL URL, `--no-playlist --playlist-items 1 -f bestaudio -g` | exit 0, 5.08 s, 1 URL - bounded only because of `--playlist-items 1`, not because of `--no-playlist` |
| `watch?v=kPa7bsKwL-c&list=PLMC...`, `--no-playlist -f bestaudio -g` | exit 0, 4.78 s, exactly 1 URL (the `v=` video) |
| `watch?v=kPa7bsKwL-c&list=PLMC...`, no flag, `--playlist-items 1 -g` | exit 0, 5.98 s, 1 URL but ~1.2 s slower (playlist fetch); without the items cap it would iterate the playlist |
| `watch?v=60ItHLz5WEA&list=RDAMVM60ItHLz5WEA`, `--no-playlist -g` | exit 0, 4.28 s, 1 URL |
| `watch?v=60ItHLz5WEA&list=RDAMVM60ItHLz5WEA`, no flag, `--playlist-items 1 -g` | exit 0, 6.08 s, 1 URL |

Phase 1 rules from this:

1. Canonicalize every resolve input to `https://music.youtube.com/watch?v=<id>` and strip any `list=` parameter before spawning. Validate the URL shape in Deck; reject bare `playlist?list=` URLs in the resolver (playlist expansion belongs to the InnerTube browse path, never to `ytdlp.rs`).
2. Always pass `--no-playlist` (protects the watch+list case).
3. Enforce a hard resolver timeout in Deck (kill the child pid) - recommended 20 s. Observed worst legitimate resolve was 6.77 s (variant D); 20 s gives headroom without letting a playlist-iteration mistake run for minutes.
4. Serialize resolves (one at a time).

## 7. Metadata fallbacks - same cost, no benefit for the hot path

All with `-f bestaudio --skip-download --no-playlist` on `dQw4w9WgXcQ`, `/usr/bin/time -l`:

| Form | Wall | Peak RSS | Exit | Output |
|---|---|---|---|---|
| `-g` (main path) | 3.89-4.92 s | 290.38-292.58 MiB | 0 | 1 URL line |
| `--print urls` (literal) | 4.80 s | 304,300,032 B (290.20 MiB) | 0 | 1 URL line |
| `--print "%(url)s"` | 4.33 s | 307,740,672 B (293.48 MiB) | 0 | 1 URL line |
| `-J` / `--dump-single-json` | 4.51 s | 304,267,264 B (290.17 MiB) | 0 | 664,748 bytes JSON, 48 formats |

Parsing notes for `--dump-single-json` if Phase 1 ever needs it as a metadata fallback:

- With `-f bestaudio`, `requested_formats` is absent/null in the JSON. The selected format is described by the top-level fields: `format_id=251`, `format="251 - audio only (medium)"`, `ext=webm`, `acodec=opus`, `vcodec=none`, `protocol=https`, `abr=128.93`, `asr=48000`, `filesize_approx=3433744`, `duration=213`, `webpage_url=https://www.youtube.com/watch?v=dQw4w9WgXcQ`.
- Audio-only formats present: 139 (m4a/mp4a.40.5, 48.8 kbps), 249 (webm/opus, 46.2), 250 (webm/opus, 61.1), 140 (m4a/mp4a.40.2, 129.5), 251 (webm/opus, 128.9 - selected by `bestaudio`).
- `http_headers` on the format: a Windows Chrome User-Agent plus fetch headers. Section 8 shows playback does not need them.
- 665 KB of JSON per track makes `-J` a poor hot-path choice (parse cost + RAM churn in `deckd`). Keep `-g` for resolution; reserve `-J` for a diagnosed broken-endpoint fallback (matches spec risk table).

## 8. mpv playback of the resolved URL - bare URL works, no headers needed

Resolved URL for `dQw4w9WgXcQ` (itag 251) fetched and played fresh:

```sh
curl -sI <url>
# HTTP/1.1 200 OK, Content-Type: audio/webm, Content-Length: 3433755, Accept-Ranges: bytes

curl -s -o /dev/null -w '%{http_code} %{size_download} %{content_type}' -r 0-1023 <url>
# 206 1024 audio/webm          (bare, curl default UA only)

curl -s -o /dev/null -w '%{http_code} %{size_download} %{content_type}' -r 0-1023 \
  -H 'User-Agent: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36' \
  -H 'Referer: https://music.youtube.com/' <url>
# 206 1024 audio/webm          (identical result with UA + Referer)

mpv --no-video --no-audio-display --demuxer-max-bytes=4MiB --demuxer-max-back-bytes=2MiB \
    --cache-secs=20 --idle=yes <url>    # terminated after 7 s
# Audio --aid=1 --alang=eng (opus 2ch 48000 Hz) [default]
# AO: [coreaudio] 48000Hz stereo 2ch floatp
# A: 00:00:05 / 00:03:33 (2%) Cache: 20s/854KB   ...playing normally at termination
```

Conclusion: neither `User-Agent` nor `Referer` is required for these googlevideo URLs, for range requests or for mpv playback. Deck `player::mpv` can `--loadfile` the bare resolved URL. (Do not generalise beyond today's googlevideo behaviour - if a future format 403s bare, the retry-once-with-re-resolve path covers it; adding `http_headers` from a `-J` fetch would be the escalation, not the default.)

## 9. Lingering processes - 0 MB idle confirmed

- After every timed run in both scripts, a process check found no yt-dlp, deno, or node descendants of the resolver. Final precise check after all runs: `ps` scan for a `/yt-dlp` command and `pgrep -x yt-dlp` both empty (`pgrep -x` exit 1, no match).
- Idle cost is therefore literally 0 MB: there is no daemon, socket, or cache process. Budget line `yt-dlp idle = 0 MB` holds exactly, provided Deck reaps by child pid (`wait()` after spawn, kill-by-pid on timeout) rather than by name-matching.
- Name-matching caveat: the yt-dlp process's name is `Python` (it is a Python entry point), so `pgrep -x yt-dlp` matches nothing even mid-run, and `pgrep -fl yt-dlp` can false-positive on unrelated shell processes whose command line merely contains the string (observed on this shared host from a concurrent worker's heredoc). Deck must track its own child pid tree; never reap by pattern.

## 10. User config hazard on this host

Verbose debug on the default path showed the host already has a user config that changes resolver behaviour:

```text
[debug] User config "/Users/bhavy/.config/yt-dlp/config": ['--cookies', '~/.ytm_cookies.txt', '--extractor-args', 'youtube:po_token_provider=bgutil:script-node']
```

- `~/.config/yt-dlp/config` exists (234 bytes, mode 0644); `~/.ytm_cookies.txt` exists (65,262 bytes, mode 0600, contents never read or printed in this spike).
- The cookie file's mtime updated during the default-config runs (yt-dlp writes cookies back on exit when `--cookies` is passed). A resolver that silently inherits user config will mutate the user's cookie file, may spawn a `script-node` PO-token helper for some clients, and depends on whatever else the user later adds to that file.
- Measured impact on public tracks is nil (default-config sampling: Python + deno only, no node spawned, same latency/RSS as `--ignore-config`). All 9 `--ignore-config` runs also succeeded unauthenticated, including variant C.
- Phase 1 decision baked into the recommendation below: always pass `--ignore-config`. If cookie-authenticated resolution is ever needed (age-gated/login-required content), pass an explicit `--cookies <deck-managed-path>` deliberately, never inherit.

## 11. Recommended exact CLI for `src/resolve/ytdlp.rs`

Primary (fast path):

```text
yt-dlp --ignore-config --no-js-runtimes --no-warnings --no-progress \
       -f bestaudio -g --no-playlist -- https://music.youtube.com/watch?v=<id>
```

As a Rust `Command` arg list (binary resolved via deck config/PATH lookup, args in order):

```rust
["--ignore-config", "--no-js-runtimes", "--no-warnings", "--no-progress",
 "-f", "bestaudio", "-g", "--no-playlist", "--", &canonical_watch_url]
```

Retry once on failure (non-zero exit, empty stdout, or stdout not exactly one `https://` line), dropping only `--no-js-runtimes` so the default deno JS path gets a chance:

```rust
["--ignore-config", "--no-warnings", "--no-progress",
 "-f", "bestaudio", "-g", "--no-playlist", "--", &canonical_watch_url]
```

Resolver contract around the spawn:

1. Input validation in Deck before spawn: extract an 11-char `[A-Za-z0-9_-]` video id; build the canonical watch URL; strip `list=`/any other params; reject bare playlist URLs. (Prevents both the section 5 malformed case and the section 6 iteration blowup.)
2. Serialize: a single resolver slot; queue or reject concurrent resolves.
3. Timeout: kill child pid at 20 s; treat as failure and fall through to the retry / skip logic.
4. Capture stdout + stderr separately; cap captured stderr (warnings can be long; `--no-warnings` keeps it near-empty on success). Never log the returned URL (contains client IP in `ip=`); log only host, itag, and `expire` delta if needed.
5. Success = exit 0 AND exactly one stdout line parseable as https URL with `itag`/`expire` params. On success hand the bare URL straight to mpv (section 8); do not persist it.
6. On playback 403/error: re-resolve once (spec invariant 10), then mark failed and skip.
7. Error mapping: stderr containing `This video is unavailable` -> Deck exit 5; anything else non-zero after retry -> structural `resolve_failed` event + skip, never panic/wedge.

Observed primary-path envelope to gate Phase 1 tests against: wall 2.0-2.95 s, `time -l` peak 86.36-88.89 MiB, exit 0, 1 line, itag 251, expiry +6.00 h, zero lingering processes.

## Limitations and open items for Phase 1

- No true cold-cache measurement: purging the macOS page cache needs sudo, which was not used. "Cold-ish" run 1 per track followed earlier pilot resolves, so first-ever-resolve-after-reboot latency may be modestly higher (DNS + page-in). The `--version` floor (0.33 s / 54 MiB) bounds the process-start part of that.
- The host was shared with concurrent Phase 0 workers (other mpv harnesses running on the same machine during sampling). Timings were consistent with the pilot runs, but treat sub-100 ms differences as noise; tree sampling was therefore restricted to descendants of the resolver pid.
- JS-solver failure (section 3) is a moving target: re-run this spike's variant B/C/D rows on every yt-dlp, deno, node, or `yt_dlp_ejs` upgrade. If a future solver works cleanly and the no-JS path starts missing formats, flip primary/retry.
- Public, unauthenticated tracks only, by design. Cookie-authenticated resolution and PO-token behaviour (`bgutil:script-node` in the host user config) were intentionally not exercised beyond noting the config's existence; `--ignore-config` is the recommendation regardless.
- One mpv playback verification (section 8) on one track. Steady-state mpv RSS/IPC behaviour is the sibling Phase 0 mpv spike's scope, not this doc's.
