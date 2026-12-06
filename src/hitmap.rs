//! Where things are on screen, as a pure value.
//!
//! Rendering fills a `HitMap` while it lays out the frame; mouse handling asks it
//! what a click landed on. Nothing here touches the terminal or the app state, so
//! click behaviour (priorities, scroll offsets, gauge fraction) is testable alone.

use ratatui::layout::Rect;

/// Everything a plain button press can ask the app to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    Search,
    ClearSearch,
    OpenCommands,
    Prev,
    PlayPause,
    Next,
    StarCurrent,
    FavoriteKey,
    CycleEqualizer,
    OpenEqPresets,
    ToggleLimiter,
    ToggleShuffle,
    CycleRepeat,
    VolDown,
    VolUp,
    NavLibrary,
    NavFavorites,
    NavHistory,
    NavSettings,
    NavFolder,
    HelpKey,
    QuitKey,
    BackToLibrary,
    SettingsTab(usize),
}

/// What a click landed on. Row indexes are absolute (scroll offset already added).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitTarget {
    Button(Click),
    CommandRow(usize),
    /// Fraction (0..=1) along the progress gauge.
    Gauge(f64),
    /// Row within the settings rows (not scrolled).
    SettingsRow(usize),
    ListRow(usize),
    EqPresetRow(usize),
    PickerRow(usize),
    PickerSelect,
}

#[derive(Default)]
pub struct HitMap {
    pub buttons: Vec<(Rect, Click)>,
    pub commands: Rect,
    pub commands_offset: usize,
    pub gauge: Rect,
    pub settings_rows: Rect,
    pub list: Rect,
    pub list_offset: usize,
    /// While the folder picker is open it takes every click.
    pub picker_open: bool,
    pub picker_list: Rect,
    pub picker_offset: usize,
    pub picker_select: Rect,
    /// While the EQ preset browser is open it takes clicks.
    pub eq_presets_open: bool,
    pub eq_presets_modal: Rect,
    pub eq_presets_list: Rect,
    pub eq_presets_offset: usize,
}

pub fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl HitMap {
    /// Resolve a click. Priority: picker (modal) > buttons > command rows >
    /// gauge > settings rows > track list.
    pub fn hit_test(&self, x: u16, y: u16) -> Option<HitTarget> {
        if self.picker_open {
            return if contains(self.picker_select, x, y) {
                Some(HitTarget::PickerSelect)
            } else if contains(self.picker_list, x, y) {
                Some(HitTarget::PickerRow(
                    self.picker_offset + (y - self.picker_list.y) as usize,
                ))
            } else {
                None
            };
        }
        if self.eq_presets_open {
            return if contains(self.eq_presets_list, x, y) {
                Some(HitTarget::EqPresetRow(
                    self.eq_presets_offset + (y - self.eq_presets_list.y) as usize,
                ))
            } else {
                None
            };
        }
        if let Some((_, c)) = self.buttons.iter().find(|(r, _)| contains(*r, x, y)) {
            return Some(HitTarget::Button(*c));
        }
        if contains(self.commands, x, y) {
            return Some(HitTarget::CommandRow(
                self.commands_offset + (y - self.commands.y) as usize,
            ));
        }
        if contains(self.gauge, x, y) {
            let frac = (x - self.gauge.x) as f64 / self.gauge.width.max(1) as f64;
            return Some(HitTarget::Gauge(frac));
        }
        if contains(self.settings_rows, x, y) {
            return Some(HitTarget::SettingsRow((y - self.settings_rows.y) as usize));
        }
        if contains(self.list, x, y) {
            return Some(HitTarget::ListRow(
                self.list_offset + (y - self.list.y) as usize,
            ));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn buttons_win_over_the_list_underneath() {
        let map = HitMap {
            buttons: vec![(r(10, 5, 4, 1), Click::Next)],
            list: r(0, 0, 40, 20),
            ..Default::default()
        };
        assert_eq!(map.hit_test(11, 5), Some(HitTarget::Button(Click::Next)));
        assert_eq!(map.hit_test(11, 6), Some(HitTarget::ListRow(6)));
    }

    #[test]
    fn earlier_buttons_win_when_regions_overlap() {
        let map = HitMap {
            buttons: vec![
                (r(30, 1, 8, 1), Click::ClearSearch),
                (r(0, 1, 40, 1), Click::Search),
            ],
            ..Default::default()
        };
        assert_eq!(
            map.hit_test(31, 1),
            Some(HitTarget::Button(Click::ClearSearch))
        );
        assert_eq!(map.hit_test(5, 1), Some(HitTarget::Button(Click::Search)));
    }

    #[test]
    fn list_rows_include_the_scroll_offset() {
        let map = HitMap {
            list: r(2, 10, 30, 5),
            list_offset: 7,
            ..Default::default()
        };
        assert_eq!(map.hit_test(3, 10), Some(HitTarget::ListRow(7)));
        assert_eq!(map.hit_test(3, 13), Some(HitTarget::ListRow(10)));
    }

    #[test]
    fn command_rows_include_the_scroll_offset() {
        let map = HitMap {
            commands: r(0, 4, 30, 6),
            commands_offset: 2,
            ..Default::default()
        };
        assert_eq!(map.hit_test(1, 6), Some(HitTarget::CommandRow(4)));
    }

    #[test]
    fn gauge_reports_the_fraction_clicked() {
        let map = HitMap {
            gauge: r(10, 20, 40, 1),
            ..Default::default()
        };
        assert_eq!(map.hit_test(10, 20), Some(HitTarget::Gauge(0.0)));
        assert_eq!(map.hit_test(30, 20), Some(HitTarget::Gauge(0.5)));
    }

    #[test]
    fn settings_rows_are_relative_to_the_panel() {
        let map = HitMap {
            settings_rows: r(3, 12, 30, 4),
            ..Default::default()
        };
        assert_eq!(map.hit_test(5, 14), Some(HitTarget::SettingsRow(2)));
    }

    #[test]
    fn open_picker_takes_every_click() {
        let map = HitMap {
            picker_open: true,
            picker_list: r(10, 5, 30, 8),
            picker_offset: 3,
            picker_select: r(20, 14, 20, 1),
            buttons: vec![(r(0, 0, 80, 24), Click::QuitKey)],
            list: r(0, 0, 80, 24),
            ..Default::default()
        };
        assert_eq!(map.hit_test(12, 6), Some(HitTarget::PickerRow(4)));
        assert_eq!(map.hit_test(25, 14), Some(HitTarget::PickerSelect));
        // Behind the modal: nothing.
        assert_eq!(map.hit_test(1, 1), None);
    }

    #[test]
    fn clicks_outside_every_region_hit_nothing() {
        let map = HitMap {
            list: r(5, 5, 10, 3),
            ..Default::default()
        };
        assert_eq!(map.hit_test(0, 0), None);
        assert_eq!(map.hit_test(15, 5), None); // x is exclusive at the right edge
        assert_eq!(map.hit_test(5, 8), None); // y is exclusive at the bottom edge
    }
}
