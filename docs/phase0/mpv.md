# Phase 0 Spike - Capped Audio-Only mpv IPC & RSS

> Date: 2026-12-20 (IST) - Machine: macOS 27.2.1 (26B131), arm64, 32 GB RAM
> Binaries: `mpv v0.41.0` (Homebrew `mpv 0.41.0_9`; libplacebo v7.360.1; FFmpeg libs 9.0.1 / libavcodec 63.1.101), `ffmpeg 9.0.2` CLI, `yt-dlp 2026.10.26`
> Throwaway harness: `/tmp/deck-p0-mpv/harness.py` (not in repo). Fixtures in `/tmp/deck-p0-mpv/` only.
> Spec gate: docs/v1-spec.md section 3 - audio-only mpv <= 30-45 MB steady-state RSS.

## Verdict

| Capability | Verdict |
|---|---|
| JSON IPC commands (load/seek/pause/volume/speed/EQ/normalize/quit) | **GO** - every required command works, see traces below |
| IPC events (observed properties, gapless EOF order) | **GO** - with handling notes (no-data property-change, time-pos ~19/s, eof-reached never true) |
| EQ filter syntax | **GO** - `lavfi=[equalizer=...]` via `af set` and via `set_property af` |
| Loudness normalization syntax | **GO (functional)** - `loudnorm` and `dynaudnorm` via lavfi both accepted |
| Real YT Music bestaudio playback via mpv | **GO (functional)** - resolved + played, duration 213.061 s |
| Memory: idle mpv | **NO-GO** - ps RSS 112-117 MB (gate 30-45); footprint dirty 45-49 MB (at/over top of gate) |
| Memory: playing mpv | **NO-GO (hard fail)** - unbounded growth ~15 MB/s (local files) / ~6.5 MB/s (YT stream), Malloc Large category; >900 MB RSS after ~50 s cumulative playback in one process |

**Overall: NO-GO for shipping this mpv build as the long-lived audio engine under the Deck memory gate.** The IPC surface is fully usable; the blocker is this Homebrew build's memory behaviour on this OS. Phase 1 must either retest on a different/patched mpv build and pass the RSS gate, or explicitly re-baseline the gate. Respawning mpv per track does **not** fix it: growth happens within a single track.

## Method

Fixtures generated with ffmpeg lavfi (throwaway, never committed):

```sh
ffmpeg -y -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -ac 2 -c:a flac  tone440.flac
ffmpeg -y -f lavfi -i "sine=frequency=880:sample_rate=48000:duration=30" -ac 2 -c:a flac  tone880.flac
ffmpeg -y -f lavfi -i "anullsrc=r=48000:cl=stereo" -t 6 -ac 2 -c:a flac                  short6.flac
ffmpeg -y -f lavfi -i "sine=frequency=220:sample_rate=44100:duration=30" -ac 2 -c:a libopus -b:a 128k tone220.opus
ffmpeg -y -f lavfi -i "sine=frequency=440:sample_rate=8000:duration=30"  -ac 1 -c:a pcm_s16le mono8k.wav   # diagnostics only
ffmpeg -y -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -ac 2 -c:a pcm_s16le stereo48k.wav # diagnostics only
```

Required Deck flags under test (spec section 3, plus `--no-terminal` and IPC socket per task):

```sh
mpv --no-video --no-audio-display --no-terminal \
    --demuxer-max-bytes=4MiB --demuxer-max-back-bytes=2MiB --cache-secs=20 --idle=yes \
    --input-ipc-server=/tmp/deck-p0-mpv/mpv.sock
```

Three configs measured for RSS:

- **A** - spec-exact flags above (default CoreAudio output, user config enabled; `~/.config/mpv/` exists but is empty on this machine)
- **B** - A + `--no-config` (default CoreAudio)
- **C** - B + `--ao=null` (null audio output, for silent testing)

