//! Built-in equalizer presets and binary preset blob decoding.

use super::band::{Band, FilterKind};
use super::engine::BandSetting;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;

/// Default 10-band graphic layout (matching `graphic_band_freqs(10)`).
pub const BANDS_HZ: [i32; 10] = [31, 62, 124, 249, 498, 996, 1995, 3993, 7993, 16000];
/// Default Q for 10 graphic bands (`graphic_band_q(10)`).
pub const Q: f32 = 1.5;

/// Graphic EQ band Q interpolated over `5..=32` bands (`1.084095..=3.33`).
pub fn graphic_band_q(band_count: usize) -> f32 {
    let t = ((band_count as f32 - 5.0) / 27.0).clamp(0.0, 1.0);
    1.084_095 + (3.33 - 1.084_095) * t
}

/// Geometrically spaced graphic EQ center frequencies from `31 Hz` to `16000 Hz`.
pub fn graphic_band_freqs(band_count: usize) -> Vec<i32> {
    if band_count == 0 {
        return Vec::new();
    }
    if band_count == 1 {
        return vec![1000];
    }
    let lo = 31.0_f64;
    let ratio = 16_000.0_f64 / lo;
    let denom = (band_count - 1) as f64;
    (0..band_count)
        .map(|k| (lo * ratio.powf(k as f64 / denom)).round() as i32)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqPreset {
    pub name: &'static str,
    pub gains_db: [f32; 10],
}

pub const PRESETS: [EqPreset; 5] = [
    EqPreset {
        name: "Flat",
        gains_db: [0.0; 10],
    },
    EqPreset {
        name: "Bass",
        gains_db: [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
    EqPreset {
        name: "Treble",
        gains_db: [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 2.0, 4.0, 5.0, 6.0],
    },
    EqPreset {
        name: "Vocal",
        gains_db: [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0],
    },
    EqPreset {
        name: "Rock",
        gains_db: [5.0, 4.0, 2.0, -1.0, -2.0, -1.0, 2.0, 4.0, 5.0, 5.0],
    },
];

impl EqPreset {
    pub fn settings(&self) -> Vec<BandSetting> {
        BANDS_HZ
            .iter()
            .zip(self.gains_db)
            .map(|(&hz, gain_db)| BandSetting {
                band: Band::new(hz, Q, FilterKind::BandPass),
                gain_db,
            })
            .collect()
    }

    /// Preamp (millibels) that cancels the largest boost to avoid clipping.
    pub fn headroom_mb(&self) -> f32 {
        let peak = self.gains_db.iter().cloned().fold(0.0_f32, f32::max);
        -peak * 100.0
    }

    /// Convert this built-in 10-band graphic preset into a [`DecodedPreset`].
    pub fn to_decoded(&self) -> DecodedPreset {
        DecodedPreset {
            parametric: false,
            preamp_db: 0.0,
            bands: self.settings(),
        }
    }
}

/// Find a built-in preset index by case-insensitive name.
pub fn preset_index_by_name(name: &str) -> Option<usize> {
    PRESETS
        .iter()
        .position(|p| p.name.eq_ignore_ascii_case(name))
}

/// Next state when cycling: off -> preset 0 -> … -> last -> off.
pub fn cycle(current: Option<usize>) -> Option<usize> {
    match current {
        None => Some(0),
        Some(i) if i + 1 < PRESETS.len() => Some(i + 1),
        Some(_) => None,
    }
}

/// Decoded `PaP\x01` binary preset blob.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecodedPreset {
    pub parametric: bool,
    pub preamp_db: f32,
    pub bands: Vec<BandSetting>,
}

impl DecodedPreset {
    /// Headroom (millibels, `-2400..=0`) that cancels the largest positive band boost.
    pub fn headroom_mb(&self) -> f32 {
        let peak = self
            .bands
            .iter()
            .map(|b| b.gain_db)
            .fold(0.0_f32, f32::max);
        (-peak * 100.0).clamp(-2400.0, 0.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetDecodeError {
    BadMagic,
    Truncated,
    TrailingBytes(usize),
}

impl fmt::Display for PresetDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "invalid preset header"),
            Self::Truncated => write!(f, "truncated preset payload"),
            Self::TrailingBytes(n) => write!(f, "unexpected {n} trailing bytes in preset"),
        }
    }
}

impl std::error::Error for PresetDecodeError {}

#[derive(Debug)]
pub enum PresetLoadError {
    Io(std::io::Error),
    Decode(PresetDecodeError),
}

impl fmt::Display for PresetLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Decode(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PresetLoadError {}

/// Decode a `PaP\x01` binary preset blob into [`DecodedPreset`].
/// Graphic bands (without `flags & 0x2000`) receive `default_graphic_q`.
pub fn decode_pap1_blob(
    blob: &[u8],
    default_graphic_q: f32,
) -> Result<DecodedPreset, PresetDecodeError> {
    if blob.len() < 12 || &blob[0..4] != b"PaP\x01" {
        return Err(PresetDecodeError::BadMagic);
    }
    let hdr = u32::from_le_bytes(blob[4..8].try_into().unwrap());
    let count = (hdr & 0xffff) as usize;
    let parametric = ((hdr >> 16) & 1) != 0;
    let preamp_db = f32::from_le_bytes(blob[8..12].try_into().unwrap());
    let mut off = 12;
    let mut bands = Vec::with_capacity(count);
    for _ in 0..count {
        if off + 12 > blob.len() {
            return Err(PresetDecodeError::Truncated);
        }
        let flags = u32::from_le_bytes(blob[off..off + 4].try_into().unwrap());
        let gain_db = f32::from_le_bytes(blob[off + 4..off + 8].try_into().unwrap());
        let frequency = u32::from_le_bytes(blob[off + 8..off + 12].try_into().unwrap()) as i32;
        off += 12;
        let q = if (flags & 0x2000) != 0 {
            if off + 8 > blob.len() {
                return Err(PresetDecodeError::Truncated);
            }
            let q = f32::from_le_bytes(blob[off..off + 4].try_into().unwrap());
            off += 8;
            q
        } else {
            default_graphic_q
        };
        bands.push(BandSetting {
            band: Band {
                frequency,
                q,
                r#type: (flags & 0xff) as i32,
                channels: ((flags >> 8) & 0x0f) as i32,
            },
            gain_db,
        });
    }
    if off != blob.len() {
        return Err(PresetDecodeError::TrailingBytes(blob.len() - off));
    }
    Ok(DecodedPreset {
        parametric,
        preamp_db,
        bands,
    })
}

/// Decode a `PaP\x01` binary preset blob, automatically assigning default Q values
/// for bands without an explicit Q field (`0.8` for type `0`, `0.6` for type `1`,
/// and `graphic_band_q(n)` for type `2`).
pub fn decode_pap1_blob_auto(blob: &[u8]) -> Result<DecodedPreset, PresetDecodeError> {
    let mut preset = decode_pap1_blob(blob, f32::NAN)?;
    let graphic_count = preset
        .bands
        .iter()
        .filter(|b| b.band.r#type == 2)
        .count();
    let default_graphic_q = if graphic_count > 0 {
        graphic_band_q(graphic_count)
    } else {
        Q
    };
    for b in &mut preset.bands {
        if b.band.q.is_nan() {
            b.band.q = match b.band.r#type {
                0 => 0.8,
                1 => 0.6,
                2 => default_graphic_q,
                _ => Q,
            };
        }
    }
    Ok(preset)
}

/// Read and decode a `PaP\x01` binary preset file from disk.
pub fn load_pap1_file(path: &Path) -> Result<DecodedPreset, PresetLoadError> {
    let blob = std::fs::read(path).map_err(PresetLoadError::Io)?;
    decode_pap1_blob_auto(&blob).map_err(PresetLoadError::Decode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_wraps_through_off() {
        let mut s = None;
        let mut seen = vec![];
        for _ in 0..=PRESETS.len() {
            s = cycle(s);
            seen.push(s);
        }
        assert_eq!(seen.first(), Some(&Some(0)));
        assert_eq!(seen.last(), Some(&None));
    }

    #[test]
    fn headroom_cancels_the_biggest_boost() {
        assert_eq!(PRESETS[0].headroom_mb(), 0.0);
        assert_eq!(PRESETS[1].headroom_mb(), -600.0);
    }

    #[test]
    fn graphic_band_freqs_10_matches_bands_hz() {
        assert_eq!(graphic_band_freqs(10), BANDS_HZ);
        assert_eq!(preset_index_by_name("bass"), Some(1));
        assert_eq!(preset_index_by_name("unknown"), None);
    }

    #[test]
    fn decode_pap1_parametric_and_graphic_bands() {
        // Synthetic PaP\x01 matching real AutoEQ header + 1 tone band (12 B) + 1 parametric band (20 B).
        let mut blob = Vec::new();
        blob.extend_from_slice(b"PaP\x01");
        blob.extend_from_slice(&(0x0001_0002_u32).to_le_bytes()); // parametric=1, count=2
        blob.extend_from_slice(&(-1.5_f32).to_le_bytes());
        // Band 0: Bass tone (flags=0x0000, type=0, gain=0, freq=90)
        blob.extend_from_slice(&0x0000_0000_u32.to_le_bytes());
        blob.extend_from_slice(&0.0_f32.to_le_bytes());
        blob.extend_from_slice(&90_u32.to_le_bytes());
        // Band 1: Peaking (flags=0x7003, ch=1 -> 0x7103, gain=5.3, freq=6337, q=3.61, color=0xff113399)
        blob.extend_from_slice(&0x0000_7103_u32.to_le_bytes());
        blob.extend_from_slice(&5.3_f32.to_le_bytes());
        blob.extend_from_slice(&6337_u32.to_le_bytes());
        blob.extend_from_slice(&3.61_f32.to_le_bytes());
        blob.extend_from_slice(&0xff11_3399_u32.to_le_bytes());

        let preset = decode_pap1_blob(&blob, Q).unwrap();
        assert!(preset.parametric);
        assert!((preset.preamp_db - (-1.5)).abs() < 1e-6);
        assert_eq!(preset.bands.len(), 2);
        assert_eq!(preset.bands[0].band.r#type, 0);
        assert_eq!(preset.bands[0].band.frequency, 90);
        assert_eq!(preset.bands[1].band.r#type, 3);
        assert_eq!(preset.bands[1].band.channels, 1);
        assert_eq!(preset.bands[1].band.frequency, 6337);
        assert!((preset.bands[1].band.q - 3.61).abs() < 1e-6);
        assert!((preset.bands[1].gain_db - 5.3).abs() < 1e-6);
    }
}
