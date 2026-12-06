//! Multi-band biquad equalizer engine (`f64` recurrence with per-block gain ramps).

use super::band::Band;
use super::coefs::{native_modify_coefs_for_gain, Coefs, CoefsError};
use super::limiter::Limiter;
use super::preset::DecodedPreset;
use serde::{Deserialize, Serialize};

/// Convert millibels to linear amplitude (`10^(mb / 2000)`).
pub fn mb_to_linear(mb: f32) -> f32 {
    (mb * 0.001_660_964_1).exp2()
}

/// A band paired with its gain in dB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BandSetting {
    pub band: Band,
    pub gain_db: f32,
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

struct Stage {
    coefs: Coefs,
    /// One state per interleaved channel.
    state: Vec<BiquadState>,
    /// Channel routing selector (`0` = both, `1` = first, `2` = second).
    channel: i32,
}

/// Linear per-block gain ramp.
#[derive(Clone, Copy, Debug)]
struct GainRamp {
    current: f32,
    target: f32,
}

impl GainRamp {
    fn new(initial: f32) -> Self {
        Self {
            current: initial,
            target: initial,
        }
    }

    fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    fn snap(&mut self) {
        self.current = self.target;
    }
}

pub struct Equalizer {
    rate: i32,
    channels: usize,
    settings: Vec<BandSetting>,
    /// Types `0..=2`: evaluated in parallel on the preamped dry signal and summed onto it.
    parallel_stages: Vec<Stage>,
    /// Types `3..=6`: cascaded in series after the parallel bank.
    series_stages: Vec<Stage>,
    preamp_mb: f32,
    track_rg_mb: f32,
    no_dvc_headroom_mb: f32,
    dvc_active: bool,
    track_volume_linear: f32,
    master_mb: f32,
    input_ramp: GainRamp,
    master_ramp: GainRamp,
    limiter: Limiter,
    spectrum: [f32; 10],
    parametric: bool,
    enabled: bool,
}

impl Equalizer {
    pub fn new(rate: i32, channels: usize) -> Self {
        let ch = channels.max(1);
        Self {
            rate,
            channels: ch,
            settings: Vec::new(),
            parallel_stages: Vec::new(),
            series_stages: Vec::new(),
            preamp_mb: 0.0,
            track_rg_mb: 0.0,
            no_dvc_headroom_mb: 0.0,
            dvc_active: false,
            track_volume_linear: 1.0,
            master_mb: 0.0,
            input_ramp: GainRamp::new(1.0),
            master_ramp: GainRamp::new(1.0),
            limiter: Limiter::new(rate, ch),
            spectrum: [0.0; 10],
            parametric: true,
            enabled: true,
        }
    }

    /// Smoothed 10-band audio spectrum levels (`0.0..=1.0`) for live visualization.
    pub fn spectrum(&self) -> [f32; 10] {
        self.spectrum
    }

