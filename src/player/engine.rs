//! Engine core (decoder lifecycle) + cpal CoreAudio backend.

use crate::player::backend::{AudioBackend, AudioSettings};
use crate::player::decoder::{spawn_decoder, Shared, CHANNELS};
use crate::player::envelope::{AudioEnvelope, EnvelopeMeter};
use crate::types::EqPreset;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

pub struct EngineCore {
    pub settings: AudioSettings,
    pub shared: Arc<Mutex<Shared>>,
    pub envelope: EnvelopeMeter,
    pub playing: bool,
    pub saved_position: f64,
    pub current_source: Option<String>,
    pub current_duration: Option<f64>,
    pub next_source: Option<String>,
    pub next_duration: Option<f64>,
    last_promoted_seen: u64,
}

impl EngineCore {
    pub fn new(settings: AudioSettings) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let s = shared.lock().unwrap();
            s.volume_percent
                .store(settings.volume as u32, Ordering::Relaxed);
            s.crossfade_secs_bits
                .store(settings.crossfade_secs.to_bits(), Ordering::Relaxed);
        }
        EngineCore {
            settings,
            shared,
            envelope: EnvelopeMeter::default(),
            playing: false,
            saved_position: 0.0,
            current_source: None,
            current_duration: None,
            next_source: None,
            next_duration: None,
            last_promoted_seen: 0,
        }
    }

    pub fn spawn_into_primary(
        &mut self,
        source: &str,
        pos: f64,
        duration: Option<f64>,
    ) -> Result<(), String> {
        let dec = spawn_decoder(source, pos, duration, &self.settings)?;
        let mut s = self.shared.lock().unwrap();
        s.primary = Some(dec);
        s.next = None;
        s.reset_mix();
        s.ended.store(false, Ordering::Relaxed);
        s.error_taken = false;
        Ok(())
    }

    pub fn ensure_primary(&mut self) -> Result<(), String> {
        if self.shared.lock().unwrap().primary.is_some() {
            return Ok(());
        }
        match (&self.current_source, self.current_duration) {
            (Some(src), dur) => {
                let src = src.clone();
                self.spawn_into_primary(&src, self.saved_position, dur)
            }
            (None, _) => Err("no track loaded".to_string()),
        }
    }

    pub fn respawn_current(&mut self) -> Result<(), String> {
        let pos = self.core_position();
        match (&self.current_source, self.current_duration) {
            (Some(src), dur) => {
                let src = src.clone();
                self.saved_position = pos;
                self.next_source = None;
                self.next_duration = None;
                self.spawn_into_primary(&src, pos, dur)
            }
            (None, _) => Err("no track loaded".to_string()),
        }
    }

    pub fn core_load(
        &mut self,
        source: &str,
        pos: f64,
        duration: Option<f64>,
    ) -> Result<(), String> {
        {
            let mut s = self.shared.lock().unwrap();
            s.primary = None;
            s.next = None;
            s.reset_mix();
        }
        self.current_source = Some(source.to_string());
        self.current_duration = duration;
        self.next_source = None;
        self.next_duration = None;
        self.saved_position = pos;
        self.spawn_into_primary(source, pos, duration)
    }

    pub fn core_load_next(&mut self, source: &str, duration: Option<f64>) -> Result<(), String> {
        let dec = spawn_decoder(source, 0.0, duration, &self.settings)?;
        self.shared.lock().unwrap().next = Some(dec);
        self.next_source = Some(source.to_string());
        self.next_duration = duration;
        Ok(())
    }

    pub fn core_pause(&mut self) {
        self.saved_position = self.core_position();
        self.playing = false;
        self.envelope.clear();
        let mut s = self.shared.lock().unwrap();
        s.primary = None;
        s.next = None;
        s.reset_mix();
    }

    pub fn core_stop(&mut self) {
        self.playing = false;
        self.saved_position = 0.0;
        self.current_source = None;
        self.current_duration = None;
        self.next_source = None;
        self.next_duration = None;
        self.envelope.clear();
        let mut s = self.shared.lock().unwrap();
        s.primary = None;
        s.next = None;
        s.reset_mix();
        s.ended.store(false, Ordering::Relaxed);
    }

    pub fn core_position(&self) -> f64 {
        let s = self.shared.lock().unwrap();
        match &s.primary {
            Some(p) => p.source_position(),
            None => self.saved_position,
        }
    }

    pub fn core_apply_filter_change(&mut self) -> Result<(), String> {
        if self.playing {
            self.respawn_current()
        } else {
            Ok(())
        }
    }

    pub fn core_take_promotion(&mut self) -> bool {
        let cur = self.shared.lock().unwrap().promoted.load(Ordering::Relaxed);
        if cur > self.last_promoted_seen {
            self.last_promoted_seen = cur;
            self.current_source = self.next_source.take();
            self.current_duration = self.next_duration.take();
            self.saved_position = 0.0;
            true
        } else {
            false
        }
    }

    pub fn sync_atomics(&self) {
        let s = self.shared.lock().unwrap();
        s.volume_percent
            .store(self.settings.volume as u32, Ordering::Relaxed);
        s.crossfade_secs_bits
            .store(self.settings.crossfade_secs.to_bits(), Ordering::Relaxed);
    }

    pub fn child_pids(&self) -> Vec<i32> {
        let s = self.shared.lock().unwrap();
        let mut pids = Vec::new();
        if let Some(p) = &s.primary {
            pids.push(p.pid());
        }
        if let Some(n) = &s.next {
            pids.push(n.pid());
        }
        pids.into_iter().filter(|p| *p > 0).collect()
    }

    pub fn apply_filter_change_while_playing(&mut self) -> Result<(), String> {
        self.core_apply_filter_change()
    }
}

