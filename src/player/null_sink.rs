//! NullAudioSink: silent consume-at-realtime backend for tests/headless.
//! `DECK_NULL_FAST=1` consumes as fast as the decoder can produce.

use crate::player::backend::{AudioBackend, AudioSettings};
use crate::player::decoder::CHANNELS;
use crate::player::engine::EngineCore;
use crate::types::EqPreset;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct NullAudioSink {
    core: EngineCore,
    running: Arc<AtomicBool>,
    consumer: Option<std::thread::JoinHandle<()>>,
}

impl NullAudioSink {
    pub fn new(settings: AudioSettings) -> Self {
        NullAudioSink {
            core: EngineCore::new(settings),
            running: Arc::new(AtomicBool::new(false)),
            consumer: None,
        }
    }

    fn start_consumer(&mut self) {
        if self.consumer.is_some() {
            return;
        }
        self.running.store(true, Ordering::Relaxed);
        let running = self.running.clone();
        let shared = self.core.shared.clone();
        let fast = std::env::var("DECK_NULL_FAST")
            .map(|v| v == "1")
            .unwrap_or(false);
        self.consumer = Some(std::thread::spawn(move || {
            let mut buf = vec![0f32; 480 * CHANNELS];
            while running.load(Ordering::Relaxed) {
                let n = {
                    let mut s = shared.lock().unwrap();
                    for x in buf.iter_mut() {
                        *x = 0.0;
                    }
                    let vol = s.volume_percent.load(Ordering::Relaxed) as f32 / 100.0;
                    let n = s.pull(&mut buf);
                    for sample in buf[..n * CHANNELS].iter_mut() {
                        *sample *= vol;
                    }
                    n
                };
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                if !fast {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }));
        self.core.playing = true;
    }

    fn stop_consumer(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.consumer.take() {
            let _ = h.join();
        }
    }
}

impl AudioBackend for NullAudioSink {
    fn load(
        &mut self,
        source: &str,
        start_pos_secs: f64,
        duration_secs: Option<f64>,
    ) -> Result<(), String> {
        self.stop_consumer();
        self.core.playing = false;
        self.core.core_load(source, start_pos_secs, duration_secs)
    }
    fn load_next(&mut self, source: &str, duration_secs: Option<f64>) -> Result<(), String> {
        self.core.core_load_next(source, duration_secs)
    }
    fn play(&mut self) -> Result<(), String> {
        self.core.ensure_primary()?;
        self.start_consumer();
        Ok(())
    }
    fn pause(&mut self) {
        self.stop_consumer();
        self.core.core_pause();
    }
    fn resume(&mut self) -> Result<(), String> {
        if self.core.current_source.is_none() {
            return Err("nothing to resume".to_string());
        }
        self.core.ensure_primary()?;
        self.start_consumer();
        Ok(())
    }
    fn stop(&mut self) {
        self.stop_consumer();
        self.core.core_stop();
    }
    fn seek(&mut self, pos_secs: f64) -> Result<(), String> {
        self.core.saved_position = pos_secs;
        self.core.next_source = None;
        self.core.next_duration = None;
        if self.core.playing {
            if let Some(src) = self.core.current_source.clone() {
                let dur = self.core.current_duration;
                return self.core.spawn_into_primary(&src, pos_secs, dur);
            }
        }
        Ok(())
    }
    fn set_volume(&mut self, volume: u8) {
        self.core.settings.volume = volume;
        self.core.sync_atomics();
    }
    fn set_speed(&mut self, speed: f32) -> Result<(), String> {
        self.core.settings.speed = speed;
        self.core.core_apply_filter_change()
    }
    fn set_eq(&mut self, eq: EqPreset) -> Result<(), String> {
        self.core.settings.eq = eq;
        self.core.core_apply_filter_change()
    }
    fn set_normalize(&mut self, on: bool) -> Result<(), String> {
        self.core.settings.normalize = on;
        self.core.core_apply_filter_change()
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
}

impl Drop for NullAudioSink {
    fn drop(&mut self) {
        self.stop_consumer();
    }
}
