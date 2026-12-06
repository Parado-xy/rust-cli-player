//! MusicBox: a spacious terminal music player inspired by MovieBox-Tui.

use clap::Parser;
use ratatui::{
    crossterm::{
        event::{
            self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind,
            KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
        },
        execute,
    },
    style::Color,
    widgets::ListState,
    DefaultTerminal,
};
mod audio;
mod config;
mod debug_log;
pub mod eq;
mod eq_browser;
mod hitmap;
mod i18n;
mod library;
mod palette;
mod picker;
mod playback;
mod settings;
mod theme;
mod ui;
use audio::{AudioBackend, RodioAdapter};
use config::{Config, ConfigStore, FileConfigStore, MemoryConfigStore, ThemeMode};
use eq_browser::EqPresetBrowser;
use hitmap::{Click, HitMap, HitTarget};
use i18n::{Lang, Strings};
use library::{scan, LibraryView, View};
use palette::{Cmd, CommandPalette};
use picker::{Picker, PickerOutcome};
use playback::{Playback, Step};
use settings::{SettingAction, SettingsPanel};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use theme::Theme;

const TEAL: Color = Theme::DARK.teal;
const AMBER: Color = Theme::DARK.amber;
const DOUBLE_CLICK: Duration = Duration::from_millis(450);
const WHEEL_SCROLL_LINES: usize = 3;

/// Scroll a `ListState` for a mouse wheel step (`delta_ticks`: negative = up, positive = down).
///
/// When the list overflows `viewport_h`, scrolls the viewport by `WHEEL_SCROLL_LINES` per tick
/// (clamped, never wrapping) and keeps the selection inside `[offset, offset + viewport_h - 1]`.
/// When all items fit (or the viewport is already at a boundary), steps selection by 1 per tick
/// (clamped, never wrapping).
fn scroll_list(state: &mut ListState, len: usize, viewport_h: usize, delta_ticks: isize) {
    if len == 0 || delta_ticks == 0 {
        return;
    }
    let ticks = delta_ticks.unsigned_abs();
    if viewport_h == 0 || len <= viewport_h {
        *state.offset_mut() = 0;
        let cur = state.selected().unwrap_or(0).min(len - 1);
        let next = if delta_ticks > 0 {
            cur.saturating_add(ticks).min(len - 1)
        } else {
            cur.saturating_sub(ticks)
        };
        state.select(Some(next));
        return;
    }

    let max_offset = len - viewport_h;
    let cur_offset = state.offset().min(max_offset);
    let cur_sel = state.selected().unwrap_or(cur_offset).min(len - 1);
    let line_delta = ticks.saturating_mul(WHEEL_SCROLL_LINES);

    if delta_ticks > 0 {
        if cur_offset < max_offset {
            let new_offset = cur_offset.saturating_add(line_delta).min(max_offset);
            *state.offset_mut() = new_offset;
            let vis_end = new_offset + viewport_h - 1;
            state.select(Some(cur_sel.clamp(new_offset, vis_end)));
        } else {
            *state.offset_mut() = max_offset;
            state.select(Some(cur_sel.saturating_add(ticks).min(len - 1)));
        }
    } else if cur_offset > 0 {
        let new_offset = cur_offset.saturating_sub(line_delta);
        *state.offset_mut() = new_offset;
        let vis_end = new_offset + viewport_h - 1;
        state.select(Some(cur_sel.clamp(new_offset, vis_end)));
    } else {
        *state.offset_mut() = 0;
        state.select(Some(cur_sel.saturating_sub(ticks)));
    }
}

#[derive(Parser)]
#[command(name = "musicbox", version, about = "Terminal music player")]
struct Cli {
    /// Music directory (default: last used one, otherwise a folder picker opens)
    #[arg(short, long, value_name = "DIRECTORY")]
    dir: Option<PathBuf>,
    /// Binary PaP\x01 equalizer preset file to load at startup
    #[arg(long, value_name = "FILE")]
    eq_preset: Option<PathBuf>,
    /// Override equalizer preamp in dB (-24..=24)
    #[arg(long, value_name = "DB", allow_hyphen_values = true)]
    eq_preamp: Option<f32>,
    /// Override equalizer headroom in dB (-24..=0)
    #[arg(long, value_name = "DB", allow_hyphen_values = true)]
    eq_headroom: Option<f32>,
    /// Enable the post-EQ peak limiter to prevent output clipping
    #[arg(long)]
    eq_limiter: bool,
}

// ───────────── app state ─────────────

#[derive(PartialEq)]
enum Focus {
    Search,
    Main,
}

/// A message for the user, kept untranslated so it follows the language setting.
enum Notice {
    OpenFolder(String),
    Play(String),
}

impl Notice {
    fn text(&self, s: &Strings) -> String {
        match self {
            Notice::OpenFolder(e) => format!("{}: {e}", s.err_open_folder),
            Notice::Play(e) => format!("{}: {e}", s.err_play),
        }
    }
}

struct App {
    lib: LibraryView,
    palette: CommandPalette,
    settings: SettingsPanel,
    focus: Focus,
    query: String,
    pb: Playback,
    store: Box<dyn ConfigStore>,
    lang: Lang,
    theme_mode: ThemeMode,
    theme: Theme,
    message: Option<Notice>,
    show_help: bool,
    quit: bool,
    dir: Option<PathBuf>,
    picker: Option<Picker>,
    eq_browser: Option<EqPresetBrowser>,
    eq_snapshot: Option<EqSnapshot>,
    /// Click regions of the last rendered frame.
    hits: HitMap,
    last_click: Option<(Instant, usize)>,
    /// Active equalizer preset (`0..eq::PRESETS.len()` = built-in, `eq::PRESETS.len()` = custom), `None` = off.
    eq_preset: Option<usize>,
    /// Optional binary preset loaded from disk (`(display_name, preset)`).
    custom_eq: Option<(String, eq::DecodedPreset)>,
    eq_preamp_db: f32,
    eq_headroom_db: f32,
    eq_limiter: bool,
}