Measurement: `ps -o pid=,rss=,vsz=,command=` (RSS KB / 1024 = MB below) and `footprint <pid>` (header "Footprint: N MB" = dirty bytes; TOTAL line dirty/clean/reclaimable also recorded). VSZ (~489 GB) is shared-library address space on macOS and not meaningful here. For CoreAudio runs the tone was silenced in-process (load paused, `set_property volume 0`, unpause) so nobody had to hear a 440 Hz sine; the decode/output path is identical.

Caps verified live via IPC on a playing instance: `demuxer-max-bytes = 4194304`, `demuxer-max-back-bytes = 2097152`, `cache-secs = 20.0`, `demuxer-cache-state.total-bytes = 42608` (42 KB) at reader 2.1 s / cache-end 3.1 s - the demuxer cache itself is tiny and capped. Growth is elsewhere (Malloc Large).

## RSS results (real runs, main harness)

### Idle and playing local FLAC (tone440.flac, 30 s, 48 kHz stereo)

| Config | Idle (no file) ps RSS | Idle footprint dirty | Playing +3 s ps RSS | Playing +3 s footprint | Playing +6 s ps RSS | Playing +6 s footprint |
|---|---|---|---|---|---|---|
| A spec-exact, CoreAudio | 115024 KB = **112.3 MB** | 45 MB | 211856 KB = **206.9 MB** | 132 MB | 258576 KB = **252.5 MB** | 224 MB |
| B +`--no-config`, CoreAudio | 115456 KB = **112.8 MB** | 45 MB | 211744 KB = **206.8 MB** | 132 MB | 258512 KB = **252.5 MB** | 224 MB |
| C +`--no-config --ao=null` | 120016 KB = **117.2 MB** | 49 MB | 209120 KB = **204.2 MB** | 131 MB | 255888 KB = **249.9 MB** | 177 MB |

- `--no-config` delta: **0.0 MB** within noise (A vs B identical to rounding). Expected: `~/.config/mpv/` is empty here, so there was nothing to disable. Keep `--no-config` anyway for determinism - an unrelated user mpv.conf must not be able to silently break caps or safety.
- `--ao=null` vs CoreAudio: idle +4-5 MB (noise range), playing within ~3 MB. AO choice does not explain the growth (identical slopes, repeated time-series runs: idle footprint 44-46 MB flat, then +46 MB per 3 s while playing under both AOs).
- Playing slope (local files): footprint **+46 MB per 3 s (~15.3 MB/s)**, RSS ~+15-16 MB/s, Malloc Large 17 MB idle -> 80 MB (+3 s) -> 126-141 MB (+6 s). One harness interval (A/B, +3 s to +6 s) jumped +92 MB footprint - reclaim lag/variance; typical interval in repeated runs was exactly +46 MB/3 s. Slope is wall-clock while playing: repeated runs across codec/rate variants all showed ~15 MB/s regardless of codec (FLAC/Opus/WAV), sample rate (8 kHz mono WAV same slope as 48 kHz stereo), cache on/off, `--vo=null`, `--demuxer-readahead-secs=0`, `--load-scripts=no --osc=no --osd-level=0`, and `--input-media-keys=no`. Speed=2 showed no clean doubling.
- Paused with file loaded (diagnostic): RSS 169712 KB = **165.7 MB**, footprint **93 MB, flat over 9 s** (slope 0). `--audio=no` with file loaded: footprint 72 MB flat, RSS 148000 KB = 144.5 MB, slope 0. So: one-off load cost ~+28 MB footprint over idle, then flat unless audio is actually decoded/output - leak is in the playing audio path, not demuxer cache retention (42 KB, above).

### Playing a real YouTube Music bestaudio stream

Resolve (fresh, timed, at harness runtime):

```sh
yt-dlp --no-config -f bestaudio -g --no-playlist "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
# rc=0, latency 3.72 s, format itag 251 (Opus), host rr10---sn-*.googlevideo.com, path /videoplayback
# signed URL expire=1797790058 (2026-12-20T18:07:38Z, ~6 h TTL) - full URL never committed; throwaway copy deleted after test
# stderr warnings: deno JS challenge solver failed ("a.addOnDisposeCallback is not a function");
#   "Signature solving failed: Some formats may be missing" / "n challenge solving failed" - bestaudio still resolved
```

