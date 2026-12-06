//! Playback policy: what plays next, repeat, shuffle, skip-back, auto-advance.
//!
//! Tracks are identified by an opaque `usize` id (the caller's index into its
//! track list). The caller supplies the ids currently on screen (`visible`) and
//! a way to turn an id into a path, so this module owns no library state.

use crate::audio::AudioBackend;
use std::{path::PathBuf, time::Duration};

const RESTART_AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }
}

/// What a navigation call did, so the caller can sync its selection and notices.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Track `id` is now playing.
    Played(usize),
    /// Track `id` could not be played; the reason is attached.
    Failed(usize, String),
    /// The current track was rewound instead of changing track.
    Restarted,
    /// Playback ended (repeat is off and the list is exhausted).
    Stopped,
    /// Nothing to do (empty list).
    Idle,
}

pub struct Playback {
    backend: Box<dyn AudioBackend>,
    current: Option<usize>,
    total: Option<Duration>,
    skip_back: Vec<usize>,
    volume: f32,
    pub repeat: Repeat,
    pub shuffle: bool,
    rng: u64,
}

impl Playback {
    pub fn new(
        mut backend: Box<dyn AudioBackend>,
        volume: f32,
        repeat: Repeat,
        shuffle: bool,
        seed: u64,
    ) -> Self {
        backend.set_volume(volume);
        Self {
            backend,
            current: None,
            total: None,
            skip_back: vec![],
            volume,
            repeat,
            shuffle,
            rng: seed | 1,
        }
    }

    // ───── read side ─────

    pub fn current(&self) -> Option<usize> {
        self.current
    }
    pub fn total(&self) -> Option<Duration> {
        self.total
    }
    pub fn position(&self) -> Duration {
        self.backend.position()
    }
    pub fn is_paused(&self) -> bool {
        self.backend.is_paused()
    }
    pub fn volume(&self) -> f32 {
        self.volume
    }
    pub fn spectrum(&self) -> [f32; 10] {
        self.backend.spectrum()
    }

    // ───── commands ─────

    /// Play `id`, remembering the track it replaces for "previous".
    pub fn start(&mut self, id: usize, path_of: &dyn Fn(usize) -> PathBuf) -> Step {
        if let Some(cur) = self.current {
            if cur != id {
                self.skip_back.push(cur);
            }
        }
        self.load(id, path_of)
    }

    pub fn next(
        &mut self,
        auto: bool,
        visible: &[usize],
        path_of: &dyn Fn(usize) -> PathBuf,
    ) -> Step {
        if visible.is_empty() {
            return Step::Idle;
        }
        let len = visible.len();
        let pos = self
            .current
            .and_then(|c| visible.iter().position(|&i| i == c));
        if auto && self.repeat == Repeat::One {
            if let Some(p) = pos {
                return self.start(visible[p], path_of);
            }
        }
        let target = if self.shuffle && len > 1 {
            let mut t = self.rand(len);
            while Some(t) == pos {
                t = self.rand(len);
            }
            Some(t)
        } else {
            match pos {
                Some(p) if p + 1 < len => Some(p + 1),
                Some(_) if auto && self.repeat == Repeat::Off => None,
                _ => Some(0),
            }
        };
        match target {
            Some(t) => self.start(visible[t], path_of),
            None => {
                self.stop();
                Step::Stopped
            }
        }
    }

    pub fn prev(&mut self, visible: &[usize], path_of: &dyn Fn(usize) -> PathBuf) -> Step {
        if self.current.is_some() && self.backend.position() > RESTART_AFTER {
            self.backend.seek(Duration::ZERO);
            return Step::Restarted;
        }
        if let Some(id) = self.skip_back.pop() {
            return self.load(id, path_of);
        }
        if visible.is_empty() {
            return Step::Idle;
        }
        let len = visible.len() as isize;
        let pos = self
            .current
            .and_then(|c| visible.iter().position(|&i| i == c))
            .unwrap_or(0) as isize;
        let t = (pos - 1).rem_euclid(len) as usize;
        self.load(visible[t], path_of)
    }

    /// Auto-advance: call regularly; moves on when the track has finished.
    pub fn tick(&mut self, visible: &[usize], path_of: &dyn Fn(usize) -> PathBuf) -> Option<Step> {
        if self.current.is_some() && self.backend.is_finished() {
            Some(self.next(true, visible, path_of))
        } else {
            None
        }
    }

