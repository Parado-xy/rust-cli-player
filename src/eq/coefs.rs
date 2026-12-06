//! Biquad filter coefficient calculation (RBJ Audio EQ Cookbook, Q form, `f64`).

use super::band::{Band, FilterKind};
use std::f64::consts::PI;

/// Minimum supported sample rate (exclusive).
pub const MIN_RATE_EXCLUSIVE: i32 = 8000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    /// Denominator terms, already divided by a0 (`y = … - a1·y1 - a2·y2`).
    pub a1: f64,
    pub a2: f64,
    pub kind: FilterKind,
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
        kind: FilterKind::Peaking,
    };

    /// `[b0, b1, b2, a1, a2]`.
    pub fn to_array(self) -> [f64; 5] {
        [self.b0, self.b1, self.b2, self.a1, self.a2]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoefsError {
    /// Filter type ID is outside `0..=6`.
    UnknownType(i32),
    /// Sample rate is `<= MIN_RATE_EXCLUSIVE`.
    BadRate(i32),
    BadFrequency(i32),
    BadArgument(&'static str),
}

/// Compute normalized biquad coefficients for one band at `rate` Hz.
pub fn calc_coefs(
    rate: i32,
    frequency: i32,
    raw_type: i32,
    q: f32,
    gain_db: f32,
) -> Result<Coefs, CoefsError> {
    let kind = FilterKind::from_raw(raw_type).ok_or(CoefsError::UnknownType(raw_type))?;
    // Clamp frequency to [0, rate/2 - 1].
    let mut f = frequency.max(0);
    if rate / 2 <= f {
        f = rate / 2 - 1;
    }
    let w0 = f64::from(f) * (2.0 * PI) / f64::from(rate);
    let (s, c) = w0.sin_cos();
    let alpha = s / (2.0 * f64::from(q));
    let g = f64::from(gain_db);

    let (b0, b1, b2, a0, a1, a2);
    match kind {
        FilterKind::LowPass => {
            b1 = 1.0 - c;
            b0 = b1 * 0.5;
            b2 = b0;
            a0 = 1.0 + alpha;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha;
        }
        FilterKind::HighPass => {
            b1 = -(1.0 + c);
            b0 = (1.0 + c) * 0.5;
            b2 = b0;
            a0 = 1.0 + alpha;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha;
        }
        FilterKind::BandPass | FilterKind::BandPassGain => {
            let k = if kind == FilterKind::BandPassGain {
                10f64.powf(g * 0.05)
            } else {
                1.0
            };
            b0 = alpha * k;
            b1 = 0.0;
            b2 = -alpha * k;
            a0 = 1.0 + alpha;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha;
        }
        FilterKind::Peaking => {
            let a = 10f64.powf(g * 0.025);
            b0 = 1.0 + alpha * a;
            b1 = -2.0 * c;
            b2 = 1.0 - alpha * a;
            a0 = 1.0 + alpha / a;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha / a;
        }
        FilterKind::LowShelf | FilterKind::HighShelf => {
            let a = 10f64.powf(g * 0.025);
            let (ap, am) = (a + 1.0, a - 1.0);
            let r = a.sqrt() * (alpha + alpha);
            if kind == FilterKind::LowShelf {
                let t = ap - am * c;
                let d = am * c + ap;
                b0 = a * (t + r);
                b1 = a * 2.0 * (am - ap * c);
                b2 = a * (t - r);
                a0 = d + r;
                a1 = -2.0 * (ap * c + am);
                a2 = d - r;
            } else {
                let t = am * c + ap;
                let d = ap - am * c;
                b0 = a * (t + r);
                b1 = -2.0 * a * (ap * c + am);
                b2 = a * (t - r);
                a0 = d + r;
                a1 = 2.0 * (am - ap * c);
                a2 = d - r;
            }
        }
    }
    let inv = 1.0 / a0;
    Ok(Coefs {
        b0: b0 * inv,
        b1: b1 * inv,
        b2: b2 * inv,
        a1: a1 * inv,
        a2: a2 * inv,
        kind,
    })
}

/// Compute coefficients for a single band at 0 dB.
pub fn native_calc_coefs(
    rate: i32,
    frequency: i32,
    raw_type: i32,
    q: f32,
) -> Result<Coefs, CoefsError> {
    calc_coefs(rate, frequency, raw_type, q, 0.0)
}

/// Compute 0 dB coefficients for each band.
pub fn native_calc_bands_coefs(rate: i32, bands: &[Band]) -> Result<Vec<Coefs>, CoefsError> {
    if rate <= MIN_RATE_EXCLUSIVE {
        return Err(CoefsError::BadRate(rate));
    }
    bands
        .iter()
        .map(|b| calc_coefs(rate, b.frequency, b.r#type, b.q, 0.0))
        .collect()
}

/// Recompute biquad coefficients for a band with gain (dB).
pub fn native_modify_coefs_for_gain(
    rate: i32,
    frequency: i32,
    raw_type: i32,
    q: f32,
    gain_db: f32,
) -> Result<Coefs, CoefsError> {
    if rate <= MIN_RATE_EXCLUSIVE {
        return Err(CoefsError::BadRate(rate));
    }
    if frequency <= 0 {
        return Err(CoefsError::BadFrequency(frequency));
    }
    calc_coefs(rate, frequency, raw_type, q, gain_db)
}

/// Evaluate filter magnitude response on a log-spaced frequency grid.
/// Types `3..=6` return dB (`20·log10(max(|H|, 1e-6))`); types `0..=2` return `|H|·gain`.
#[allow(clippy::too_many_arguments)]
pub fn native_filter_evaluate_freqs(
    rate: i32,
    frequency: i32,
    raw_type: i32,
    q: f32,
    f_min: f32,
    f_max: f32,
    points: usize,
    gain: f32,
) -> Result<Vec<f32>, CoefsError> {
    if rate <= MIN_RATE_EXCLUSIVE {
        return Err(CoefsError::BadRate(rate));
    }
    if frequency < 1 || frequency > rate / 2 {
        return Err(CoefsError::BadFrequency(frequency));
    }
    if !(f_min > 0.0 && f_min < f_max) {
        return Err(CoefsError::BadArgument("need 0 < fMin < fMax"));
    }
    if points == 0 {
        return Err(CoefsError::BadArgument("points"));
    }
    let c = calc_coefs(rate, frequency, raw_type, q, gain)?;
    let (lo, hi) = (f64::from(f_min).log10(), f64::from(f_max).log10());
    let step = if points > 1 {
        (hi - lo) / (points - 1) as f64
    } else {
        0.0
    };
    Ok((0..points)
        .map(|i| {
            let f = 10f64.powf(lo + step * i as f64);
            let mag = magnitude(&c, f, f64::from(rate));
            if c.kind.uses_gain() {
                (20.0 * mag.max(1e-6).log10()) as f32
            } else {
                (mag * f64::from(gain)) as f32
            }
        })
        .collect())
}

/// Filter magnitude `|H(e^{jω})|` using the `φ = sin²(ω/2)` identity.
pub fn magnitude(c: &Coefs, f: f64, rate: f64) -> f64 {
    let s = (PI * f / rate).sin();
    let phi = s * s;
    let num_b = c.b0 + c.b1 + c.b2;
    let num = num_b * num_b - 4.0 * phi * (c.b0 * c.b1 + 4.0 * c.b0 * c.b2 + c.b1 * c.b2)
        + 16.0 * phi * phi * c.b0 * c.b2;
    let den_a = 1.0 + c.a1 + c.a2;
    let den =
        den_a * den_a - 4.0 * phi * (c.a1 + 4.0 * c.a2 + c.a1 * c.a2) + 16.0 * phi * phi * c.a2;
    let h2 = num / den;
    if h2 > 0.0 {
        h2.sqrt()
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: i32 = 44_100;

    /// Direct complex evaluation, independent of the φ identity.
    fn complex_mag(c: &Coefs, f: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * f / rate;
        let (s1, c1) = (-w).sin_cos();
        let (s2, c2) = (-2.0 * w).sin_cos();
        let nr = c.b0 + c.b1 * c1 + c.b2 * c2;
        let ni = c.b1 * s1 + c.b2 * s2;
        let dr = 1.0 + c.a1 * c1 + c.a2 * c2;
        let di = c.a1 * s1 + c.a2 * s2;
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }

    #[test]
    fn phi_identity_matches_complex_evaluation() {
        for t in 0..=6 {
            let c = calc_coefs(RATE, 1000, t, 1.3, 6.0).unwrap();
            for f in [20.0, 100.0, 1000.0, 5000.0, 15_000.0] {
                let (a, b) = (
                    magnitude(&c, f, RATE as f64),
                    complex_mag(&c, f, RATE as f64),
                );
                assert!(
                    (a - b).abs() < 1e-9 * b.max(1.0),
                    "type {t} f {f}: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn peaking_gain_is_reached_at_center() {
        let c = calc_coefs(RATE, 1000, 3, 1.0, 6.0).unwrap();
        let db = 20.0 * magnitude(&c, 1000.0, RATE as f64).log10();
        assert!((db - 6.0).abs() < 1e-9, "{db}");
    }

    #[test]
    fn zero_gain_peaking_and_shelves_are_flat() {
        for t in [3, 4, 5] {
            let c = calc_coefs(RATE, 1000, t, 0.7, 0.0).unwrap();
            for f in [30.0, 1000.0, 12_000.0] {
                assert!((magnitude(&c, f, RATE as f64) - 1.0).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn shelves_reach_their_gain_far_from_the_corner() {
        let lo = calc_coefs(RATE, 500, 4, 0.707, 9.0).unwrap();
        let hi = calc_coefs(RATE, 8000, 5, 0.707, 9.0).unwrap();
        let db = |c: &Coefs, f| 20.0 * magnitude(c, f, RATE as f64).log10();
        assert!((db(&lo, 20.0) - 9.0).abs() < 0.1);
        assert!((db(&hi, 20_000.0) - 9.0).abs() < 0.5);
    }

    #[test]
    fn unknown_type_fails_and_rate_is_checked() {
        assert_eq!(
            calc_coefs(RATE, 1000, 7, 1.0, 0.0),
            Err(CoefsError::UnknownType(7))
        );
        assert_eq!(
            native_calc_bands_coefs(8000, &[]),
            Err(CoefsError::BadRate(8000))
        );
        assert_eq!(
            native_modify_coefs_for_gain(RATE, 0, 3, 1.0, 1.0),
            Err(CoefsError::BadFrequency(0))
        );
    }

    #[test]
    fn frequency_is_clamped_below_nyquist() {
        let a = calc_coefs(RATE, 99_999, 0, 1.0, 0.0).unwrap();
        let b = calc_coefs(RATE, RATE / 2 - 1, 0, 1.0, 0.0).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn evaluate_freqs_grid_and_units() {
        let db = native_filter_evaluate_freqs(RATE, 1000, 3, 1.0, 20.0, 20_000.0, 5, 6.0).unwrap();
        assert_eq!(db.len(), 5);
        let lin =
            native_filter_evaluate_freqs(RATE, 1000, 0, 0.707, 20.0, 20_000.0, 5, 1.0).unwrap();
        assert!((lin[0] - 1.0).abs() < 1e-3); // low-pass passes DC region
        assert!(lin[4] < 0.01);
    }
}
