//! Searchable equalizer preset browser across built-in, JSON/file, and SQLite catalogs.

#[cfg(has_embedded_community_presets)]
use crate::eq::parse_json_presets;
use crate::eq::{
    count_sqlite_presets, load_presets_from_path, search_sqlite_presets, DecodedPreset,
    NamedPreset, PRESETS,
};
use ratatui::widgets::ListState;
use std::path::{Path, PathBuf};

const SQLITE_RESULT_LIMIT: usize = 80;

#[cfg(has_embedded_auto_eq_db)]
const EMBEDDED_AUTO_EQ_DB: &[u8] = include_bytes!("../assets/eq-presets/auto_eq.db");
#[cfg(has_embedded_auto_eq_db)]
const EMBEDDED_AUTO_EQ_HASH: &str = env!("EMBEDDED_AUTO_EQ_HASH");

#[cfg(has_embedded_community_presets)]
const EMBEDDED_COMMUNITY_PRESETS: [(&str, &str); 1] = [(
    "PA-CEQ-3.01.json",
    include_str!("../docs/EQ-presets/community/PA-CEQ-3.01.json"),
)];

pub struct EqPresetBrowser {
    pub query: String,
    pub static_presets: Vec<NamedPreset>,
    pub sqlite_db: Option<PathBuf>,
    pub sqlite_total: usize,
    pub results: Vec<NamedPreset>,
    pub state: ListState,
}

impl EqPresetBrowser {
    /// Discover built-in presets, local preset directories, and the SQLite catalog if present.
    pub fn discover() -> Self {
        let mut preset_dirs = Vec::new();
        if let Some(cfg_dir) = dirs_presets_path() {
            preset_dirs.push(cfg_dir);
        }
        preset_dirs.push(PathBuf::from("docs/EQ-presets/community"));
        preset_dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/EQ-presets/community"),
        );

        let mut db_overrides = vec![
            PathBuf::from("assets/eq-presets/auto_eq.db"),
            PathBuf::from("auto_eq.db"),
        ];
        if let Some(base) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        {
            db_overrides.push(base.join("musicbox").join("auto_eq.db"));
        }

        #[cfg(has_embedded_auto_eq_db)]
        let embedded_cache = embedded_db_cache_candidates();
        #[cfg(not(has_embedded_auto_eq_db))]
        let embedded_cache: Vec<PathBuf> = Vec::new();

        Self::discover_with(&preset_dirs, &db_overrides, true, &embedded_cache)
    }

    fn discover_with(
        preset_dirs: &[PathBuf],
        db_overrides: &[PathBuf],
        allow_manifest_fallback: bool,
        embedded_cache_candidates: &[PathBuf],
    ) -> Self {
        let mut static_presets: Vec<NamedPreset> = PRESETS
            .iter()
            .map(|p| NamedPreset {
                name: p.name.to_string(),
                source: "Built-in".to_string(),
                preset: p.to_decoded(),
            })
            .collect();

        let mut seen_files = Vec::new();
        for dir in preset_dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                        continue;
                    };
                    if !ext.eq_ignore_ascii_case("json")
                        && !ext.eq_ignore_ascii_case("pa-eq-preset")
                    {
                        continue;
                    }
                    let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen_files.contains(&canon) {
                        continue;
                    }
                    seen_files.push(canon);
                    if let Ok(loaded) = load_presets_from_path(&path) {
                        for item in loaded {
                            push_unique_preset(&mut static_presets, item);
                        }
                    }
                }
            }
        }

        #[cfg(has_embedded_community_presets)]
        for (source, json) in EMBEDDED_COMMUNITY_PRESETS {
            if let Ok(loaded) = parse_json_presets(json, source) {
                for item in loaded {
                    push_unique_preset(&mut static_presets, item);
                }
            }
        }

        let sqlite_db = find_sqlite_db(
            db_overrides,
            allow_manifest_fallback,
            embedded_cache_candidates,
        );
        let sqlite_total = sqlite_db
            .as_deref()
            .and_then(|p| count_sqlite_presets(p).ok())
            .unwrap_or(0);

        let mut browser = Self {
            query: String::new(),
            static_presets,
            sqlite_db,
            sqlite_total,
            results: Vec::new(),
            state: ListState::default(),
        };
        browser.refresh();
        browser
    }

    pub fn total_catalog_count(&self) -> usize {
        self.static_presets.len() + self.sqlite_total
    }

    pub fn refresh(&mut self) {
        let q = self.query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for p in &self.static_presets {
            if q.is_empty()
                || p.name.to_ascii_lowercase().contains(&q)
                || p.source.to_ascii_lowercase().contains(&q)
            {
                out.push(p.clone());
            }
        }
        if let Some(db) = &self.sqlite_db {
            if let Ok(found) = search_sqlite_presets(db, self.query.trim(), SQLITE_RESULT_LIMIT) {
                out.extend(found);
            }
        }
        self.results = out;
        if self.results.is_empty() {
            self.state.select(None);
        } else {
            self.state.select(Some(0));
        }
        *self.state.offset_mut() = 0;
    }

    pub fn move_sel(&mut self, delta: isize) {
        let n = self.results.len();
        if n == 0 {
            self.state.select(None);
            return;
        }
        let cur = self.state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(n as isize) as usize;
        self.state.select(Some(next));
    }

    pub fn selected(&self) -> Option<&NamedPreset> {
        let idx = self.state.selected()?;
        self.results.get(idx)
    }

    /// Highlight an active preset in `results` (inserting it at the top if not in the initial page).
    pub fn preselect(&mut self, name: &str, preset: &DecodedPreset) {
        if let Some(idx) = self
            .results
            .iter()
            .position(|item| item.name == name && item.preset == *preset)
        {
            self.state.select(Some(idx));
            return;
        }
        self.results.insert(
            0,
            NamedPreset {
                name: name.to_string(),
                source: "Active".to_string(),
                preset: preset.clone(),
            },
        );
        self.state.select(Some(0));
        *self.state.offset_mut() = 0;
    }
}