Playback in mpv (213.061 s duration confirmed via IPC, time-pos advancing):

| Config | +2 s ps RSS | +2 s footprint | +6 s ps RSS | +6 s footprint | +10 s ps RSS | +10 s footprint |
|---|---|---|---|---|---|---|
| YT-B CoreAudio (`--no-config`) | 146560 KB = **143.1 MB** | 66 MB | 174544 KB = **170.5 MB** | 94 MB | 201840 KB = **197.1 MB** | 120 MB |
| YT-C `--ao=null` | 143904 KB = **140.5 MB** | 65 MB | 172384 KB = **168.3 MB** | 93 MB | 199696 KB = **195.0 MB** | 119 MB |

YT stream slope ~**6.5 MB/s footprint / ~6.7 MB/s RSS**, slower than local files but still unbounded (+65 MB in 10 s). AO delta <= 2.6 MB at every sample - negligible.

Important: for a stream URL, `media-title` returned the raw signed query string (path `/videoplayback?...&sig=...&lsparams=...`, redacted here). **deckd must never log/broadcast mpv `media-title` for stream entries** - title/identity must come from canonical Deck metadata, and the stream URL itself must only exist in memory at resolve-and-play time (per spec invariant 10).

### Cumulative process test (functional run, config C, one process)

| Point in run | ps RSS | footprint dirty | Malloc Large |
|---|---|---|---|
| Playing tone440, ~+2 s | 183040 KB = 178.8 MB | 106 MB | 58 MB |
| After EQ + loudnorm test series (~+25 s playback) | 422-469 MB across loudnorm measures | 348-395 MB | 287-333 MB |
| Before rapid transitions (after 4 loudnorm variants, ~40 s playback) | 760496 KB = 742.7 MB | 668 MB | 605 MB |
| After 5 rapid loadfile transitions (+1.5 s) | 888592 KB = 867.8 MB | 793 MB | 730 MB |
| After rapid transitions (+4.5 s) | 933888 KB = **912.0 MB** | **841 MB** | 775 MB |

No discrete per-filter or per-transition step stands out beyond the continuous playing slope; the process simply keeps accumulating. Filter on/off RSS delta is therefore **unresolvable under the leak** (loudnorm intervals: +47, -39, +46, +46, +62, +45, +31, 0 MB per 3 s - same noisy slope as filter-off).

### Gate comparison (spec: mpv <= 30-45 MB; combined playing <= 60 MB)

| Mode | Spec gate | ps RSS (this build) | footprint dirty (most favourable metric) | Verdict |
|---|---|---|---|---|
| mpv idle | <= 30-45 MB | 112.3-117.2 MB | 45-49 MB | FAIL on ps; at/over top of gate even on dirty footprint (TOTAL line idle example: 45 MB dirty / 17 MB clean / 5.5 MB reclaimable - clean `__TEXT` etc. is shared-library pages ps RSS counts in full) |
| mpv playing local, +6 s | <= 45 MB | ~250 MB | 177-224 MB | FAIL by ~5x, worsening ~15 MB/s |
| mpv playing YT, +10 s | <= 45 MB | 195-197 MB | 119-120 MB | FAIL by ~3-4x, worsening ~6.5 MB/s |
| Combined playing (deckd + mpv) <= 60 MB | <= 60 MB | impossible (mpv alone >140 MB at +2 s) | impossible | FAIL |

Context for the idle number: this Homebrew build links the full Cocoa stack (AppKit, AVFoundation, CoreMedia, MediaPlayer via `otool -L`: libplacebo, libass, vapoursynth, vulkan-loader, luajit, etc.) and loads built-in Lua scripts (osc/stats/console) even headless. That explains much of the idle footprint, but the playing slope is independent of scripts/OSD/media-keys/AO/cache (diagnostics above) and was not fixed by any flag combination tried. macOS 27.2.1 is very new; build/OS interaction cannot be excluded. **Retest candidates before Phase 1:** upstream/non-Homebrew mpv build, older mpv, build without cocoa/libplacebo, or same build on another macOS. Until a build passes, the gate fails.