#[derive(Clone)]
struct EqSnapshot {
    eq_preset: Option<usize>,
    custom_eq: Option<(String, eq::DecodedPreset)>,
    last_previewed: Option<(usize, String)>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl App {
    fn new(
        dir: Option<PathBuf>,
        cfg: Config,
        backend: Box<dyn AudioBackend>,
        store: Box<dyn ConfigStore>,
    ) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let (saved_eq_preset, saved_custom_eq) = match (cfg.eq_preset, cfg.eq_preset_data) {
            (Some(name), Some(preset)) => (Some(eq::PRESETS.len()), Some((name, preset))),
            (Some(name), None) => (eq::preset_index_by_name(&name), None),
            (None, _) => (None, None),
        };
        let resume_track = cfg.last_track.clone();
        let resume_pos = Duration::from_millis(cfg.last_position_ms);
        let mut app = App {
            lib: LibraryView::new(cfg.favorites, cfg.history),
            palette: CommandPalette::new(),
            settings: SettingsPanel::default(),
            focus: Focus::Main,
            query: String::new(),
            pb: Playback::new(backend, cfg.volume, cfg.repeat, cfg.shuffle, seed),
            store,
            lang: cfg.lang,
            theme_mode: cfg.theme,
            theme: Theme::for_mode(cfg.theme),
            message: None,
            show_help: false,
            quit: false,
            dir: None,
            picker: None,
            eq_browser: None,
            eq_snapshot: None,
            hits: HitMap::default(),
            last_click: None,
            eq_preset: saved_eq_preset,
            custom_eq: saved_custom_eq,
            eq_preamp_db: cfg.eq_preamp_db,
            eq_headroom_db: cfg.eq_headroom_db,
            eq_limiter: cfg.eq_limiter,
        };
        app.apply_active_eq();
        if app.eq_preamp_db != 0.0 {
            app.pb.set_eq_preamp_db(Some(app.eq_preamp_db));
        }
        if app.eq_headroom_db != 0.0 {
            app.pb.set_eq_headroom_db(Some(app.eq_headroom_db));
        }
        if app.eq_limiter {
            app.pb.set_eq_limiter(true);
        }
        match dir {
            Some(d) => {
                app.load_dir(d);
                app.restore_last_track(resume_track.as_deref(), resume_pos);
            }
            None => app.open_picker(),
        }
        app
    }