// ---------------------------------------------------------------------------
// FfmpegCpalBackend
// ---------------------------------------------------------------------------

enum StreamCmd {
    Start(std::sync::mpsc::Sender<Result<(), String>>),
    Stop(std::sync::mpsc::Sender<()>),
}

struct OutputAdapter {
    src_rate: u32,
    dst_rate: u32,
    dst_channels: usize,
    in_buf: Vec<f32>,
    available_frames: usize,
    phase: f64,
}

impl OutputAdapter {
    fn new(dst_rate: u32, dst_channels: usize) -> Self {
        let safe_rate = dst_rate.max(1);
        let safe_ch = dst_channels.max(1);
        OutputAdapter {
            src_rate: crate::player::decoder::SAMPLE_RATE as u32,
            dst_rate: safe_rate,
            dst_channels: safe_ch,
            in_buf: vec![0.0; 16_384 * CHANNELS],
            available_frames: 0,
            phase: 0.0,
        }
    }

    fn is_passthrough(&self) -> bool {
        self.dst_rate == self.src_rate && self.dst_channels == CHANNELS
    }

    /// Fill `data` (interleaved `dst_channels` @ `dst_rate`) by pulling 48 kHz
    /// stereo frames from `pull_stereo`. Returns number of valid samples written.
    fn fill<F>(&mut self, data: &mut [f32], mut pull_stereo: F) -> usize
    where
        F: FnMut(&mut [f32]) -> usize,
    {
        if self.is_passthrough() {
            let frames = pull_stereo(data);
            return frames * CHANNELS;
        }
        let dst_frames = data.len() / self.dst_channels;
        if dst_frames == 0 {
            return 0;
        }
        let step = self.src_rate as f64 / self.dst_rate as f64;
        let max_src_needed = ((dst_frames as f64) * step).ceil() as usize + 2;
        let needed_samples = max_src_needed * CHANNELS;
        if self.in_buf.len() < needed_samples {
            self.in_buf.resize(needed_samples, 0.0);
        }
        let mut written_frames = 0usize;
        for out_frame in 0..dst_frames {
            let idx = self.phase.floor() as usize;
            let needed = idx + 2;
            if needed > self.available_frames {
                // Shift remaining unread frames to front of buffer.
                let consumed = idx.min(self.available_frames);
                let rem = self.available_frames - consumed;
                if consumed > 0 {
                    self.in_buf
                        .copy_within(consumed * CHANNELS..self.available_frames * CHANNELS, 0);
                    self.available_frames = rem;
                    self.phase -= consumed as f64;
                }
                let free_samples = self.in_buf.len() - self.available_frames * CHANNELS;
                if free_samples >= CHANNELS {
                    let start = self.available_frames * CHANNELS;
                    let pulled = pull_stereo(&mut self.in_buf[start..start + free_samples]);
                    self.available_frames += pulled;
                }
            }
            let idx = self.phase.floor() as usize;
            if idx >= self.available_frames {
                break;
            }
            let frac = (self.phase - idx as f64) as f32;
            let l0 = self.in_buf[idx * CHANNELS];
            let r0 = self.in_buf[idx * CHANNELS + 1];
            let (l1, r1) = if idx + 1 < self.available_frames {
                (
                    self.in_buf[(idx + 1) * CHANNELS],
                    self.in_buf[(idx + 1) * CHANNELS + 1],
                )
            } else {
                (l0, r0)
            };
            let l = l0 + (l1 - l0) * frac;
            let r = r0 + (r1 - r0) * frac;
            let base = out_frame * self.dst_channels;
            if self.dst_channels == 1 {
                data[base] = 0.5 * (l + r);
            } else {
                data[base] = l;
                data[base + 1] = r;
                for ch in 2..self.dst_channels {
                    data[base + ch] = 0.0;
                }
            }
            self.phase += step;
            written_frames += 1;
        }
        written_frames * self.dst_channels
    }
}

