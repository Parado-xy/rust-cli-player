//! Playback policy: what plays next, repeat, shuffle, skip-back, auto-advance.
//!
//! Tracks are identified by an opaque `usize` id (the caller's index into its
//! track list). The caller supplies the ids currently on screen (`visible`) and
//! a way to turn an id into a path, so this module owns no library state.

use crate::audio::AudioBackend;
use std::{collections::HashSet, path::PathBuf, time::Duration};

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
    shuffle_queue: Vec<usize>,
    shuffle_seen: HashSet<usize>,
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
            shuffle_queue: vec![],
            shuffle_seen: HashSet::new(),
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
    pub fn shuffle_remaining(&self) -> usize {
        self.shuffle_queue.len()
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
        if self.shuffle && len > 1 {
            if let Some(c) = self.current {
                self.shuffle_seen.insert(c);
            }
            let unseen: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|id| !self.shuffle_seen.contains(id))
                .collect();
            let unseen_set: HashSet<usize> = unseen.iter().copied().collect();
            self.shuffle_queue.retain(|id| unseen_set.contains(id));

            let mut queued_set: HashSet<usize> = self.shuffle_queue.iter().copied().collect();
            let mut added = false;
            for id in unseen {
                if queued_set.insert(id) {
                    self.shuffle_queue.push(id);
                    added = true;
                }
            }
            if added {
                let mut q = std::mem::take(&mut self.shuffle_queue);
                self.shuffle_vec(&mut q);
                self.shuffle_queue = q;
            }

            if self.shuffle_queue.is_empty() {
                if auto && self.repeat == Repeat::Off {
                    self.stop();
                    return Step::Stopped;
                }
                self.shuffle_seen.retain(|id| !visible.contains(id));
                if let Some(c) = self.current {
                    self.shuffle_seen.insert(c);
                }
                let mut q: Vec<usize> = visible
                    .iter()
                    .copied()
                    .filter(|&id| Some(id) != self.current)
                    .collect();
                self.shuffle_vec(&mut q);
                self.shuffle_queue = q;
            }

            let next_id = self
                .shuffle_queue
                .pop()
                .expect("shuffle queue is non-empty when visible has > 1 tracks");
            return self.start(next_id, path_of);
        }

        let target = match pos {
            Some(p) if p + 1 < len => Some(p + 1),
            Some(_) if auto && self.repeat == Repeat::Off => None,
            _ => Some(0),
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
        self.shuffle_queue.clear();
        self.shuffle_seen.clear();
    }

    // ───── internals ─────

    fn finish_load(&mut self, id: usize, res: Result<Option<Duration>, String>) -> Step {
        match res {
            Ok(total) => {
                self.current = Some(id);
                self.total = total;
                self.shuffle_seen.insert(id);
                self.shuffle_queue.retain(|&x| x != id);
                Step::Played(id)
            }
            Err(e) => {
                self.shuffle_queue.retain(|&x| x != id);
                Step::Failed(id, e)
            }
        }
    }

    fn load(&mut self, id: usize, path_of: &dyn Fn(usize) -> PathBuf) -> Step {
        let res = self.backend.load(&path_of(id));
        self.finish_load(id, res)
    }

    fn shuffle_vec(&mut self, items: &mut [usize]) {
        for i in (1..items.len()).rev() {
            let j = self.rand(i + 1);
            items.swap(i, j);
        }
    }

    fn rand(&mut self, n: usize) -> usize {
        assert!(n > 0, "rand bound must be positive");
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
    fn shuffle_plays_entire_list_once_before_repeating() {
        let visible: Vec<usize> = (0..12).collect();
        let mut p = pb(Repeat::All, true);
        assert_eq!(p.start(5, &path_of), Step::Played(5));

        let mut cycle1 = Vec::new();
        for _ in 0..11 {
            let Step::Played(id) = p.next(true, &visible, &path_of) else {
                panic!("expected track to play");
            };
            cycle1.push(id);
        }
        assert_eq!(p.shuffle_remaining(), 0);
        let cycle1_unique: HashSet<usize> = cycle1.iter().copied().collect();
        assert_eq!(cycle1_unique.len(), 11);
        assert!(!cycle1_unique.contains(&5));
        let mut full_cycle1 = cycle1_unique.clone();
        full_cycle1.insert(5);
        assert_eq!(full_cycle1, visible.iter().copied().collect());

        let last_of_cycle_1 = *cycle1.last().unwrap();
        let mut cycle2 = Vec::new();
        for _ in 0..11 {
            let Step::Played(id) = p.next(true, &visible, &path_of) else {
                panic!("expected track to play in second cycle");
            };
            cycle2.push(id);
        }
        let first_of_cycle_2 = cycle2[0];
        assert_ne!(last_of_cycle_1, first_of_cycle_2);
        let cycle2_unique: HashSet<usize> = cycle2.iter().copied().collect();
        assert_eq!(cycle2_unique.len(), 11);
        assert!(!cycle2_unique.contains(&last_of_cycle_1));
        let mut full_cycle2 = cycle2_unique;
        full_cycle2.insert(last_of_cycle_1);
        assert_eq!(full_cycle2, visible.iter().copied().collect());
    }

    #[test]
    fn shuffle_stops_after_one_full_cycle_with_repeat_off() {
        let visible: Vec<usize> = (0..5).collect();
        let mut p = pb(Repeat::Off, true);
        assert_eq!(p.start(2, &path_of), Step::Played(2));

        let mut played: HashSet<usize> = HashSet::from([2]);
        for _ in 0..4 {
            let Step::Played(id) = p.next(true, &visible, &path_of) else {
                panic!("expected track to play");
            };
            assert!(played.insert(id), "duplicate track {id} in cycle");
        }
        assert_eq!(played, visible.iter().copied().collect());
        assert_eq!(p.next(true, &visible, &path_of), Step::Stopped);
        assert_eq!(p.current(), None);

        // Manual next after stopping starts a new cycle.
        assert!(matches!(p.next(false, &visible, &path_of), Step::Played(_)));
    }

    #[test]
    fn shuffle_adapts_when_visible_list_changes() {
        let full: Vec<usize> = (0..6).collect();
        let mut p = pb(Repeat::All, true);
        assert_eq!(p.start(0, &path_of), Step::Played(0));

        let Step::Played(first) = p.next(true, &full, &path_of) else {
            panic!("expected first shuffled track");
        };
        assert_ne!(first, 0);

        let mut seen = HashSet::from([0, first]);

        // Narrow visible to a subset; tracks outside it must not play, and seen tracks must not repeat.
        let filtered: Vec<usize> = vec![0, 1, 2, 3];
        let remaining_in_filtered = filtered.iter().filter(|id| !seen.contains(id)).count();
        for _ in 0..remaining_in_filtered {
            let Step::Played(id) = p.next(true, &filtered, &path_of) else {
                panic!("expected filtered track to play");
            };
            assert!(filtered.contains(&id), "played hidden track {id}");
            assert!(seen.insert(id), "replayed track {id} before cycle finished");
        }
        assert_eq!(p.shuffle_remaining(), 0);

        // Expand visible back to full; only the remaining unseen tracks should play to finish the cycle.
        let remaining_in_full = full.len() - seen.len();
        for _ in 0..remaining_in_full {
            let Step::Played(id) = p.next(true, &full, &path_of) else {
                panic!("expected remaining track to play");
            };
            assert!(
                seen.insert(id),
                "replayed track {id} after expanding visible"
            );
        }
        assert_eq!(seen, full.iter().copied().collect());
    }

    #[test]
    fn shuffle_manual_start_removes_track_from_pending_cycle() {
        let visible: Vec<usize> = (0..6).collect();
        let mut p = pb(Repeat::All, true);
        assert_eq!(p.start(0, &path_of), Step::Played(0));

        let Step::Played(first) = p.next(true, &visible, &path_of) else {
            panic!("expected first shuffled track");
        };
        let target = if first == 3 { 4 } else { 3 };
        assert!(p.shuffle_queue.contains(&target));

        assert_eq!(p.start(target, &path_of), Step::Played(target));
        assert!(!p.shuffle_queue.contains(&target));
        assert_eq!(p.shuffle_remaining(), 3);

        let mut played = HashSet::from([0, first, target]);
        for _ in 0..3 {
            let Step::Played(id) = p.next(true, &visible, &path_of) else {
                panic!("expected remaining track to play");
            };
            assert_ne!(id, target);
            assert!(played.insert(id), "track {id} played twice in cycle");
        }
        assert_eq!(played, visible.iter().copied().collect());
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