    pub fn stop(&mut self) {
        self.backend.stop();
        self.current = None;
        self.total = None;
    }

    /// Pause/resume. Returns false when nothing is loaded (caller may start a track).
    pub fn toggle_pause(&mut self) -> bool {
        if self.current.is_none() {
            return false;
        }
        if self.backend.is_paused() {
            self.backend.resume();
        } else {
            self.backend.pause();
        }
        true
    }

    pub fn set_equalizer(&mut self, preset: Option<&crate::eq::EqPreset>) {
        self.backend.set_equalizer(preset);
    }

    pub fn set_equalizer_preset(&mut self, preset: Option<&crate::eq::DecodedPreset>) {
        self.backend.set_equalizer_preset(preset);
    }

    pub fn set_eq_preamp_db(&mut self, preamp_db: Option<f32>) {
        self.backend.set_eq_preamp_db(preamp_db);
    }

    pub fn set_eq_headroom_db(&mut self, headroom_db: Option<f32>) {
        self.backend.set_eq_headroom_db(headroom_db);
    }

    pub fn set_eq_limiter(&mut self, enabled: bool) {
        self.backend.set_eq_limiter(enabled);
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.backend.set_volume(self.volume);
    }

    pub fn change_volume(&mut self, delta: f32) {
        self.set_volume(self.volume + delta);
    }

    pub fn seek_by(&mut self, secs: i64) {
        if self.current.is_none() {
            return;
        }
        let pos = self.backend.position().as_secs() as i64 + secs;
        self.backend.seek(Duration::from_secs(pos.max(0) as u64));
    }

    pub fn seek_fraction(&mut self, frac: f64) {
        if let Some(t) = self.total {
            self.backend.seek(t.mul_f64(frac.clamp(0.0, 1.0)));
        }
    }

    /// Restore `id` in a paused state at `position` without modifying `skip_back`.
    pub fn restore_paused(
        &mut self,
        id: usize,
        position: Duration,
        path_of: &dyn Fn(usize) -> PathBuf,
    ) -> Step {
        let res = self.backend.load_paused(&path_of(id), position);
        self.finish_load(id, res)
    }

    /// Forget the skip-back stack (a new library was loaded).
    pub fn clear_skip_back(&mut self) {
        self.skip_back.clear();
    }

    // ───── internals ─────

    fn finish_load(&mut self, id: usize, res: Result<Option<Duration>, String>) -> Step {
        match res {
            Ok(total) => {
                self.current = Some(id);
                self.total = total;
                Step::Played(id)
            }
            Err(e) => Step::Failed(id, e),
        }
    }

    fn load(&mut self, id: usize, path_of: &dyn Fn(usize) -> PathBuf) -> Step {
        let res = self.backend.load(&path_of(id));
        self.finish_load(id, res)
    }