    fn save_config(&self) {
        let (eq_preset, eq_preset_data) = match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => (Some(eq::PRESETS[i].name.to_string()), None),
            Some(_) => match &self.custom_eq {
                Some((name, preset)) => (Some(name.clone()), Some(preset.clone())),
                None => (None, None),
            },
            None => (None, None),
        };
        let last_track = self.pb.current().map(|id| self.lib.path_of(id));
        let last_position_ms = if last_track.is_some() {
            self.pb.position().as_millis().min(u64::MAX as u128) as u64
        } else {
            0
        };
        self.store.save(&Config {
            dir: self.dir.clone(),
            volume: self.pb.volume(),
            repeat: self.pb.repeat,
            shuffle: self.pb.shuffle,
            lang: self.lang,
            theme: self.theme_mode,
            favorites: self.lib.favorites.iter().cloned().collect(),
            history: self.lib.history.clone(),
            last_track,
            last_position_ms,
            eq_preset,
            eq_preset_data,
            eq_preamp_db: self.eq_preamp_db,
            eq_headroom_db: self.eq_headroom_db,
            eq_limiter: self.eq_limiter,
        });
    }

    fn restore_last_track(&mut self, track: Option<&Path>, position: Duration) {
        let Some(path) = track else { return };
        let Some(id) = self.lib.songs.iter().position(|s| s.path == path) else {
            return;
        };
        self.lib.select_track(id);
        match self
            .pb
            .restore_paused(id, position, &|i| self.lib.path_of(i))
        {
            Step::Played(_) => {
                debug_log::log(&format!(
                    "restore id={id} track={} pos_ms={}",
                    self.lib.path_of(id).display(),
                    position.as_millis()
                ));
                self.message = None;
                self.save_config();
            }
            Step::Failed(_, e) => {
                debug_log::log(&format!("restore_failed id={id} err={e}"));
                self.message = Some(Notice::Play(e));
            }
            Step::Restarted | Step::Stopped | Step::Idle => {}
        }
    }

    fn load_dir(&mut self, dir: PathBuf) {
        match scan(&dir) {
            Ok(songs) => {
                self.pb.stop();
                self.lib.load(songs);
                self.query.clear();
                self.pb.clear_skip_back();
                self.dir = Some(dir);
                self.message = None;
                self.save_config();
            }
            Err(e) => self.message = Some(Notice::OpenFolder(e.to_string())),
        }
    }

    fn open_picker(&mut self) {
        let start = self.dir.clone().unwrap_or_else(|| {
            let h = home();
            for name in ["Musique", "Music"] {
                let p = h.join(name);
                if p.is_dir() {
                    return p;
                }
            }
            h
        });
        self.picker = Some(Picker::new(start));
    }

    fn is_slash_mode(&self) -> bool {
        self.focus == Focus::Search && self.query.starts_with('/')
    }

    fn matching_commands(&self) -> Vec<&'static palette::CmdItem> {
        self.palette.matching(&self.query, self.lang.strings())
    }

    fn refilter(&mut self) {
        self.lib.refilter(&self.query);
    }

    fn set_view(&mut self, v: View) {
        self.focus = Focus::Main;
        self.lib.set_view(v, &self.query);
        if v == View::Settings {
            self.settings.reset_row();
        }
    }

    fn move_cmd(&mut self, delta: isize) {
        self.palette.step(delta, &self.query, self.lang.strings());
    }

    fn open_commands(&mut self) {
        self.focus = Focus::Search;
        self.query = "/".into();
        self.palette.reset();
    }

    fn run_command(&mut self, cmd: Cmd) {
        self.query.clear();
        self.focus = Focus::Main;
        match cmd {
            Cmd::Settings => self.set_view(View::Settings),
            Cmd::Favorites => self.set_view(View::Favorites),
            Cmd::History => self.set_view(View::History),
            Cmd::Library | Cmd::Clear => self.set_view(View::Library),
            Cmd::Folder => self.open_picker(),
            Cmd::Help => self.show_help = true,
        }
    }

    /// Apply the outcome of a playback call to the UI: selection, history, notice.
    fn apply_step(&mut self, step: Step) {
        match step {
            Step::Played(id) => {
                debug_log::log(&format!(
                    "step=played id={id} track={} shuffle={} repeat={} shuffle_remaining={}",
                    self.lib.path_of(id).display(),
                    self.pb.shuffle,
                    self.pb.repeat.key(),
                    self.pb.shuffle_remaining()
                ));
                self.message = None;
                self.lib.select_track(id);
                self.lib.record_played(id);
                self.save_config();
            }
            Step::Failed(id, e) => {
                debug_log::log(&format!("step=failed id={id} err={e}"));
                self.lib.select_track(id);
                self.message = Some(Notice::Play(e));
            }
            Step::Stopped => debug_log::log("step=stopped"),
            Step::Restarted | Step::Idle => {}
        }
    }

    fn select_and_play(&mut self, pos: usize) {
        if let Some(&id) = self.lib.visible.get(pos) {
            let lib = &self.lib;
            let step = self.pb.start(id, &|i| lib.path_of(i));
            self.apply_step(step);
        }
    }

    fn play_selected(&mut self) {
        if let Some(sel) = self.lib.list_state.selected() {
            self.select_and_play(sel);
        }
    }

    fn next(&mut self, auto: bool) {
        let lib = &self.lib;
        let step = self.pb.next(auto, &lib.visible, &|i| lib.path_of(i));
        self.apply_step(step);
    }

    fn prev(&mut self) {
        let lib = &self.lib;
        let step = self.pb.prev(&lib.visible, &|i| lib.path_of(i));
        self.apply_step(step);
    }

    fn toggle_pause(&mut self) {
        if !self.pb.toggle_pause() {
            self.play_selected();
        } else {
            self.save_config();
        }
    }

    fn toggle_favorite(&mut self, song_idx: Option<usize>) {
        let Some(idx) = song_idx else { return };
        self.lib.toggle_favorite(idx, &self.query);
        self.save_config();
    }

    fn toggle_shuffle(&mut self) {
        self.pb.shuffle = !self.pb.shuffle;
        debug_log::log(&format!(
            "shuffle={} shuffle_remaining={}",
            self.pb.shuffle,
            self.pb.shuffle_remaining()
        ));
        self.save_config();
    }

    fn eq_preset_name(&self) -> Option<&str> {
        let idx = self.eq_preset?;
        if idx < eq::PRESETS.len() {
            Some(eq::PRESETS[idx].name)
        } else {
            self.custom_eq.as_ref().map(|(name, _)| name.as_str())
        }
    }

    fn set_custom_eq_preset(&mut self, name: String, preset: eq::DecodedPreset) {
        self.pb.set_equalizer_preset(Some(&preset));
        self.custom_eq = Some((name, preset));
        self.eq_preset = Some(eq::PRESETS.len());
    }

    fn apply_active_eq(&mut self) {
        match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => self.pb.set_equalizer(Some(&eq::PRESETS[i])),
            Some(_) => {
                let preset = self.custom_eq.as_ref().map(|(_, p)| p);
                self.pb.set_equalizer_preset(preset);
            }
            None => self.pb.set_equalizer(None),
        }
    }

    fn active_eq_pair(&self) -> Option<(String, eq::DecodedPreset)> {
        let idx = self.eq_preset?;
        if idx < eq::PRESETS.len() {
            let p = &eq::PRESETS[idx];
            Some((p.name.to_string(), p.to_decoded()))
        } else {
            self.custom_eq.clone()
        }
    }

    fn open_eq_browser(&mut self) {
        if self.eq_browser.is_none() {
            self.eq_snapshot = Some(EqSnapshot {
                eq_preset: self.eq_preset,
                custom_eq: self.custom_eq.clone(),
                last_previewed: None,
            });
            let mut browser = EqPresetBrowser::discover();
            if let Some((name, preset)) = self.active_eq_pair() {
                browser.preselect(&name, &preset);
            }
            self.eq_browser = Some(browser);
        }
    }

    fn preview_selected_eq(&mut self) {
        let picked = self.eq_browser.as_ref().and_then(|b| {
            let idx = b.state.selected()?;
            let item = b.results.get(idx)?;
            Some((idx, item.name.clone(), item.preset.clone()))
        });
        match picked {
            Some((idx, name, preset)) => {
                let key = (idx, name.clone());
                if self
                    .eq_snapshot
                    .as_ref()
                    .is_some_and(|s| s.last_previewed.as_ref() == Some(&key))
                {
                    return;
                }
                if let Some(snap) = self.eq_snapshot.as_mut() {
                    snap.last_previewed = Some(key);
                }
                self.set_custom_eq_preset(name, preset);
            }
            None => {
                if let Some(snap) = self.eq_snapshot.as_mut() {
                    if snap.last_previewed.take().is_some() {
                        self.eq_preset = snap.eq_preset;
                        self.custom_eq = snap.custom_eq.clone();
                        self.apply_active_eq();
                    }
                }
            }
        }
    }

    fn confirm_selected_eq(&mut self) {
        let picked = self.eq_browser.as_ref().and_then(|b| b.selected().cloned());
        if let Some(p) = picked {
            if p.source == "Built-in" {
                if let Some(idx) = eq::preset_index_by_name(&p.name) {
                    self.eq_preset = Some(idx);
                    self.apply_active_eq();
                    self.save_config();
                    self.eq_snapshot = None;
                    self.eq_browser = None;
                    return;
                }
            }
            self.set_custom_eq_preset(p.name, p.preset);
            self.save_config();
        }
        self.eq_snapshot = None;
        self.eq_browser = None;
    }

    fn cancel_eq_browser(&mut self) {
        self.eq_browser = None;
        if let Some(snap) = self.eq_snapshot.take() {
            self.eq_preset = snap.eq_preset;
            self.custom_eq = snap.custom_eq;
            self.apply_active_eq();
        }
    }

    fn cycle_equalizer(&mut self) {
        let total = eq::PRESETS.len() + usize::from(self.custom_eq.is_some());
        self.eq_preset = match self.eq_preset {
            None => Some(0),
            Some(i) if i + 1 < total => Some(i + 1),
            Some(_) => None,
        };
        self.apply_active_eq();
        self.save_config();
    }

    fn toggle_eq_limiter(&mut self) {
        self.eq_limiter = !self.eq_limiter;
        self.pb.set_eq_limiter(self.eq_limiter);
        self.save_config();
    }

    fn change_eq_preamp(&mut self, delta_db: f32) {
        self.eq_preamp_db = (self.eq_preamp_db + delta_db).clamp(-24.0, 24.0);
        let opt = if self.eq_preamp_db == 0.0 {
            None
        } else {
            Some(self.eq_preamp_db)
        };
        self.pb.set_eq_preamp_db(opt);
        self.save_config();
    }

    fn change_volume(&mut self, delta: f32) {
        self.pb.change_volume(delta);
        self.save_config();
    }

    fn tick(&mut self) {
        let lib = &self.lib;
        if let Some(step) = self.pb.tick(&lib.visible, &|i| lib.path_of(i)) {
            self.apply_step(step);
        }
    }

    fn activate_setting(&mut self, direction: isize) {
        let Some(action) = self.settings.action(direction) else {
            return;
        };
        match action {
            SettingAction::CycleRepeat => self.pb.repeat = self.pb.repeat.next(),
            SettingAction::ToggleShuffle => return self.toggle_shuffle(),
            SettingAction::Volume(d) => return self.change_volume(d),
            SettingAction::Language(d) => {
                self.lang = if d < 0 {
                    self.lang.prev()
                } else {
                    self.lang.next()
                }
            }
            SettingAction::CycleTheme => {
                self.theme_mode = self.theme_mode.next();
                self.theme = Theme::for_mode(self.theme_mode);
            }
            SettingAction::CycleEqualizer => return self.cycle_equalizer(),
            SettingAction::ToggleLimiter => return self.toggle_eq_limiter(),
            SettingAction::EqPreamp(d) => return self.change_eq_preamp(d),
            SettingAction::OpenFolder => return self.open_picker(),
            SettingAction::ClearHistory => self.lib.history.clear(),
            SettingAction::ClearFavorites => self.lib.favorites.clear(),
        }
        self.save_config();
    }

    // ───────────── input ─────────────

    fn do_click(&mut self, c: Click) {
        match c {
            Click::Search => self.focus = Focus::Search,
            Click::ClearSearch => {
                self.query.clear();
                self.focus = Focus::Main;
                self.set_view(View::Library);
            }
            Click::OpenCommands => self.open_commands(),
            Click::Prev => self.prev(),
            Click::PlayPause => self.toggle_pause(),
            Click::Next => self.next(false),
            Click::StarCurrent => self.toggle_favorite(self.pb.current()),
            Click::FavoriteKey => {
                let target = self.lib.selected_id().or(self.pb.current());
                self.toggle_favorite(target);
            }
            Click::CycleEqualizer => self.cycle_equalizer(),
            Click::OpenEqPresets => self.open_eq_browser(),
            Click::ToggleLimiter => self.toggle_eq_limiter(),
            Click::ToggleShuffle => self.toggle_shuffle(),
            Click::CycleRepeat => {
                self.pb.repeat = self.pb.repeat.next();
                self.save_config();
            }
            Click::VolDown => self.change_volume(-0.05),
            Click::VolUp => self.change_volume(0.05),
            Click::NavLibrary => {
                self.query.clear();
                self.focus = Focus::Main;
                self.set_view(View::Library);
            }
            Click::NavFavorites => {
                self.query.clear();
                self.focus = Focus::Main;
                self.set_view(View::Favorites);
            }
            Click::NavHistory => {
                self.query.clear();
                self.focus = Focus::Main;
                self.set_view(View::History);
            }
            Click::NavSettings => {
                self.query.clear();
                self.focus = Focus::Main;
                self.set_view(View::Settings);
            }
            Click::NavFolder => self.open_picker(),
            Click::HelpKey => self.show_help = !self.show_help,
            Click::QuitKey => self.quit = true,
            Click::BackToLibrary => self.set_view(View::Library),
            Click::SettingsTab(t) => self.settings.set_tab(t),
        }
    }

    fn on_hit(&mut self, target: HitTarget) {
        match target {
            HitTarget::Button(c) => self.do_click(c),
            HitTarget::CommandRow(pos) => {
                if let Some(item) = self.matching_commands().get(pos) {
                    self.run_command(item.cmd);
                }
            }
            HitTarget::Gauge(frac) => self.pb.seek_fraction(frac),
            HitTarget::SettingsRow(row) => {
                if self.settings.select_row(row) {
                    self.activate_setting(1);
                }
            }
            HitTarget::ListRow(pos) => {
                self.focus = Focus::Main;
                if pos < self.lib.visible.len() {
                    self.lib.list_state.select(Some(pos));
                    let dbl = self
                        .last_click
                        .is_some_and(|(t, p)| p == pos && t.elapsed() < DOUBLE_CLICK);
                    if dbl {
                        self.select_and_play(pos);
                        self.last_click = None;
                    } else {
                        self.last_click = Some((Instant::now(), pos));
                    }
                }
            }
            // The folder picker handles its own clicks (see `picker_mouse`).
            HitTarget::PickerRow(_) | HitTarget::PickerSelect => {}
            HitTarget::EqPresetRow(pos) => {
                if let Some(b) = self.eq_browser.as_mut() {
                    if pos < b.results.len() {
                        b.state.select(Some(pos));
                    }
                }
                self.confirm_selected_eq();
            }
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        if self.picker.is_some() {
            self.picker_mouse(m);
            return;
        }
        if self.eq_browser.is_some() {
            self.eq_browser_mouse(m);
            return;
        }
        if self.show_help {
            if matches!(m.kind, MouseEventKind::Down(_)) {
                self.show_help = false;
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => self.scroll_active(-1),
            MouseEventKind::ScrollDown => self.scroll_active(1),
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(target) = self.hits.hit_test(m.column, m.row) {
                    self.on_hit(target);
                }
            }
            _ => {}
        }
    }

    fn scroll_active(&mut self, delta_ticks: isize) {
        if self.is_slash_mode() {
            let len = self.matching_commands().len();
            scroll_list(
                &mut self.palette.state,
                len,
                self.hits.commands.height as usize,
                delta_ticks,
            );
        } else if self.lib.view == View::Settings {
            if delta_ticks < 0 {
                self.settings.row = self.settings.row.saturating_sub(1);
            } else if delta_ticks > 0 && self.settings.row + 1 < self.settings.row_count() {
                self.settings.row += 1;
            }
        } else {
            let len = self.lib.visible.len();
            scroll_list(
                &mut self.lib.list_state,
                len,
                self.hits.list.height as usize,
                delta_ticks,
            );
        }
    }

    fn picker_mouse(&mut self, m: MouseEvent) {
        let target = self.hits.hit_test(m.column, m.row);
        let list_h = self.hits.picker_list.height as usize;
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let outcome = match (m.kind, target) {
            (MouseEventKind::ScrollUp, _) => {
                let len = p.entries.len();
                scroll_list(&mut p.state, len, list_h, -1);
                PickerOutcome::None
            }
            (MouseEventKind::ScrollDown, _) => {
                let len = p.entries.len();
                scroll_list(&mut p.state, len, list_h, 1);
                PickerOutcome::None
            }
            (MouseEventKind::Down(MouseButton::Left), Some(HitTarget::PickerSelect)) => {
                PickerOutcome::Choose(p.cwd.clone())
            }
            (MouseEventKind::Down(MouseButton::Left), Some(HitTarget::PickerRow(pos))) => {
                p.click_row(pos);
                PickerOutcome::None
            }
            _ => PickerOutcome::None,
        };
        self.finish_picker(outcome);
    }

    fn picker_key(&mut self, code: KeyCode) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let outcome = p.on_key(code, &home());
        self.finish_picker(outcome);
    }

    fn finish_picker(&mut self, outcome: PickerOutcome) {
        match outcome {
            PickerOutcome::None => {}
            PickerOutcome::Choose(d) => {
                self.picker = None;
                self.load_dir(d);
            }
            PickerOutcome::Cancel => {
                self.picker = None;
                if self.dir.is_none() {
                    self.quit = true;
                }
            }
        }
    }

    fn scroll_eq_browser(&mut self, col: u16, row: u16, list_h: usize, delta_ticks: isize) {
        let list_rect = self.hits.eq_presets_list;
        if let Some(b) = self.eq_browser.as_mut() {
            let len = b.results.len();
            scroll_list(&mut b.state, len, list_h, delta_ticks);
            if hitmap::contains(list_rect, col, row) {
                let hovered = b.state.offset() + (row - list_rect.y) as usize;
                if hovered < len {
                    b.state.select(Some(hovered));
                }
            }
        }
        self.preview_selected_eq();
    }

    fn eq_browser_mouse(&mut self, m: MouseEvent) {
        let target = self.hits.hit_test(m.column, m.row);
        let list_h = self.hits.eq_presets_list.height as usize;
        match (m.kind, target) {
            (MouseEventKind::Moved, Some(HitTarget::EqPresetRow(pos))) => {
                if let Some(b) = self.eq_browser.as_mut() {
                    if pos < b.results.len() {
                        b.state.select(Some(pos));
                    }
                }
                self.preview_selected_eq();
            }
            (MouseEventKind::ScrollUp, _) => {
                self.scroll_eq_browser(m.column, m.row, list_h, -1);
            }
            (MouseEventKind::ScrollDown, _) => {
                self.scroll_eq_browser(m.column, m.row, list_h, 1);
            }
            (MouseEventKind::Down(MouseButton::Left), Some(HitTarget::EqPresetRow(pos))) => {
                self.on_hit(HitTarget::EqPresetRow(pos));
            }
            (MouseEventKind::Down(MouseButton::Left), None)
                if !hitmap::contains(self.hits.eq_presets_modal, m.column, m.row) =>
            {
                self.cancel_eq_browser();
            }
            _ => {}
        }
    }

    fn eq_browser_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.cancel_eq_browser(),
            KeyCode::Down => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.move_sel(1);
                }
                self.preview_selected_eq();
            }
            KeyCode::Up => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.move_sel(-1);
                }
                self.preview_selected_eq();
            }
            KeyCode::PageDown => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.move_sel(10);
                }
                self.preview_selected_eq();
            }
            KeyCode::PageUp => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.move_sel(-10);
                }
                self.preview_selected_eq();
            }
            KeyCode::Enter => self.confirm_selected_eq(),
            KeyCode::Char(' ') => self.preview_selected_eq(),
            KeyCode::Backspace => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.query.pop();
                    b.refresh();
                }
                self.preview_selected_eq();
            }
            KeyCode::Char(ch) => {
                if let Some(b) = self.eq_browser.as_mut() {
                    b.query.push(ch);
                    b.refresh();
                }
                self.preview_selected_eq();
            }
            _ => {}
        }
    }

    fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            if self.eq_browser.is_some() {
                self.cancel_eq_browser();
            }
            self.quit = true;
            return;
        }
        if self.picker.is_some() {
            self.picker_key(code);
            return;
        }
        if self.eq_browser.is_some() {
            self.eq_browser_key(code);
            return;
        }
        if self.show_help {
            self.show_help = false;
            return;
        }
        match self.focus {
            Focus::Search => self.on_search_key(code),
            Focus::Main if self.lib.view == View::Settings => self.on_settings_key(code),
            Focus::Main => self.on_main_key(code),
        }
    }

    fn on_search_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => {
                if self.query.starts_with('/') {
                    self.query.clear();
                }
                self.focus = Focus::Main;
            }
            KeyCode::Tab => self.focus = Focus::Main,
            KeyCode::Enter => {
                if self.is_slash_mode() {
                    if let Some(cmd) = self.palette.highlighted(&self.query, self.lang.strings()) {
                        self.run_command(cmd);
                    }
                } else {
                    self.play_selected();
                    self.focus = Focus::Main;
                }
            }
            KeyCode::Down => {
                if self.is_slash_mode() {
                    self.move_cmd(1);
                } else {
                    self.lib.move_selection(1);
                }
            }
            KeyCode::Up => {
                if self.is_slash_mode() {
                    self.move_cmd(-1);
                } else {
                    self.lib.move_selection(-1);
                }
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.query_changed();
            }
            KeyCode::Char(c) => {
                self.query.push(c);
                self.query_changed();
            }
            _ => {}
        }
    }

    fn query_changed(&mut self) {
        if self.query.starts_with('/') {
            self.palette.reset();
        } else {
            self.refilter();
        }
    }

    fn on_settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.set_view(View::Library),
            KeyCode::Char('/') => self.open_commands(),
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Tab | KeyCode::BackTab => self.settings.toggle_tab(),
            KeyCode::Down | KeyCode::Char('j') => self.settings.next_row(),
            KeyCode::Up | KeyCode::Char('k') => self.settings.prev_row(),
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right | KeyCode::Char('l') => {
                self.activate_setting(1)
            }
            KeyCode::Left | KeyCode::Char('h') => self.activate_setting(-1),
            _ => {}
        }
    }

    fn on_main_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.refilter();
                } else if self.lib.view != View::Library {
                    self.set_view(View::Library);
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('/') => self.open_commands(),
            KeyCode::Tab => self.focus = Focus::Search,
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Char('f') => self.do_click(Click::FavoriteKey),
            KeyCode::Char('o') => self.open_picker(),
            KeyCode::Char('r') => {
                self.pb.repeat = self.pb.repeat.next();
                self.save_config();
            }
            KeyCode::Char('e') | KeyCode::Char('E') => self.cycle_equalizer(),
            KeyCode::Char('P') => self.open_eq_browser(),
            KeyCode::Char('L') => self.toggle_eq_limiter(),
            KeyCode::Char('[') => self.change_eq_preamp(-1.0),
            KeyCode::Char(']') => self.change_eq_preamp(1.0),
            KeyCode::Char('1') => self.do_click(Click::NavLibrary),
            KeyCode::Char('2') => self.do_click(Click::NavFavorites),
            KeyCode::Char('3') => self.do_click(Click::NavHistory),
            KeyCode::Char('4') => self.do_click(Click::NavSettings),
            KeyCode::Char('z') => self.toggle_shuffle(),
            KeyCode::Down | KeyCode::Char('j') => self.lib.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.lib.move_selection(-1),
            KeyCode::PageDown => self.lib.move_selection(10),
            KeyCode::PageUp => self.lib.move_selection(-10),
            KeyCode::Home | KeyCode::Char('g') => self.lib.select_first(),
            KeyCode::End | KeyCode::Char('G') => self.lib.select_last(),
            KeyCode::Enter => self.play_selected(),
            KeyCode::Char(' ') => self.toggle_pause(),
            KeyCode::Char('s') => {
                self.pb.stop();
                self.save_config();
            }
            KeyCode::Char('n') => self.next(false),
            KeyCode::Char('p') => self.prev(),
            KeyCode::Right | KeyCode::Char('l') => self.pb.seek_by(5),
            KeyCode::Left | KeyCode::Char('h') => self.pb.seek_by(-5),
            KeyCode::Char('+') | KeyCode::Char('=') => self.change_volume(0.05),
            KeyCode::Char('-') => self.change_volume(-0.05),
            _ => {}
        }
    }
}