## IPC verification (functional run, config C: `--no-config --ao=null`)

All request/response and event traces below are real harness output (responses matched by `request_id`).

### observe_property - all 8 succeed and fire

```json
{"command":["observe_property",0,"pause"]}        -> {"error":"success"}
{"command":["observe_property",1,"time-pos"]}     -> {"error":"success"}
{"command":["observe_property",2,"duration"]}     -> {"error":"success"}
{"command":["observe_property",3,"eof-reached"]}  -> {"error":"success"}
{"command":["observe_property",4,"volume"]}      -> {"error":"success"}
{"command":["observe_property",5,"speed"]}       -> {"error":"success"}
{"command":["observe_property",6,"playlist-pos"]}-> {"error":"success"}
{"command":["observe_property",7,"media-title"]} -> {"error":"success"}
```

Observed `property-change` counts over the functional run: `time-pos` 730 (about every 53 ms while playing - **~19/s; deckd must coalesce/throttle before NDJSON broadcast, do not forward raw**), `duration` 19, `eof-reached` 19, `media-title` 19, `playlist-pos` 6, `pause` 3, `volume` 3, `speed` 3.

Reducer notes from traces:

- `property-change` **without a `data` field means unavailable/none** (sent on file unload/transition for time-pos, duration, eof-reached, media-title). Handle missing `data` as null, never as typed value.
- `eof-reached` **never delivered `data:true`** in any trace (0 occurrences): it fires no-data at EOF, then `data:false` on the next file. `get_property eof-reached` while idle returns `{"error":"property unavailable"}`. Use `end-file` `reason:"eof"` (+ `idle` event when playlist empties, `playlist-pos` -> -1) as the primary EOF signal.
- `get_property playlist-pos` with nothing loaded returns `-1`.

### loadfile / pause / seek / volume / speed

```json
{"command":["loadfile","tone440.flac","replace"]}
 -> {"data":{"playlist_entry_id":1},"error":"success"}
get duration    -> 30.0        get media-title -> "tone440.flac"
get playlist-pos-> 0           get time-pos    -> 1.429548 (advancing)
get pause       -> false       get volume      -> 100.0    get speed -> 1.0
get eof-reached -> false

set_property pause true;  sleep; get time-pos -> 1.580482
sleep 1.2 s;               get time-pos -> 1.580482   (exactly frozen)
set_property pause false -> resumed

{"command":["seek",10,"absolute"]} -> {"data":null,"error":"success"}; time-pos after 0.8 s -> 10.747505
{"command":["seek",5,"relative"]}  -> success; time-pos after 0.8 s -> 16.597193
{"command":["seek",-3,"relative"]} -> success; time-pos after 0.8 s -> 14.397128

set_property volume 50 -> success; get volume -> 50.0
set_property speed 1.5 -> success; get speed -> 1.5   (restored to 1.0 / 100 after test)
```

### loadfile append + gapless EOF transition event order

`loadfile tone880.flac append` -> `{"data":{"playlist_entry_id":2},"error":"success"}`; playlist length 2, `playlist-pos` stays 0. After `seek 29.5 absolute` on the 30 s first file, the exact event sequence (time-pos spam elided with `...`):

```json
{"event":"seek"}
{"event":"property-change","id":1,"name":"time-pos","data":29.5}
{"event":"playback-restart"}
... time-pos 29.520838, 29.606516 ...
{"event":"audio-reconfig"}
{"event":"property-change","id":3,"name":"eof-reached"}            // no data
{"event":"end-file","reason":"eof","playlist_entry_id":1}
{"event":"property-change","id":1,"name":"time-pos"}               // no data = unavailable
{"event":"property-change","id":2,"name":"duration"}               // no data
{"event":"property-change","id":7,"name":"media-title"}            // no data
{"event":"start-file","playlist_entry_id":2}
{"event":"property-change","id":6,"name":"playlist-pos","data":1}
{"event":"property-change","id":7,"name":"media-title","data":"tone880.flac"}
{"event":"audio-reconfig"} {"event":"audio-reconfig"}
{"event":"file-loaded"}
{"event":"property-change","id":1,"name":"time-pos","data":0.0}
{"event":"property-change","id":2,"name":"duration","data":30.0}
{"event":"property-change","id":3,"name":"eof-reached","data":false}
{"event":"playback-restart"}
```

