use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

pub const ENVELOPE_BANDS: usize = 12;

const WAVE_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const ACTIVE_THRESHOLD: f32 = 1e-4;
const SMOOTH_PREV_WEIGHT: f32 = 0.3;
const SMOOTH_CURR_WEIGHT: f32 = 0.7;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AudioEnvelope {
    pub rms: f32,
    pub bands: [f32; ENVELOPE_BANDS],
    pub active: bool,
}

struct EnvelopeInner {
    rms_bits: AtomicU32,
    band_bits: [AtomicU32; ENVELOPE_BANDS],
    active: AtomicBool,
}

impl Default for EnvelopeInner {
    fn default() -> Self {
        Self {
            rms_bits: AtomicU32::new(0.0_f32.to_bits()),
            band_bits: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            active: AtomicBool::new(false),
        }
    }
}

#[derive(Clone, Default)]
pub struct EnvelopeMeter {
    inner: Arc<EnvelopeInner>,
}

impl EnvelopeMeter {
    pub fn push_pcm_i16(&self, samples: &[i16], channels: usize) {
        if samples.is_empty() || channels == 0 {
            self.clear();
            return;
        }

        let frames = samples.len() / channels;
        if frames == 0 {
            self.clear();
            return;
        }

        let usable_samples = frames * channels;
        let mut sum_sq = 0.0_f64;
        for &sample in &samples[..usable_samples] {
            let norm = f64::from(sample) / 32_768.0;
            sum_sq += norm * norm;
        }

        let raw_rms = (sum_sq / usable_samples as f64).sqrt().clamp(0.0, 1.0) as f32;
        let prev_rms = f32::from_bits(self.inner.rms_bits.load(Ordering::Relaxed));
        let rms = smooth(prev_rms, raw_rms);
        let active = rms > ACTIVE_THRESHOLD;

        self.inner.rms_bits.store(rms.to_bits(), Ordering::Relaxed);
        self.inner.active.store(active, Ordering::Relaxed);

        for band_idx in 0..ENVELOPE_BANDS {
            let start_frame = band_idx * frames / ENVELOPE_BANDS;
            let raw_end = (band_idx + 1) * frames / ENVELOPE_BANDS;
            let end_frame = raw_end.max(start_frame + 1).min(frames);
            let start_sample = start_frame * channels;
            let end_sample = end_frame * channels;

            let mut abs_sum = 0.0_f64;
            let slice = &samples[start_sample..end_sample];
            for &sample in slice {
                abs_sum += (f64::from(sample) / 32_768.0).abs();
            }

            let raw_band = (abs_sum / slice.len() as f64).clamp(0.0, 1.0) as f32;
            let prev_band = f32::from_bits(self.inner.band_bits[band_idx].load(Ordering::Relaxed));
            let smoothed = smooth(prev_band, raw_band);
            self.inner.band_bits[band_idx].store(smoothed.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> AudioEnvelope {
        let rms = f32::from_bits(self.inner.rms_bits.load(Ordering::Relaxed));
        let bands = std::array::from_fn(|i| {
            f32::from_bits(self.inner.band_bits[i].load(Ordering::Relaxed))
        });
        let active = self.inner.active.load(Ordering::Relaxed);
        AudioEnvelope { rms, bands, active }
    }

    pub fn clear(&self) {
        self.inner
            .rms_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        for slot in &self.inner.band_bits {
            slot.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
        self.inner.active.store(false, Ordering::Relaxed);
    }
}

pub fn render_wave_bars(bands: &[f32; ENVELOPE_BANDS], active: bool) -> String {
    let mut out = String::with_capacity(ENVELOPE_BANDS * WAVE_GLYPHS[0].len_utf8());
    if !active {
        for _ in 0..ENVELOPE_BANDS {
            out.push(WAVE_GLYPHS[0]);
        }
        return out;
    }

    let max_idx = WAVE_GLYPHS.len() - 1;
    for &band in bands {
        let clamped = if band.is_finite() {
            band.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let idx = (clamped * max_idx as f32).round() as usize;
        out.push(WAVE_GLYPHS[idx.min(max_idx)]);
    }
    out
}

fn smooth(prev: f32, current: f32) -> f32 {
    let next = if prev > ACTIVE_THRESHOLD && current > ACTIVE_THRESHOLD {
        prev * SMOOTH_PREV_WEIGHT + current * SMOOTH_CURR_WEIGHT
    } else {
        current
    };
    if next.is_finite() {
        next.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_produces_zero_envelope() {
        let meter = EnvelopeMeter::default();
        let silence = vec![0_i16; 2048];
        meter.push_pcm_i16(&silence, 2);
        let snap = meter.snapshot();
        assert_eq!(snap.rms, 0.0);
        assert!(snap.bands.iter().all(|&b| b == 0.0));
        assert!(!snap.active);
    }

    #[test]
    fn loud_pcm_produces_clamped_active_bands() {
        let meter = EnvelopeMeter::default();
        let loud: Vec<i16> = (0..2048)
            .map(|i| if i % 16 < 8 { 24_000 } else { -24_000 })
            .collect();
        meter.push_pcm_i16(&loud, 2);
        let snap = meter.snapshot();
        assert!(snap.active);
        assert!(snap.rms > 0.4 && snap.rms <= 1.0);
        assert!(snap.bands.iter().all(|&b| (0.0..=1.0).contains(&b)));
    }

    #[test]
    fn wave_bars_match_band_count_and_freeze_when_inactive() {
        let bands = [0.0, 0.2, 0.5, 0.8, 1.0, 0.6, 0.3, 0.1, 0.4, 0.7, 0.2, 0.0];
        let active = render_wave_bars(&bands, true);
        let idle = render_wave_bars(&bands, false);
        assert_eq!(active.chars().count(), ENVELOPE_BANDS);
        assert_eq!(idle.chars().count(), ENVELOPE_BANDS);
        assert!(idle.chars().all(|c| c == '▁'));
    }
}