fn run_app(terminal: &mut DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    while !app.quit {
        terminal.draw(|f| app.draw(f))?;
        if event::poll(Duration::from_millis(50))? {
            loop {
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        app.on_key(k.code, k.modifiers);
                    }
                    Event::Mouse(m) => app.on_mouse(m),
                    _ => {}
                }
                if app.quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        app.tick();
    }
    Ok(())
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let store: Box<dyn ConfigStore> = match FileConfigStore::default_path() {
        Some(path) => Box::new(FileConfigStore::at(path)),
        None => Box::new(MemoryConfigStore::new(Config::default())),
    };
    let cfg = store.load();
    let dir = match cli.dir {
        Some(d) if d.is_dir() => Some(d),
        Some(d) => return Err(format!("Not a directory: {}", d.display()).into()),
        None => cfg.dir.clone(),
    };
    let backend = RodioAdapter::open(cfg.volume)?;
    let loaded_preset = match cli.eq_preset {
        Some(path) => {
            let presets = eq::load_presets_from_path(&path)
                .map_err(|e| format!("Failed to load EQ preset {}: {e}", path.display()))?;
            let first = presets
                .into_iter()
                .next()
                .ok_or_else(|| format!("No EQ presets found in {}", path.display()))?;
            Some((first.name, first.preset))
        }
        None => None,
    };
    let mut app = App::new(dir, cfg, Box::new(backend), store);
    if let Some(preamp) = cli.eq_preamp {
        app.eq_preamp_db = preamp.clamp(-24.0, 24.0);
        app.pb.set_eq_preamp_db(Some(app.eq_preamp_db));
    }
    if let Some(headroom) = cli.eq_headroom {
        app.eq_headroom_db = headroom.clamp(-24.0, 0.0);
        app.pb.set_eq_headroom_db(Some(app.eq_headroom_db));
    }
    if cli.eq_limiter {
        app.eq_limiter = true;
        app.pb.set_eq_limiter(true);
    }
    if let Some((name, preset)) = loaded_preset {
        app.set_custom_eq_preset(name, preset);
    }
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let result = run_app(&mut terminal, &mut app);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    app.save_config();
    result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio::fake::FakeAudio;
    use ratatui::{backend::TestBackend, crossterm::event::KeyModifiers, Terminal};

    fn app_with_tracks(tag: &str) -> (App, PathBuf) {
        let dir = std::env::temp_dir().join(format!("musicbox-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.mp3", "b.mp3", "c.mp3"] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        let app = App::new(
            Some(dir.clone()),
            Config::default(),
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        (app, dir)
    }

    fn draw(app: &mut App) {
        let mut t = Terminal::new(TestBackend::new(163, 28)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
    }

    fn click(app: &mut App, x: u16, y: u16) {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }

    fn button_center(app: &App, which: Click) -> (u16, u16) {
        let (r, _) = app
            .hits
            .buttons
            .iter()
            .find(|(_, c)| *c == which)
            .expect("button drawn");
        (r.x + r.width / 2, r.y)
    }

    #[test]
    fn clicking_the_now_playing_buttons_controls_playback() {
        let (mut app, dir) = app_with_tracks("buttons");
        app.play_selected();
        draw(&mut app);
        assert_eq!(app.pb.current(), Some(0));

        let (x, y) = button_center(&app, Click::PlayPause);
        click(&mut app, x, y);
        assert!(app.pb.is_paused(), "pause button");
        draw(&mut app);
        let (x, y) = button_center(&app, Click::PlayPause);
        click(&mut app, x, y);
        assert!(!app.pb.is_paused(), "resume button");

        draw(&mut app);
        let (x, y) = button_center(&app, Click::Next);
        click(&mut app, x, y);
        assert_eq!(app.pb.current(), Some(1), "next button");

        draw(&mut app);
        let (x, y) = button_center(&app, Click::StarCurrent);
        click(&mut app, x, y);
        assert_eq!(app.lib.favorites.len(), 1, "star button");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wheel(app: &mut App, down: bool) {
        app.on_mouse(MouseEvent {
            kind: if down {
                MouseEventKind::ScrollDown
            } else {
                MouseEventKind::ScrollUp
            },
            column: 40,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
    }

    #[test]
    fn scroll_list_short_list_steps_one_by_one_without_wrapping() {
        let mut st = ListState::default();
        st.select(Some(0));

        for expected in [1, 2, 3, 4, 4] {
            scroll_list(&mut st, 5, 20, 1);
            assert_eq!(st.selected(), Some(expected));
            assert_eq!(st.offset(), 0);
        }
        for expected in [3, 2, 1, 0, 0] {
            scroll_list(&mut st, 5, 20, -1);
            assert_eq!(st.selected(), Some(expected));
            assert_eq!(st.offset(), 0);
        }
    }

    #[test]
    fn scroll_list_overflow_scrolls_viewport_immediately_and_clamps() {
        let mut st = ListState::default();
        st.select(Some(0));

        // First wheel down scrolls viewport by WHEEL_SCROLL_LINES and keeps selection visible.
        scroll_list(&mut st, 40, 10, 1);
        assert_eq!(st.offset(), WHEEL_SCROLL_LINES);
        assert_eq!(st.selected(), Some(WHEEL_SCROLL_LINES));

        // If selection is in the middle of the viewport, scrolling keeps it selected while visible.
        st.select(Some(8));
        scroll_list(&mut st, 40, 10, 1);
        assert_eq!(st.offset(), 2 * WHEEL_SCROLL_LINES);
        assert_eq!(st.selected(), Some(8));

        // Scrolling back up scrolls viewport immediately without a deadzone.
        scroll_list(&mut st, 40, 10, -1);
        assert_eq!(st.offset(), WHEEL_SCROLL_LINES);
        assert_eq!(st.selected(), Some(8));

        // Scrolling past bottom clamps at max_offset and advances selection to last item.
        for _ in 0..20 {
            scroll_list(&mut st, 40, 10, 1);
        }
        assert_eq!(st.offset(), 30);
        assert_eq!(st.selected(), Some(39));

        // Scrolling past top clamps at 0 without wrapping to the bottom.
        for _ in 0..30 {
            scroll_list(&mut st, 40, 10, -1);
        }
        assert_eq!(st.offset(), 0);
        assert_eq!(st.selected(), Some(0));
    }

    #[test]
    fn mouse_wheel_scrolls_library_and_eq_browser_without_wrapping() {
        let dir = std::env::temp_dir().join(format!("musicbox-scroll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..40 {
            std::fs::write(dir.join(format!("track_{i:02}.mp3")), b"").unwrap();
        }
        let mut app = App::new(
            Some(dir.clone()),
            Config::default(),
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        draw(&mut app);
        let list_h = app.hits.list.height as usize;
        assert!(list_h > 0 && list_h < 40);

        // Scrolling up at the top never wraps to the end.
        wheel(&mut app, false);
        assert_eq!(app.lib.list_state.offset(), 0);
        assert_eq!(app.lib.list_state.selected(), Some(0));

        // Scrolling down moves viewport immediately.
        wheel(&mut app, true);
        assert_eq!(app.lib.list_state.offset(), WHEEL_SCROLL_LINES);
        draw(&mut app);
        assert_eq!(app.hits.list_offset, WHEEL_SCROLL_LINES);

        // Open EQ browser with 5 built-in presets: wheel steps 1-by-1 and never wraps.
        let built_ins: Vec<eq::NamedPreset> = eq::PRESETS
            .iter()
            .map(|p| eq::NamedPreset {
                name: p.name.to_string(),
                source: "Built-in".to_string(),
                preset: p.to_decoded(),
            })
            .collect();
        app.eq_browser = Some(EqPresetBrowser {
            query: String::new(),
            static_presets: built_ins.clone(),
            sqlite_db: None,
            sqlite_total: 0,
            results: built_ins,
            state: ListState::default(),
        });
        if let Some(b) = app.eq_browser.as_mut() {
            b.state.select(Some(0));
        }
        draw(&mut app);
        for expected in [1, 2, 3, 4, 4] {
            wheel(&mut app, true);
            assert_eq!(
                app.eq_browser.as_ref().unwrap().state.selected(),
                Some(expected)
            );
        }
        for expected in [3, 2, 1, 0, 0] {
            wheel(&mut app, false);
            assert_eq!(
                app.eq_browser.as_ref().unwrap().state.selected(),
                Some(expected)
            );
        }
        app.eq_browser = None;

        // Settings view scrolls rows 1-by-1 and clamps at ends.
        app.set_view(View::Settings);
        wheel(&mut app, false);
        assert_eq!(app.settings.row, 0);
        wheel(&mut app, true);
        assert_eq!(app.settings.row, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_repositions_on_last_track_paused_at_saved_position() {
        let dir = std::env::temp_dir().join(format!("musicbox-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..40 {
            std::fs::write(dir.join(format!("track_{i:02}.mp3")), b"").unwrap();
        }
        let target_track = dir.join("track_30.mp3");
        let saved_cfg = Config {
            dir: Some(dir.clone()),
            last_track: Some(target_track.clone()),
            last_position_ms: 102_500,
            ..Config::default()
        };

        let mut app = App::new(
            Some(dir.clone()),
            saved_cfg,
            Box::new(FakeAudio {
                total: Some(Duration::from_secs(240)),
                ..Default::default()
            }),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        assert_eq!(app.pb.current(), Some(30));
        assert!(app.pb.is_paused());
        assert_eq!(app.pb.position(), Duration::from_millis(102_500));
        assert_eq!(app.lib.list_state.selected(), Some(30));

        // First draw scrolls the viewport so track 30 is visible.
        draw(&mut app);
        let list_h = app.hits.list.height as usize;
        let off = app.lib.list_state.offset();
        assert!(off > 0 && 30 >= off && 30 < off + list_h);

        // Resuming playback continues from the saved position.
        app.toggle_pause();
        assert!(!app.pb.is_paused());
        assert_eq!(app.pb.position(), Duration::from_millis(102_500));

        // Saving config persists the playing track and position; stopping clears it.
        app.save_config();
        let saved = app.store.load();
        assert_eq!(saved.last_track, Some(target_track));
        assert_eq!(saved.last_position_ms, 102_500);

        app.pb.stop();
        app.save_config();
        let cleared = app.store.load();
        assert_eq!(cleared.last_track, None);
        assert_eq!(cleared.last_position_ms, 0);

        // A missing/foreign last_track leaves the library at track 0, idle.
        let app_missing = App::new(
            Some(dir.clone()),
            Config {
                dir: Some(dir.clone()),
                last_track: Some(dir.join("deleted.mp3")),
                last_position_ms: 5_000,
                ..Config::default()
            },
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        assert_eq!(app_missing.pb.current(), None);
        assert_eq!(app_missing.lib.list_state.selected(), Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn eq_browser_live_previews_on_hover_scroll_and_arrows_and_restores_on_cancel() {
        let dir = std::env::temp_dir().join(format!("musicbox-eq-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), b"").unwrap();

        let cfg = Config {
            dir: Some(dir.clone()),
            eq_preset: Some("Bass".into()),
            ..Config::default()
        };
        let mut app = App::new(
            Some(dir.clone()),
            cfg,
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        assert_eq!(app.eq_preset_name(), Some("Bass"));

        // Populate a 40-item browser after taking the initial snapshot.
        let presets: Vec<eq::NamedPreset> = (0..40)
            .map(|i| eq::NamedPreset {
                name: format!("Preset {i:02}"),
                source: "Test".into(),
                preset: eq::PRESETS[i % eq::PRESETS.len()].to_decoded(),
            })
            .collect();
        app.open_eq_browser();
        if let Some(b) = app.eq_browser.as_mut() {
            b.static_presets = presets.clone();
            b.sqlite_db = None;
            b.sqlite_total = 0;
            b.results = presets;
            b.state.select(Some(0));
            *b.state.offset_mut() = 0;
        }
        // Opening the browser keeps the active preset until the user interacts.
        assert_eq!(app.eq_preset_name(), Some("Bass"));

        draw(&mut app);
        let list_r = app.hits.eq_presets_list;
        assert!(list_r.height > 5);

        // Hovering a preset row highlights and live-previews it immediately.
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: list_r.x + 2,
            row: list_r.y + 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.eq_browser.as_ref().unwrap().state.selected(), Some(2));
        assert_eq!(app.eq_preset_name(), Some("Preset 02"));

        // Wheel-scrolling with the pointer inside the list updates hover row and live-previews it.
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: list_r.x + 2,
            row: list_r.y + 4,
            modifiers: KeyModifiers::NONE,
        });
        let off = app.eq_browser.as_ref().unwrap().state.offset();
        assert_eq!(off, WHEEL_SCROLL_LINES);
        assert_eq!(
            app.eq_browser.as_ref().unwrap().state.selected(),
            Some(off + 4)
        );
        assert_eq!(
            app.eq_preset_name(),
            Some(format!("Preset {:02}", off + 4).as_str())
        );

        // Arrow key navigation live-previews the newly selected preset.
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(
            app.eq_browser.as_ref().unwrap().state.selected(),
            Some(off + 5)
        );
        assert_eq!(
            app.eq_preset_name(),
            Some(format!("Preset {:02}", off + 5).as_str())
        );

        // Esc cancels and restores the pre-browser preset.
        app.on_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.eq_browser.is_none());
        assert_eq!(app.eq_preset_name(), Some("Bass"));

        // Confirming with Enter keeps the previewed preset.
        app.open_eq_browser();
        if let Some(b) = app.eq_browser.as_mut() {
            let presets: Vec<eq::NamedPreset> = (0..10)
                .map(|i| eq::NamedPreset {
                    name: format!("Confirm {i:02}"),
                    source: "Test".into(),
                    preset: eq::PRESETS[i % eq::PRESETS.len()].to_decoded(),
                })
                .collect();
            b.static_presets = presets.clone();
            b.sqlite_db = None;
            b.sqlite_total = 0;
            b.results = presets;
            b.state.select(Some(0));
            *b.state.offset_mut() = 0;
        }
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.eq_preset_name(), Some("Confirm 01"));
        app.on_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.eq_browser.is_none());
        assert_eq!(app.eq_preset_name(), Some("Confirm 01"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_eq_preset_survives_restart_and_preselects_in_browser() {
        let dir = std::env::temp_dir().join(format!("musicbox-eq-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), b"").unwrap();

        let custom_preset = eq::DecodedPreset {
            parametric: true,
            preamp_db: -4.0,
            bands: vec![eq::BandSetting {
                band: eq::Band::new(1000, 1.4, eq::FilterKind::Peaking),
                gain_db: 3.5,
            }],
        };

        let mut app = App::new(
            Some(dir.clone()),
            Config::default(),
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        app.set_custom_eq_preset("My Custom Studio EQ".into(), custom_preset.clone());
        app.save_config();

        // Simulate full restart from the serialized config text.
        let serialized = app.store.load().serialize();
        let reloaded_cfg = Config::parse(&serialized);
        let mut restarted = App::new(
            Some(dir.clone()),
            reloaded_cfg,
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        assert_eq!(restarted.eq_preset_name(), Some("My Custom Studio EQ"));
        assert_eq!(
            restarted.custom_eq.as_ref().map(|(_, p)| p),
            Some(&custom_preset)
        );

        // Opening the EQ browser preselects the restored preset instead of row 0 ("Flat").
        restarted.open_eq_browser();
        let selected = restarted
            .eq_browser
            .as_ref()
            .and_then(|b| b.selected())
            .map(|p| (p.name.clone(), p.preset.clone()));
        assert_eq!(
            selected,
            Some(("My Custom Studio EQ".into(), custom_preset))
        );

        // Cycling EQ to Off clears the persisted EQ on save.
        restarted.cancel_eq_browser();
        restarted.cycle_equalizer(); // wraps from custom -> None (Off)
        assert_eq!(restarted.eq_preset_name(), None);
        restarted.save_config();
        let cleared = Config::parse(&restarted.store.load().serialize());
        assert_eq!(cleared.eq_preset, None);
        assert_eq!(cleared.eq_preset_data, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shuffle_through_ui_covers_all_tracks_without_repeats() {
        let dir = std::env::temp_dir().join(format!("musicbox-shuffle-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3", "f.mp3"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let mut app = App::new(
            Some(dir.clone()),
            Config::default(),
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        app.on_key(KeyCode::Enter, KeyModifiers::NONE);
        app.on_key(KeyCode::Char('z'), KeyModifiers::NONE);
        assert!(app.pb.shuffle);

        let mut seen = vec![app.pb.current().unwrap()];
        for _ in 0..5 {
            app.next(true);
            seen.push(app.pb.current().unwrap());
        }
        let unique: std::collections::HashSet<usize> = seen.iter().copied().collect();
        assert_eq!(unique.len(), 6, "every track must play once: {seen:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;
    use audio::fake::FakeAudio;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn dump_now_playing_geometry() {
        let dir = std::env::temp_dir().join(format!("musicbox-dbg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), b"").unwrap();
        let mut app = App::new(
            Some(dir.clone()),
            Config::default(),
            Box::new(FakeAudio::default()),
            Box::new(MemoryConfigStore::new(Config::default())),
        );
        app.play_selected();
        let mut t = Terminal::new(TestBackend::new(163, 28)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        for (r, c) in &app.hits.buttons {
            println!("{c:?} x={} y={} w={}", r.x, r.y, r.width);
        }
        let buf = t.backend().buffer();
        for y in 0..28 {
            let line: String = (0..163)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<Vec<_>>()
                .join("");
            if line.contains("30%") || line.contains("100%") {
                println!("row {y}: {line}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
