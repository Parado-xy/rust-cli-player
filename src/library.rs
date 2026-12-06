//! The track list: what is on disk, what is visible, favorites and play history.

use crate::config::HISTORY_LIMIT;
use ratatui::widgets::ListState;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

pub const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "aac", "wav", "ogg", "opus", "mp4"];

pub struct Song {
    pub title: String,
    pub ext: String,
    pub path: PathBuf,
}

pub fn is_audio(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| AUDIO_EXTS.contains(&e.to_lowercase().as_str()))
}

pub fn scan(dir: &Path) -> std::io::Result<Vec<Song>> {
    let mut songs: Vec<Song> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_audio(p))
        .map(|p| Song {
            title: p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            ext: p
                .extension()
                .map(|s| s.to_string_lossy().to_uppercase())
                .unwrap_or_default(),
            path: p,
        })
        .collect();
    songs.sort_by_key(|s| s.title.to_lowercase());
    Ok(songs)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum View {
    Library,
    Favorites,
    History,
    Settings,
}

/// Tracks of the current folder plus the filtered, selectable list shown on screen.
/// Tracks are identified by their index into `songs`.
pub struct LibraryView {
    pub songs: Vec<Song>,
    /// Indexes into `songs` that match the current view and search text.
    pub visible: Vec<usize>,
    pub list_state: ListState,
    pub view: View,
    pub favorites: HashSet<PathBuf>,
    /// Most recently played first.
    pub history: Vec<PathBuf>,
}

impl LibraryView {
    pub fn new(favorites: Vec<PathBuf>, history: Vec<PathBuf>) -> Self {
        Self {
            songs: vec![],
            visible: vec![],
            list_state: ListState::default(),
            view: View::Library,
            favorites: favorites.into_iter().collect(),
            history,
        }
    }

    pub fn path_of(&self, id: usize) -> PathBuf {
        self.songs[id].path.clone()
    }

    /// Replace the tracks (a new folder was loaded) and show the whole library.
    pub fn load(&mut self, songs: Vec<Song>) {
        self.songs = songs;
        self.view = View::Library;
        self.refilter("");
    }

    /// Recompute `visible` for the current view and search text.
    /// A query starting with `/` is a command, not a search, and filters nothing.
    pub fn refilter(&mut self, query: &str) {
        let q = if query.starts_with('/') {
            String::new()
        } else {
            query.to_lowercase()
        };
        let base: Vec<usize> = match self.view {
            View::Library | View::Settings => (0..self.songs.len()).collect(),
            View::Favorites => (0..self.songs.len())
                .filter(|&i| self.favorites.contains(&self.songs[i].path))
                .collect(),
            View::History => self
                .history
                .iter()
                .filter_map(|p| self.songs.iter().position(|s| &s.path == p))
                .collect(),
        };
        self.visible = base
            .into_iter()
            .filter(|&i| q.is_empty() || self.songs[i].title.to_lowercase().contains(&q))
            .collect();
        self.list_state.select(if self.visible.is_empty() {
            None
        } else {
            Some(0)
        });
        *self.list_state.offset_mut() = 0;
    }