Transition is ~3 ms end-file -> playback-restart. Gapless works.

End-of-playlist (last file EOF, no next entry): `end-file reason=eof` then `audio-reconfig`, `{"event":"idle"}`, `property-change playlist-pos data=-1`. `get_property eof-reached` -> `property unavailable`.

`loadfile ... replace` while playing: previous entry ends with `end-file reason:"stop"`, then `start-file` for the new entry, `file-loaded`, `playback-restart`.

### 5 rapid loadfile replace transitions

Files in order: tone880.flac, tone220.opus, short6.flac, tone440.flac, tone880.flac - 0.6 s apart, all playing:

```json
{"data":{"playlist_entry_id":4},"error":"success"}
{"data":{"playlist_entry_id":5},"error":"success"}
{"data":{"playlist_entry_id":6},"error":"success"}
{"data":{"playlist_entry_id":7},"error":"success"}
{"data":{"playlist_entry_id":8},"error":"success"}
final: get media-title -> "tone880.flac", playlist-pos -> 0, time-pos -> 2.101483 (playing)
```

No errors, no wedge. (Memory after rapid transitions: see cumulative table - RSS 867.8 MB at +1.5 s, 912.0 MB at +4.5 s, dominated by the continuous playing slope.)

### quit / reap

`{"command":["quit"]}` via IPC: exit code **0** in every config (A, B, C, YT-B, YT-C, FUNC, mini). `pgrep -fl mpv` after each run: no lingering process. **Caveat: mpv does not unlink the IPC socket file on quit** (`socket_still_exists=true` 0.5 s after exit in all runs; stale `.sock` files remain in /tmp). deckd must unlink the stale socket before spawn and after reap.

## EQ and loudness normalization - exact working strings

Tested live while playing, verified by `get_property af` readback and advancing time-pos. Clearing with `{"command":["af","set",""]}` -> success, `af` readback `[]`.

| # | IPC command | Result | `get_property af` readback |
|---|---|---|---|
| E1 | `["af","set","lavfi=[equalizer=f=1000:width_type=o:width=2:g=6]"]` | success | `[{"name":"lavfi","params":{"graph":"equalizer=f=1000:width_type=o:width=2:g=6"}}]` |
| E2 | `["set_property","af","lavfi=[equalizer=f=1000:width_type=o:width=2:g=6]"]` | success | same as E1 |
| E3 | `["af","set","equalizer=f=1000:width_type=o:width=2:g=6"]` (bare) | success | `[{"name":"equalizer","params":{"f":"1000","width_type":"o","width":"2","g":"6"}}]` |
| E4 | `["af","add","lavfi=[anequalizer=c=2]"]` | **FAIL** `error running command`, af stayed `[]` | - (`anequalizer` needs a full curve spec; not this form) |
| E5 | `["af","set","lavfi=[equalizer=f=60:width_type=o:width=2:g=4,equalizer=f=1000:width_type=o:width=2:g=2,equalizer=f=8000:width_type=o:width=2:g=-3]"]` (multi-band chain) | success, played | graph readback verbatim |
| L1 | `["af","set","lavfi=[loudnorm=I=-16:TP=-1.5:LRA=11]"]` | success, played | `[{"name":"lavfi","params":{"graph":"loudnorm=I=-16:TP=-1.5:LRA=11"}}]` |
| L2 | `["af","set","lavfi=[loudnorm]"]` (ffmpeg defaults) | success | graph `loudnorm` |
| L3 | `["af","set","lavfi=[dynaudnorm=f=250:g=31:p=0.95]"]` | success, played | graph readback verbatim |
| L4 | `["af","set","dynaudnorm=f=250:g=31:p=0.95"]` (bare) | success | `[{"name":"dynaudnorm","params":{"f":"250","g":"31","p":"0.95"}}]` |
| E6+L | `["af","set","lavfi=[loudnorm=I=-16:TP=-1.5:LRA=11,equalizer=f=1000:width_type=o:width=2:g=3]"]` (EQ+normalize, one graph) | success, played | graph readback verbatim |

