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
    widgets::{Block, BorderType, Borders, Clear, Gauge, List, ListItem, Paragraph},
    DefaultTerminal, Frame,
};
mod audio;
mod config;
pub mod eq;
mod hitmap;
mod i18n;
mod library;
mod palette;
mod picker;
mod playback;
mod settings;

use audio::{AudioBackend, RodioAdapter};
use config::{Config, ConfigStore, FileConfigStore, MemoryConfigStore};
use hitmap::{Click, HitMap, HitTarget};
use i18n::{char_width, display_width, Lang, Strings};
use library::{scan, LibraryView, View};
use palette::{Cmd, CommandPalette};
use picker::{Picker, PickerOutcome};
use playback::{Playback, Step};
use settings::{SettingAction, SettingsPanel};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ACCENT: Color = Color::Rgb(118, 92, 232);
const TEAL: Color = Color::Rgb(0, 128, 138);
const AMBER: Color = Color::Rgb(190, 100, 20);
const DOUBLE_CLICK: Duration = Duration::from_millis(450);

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
    message: Option<Notice>,
    show_help: bool,
    quit: bool,
    dir: Option<PathBuf>,
    picker: Option<Picker>,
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
        let mut app = App {
            lib: LibraryView::new(cfg.favorites, cfg.history),
            palette: CommandPalette::new(),
            settings: SettingsPanel::default(),
            focus: Focus::Main,
            query: String::new(),
            pb: Playback::new(backend, cfg.volume, cfg.repeat, cfg.shuffle, seed),
            store,
            lang: cfg.lang,
            message: None,
            show_help: false,
            quit: false,
            dir: None,
            picker: None,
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
            Some(d) => app.load_dir(d),
            None => app.open_picker(),
        }
        app
    }

    fn save_config(&self) {
        let eq_preset = self
            .eq_preset
            .filter(|&i| i < eq::PRESETS.len())
            .map(|i| eq::PRESETS[i].name.to_string());
        self.store.save(&Config {
            dir: self.dir.clone(),
            volume: self.pb.volume(),
            repeat: self.pb.repeat,
            shuffle: self.pb.shuffle,
            lang: self.lang,
            favorites: self.lib.favorites.iter().cloned().collect(),
            history: self.lib.history.clone(),
            eq_preset,
            eq_preamp_db: self.eq_preamp_db,
            eq_headroom_db: self.eq_headroom_db,
            eq_limiter: self.eq_limiter,
        });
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

    fn cycle_equalizer(&mut self) {
        let total = eq::PRESETS.len() + usize::from(self.custom_eq.is_some());
        self.eq_preset = match self.eq_preset {
            None => Some(0),
            Some(i) if i + 1 < total => Some(i + 1),
            Some(_) => None,
        };
        match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => self.pb.set_equalizer(Some(&eq::PRESETS[i])),
            Some(_) => {
                let preset = self.custom_eq.as_ref().map(|(_, p)| p);
                self.pb.set_equalizer_preset(preset);
            }
            None => self.pb.set_equalizer(None),
        }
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
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        if self.picker.is_some() {
            self.picker_mouse(m);
            return;
        }
        if self.show_help {
            if matches!(m.kind, MouseEventKind::Down(_)) {
                self.show_help = false;
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                if self.is_slash_mode() {
                    self.move_cmd(-1);
                } else if self.lib.view != View::Settings {
                    self.lib.move_selection(-3);
                }
            }
            MouseEventKind::ScrollDown => {
                if self.is_slash_mode() {
                    self.move_cmd(1);
                } else if self.lib.view != View::Settings {
                    self.lib.move_selection(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(target) = self.hits.hit_test(m.column, m.row) {
                    self.on_hit(target);
                }
            }
            _ => {}
        }
    }

    fn picker_mouse(&mut self, m: MouseEvent) {
        let target = self.hits.hit_test(m.column, m.row);
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let outcome = match (m.kind, target) {
            (MouseEventKind::ScrollUp, _) => {
                p.move_sel(-3);
                PickerOutcome::None
            }
            (MouseEventKind::ScrollDown, _) => {
                p.move_sel(3);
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

    fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.picker.is_some() {
            self.picker_key(code);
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
            KeyCode::Char('s') => self.pb.stop(),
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

        let width = area.width.min(72);
        let col = |r: Rect| Rect {
            x: r.x + (r.width.saturating_sub(width)) / 2,
            width: width.min(r.width),
            ..r
        };

        let show_banner = area.height >= 22;
        let show_now = self.pb.current().is_some() || self.message.is_some();
        let banner_h: u16 = if show_banner { 7 } else { 0 };
        // The bordered player needs two inner rows: title and progress gauge.
        let now_h: u16 = if show_now { 4 } else { 0 };
        let main_h: u16 = if self.is_slash_mode() || self.lib.view == View::Settings {
            9
        } else {
            area.height
                .saturating_sub(banner_h + now_h + 6)
                .clamp(6, 13)
        };
        let content_h = banner_h + 3 + 1 + main_h + if show_now { now_h + 1 } else { 0 };
        let top_pad = area.height.saturating_sub(content_h + 2) / 2;

        let [_, banner, search, _, main, _, now, _, footer] = Layout::vertical([
            Constraint::Length(top_pad),
            Constraint::Length(banner_h),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(main_h),
            Constraint::Min(0),
            Constraint::Length(now_h),
            Constraint::Length(if show_now { 1 } else { 0 }),
            Constraint::Length(1),
        ])
        .areas(area);

        if show_banner {
            self.draw_banner(f, col(banner));
        }
        self.draw_search(f, &mut hits, col(search));
        if self.is_slash_mode() {
            self.draw_commands(f, &mut hits, col(main));
        } else if self.lib.view == View::Settings {
            self.draw_settings(f, &mut hits, col(main));
        } else {
            self.draw_list(f, &mut hits, col(main));
        }
        if show_now {
            self.draw_now_playing(f, &mut hits, col(now));
        }
        self.draw_footer(f, &mut hits, footer);
        if self.show_help {
            self.draw_help(f, area);
        }
        if self.picker.is_some() {
            self.draw_picker(f, &mut hits, area);
        }
        self.hits = hits;
    }

    fn draw_banner(&self, f: &mut Frame, area: Rect) {
        const GLYPHS: [[&str; 5]; 8] = [
            ["█   █", "██ ██", "█ █ █", "█   █", "█   █"], // M
            ["█   █", "█   █", "█   █", "█   █", " ███ "], // U
            [" ████", "█    ", " ███ ", "    █", "████ "], // S
            ["███", " █ ", " █ ", " █ ", "███"],           // I
            [" ████", "█    ", "█    ", "█    ", " ████"], // C
            ["████ ", "█   █", "████ ", "█   █", "████ "], // B
            [" ███ ", "█   █", "█   █", "█   █", " ███ "], // O
            ["█   █", " █ █ ", "  █  ", " █ █ ", "█   █"], // X
        ];
        let mut lines: Vec<Line> = (0..5)
            .map(|row| {
                let text = GLYPHS.iter().map(|g| g[row]).collect::<Vec<_>>().join("  ");
                Line::from(text.fg(ACCENT).bold())
            })
            .collect();
        lines.push(
            Line::from(format!("v{}", env!("CARGO_PKG_VERSION")).dark_gray()).right_aligned(),
        );
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), area);
    }

    fn draw_search(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let active = self.focus == Focus::Search;
        let border = if active { ACCENT } else { Color::Gray };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border);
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
                Span::styled("❯ ", Style::new().fg(ACCENT)),
                Span::styled(s.search_placeholder, Style::new().dark_gray()),
            ])
        } else {
            Line::from(vec![
                Span::styled("❯ ", Style::new().fg(ACCENT)),
                Span::raw(self.query.clone()),
                if active {
                    Span::styled("▏", Style::new().fg(ACCENT))
                } else {
                    Span::raw("")
                },
            ])
        };
        f.render_widget(Paragraph::new(body), left_r);
        f.render_widget(
            Paragraph::new(Span::styled(hint, Style::new().fg(TEAL).bold())),
            right_r,
        );
    }

    fn draw_commands(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(ACCENT);
        hits.commands = block.inner(area);

        let cmds = self.matching_commands();
        let items: Vec<ListItem> = cmds
            .iter()
            .map(|c| {
                let tag = format!("[{}]", (c.tag)(s));
                let tag_pad = 12usize.saturating_sub(display_width(&tag));
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{tag}{}", " ".repeat(tag_pad)),
                        Style::new().fg(c.color).bold(),
                    ),
                    Span::styled(format!("{:<12} ", c.name), Style::new().bold()),
                    Span::styled((c.desc)(s), Style::new().dark_gray()),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items).block(block).highlight_style(
                Style::new()
                    .bg(ACCENT)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            area,
            &mut self.palette.state,
        );
        hits.commands_offset = self.palette.state.offset();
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
            Color::Gray
        } else {
            Color::DarkGray
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .title(Line::from(title).bold())
            .title(Line::from(count).fg(TEAL).right_aligned());
        if self.lib.view != View::Library {
            block = block.title_bottom(Line::from(s.list_back_hint).dark_gray().right_aligned());
        }
        hits.list = block.inner(area);

        if self.lib.visible.is_empty() {
            let msg = match self.lib.view {
                View::Favorites => s.empty_favorites,
                View::History => s.empty_history,
                _ if self.lib.songs.is_empty() => s.empty_folder,
                _ => s.empty_search,
            };
            f.render_widget(
                Paragraph::new(msg.dark_gray())
                    .alignment(Alignment::Center)
                    .block(block),
                area,
            );
            return;
        }

        let inner_w = area.width.saturating_sub(2) as usize;
        let items: Vec<ListItem> = self
            .lib
            .visible
            .iter()
            .map(|&i| {
                let s = &self.lib.songs[i];
                let playing = self.pb.current() == Some(i);
                let fav = self.lib.favorites.contains(&s.path);
                let lead = match (playing, fav) {
                    (true, _) => Span::styled("▶ ", Style::new().fg(ACCENT)),
                    (false, true) => Span::styled("★ ", Style::new().fg(AMBER)),
                    (false, false) => Span::raw("  "),
                };
                let tag = format!(" {} ", s.ext);
                let room = inner_w.saturating_sub(2 + tag.len() + 1);
                let mut name: String = s.title.chars().take(room).collect();
                if s.title.chars().count() > room && room > 1 {
                    name.pop();
                    name.push('…');
                }
                let pad = room.saturating_sub(name.chars().count());
                let style = if playing {
                    Style::new().fg(ACCENT).bold()
                } else {
                    Style::new()
                };
                ListItem::new(Line::from(vec![
                    lead,
                    Span::styled(name, style),
                    Span::raw(" ".repeat(pad + 1)),
                    Span::styled(tag, Style::new().fg(TEAL)),
                ]))
            })
            .collect();

        f.render_stateful_widget(
            List::new(items).block(block).highlight_style(
                Style::new()
                    .bg(ACCENT)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            area,
            &mut self.lib.list_state,
        );
        hits.list_offset = self.lib.list_state.offset();
    }

    fn draw_settings(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(ACCENT)
            .title(Line::from(s.settings_title).fg(ACCENT).bold())
            .title_bottom(Line::from(s.settings_hint).dark_gray().right_aligned());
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
            Span::styled(s.tab_playback, Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(s.tab_playback, Style::new().dark_gray())
        };
        let t1 = if self.settings.tab == 1 {
            Span::styled(s.tab_library, Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(s.tab_library, Style::new().dark_gray())
        };
        let t0_w = display_width(s.tab_playback) as u16;
        let t1_w = display_width(s.tab_library) as u16;
        let back = Span::styled(s.btn_back, Style::new().fg(TEAL));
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
                            Style::new().bg(ACCENT).fg(Color::White).bold(),
                        ),
                        Span::styled(" ".repeat(pad), Style::new().bg(ACCENT)),
                        Span::styled(
                            format!("{val} "),
                            Style::new().bg(ACCENT).fg(Color::White).bold(),
                        ),
                    ])
                } else {
                    Line::from(vec![
                        Span::raw(format!(" {k}")),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(format!("{val} "), Style::new().fg(TEAL).bold()),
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
            .border_style(Color::Gray);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height == 0 {
            return;
        }

        if let Some(msg) = &self.message {
            let text = msg.text(self.lang.strings());
            let width = inner.width as usize;
            let text: String = if text.chars().count() > width {
                text.chars()
                    .take(width.saturating_sub(1))
                    .chain(std::iter::once('…'))
                    .collect()
            } else {
                text
            };
            f.render_widget(Paragraph::new(text.red()), inner);
            return;
        }
        let Some(i) = self.pb.current() else { return };

        let [top, bar] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        let playing = !self.pb.is_paused();
        let fav = self.lib.favorites.contains(&self.lib.songs[i].path);

        // Right-side compact clickable transport icons + volume.
        let controls: [(&str, Click, Color); 4] = [
            ("|◀", Click::Prev, TEAL),
            (if playing { "⏸" } else { "▶" }, Click::PlayPause, ACCENT),
            ("▶|", Click::Next, TEAL),
            (
                if fav { "★" } else { "☆" },
                Click::StarCurrent,
                if fav { AMBER } else { Color::Gray },
            ),
        ];
        let vol_str = format!("  {:>3}%", (self.pb.volume() * 100.0).round() as u32);
        let ctrl_w: u16 = 12 + vol_str.len() as u16;
        let title_w = top.width.saturating_sub(ctrl_w + 1) as usize;
        let mut title: String = self.lib.songs[i]
            .title
            .chars()
            .take(title_w.saturating_sub(2))
            .collect();
        if self.lib.songs[i].title.chars().count() > title_w.saturating_sub(2) && title_w > 3 {
            title.pop();
            title.push('…');
        }
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(if playing { "▶ " } else { "⏸ " }, Style::new().fg(ACCENT)),
                Span::styled(title, Style::new().bold()),
            ])),
            Rect {
                width: title_w as u16,
                ..top
            },
        );
        // The leading play/pause glyph is part of the transport controls too.
        hits.buttons.push((
            Rect {
                x: top.x,
                y: top.y,
                width: 2.min(title_w as u16),
                height: 1,
            },
            Click::PlayPause,
        ));

        let mut x = top.x + top.width.saturating_sub(ctrl_w);
        let mut spans = vec![];
        for (lbl, click, col) in controls {
            hits.buttons.push((
                Rect {
                    x,
                    y: top.y,
                    width: 2,
                    height: 1,
                },
                click,
            ));
            spans.push(Span::styled(lbl, Style::new().fg(col).bold()));
            spans.push(Span::raw(" "));
            x += 3;
        }
        spans.push(Span::styled(vol_str, Style::new().fg(TEAL)));
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: top.x + top.width.saturating_sub(ctrl_w),
                width: ctrl_w,
                ..top
            },
        );

        let pos = self.pb.position();
        let ratio = self
            .pb
            .total()
            .filter(|t| !t.is_zero())
            .map(|t| (pos.as_secs_f64() / t.as_secs_f64()).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let mut label = match self.pb.total() {
            Some(t) => format!("{} / {}", fmt_time(pos), fmt_time(t)),
            None => fmt_time(pos),
        };
        if let Some(name) = self.eq_preset_name() {
            if self.eq_limiter {
                label = format!("{label}  EQ {name} [LMT]");
            } else {
                label = format!("{label}  EQ {name}");
            }
        }
        hits.gauge = bar;
        f.render_widget(
            Gauge::default()
                .gauge_style(Style::new().fg(ACCENT))
                .use_unicode(true)
                .ratio(ratio)
                .label(label),
            bar,
        );
    }

    fn draw_footer(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let eq_state = self.eq_preset_name().unwrap_or(s.off);
        let eq_desc = format!("{}: {eq_state}", s.foot_equalizer);
        let items: [(&str, &str, Click); 5] = [
            ("/", s.foot_commands, Click::OpenCommands),
            ("f", s.foot_favorite, Click::FavoriteKey),
            ("e", &eq_desc, Click::CycleEqualizer),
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
            spans.push(Span::styled(k, Style::new().fg(AMBER).bold()));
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
                        Style::new().fg(TEAL).bold(),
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
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(ACCENT)
                    .title(Line::from(s.help_title).bold()),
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
            .border_style(ACCENT)
            .title(Line::from(s.picker_title).bold())
            .title_bottom(Line::from(s.picker_hint).dark_gray());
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
                    .fg(ACCENT)
                    .bold(),
                Line::from(format!("{} {}", p.audio_count, s.picker_audio_suffix)).fg(TEAL),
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
                        Span::styled("▸ ", Style::new().fg(ACCENT)),
                        Span::raw(format!("{name}/")),
                    ]))
                }
            })
            .collect();
        f.render_stateful_widget(
            List::new(items).highlight_style(
                Style::new()
                    .bg(ACCENT)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            list,
            &mut p.state,
        );
        hits.picker_offset = p.state.offset();

        let label = s.picker_select;
        let bw = display_width(label) as u16;
        hits.picker_select = Rect {
            x: button.x + (button.width.saturating_sub(bw)) / 2,
            width: bw.min(button.width),
            ..button
        };
        f.render_widget(
            Paragraph::new(Span::styled(label, Style::new().fg(ACCENT).bold())),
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
        if event::poll(Duration::from_millis(200))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => app.on_key(k.code, k.modifiers),
                Event::Mouse(m) => app.on_mouse(m),
                _ => {}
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
            let preset = eq::load_pap1_file(&path)
                .map_err(|e| format!("Failed to load EQ preset {}: {e}", path.display()))?;
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom")
                .to_string();
            Some((name, preset))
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