    /// Update the 10-band spectrum meter from an interleaved PCM block using Goertzel DFT bins.
    pub fn analyze_spectrum(&mut self, samples: &[f32]) {
        const PROBE_HZ: [f32; 10] = [
            60.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 6500.0, 10000.0, 14000.0,
        ];
        let ch = self.channels.max(1);
        let frames = samples.len() / ch;
        if frames < 16 {
            return;
        }
        let inv_n = 1.0_f32 / frames as f32;
        let rate = self.rate.max(8_000) as f32;
        for (band_idx, &hz) in PROBE_HZ.iter().enumerate() {
            let f = hz.min(rate * 0.45);
            let w = 2.0 * std::f32::consts::PI * f / rate;
            let coeff = 2.0 * w.cos();
            let mut s1 = 0.0_f32;
            let mut s2 = 0.0_f32;
            for frame in samples.chunks_exact(ch) {
                let mut mono = 0.0_f32;
                for &v in frame {
                    mono += v;
                }
                mono /= ch as f32;
                let s0 = mono + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0) * inv_n * inv_n;
            let mag = power.sqrt();
            // Map -52 dB .. -4 dB to 0.0 ..= 1.0 with slight high-frequency tilt compensation.
            let tilt_db = band_idx as f32 * 1.4;
            let db = 20.0 * (mag + 1e-6).log10() + tilt_db;
            let level = ((db + 52.0) / 48.0).clamp(0.0, 1.0);
            let prev = self.spectrum[band_idx];
            self.spectrum[band_idx] = if level > prev {
                prev + (level - prev) * 0.65
            } else {
                prev + (level - prev) * 0.25
            };
        }
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    /// Enable or disable the post-EQ peak limiter.
    pub fn set_limiter_enabled(&mut self, on: bool) {
        self.limiter.set_enabled(on);
    }

    pub fn is_limiter_enabled(&self) -> bool {
        self.limiter.is_enabled()
    }

    /// Current applied limiter gain (`1.0` when disabled or idle).
    pub fn limiter_gain(&self) -> f32 {
        self.limiter.current_gain()
    }

    /// Select parametric (`true`) or graphic (`false`) processing mode.
    /// In graphic mode, only parallel stages (`0..=2`) run and channel routing is shared.
    pub fn set_parametric(&mut self, parametric: bool) {
        self.parametric = parametric;
    }

    pub fn is_parametric(&self) -> bool {
        self.parametric
    }

    /// Apply a decoded preset's mode, bands, and preamp.
    /// Leaves the previous setup untouched if any band is rejected.
    pub fn apply_preset(&mut self, preset: &DecodedPreset) -> Result<(), CoefsError> {
        self.set_bands(preset.bands.clone())?;
        self.parametric = preset.parametric;
        self.set_preamp_mb(preset.preamp_db * 100.0);
        Ok(())
    }

    fn update_input_ramp_target(&mut self) {
        let headroom = if self.dvc_active {
            0.0
        } else {
            self.no_dvc_headroom_mb
        };
        let target =
            mb_to_linear(self.preamp_mb + headroom + self.track_rg_mb) * self.track_volume_linear;
        self.input_ramp.set_target(target);
    }

    /// Preamp in millibels (`-2400..=2400`).
    pub fn set_preamp_mb(&mut self, mb: f32) {
        self.preamp_mb = mb.clamp(-2400.0, 2400.0);
        self.update_input_ramp_target();
    }

    /// Track ReplayGain in millibels (`-20000..=1600`).
    pub fn set_track_rg_mb(&mut self, mb: f32) {
        self.track_rg_mb = mb.clamp(-20_000.0, 1600.0);
        self.update_input_ramp_target();
    }

    /// No-DVC headroom in millibels (`-2400..=0`, bypassed when DVC is active).
    pub fn set_no_dvc_headroom_mb(&mut self, mb: f32) {
        self.no_dvc_headroom_mb = mb.clamp(-2400.0, 0.0);
        self.update_input_ramp_target();
    }

    /// Direct Volume Control flag.
    pub fn set_dvc_active(&mut self, active: bool) {
        self.dvc_active = active;
        self.update_input_ramp_target();
    }

    /// Linear track volume (`0.0..=1.0`).
    pub fn set_track_volume_linear(&mut self, vol: f32) {
        self.track_volume_linear = vol.clamp(0.0, 1.0);
        self.update_input_ramp_target();
    }

    /// Post-EQ master gain in millibels (`-20000..=1000`).
    pub fn set_master_mb(&mut self, mb: f32) {
        self.master_mb = mb.clamp(-20_000.0, 1000.0);
        self.master_ramp.set_target(mb_to_linear(self.master_mb));
    }

    /// Immediately apply pending gain ramp targets without smoothing.
    pub fn snap_gains(&mut self) {
        self.input_ramp.snap();
        self.master_ramp.snap();
    }

    /// Replace all bands. Fails (leaving the old setup untouched) if any band
    /// is rejected by the coefficient maths.
    pub fn set_bands(&mut self, settings: Vec<BandSetting>) -> Result<(), CoefsError> {
        let channels = self.channels;
        let mut ordered_bands = settings.iter().collect::<Vec<_>>();
        ordered_bands.sort_by_key(|setting| match setting.band.r#type {
            0..=1 => 0,
            2 => 1,
            3..=6 => 2,
            _ => 3,
        });
        let mut parallel_stages = Vec::new();
        let mut series_stages = Vec::new();
        for s in ordered_bands {
            if s.band.r#type <= 2 {
                let mut coefs = native_modify_coefs_for_gain(
                    self.rate,
                    s.band.frequency,
                    s.band.r#type,
                    s.band.q,
                    0.0,
                )?;
                // Scale numerator by 2^(gain_dB * 0.16609640474436813) - 1 for parallel dry/wet sum.
                let mix = (f64::from(s.gain_db) * 0.166_096_404_744_368_13).exp2() - 1.0;
                coefs.b0 *= mix;
                coefs.b1 *= mix;
                coefs.b2 *= mix;
                parallel_stages.push(Stage {
                    coefs,
                    state: vec![BiquadState::default(); channels],
                    channel: s.band.channels,
                });
            } else {
                let coefs = native_modify_coefs_for_gain(
                    self.rate,
                    s.band.frequency,
                    s.band.r#type,
                    s.band.q,
                    s.gain_db,
                )?;
                series_stages.push(Stage {
                    coefs,
                    state: vec![BiquadState::default(); channels],
                    channel: s.band.channels,
                });
            }
        }
        self.settings = settings;
        self.parallel_stages = parallel_stages;
        self.series_stages = series_stages;
        Ok(())
    }

    pub fn bands(&self) -> &[BandSetting] {
        &self.settings
    }

    pub fn reset(&mut self) {
        for st in self
            .parallel_stages
            .iter_mut()
            .chain(self.series_stages.iter_mut())
        {
            st.state.fill(BiquadState::default());
        }
        self.limiter.reset();
        self.spectrum = [0.0; 10];
    }

    /// Process interleaved samples in place, ramping input and master gains
    /// linearly across the frames of this block.
    pub fn process(&mut self, samples: &mut [f32]) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        let ch = self.channels;
        let frames = samples.len().div_ceil(ch);
        let inv_frames = 1.0_f32 / frames as f32;
        let in_start = self.input_ramp.current;
        let in_delta = self.input_ramp.target - in_start;
        let out_start = self.master_ramp.current;
        let out_delta = self.master_ramp.target - out_start;
        for (fi, frame) in samples.chunks_mut(ch).enumerate() {
            let t = (fi + 1) as f32 * inv_frames;
            let preamp = if in_delta == 0.0 {
                f64::from(self.input_ramp.target)
            } else {
                f64::from(in_start + in_delta * t)
            };
            let master = if out_delta == 0.0 {
                f64::from(self.master_ramp.target)
            } else {
                f64::from(out_start + out_delta * t)
            };
            for (c, s) in frame.iter_mut().enumerate() {
                let dry = f64::from(*s) * preamp;
                let mut acc = dry;
                for st in &mut self.parallel_stages {
                    if self.parametric
                        && ((st.channel == 1 && c != 0) || (st.channel == 2 && c != 1))
                    {
                        continue;
                    }
                    let k = &st.coefs;
                    let z = &mut st.state[c];
                    let y = k.b0 * dry + k.b1 * z.x1 + k.b2 * z.x2 - k.a1 * z.y1 - k.a2 * z.y2;
                    z.x2 = z.x1;
                    z.x1 = dry;
                    z.y2 = z.y1;
                    z.y1 = y;
                    acc += y;
                }
                let mut x = acc;
                if self.parametric {
                    for st in &mut self.series_stages {
                        if (st.channel == 1 && c != 0) || (st.channel == 2 && c != 1) {
                            continue;
                        }
                        let k = &st.coefs;
                        let z = &mut st.state[c];
                        let y = k.b0 * x + k.b1 * z.x1 + k.b2 * z.x2 - k.a1 * z.y1 - k.a2 * z.y2;
                        z.x2 = z.x1;
                        z.x1 = x;
                        z.y2 = z.y1;
                        z.y1 = y;
                        x = y;
                    }
                }
                *s = (x * master) as f32;
            }
        }
        self.input_ramp.snap();
        self.master_ramp.snap();
        self.limiter.process(samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::band::FilterKind;

    fn sine(f: f32, rate: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / rate).sin())
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn millibel_conversion() {
        assert!((mb_to_linear(0.0) - 1.0).abs() < 1e-7);
        assert!((mb_to_linear(-600.0) - 10f32.powf(-0.3)).abs() < 1e-4); // -6 dB = 10^(mB/2000)
    }

    #[test]
    fn disabled_or_empty_is_passthrough() {
        let mut eq = Equalizer::new(44_100, 1);
        let mut x = sine(440.0, 44_100.0, 256);
        let y = x.clone();
        eq.process(&mut x);
        assert_eq!(x, y);
    }

    #[test]
    fn preamp_and_master_apply_without_bands() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_preamp_mb(600.0);
        let mut samples = [1.0];
        eq.process(&mut samples);
        assert!((samples[0] - mb_to_linear(600.0)).abs() < 1e-6);
    }

    #[test]
    fn peaking_band_boosts_its_centre_frequency() {
        let mut eq = Equalizer::new(44_100, 1);
        eq.set_bands(vec![BandSetting {
            band: Band::new(1000, 1.0, FilterKind::Peaking),
            gain_db: 6.0,
        }])
        .unwrap();
        let mut x = sine(1000.0, 44_100.0, 20_000);
        eq.process(&mut x);
        let gain_db = 20.0 * (rms(&x[10_000..]) / (1.0 / 2f32.sqrt())).log10();
        assert!((gain_db - 6.0).abs() < 0.05, "{gain_db}");
    }

    #[test]
    fn direct_form_matches_reference_impulse() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_bands(vec![BandSetting {
            band: Band::new(1200, 0.707_106_77, FilterKind::Peaking),
            gain_db: 6.0,
        }])
        .unwrap();
        let mut impulse = vec![0.0; 8];
        impulse[0] = 1.0;
        eq.process(&mut impulse);
        let native = [
            1.072_278_9,
            0.132_409_04,
            0.108_503_1,
            0.085_591_73,
            0.064_053_64,
            0.044_181_2,
            0.026_186_26,
            0.010_207_05,
        ];
        for (actual, expected) in impulse.iter().zip(native) {
            assert!((actual - expected).abs() < 1e-7, "{actual} != {expected}");
        }
    }

    #[test]
    fn master_gain_scales_filter_tail_after_processing() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_bands(vec![BandSetting {
            band: Band::new(1200, 0.707_106_77, FilterKind::Peaking),
            gain_db: 6.0,
        }])
        .unwrap();
        let mut impulse = [1.0];
        eq.process(&mut impulse);
        eq.set_master_mb(-600.0);
        let mut tail = [0.0];
        eq.process(&mut tail);
        assert!((tail[0] - 0.132_409_04 * mb_to_linear(-600.0)).abs() < 1e-7);
    }

    #[test]
    fn parallel_type0_to_2_bands_match_native_sum() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_bands(vec![
            BandSetting {
                band: Band::new(500, 1.0, FilterKind::BandPass),
                gain_db: 6.0,
            },
            BandSetting {
                band: Band::new(2000, 1.0, FilterKind::BandPass),
                gain_db: 6.0,
            },
        ])
        .unwrap();
        let mut impulse = vec![0.0; 8];
        impulse[0] = 1.0;
        eq.process(&mut impulse);
        // Reference impulse response for two parallel BandPass bands at 500 Hz & 2000 Hz, Q=1, +6 dB.
        let native = [
            1.145_554_8,
            0.255_968_3,
            0.188_375_4,
            0.127_386_8,
            0.074_938_2,
            0.032_011_7,
            -0.001_204_2,
            -0.025_143_9,
        ];
        for (actual, expected) in impulse.iter().zip(native) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn block_gain_ramp_interpolates_and_reaches_target() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_preamp_mb(600.0);
        let mut block = [1.0_f32; 4];
        eq.process(&mut block);
        let target = mb_to_linear(600.0);
        assert!(block[0] > 1.0 && block[0] < target, "{block:?}");
        assert!(block[1] > block[0] && block[2] > block[1], "{block:?}");
        assert!((block[3] - target).abs() < 1e-6, "{block:?}");
        // Next block stays flat at target.
        let mut next = [1.0_f32; 2];
        eq.process(&mut next);
        assert!((next[0] - target).abs() < 1e-6);
        assert!((next[1] - target).abs() < 1e-6);
    }

    #[test]
    fn dvc_forces_no_dvc_headroom_to_zero() {
        let mut eq = Equalizer::new(48_000, 1);
        eq.set_no_dvc_headroom_mb(-600.0);
        eq.snap_gains();
        let mut s = [1.0_f32];
        eq.process(&mut s);
        assert!((s[0] - mb_to_linear(-600.0)).abs() < 1e-6);

        eq.set_dvc_active(true);
        eq.snap_gains();
        let mut s2 = [1.0_f32];
        eq.process(&mut s2);
        assert!((s2[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn invalid_band_leaves_previous_setup() {
        let mut eq = Equalizer::new(44_100, 2);
        let bad = BandSetting {
            band: Band {
                frequency: 1000,
                q: 1.0,
                r#type: 9,
                channels: 0,
            },
            gain_db: 0.0,
        };
        assert!(eq.set_bands(vec![bad]).is_err());
        assert!(eq.bands().is_empty());
    }

    #[test]
    fn graphic_mode_skips_series_stages_and_shares_channels() {
        let mut eq = Equalizer::new(48_000, 2);
        eq.set_parametric(false);
        eq.set_bands(vec![
            BandSetting {
                band: Band {
                    frequency: 1000,
                    q: 1.5,
                    r#type: 2,
                    channels: 1, // Ignored in graphic mode: both channels receive this band.
                },
                gain_db: 6.0,
            },
            BandSetting {
                band: Band::new(2000, 1.0, FilterKind::Peaking),
                gain_db: 12.0, // Type 3: skipped in graphic mode.
            },
        ])
        .unwrap();

        let mut stereo = vec![0.0_f32; 16];
        stereo[0] = 1.0;
        stereo[1] = 1.0;
        eq.process(&mut stereo);
        // Both channels must match identically in graphic mode.
        for frame in stereo.as_chunks::<2>().0 {
            assert!((frame[0] - frame[1]).abs() < 1e-7, "{frame:?}");
        }
        // Compare against a 1-band parallel-only engine to confirm the peaking band was skipped.
        let mut ref_eq = Equalizer::new(48_000, 1);
        ref_eq
            .set_bands(vec![BandSetting {
                band: Band::new(1000, 1.5, FilterKind::BandPass),
                gain_db: 6.0,
            }])
            .unwrap();
        let mut mono = vec![0.0_f32; 8];
        mono[0] = 1.0;
        ref_eq.process(&mut mono);
        for (i, frame) in stereo.as_chunks::<2>().0.iter().enumerate() {
            assert!((frame[0] - mono[i]).abs() < 1e-7, "frame {i}");
        }
    }

    #[test]
    fn apply_decoded_preset_configures_mode_bands_and_preamp() {
        let preset = DecodedPreset {
            parametric: false,
            preamp_db: -3.0,
            bands: vec![BandSetting {
                band: Band::new(500, 1.5, FilterKind::BandPass),
                gain_db: 4.0,
            }],
        };
        let mut eq = Equalizer::new(48_000, 2);
        eq.apply_preset(&preset).unwrap();
        assert!(!eq.is_parametric());
        assert_eq!(eq.bands().len(), 1);
    }
}
