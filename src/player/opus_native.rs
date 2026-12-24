//! Pure-Rust in-process WebM/Opus decoder (`matroska-demuxer` + `rusty-opus`).
//!
//! Eliminates the `ffmpeg` child process (**~15–31 MB RSS + pipe context switches**)
//! for YouTube Music Opus streams (`itag 251`, 48 kHz stereo — native CoreAudio rate).
//! Transparently falls back to `ffmpeg` for non-WebM codecs, EQ presets, speed != 1.0x,
//! or if any header/range error occurs.

use crate::config::Paths;
use crate::player::audio_cache;
use crate::player::backend::AudioSettings;
use crate::player::decoder::{Decoder, CHANNELS, CHANNEL_BOUND, CHUNK_FRAMES, SAMPLE_RATE};
use crate::types::EqPreset;
use matroska_demuxer::{Frame, MatroskaFile, TrackType};
use rusty_opus::OpusDecoder;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const RANGE_CHUNK_BYTES: usize = 512 * 1024; // 512 KiB single reusable HTTP window (~32 s of Opus)
const MAX_OPUS_FRAME_SAMPLES: usize = 5760; // 120 ms @ 48 kHz
const MAX_RANGE_RETRIES: usize = 3;

fn pending_cache_targets() -> &'static Mutex<HashMap<String, (Paths, String)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (Paths, String)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Associate an upcoming HTTP WebM/Opus stream URL with its logical cache key
/// (e.g. YouTube video ID) so `HttpRangeReader` writes through to disk with zero
/// extra RAM buffer. Bounded to 8 pending entries.
pub fn register_cache_target(source: &str, paths: &Paths, key: &str) {
    if !audio_cache::enabled()
        || (!source.starts_with("http://") && !source.starts_with("https://"))
    {
        return;
    }
    if let Ok(mut map) = pending_cache_targets().lock() {
        if map.len() >= 8 {
            map.clear();
        }
        map.insert(source.to_string(), (paths.clone(), key.to_string()));
    }
}

fn take_cache_target(source: &str) -> Option<(Paths, String)> {
    pending_cache_targets().lock().ok()?.remove(source)
}

struct CacheWriter {
    paths: Paths,
    tmp_path: PathBuf,
    final_path: PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    total_len: u64,
    committed: bool,
}

impl CacheWriter {
    fn maybe_start(target: Option<(Paths, String)>, total_len: Option<u64>) -> Option<Self> {
        let (paths, key) = target?;
        let total = total_len?;
        let (tmp_path, final_path, file) = audio_cache::start_part_file(&paths, &key)?;
        Some(CacheWriter {
            paths,
            tmp_path,
            final_path,
            file: Some(file),
            written: 0,
            total_len: total,
            committed: false,
        })
    }

    /// Feed a downloaded window. Returns `false` if the stream became
    /// non-sequential (seek ahead) or errored, in which case the caller should
    /// drop this writer and remove the partial file.
    fn write_window(&mut self, start: u64, data: &[u8]) -> bool {
        if self.committed {
            return true;
        }
        if start < self.written {
            // Re-reading an already-written window (e.g. header probe overlap): ignore.
            let end = start.saturating_add(data.len() as u64);
            if end <= self.written {
                return true;
            }
            let skip = (self.written - start) as usize;
            return self.append(&data[skip..]);
        }
        if start > self.written {
            // Seeked past cached frontier; abort write-through to avoid sparse holes.
            return false;
        }
        self.append(data)
    }

    fn append(&mut self, data: &[u8]) -> bool {
        let Some(ref mut f) = self.file else {
            return false;
        };
        if f.write_all(data).is_err() {
            return false;
        }
        self.written = self.written.saturating_add(data.len() as u64);
        if self.written == self.total_len {
            let _ = f.flush();
            self.file = None;
            audio_cache::commit_part_file(
                &self.paths,
                &self.tmp_path,
                &self.final_path,
                self.total_len,
            );
            self.committed = true;
        }
        true
    }
}

