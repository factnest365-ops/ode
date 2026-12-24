use crate::types::EqPreset;

/// Live audio parameters. Volume is applied per-sample in the output
/// callback (`0 ms` latency, no respawn); speed/eq/normalize are baked
/// into the ffmpeg filter graph at spawn time.
#[derive(Debug, Clone)]
pub struct AudioSettings {
    pub volume: u8,
    pub speed: f32,
    pub eq: EqPreset,
    pub normalize: bool,
    pub crossfade_secs: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            volume: 80,
            speed: 1.0,
            eq: EqPreset::Flat,
            normalize: true,
            crossfade_secs: 0.0,
        }
    }
}

/// Clean audio abstraction (Phase 0 amendment): the v1 implementation is
/// ffmpeg-on-demand decode into Rust `cpal` CoreAudio. An mpv backend can
/// be dropped in later behind this same trait.
pub trait AudioBackend: Send {
    /// Load (spawn decoder for) `source` at `start_pos_secs` without
    /// starting output. `source` is a local path or a transient https
    /// stream URL - it is never persisted by the backend.
    fn load(
        &mut self,
        source: &str,
        start_pos_secs: f64,
        duration_secs: Option<f64>,
    ) -> Result<(), String>;
    /// Pre-spawn the next track for gapless/crossfade handoff.
    fn load_next(&mut self, source: &str, duration_secs: Option<f64>) -> Result<(), String>;
    /// Start consuming/outputting the loaded track.
    fn play(&mut self) -> Result<(), String>;
    /// Pause: kill the decoder immediately (0 MB idle), remember position.
    fn pause(&mut self);
    /// Resume from the remembered position via `-ss`.
    fn resume(&mut self) -> Result<(), String>;
    /// Stop and reset position to zero.
    fn stop(&mut self);
    /// Seek (respawns the decoder when playing).
    fn seek(&mut self, pos_secs: f64) -> Result<(), String>;
    fn set_volume(&mut self, volume: u8);
    fn set_speed(&mut self, speed: f32) -> Result<(), String>;
    fn set_eq(&mut self, eq: EqPreset) -> Result<(), String>;
    fn set_normalize(&mut self, on: bool) -> Result<(), String>;
    fn set_crossfade(&mut self, secs: f32);

    fn settings(&self) -> &AudioSettings;
    fn position_secs(&self) -> f64;
    fn duration_secs(&self) -> Option<f64>;
    fn remaining_secs(&self) -> Option<f64>;
    fn is_playing(&self) -> bool;
    /// Whether a source is currently loaded (position remembered).
    fn has_source(&self) -> bool;
    fn current_source(&self) -> Option<&str>;
    /// Primary track drained (EOF) with nothing promoted.
    fn is_ended(&self) -> bool;
    /// True exactly once after the prefetched next track was promoted.
    fn take_promotion(&mut self) -> bool;
    /// Decoder failure (exited with no frames + stderr text), consumed once.
    fn take_error(&mut self) -> Option<String>;
    fn child_pids(&self) -> Vec<i32>;
    /// Current 12-band audio energy snapshot for UI meters/waveforms.
    fn envelope(&self) -> crate::player::envelope::AudioEnvelope {
        crate::player::envelope::AudioEnvelope::default()
    }
}