struct StreamOwner {
    tx: std::sync::mpsc::Sender<StreamCmd>,
    active: bool,
}

impl StreamOwner {
    fn new(shared: Arc<Mutex<Shared>>, envelope: EnvelopeMeter) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<StreamCmd>();
        std::thread::Builder::new()
            .name("ode-audio-out".to_string())
            .spawn(move || {
                use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
                let mut stream: Option<cpal::Stream> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        StreamCmd::Start(reply) => {
                            if stream.is_some() {
                                let _ = reply.send(Ok(()));
                                continue;
                            }
                            let res = (|| -> Result<cpal::Stream, String> {
                                let host = cpal::default_host();
                                let device = host
                                    .default_output_device()
                                    .ok_or_else(|| "no audio output device available".to_string())?;
                                let mut config = None;
                                if let Ok(configs) = device.supported_output_configs() {
                                    for c in configs {
                                        if c.channels() == 2
                                            && c.min_sample_rate() <= cpal::SampleRate(48000)
                                            && c.max_sample_rate() >= cpal::SampleRate(48000)
                                            && c.sample_format() == cpal::SampleFormat::F32
                                        {
                                            config = Some(c.with_sample_rate(cpal::SampleRate(48000)).config());
                                            break;
                                        }
                                    }
                                }
                                let config = match config {
                                    Some(c) => c,
                                    None => device
                                        .default_output_config()
                                        .map_err(|e| format!("no default output config: {e}"))?
                                        .config(),
                                };
                                let s_arc = shared.clone();
                                let env = envelope.clone();
                                let dst_rate = config.sample_rate.0;
                                let dst_channels = config.channels as usize;
                                let mut adapter = OutputAdapter::new(dst_rate, dst_channels);
                                let st = device
                                    .build_output_stream(
                                        &config,
                                        move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                                            for s in data.iter_mut() {
                                                *s = 0.0;
                                            }
                                            let mut s = s_arc.lock().unwrap();
                                            let vol = s.volume_percent.load(Ordering::Relaxed) as f32 / 100.0;
                                            let total = adapter.fill(data, |buf| s.pull(buf));
                                            // Volume applied per-sample in the callback: 0 ms latency.
                                            for sample in data[..total].iter_mut() {
                                                *sample *= vol;
                                            }
                                            if total == 0 {
                                                env.clear();
                                            } else {
                                                let ch = dst_channels.max(1);
                                                let mut pcm = [0_i16; 1024];
                                                let chunk_len = total.min(pcm.len()) / ch * ch;
                                                if chunk_len > 0 {
                                                    for (dst, &src) in
                                                        pcm[..chunk_len].iter_mut().zip(&data[..chunk_len])
                                                    {
                                                        *dst = (src.clamp(-1.0, 1.0) * 32_767.0) as i16;
                                                    }
                                                    env.push_pcm_i16(&pcm[..chunk_len], ch);
                                                }
                                            }
                                        },
                                        move |err| {
                                            eprintln!("ode audio stream error: {err}");
                                        },
                                        None,
                                    )
                                    .map_err(|e| format!("failed to build output stream: {e}"))?;
                                st.play().map_err(|e| format!("failed to start stream: {e}"))?;
                                Ok(st)
                            })();
                            match res {
                                Ok(st) => {
                                    stream = Some(st);
                                    let _ = reply.send(Ok(()));
                                }
                                Err(e) => {
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                        StreamCmd::Stop(ack) => {
                            stream = None;
                            let _ = ack.send(());
                        }
                    }
                }
            })
            .expect("spawn audio output thread");
        StreamOwner { tx, active: false }
    }

    fn start(&mut self) -> Result<(), String> {
        if self.active {
            return Ok(());
        }
        let (rtx, rrx) = std::sync::mpsc::channel();
        self.tx
            .send(StreamCmd::Start(rtx))
            .map_err(|_| "audio output thread stopped".to_string())?;
        let res = rrx
            .recv()
            .map_err(|_| "audio output thread dropped reply".to_string())?;
        if res.is_ok() {
            self.active = true;
        }
        res
    }

    fn stop(&mut self) {
        if !self.active {
            return;
        }
        let (rtx, rrx) = std::sync::mpsc::channel();
        if self.tx.send(StreamCmd::Stop(rtx)).is_ok() {
            let _ = rrx.recv();
        }
        self.active = false;
    }
}