fn push_unique_preset(dst: &mut Vec<NamedPreset>, item: NamedPreset) {
    if !dst
        .iter()
        .any(|existing| existing.name == item.name && existing.preset.parametric == item.preset.parametric)
    {
        dst.push(item);
    }
}

fn dirs_presets_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("musicbox").join("presets"))
}

#[cfg(has_embedded_auto_eq_db)]
fn embedded_db_cache_candidates() -> Vec<PathBuf> {
    let file_name = format!("auto_eq-{EMBEDDED_AUTO_EQ_HASH}.db");
    let mut out = Vec::new();
    if let Some(base) = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    {
        out.push(base.join("musicbox").join(&file_name));
    }
    out.push(std::env::temp_dir().join(format!("musicbox-{file_name}")));
    out
}

#[cfg(has_embedded_auto_eq_db)]
fn materialize_embedded_sqlite_db(path: &Path) -> bool {
    let expected_len = EMBEDDED_AUTO_EQ_DB.len() as u64;
    if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == expected_len) {
        return true;
    }
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, EMBEDDED_AUTO_EQ_DB).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == expected_len);
    }
    true
}

#[cfg(has_embedded_auto_eq_db)]
fn ensure_embedded_sqlite_db(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|p| materialize_embedded_sqlite_db(p))
        .cloned()
}

fn find_sqlite_db(
    db_overrides: &[PathBuf],
    allow_manifest_fallback: bool,
    embedded_cache_candidates: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(found) = db_overrides.iter().find(|p| p.is_file()) {
        return Some(found.clone());
    }
    #[cfg(has_embedded_auto_eq_db)]
    if let Some(embedded) = ensure_embedded_sqlite_db(embedded_cache_candidates) {
        return Some(embedded);
    }
    #[cfg(not(has_embedded_auto_eq_db))]
    let _ = embedded_cache_candidates;
    if allow_manifest_fallback {
        let manifest_db =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/eq-presets/auto_eq.db");
        if manifest_db.is_file() {
            return Some(manifest_db);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_discovers_embedded_presets_and_sqlite_catalog() {
        let cache_target = std::env::temp_dir().join(format!(
            "musicbox-embedded-db-test-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&cache_target);

        // Exercise discovery with no on-disk preset dirs, no DB overrides, and no
        // CARGO_MANIFEST_DIR fallback — proving standalone embedded operation.
        let mut browser = EqPresetBrowser::discover_with(
            &[],
            &[],
            false,
            std::slice::from_ref(&cache_target),
        );
        assert!(browser.static_presets.len() >= PRESETS.len());
        #[cfg(has_embedded_community_presets)]
        {
            assert!(browser.static_presets.iter().any(|p| p.name == "PA-CEQ 3.0"));
            assert!(browser
                .static_presets
                .iter()
                .any(|p| p.name == "PA-CEQ 3 Parametric"));
        }
        #[cfg(has_embedded_auto_eq_db)]
        {
            assert_eq!(browser.sqlite_db.as_ref(), Some(&cache_target));
            assert!(cache_target.is_file());
            assert!(browser.sqlite_total > 20_000);
            browser.query = "Salnotes".into();
            browser.refresh();
            assert!(!browser.results.is_empty());
        }

        let _ = std::fs::remove_file(&cache_target);
    }

    #[test]
    fn preselect_highlights_existing_or_prepends_active_preset() {
        let mut browser = EqPresetBrowser::discover_with(&[], &[], false, &[]);
        // Built-in "Vocal" is already in results -> selected in place.
        let vocal = PRESETS[3].to_decoded();
        browser.preselect("Vocal", &vocal);
        assert_eq!(browser.state.selected(), Some(3));
        assert_eq!(browser.selected().map(|p| p.name.as_str()), Some("Vocal"));

        // An arbitrary custom preset not in the initial page is prepended at row 0.
        let custom = DecodedPreset {
            parametric: true,
            preamp_db: -2.0,
            bands: vocal.bands.clone(),
        };
        browser.preselect("Custom Headphone", &custom);
        assert_eq!(browser.state.selected(), Some(0));
        assert_eq!(
            browser.selected().map(|p| p.name.as_str()),
            Some("Custom Headphone")
        );
    }
}
