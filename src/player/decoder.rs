//! One ffmpeg decoder child + bounded PCM channel (~1 s max), and the
//! shared mixing state touched by the output callback / null consumer.

use crate::player::backend::AudioSettings;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};

pub const SAMPLE_RATE: u64 = 48000;
pub const CHANNELS: usize = 2;
pub const CHUNK_FRAMES: usize = 2048;
pub const CHANNEL_BOUND: usize = 24; // 24 * 2048 frames ~= 1.02 s

/// Exact ffmpeg argv for one decoder spawn (Phase 0 amendment).
pub fn build_ffmpeg_args(
    source: &str,
    start_pos_secs: f64,
    settings: &AudioSettings,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
    ];
    if start_pos_secs > 0.05 {
        args.push("-ss".to_string());
        args.push(format!("{start_pos_secs:.3}"));
    }
    if source.starts_with("http://") || source.starts_with("https://") {
        for a in [
            "-reconnect",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_delay_max",
            "5",
        ] {
            args.push(a.to_string());
        }
    }
    args.push("-i".to_string());
    args.push(source.to_string());

    let mut filters: Vec<String> = Vec::new();
    if settings.normalize {
        // Phase 6 RSS fix: loudnorm allocated ~52 MB ring buffer (71 MB ffmpeg RSS);
        // dynaudnorm stays flat at ~17.6 MB RSS / 6.6 MB dirty.
        filters.push("dynaudnorm=f=250:g=31:p=0.95".to_string());
    }
    if let Some(eq) = settings.eq.ffmpeg_filter() {
        filters.push(eq);
    }
    if (settings.speed - 1.0).abs() > 0.0001 {
        filters.push(format!("atempo={}", settings.speed));
    }
    if !filters.is_empty() {
        args.push("-af".to_string());
        args.push(filters.join(","));
    }
    for a in ["-vn", "-f", "f32le", "-ar", "48000", "-ac", "2", "-"] {
        args.push(a.to_string());
    }
    args
}

pub struct Decoder {
    rx: Receiver<Vec<f32>>,
    cur: Vec<f32>,
    cur_off: usize,
    disconnected: AtomicBool,
    pub read_failed: Arc<AtomicBool>,
    frames_read: Arc<AtomicU64>,
    consumed_out: Arc<AtomicU64>,
    child: Option<Arc<Mutex<Child>>>,
    stop_flag: Option<Arc<AtomicBool>>,
    start_pos_secs: f64,
    speed: f32,
    duration_src_secs: Option<f64>,
    pub(crate) stderr_tail: Arc<Mutex<String>>,
}

