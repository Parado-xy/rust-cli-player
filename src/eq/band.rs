//! Equalizer band configuration and filter types.

use serde::{Deserialize, Serialize};

/// Biquad filter type (numeric IDs `0..=6`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterKind {
    LowPass,
    HighPass,
    /// Constant 0 dB peak band-pass (`b0 = α, b1 = 0, b2 = -α`).
    BandPass,
    Peaking,
    LowShelf,
    HighShelf,
    /// Band-pass whose numerator is scaled by `10^(gainDb/20)`.
    BandPassGain,
}

impl FilterKind {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::LowPass,
            1 => Self::HighPass,
            2 => Self::BandPass,
            3 => Self::Peaking,
            4 => Self::LowShelf,
            5 => Self::HighShelf,
            6 => Self::BandPassGain,
            _ => return None,
        })
    }

    pub fn raw(self) -> i32 {
        self as i32
    }

    /// True for filter types whose biquad coefficients depend on gain (`3..=6`).
    pub fn uses_gain(self) -> bool {
        self.raw() >= 3
    }
}

/// One equalizer band.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub frequency: i32,
    pub q: f32,
    /// Raw filter type ID; see [`FilterKind::from_raw`].
    pub r#type: i32,
    /// Channel routing selector: `0` = both, `1` = first channel, `2` = second channel.
    pub channels: i32,
}

impl Band {
    pub fn new(frequency: i32, q: f32, kind: FilterKind) -> Self {
        Self {
            frequency,
            q,
            r#type: kind.raw(),
            channels: 0,
        }
    }

    pub fn kind(&self) -> Option<FilterKind> {
        FilterKind::from_raw(self.r#type)
    }
}
