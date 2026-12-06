//! Built-in equalizer presets and binary preset blob decoding.

use super::band::{Band, FilterKind};
use super::engine::BandSetting;

/// Default 10-band graphic layout.
pub const BANDS_HZ: [i32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
/// Default Q for 10 graphic bands (`graphic_band_q(10)`).
pub const Q: f32 = 1.5;

/// Graphic EQ band Q interpolated over `5..=32` bands (`1.084095..=3.33`).
pub fn graphic_band_q(band_count: usize) -> f32 {
    let t = ((band_count as f32 - 5.0) / 27.0).clamp(0.0, 1.0);
    1.084_095 + (3.33 - 1.084_095) * t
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
                band: Band::new(hz, Q, FilterKind::Peaking),
                gain_db,
            })
            .collect()
    }

    /// Preamp (millibels) that cancels the largest boost to avoid clipping.
    pub fn headroom_mb(&self) -> f32 {
        let peak = self.gains_db.iter().cloned().fold(0.0_f32, f32::max);
        -peak * 100.0
    }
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
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedPreset {
    pub parametric: bool,
    pub preamp_db: f32,
    pub bands: Vec<BandSetting>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetDecodeError {
    BadMagic,
    Truncated,
    TrailingBytes(usize),
}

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