impl Decoder {
    #[allow(clippy::too_many_arguments)]
    pub fn from_native_channel(
        rx: Receiver<Vec<f32>>,
        frames_read: Arc<AtomicU64>,
        consumed_out: Arc<AtomicU64>,
        stop_flag: Arc<AtomicBool>,
        read_failed: Arc<AtomicBool>,
        start_pos_secs: f64,
        speed: f32,
        duration_src_secs: Option<f64>,
        stderr_tail: Arc<Mutex<String>>,
    ) -> Self {
        Decoder {
            rx,
            cur: Vec::new(),
            cur_off: 0,
            disconnected: AtomicBool::new(false),
            read_failed,
            frames_read,
            consumed_out,
            child: None,
            stop_flag: Some(stop_flag),
            start_pos_secs,
            speed,
            duration_src_secs,
            stderr_tail,
        }
    }
    pub fn pid(&self) -> i32 {
        self.child
            .as_ref()
            .and_then(|ch| ch.lock().ok().map(|c| c.id() as i32))
            .unwrap_or(0)
    }
    fn kill(&self) {
        if let Some(flag) = &self.stop_flag {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(ch) = &self.child {
            if let Ok(mut c) = ch.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    pub fn source_position(&self) -> f64 {
        self.start_pos_secs
            + (self.consumed_out.load(Ordering::Relaxed) as f64 / SAMPLE_RATE as f64)
                * self.speed as f64
    }
    pub fn remaining_frames(&self) -> u64 {
        match self.duration_src_secs {
            Some(d) => {
                let remaining_src = (d - self.source_position()).max(0.0);
                (remaining_src * SAMPLE_RATE as f64 / self.speed.max(0.01) as f64) as u64
            }
            None => u64::MAX,
        }
    }
    pub fn buffered_frames(&self) -> u64 {
        self.frames_read
            .load(Ordering::Relaxed)
            .saturating_sub(self.consumed_out.load(Ordering::Relaxed))
    }
    pub fn is_drained(&self) -> bool {
        self.disconnected.load(Ordering::Relaxed) && self.cur_off >= self.cur.len()
    }
    pub fn pull_into(&mut self, out: &mut [f32]) -> usize {
        let want = out.len() / CHANNELS;
        let mut filled = 0usize;
        while filled < want {
            if self.cur_off >= self.cur.len() {
                match self.rx.try_recv() {
                    Ok(chunk) => {
                        self.cur = chunk;
                        self.cur_off = 0;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.disconnected.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            let avail = (self.cur.len() - self.cur_off) / CHANNELS;
            let take = avail.min(want - filled);
            if take == 0 {
                break;
            }
            let s0 = self.cur_off;
            let d0 = filled * CHANNELS;
            out[d0..d0 + take * CHANNELS].copy_from_slice(&self.cur[s0..s0 + take * CHANNELS]);
            self.cur_off += take * CHANNELS;
            filled += take;
        }
        if filled > 0 {
            self.consumed_out
                .fetch_add(filled as u64, Ordering::Relaxed);
        }
        filled
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.kill();
    }
}

const STDERR_TAIL_MAX_BYTES: usize = 8192;

fn truncate_tail_utf8(t: &mut String, max_bytes: usize) {
    if t.len() <= max_bytes {
        return;
    }
    let mut cut = (t.len() / 2).max(t.len().saturating_sub(max_bytes));
    while cut < t.len() && !t.is_char_boundary(cut) {
        cut += 1;
    }
    t.drain(..cut);
}

fn pump_stdout_pcm(
    mut stdout: impl Read,
    tx: SyncSender<Vec<f32>>,
    frames_writer: Arc<AtomicU64>,
    read_failed: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<String>>,
) {
    let mut buf = vec![0u8; CHUNK_FRAMES * CHANNELS * 4];
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                read_failed.store(true, Ordering::Relaxed);
                let msg = crate::redact::redact(&format!("stdout read error: {e}"));
                if let Ok(mut t) = stderr_tail.lock() {
                    if !t.is_empty() && !t.ends_with('\n') {
                        t.push('\n');
                    }
                    t.push_str(&msg);
                    truncate_tail_utf8(&mut t, STDERR_TAIL_MAX_BYTES);
                }
                break;
            }
            Ok(n) => {
                let usable = n - (n % 4);
                let mut samples = Vec::with_capacity(usable / 4);
                for chunk in buf[..usable].as_chunks::<4>().0 {
                    samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
                let frames = (samples.len() / CHANNELS) as u64;
                if tx.send(samples).is_err() {
                    break;
                }
                frames_writer.fetch_add(frames, Ordering::Relaxed);
            }
        }
    }
}

pub fn spawn_decoder(
    source: &str,
    start_pos_secs: f64,
    duration_src_secs: Option<f64>,
    settings: &AudioSettings,
) -> Result<Decoder, String> {
    // Prefer zero-subprocess pure-Rust WebM/Opus decoder when eligible.
    // Falls back transparently to ffmpeg on any non-Opus/EQ/speed/header case.
    if crate::player::opus_native::is_native_opus_candidate(source, settings) {
        if let Ok(dec) = crate::player::opus_native::spawn_native_opus(
            source,
            start_pos_secs,
            duration_src_secs,
            settings,
        ) {
            return Ok(dec);
        }
    }
    let ffmpeg = crate::resolve::ytdlp::binary_in_path("ffmpeg")
        .ok_or_else(|| "missing_binary: ffmpeg not found on PATH".to_string())?;
    let args = build_ffmpeg_args(source, start_pos_secs, settings);
    let mut child = Command::new(&ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn ffmpeg failed: {e}"))?;

    let frames_read = Arc::new(AtomicU64::new(0));
    let consumed_out = Arc::new(AtomicU64::new(0));
    let read_failed = Arc::new(AtomicBool::new(false));
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let (tx, rx): (SyncSender<Vec<f32>>, Receiver<Vec<f32>>) = sync_channel(CHANNEL_BOUND);

    let stdout = child.stdout.take().expect("stdout piped");
    let frames_writer = frames_read.clone();
    let failed_writer = read_failed.clone();
    let stdout_tail = stderr_tail.clone();
    std::thread::spawn(move || {
        pump_stdout_pcm(stdout, tx, frames_writer, failed_writer, stdout_tail);
    });

    if let Some(mut stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = crate::redact::redact(&String::from_utf8_lossy(&buf[..n]));
                        if let Ok(mut t) = tail.lock() {
                            t.push_str(&text);
                            truncate_tail_utf8(&mut t, STDERR_TAIL_MAX_BYTES);
                        }
                    }
                }
            }
        });
    }

