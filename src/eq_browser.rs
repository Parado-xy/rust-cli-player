//! Searchable equalizer preset browser across built-in, JSON/file, and SQLite catalogs.

use crate::eq::{
    count_sqlite_presets, load_presets_from_path, search_sqlite_presets, NamedPreset, PRESETS,
};
use ratatui::widgets::ListState;
use std::path::{Path, PathBuf};

const SQLITE_RESULT_LIMIT: usize = 80;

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
        let mut static_presets: Vec<NamedPreset> = PRESETS
            .iter()
            .map(|p| NamedPreset {
                name: p.name.to_string(),
                source: "Built-in".to_string(),
                preset: p.to_decoded(),
            })
            .collect();

        let mut candidate_dirs = Vec::new();
        if let Some(cfg_dir) = dirs_presets_path() {
            candidate_dirs.push(cfg_dir);
        }
        candidate_dirs.push(PathBuf::from("docs/EQ-presets/community/PA-CEQ-3.01"));
        candidate_dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/EQ-presets/community/PA-CEQ-3.01"),
        );

        let mut seen_files = Vec::new();
        for dir in candidate_dirs {
            if let Ok(entries) = std::fs::read_dir(&dir) {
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
                            if !static_presets
                                .iter()
                                .any(|existing| existing.name == item.name && existing.preset.parametric == item.preset.parametric)
                            {
                                static_presets.push(item);
                            }
                        }
                    }
                }
            }
        }

        let sqlite_db = find_sqlite_db();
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
}

fn dirs_presets_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("musicbox").join("presets"))
}

fn find_sqlite_db() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("docs/EQ-presets/official/auto_eq.db"),
        PathBuf::from("auto_eq.db"),
    ];
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    {
        candidates.push(base.join("musicbox").join("auto_eq.db"));
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/EQ-presets/official/auto_eq.db"),
    );
    candidates.into_iter().find(|p| p.is_file())
}
