//! Persisted settings: a plain `key=value` file behind a `ConfigStore` seam.

use crate::{eq::DecodedPreset, i18n::Lang, playback::Repeat};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const HISTORY_LIMIT: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Auto,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub dir: Option<PathBuf>,
    pub volume: f32,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub lang: Lang,
    pub theme: ThemeMode,
    pub favorites: Vec<PathBuf>,
    pub history: Vec<PathBuf>,
    pub last_track: Option<PathBuf>,
    pub last_position_ms: u64,
    pub eq_preset: Option<String>,
    pub eq_preset_data: Option<DecodedPreset>,
    pub eq_preamp_db: f32,
    pub eq_headroom_db: f32,
    pub eq_limiter: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dir: None,
            volume: 1.0,
            repeat: Repeat::All,
            shuffle: false,
            lang: Lang::En,
            theme: ThemeMode::Auto,
            favorites: vec![],
            history: vec![],
            last_track: None,
            last_position_ms: 0,
            eq_preset: None,
            eq_preset_data: None,
            eq_preamp_db: 0.0,
            eq_headroom_db: 0.0,
            eq_limiter: false,
        }
    }
}

impl Config {
    /// Parse a config file's text. Unknown keys and malformed lines are ignored.
    pub fn parse(text: &str) -> Self {
        let mut c = Config::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "dir" if !v.is_empty() => c.dir = Some(PathBuf::from(v)),
                "volume" => c.volume = v.parse().unwrap_or(1.0f32).clamp(0.0, 1.0),
                "repeat" => {
                    c.repeat = match v.to_ascii_lowercase().as_str() {
                        "off" => Repeat::Off,
                        "one" => Repeat::One,
                        _ => Repeat::All,
                    }
                }
                "shuffle" => c.shuffle = v == "true",
                "lang" => c.lang = Lang::from_code(v),
                "theme" => c.theme = ThemeMode::from_key(v),
                "fav" if !v.is_empty() => c.favorites.push(PathBuf::from(v)),
                "hist" if !v.is_empty() => c.history.push(PathBuf::from(v)),
                "last_track" if !v.is_empty() => c.last_track = Some(PathBuf::from(v)),
                "last_position_ms" => c.last_position_ms = v.parse().unwrap_or(0),
                "eq_preset" if !v.is_empty() && !v.eq_ignore_ascii_case("off") => {
                    c.eq_preset = Some(v.to_string())
                }
                "eq_preset_data" if !v.is_empty() => {
                    c.eq_preset_data = serde_json::from_str::<DecodedPreset>(v).ok();
                }
                "eq_preamp_db" => c.eq_preamp_db = v.parse().unwrap_or(0.0f32).clamp(-24.0, 24.0),
                "eq_headroom_db" => {
                    c.eq_headroom_db = v.parse().unwrap_or(0.0f32).clamp(-24.0, 0.0)
                }
                "eq_limiter" => c.eq_limiter = v == "true",
                _ => {}
            }
        }
        c.history.truncate(HISTORY_LIMIT);
        if c.last_track.is_none() {
            c.last_position_ms = 0;
        }
        if c.eq_preset.is_none() {
            c.eq_preset_data = None;
        }
        c
    }

    /// The file text for this config: favorites sorted, history capped.
    pub fn serialize(&self) -> String {
        let mut s = String::new();
        if let Some(d) = &self.dir {
            s.push_str(&format!("dir={}\n", d.display()));
        }
        s.push_str(&format!("volume={:.2}\n", self.volume));
        s.push_str(&format!("repeat={}\n", self.repeat.key()));
        s.push_str(&format!("shuffle={}\n", self.shuffle));
        s.push_str(&format!("lang={}\n", self.lang.code()));
        if self.theme != ThemeMode::Auto {
            s.push_str(&format!("theme={}\n", self.theme.key()));
        }
        if let Some(p) = &self.eq_preset {
            s.push_str(&format!("eq_preset={p}\n"));
            if let Some(data) = &self.eq_preset_data {
                if let Ok(json) = serde_json::to_string(data) {
                    s.push_str(&format!("eq_preset_data={json}\n"));
                }
            }
        }
        if self.eq_preamp_db != 0.0 {
            s.push_str(&format!("eq_preamp_db={:.1}\n", self.eq_preamp_db));
        }
        if self.eq_headroom_db != 0.0 {
            s.push_str(&format!("eq_headroom_db={:.1}\n", self.eq_headroom_db));
        }
        if self.eq_limiter {
            s.push_str("eq_limiter=true\n");
        }
        let mut favs = self.favorites.clone();
        favs.sort();
        for f in &favs {
            s.push_str(&format!("fav={}\n", f.display()));
        }
        for h in self.history.iter().take(HISTORY_LIMIT) {
            s.push_str(&format!("hist={}\n", h.display()));
        }
        if let Some(track) = &self.last_track {
            s.push_str(&format!("last_track={}\n", track.display()));
            if self.last_position_ms > 0 {
                s.push_str(&format!("last_position_ms={}\n", self.last_position_ms));
            }
        }
        s
    }
}