    Ok(Decoder {
        rx,
        cur: Vec::new(),
        cur_off: 0,
        disconnected: AtomicBool::new(false),
        read_failed,
        frames_read,
        consumed_out,
        child: Some(Arc::new(Mutex::new(child))),
        stop_flag: None,
        start_pos_secs,
        speed: settings.speed,
        duration_src_secs,
        stderr_tail,
    })
}

/// Mixing state shared with the audio callback. Volume/crossfade are
/// atomics so the callback never needs the settings lock.
pub struct Shared {
    pub primary: Option<Decoder>,
    pub next: Option<Decoder>,
    mixing: bool,
    fade_done_frames: u64,
    scratch1: Vec<f32>,
    scratch2: Vec<f32>,
    pub ended: AtomicBool,
    pub promoted: AtomicU64,
    pub error_taken: bool,
    pub volume_percent: AtomicU32,
    pub crossfade_secs_bits: AtomicU32,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            primary: None,
            next: None,
            mixing: false,
            fade_done_frames: 0,
            scratch1: Vec::new(),
            scratch2: Vec::new(),
            ended: AtomicBool::new(false),
            promoted: AtomicU64::new(0),
            error_taken: false,
            volume_percent: AtomicU32::new(80),
            crossfade_secs_bits: AtomicU32::new(0.0f32.to_bits()),
        }
    }
}

