//! The folder picker: browse directories and choose one as the music folder.

use crate::{library::is_audio, DOUBLE_CLICK};
use ratatui::{crossterm::event::KeyCode, widgets::ListState};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

/// What a key or click did to the picker, beyond moving around inside it.
#[derive(Debug, PartialEq)]
pub enum PickerOutcome {
    None,
    /// Use this folder as the music folder.
    Choose(PathBuf),
    Cancel,
}

pub struct Picker {
    pub cwd: PathBuf,
    /// Sub-folders of `cwd`, with a leading ".." entry when there is a parent.
    pub entries: Vec<(String, PathBuf)>,
    pub state: ListState,
    pub show_hidden: bool,
    /// Audio files directly inside `cwd`.
    pub audio_count: usize,
    last_click: Option<(Instant, usize)>,
}

impl Picker {
    pub fn new(start: PathBuf) -> Self {
        let mut p = Picker {
            cwd: start,
            entries: vec![],
            state: ListState::default(),
            show_hidden: false,
            audio_count: 0,
            last_click: None,
        };
        p.reload();
        p
    }

    fn reload(&mut self) {
        let mut dirs: Vec<(String, PathBuf)> = vec![];
        let mut audio = 0;
        if let Ok(rd) = fs::read_dir(&self.cwd) {
            for e in rd.filter_map(|e| e.ok()) {
                let path = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                if path.is_dir() {
                    if self.show_hidden || !name.starts_with('.') {
                        dirs.push((name, path));
                    }
                } else if is_audio(&path) {
                    audio += 1;
                }
            }
        }
        dirs.sort_by_key(|(n, _)| n.to_lowercase());
        self.entries.clear();
        if let Some(parent) = self.cwd.parent() {
            self.entries.push(("..".into(), parent.to_path_buf()));
        }
        self.entries.extend(dirs);
        self.audio_count = audio;
        self.state.select(Some(0));
        *self.state.offset_mut() = 0;
    }

    fn enter(&mut self, path: PathBuf) {
        self.cwd = path;
        self.reload();
    }

    fn up(&mut self) {
        if let Some(parent) = self.cwd.parent() {
            let from = self.cwd.clone();
            self.cwd = parent.to_path_buf();
            self.reload();
            if let Some(i) = self.entries.iter().position(|(_, p)| *p == from) {
                self.state.select(Some(i));
            }
        }
    }

    fn enter_selected(&mut self) {
        if let Some(i) = self.state.selected() {
            if let Some((name, path)) = self.entries.get(i).cloned() {
                if name == ".." {
                    self.up();
                } else {
                    self.enter(path);
                }
            }
        }
    }

    pub fn move_sel(&mut self, d: isize) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len() as isize;
        let cur = self.state.selected().unwrap_or(0) as isize;
        self.state.select(Some((cur + d).rem_euclid(len) as usize));
    }

    pub fn on_key(&mut self, code: KeyCode, home: &Path) -> PickerOutcome {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => return PickerOutcome::Cancel,
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::PageDown => self.move_sel(10),
            KeyCode::PageUp => self.move_sel(-10),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.enter_selected(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => self.up(),
            KeyCode::Char('~') => self.enter(home.to_path_buf()),
            KeyCode::Char('.') => {
                self.show_hidden = !self.show_hidden;
                self.reload();
            }
            KeyCode::Char(' ') | KeyCode::Char('c') => {
                return PickerOutcome::Choose(self.cwd.clone())
            }
            _ => {}
        }
        PickerOutcome::None
    }

    /// A click on entry `pos`: select it; a quick second click opens it.
    pub fn click_row(&mut self, pos: usize) {
        if pos >= self.entries.len() {
            return;
        }
        self.state.select(Some(pos));
        let dbl = self
            .last_click
            .is_some_and(|(t, i)| i == pos && t.elapsed() < DOUBLE_CLICK);
        if dbl {
            self.enter_selected();
            self.last_click = None;
        } else {
            self.last_click = Some((Instant::now(), pos));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("musicbox-picker-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("Beta")).unwrap();
            fs::create_dir_all(root.join("alpha")).unwrap();
            fs::create_dir_all(root.join(".hidden")).unwrap();
            fs::write(root.join("song.mp3"), b"").unwrap();
            fs::write(root.join("readme.txt"), b"").unwrap();
            Tree(root)
        }
        fn names(p: &Picker) -> Vec<&str> {
            p.entries.iter().map(|(n, _)| n.as_str()).collect()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lists_parent_then_visible_folders_sorted_ignoring_case() {
        let t = Tree::new("list");
        let p = Picker::new(t.0.clone());
        assert_eq!(Tree::names(&p), vec!["..", "alpha", "Beta"]);
        assert_eq!(p.audio_count, 1);
    }

    #[test]
    fn dot_toggles_hidden_folders() {
        let t = Tree::new("hidden");
        let mut p = Picker::new(t.0.clone());
        p.on_key(KeyCode::Char('.'), Path::new("/"));
        assert!(Tree::names(&p).contains(&".hidden"));
        p.on_key(KeyCode::Char('.'), Path::new("/"));
        assert!(!Tree::names(&p).contains(&".hidden"));
    }

    #[test]
    fn enter_descends_and_left_returns_with_the_folder_highlighted() {
        let t = Tree::new("nav");
        let mut p = Picker::new(t.0.clone());
        p.state.select(Some(1)); // alpha
        p.on_key(KeyCode::Enter, Path::new("/"));
        assert_eq!(p.cwd, t.0.join("alpha"));
        p.on_key(KeyCode::Left, Path::new("/"));
        assert_eq!(p.cwd, t.0);
        assert_eq!(p.entries[p.state.selected().unwrap()].0, "alpha");
    }

    #[test]
    fn space_chooses_the_current_folder_and_escape_cancels() {
        let t = Tree::new("choose");
        let mut p = Picker::new(t.0.clone());
        assert_eq!(
            p.on_key(KeyCode::Char(' '), Path::new("/")),
            PickerOutcome::Choose(t.0.clone())
        );
        assert_eq!(
            p.on_key(KeyCode::Esc, Path::new("/")),
            PickerOutcome::Cancel
        );
        assert_eq!(
            p.on_key(KeyCode::Char('x'), Path::new("/")),
            PickerOutcome::None
        );
    }

    #[test]
    fn tilde_jumps_to_the_given_home() {
        let t = Tree::new("home");
        let mut p = Picker::new(t.0.join("alpha"));
        p.on_key(KeyCode::Char('~'), &t.0);
        assert_eq!(p.cwd, t.0);
    }

    #[test]
    fn clicking_selects_and_a_double_click_opens() {
        let t = Tree::new("click");
        let mut p = Picker::new(t.0.clone());
        p.click_row(1);
        assert_eq!(p.state.selected(), Some(1));
        assert_eq!(p.cwd, t.0);
        p.click_row(1);
        assert_eq!(p.cwd, t.0.join("alpha"));
    }

    #[test]
    fn clicking_past_the_last_entry_does_nothing() {
        let t = Tree::new("past");
        let mut p = Picker::new(t.0.clone());
        p.click_row(99);
        assert_eq!(p.state.selected(), Some(0));
    }

    #[test]
    fn selection_wraps() {
        let t = Tree::new("wrap");
        let mut p = Picker::new(t.0.clone());
        p.move_sel(-1);
        assert_eq!(p.state.selected(), Some(p.entries.len() - 1));
    }
}