Recommended forms for `src/player/mpv.rs` (explicit lavfi graph; bare forms also work but lavfi is unambiguous for multi-node chains):

- EQ preset: `af set lavfi=[equalizer=f=<Hz>:width_type=o:width=2:g=<dB>,...]` (chain one `equalizer` node per band, comma-separated inside one graph)
- Normalize on: `af set lavfi=[loudnorm=I=-16:TP=-1.5:LRA=11]` (or append `,equalizer=...` nodes after it in the same graph when EQ is also active)
- Normalize alternative: `lavfi=[dynaudnorm=f=250:g=31:p=0.95]`
- Off/clear: `af set ""` (verified: `af` -> `[]`)

RSS delta of EQ/normalize: not isolable on this build - the ~15 MB/s playing slope swamps any filter effect, and no discrete step was visible at apply time across L1-L4/Rapid measures. Re-measure once the slope is fixed.

## Recommended spawn flags for src/player/mpv.rs

```text
mpv --no-video --no-audio-display --no-terminal --no-config \
    --demuxer-max-bytes=4MiB --demuxer-max-back-bytes=2MiB --cache-secs=20 --idle=yes \
    --input-ipc-server=<deckd-owned unix socket path, 0600>
```

- Keep the spec-required caps verbatim (`--demuxer-max-bytes=4MiB` verified live as 4194304 via IPC). `--no-config` added vs the spec list: measured delta 0 here (empty user config), but it makes spawn deterministic against any user mpv.conf.
- Production audio output: leave default (CoreAudio). `--ao=null` is a test aid only; measured RSS difference was noise (idle +4.9 MB ps / +4 MB footprint for null; playing/YT within ~3 MB).
- deckd duties around spawn (all observed-required): unlink stale IPC socket before spawn (mpv leaves it behind on quit) and after reap; send `quit` and verify child exit (rc 0 observed, zero lingering processes); never log stream URLs or mpv `media-title` for stream entries (signed query leaks into it); resolve stream URL at play time, keep only in memory; coalesce `time-pos` (~19/s) before broadcast; treat no-data `property-change` as unavailable; primary EOF signal = `end-file reason=eof` / `idle`, not `eof-reached`; `--log-file=<path>` is useful for deckd diagnostics because `--no-terminal` suppresses stderr output.
- **These flags do not fix the memory slope.** Do not ship Phase 1 playback on this build under the current gate until a retest (different mpv build and/or OS) shows flat RSS: idle <= 45 MB ps and no playing slope over >= 60 s continuous playback, local + YT stream, EQ/normalize on and off.

## Reproduction

```sh
# fixtures + harness are throwaway in /tmp/deck-p0-mpv/ (harness.py, diag*.py, timeseries.py, results.json)
python3 /tmp/deck-p0-mpv/harness.py   # ~2 min; prints MEASURE rows, IPC traces, writes results.json
ps -o pid=,rss=,vsz=,command= -p <mpv-pid>   # RSS KB / 1024 = MB
footprint <mpv-pid>                          # header Footprint = dirty MB; TOTAL line for dirty/clean split
mpv --version                                # mpv v0.41.0 (Homebrew 0.41.0_9 on this machine)
```

Diagnostics repeatedly run and all showing the same playing slope: `--cache=no`, `--demuxer-readahead-secs=0`, `--vo=null`, `--load-scripts=no --osc=no --osd-level=0`, `--input-media-keys=no`, FLAC vs Opus vs WAV (8 kHz mono and 48 kHz stereo), `--ao=null` vs CoreAudio, `--speed=2`. Slope stops when paused and with `--audio=no`. Demuxer-cache-state total-bytes stayed 42608 B while RSS grew - not demuxer retention.