impl Shared {
    fn crossfade_frames(&self) -> u64 {
        (f32::from_bits(self.crossfade_secs_bits.load(Ordering::Relaxed)) * SAMPLE_RATE as f32)
            as u64
    }
    pub fn promote(&mut self) {
        if self.next.is_some() {
            self.primary = self.next.take();
            self.mixing = false;
            self.fade_done_frames = 0;
            self.promoted.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn reset_mix(&mut self) {
        self.mixing = false;
        self.fade_done_frames = 0;
    }
    /// Pull interleaved stereo frames; returns frames written.
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        let requested = out.len() / CHANNELS;
        if requested == 0 {
            return 0;
        }
        if self.primary.is_none() {
            if self.next.is_some() {
                self.promote();
            } else {
                return 0;
            }
        }
        let xf = self.crossfade_frames();
        if !self.mixing && xf > 0 && self.next.is_some() {
            let start = {
                let p = self.primary.as_ref().unwrap();
                match p.duration_src_secs {
                    Some(_) => p.remaining_frames() <= xf,
                    None => {
                        p.is_drained()
                            || (p.disconnected.load(Ordering::Relaxed) && p.buffered_frames() <= xf)
                    }
                }
            };
            if start {
                self.mixing = true;
                self.fade_done_frames = 0;
            }
        }
        if self.mixing && self.next.is_some() {
            if self.scratch1.len() < out.len() {
                self.scratch1.resize(out.len(), 0.0);
            }
            if self.scratch2.len() < out.len() {
                self.scratch2.resize(out.len(), 0.0);
            }
            self.scratch1[..out.len()].fill(0.0);
            self.scratch2[..out.len()].fill(0.0);
            let n1 = self
                .primary
                .as_mut()
                .unwrap()
                .pull_into(&mut self.scratch1[..out.len()]);
            let n2 = self
                .next
                .as_mut()
                .unwrap()
                .pull_into(&mut self.scratch2[..out.len()]);
            let window_left = xf.saturating_sub(self.fade_done_frames) as usize;
            let n = n1.max(n2).min(window_left.max(1));
            for i in 0..n {
                let progress =
                    ((self.fade_done_frames + i as u64) as f32 / xf.max(1) as f32).clamp(0.0, 1.0);
                let gp = (progress * std::f32::consts::FRAC_PI_2).cos();
                let gn = (progress * std::f32::consts::FRAC_PI_2).sin();
                for ch in 0..CHANNELS {
                    out[i * CHANNELS + ch] = self.scratch1[i * CHANNELS + ch] * gp
                        + self.scratch2[i * CHANNELS + ch] * gn;
                }
            }
            self.fade_done_frames += n as u64;
            let primary_drained = self
                .primary
                .as_ref()
                .map(|p| p.is_drained())
                .unwrap_or(true);
            if primary_drained || self.fade_done_frames >= xf {
                self.promote();
                if n < requested {
                    let rest = self.pull(&mut out[n * CHANNELS..]);
                    return n + rest;
                }
            }
            return n;
        }
        let n = self.primary.as_mut().unwrap().pull_into(out);
        if n < requested {
            let (drained, failed) = self
                .primary
                .as_ref()
                .map(|p| (p.is_drained(), p.read_failed.load(Ordering::Relaxed)))
                .unwrap_or((false, false));
            if drained {
                if !failed && self.next.is_some() {
                    self.promote();
                    let rest = self.pull(&mut out[n * CHANNELS..]);
                    return n + rest;
                }
                if !failed {
                    self.ended.store(true, Ordering::Relaxed);
                }
            }
        }
        n
    }
    pub fn take_error(&mut self) -> Option<String> {
        if self.error_taken {
            return None;
        }
        let p = self.primary.as_ref()?;
        let zero_audio_exit = p.disconnected.load(Ordering::Relaxed)
            && p.frames_read.load(Ordering::Relaxed) == 0
            && p.consumed_out.load(Ordering::Relaxed) == 0;
        let mid_track_fail = p.is_drained() && p.read_failed.load(Ordering::Relaxed);
        if zero_audio_exit || mid_track_fail {
            self.error_taken = true;
            let tail = p
                .stderr_tail
                .lock()
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            if tail.is_empty() {
                Some("decoder exited without producing audio".to_string())
            } else {
                Some(crate::redact::redact(&tail))
            }
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EqPreset;

    fn test_settings() -> AudioSettings {
        AudioSettings {
            volume: 80,
            speed: 1.0,
            eq: EqPreset::Bass,
            normalize: true,
            crossfade_secs: 2.0,
        }
    }

    #[test]
    fn ffmpeg_args_for_http_include_reconnect_and_filters() {
        let args = build_ffmpeg_args("https://example.com/stream?x=1", 30.0, &test_settings());
        let joined = args.join(" ");
        assert!(args.contains(&"-ss".to_string()), "{joined}");
        assert!(joined.contains("-reconnect 1"), "{joined}");
        assert!(joined.contains("-reconnect_streamed 1"), "{joined}");
        assert!(joined.contains("-reconnect_delay_max 5"), "{joined}");
        assert!(joined.contains("dynaudnorm=f=250:g=31:p=0.95"), "{joined}");
        assert!(joined.contains("equalizer=f=60"), "{joined}");
        assert!(joined.contains("-f f32le"), "{joined}");
        assert!(joined.contains("-ar 48000"), "{joined}");
        assert!(joined.contains("-ac 2"), "{joined}");
    }

    #[test]
    fn ffmpeg_args_for_local_file_have_no_reconnect() {
        let mut s = test_settings();
        s.speed = 1.5;
        let args = build_ffmpeg_args("/music/song.flac", 0.0, &s);
        let joined = args.join(" ");
        assert!(!joined.contains("-reconnect"), "{joined}");
        assert!(!joined.contains("-ss"), "{joined}");
        assert!(joined.contains("atempo=1.5"), "{joined}");
    }

    #[test]
    fn flat_eq_off_has_no_equalizer() {
        let mut s = test_settings();
        s.eq = EqPreset::Off;
        s.normalize = false;
        let args = build_ffmpeg_args("/music/song.flac", 0.0, &s);
        assert!(!args.iter().any(|a| a == "-af"), "{args:?}");
    }

    #[test]
    fn mid_track_read_failure_triggers_error_not_eof() {
        let (tx, rx) = sync_channel(2);
        let frames_read = Arc::new(AtomicU64::new(48_000));
        let consumed_out = Arc::new(AtomicU64::new(48_000));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let read_failed = Arc::new(AtomicBool::new(true));
        let tail = Arc::new(Mutex::new("http range 500".to_string()));
        drop(tx); // simulate closed stream after error
        let dec = Decoder::from_native_channel(
            rx,
            frames_read,
            consumed_out,
            stop_flag,
            read_failed,
            0.0,
            1.0,
            Some(214.0),
            tail,
        );
        let mut shared = Shared {
            primary: Some(dec),
            ..Shared::default()
        };
        let mut out = vec![0.0f32; 512];
        assert_eq!(shared.pull(&mut out), 0);
        assert!(!shared.ended.load(Ordering::Relaxed));
        let err = shared.take_error().expect("expected mid-track error");
        assert!(err.contains("http range 500"), "{err}");
    }

    #[test]
    fn truncate_tail_utf8_handles_multibyte_boundaries() {
        let mut s = "é".repeat(5000); // 10_000 bytes, 2 bytes/char
        truncate_tail_utf8(&mut s, STDERR_TAIL_MAX_BYTES);
        assert!(s.len() <= STDERR_TAIL_MAX_BYTES);
        assert!(s.chars().all(|c| c == 'é'));

        // Exact odd-half byte length: 4097 chars = 8194 bytes -> len/2 = 4097 (mid-char)
        let mut odd = "é".repeat(4097);
        truncate_tail_utf8(&mut odd, STDERR_TAIL_MAX_BYTES);
        assert!(odd.len() <= STDERR_TAIL_MAX_BYTES);
        assert_eq!(odd.len() % 2, 0);
        assert!(odd.chars().all(|c| c == 'é'));
    }

    struct FailingPcmReader {
        emitted: bool,
    }

    impl Read for FailingPcmReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.emitted {
                self.emitted = true;
                // Emit 2 stereo frames (16 bytes of f32le silence).
                let bytes = [0u8; 16];
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "pipe snapped",
                ))
            }
        }
    }

    #[test]
    fn ffmpeg_stdout_read_error_sets_read_failed_and_reports_error() {
        let (tx, rx) = sync_channel(2);
        let frames_read = Arc::new(AtomicU64::new(0));
        let consumed_out = Arc::new(AtomicU64::new(0));
        let read_failed = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let tail = Arc::new(Mutex::new(String::new()));

        pump_stdout_pcm(
            FailingPcmReader { emitted: false },
            tx,
            frames_read.clone(),
            read_failed.clone(),
            tail.clone(),
        );

        assert!(read_failed.load(Ordering::Relaxed));
        let dec = Decoder::from_native_channel(
            rx,
            frames_read,
            consumed_out,
            stop_flag,
            read_failed,
            0.0,
            1.0,
            Some(10.0),
            tail,
        );
        let mut shared = Shared {
            primary: Some(dec),
            ..Shared::default()
        };
        let mut out = vec![0.0f32; 512];
        assert_eq!(shared.pull(&mut out), 2);
        assert!(!shared.ended.load(Ordering::Relaxed));
        let err = shared.take_error().expect("expected stdout read error");
        assert!(err.contains("pipe snapped"), "{err}");
    }
}
