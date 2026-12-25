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
                                let st = device
                                    .build_output_stream(
                                        &config,
                                        move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                                            for s in data.iter_mut() {
                                                *s = 0.0;
                                            }
                                            let mut s = s_arc.lock().unwrap();
                                            let vol = s.volume_percent.load(Ordering::Relaxed) as f32 / 100.0;
                                            let n = s.pull(data);
                                            let total = n * CHANNELS;
                                            // Volume applied per-sample in the callback: 0 ms latency.
                                            for sample in data[..total].iter_mut() {
                                                *sample *= vol;
                                            }
                                            if total == 0 {
                                                env.clear();
                                            } else {
                                                let mut pcm = [0_i16; 1024];
                                                let chunk_len = total.min(pcm.len()) / CHANNELS * CHANNELS;
                                                if chunk_len > 0 {
                                                    for (dst, &src) in
                                                        pcm[..chunk_len].iter_mut().zip(&data[..chunk_len])
                                                    {
                                                        *dst = (src.clamp(-1.0, 1.0) * 32_767.0) as i16;
                                                    }
                                                    env.push_pcm_i16(&pcm[..chunk_len], CHANNELS);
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