impl Drop for CacheWriter {
    fn drop(&mut self) {
        self.file = None;
        if !self.committed {
            let _ = std::fs::remove_file(&self.tmp_path);
        }
    }
}

/// True when this source + settings can run on the zero-subprocess Rust Opus path.
pub fn is_native_opus_candidate(source: &str, settings: &AudioSettings) -> bool {
    if std::env::var("ODE_NO_NATIVE_OPUS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return false;
    }
    if !matches!(settings.eq, EqPreset::Flat | EqPreset::Off) {
        return false;
    }
    if (settings.speed - 1.0).abs() > 0.0001 {
        return false;
    }
    let lower = source.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return lower.ends_with(".webm");
    }
    lower.contains("mime=audio%2fwebm")
        || lower.contains("mime=audio/webm")
        || lower.contains("itag=251")
        || lower.contains("itag=250")
        || lower.contains("itag=249")
        || lower.contains(".webm")
}

/// Extract total content length from YouTube's `clen=<bytes>` query param if present.
fn parse_clen(url: &str) -> Option<u64> {
    let q = url.split_once('?')?.1;
    for pair in q.split('&') {
        if let Some(v) = pair.strip_prefix("clen=") {
            if let Ok(n) = v.parse::<u64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// True for transient HTTP statuses worth retrying (backoff + fresh agent).
/// Permanent signed-URL failures (403/404/410) fail fast so the daemon can
/// evict the dead URL and re-resolve a fresh one immediately.
pub(crate) fn is_retryable_range_status(code: u16) -> bool {
    matches!(code, 429 | 500 | 502 | 503 | 504)
}
/// Sliding-window `Read + Seek` adapter over HTTP byte ranges (single 512 KiB buffer).
struct HttpRangeReader {
    agent: ureq::Agent,
    url: String,
    pos: u64,
    total_len: Option<u64>,
    buf: Vec<u8>,
    buf_start: u64,
    buf_len: usize,
    cache_writer: Option<CacheWriter>,
}

impl HttpRangeReader {
    fn new(url: String, cache_target: Option<(Paths, String)>) -> io::Result<Self> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(6))
            .timeout(Duration::from_secs(12))
            .build();
        let total_len = parse_clen(&url);
        let cache_writer = CacheWriter::maybe_start(cache_target, total_len);
        let mut r = HttpRangeReader {
            agent,
            url,
            pos: 0,
            total_len,
            buf: vec![0u8; RANGE_CHUNK_BYTES],
            buf_start: 0,
            buf_len: 0,
            cache_writer,
        };
        // Prime first window so header parsing fails fast (allowing ffmpeg fallback).
        r.fetch_window(0)?;
        Ok(r)
    }

    fn fetch_window(&mut self, start: u64) -> io::Result<()> {
        if let Some(total) = self.total_len {
            if start >= total {
                self.buf_start = total;
                self.buf_len = 0;
                return Ok(());
            }
        }
        let end = match self.total_len {
            Some(total) => (start + RANGE_CHUNK_BYTES as u64 - 1).min(total - 1),
            None => start + RANGE_CHUNK_BYTES as u64 - 1,
        };
        let range_hdr = format!("bytes={start}-{end}");
        let mut last_err: Option<io::Error> = None;
        for attempt in 0..MAX_RANGE_RETRIES {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(250 * attempt as u64));
                // Fresh agent on retry in case a keep-alive TLS socket died mid-stream.
                self.agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(6))
                    .timeout(Duration::from_secs(12))
                    .build();
            }
            let resp = match self
                .agent
                .get(&self.url)
                .set("User-Agent", "Mozilla/5.0")
                .set("Range", &range_hdr)
                .call()
            {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => {
                    let err = io::Error::other(format!(
                        "http range {range_hdr} status {code} attempt {}/{}",
                        attempt + 1,
                        MAX_RANGE_RETRIES
                    ));
                    if !is_retryable_range_status(code) || attempt + 1 == MAX_RANGE_RETRIES {
                        return Err(err);
                    }
                    last_err = Some(err);
                    continue;
                }
                Err(e) => {
                    last_err = Some(io::Error::other(format!(
                        "http range {range_hdr} attempt {}/{} failed: {e}",
                        attempt + 1,
                        MAX_RANGE_RETRIES
                    )));
                    if attempt + 1 == MAX_RANGE_RETRIES {
                        return Err(last_err.take().unwrap());
                    }
                    continue;
                }
            };
            if self.total_len.is_none() {
                if let Some(cr) = resp.header("Content-Range") {
                    if let Some(total_s) = cr.rsplit('/').next() {
                        if let Ok(n) = total_s.trim().parse::<u64>() {
                            if n > 0 {
                                self.total_len = Some(n);
                            }
                        }
                    }
                }
            }
            let mut reader = resp.into_reader();
            let mut filled = 0usize;
            let mut read_err = None;
            while filled < self.buf.len() {
                match reader.read(&mut self.buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        read_err = Some(e);
                        break;
                    }
                }
            }
            if filled > 0 {
                self.buf_start = start;
                self.buf_len = filled;
                if let Some(ref mut cw) = self.cache_writer {
                    if !cw.write_window(start, &self.buf[..filled]) {
                        self.cache_writer = None;
                    }
                }
                return Ok(());
            }
            last_err =
                read_err.or_else(|| Some(io::Error::other(format!("empty body for {range_hdr}"))));
        }
        Err(last_err.unwrap_or_else(|| io::Error::other(format!("http range failed: {range_hdr}"))))
    }
}

