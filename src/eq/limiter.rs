//! Post-EQ peak limiter with 4-frame peak detection and linear attack/release ramps.

/// Base per-frame release step at 48 kHz (`2^-14`, ~341.3 ms full-scale).
const RELEASE_STEP_1_48K: f32 = 1.0 / 16_384.0;
/// Base per-frame attack step at 48 kHz (`2^-8`, ~5.33 ms full-scale).
const ATTACK_STEP_1_48K: f32 = 1.0 / 256.0;
/// Base 4-frame release step at 48 kHz (`2^-12`).
const RELEASE_STEP_4_48K: f32 = 1.0 / 4_096.0;
/// Base 4-frame attack step at 48 kHz (`2^-6`).
const ATTACK_STEP_4_48K: f32 = 1.0 / 64.0;

pub struct Limiter {
    channels: usize,
    gain: f32,
    env: f32,
    threshold: f32,
    release_step_1: f32,
    attack_step_1: f32,
    release_step_4: f32,
    attack_step_4: f32,
    enabled: bool,
}

impl Limiter {
    pub fn new(rate: i32, channels: usize) -> Self {
        let scale = 48_000.0 / (rate.max(1) as f32);
        Self {
            channels: channels.max(1),
            gain: 1.0,
            env: 1.0,
            threshold: 1.0,
            release_step_1: RELEASE_STEP_1_48K * scale,
            attack_step_1: ATTACK_STEP_1_48K * scale,
            release_step_4: RELEASE_STEP_4_48K * scale,
            attack_step_4: ATTACK_STEP_4_48K * scale,
            enabled: false,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Peak threshold in linear amplitude (default `1.0` = 0 dBFS).
    pub fn set_threshold(&mut self, threshold: f32) {
        self.threshold = threshold.max(1e-6);
    }

    /// Current applied gain (`1.0` when disabled or idle).
    pub fn current_gain(&self) -> f32 {
        if self.enabled {
            self.gain
        } else {
            1.0
        }
    }

    pub fn reset(&mut self) {
        self.gain = 1.0;
        self.env = 1.0;
    }

    #[inline]
    fn step_gain(&mut self, peak: f32, release_step: f32, attack_step: f32) -> f32 {
        if peak <= self.threshold {
            if self.env < 1.0 {
                self.env = (self.env + release_step).min(1.0);
            }
        } else {
            let desired = self.threshold / peak;
            if desired < self.env {
                self.env = desired;
            }
        }

        if self.env < self.gain {
            self.gain = (self.gain - attack_step).max(self.env);
        } else if self.gain < self.env {
            self.gain = (self.gain + release_step).min(self.env);
        }
        self.gain
    }

    /// Limit interleaved samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        let ch = self.channels;
        let quad = ch * 4;
        let mut idx = 0;

        while idx + quad <= samples.len() {
            let chunk = &mut samples[idx..idx + quad];
            let mut peak = 0.0_f32;
            for &s in chunk.iter() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
            let g = self.step_gain(peak, self.release_step_4, self.attack_step_4);
            if g != 1.0 {
                for s in chunk.iter_mut() {
                    *s *= g;
                }
            }
            idx += quad;
        }

        while idx < samples.len() {
            let end = (idx + ch).min(samples.len());
            let frame = &mut samples[idx..end];
            let mut peak = 0.0_f32;
            for &s in frame.iter() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
            let g = self.step_gain(peak, self.release_step_1, self.attack_step_1);
            if g != 1.0 {
                for s in frame.iter_mut() {
                    *s *= g;
                }
            }
            idx = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_or_below_threshold_is_passthrough() {
        let mut lim = Limiter::new(48_000, 2);
        let mut buf = [0.5_f32, -0.8, 0.9, -0.95, 0.2, 0.3, -0.4, 0.1];
        let orig = buf;
        lim.process(&mut buf);
        assert_eq!(buf, orig);

        lim.set_enabled(true);
        lim.process(&mut buf);
        assert_eq!(buf, orig);
        assert_eq!(lim.current_gain(), 1.0);
    }

    #[test]
    fn hot_signal_is_attenuated_to_threshold_and_recovers() {
        let mut lim = Limiter::new(48_000, 2);
        lim.set_enabled(true);

        // Drive 2.0 (+6 dB) for 512 frames (~10.7 ms): attack (~5.33 ms) reaches 0.5 gain.
        let mut hot = vec![2.0_f32; 512 * 2];
        lim.process(&mut hot);
        assert!(
            (lim.current_gain() - 0.5).abs() < 1e-6,
            "gain={}",
            lim.current_gain()
        );
        assert!((*hot.last().unwrap() - 1.0).abs() < 1e-6);

        // Follow with silence for 20,000 frames (~416 ms): release (~341 ms) recovers to 1.0.
        let mut quiet = vec![0.0_f32; 20_000 * 2];
        lim.process(&mut quiet);
        assert!(
            (lim.current_gain() - 1.0).abs() < 1e-6,
            "gain={}",
            lim.current_gain()
        );
    }

    #[test]
    fn custom_threshold_limits_at_configured_ceiling() {
        let mut lim = Limiter::new(48_000, 2);
        lim.set_enabled(true);
        lim.set_threshold(0.5);
        let mut hot = vec![1.0_f32; 512 * 2];
        lim.process(&mut hot);
        assert!((lim.current_gain() - 0.5).abs() < 1e-6);
        assert!((*hot.last().unwrap() - 0.5).abs() < 1e-6);
    }
}