impl Drop for StreamOwner {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct FfmpegCpalBackend {
    pub core: EngineCore,
    stream: StreamOwner,
}

impl FfmpegCpalBackend {
    pub fn new(settings: AudioSettings) -> Self {
        let core = EngineCore::new(settings);
        let stream = StreamOwner::new(core.shared.clone(), core.envelope.clone());
        FfmpegCpalBackend { core, stream }
    }

    fn start_stream(&mut self) -> Result<(), String> {
        self.stream.start()?;
        self.core.playing = true;
        Ok(())
    }
}

impl AudioBackend for FfmpegCpalBackend {
    fn load(
        &mut self,
        source: &str,
        start_pos_secs: f64,
        duration_secs: Option<f64>,
    ) -> Result<(), String> {
        self.stream.stop();
        self.core.playing = false;
        self.core.core_load(source, start_pos_secs, duration_secs)
    }
    fn load_next(&mut self, source: &str, duration_secs: Option<f64>) -> Result<(), String> {
        self.core.core_load_next(source, duration_secs)
    }
    fn play(&mut self) -> Result<(), String> {
        self.core.ensure_primary()?;
        self.start_stream()
    }
    fn pause(&mut self) {
        self.stream.stop();
        self.core.core_pause();
    }
    fn resume(&mut self) -> Result<(), String> {
        if self.core.current_source.is_none() {
            return Err("nothing to resume".to_string());
        }
        self.core.ensure_primary()?;
        self.start_stream()
    }
    fn stop(&mut self) {
        self.stream.stop();
        self.core.core_stop();
    }
    fn seek(&mut self, pos_secs: f64) -> Result<(), String> {
        let was_playing = self.core.playing;
        self.core.saved_position = pos_secs;
        self.core.next_source = None;
        self.core.next_duration = None;
        if was_playing {
            self.stream.stop();
            if let Some(src) = self.core.current_source.clone() {
                let dur = self.core.current_duration;
                self.core.spawn_into_primary(&src, pos_secs, dur)?;
            }
            self.start_stream()
        } else {
            Ok(())
        }
    }
    fn set_volume(&mut self, volume: u8) {
        self.core.settings.volume = volume;
        self.core.sync_atomics();
    }
    fn set_speed(&mut self, speed: f32) -> Result<(), String> {
        self.core.settings.speed = speed;
        if self.core.playing {
            self.stream.stop();
            self.core.respawn_current()?;
            self.start_stream()
        } else {
            Ok(())
        }
    }
    fn set_eq(&mut self, eq: EqPreset) -> Result<(), String> {
        self.core.settings.eq = eq;
        if self.core.playing {
            self.stream.stop();
            self.core.respawn_current()?;
            self.start_stream()
        } else {
            Ok(())
        }
    }
    fn set_normalize(&mut self, on: bool) -> Result<(), String> {
        self.core.settings.normalize = on;
        if self.core.playing {
            self.stream.stop();
            self.core.respawn_current()?;
            self.start_stream()
        } else {
            Ok(())
        }
    }
    fn set_crossfade(&mut self, secs: f32) {
        self.core.settings.crossfade_secs = secs;
        self.core.sync_atomics();
    }
    fn settings(&self) -> &AudioSettings {
        &self.core.settings
    }
    fn position_secs(&self) -> f64 {
        self.core.core_position()
    }
    fn duration_secs(&self) -> Option<f64> {
        self.core.current_duration
    }
    fn remaining_secs(&self) -> Option<f64> {
        self.core
            .current_duration
            .map(|d| (d - self.core.core_position()).max(0.0))
    }
    fn is_playing(&self) -> bool {
        self.core.playing
    }
    fn has_source(&self) -> bool {
        self.core.current_source.is_some()
    }
    fn current_source(&self) -> Option<&str> {
        self.core.current_source.as_deref()
    }
    fn is_ended(&self) -> bool {
        self.core
            .shared
            .lock()
            .unwrap()
            .ended
            .load(Ordering::Relaxed)
    }
    fn take_promotion(&mut self) -> bool {
        self.core.core_take_promotion()
    }
    fn take_error(&mut self) -> Option<String> {
        self.core.shared.lock().unwrap().take_error()
    }
    fn child_pids(&self) -> Vec<i32> {
        self.core.child_pids()
    }
    fn envelope(&self) -> AudioEnvelope {
        self.core.envelope.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_passthrough_48k_stereo() {
        let mut a = OutputAdapter::new(48_000, 2);
        assert!(a.is_passthrough());
        let mut out = vec![0.0; 8];
        let written = a.fill(&mut out, |buf| {
            let src = [0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4];
            buf[..src.len()].copy_from_slice(&src);
            4
        });
        assert_eq!(written, 8);
        assert_eq!(out, vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4]);
    }

