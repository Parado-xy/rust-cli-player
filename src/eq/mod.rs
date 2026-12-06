//! Parametric and graphic equalizer DSP module.

pub mod band;
pub mod coefs;
pub mod engine;
pub mod preset;
pub mod source;

pub use band::{Band, FilterKind};
pub use coefs::{
    native_calc_bands_coefs, native_calc_coefs, native_filter_evaluate_freqs,
    native_modify_coefs_for_gain, Coefs, CoefsError,
};
pub use engine::{mb_to_linear, BandSetting, Equalizer};
pub use preset::{cycle as cycle_preset, EqPreset, PRESETS};
pub use source::{EqSource, SharedEqualizer};
