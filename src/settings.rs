//! The settings screen: which tab and row are selected, and what activating a row means.

/// What the app should do when a setting row is activated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingAction {
    CycleRepeat,
    ToggleShuffle,
    /// Volume change (+0.05 / -0.05).
    Volume(f32),
    /// Next (+1) or previous (-1) language.
    Language(isize),
    CycleTheme,
    CycleEqualizer,
    ToggleLimiter,
    /// Preamp change in dB (+1.0 / -1.0).
    EqPreamp(f32),
    OpenFolder,
    ClearHistory,
    ClearFavorites,
}

#[derive(Default)]
pub struct SettingsPanel {
    pub tab: usize,
    pub row: usize,
}

impl SettingsPanel {
    pub fn row_count(&self) -> usize {
        if self.tab == 0 {
            8
        } else {
            3
        }
    }

    pub fn reset_row(&mut self) {
        self.row = 0;
    }

    pub fn set_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.row = 0;
    }

    pub fn toggle_tab(&mut self) {
        self.set_tab(1 - self.tab);
    }

    pub fn next_row(&mut self) {
        self.row = (self.row + 1) % self.row_count();
    }

    pub fn prev_row(&mut self) {
        let n = self.row_count();
        self.row = (self.row + n - 1) % n;
    }

    /// Select `row` if it exists. Returns whether it did.
    pub fn select_row(&mut self, row: usize) -> bool {
        if row < self.row_count() {
            self.row = row;
            true
        } else {
            false
        }
    }

    /// What the selected row does. `direction` is +1 (next/increase) or -1 (previous/decrease).
    pub fn action(&self, direction: isize) -> Option<SettingAction> {
        let step = if direction < 0 { -1 } else { 1 };
        match (self.tab, self.row) {
            (0, 0) => Some(SettingAction::CycleRepeat),
            (0, 1) => Some(SettingAction::ToggleShuffle),
            (0, 2) => Some(SettingAction::Volume(0.05 * step as f32)),
            (0, 3) => Some(SettingAction::Language(step)),
            (0, 4) => Some(SettingAction::CycleTheme),
            (0, 5) => Some(SettingAction::CycleEqualizer),
            (0, 6) => Some(SettingAction::ToggleLimiter),
            (0, 7) => Some(SettingAction::EqPreamp(step as f32)),
            (1, 0) => Some(SettingAction::OpenFolder),
            (1, 1) => Some(SettingAction::ClearHistory),
            (1, 2) => Some(SettingAction::ClearFavorites),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_tab_has_eight_rows_and_library_tab_three() {
        let mut s = SettingsPanel::default();
        assert_eq!(s.row_count(), 8);
        s.set_tab(1);
        assert_eq!(s.row_count(), 3);
    }

    #[test]
    fn switching_tab_resets_the_row() {
        let mut s = SettingsPanel {
            row: 3,
            ..SettingsPanel::default()
        };
        s.toggle_tab();
        assert_eq!((s.tab, s.row), (1, 0));
        s.toggle_tab();
        assert_eq!((s.tab, s.row), (0, 0));
    }

    #[test]
    fn rows_wrap() {
        let mut s = SettingsPanel::default();
        s.prev_row();
        assert_eq!(s.row, 7);
        s.next_row();
        assert_eq!(s.row, 0);
    }

    #[test]
    fn select_row_rejects_rows_that_do_not_exist() {
        let mut s = SettingsPanel::default();
        s.set_tab(1);
        assert!(s.select_row(2));
        assert!(!s.select_row(3));
        assert_eq!(s.row, 2);
    }

    #[test]
    fn every_row_maps_to_an_action() {
        let mut s = SettingsPanel::default();
        let want = [
            SettingAction::CycleRepeat,
            SettingAction::ToggleShuffle,
            SettingAction::Volume(0.05),
            SettingAction::Language(1),
            SettingAction::CycleTheme,
            SettingAction::CycleEqualizer,
            SettingAction::ToggleLimiter,
            SettingAction::EqPreamp(1.0),
        ];
        for (row, a) in want.into_iter().enumerate() {
            s.row = row;
            assert_eq!(s.action(1), Some(a));
        }
        s.set_tab(1);
        for (row, a) in [
            SettingAction::OpenFolder,
            SettingAction::ClearHistory,
            SettingAction::ClearFavorites,
        ]
        .into_iter()
        .enumerate()
        {
            s.row = row;
            assert_eq!(s.action(1), Some(a));
        }
    }

    #[test]
    fn direction_flips_volume_and_language() {
        let mut s = SettingsPanel {
            row: 2,
            ..SettingsPanel::default()
        };
        assert_eq!(s.action(-1), Some(SettingAction::Volume(-0.05)));
        s.row = 3;
        assert_eq!(s.action(-1), Some(SettingAction::Language(-1)));
    }
}