    /// Switch view. Settings shows no list, so it leaves the list alone.
    pub fn set_view(&mut self, v: View, query: &str) {
        self.view = v;
        if v != View::Settings {
            self.refilter(query);
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len() as isize;
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        self.list_state
            .select(Some((cur + delta).rem_euclid(len) as usize));
    }

    pub fn select_first(&mut self) {
        if !self.visible.is_empty() {
            self.list_state.select(Some(0));
        }
    }

    pub fn select_last(&mut self) {
        if !self.visible.is_empty() {
            self.list_state.select(Some(self.visible.len() - 1));
        }
    }

    /// Highlight track `id` if it is currently visible.
    pub fn select_track(&mut self, id: usize) {
        if let Some(p) = self.visible.iter().position(|&i| i == id) {
            self.list_state.select(Some(p));
        }
    }

    /// The track under the highlight, if any.
    pub fn selected_id(&self) -> Option<usize> {
        self.list_state
            .selected()
            .and_then(|s| self.visible.get(s).copied())
    }

    pub fn toggle_favorite(&mut self, id: usize, query: &str) {
        let path = self.songs[id].path.clone();
        if !self.favorites.remove(&path) {
            self.favorites.insert(path);
        }
        if self.view == View::Favorites {
            self.refilter(query);
        }
    }

    /// Put `id` at the front of the play history (no duplicates, capped).
    pub fn record_played(&mut self, id: usize) {
        let path = self.songs[id].path.clone();
        self.history.retain(|p| p != &path);
        self.history.insert(0, path);
        self.history.truncate(HISTORY_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(name: &str) -> Song {
        Song {
            title: name.into(),
            ext: "MP3".into(),
            path: PathBuf::from(format!("/m/{name}.mp3")),
        }
    }

    fn lib() -> LibraryView {
        let mut l = LibraryView::new(vec![], vec![]);
        l.load(vec![song("alpha"), song("beta"), song("gamma")]);
        l
    }

    #[test]
    fn load_shows_everything_with_the_first_selected() {
        let l = lib();
        assert_eq!(l.visible, vec![0, 1, 2]);
        assert_eq!(l.list_state.selected(), Some(0));
    }

    #[test]
    fn search_filters_case_insensitively() {
        let mut l = lib();
        l.refilter("ETA");
        assert_eq!(l.visible, vec![1]);
    }

    #[test]
    fn a_slash_query_is_a_command_and_filters_nothing() {
        let mut l = lib();
        l.refilter("/fav");
        assert_eq!(l.visible, vec![0, 1, 2]);
    }

    #[test]
    fn no_match_clears_the_selection() {
        let mut l = lib();
        l.refilter("zzz");
        assert!(l.visible.is_empty());
        assert_eq!(l.list_state.selected(), None);
    }

    #[test]
    fn favorites_view_lists_only_starred_tracks_and_updates_on_unstar() {
        let mut l = lib();
        l.toggle_favorite(2, "");
        l.set_view(View::Favorites, "");
        assert_eq!(l.visible, vec![2]);
        l.toggle_favorite(2, "");
        assert!(l.visible.is_empty());
    }

    #[test]
    fn history_view_follows_play_order_and_skips_missing_tracks() {
        let mut l = lib();
        l.history = vec![
            PathBuf::from("/m/gamma.mp3"),
            PathBuf::from("/m/gone.mp3"),
            PathBuf::from("/m/alpha.mp3"),
        ];
        l.set_view(View::History, "");
        assert_eq!(l.visible, vec![2, 0]);
    }

    #[test]
    fn settings_view_leaves_the_list_alone() {
        let mut l = lib();
        l.refilter("beta");
        l.set_view(View::Settings, "beta");
        assert_eq!(l.visible, vec![1]);
    }

    #[test]
    fn selection_wraps_in_both_directions() {
        let mut l = lib();
        l.move_selection(-1);
        assert_eq!(l.list_state.selected(), Some(2));
        l.move_selection(1);
        assert_eq!(l.list_state.selected(), Some(0));
    }

    #[test]
    fn selected_id_maps_the_highlight_through_the_filter() {
        let mut l = lib();
        l.refilter("gamma");
        assert_eq!(l.selected_id(), Some(2));
    }

    #[test]
    fn select_track_ignores_hidden_tracks() {
        let mut l = lib();
        l.refilter("gamma");
        l.select_track(0);
        assert_eq!(l.selected_id(), Some(2));
    }

    #[test]
    fn record_played_dedupes_and_caps_history() {
        let mut l = lib();
        l.record_played(0);
        l.record_played(1);
        l.record_played(0);
        assert_eq!(
            l.history,
            vec![PathBuf::from("/m/alpha.mp3"), PathBuf::from("/m/beta.mp3")]
        );
        l.history = (0..HISTORY_LIMIT)
            .map(|i| PathBuf::from(format!("/x/{i}")))
            .collect();
        l.record_played(2);
        assert_eq!(l.history.len(), HISTORY_LIMIT);
        assert_eq!(l.history[0], PathBuf::from("/m/gamma.mp3"));
    }

    #[test]
    fn scan_keeps_only_audio_files_sorted_by_title() {
        let dir = std::env::temp_dir().join(format!("musicbox-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["b.mp3", "A.FLAC", "notes.txt"] {
            fs::write(dir.join(f), b"").unwrap();
        }
        let titles: Vec<String> = scan(&dir).unwrap().into_iter().map(|s| s.title).collect();
        assert_eq!(titles, vec!["A", "b"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