/// Where settings live. Loading never fails: a missing or broken store yields defaults.
pub trait ConfigStore {
    fn load(&self) -> Config;
    fn save(&self, config: &Config);
}

/// Production adapter (and temp-dir tests): one file on disk.
pub struct FileConfigStore {
    path: PathBuf,
}

impl FileConfigStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `$XDG_CONFIG_HOME/musicbox/config`, else `$HOME/.config/musicbox/config`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("musicbox").join("config"))
    }
}

impl ConfigStore for FileConfigStore {
    fn load(&self) -> Config {
        let mut c = fs::read_to_string(&self.path)
            .map(|t| Config::parse(&t))
            .unwrap_or_default();
        // A remembered folder or track that no longer exists is forgotten.
        c.dir = c.dir.filter(|p| Path::is_dir(p));
        c.last_track = c.last_track.filter(|p| Path::is_file(p));
        if c.last_track.is_none() {
            c.last_position_ms = 0;
        }
        if c.eq_preset.is_none() {
            c.eq_preset_data = None;
        }
        c
    }

    fn save(&self, config: &Config) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        // Write beside the target, then rename, so a crash never leaves a half-written file.
        let tmp = self.path.with_extension("tmp");
        if fs::write(&tmp, config.serialize()).is_ok() {
            let _ = fs::rename(&tmp, &self.path);
        }
    }
}

/// A store that remembers nothing on disk: for tests and for running without a home directory.
pub struct MemoryConfigStore {
    saved: std::cell::RefCell<Config>,
}

impl MemoryConfigStore {
    pub fn new(initial: Config) -> Self {
        Self {
            saved: std::cell::RefCell::new(initial),
        }
    }

    #[cfg(test)]
    pub fn saved(&self) -> Config {
        self.saved.borrow().clone()
    }
}

impl ConfigStore for MemoryConfigStore {
    fn load(&self) -> Config {
        self.saved.borrow().clone()
    }

    fn save(&self, config: &Config) {
        *self.saved.borrow_mut() = config.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config {
            dir: Some(PathBuf::from("/music")),
            volume: 0.35,
            repeat: Repeat::One,
            shuffle: true,
            lang: Lang::Zh,
            theme: ThemeMode::Light,
            favorites: vec![PathBuf::from("/music/b.mp3"), PathBuf::from("/music/a.mp3")],
            history: vec![PathBuf::from("/music/c.mp3")],
            last_track: Some(PathBuf::from("/music/b.mp3")),
            last_position_ms: 102_500,
            eq_preset: Some("Bass".into()),
            eq_preset_data: None,
            eq_preamp_db: -2.5,
            eq_headroom_db: -3.0,
            eq_limiter: true,
        }
    }

    #[test]
    fn round_trips_every_field() {
        let mut want = sample();
        want.favorites.sort(); // serialize writes favorites sorted
        assert_eq!(Config::parse(&sample().serialize()), want);
    }

    #[test]
    fn empty_text_gives_defaults_with_english() {
        let c = Config::parse("");
        assert_eq!(c, Config::default());
        assert_eq!(c.lang, Lang::En);
    }

    #[test]
    fn malformed_and_unknown_lines_are_ignored() {
        let c = Config::parse("garbage\n=\nwho=knows\nvolume=loud\nshuffle=maybe\nlang=klingon\n");
        assert_eq!(c.volume, 1.0);
        assert!(!c.shuffle);
        assert_eq!(c.lang, Lang::En);
    }

    #[test]
    fn volume_is_clamped() {
        assert_eq!(Config::parse("volume=7").volume, 1.0);
        assert_eq!(Config::parse("volume=-2").volume, 0.0);
    }

