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
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Scrollbar,
        ScrollbarOrientation, ScrollbarState,
    },
    DefaultTerminal, Frame,
};
mod audio;
mod config;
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

use audio::{AudioBackend, RodioAdapter};
use config::{Config, ConfigStore, FileConfigStore, MemoryConfigStore, ThemeMode};
use eq_browser::EqPresetBrowser;
use hitmap::{Click, HitMap, HitTarget};
use i18n::{char_width, display_width, Lang, Strings};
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

fn render_list_scrollbar(
    f: &mut Frame,
    block_area: Rect,
    list_area: Rect,
    total: usize,
    offset: usize,
    border_color: Color,
    theme: Theme,
) {
    let visible = list_area.height as usize;
    if visible == 0 || total <= visible || block_area.width < 2 {
        return;
    }
    let sb_area = Rect {
        x: block_area.x + block_area.width - 1,
        y: list_area.y,
        width: 1,
        height: list_area.height,
    };
    let max_offset = total - visible;
    let mut sb_state = ScrollbarState::new(max_offset + 1)
        .viewport_content_length(visible)
        .position(offset.min(max_offset));
    let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .thumb_symbol("┃")
        .track_style(Style::new().fg(border_color).bg(theme.bg_surface))
        .thumb_style(Style::new().fg(theme.teal).bg(theme.bg_surface));
    f.render_stateful_widget(sb, sb_area, &mut sb_state);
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
        let saved_eq_preset = cfg
            .eq_preset
            .as_deref()
            .and_then(eq::preset_index_by_name);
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
            custom_eq: None,
            eq_preamp_db: cfg.eq_preamp_db,
            eq_headroom_db: cfg.eq_headroom_db,
            eq_limiter: cfg.eq_limiter,
        };
        if let Some(idx) = saved_eq_preset {
            app.pb.set_equalizer(Some(&eq::PRESETS[idx]));
        }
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
        let eq_preset = self
            .eq_preset
            .filter(|&i| i < eq::PRESETS.len())
            .map(|i| eq::PRESETS[i].name.to_string());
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
        match self.pb.restore_paused(id, position, &|i| self.lib.path_of(i)) {
            Step::Played(_) => {
                self.message = None;
                self.save_config();
            }
            Step::Failed(_, e) => self.message = Some(Notice::Play(e)),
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
                self.message = None;
                self.lib.select_track(id);
                self.lib.record_played(id);
                self.save_config();
            }
            Step::Failed(id, e) => {
                self.lib.select_track(id);
                self.message = Some(Notice::Play(e));
            }
            Step::Restarted | Step::Stopped | Step::Idle => {}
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

    fn open_eq_browser(&mut self) {
        if self.eq_browser.is_none() {
            self.eq_snapshot = Some(EqSnapshot {
                eq_preset: self.eq_preset,
                custom_eq: self.custom_eq.clone(),
                last_previewed: None,
            });
            self.eq_browser = Some(EqPresetBrowser::discover());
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
        let picked = self
            .eq_browser
            .as_ref()
            .and_then(|b| b.selected().cloned());
        if let Some(p) = picked {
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
            SettingAction::ToggleShuffle => self.pb.shuffle = !self.pb.shuffle,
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
            Click::ToggleShuffle => {
                self.pb.shuffle = !self.pb.shuffle;
                self.save_config();
            }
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
            KeyCode::Char('z') => {
                self.pb.shuffle = !self.pb.shuffle;
                self.save_config();
            }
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

    // ───────────── rendering ─────────────

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let mut hits = HitMap::default();

        // Fill full screen with deep dark canvas so it looks modern even in light terminals.
        f.render_widget(
            Block::default().style(Style::new().bg(self.theme.bg_base).fg(self.theme.text_primary)),
            area,
        );

        let outer = if area.width >= 90 && area.height >= 16 {
            Rect {
                x: area.x + 1,
                y: area.y,
                width: area.width.saturating_sub(2),
                height: area.height,
            }
        } else {
            area
        };

        let [body, dock, footer] = Layout::vertical([
            Constraint::Min(8),
            Constraint::Length(4),
            Constraint::Length(1),
        ])
        .areas(outer);

        let show_sidebar = outer.width >= 76;
        let show_right = outer.width >= 108;

        let center_area = if show_sidebar && show_right {
            let [left, _, center, _, right] = Layout::horizontal([
                Constraint::Length(24),
                Constraint::Length(1),
                Constraint::Min(40),
                Constraint::Length(1),
                Constraint::Length(32),
            ])
            .areas(body);
            self.draw_sidebar(f, &mut hits, left);
            self.draw_right_panel(f, &mut hits, right);
            center
        } else if show_sidebar {
            let [left, _, center] = Layout::horizontal([
                Constraint::Length(22),
                Constraint::Length(1),
                Constraint::Min(40),
            ])
            .areas(body);
            self.draw_sidebar(f, &mut hits, left);
            center
        } else {
            body
        };

        let [search, main] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(5),
        ])
        .areas(center_area);

        self.draw_search(f, &mut hits, search);
        if self.is_slash_mode() {
            self.draw_commands(f, &mut hits, main);
        } else if self.lib.view == View::Settings {
            self.draw_settings(f, &mut hits, main);
        } else {
            self.draw_list(f, &mut hits, main);
        }

        self.draw_now_playing(f, &mut hits, dock);
        self.draw_footer(f, &mut hits, footer);

        if self.show_help {
            self.draw_help(f, area);
        }
        if self.eq_browser.is_some() {
            self.draw_eq_browser(f, &mut hits, area);
        }
        if self.picker.is_some() {
            self.draw_picker(f, &mut hits, area);
        }
        self.hits = hits;
    }

    fn draw_sidebar(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.border_muted)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 4 || inner.width < 10 {
            return;
        }

        let [brand_r, _, nav_r] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(5),
        ])
        .areas(inner);

        // Brand header
        let brand = vec![
            Line::from(vec![
                Span::styled(" ♪ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled("MUSICBOX", Style::new().fg(self.theme.text_primary).bold()),
            ]),
            Line::from(Span::styled(
                format!("   v{}", env!("CARGO_PKG_VERSION")),
                Style::new().fg(self.theme.text_muted),
            )),
        ];
        f.render_widget(Paragraph::new(brand), brand_r);

        // Uniform 1-cell icons so every label starts on the exact same column.
        let nav_items: [(&str, &str, Option<usize>, bool, Click); 6] = [
            (
                "♪",
                s.view_library,
                Some(self.lib.songs.len()),
                self.lib.view == View::Library && !self.is_slash_mode() && self.eq_browser.is_none(),
                Click::NavLibrary,
            ),
            (
                "★",
                s.view_favorites,
                Some(self.lib.favorites.len()),
                self.lib.view == View::Favorites,
                Click::NavFavorites,
            ),
            (
                "↺",
                s.view_history,
                Some(self.lib.history.len()),
                self.lib.view == View::History,
                Click::NavHistory,
            ),
            (
                "≈",
                "Presets EQ",
                None,
                self.eq_browser.is_some(),
                Click::OpenEqPresets,
            ),
            (
                "≡",
                s.settings_title,
                None,
                self.lib.view == View::Settings,
                Click::NavSettings,
            ),
            ("▸", s.set_folder, None, false, Click::NavFolder),
        ];

        let w = nav_r.width as usize;
        for (idx, (icon, raw_label, count, active, click)) in nav_items.into_iter().enumerate() {
            let y = nav_r.y + idx as u16;
            if y >= nav_r.y + nav_r.height {
                break;
            }
            let row_rect = Rect {
                x: nav_r.x,
                y,
                width: nav_r.width,
                height: 1,
            };
            hits.buttons.push((row_rect, click));

            let cnt_str = count.map(|n| format!("{n}")).unwrap_or_default();
            // Fixed prefix: "▎ ♪ " = 4 cells, suffix: " {cnt} " = cnt_str.len() + 2
            let max_lbl = w.saturating_sub(4 + cnt_str.len() + 2);
            let mut label = String::new();
            let mut lbl_w = 0usize;
            for ch in raw_label.chars() {
                let cw = char_width(ch);
                if lbl_w + cw > max_lbl {
                    if max_lbl > 1 {
                        label.pop();
                        label.push('…');
                    }
                    break;
                }
                label.push(ch);
                lbl_w += cw;
            }
            let actual_lbl_w = display_width(&label);
            let pad = w.saturating_sub(4 + actual_lbl_w + cnt_str.len() + 1);
            let prefix = if active { "▎" } else { " " };

            let line = if active {
                Line::from(vec![
                    Span::styled(prefix, Style::new().fg(self.theme.teal).bg(self.theme.bg_highlight).bold()),
                    Span::styled(format!(" {icon} "), Style::new().fg(self.theme.teal).bg(self.theme.bg_highlight).bold()),
                    Span::styled(label, Style::new().fg(self.theme.text_primary).bg(self.theme.bg_highlight).bold()),
                    Span::styled(" ".repeat(pad), Style::new().bg(self.theme.bg_highlight)),
                    Span::styled(format!("{cnt_str} "), Style::new().fg(self.theme.teal).bg(self.theme.bg_highlight)),
                ])
            } else {
                Line::from(vec![
                    Span::raw(prefix),
                    Span::styled(format!(" {icon} "), Style::new().fg(self.theme.text_muted)),
                    Span::styled(label, Style::new().fg(self.theme.text_primary)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(format!("{cnt_str} "), Style::new().fg(self.theme.text_muted)),
                ])
            };
            f.render_widget(Paragraph::new(line), row_rect);
        }
    }

    fn draw_right_panel(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let eq_name = self.eq_preset_name().unwrap_or(s.off);
        let eq_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if self.eq_preset.is_some() {
                self.theme.accent
            } else {
                self.theme.border_muted
            })
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
            .title(Line::from(" EQUALIZER ").fg(self.theme.teal).bold())
            .title(Line::from(format!(" {eq_name} ")).fg(self.theme.accent).right_aligned());
        let eq_in = eq_block.inner(area);
        f.render_widget(eq_block, area);
        if eq_in.height < 8 || eq_in.width < 24 {
            return;
        }

        // Extract 10 band gains in dB for the visual bar graph
        let gains: [f32; 10] = match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => eq::PRESETS[i].gains_db,
            Some(_) => {
                let mut g = [0.0_f32; 10];
                if let Some((_, p)) = &self.custom_eq {
                    for (slot, band) in g.iter_mut().zip(p.bands.iter()) {
                        *slot = band.gain_db;
                    }
                }
                g
            }
            None => [0.0_f32; 10],
        };

        let mode_lbl = match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => "Graphic 10-band",
            Some(_) => {
                if self.custom_eq.as_ref().is_some_and(|(_, p)| p.parametric) {
                    "Parametric"
                } else {
                    "Graphic"
                }
            }
            None => "Bypass",
        };

        const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let is_playing = self.pb.current().is_some() && !self.pb.is_paused();
        let spec = self.pb.spectrum();
        let bar_rows = (eq_in.height.saturating_sub(7) as usize).clamp(5, 10);
        let mut eq_lines: Vec<Line> = Vec::with_capacity(bar_rows + 7);
        eq_lines.push(Line::from(vec![
            Span::styled(" Mode   ", Style::new().fg(self.theme.text_muted)),
            Span::styled(mode_lbl, Style::new().fg(self.theme.text_primary).bold()),
        ]));
        eq_lines.push(Line::from(""));

        for row in (0..bar_rows).rev() {
            let mut spans = vec![Span::raw(" ")];
            for (bi, &db) in gains.iter().enumerate() {
                let norm = if is_playing {
                    let curve_bias = ((db + 6.0) / 12.0).clamp(0.0, 1.0);
                    (spec[bi] * 0.85 + curve_bias * 0.25).clamp(0.05, 1.0)
                } else {
                    ((db + 6.0) / 12.0).clamp(0.0, 1.0)
                };
                let total_eighths = (norm * (bar_rows * 8) as f32).round() as usize;
                let row_base = row * 8;
                let fill = total_eighths.saturating_sub(row_base).min(8);
                let ch = BLOCKS[fill];
                let col = if is_playing {
                    if row + 1 == bar_rows {
                        self.theme.emerald
                    } else if db > 0.25 {
                        self.theme.teal
                    } else if db < -0.25 {
                        self.theme.accent
                    } else {
                        self.theme.teal
                    }
                } else if self.eq_preset.is_none() {
                    self.theme.border_muted
                } else if db > 0.25 {
                    self.theme.teal
                } else if db < -0.25 {
                    self.theme.accent
                } else {
                    self.theme.text_muted
                };
                spans.push(Span::styled(format!("{ch}{ch}"), Style::new().fg(col)));
                spans.push(Span::raw(" "));
            }
            eq_lines.push(Line::from(spans));
        }
        eq_lines.push(Line::from(Span::styled(
            " 31 62 12 25 50 1K 2K 4K 8K 16",
            Style::new().fg(self.theme.text_muted),
        )));
        eq_lines.push(Line::from(""));
        eq_lines.push(Line::from(vec![
            Span::styled(" Preamp ", Style::new().fg(self.theme.text_muted)),
            Span::styled(
                format!("{:+.1} dB", self.eq_preamp_db),
                Style::new().fg(self.theme.teal).bold(),
            ),
            Span::styled("  [ / ]", Style::new().fg(self.theme.text_muted)),
        ]));
        eq_lines.push(Line::from(""));
        let lmt_pill = if self.eq_limiter {
            Span::styled(" [L] LMT ON ", Style::new().fg(self.theme.bg_base).bg(self.theme.emerald).bold())
        } else {
            Span::styled(" [L] LMT OFF ", Style::new().fg(self.theme.text_muted).bg(self.theme.bg_highlight))
        };
        let btn_line_idx = eq_lines.len() as u16;
        eq_lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(" [P] Presets ", Style::new().fg(self.theme.text_primary).bg(self.theme.bg_highlight)),
            Span::raw(" "),
            lmt_pill,
        ]));
        f.render_widget(Paragraph::new(eq_lines), eq_in);

        let btn_y = eq_in.y + btn_line_idx;
        if btn_y < eq_in.y + eq_in.height {
            hits.buttons.push((
                Rect {
                    x: eq_in.x + 1,
                    y: btn_y,
                    width: 13,
                    height: 1,
                },
                Click::OpenEqPresets,
            ));
            hits.buttons.push((
                Rect {
                    x: eq_in.x + 15,
                    y: btn_y,
                    width: 13,
                    height: 1,
                },
                Click::ToggleLimiter,
            ));
        }
    }

    fn draw_eq_browser(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let t = self.theme;
        let Some(b) = self.eq_browser.as_mut() else {
            return;
        };
        let w = 82.min(area.width.saturating_sub(2)).max(40.min(area.width));
        let h = area.height.saturating_sub(4).clamp(10, 26).min(area.height);
        let r = Rect {
            x: area.x + (area.width.saturating_sub(w)) / 2,
            y: area.y + (area.height.saturating_sub(h)) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        let title = format!(" EQ Presets ({}) ", b.total_catalog_count());
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(t.accent)
            .style(Style::new().bg(t.bg_surface).fg(t.text_primary))
            .title(Line::from(title).fg(t.teal).bold())
            .title_bottom(
                Line::from(" Type to search · Hover/↑↓ preview · Enter apply · Esc cancel ")
                    .fg(t.text_muted),
            );
        hits.eq_presets_modal = r;
        let inner = block.inner(r);
        f.render_widget(block, r);
        if inner.height < 4 {
            return;
        }
        let [search_r, _, list_r] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);

        let search_line = if b.query.is_empty() {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(t.teal).bold()),
                Span::styled(
                    "Search headphones or preset (e.g. Sony, Sennheiser, PA-CEQ, Bass)…",
                    Style::new().fg(t.text_muted),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(t.teal).bold()),
                Span::styled(b.query.clone(), Style::new().fg(t.text_primary).bold()),
                Span::styled("▏", Style::new().fg(t.teal)),
                Span::styled(
                    format!("  ({} shown)", b.results.len()),
                    Style::new().fg(t.text_muted),
                ),
            ])
        };
        f.render_widget(Paragraph::new(search_line), search_r);

        hits.eq_presets_open = true;
        hits.eq_presets_list = list_r;
        let inner_w = list_r.width as usize;
        let items: Vec<ListItem> = b
            .results
            .iter()
            .map(|item| {
                let mode = if item.preset.parametric { "PARAM" } else { "GRAPH" };
                let mode_col = if item.preset.parametric { t.accent } else { t.teal };
                let right = format!(" {} ({}b) ", mode, item.preset.bands.len());
                let room = inner_w.saturating_sub(right.len() + 2);
                let mut name: String = item.name.chars().take(room).collect();
                if item.name.chars().count() > room && room > 1 {
                    name.pop();
                    name.push('…');
                }
                let pad = room.saturating_sub(name.chars().count());
                ListItem::new(Line::from(vec![
                    Span::raw(" "),
                    Span::styled(name, Style::new().fg(t.text_primary)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(right, Style::new().fg(mode_col).bold()),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items)
                .style(Style::new().bg(t.bg_surface).fg(t.text_primary))
                .highlight_style(
                    Style::new()
                        .bg(t.bg_highlight)
                        .fg(t.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
            list_r,
            &mut b.state,
        );
        hits.eq_presets_offset = b.state.offset();
        let total = b.results.len();
        let offset = b.state.offset();
        render_list_scrollbar(f, r, list_r, total, offset, t.accent, t);
    }

    fn draw_search(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let active = self.focus == Focus::Search;
        let border = if active { self.theme.teal } else { self.theme.border_muted };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary));
        let inner = block.inner(area);
        f.render_widget(block, area);

        let (hint, click) = if !self.query.is_empty() || self.lib.view != View::Library {
            (s.btn_clear, Click::ClearSearch)
        } else {
            (s.btn_commands, Click::OpenCommands)
        };
        let hw = display_width(hint) as u16;
        let left_w = inner.width.saturating_sub(hw + 1);
        let left_r = Rect {
            width: left_w,
            ..inner
        };
        let right_r = Rect {
            x: inner.x + left_w + 1,
            width: hw.min(inner.width),
            ..inner
        };
        hits.buttons.push((right_r, click));
        hits.buttons.push((left_r, Click::Search));

        let body = if self.query.is_empty() && !active {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled(s.search_placeholder, Style::new().fg(self.theme.text_muted)),
            ])
        } else {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled(self.query.clone(), Style::new().fg(self.theme.text_primary)),
                if active {
                    Span::styled("▏", Style::new().fg(self.theme.teal))
                } else {
                    Span::raw("")
                },
            ])
        };
        f.render_widget(Paragraph::new(body), left_r);
        f.render_widget(
            Paragraph::new(Span::styled(hint, Style::new().fg(self.theme.teal).bold())),
            right_r,
        );
    }

    fn draw_commands(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
            .title(Line::from(" COMMANDS ").fg(self.theme.accent).bold());
        hits.commands = block.inner(area);

        let cmds = self.matching_commands();
        let items: Vec<ListItem> = cmds
            .iter()
            .map(|c| {
                let tag = format!("[{}]", (c.tag)(s));
                let tag_pad = 12usize.saturating_sub(display_width(&tag));
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!(" {tag}{}", " ".repeat(tag_pad)),
                        Style::new().fg(c.color).bold(),
                    ),
                    Span::styled(
                        format!("{:<12} ", c.name),
                        Style::new().fg(self.theme.text_primary).bold(),
                    ),
                    Span::styled((c.desc)(s), Style::new().fg(self.theme.text_muted)),
                ]))
            })
            .collect();
        let total = cmds.len();
        f.render_stateful_widget(
            List::new(items).block(block).highlight_style(
                Style::new()
                    .bg(self.theme.bg_highlight)
                    .fg(self.theme.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            area,
            &mut self.palette.state,
        );
        hits.commands_offset = self.palette.state.offset();
        render_list_scrollbar(
            f,
            area,
            hits.commands,
            total,
            hits.commands_offset,
            self.theme.accent,
            self.theme,
        );
    }

    fn draw_list(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let title = match self.lib.view {
            View::Library => s.view_library,
            View::Favorites => s.view_favorites,
            View::History => s.view_history,
            View::Settings => s.settings_title,
        };
        let count = format!(" {} ", self.lib.visible.len());
        let border = if self.focus == Focus::Main {
            self.theme.border_muted
        } else {
            self.theme.border_dim
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
            .title(Line::from(format!(" {title} ")).fg(self.theme.text_primary).bold())
            .title(Line::from(count).fg(self.theme.teal).bold().right_aligned());
        if self.lib.view != View::Library {
            block = block.title_bottom(
                Line::from(format!(" {} ", s.list_back_hint))
                    .fg(self.theme.text_muted)
                    .right_aligned(),
            );
        }
        let inner = block.inner(area);
        f.render_widget(block, area);

        if self.lib.visible.is_empty() {
            let msg = match self.lib.view {
                View::Favorites => s.empty_favorites,
                View::History => s.empty_history,
                _ if self.lib.songs.is_empty() => s.empty_folder,
                _ => s.empty_search,
            };
            f.render_widget(
                Paragraph::new(Span::styled(msg, Style::new().fg(self.theme.text_muted)))
                    .alignment(Alignment::Center),
                inner,
            );
            hits.list = inner;
            return;
        }

        // Table header row (# | Title | Format)
        let [hdr_r, list_r] = if inner.height >= 3 {
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner)
        } else {
            [Rect::default(), inner]
        };
        hits.list = list_r;

        let inner_w = list_r.width as usize;
        if hdr_r.height == 1 {
            let hdr_pad = inner_w.saturating_sub(14);
            let hdr = Line::from(vec![
                Span::styled("  #   ", Style::new().fg(self.theme.text_muted)),
                Span::styled("TITLE", Style::new().fg(self.theme.text_muted)),
                Span::raw(" ".repeat(hdr_pad)),
                Span::styled("FMT ", Style::new().fg(self.theme.text_muted)),
            ]);
            f.render_widget(Paragraph::new(hdr), hdr_r);
        }

        let selected_idx = self.lib.list_state.selected();
        let spec = self.pb.spectrum();
        let paused = self.pb.is_paused();
        const MINI3: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let live_eq_icon: String = if paused {
            "❚❚ ".into()
        } else {
            format!(
                "{}{}{} ",
                MINI3[(spec[1] * 7.0).round().clamp(0.0, 7.0) as usize],
                MINI3[(spec[4] * 7.0).round().clamp(0.0, 7.0) as usize],
                MINI3[(spec[7] * 7.0).round().clamp(0.0, 7.0) as usize],
            )
        };
        let items: Vec<ListItem> = self
            .lib
            .visible
            .iter()
            .enumerate()
            .map(|(row_idx, &i)| {
                let song = &self.lib.songs[i];
                let playing = self.pb.current() == Some(i);
                let fav = self.lib.favorites.contains(&song.path);
                let is_sel = selected_idx == Some(row_idx);

                let bar = if is_sel {
                    Span::styled("▎", Style::new().fg(self.theme.accent).bold())
                } else {
                    Span::raw(" ")
                };
                let num = if playing {
                    Span::styled(live_eq_icon.clone(), Style::new().fg(self.theme.emerald).bold())
                } else {
                    Span::styled(format!("{:>3} ", row_idx + 1), Style::new().fg(self.theme.text_muted))
                };
                let star = if fav {
                    Span::styled("★ ", Style::new().fg(self.theme.amber))
                } else {
                    Span::raw("  ")
                };
                let tag = format!(" {} ", song.ext);
                let tag_col = match song.ext.as_str() {
                    "FLAC" => self.theme.teal,
                    "WAV" => self.theme.emerald,
                    _ => self.theme.accent,
                };
                let room = inner_w.saturating_sub(1 + 4 + 2 + tag.len() + 1);
                let mut name: String = song.title.chars().take(room).collect();
                if song.title.chars().count() > room && room > 1 {
                    name.pop();
                    name.push('…');
                }
                let pad = room.saturating_sub(name.chars().count());
                let title_style = if playing {
                    Style::new().fg(self.theme.emerald).bold()
                } else if is_sel {
                    Style::new().fg(self.theme.text_primary).bold()
                } else {
                    Style::new().fg(self.theme.text_primary)
                };
                ListItem::new(Line::from(vec![
                    bar,
                    num,
                    Span::styled(name, title_style),
                    Span::raw(" ".repeat(pad + 1)),
                    star,
                    Span::styled(tag, Style::new().fg(tag_col).bold()),
                ]))
            })
            .collect();

        f.render_stateful_widget(
            List::new(items).highlight_style(
                Style::new()
                    .bg(self.theme.bg_highlight)
                    .fg(self.theme.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            list_r,
            &mut self.lib.list_state,
        );
        hits.list_offset = self.lib.list_state.offset();
        render_list_scrollbar(
            f,
            area,
            list_r,
            self.lib.visible.len(),
            hits.list_offset,
            border,
            self.theme,
        );
    }

    fn draw_settings(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
            .title(Line::from(format!(" {} ", s.settings_title)).fg(self.theme.accent).bold())
            .title_bottom(
                Line::from(format!(" {} ", s.settings_hint))
                    .fg(self.theme.text_muted)
                    .right_aligned(),
            );
        let inner = block.inner(area);
        f.render_widget(block, area);

        let [tabs_r, _, rows_r] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);

        // Tabs
        let t0 = if self.settings.tab == 0 {
            Span::styled(s.tab_playback, Style::new().fg(self.theme.teal).bold().underlined())
        } else {
            Span::styled(s.tab_playback, Style::new().dark_gray())
        };
        let t1 = if self.settings.tab == 1 {
            Span::styled(s.tab_library, Style::new().fg(self.theme.teal).bold().underlined())
        } else {
            Span::styled(s.tab_library, Style::new().dark_gray())
        };
        let t0_w = display_width(s.tab_playback) as u16;
        let t1_w = display_width(s.tab_library) as u16;
        let back = Span::styled(s.btn_back, Style::new().fg(self.theme.teal));
        hits.buttons.push((
            Rect {
                x: tabs_r.x + 1,
                y: tabs_r.y,
                width: t0_w,
                height: 1,
            },
            Click::SettingsTab(0),
        ));
        hits.buttons.push((
            Rect {
                x: tabs_r.x + 1 + t0_w + 2,
                y: tabs_r.y,
                width: t1_w,
                height: 1,
            },
            Click::SettingsTab(1),
        ));
        let bw = display_width(s.btn_back) as u16;
        let br = Rect {
            x: tabs_r.x + tabs_r.width.saturating_sub(bw + 1),
            y: tabs_r.y,
            width: bw,
            height: 1,
        };
        hits.buttons.push((br, Click::BackToLibrary));
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::raw(" "), t0, Span::raw("  "), t1])),
            tabs_r,
        );
        f.render_widget(Paragraph::new(back), br);

        let dir_str = self
            .dir
            .as_ref()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| s.none.into());
        let rows: Vec<(&str, String)> = if self.settings.tab == 0 {
            vec![
                (s.set_repeat, self.pb.repeat.label(s).into()),
                (
                    s.set_shuffle,
                    if self.pb.shuffle { s.on } else { s.off }.into(),
                ),
                (
                    s.set_volume,
                    format!("{}%", (self.pb.volume() * 100.0).round() as u32),
                ),
                (s.set_language, format!("‹ {} ›", self.lang.display_name())),
                (s.set_theme, format!("‹ {} ›", self.theme_mode.key())),
                (
                    s.set_equalizer,
                    self.eq_preset_name().unwrap_or(s.off).into(),
                ),
                (
                    s.set_eq_limiter,
                    if self.eq_limiter { s.on } else { s.off }.into(),
                ),
                (s.set_eq_preamp, format!("{:+.1} dB", self.eq_preamp_db)),
            ]
        } else {
            vec![
                (s.set_folder, dir_str),
                (
                    s.set_clear_hist,
                    format!("{} {}", self.lib.history.len(), s.tracks_suffix),
                ),
                (
                    s.set_clear_fav,
                    format!("{} {}", self.lib.favorites.len(), s.tracks_suffix),
                ),
            ]
        };

        hits.settings_rows = rows_r;
        let w = rows_r.width as usize;
        let lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .map(|(idx, (k, v))| {
                let sel = idx == self.settings.row;
                let kw = display_width(k);
                let max_v = w.saturating_sub(kw + 4);
                let val: String = if display_width(&v) > max_v && max_v > 1 {
                    let mut acc = 0usize;
                    let mut tail: Vec<char> = vec![];
                    for c in v.chars().rev() {
                        let cw = char_width(c);
                        if acc + cw > max_v - 1 {
                            break;
                        }
                        acc += cw;
                        tail.push(c);
                    }
                    format!("…{}", tail.into_iter().rev().collect::<String>())
                } else {
                    v
                };
                let pad = w.saturating_sub(kw + display_width(&val) + 2);
                if sel {
                    Line::from(vec![
                        Span::styled(
                            format!(" {k}"),
                            Style::new().bg(self.theme.accent).fg(Color::White).bold(),
                        ),
                        Span::styled(" ".repeat(pad), Style::new().bg(self.theme.accent)),
                        Span::styled(
                            format!("{val} "),
                            Style::new().bg(self.theme.accent).fg(Color::White).bold(),
                        ),
                    ])
                } else {
                    Line::from(vec![
                        Span::raw(format!(" {k}")),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(format!("{val} "), Style::new().fg(self.theme.teal).bold()),
                    ])
                }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), rows_r);
    }

    fn draw_now_playing(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.border_muted)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 2 || inner.width < 20 {
            return;
        }

        if let Some(msg) = &self.message {
            let text = msg.text(self.lang.strings());
            f.render_widget(Paragraph::new(text.red()), inner);
            return;
        }

        let [left_c, center_c, right_c] = Layout::horizontal([
            Constraint::Percentage(28),
            Constraint::Percentage(46),
            Constraint::Percentage(26),
        ])
        .areas(inner);

        // ── Left: Track info ──
        if let Some(i) = self.pb.current() {
            let song = &self.lib.songs[i];
            let playing = !self.pb.is_paused();
            let max_t = left_c.width.saturating_sub(4) as usize;
            let mut title: String = song.title.chars().take(max_t).collect();
            if song.title.chars().count() > max_t && max_t > 2 {
                title.pop();
                title.push('…');
            }
            let info = vec![
                Line::from(vec![
                    Span::styled(
                        if playing { " ♪ " } else { " ❚❚ " },
                        Style::new().fg(if playing { self.theme.emerald } else { self.theme.amber }).bold(),
                    ),
                    Span::styled(title, Style::new().fg(self.theme.text_primary).bold()),
                ]),
                Line::from(vec![
                    Span::styled(format!("   {} ", song.ext), Style::new().fg(self.theme.teal)),
                    Span::styled(
                        if playing { "• Playing" } else { "• Paused" },
                        Style::new().fg(self.theme.text_muted),
                    ),
                ]),
            ];
            f.render_widget(Paragraph::new(info), left_c);
        } else {
            let idle = vec![
                Line::from(Span::styled(" ♪ MusicBox", Style::new().fg(self.theme.text_muted).bold())),
                Line::from(Span::styled("   Ready", Style::new().fg(self.theme.border_muted))),
            ];
            f.render_widget(Paragraph::new(idle), left_c);
        }

        // ── Center: Transport controls + sleek thin scrubber ──
        let [ctrl_r, scrub_r] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(center_c);
        let playing = self.pb.current().is_some() && !self.pb.is_paused();
        let fav = self
            .pb
            .current()
            .is_some_and(|i| self.lib.favorites.contains(&self.lib.songs[i].path));
        let shuf_col = if self.pb.shuffle { self.theme.teal } else { self.theme.text_muted };
        let rep_col = match self.pb.repeat {
            playback::Repeat::Off => self.theme.text_muted,
            _ => self.theme.teal,
        };
        let rep_lbl = match self.pb.repeat {
            playback::Repeat::One => "↻1",
            _ => "↻ ",
        };

        let controls: [(&str, Click, Color, u16); 6] = [
            ("⇄", Click::ToggleShuffle, shuf_col, 1),
            ("|◀", Click::Prev, self.theme.text_primary, 2),
            (
                if playing { " ❚❚ " } else { " ▶  " },
                Click::PlayPause,
                if playing { self.theme.emerald } else { self.theme.teal },
                4,
            ),
            ("▶|", Click::Next, self.theme.text_primary, 2),
            (rep_lbl.trim_end(), Click::CycleRepeat, rep_col, rep_lbl.trim_end().chars().count() as u16),
            (
                if fav { "★" } else { "☆" },
                Click::StarCurrent,
                if fav { self.theme.amber } else { self.theme.text_muted },
                1,
            ),
        ];
        let total_ctrl_w: u16 = controls.iter().map(|(_, _, _, w)| w + 2).sum::<u16>().saturating_sub(2);
        let mut cx = ctrl_r.x + ctrl_r.width.saturating_sub(total_ctrl_w) / 2;
        let mut ctrl_spans = vec![];
        for (idx, (lbl, click, col, w)) in controls.into_iter().enumerate() {
            hits.buttons.push((
                Rect {
                    x: cx,
                    y: ctrl_r.y,
                    width: w,
                    height: 1,
                },
                click,
            ));
            let st = if idx == 2 {
                Style::new().bg(col).fg(self.theme.bg_base).bold()
            } else {
                Style::new().fg(col).bold()
            };
            ctrl_spans.push(Span::styled(lbl, st));
            if idx + 1 < 6 {
                ctrl_spans.push(Span::raw("  "));
            }
            cx += w + 2;
        }
        let ctrl_start = ctrl_r.x + ctrl_r.width.saturating_sub(total_ctrl_w) / 2;
        f.render_widget(
            Paragraph::new(Line::from(ctrl_spans)),
            Rect {
                x: ctrl_start,
                width: ctrl_r.width.saturating_sub(ctrl_start - ctrl_r.x),
                ..ctrl_r
            },
        );

        // Thin modern line scrubber with pixel-centered box-drawing thumb: 0:19 ━━━━━━╋────────── 2:45
        let pos = self.pb.position();
        let pos_s = fmt_time(pos);
        let tot_s = self
            .pb
            .total()
            .map(fmt_time)
            .unwrap_or_else(|| "--:--".into());
        let ratio = self
            .pb
            .total()
            .filter(|t| !t.is_zero())
            .map(|t| (pos.as_secs_f64() / t.as_secs_f64()).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let bar_w = scrub_r
            .width
            .saturating_sub((pos_s.len() + tot_s.len() + 2) as u16) as usize;
        let bar_x = scrub_r.x + pos_s.len() as u16 + 1;
        hits.gauge = Rect {
            x: bar_x,
            y: scrub_r.y,
            width: bar_w as u16,
            height: 1,
        };
        let filled = ((ratio * bar_w.saturating_sub(1) as f64).round() as usize).min(bar_w.saturating_sub(1));
        let remain = bar_w.saturating_sub(filled + 1);
        let scrub_line = if bar_w >= 3 {
            Line::from(vec![
                Span::styled(format!("{pos_s} "), Style::new().fg(self.theme.text_muted)),
                Span::styled("━".repeat(filled), Style::new().fg(self.theme.teal)),
                Span::styled("╋", Style::new().fg(self.theme.text_primary).bold()),
                Span::styled("─".repeat(remain), Style::new().fg(self.theme.border_muted)),
                Span::styled(format!(" {tot_s}"), Style::new().fg(self.theme.text_muted)),
            ])
        } else {
            Line::from(Span::styled(
                format!("{pos_s} / {tot_s}"),
                Style::new().fg(self.theme.text_muted),
            ))
        };
        f.render_widget(Paragraph::new(scrub_line), scrub_r);

        // ── Right: Clean Volume slider only (EQ lives in right panel) ──
        let [_, vol_row] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(right_c);
        let vol_pct = (self.pb.volume() * 100.0).round() as u32;
        let vbar_w = vol_row.width.saturating_sub(11).min(12) as usize;
        let vfilled = ((self.pb.volume() as f64 * vbar_w as f64).round() as usize).min(vbar_w);
        let vremain = vbar_w.saturating_sub(vfilled);
        let vol_txt = format!(" {:>3}%", vol_pct);
        let total_vw = (4 + vbar_w + vol_txt.len()) as u16;
        let vx = vol_row.x + vol_row.width.saturating_sub(total_vw);
        hits.buttons.push((
            Rect {
                x: vx,
                y: vol_row.y,
                width: 2,
                height: 1,
            },
            Click::VolDown,
        ));
        hits.buttons.push((
            Rect {
                x: vx + 2 + vbar_w as u16,
                y: vol_row.y,
                width: 2,
                height: 1,
            },
            Click::VolUp,
        ));
        let vol_line = Line::from(vec![
            Span::styled("- ", Style::new().fg(self.theme.text_muted).bold()),
            Span::styled("━".repeat(vfilled), Style::new().fg(self.theme.teal)),
            Span::styled("─".repeat(vremain), Style::new().fg(self.theme.border_muted)),
            Span::styled(" +", Style::new().fg(self.theme.text_muted).bold()),
            Span::styled(vol_txt, Style::new().fg(self.theme.text_primary)),
        ]);
        f.render_widget(
            Paragraph::new(vol_line),
            Rect {
                x: vx,
                width: vol_row.width.saturating_sub(vx - vol_row.x),
                ..vol_row
            },
        );
    }

    fn draw_footer(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let items: [(&str, &str, Click); 5] = [
            ("/", s.foot_commands, Click::OpenCommands),
            ("f", s.foot_favorite, Click::FavoriteKey),
            ("e", s.foot_equalizer, Click::CycleEqualizer),
            ("?", s.foot_help, Click::HelpKey),
            ("q", s.foot_quit, Click::QuitKey),
        ];
        let total_w: usize = items
            .iter()
            .map(|(k, d, _)| k.len() + display_width(d) + 6)
            .sum();
        let mut x = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        let mut spans = vec![];
        for (k, d, click) in items {
            let w = (k.len() + display_width(d) + 3) as u16;
            hits.buttons.push((
                Rect {
                    x,
                    y: area.y,
                    width: w,
                    height: 1,
                },
                click,
            ));
            spans.push(Span::styled("[", Style::new().dark_gray()));
            spans.push(Span::styled(k, Style::new().fg(self.theme.amber).bold()));
            spans.push(Span::styled("] ", Style::new().dark_gray()));
            spans.push(Span::raw(d));
            spans.push(Span::raw("   "));
            x += w + 3;
        }
        let start = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: start,
                width: area.width.saturating_sub(start - area.x),
                ..area
            },
        );
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let s = self.lang.strings();
        let lines: Vec<Line> = s
            .help_rows
            .iter()
            .map(|(k, d)| {
                let pad = 19usize.saturating_sub(display_width(k));
                Line::from(vec![
                    Span::styled(
                        format!("{k}{}", " ".repeat(pad)),
                        Style::new().fg(self.theme.teal).bold(),
                    ),
                    Span::raw(*d),
                ])
            })
            .collect();
        let w = 78.min(area.width);
        let h = (s.help_rows.len() as u16 + 2).min(area.height);
        let r = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(lines)
                .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(self.theme.accent)
                        .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
                        .title(Line::from(s.help_title).fg(self.theme.teal).bold()),
                ),
            r,
        );
    }

    fn draw_picker(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let w = 74.min(area.width);
        let h = area.height.saturating_sub(4).clamp(8, 26).min(area.height);
        let r = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(Style::new().bg(self.theme.bg_surface).fg(self.theme.text_primary))
            .title(Line::from(s.picker_title).fg(self.theme.teal).bold())
            .title_bottom(Line::from(s.picker_hint).fg(self.theme.text_muted));
        let inner = block.inner(r);
        f.render_widget(block, r);
        let [head, list, button] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        f.render_widget(
            Paragraph::new(vec![
                Line::from(p.cwd.to_string_lossy().to_string())
                    .fg(self.theme.accent)
                    .bold(),
                Line::from(format!("{} {}", p.audio_count, s.picker_audio_suffix)).fg(self.theme.teal),
            ]),
            head,
        );

        hits.picker_open = true;
        hits.picker_list = list;
        let items: Vec<ListItem> = p
            .entries
            .iter()
            .map(|(name, _)| {
                if name == ".." {
                    ListItem::new(Line::from(s.picker_parent).dark_gray())
                } else {
                    ListItem::new(Line::from(vec![
                        Span::styled("▸ ", Style::new().fg(self.theme.accent)),
                        Span::raw(format!("{name}/")),
                    ]))
                }
            })
            .collect();
        f.render_stateful_widget(
            List::new(items).highlight_style(
                Style::new()
                    .bg(self.theme.accent)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            list,
            &mut p.state,
        );
        hits.picker_offset = p.state.offset();
        let total = p.entries.len();
        let offset = p.state.offset();
        render_list_scrollbar(f, r, list, total, offset, self.theme.accent, self.theme);

        let label = s.picker_select;
        let bw = display_width(label) as u16;
        hits.picker_select = Rect {
            x: button.x + (button.width.saturating_sub(bw)) / 2,
            width: bw.min(button.width),
            ..button
        };
        f.render_widget(
            Paragraph::new(Span::styled(label, Style::new().fg(self.theme.accent).bold())),
            hits.picker_select,
        );
    }
}

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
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
            assert_eq!(app.eq_browser.as_ref().unwrap().state.selected(), Some(expected));
        }
        for expected in [3, 2, 1, 0, 0] {
            wheel(&mut app, false);
            assert_eq!(app.eq_browser.as_ref().unwrap().state.selected(), Some(expected));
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
