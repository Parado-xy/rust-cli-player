//! Parametric and graphic equalizer DSP module.

pub mod band;
pub mod coefs;
pub mod engine;
pub mod import;
pub mod limiter;
pub mod preset;
pub mod source;

pub use band::{Band, FilterKind};
pub use coefs::{
    native_calc_bands_coefs, native_calc_coefs, native_filter_evaluate_freqs,
    native_modify_coefs_for_gain, Coefs, CoefsError,
};
pub use engine::{mb_to_linear, BandSetting, Equalizer};
pub use import::{
    count_sqlite_presets, load_json_presets, load_legacy_presets, load_presets_from_path,
    parse_json_presets, search_sqlite_presets, ImportError, NamedPreset,
};
pub use limiter::Limiter;
pub use preset::{
    cycle as cycle_preset, decode_pap1_blob, decode_pap1_blob_auto, graphic_band_freqs,
    graphic_band_q, load_pap1_file, preset_index_by_name, DecodedPreset, EqPreset,
    PresetDecodeError, PresetLoadError, PRESETS,
};
pub use source::{EqSource, SharedEqualizer};