impl Read for HttpRangeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let Some(total) = self.total_len {
            if self.pos >= total {
                return Ok(0);
            }
        }
        let buf_end = self.buf_start + self.buf_len as u64;
        if self.pos < self.buf_start || self.pos >= buf_end {
            self.fetch_window(self.pos)?;
            if self.buf_len == 0 {
                return Ok(0);
            }
        }
        let off = (self.pos - self.buf_start) as usize;
        let avail = self.buf_len - off;
        let take = avail.min(out.len());
        out[..take].copy_from_slice(&self.buf[off..off + take]);
        self.pos += take as u64;
        Ok(take)
    }
}

impl Seek for HttpRangeReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target: i128 = match style {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
            SeekFrom::End(delta) => {
                let total = self
                    .total_len
                    .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "unknown length"))?;
                total as i128 + delta as i128
            }
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

enum MediaSource {
    Http(Box<HttpRangeReader>),
    File(std::fs::File),
}

impl Read for MediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            MediaSource::Http(r) => r.read(buf),
            MediaSource::File(f) => f.read(buf),
        }
    }
}

impl Seek for MediaSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            MediaSource::Http(r) => r.seek(pos),
            MediaSource::File(f) => f.seek(pos),
        }
    }
}

/// Lightweight zero-buffer RMS loudness leveler (runs inline when `normalize=ON`).
struct SoftLeveler {
    env_sq: f32,
    gain: f32,
}