    #[test]
    fn history_is_capped_on_parse_and_serialize() {
        let text: String = (0..50).map(|i| format!("hist=/m/{i}.mp3\n")).collect();
        let c = Config::parse(&text);
        assert_eq!(c.history.len(), HISTORY_LIMIT);
        let big = Config {
            history: (0..50)
                .map(|i| PathBuf::from(format!("/m/{i}.mp3")))
                .collect(),
            ..Config::default()
        };
        assert_eq!(big.serialize().matches("hist=").count(), HISTORY_LIMIT);
    }

    #[test]
    fn each_language_survives_a_round_trip() {
        for lang in [Lang::En, Lang::Fr, Lang::Es, Lang::Zh] {
            let c = Config {
                lang,
                ..Config::default()
            };
            assert_eq!(Config::parse(&c.serialize()).lang, lang);
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("musicbox-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn file_store_saves_and_loads_and_leaves_no_temp_file() {
        let dir = temp_dir("file");
        let store = FileConfigStore::at(dir.join("nested").join("config"));
        let cfg = Config {
            dir: Some(dir.clone()),
            ..sample()
        };
        store.save(&cfg);
        let loaded = store.load();
        assert_eq!(loaded.dir, Some(dir.clone()));
        assert_eq!(loaded.lang, Lang::Zh);
        assert!(!dir.join("nested").join("config.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_store_missing_file_gives_defaults() {
        let dir = temp_dir("missing");
        assert_eq!(
            FileConfigStore::at(dir.join("nope")).load(),
            Config::default()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_store_forgets_a_vanished_music_folder() {
        let dir = temp_dir("gone");
        let store = FileConfigStore::at(dir.join("config"));
        store.save(&Config {
            dir: Some(dir.join("deleted")),
            ..Config::default()
        });
        assert_eq!(store.load().dir, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_store_preserves_existing_last_track_and_forgets_vanished_one() {
        let dir = temp_dir("last-track");
        let track = dir.join("song.mp3");
        fs::write(&track, b"").unwrap();
        let store = FileConfigStore::at(dir.join("config"));
        store.save(&Config {
            dir: Some(dir.clone()),
            last_track: Some(track.clone()),
            last_position_ms: 42_000,
            ..Config::default()
        });
        let loaded = store.load();
        assert_eq!(loaded.last_track, Some(track.clone()));
        assert_eq!(loaded.last_position_ms, 42_000);

        fs::remove_file(&track).unwrap();
        let reloaded = store.load();
        assert_eq!(reloaded.last_track, None);
        assert_eq!(reloaded.last_position_ms, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_position_without_last_track_is_ignored() {
        let c = Config::parse("last_position_ms=12345\n");
        assert_eq!(c.last_track, None);
        assert_eq!(c.last_position_ms, 0);
    }

    #[test]
    fn custom_eq_preset_round_trips_and_ignores_orphan_data() {
        use crate::eq::{Band, BandSetting, FilterKind};
        let preset = DecodedPreset {
            parametric: true,
            preamp_db: -3.5,
            bands: vec![
                BandSetting {
                    band: Band::new(120, 1.4, FilterKind::Peaking),
                    gain_db: 4.5,
                },
                BandSetting {
                    band: Band {
                        frequency: 8000,
                        q: 0.7,
                        r#type: 5,
                        channels: 1,
                    },
                    gain_db: -2.0,
                },
            ],
        };
        let cfg = Config {
            eq_preset: Some("Sony WF-1000XM4".into()),
            eq_preset_data: Some(preset.clone()),
            ..Config::default()
        };
        let parsed = Config::parse(&cfg.serialize());
        assert_eq!(parsed.eq_preset.as_deref(), Some("Sony WF-1000XM4"));
        assert_eq!(parsed.eq_preset_data, Some(preset));

        let orphan = Config::parse(&format!(
            "eq_preset_data={}\n",
            serde_json::to_string(&cfg.eq_preset_data.unwrap()).unwrap()
        ));
        assert_eq!(orphan.eq_preset, None);
        assert_eq!(orphan.eq_preset_data, None);
    }

    #[test]
    fn memory_store_round_trips() {
        let store = MemoryConfigStore::new(Config::default());
        store.save(&sample());
        assert_eq!(store.saved(), sample());
        assert_eq!(store.load(), sample());
    }
}