    fn rand(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::fake::FakeAudio;

    fn path_of(id: usize) -> PathBuf {
        PathBuf::from(format!("t{id}"))
    }

    fn pb(repeat: Repeat, shuffle: bool) -> Playback {
        Playback::new(Box::new(FakeAudio::default()), 1.0, repeat, shuffle, 42)
    }

    const ALL: [usize; 3] = [0, 1, 2];

    #[test]
    fn next_walks_and_wraps_with_repeat_all() {
        let mut p = pb(Repeat::All, false);
        assert_eq!(p.start(1, &path_of), Step::Played(1));
        assert_eq!(p.next(true, &ALL, &path_of), Step::Played(2));
        assert_eq!(p.next(true, &ALL, &path_of), Step::Played(0));
    }

    #[test]
    fn auto_advance_stops_at_end_with_repeat_off() {
        let mut p = pb(Repeat::Off, false);
        p.start(2, &path_of);
        assert_eq!(p.next(true, &ALL, &path_of), Step::Stopped);
        assert_eq!(p.current(), None);
    }

    #[test]
    fn manual_next_wraps_even_with_repeat_off() {
        let mut p = pb(Repeat::Off, false);
        p.start(2, &path_of);
        assert_eq!(p.next(false, &ALL, &path_of), Step::Played(0));
    }

    #[test]
    fn repeat_one_replays_current_on_auto_only() {
        let mut p = pb(Repeat::One, false);
        p.start(1, &path_of);
        assert_eq!(p.next(true, &ALL, &path_of), Step::Played(1));
        assert_eq!(p.next(false, &ALL, &path_of), Step::Played(2));
    }

    #[test]
    fn shuffle_never_repeats_the_current_track() {
        let mut p = pb(Repeat::All, true);
        p.start(0, &path_of);
        for _ in 0..50 {
            let before = p.current();
            let Step::Played(id) = p.next(false, &ALL, &path_of) else {
                panic!()
            };
            assert_ne!(Some(id), before);
        }
    }

    #[test]
    fn prev_restarts_after_three_seconds() {
        let mut p = pb(Repeat::All, false);
        p.start(1, &path_of);
        p.backend.seek(Duration::from_secs(4));
        assert_eq!(p.prev(&ALL, &path_of), Step::Restarted);
        assert_eq!(p.position(), Duration::ZERO);
        assert_eq!(p.current(), Some(1));
    }

    #[test]
    fn prev_returns_to_previously_played_track() {
        let mut p = pb(Repeat::All, false);
        p.start(2, &path_of);
        p.start(0, &path_of);
        assert_eq!(p.prev(&ALL, &path_of), Step::Played(2));
    }

    #[test]
    fn prev_without_history_goes_up_the_list() {
        let mut p = pb(Repeat::All, false);
        p.start(1, &path_of);
        p.skip_back.clear();
        assert_eq!(p.prev(&ALL, &path_of), Step::Played(0));
        p.skip_back.clear();
        assert_eq!(p.prev(&ALL, &path_of), Step::Played(2));
    }

    #[test]
    fn tick_advances_only_when_finished() {
        let mut p = pb(Repeat::All, false);
        p.start(0, &path_of);
        assert_eq!(p.tick(&ALL, &path_of), None);
        // Finish the track through the controller's own backend.
        p.backend = {
            Box::new(FakeAudio {
                finished: true,
                ..FakeAudio::default()
            })
        };
        assert_eq!(p.tick(&ALL, &path_of), Some(Step::Played(1)));
    }

    #[test]
    fn failed_load_keeps_the_current_track() {
        let mut p = Playback::new(
            Box::new(FakeAudio {
                broken: vec![path_of(1)],
                ..Default::default()
            }),
            1.0,
            Repeat::All,
            false,
            1,
        );
        p.start(0, &path_of);
        assert!(matches!(p.start(1, &path_of), Step::Failed(1, _)));
        assert_eq!(p.current(), Some(0));
    }

    #[test]
    fn toggle_pause_reports_nothing_loaded() {
        let mut p = pb(Repeat::All, false);
        assert!(!p.toggle_pause());
        p.start(0, &path_of);
        assert!(p.toggle_pause());
        assert!(p.is_paused());
        assert!(p.toggle_pause());
        assert!(!p.is_paused());
    }

    #[test]
    fn volume_is_clamped_and_forwarded() {
        let mut p = pb(Repeat::All, false);
        p.change_volume(5.0);
        assert_eq!(p.volume(), 1.0);
        p.change_volume(-5.0);
        assert_eq!(p.volume(), 0.0);
    }

    #[test]
    fn empty_list_is_idle() {
        let mut p = pb(Repeat::All, false);
        assert_eq!(p.next(false, &[], &path_of), Step::Idle);
    }

    #[test]
    fn restore_paused_loads_at_clamped_position_without_skip_back() {
        let mut p = Playback::new(
            Box::new(FakeAudio {
                total: Some(Duration::from_secs(120)),
                ..Default::default()
            }),
            1.0,
            Repeat::All,
            false,
            1,
        );
        assert_eq!(
            p.restore_paused(2, Duration::from_secs(45), &path_of),
            Step::Played(2)
        );
        assert_eq!(p.current(), Some(2));
        assert!(p.is_paused());
        assert_eq!(p.position(), Duration::from_secs(45));
        assert!(p.skip_back.is_empty());

        // Past-end saved position clamps 1 second before total duration.
        assert_eq!(
            p.restore_paused(1, Duration::from_secs(150), &path_of),
            Step::Played(1)
        );
        assert_eq!(p.position(), Duration::from_secs(119));
        assert!(p.is_paused());
    }
}