    #[test]
    fn adapter_downmixes_and_resamples_16k_mono_hfp() {
        let mut a = OutputAdapter::new(16_000, 1);
        assert!(!a.is_passthrough());
        let mut cursor = 0usize;
        let mut out = vec![0.0; 4]; // 4 mono frames @ 16kHz consumes 12 stereo frames @ 48kHz
        let written = a.fill(&mut out, |buf| {
            let frames = (buf.len() / 2).min(20 - cursor);
            for i in 0..frames {
                let v = (cursor + i) as f32;
                buf[i * 2] = v;
                buf[i * 2 + 1] = v + 2.0; // mono average = v + 1.0
            }
            cursor += frames;
            frames
        });
        assert_eq!(written, 4);
        assert!((out[0] - 1.0).abs() < 1e-4);
        assert!((out[1] - 4.0).abs() < 1e-4);
        assert!((out[2] - 7.0).abs() < 1e-4);
        assert!((out[3] - 10.0).abs() < 1e-4);
    }

    #[test]
    fn adapter_resamples_44100_stereo_without_overrun() {
        let mut a = OutputAdapter::new(44_100, 2);
        let mut sent = false;
        let mut out = vec![0.0; 200]; // 100 stereo frames @ 44.1kHz
        let written = a.fill(&mut out, |buf| {
            if sent {
                return 0;
            }
            sent = true;
            let frames = 200.min(buf.len() / 2);
            for i in 0..frames {
                let t = i as f32 * 0.05;
                buf[i * 2] = t.sin();
                buf[i * 2 + 1] = -t.sin();
            }
            frames
        });
        assert_eq!(written, 200);
        // L and R remain opposite phase after resampling.
        assert!((out[20] + out[21]).abs() < 1e-4);
    }
}