impl SoftLeveler {
    fn new() -> Self {
        SoftLeveler {
            env_sq: 0.04, // seed at ~-14 dBFS RMS so song start doesn't pump
            gain: 1.0,
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        const TARGET_RMS: f32 = 0.20;
        const MAX_GAIN: f32 = 2.5;
        const MIN_GAIN: f32 = 0.35;
        const ENV_ALPHA: f32 = 0.00012; // ~350 ms window @ 48 kHz
        for frame in samples.as_chunks_mut::<CHANNELS>().0 {
            let p = 0.5 * (frame[0] * frame[0] + frame[1] * frame[1]);
            self.env_sq += ENV_ALPHA * (p - self.env_sq);
            let rms = self.env_sq.max(1e-6).sqrt();
            let desired = (TARGET_RMS / rms).clamp(MIN_GAIN, MAX_GAIN);
            let coeff = if desired < self.gain { 0.002 } else { 0.00005 };
            self.gain += coeff * (desired - self.gain);
            for s in frame {
                let y = *s * self.gain;
                // Gentle soft-clip above ±0.92 to avoid harsh digital overs.
                *s = if y.abs() > 0.92 {
                    y.signum() * (0.92 + 0.06 * ((y.abs() - 0.92) / 0.08).tanh())
                } else {
                    y
                };
            }
        }
    }
}

/// Parse `OpusHead` pre-skip (samples per channel) from Matroska CodecPrivate.
fn parse_opus_pre_skip(codec_private: Option<&[u8]>) -> usize {
    match codec_private {
        Some(b) if b.len() >= 12 && &b[..8] == b"OpusHead" => {
            u16::from_le_bytes([b[10], b[11]]) as usize
        }
        _ => 0,
    }
}

/// Spawn an in-process pure-Rust WebM/Opus decoder feeding `Decoder`.
/// Returns immediately (<1ms): container open + initial HTTP range + Opus init
/// run inside the background thread so the reducer never blocks on network I/O.
/// Any open/decode failure is reported through `read_failed` + `stderr_tail`.
pub fn spawn_native_opus(
    source: &str,
    start_pos_secs: f64,
    duration_src_secs: Option<f64>,
    settings: &AudioSettings,
) -> Result<Decoder, String> {
    let frames_read = Arc::new(AtomicU64::new(0));
    let consumed_out = Arc::new(AtomicU64::new(0));
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let read_failed = Arc::new(AtomicBool::new(false));
    let (tx, rx): (SyncSender<Vec<f32>>, Receiver<Vec<f32>>) = sync_channel(CHANNEL_BOUND);

    let frames_writer = frames_read.clone();
    let stop_worker = stop_flag.clone();
    let failed_worker = read_failed.clone();
    let tail_worker = stderr_tail.clone();
    let normalize = settings.normalize;
    let source_owned = source.to_string();
    let target_start_ns = (start_pos_secs * 1_000_000_000.0) as u64;

    std::thread::Builder::new()
        .name("ode-opus-dec".to_string())
        .spawn(move || {
            let fail = |msg: String| {
                failed_worker.store(true, Ordering::Relaxed);
                if let Ok(mut t) = tail_worker.lock() {
                    *t = msg;
                }
            };

            let cache_target = if start_pos_secs <= 0.05 {
                take_cache_target(&source_owned)
            } else {
                let _ = take_cache_target(&source_owned);
                None
            };
            let reader =
                if source_owned.starts_with("http://") || source_owned.starts_with("https://") {
                    match HttpRangeReader::new(source_owned.clone(), cache_target) {
                        Ok(r) => MediaSource::Http(Box::new(r)),
                        Err(e) => return fail(format!("http open: {e}")),
                    }
                } else {
                    match std::fs::File::open(&source_owned) {
                        Ok(f) => MediaSource::File(f),
                        Err(e) => return fail(format!("file open: {e}")),
                    }
                };

            let mut mkv = match MatroskaFile::open(reader) {
                Ok(m) => m,
                Err(e) => return fail(format!("webm open: {e:?}")),
            };
            let (track_num, channels, pre_skip) = {
                let track = match mkv
                    .tracks()
                    .iter()
                    .find(|t| t.track_type() == TrackType::Audio && t.codec_id() == "A_OPUS")
                {
                    Some(t) => t,
                    None => {
                        return fail("no A_OPUS audio track in WebM container".to_string());
                    }
                };
                let ch = track
                    .audio()
                    .map(|a| a.channels().get() as usize)
                    .unwrap_or(2);
                let pre = parse_opus_pre_skip(track.codec_private());
                (track.track_number().get(), ch.clamp(1, 2), pre)
            };

            let time_scale_ns = mkv.info().timestamp_scale().get();
            if start_pos_secs > 0.05 {
                let target_units =
                    ((start_pos_secs * 1_000_000_000.0) / time_scale_ns as f64) as u64;
                if let Err(e) = mkv.seek(target_units) {
                    return fail(format!("webm seek failed: {e:?}"));
                }
            }

            let mut opus = match OpusDecoder::new(SAMPLE_RATE as i32, channels) {
                Ok(d) => d,
                Err(e) => return fail(format!("opus init: {e:?}")),
            };

            let mut frame = Frame::default();
            let mut decode_buf = vec![0.0f32; MAX_OPUS_FRAME_SAMPLES * channels];
            let mut out_chunk = Vec::with_capacity(CHUNK_FRAMES * CHANNELS);
            let mut leveler = SoftLeveler::new();
            let mut skip_left = if start_pos_secs <= 0.05 { pre_skip } else { 0 };

            loop {
                if stop_worker.load(Ordering::Relaxed) {
                    break;
                }
                match mkv.next_frame(&mut frame) {
                    Ok(true) => {
                        if frame.track != track_num {
                            continue;
                        }
                        let ts_ns = frame.timestamp.saturating_mul(time_scale_ns);
                        if start_pos_secs > 0.05 && ts_ns + 60_000_000 < target_start_ns {
                            continue;
                        }
                        let n =
                            match opus.decode(&frame.data, MAX_OPUS_FRAME_SAMPLES, &mut decode_buf)
                            {
                                Ok(n) => n,
                                Err(_) => {
                                    // Packet loss concealment fallback for a single bad packet.
                                    match opus.decode(&[], 960, &mut decode_buf) {
                                        Ok(n) => n,
                                        Err(_) => continue,
                                    }
                                }
                            };
                        let start_i = if skip_left > 0 {
                            let s = skip_left.min(n);
                            skip_left -= s;
                            s
                        } else {
                            0
                        };
                        for i in start_i..n {
                            if channels == 2 {
                                out_chunk.push(decode_buf[i * 2]);
                                out_chunk.push(decode_buf[i * 2 + 1]);
                            } else {
                                let m = decode_buf[i];
                                out_chunk.push(m);
                                out_chunk.push(m);
                            }
                            if out_chunk.len() >= CHUNK_FRAMES * CHANNELS {
                                if normalize {
                                    leveler.process(&mut out_chunk);
                                }
                                let frames = (out_chunk.len() / CHANNELS) as u64;
                                if tx
                                    .send(std::mem::replace(
                                        &mut out_chunk,
                                        Vec::with_capacity(CHUNK_FRAMES * CHANNELS),
                                    ))
                                    .is_err()
                                {
                                    return;
                                }
                                frames_writer.fetch_add(frames, Ordering::Relaxed);
                            }
                        }
                    }
                    Ok(false) => break,
                    Err(e) => {
                        fail(format!("native opus read error: {e:?}"));
                        break;
                    }
                }
            }
            if !out_chunk.is_empty()
                && !stop_worker.load(Ordering::Relaxed)
                && !failed_worker.load(Ordering::Relaxed)
            {
                if normalize {
                    leveler.process(&mut out_chunk);
                }
                let frames = (out_chunk.len() / CHANNELS) as u64;
                if tx.send(out_chunk).is_ok() {
                    frames_writer.fetch_add(frames, Ordering::Relaxed);
                }
            }
        })
        .map_err(|e| format!("spawn opus thread: {e}"))?;

    Ok(Decoder::from_native_channel(
        rx,
        frames_read,
        consumed_out,
        stop_flag,
        read_failed,
        start_pos_secs,
        settings.speed,
        duration_src_secs,
        stderr_tail,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_settings() -> AudioSettings {
        AudioSettings {
            volume: 80,
            speed: 1.0,
            eq: EqPreset::Flat,
            normalize: true,
            crossfade_secs: 0.0,
        }
    }

    #[test]
    fn classifies_webm_opus_candidates() {
        let s = flat_settings();
        assert!(is_native_opus_candidate(
            "https://rr1.googlevideo.com/videoplayback?itag=251&mime=audio%2Fwebm&clen=1234",
            &s
        ));
        assert!(is_native_opus_candidate("/tmp/track.webm", &s));
        assert!(!is_native_opus_candidate("/tmp/track.flac", &s));
        assert!(!is_native_opus_candidate(
            "https://rr1.googlevideo.com/videoplayback?itag=140&mime=audio%2Fmp4",
            &s
        ));
        let mut eq_s = s.clone();
        eq_s.eq = EqPreset::Bass;
        assert!(!is_native_opus_candidate("/tmp/track.webm", &eq_s));
        let mut spd_s = s;
        spd_s.speed = 1.25;
        assert!(!is_native_opus_candidate("/tmp/track.webm", &spd_s));
    }

    #[test]
    fn parses_clen_and_opus_pre_skip() {
        assert_eq!(
            parse_clen("https://example.com/v?a=1&clen=3456789&b=2"),
            Some(3456789)
        );
        assert_eq!(parse_clen("https://example.com/v?a=1"), None);
        let mut head = b"OpusHead\x01\x02\x38\x01".to_vec();
        head.extend_from_slice(&[0u8; 7]);
        assert_eq!(parse_opus_pre_skip(Some(&head)), 312);
        assert_eq!(parse_opus_pre_skip(None), 0);
    }

    #[test]
    fn is_retryable_range_status() {
        for code in [403u16, 404, 410] {
            assert!(
                !super::is_retryable_range_status(code),
                "status {code} should fail fast (dead signed URL)"
            );
        }
        for code in [429u16, 500, 502, 503, 504] {
            assert!(
                super::is_retryable_range_status(code),
                "status {code} should be retried as transient"
            );
        }
    }

    #[test]
    fn spawn_native_opus_nonexistent_file_fails_cleanly_async() {
        let dec = spawn_native_opus(
            "/tmp/ode-definitely-missing-opus-native-test.webm",
            0.0,
            None,
            &flat_settings(),
        )
        .expect("spawn should return immediately; open happens in background");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if dec.read_failed.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            dec.read_failed.load(std::sync::atomic::Ordering::Relaxed),
            "nonexistent file must report read_failed cleanly (no panic/hang)"
        );
        let tail = dec.stderr_tail.lock().unwrap().clone();
        assert!(
            tail.contains("file open") || tail.contains("webm open"),
            "stderr_tail should explain open failure, got: {tail}"
        );
    }

    #[test]
    fn cache_writer_commits_sequential_and_drops_on_seek_ahead() {
        let base = std::env::temp_dir().join(format!("ode-cw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = Paths {
            config_dir: base.join("config"),
            state_dir: base.join("state"),
            cache_dir: base.join("cache"),
        };
        paths.ensure().unwrap();

        // Sequential write-through commits cleanly.
        let mut cw = CacheWriter::maybe_start(Some((paths.clone(), "seq123".into())), Some(10))
            .expect("should start part file");
        assert!(cw.write_window(0, b"12345"));
        assert!(!cw.committed);
        // Overlapping retry window is ignored safely.
        assert!(cw.write_window(2, b"34567"));
        assert!(!cw.committed);
        assert!(cw.write_window(7, b"890"));
        assert!(cw.committed);
        drop(cw);
        let saved = audio_cache::lookup(&paths, "seq123").expect("committed file must exist");
        assert_eq!(std::fs::read(&saved).unwrap(), b"1234567890");

        // Seek-ahead gap aborts and deletes .part on drop.
        let mut cw2 = CacheWriter::maybe_start(Some((paths.clone(), "gap123".into())), Some(10))
            .expect("should start part file");
        let tmp = cw2.tmp_path.clone();
        assert!(cw2.write_window(0, b"123"));
        assert!(!cw2.write_window(6, b"789"));
        drop(cw2);
        assert!(!tmp.exists(), "incomplete .part file must be removed");
        assert!(audio_cache::lookup(&paths, "gap123").is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
