//! The slash-command palette: which commands match what was typed, and which is highlighted.

use crate::{i18n::Strings, AMBER, TEAL};
use ratatui::{style::Color, widgets::ListState};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Settings,
    Favorites,
    History,
    Library,
    Folder,
    Clear,
    Help,
}

pub struct CmdItem {
    pub tag: fn(&Strings) -> &'static str,
    pub name: &'static str,
    pub desc: fn(&Strings) -> &'static str,
    pub cmd: Cmd,
    pub color: Color,
}

pub const COMMANDS: &[CmdItem] = &[
    CmdItem {
        tag: |s| s.tag_settings,
        name: "settings",
        desc: |s| s.cmd_settings,
        cmd: Cmd::Settings,
        color: TEAL,
    },
    CmdItem {
        tag: |s| s.tag_favorites,
        name: "favorites",
        desc: |s| s.cmd_favorites,
        cmd: Cmd::Favorites,
        color: AMBER,
    },
    CmdItem {
        tag: |s| s.tag_history,
        name: "history",
        desc: |s| s.cmd_history,
        cmd: Cmd::History,
        color: TEAL,
    },
    CmdItem {
        tag: |s| s.tag_cmd,
        name: "library",
        desc: |s| s.cmd_library,
        cmd: Cmd::Library,
        color: TEAL,
    },
    CmdItem {
        tag: |s| s.tag_cmd,
        name: "folder",
        desc: |s| s.cmd_folder,
        cmd: Cmd::Folder,
        color: TEAL,
    },
    CmdItem {
        tag: |s| s.tag_cmd,
        name: "clear",
        desc: |s| s.cmd_clear,
        cmd: Cmd::Clear,
        color: TEAL,
    },
    CmdItem {
        tag: |s| s.tag_cmd,
        name: "help",
        desc: |s| s.cmd_help,
        cmd: Cmd::Help,
        color: TEAL,
    },
];

pub struct CommandPalette {
    pub state: ListState,
}

impl CommandPalette {
    pub fn new() -> Self {
        let mut state = ListState::default();
        state.select(Some(0));
        Self { state }
    }

    /// Highlight the first command (the text typed changed, or the palette just opened).
    pub fn reset(&mut self) {
        self.state.select(Some(0));
    }

    /// Commands whose name, or description in the current language, contain the text
    /// after the leading `/`.
    pub fn matching(&self, query: &str, s: &Strings) -> Vec<&'static CmdItem> {
        let q = query.trim_start_matches('/').to_lowercase();
        COMMANDS
            .iter()
            .filter(|c| {
                q.is_empty() || c.name.contains(&q) || (c.desc)(s).to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn step(&mut self, delta: isize, query: &str, s: &Strings) {
        let len = self.matching(query, s).len() as isize;
        if len == 0 {
            self.state.select(None);
            return;
        }
        let cur = self.state.selected().unwrap_or(0) as isize;
        self.state
            .select(Some((cur + delta).rem_euclid(len) as usize));
    }

    /// The highlighted command, if it is still among the matches.
    pub fn highlighted(&self, query: &str, s: &Strings) -> Option<Cmd> {
        let sel = self.state.selected()?;
        self.matching(query, s).get(sel).map(|c| c.cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, FR};

    fn names(p: &CommandPalette, q: &str, s: &Strings) -> Vec<&'static str> {
        p.matching(q, s).iter().map(|c| c.name).collect()
    }

    #[test]
    fn bare_slash_lists_every_command() {
        let p = CommandPalette::new();
        assert_eq!(p.matching("/", &EN).len(), COMMANDS.len());
    }

    #[test]
    fn matches_by_name() {
        let p = CommandPalette::new();
        assert_eq!(names(&p, "/fav", &EN), vec!["favorites"]);
    }

    #[test]
    fn matches_by_description_in_the_current_language() {
        let p = CommandPalette::new();
        assert!(names(&p, "/favoris", &FR).contains(&"favorites"));
        assert!(!names(&p, "/favoris", &EN).contains(&"favorites"));
    }

    #[test]
    fn stepping_wraps_and_respects_the_filter() {
        let mut p = CommandPalette::new();
        p.step(-1, "/", &EN);
        assert_eq!(p.state.selected(), Some(COMMANDS.len() - 1));
        p.step(1, "/", &EN);
        assert_eq!(p.state.selected(), Some(0));
    }

    #[test]
    fn no_match_clears_the_highlight() {
        let mut p = CommandPalette::new();
        p.step(1, "/zzzz", &EN);
        assert_eq!(p.state.selected(), None);
        assert_eq!(p.highlighted("/zzzz", &EN), None);
    }

    #[test]
    fn highlighted_follows_the_filter() {
        let p = CommandPalette::new();
        assert_eq!(p.highlighted("/help", &EN), Some(Cmd::Help));
    }
}
