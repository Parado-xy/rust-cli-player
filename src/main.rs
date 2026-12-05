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
    widgets::{Block, BorderType, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph},
    DefaultTerminal, Frame,
};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::{
    collections::HashSet,
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ACCENT: Color = Color::Rgb(118, 92, 232);
const TEAL: Color = Color::Rgb(0, 128, 138);
const AMBER: Color = Color::Rgb(190, 100, 20);
const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "aac", "wav", "ogg", "opus", "mp4"];
const DOUBLE_CLICK: Duration = Duration::from_millis(450);

#[derive(Parser)]
#[command(name = "musicbox", version, about = "Terminal music player")]
struct Cli {
    /// Music directory (default: last used one, otherwise a folder picker opens)
    #[arg(short, long, value_name = "DIRECTORY")]
    dir: Option<PathBuf>,
}

// ───────────── config (plain text key=value) ─────────────

#[derive(Clone, Copy, PartialEq)]
enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Repeat::Off => "OFF",
            Repeat::All => "ALL",
            Repeat::One => "ONE",
        }
    }
}

struct Config {
    dir: Option<PathBuf>,
    volume: f32,
    repeat: Repeat,
    shuffle: bool,
    favorites: Vec<PathBuf>,
    history: Vec<PathBuf>,
}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("musicbox").join("config"))
}

impl Config {
    fn load() -> Self {
        let mut c = Config {
            dir: None,
            volume: 1.0,
            repeat: Repeat::All,
            shuffle: false,
            favorites: vec![],
            history: vec![],
        };
        let Some(text) = config_path().and_then(|p| fs::read_to_string(p).ok()) else {
            return c;
        };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "dir" => c.dir = Some(PathBuf::from(v)).filter(|p| p.is_dir()),
                "volume" => c.volume = v.parse().unwrap_or(1.0f32).clamp(0.0, 1.0),
                "repeat" => {
                    c.repeat = match v.to_ascii_lowercase().as_str() {
                        "off" => Repeat::Off,
                        "one" => Repeat::One,
                        _ => Repeat::All,
                    }
                }
                "shuffle" => c.shuffle = v == "true",
                "fav" if !v.is_empty() => c.favorites.push(PathBuf::from(v)),
                "hist" if !v.is_empty() => c.history.push(PathBuf::from(v)),
                _ => {}
            }
        }
        c
    }

    fn save(&self) {
        let Some(path) = config_path() else { return };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut s = String::new();
        if let Some(d) = &self.dir {
            s.push_str(&format!("dir={}\n", d.display()));
        }
        s.push_str(&format!("volume={:.2}\n", self.volume));
        s.push_str(&format!("repeat={}\n", self.repeat.label()));
        s.push_str(&format!("shuffle={}\n", self.shuffle));
        for f in &self.favorites {
            s.push_str(&format!("fav={}\n", f.display()));
        }
        for h in self.history.iter().take(30) {
            s.push_str(&format!("hist={}\n", h.display()));
        }
        let _ = fs::write(path, s);
    }
}

// ───────────── library scanning ─────────────

struct Song {
    title: String,
    ext: String,
    path: PathBuf,
}

fn is_audio(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| AUDIO_EXTS.contains(&e.to_lowercase().as_str()))
}

fn scan(dir: &Path) -> std::io::Result<Vec<Song>> {
    let mut songs: Vec<Song> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_audio(p))
        .map(|p| Song {
            title: p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            ext: p.extension().map(|s| s.to_string_lossy().to_uppercase()).unwrap_or_default(),
            path: p,
        })
        .collect();
    songs.sort_by_key(|s| s.title.to_lowercase());
    Ok(songs)
}

// ───────────── slash commands ─────────────

#[derive(Clone, Copy)]
enum Cmd {
    Settings,
    Favorites,
    History,
    Library,
    Folder,
    Clear,
    Help,
}

struct CmdItem {
    tag: &'static str,
    name: &'static str,
    desc: &'static str,
    cmd: Cmd,
    color: Color,
}

const COMMANDS: &[CmdItem] = &[
    CmdItem { tag: "SETTINGS", name: "settings", desc: "Playback preferences & music folder", cmd: Cmd::Settings, color: TEAL },
    CmdItem { tag: "FAVORITES", name: "favorites", desc: "Starred tracks", cmd: Cmd::Favorites, color: AMBER },
    CmdItem { tag: "HISTORY", name: "history", desc: "Recently played tracks", cmd: Cmd::History, color: TEAL },
    CmdItem { tag: "CMD", name: "library", desc: "All tracks in current folder", cmd: Cmd::Library, color: TEAL },
    CmdItem { tag: "CMD", name: "folder", desc: "Choose music folder", cmd: Cmd::Folder, color: TEAL },
    CmdItem { tag: "CMD", name: "clear", desc: "Clear search & return to library", cmd: Cmd::Clear, color: TEAL },
    CmdItem { tag: "CMD", name: "help", desc: "Keybindings & mouse controls", cmd: Cmd::Help, color: TEAL },
];

// ───────────── folder picker ─────────────

struct Picker {
    cwd: PathBuf,
    entries: Vec<(String, PathBuf)>,
    state: ListState,
    show_hidden: bool,
    audio_count: usize,
    list_rect: Rect,
    button_rect: Rect,
    last_click: Option<(Instant, usize)>,
}

impl Picker {
    fn new(start: PathBuf) -> Self {
        let mut p = Picker {
            cwd: start,
            entries: vec![],
            state: ListState::default(),
            show_hidden: false,
            audio_count: 0,
            list_rect: Rect::default(),
            button_rect: Rect::default(),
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

    fn move_sel(&mut self, d: isize) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len() as isize;
        let cur = self.state.selected().unwrap_or(0) as isize;
        self.state.select(Some((cur + d).rem_euclid(len) as usize));
    }
}

// ───────────── app state ─────────────

#[derive(Clone, Copy, PartialEq)]
enum View {
    Library,
    Favorites,
    History,
    Settings,
}

#[derive(PartialEq)]
enum Focus {
    Search,
    Main,
}

#[derive(Clone, Copy)]
enum Click {
    Search,
    ClearSearch,
    OpenCommands,
    Prev,
    PlayPause,
    Next,
    StarCurrent,
    FavoriteKey,
    HelpKey,
    QuitKey,
    BackToLibrary,
    SettingsTab(usize),
}

struct App {
    songs: Vec<Song>,
    visible: Vec<usize>, // indices into `songs`
    list_state: ListState,
    cmd_state: ListState,
    view: View,
    focus: Focus,
    query: String,
    current: Option<usize>,
    total: Option<Duration>,
    volume: f32,
    repeat: Repeat,
    shuffle: bool,
    favorites: HashSet<PathBuf>,
    history_paths: Vec<PathBuf>,
    session_history: Vec<usize>,
    settings_tab: usize,
    settings_row: usize,
    rng: u64,
    message: Option<String>,
    show_help: bool,
    quit: bool,
    player: Player,
    device: MixerDeviceSink,
    dir: Option<PathBuf>,
    picker: Option<Picker>,
    // mouse hit areas
    list_rect: Rect,
    cmd_rect: Rect,
    settings_rows_rect: Rect,
    gauge_rect: Rect,
    buttons: Vec<(Rect, Click)>,
    last_click: Option<(Instant, usize)>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl App {
    fn new(dir: Option<PathBuf>, cfg: Config) -> Result<Self, Box<dyn std::error::Error>> {
        let device = DeviceSinkBuilder::open_default_sink()?;
        let player = Player::connect_new(device.mixer());
        player.set_volume(cfg.volume);
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut app = App {
            songs: vec![],
            visible: vec![],
            list_state: ListState::default(),
            cmd_state: ListState::default(),
            view: View::Library,
            focus: Focus::Main,
            query: String::new(),
            current: None,
            total: None,
            volume: cfg.volume,
            repeat: cfg.repeat,
            shuffle: cfg.shuffle,
            favorites: cfg.favorites.into_iter().collect(),
            history_paths: cfg.history,
            session_history: vec![],
            settings_tab: 0,
            settings_row: 0,
            rng: seed | 1,
            message: None,
            show_help: false,
            quit: false,
            player,
            device,
            dir: None,
            picker: None,
            list_rect: Rect::default(),
            cmd_rect: Rect::default(),
            settings_rows_rect: Rect::default(),
            gauge_rect: Rect::default(),
            buttons: vec![],
            last_click: None,
        };
        app.cmd_state.select(Some(0));
        match dir {
            Some(d) => app.load_dir(d),
            None => app.open_picker(),
        }
        Ok(app)
    }

    fn save_config(&self) {
        let mut favs: Vec<PathBuf> = self.favorites.iter().cloned().collect();
        favs.sort();
        Config {
            dir: self.dir.clone(),
            volume: self.volume,
            repeat: self.repeat,
            shuffle: self.shuffle,
            favorites: favs,
            history: self.history_paths.clone(),
        }
        .save();
    }

    fn rand(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n as u64) as usize
    }

    fn load_dir(&mut self, dir: PathBuf) {
        match scan(&dir) {
            Ok(songs) => {
                self.stop();
                self.songs = songs;
                self.query.clear();
                self.session_history.clear();
                self.dir = Some(dir);
                self.view = View::Library;
                self.message = None;
                self.refilter();
                self.save_config();
            }
            Err(e) => self.message = Some(format!("Cannot open folder: {e}")),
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

    fn matching_commands(&self) -> Vec<&'static CmdItem> {
        let q = self.query.trim_start_matches('/').to_lowercase();
        COMMANDS
            .iter()
            .filter(|c| q.is_empty() || c.name.contains(&q) || c.desc.to_lowercase().contains(&q))
            .collect()
    }

    fn refilter(&mut self) {
        let q = if self.query.starts_with('/') {
            String::new()
        } else {
            self.query.to_lowercase()
        };
        let base: Vec<usize> = match self.view {
            View::Library | View::Settings => (0..self.songs.len()).collect(),
            View::Favorites => (0..self.songs.len())
                .filter(|&i| self.favorites.contains(&self.songs[i].path))
                .collect(),
            View::History => self
                .history_paths
                .iter()
                .filter_map(|p| self.songs.iter().position(|s| &s.path == p))
                .collect(),
        };
        self.visible = base
            .into_iter()
            .filter(|&i| q.is_empty() || self.songs[i].title.to_lowercase().contains(&q))
            .collect();
        self.list_state.select(if self.visible.is_empty() { None } else { Some(0) });
        *self.list_state.offset_mut() = 0;
    }

    fn set_view(&mut self, v: View) {
        self.view = v;
        self.focus = Focus::Main;
        if v == View::Settings {
            self.settings_row = 0;
        } else {
            self.refilter();
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len() as isize;
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        self.list_state.select(Some((cur + delta).rem_euclid(len) as usize));
    }

    fn move_cmd(&mut self, delta: isize) {
        let len = self.matching_commands().len() as isize;
        if len == 0 {
            self.cmd_state.select(None);
            return;
        }
        let cur = self.cmd_state.selected().unwrap_or(0) as isize;
        self.cmd_state.select(Some((cur + delta).rem_euclid(len) as usize));
    }

    fn run_command(&mut self, cmd: Cmd) {
        self.query.clear();
        self.focus = Focus::Main;
        match cmd {
            Cmd::Settings => self.set_view(View::Settings),
            Cmd::Favorites => self.set_view(View::Favorites),
            Cmd::History => self.set_view(View::History),
            Cmd::Library => self.set_view(View::Library),
            Cmd::Folder => self.open_picker(),
            Cmd::Clear => {
                self.view = View::Library;
                self.refilter();
            }
            Cmd::Help => self.show_help = true,
        }
    }

    fn play_song(&mut self, song_idx: usize) {
        let song = &self.songs[song_idx];
        let result = File::open(&song.path)
            .map_err(|e| e.to_string())
            .and_then(|f| Decoder::try_from(f).map_err(|e| e.to_string()));
        match result {
            Ok(source) => {
                self.player.stop();
                self.player = Player::connect_new(self.device.mixer());
                self.player.set_volume(self.volume);
                self.total = source.total_duration();
                self.player.append(source);
                self.current = Some(song_idx);
                self.message = None;
                let path = self.songs[song_idx].path.clone();
                self.history_paths.retain(|p| p != &path);
                self.history_paths.insert(0, path);
                self.history_paths.truncate(30);
                self.save_config();
            }
            Err(e) => self.message = Some(format!("Cannot play: {e}")),
        }
    }

    fn select_and_play(&mut self, pos: usize) {
        if let Some(&idx) = self.visible.get(pos) {
            if let Some(cur) = self.current {
                if cur != idx {
                    self.session_history.push(cur);
                }
            }
            self.list_state.select(Some(pos));
            self.play_song(idx);
        }
    }

    fn play_selected(&mut self) {
        if let Some(sel) = self.list_state.selected() {
            self.select_and_play(sel);
        }
    }

    fn next(&mut self, auto: bool) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len();
        let pos = self.current.and_then(|c| self.visible.iter().position(|&i| i == c));
        if auto && self.repeat == Repeat::One {
            if let Some(p) = pos {
                self.select_and_play(p);
                return;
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
                Some(_) => Some(0),
                None => Some(0),
            }
        };
        match target {
            Some(t) => self.select_and_play(t),
            None => self.stop(),
        }
    }

    fn prev(&mut self) {
        if self.current.is_some() && self.player.get_pos() > Duration::from_secs(3) {
            let _ = self.player.try_seek(Duration::ZERO);
            return;
        }
        if let Some(idx) = self.session_history.pop() {
            if let Some(p) = self.visible.iter().position(|&i| i == idx) {
                self.list_state.select(Some(p));
            }
            self.play_song(idx);
            return;
        }
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len() as isize;
        let pos = self
            .current
            .and_then(|c| self.visible.iter().position(|&i| i == c))
            .unwrap_or(0) as isize;
        let t = (pos - 1).rem_euclid(len) as usize;
        self.list_state.select(Some(t));
        self.play_song(self.visible[t]);
    }

    fn stop(&mut self) {
        self.player.stop();
        self.player = Player::connect_new(self.device.mixer());
        self.player.set_volume(self.volume);
        self.current = None;
        self.total = None;
    }

    fn toggle_pause(&mut self) {
        if self.current.is_none() {
            self.play_selected();
        } else if self.player.is_paused() {
            self.player.play();
        } else {
            self.player.pause();
        }
    }

    fn toggle_favorite(&mut self, song_idx: Option<usize>) {
        let Some(idx) = song_idx else { return };
        let path = self.songs[idx].path.clone();
        if !self.favorites.remove(&path) {
            self.favorites.insert(path);
        }
        self.save_config();
        if self.view == View::Favorites {
            self.refilter();
        }
    }

    fn change_volume(&mut self, delta: f32) {
        self.volume = (self.volume + delta).clamp(0.0, 1.0);
        self.player.set_volume(self.volume);
        self.save_config();
    }

    fn seek(&mut self, secs: i64) {
        if self.current.is_none() {
            return;
        }
        let pos = self.player.get_pos().as_secs() as i64 + secs;
        let _ = self.player.try_seek(Duration::from_secs(pos.max(0) as u64));
    }

    fn tick(&mut self) {
        if self.current.is_some() && self.player.empty() {
            self.next(true);
        }
    }

    fn settings_row_count(&self) -> usize {
        if self.settings_tab == 0 { 3 } else { 3 }
    }

    fn activate_setting(&mut self, delta: isize) {
        match (self.settings_tab, self.settings_row) {
            (0, 0) => {
                self.repeat = self.repeat.next();
                self.save_config();
            }
            (0, 1) => {
                self.shuffle = !self.shuffle;
                self.save_config();
            }
            (0, 2) => {
                let d = if delta < 0 { -0.05 } else { 0.05 };
                self.change_volume(d);
            }
            (1, 0) => self.open_picker(),
            (1, 1) => {
                self.history_paths.clear();
                self.save_config();
            }
            (1, 2) => {
                self.favorites.clear();
                self.save_config();
            }
            _ => {}
        }
    }

    // ───────────── input ─────────────

    fn do_click(&mut self, c: Click) {
        match c {
            Click::Search => self.focus = Focus::Search,
            Click::ClearSearch => {
                self.query.clear();
                self.view = View::Library;
                self.focus = Focus::Main;
                self.refilter();
            }
            Click::OpenCommands => {
                self.focus = Focus::Search;
                self.query = "/".into();
                self.cmd_state.select(Some(0));
            }
            Click::Prev => self.prev(),
            Click::PlayPause => self.toggle_pause(),
            Click::Next => self.next(false),
            Click::StarCurrent => self.toggle_favorite(self.current),
            Click::FavoriteKey => {
                let target = self
                    .list_state
                    .selected()
                    .and_then(|s| self.visible.get(s).copied())
                    .or(self.current);
                self.toggle_favorite(target);
            }
            Click::HelpKey => self.show_help = !self.show_help,
            Click::QuitKey => self.quit = true,
            Click::BackToLibrary => self.set_view(View::Library),
            Click::SettingsTab(t) => {
                self.settings_tab = t;
                self.settings_row = 0;
            }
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
                } else if self.view != View::Settings {
                    self.move_selection(-3);
                }
            }
            MouseEventKind::ScrollDown => {
                if self.is_slash_mode() {
                    self.move_cmd(1);
                } else if self.view != View::Settings {
                    self.move_selection(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let (x, y) = (m.column, m.row);
                // Specific buttons (like [×], footer, controls) take priority over broader search box.
                if let Some((_, c)) = self.buttons.iter().find(|(r, _)| contains(*r, x, y)).copied() {
                    self.do_click(c);
                } else if self.is_slash_mode() && contains(self.cmd_rect, x, y) {
                    let pos = self.cmd_state.offset() + (y - self.cmd_rect.y) as usize;
                    if let Some(item) = self.matching_commands().get(pos) {
                        self.run_command(item.cmd);
                    }
                } else if contains(self.gauge_rect, x, y) {
                    if let Some(t) = self.total {
                        let frac = (x - self.gauge_rect.x) as f64 / self.gauge_rect.width.max(1) as f64;
                        let _ = self.player.try_seek(t.mul_f64(frac.clamp(0.0, 1.0)));
                    }
                } else if self.view == View::Settings && contains(self.settings_rows_rect, x, y) {
                    let row = (y - self.settings_rows_rect.y) as usize;
                    if row < self.settings_row_count() {
                        self.settings_row = row;
                        self.activate_setting(1);
                    }
                } else if contains(self.list_rect, x, y) && self.view != View::Settings {
                    self.focus = Focus::Main;
                    let pos = self.list_state.offset() + (y - self.list_rect.y) as usize;
                    if pos < self.visible.len() {
                        self.list_state.select(Some(pos));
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
            }
            _ => {}
        }
    }

    fn picker_mouse(&mut self, m: MouseEvent) {
        let mut choose: Option<PathBuf> = None;
        if let Some(p) = self.picker.as_mut() {
            match m.kind {
                MouseEventKind::ScrollUp => p.move_sel(-3),
                MouseEventKind::ScrollDown => p.move_sel(3),
                MouseEventKind::Down(MouseButton::Left) => {
                    let (x, y) = (m.column, m.row);
                    if contains(p.button_rect, x, y) {
                        choose = Some(p.cwd.clone());
                    } else if contains(p.list_rect, x, y) {
                        let pos = p.state.offset() + (y - p.list_rect.y) as usize;
                        if pos < p.entries.len() {
                            p.state.select(Some(pos));
                            let dbl = p.last_click.is_some_and(|(t, i)| i == pos && t.elapsed() < DOUBLE_CLICK);
                            if dbl {
                                p.enter_selected();
                                p.last_click = None;
                            } else {
                                p.last_click = Some((Instant::now(), pos));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(d) = choose {
            self.picker = None;
            self.load_dir(d);
        }
    }

    fn picker_key(&mut self, code: KeyCode) {
        let mut choose: Option<PathBuf> = None;
        let mut cancel = false;
        if let Some(p) = self.picker.as_mut() {
            match code {
                KeyCode::Esc | KeyCode::Char('q') => cancel = true,
                KeyCode::Down | KeyCode::Char('j') => p.move_sel(1),
                KeyCode::Up | KeyCode::Char('k') => p.move_sel(-1),
                KeyCode::PageDown => p.move_sel(10),
                KeyCode::PageUp => p.move_sel(-10),
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => p.enter_selected(),
                KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => p.up(),
                KeyCode::Char('~') => p.enter(home()),
                KeyCode::Char('.') => {
                    p.show_hidden = !p.show_hidden;
                    p.reload();
                }
                KeyCode::Char(' ') | KeyCode::Char('c') => choose = Some(p.cwd.clone()),
                _ => {}
            }
        }
        if let Some(d) = choose {
            self.picker = None;
            self.load_dir(d);
        } else if cancel {
            self.picker = None;
            if self.dir.is_none() {
                self.quit = true;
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
            Focus::Search => match code {
                KeyCode::Esc => {
                    if self.query.starts_with('/') {
                        self.query.clear();
                    }
                    self.focus = Focus::Main;
                }
                KeyCode::Tab => self.focus = Focus::Main,
                KeyCode::Enter => {
                    if self.is_slash_mode() {
                        let cmds = self.matching_commands();
                        if let Some(sel) = self.cmd_state.selected() {
                            if let Some(c) = cmds.get(sel) {
                                self.run_command(c.cmd);
                            }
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
                        self.move_selection(1);
                    }
                }
                KeyCode::Up => {
                    if self.is_slash_mode() {
                        self.move_cmd(-1);
                    } else {
                        self.move_selection(-1);
                    }
                }
                KeyCode::Backspace => {
                    self.query.pop();
                    if self.query.starts_with('/') {
                        self.cmd_state.select(Some(0));
                    } else {
                        self.refilter();
                    }
                }
                KeyCode::Char(c) => {
                    self.query.push(c);
                    if self.query.starts_with('/') {
                        self.cmd_state.select(Some(0));
                    } else {
                        self.refilter();
                    }
                }
                _ => {}
            },
            Focus::Main if self.view == View::Settings => match code {
                KeyCode::Esc | KeyCode::Char('q') => self.set_view(View::Library),
                KeyCode::Char('/') => {
                    self.focus = Focus::Search;
                    self.query = "/".into();
                    self.cmd_state.select(Some(0));
                }
                KeyCode::Char('?') => self.show_help = true,
                KeyCode::Tab | KeyCode::BackTab => {
                    self.settings_tab = 1 - self.settings_tab;
                    self.settings_row = 0;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.settings_row = (self.settings_row + 1) % self.settings_row_count();
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    let n = self.settings_row_count();
                    self.settings_row = (self.settings_row + n - 1) % n;
                }
                KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right | KeyCode::Char('l') => {
                    self.activate_setting(1);
                }
                KeyCode::Left | KeyCode::Char('h') => self.activate_setting(-1),
                _ => {}
            },
            Focus::Main => match code {
                KeyCode::Char('q') => self.quit = true,
                KeyCode::Esc => {
                    if !self.query.is_empty() {
                        self.query.clear();
                        self.refilter();
                    } else if self.view != View::Library {
                        self.set_view(View::Library);
                    } else {
                        self.quit = true;
                    }
                }
                KeyCode::Char('/') => {
                    self.focus = Focus::Search;
                    self.query = "/".into();
                    self.cmd_state.select(Some(0));
                }
                KeyCode::Tab => self.focus = Focus::Search,
                KeyCode::Char('?') => self.show_help = true,
                KeyCode::Char('f') => self.do_click(Click::FavoriteKey),
                KeyCode::Char('o') => self.open_picker(),
                KeyCode::Char('r') => {
                    self.repeat = self.repeat.next();
                    self.save_config();
                }
                KeyCode::Char('z') => {
                    self.shuffle = !self.shuffle;
                    self.save_config();
                }
                KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
                KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
                KeyCode::PageDown => self.move_selection(10),
                KeyCode::PageUp => self.move_selection(-10),
                KeyCode::Home | KeyCode::Char('g') => {
                    if !self.visible.is_empty() {
                        self.list_state.select(Some(0));
                    }
                }
                KeyCode::End | KeyCode::Char('G') => {
                    if !self.visible.is_empty() {
                        self.list_state.select(Some(self.visible.len() - 1));
                    }
                }
                KeyCode::Enter => self.play_selected(),
                KeyCode::Char(' ') => self.toggle_pause(),
                KeyCode::Char('s') => self.stop(),
                KeyCode::Char('n') => self.next(false),
                KeyCode::Char('p') => self.prev(),
                KeyCode::Right | KeyCode::Char('l') => self.seek(5),
                KeyCode::Left | KeyCode::Char('h') => self.seek(-5),
                KeyCode::Char('+') | KeyCode::Char('=') => self.change_volume(0.05),
                KeyCode::Char('-') => self.change_volume(-0.05),
                _ => {}
            },
        }
    }

    // ───────────── rendering ─────────────

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        self.buttons.clear();
        self.gauge_rect = Rect::default();
        self.list_rect = Rect::default();
        self.cmd_rect = Rect::default();
        self.settings_rows_rect = Rect::default();

        let width = area.width.min(72);
        let col = |r: Rect| Rect {
            x: r.x + (r.width.saturating_sub(width)) / 2,
            width: width.min(r.width),
            ..r
        };

        let show_banner = area.height >= 22;
        let show_now = self.current.is_some() || self.message.is_some();
        let banner_h: u16 = if show_banner { 7 } else { 0 };
        let now_h: u16 = if show_now { 3 } else { 0 };
        let main_h: u16 = if self.is_slash_mode() {
            9
        } else if self.view == View::Settings {
            8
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
        self.draw_search(f, col(search));
        if self.is_slash_mode() {
            self.draw_commands(f, col(main));
        } else if self.view == View::Settings {
            self.draw_settings(f, col(main));
        } else {
            self.draw_list(f, col(main));
        }
        if show_now {
            self.draw_now_playing(f, col(now));
        }
        self.draw_footer(f, footer);
        if self.show_help {
            self.draw_help(f, area);
        }
        if self.picker.is_some() {
            self.draw_picker(f, area);
        }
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

    fn draw_search(&mut self, f: &mut Frame, area: Rect) {
        let active = self.focus == Focus::Search;
        let border = if active { ACCENT } else { Color::Gray };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border);
        let inner = block.inner(area);
        f.render_widget(block, area);

        let (hint, click) = if !self.query.is_empty() || self.view != View::Library {
            ("[× clear]", Click::ClearSearch)
        } else {
            ("[/] Commands", Click::OpenCommands)
        };
        let hw = hint.chars().count() as u16;
        let left_w = inner.width.saturating_sub(hw + 1);
        let left_r = Rect { width: left_w, ..inner };
        let right_r = Rect { x: inner.x + left_w + 1, width: hw.min(inner.width), ..inner };
        self.buttons.push((right_r, click));
        self.buttons.push((left_r, Click::Search));

        let body = if self.query.is_empty() && !active {
            Line::from(vec![
                Span::styled("❯ ", Style::new().fg(ACCENT)),
                Span::styled("Search songs or type / for commands…", Style::new().dark_gray()),
            ])
        } else {
            Line::from(vec![
                Span::styled("❯ ", Style::new().fg(ACCENT)),
                Span::raw(self.query.clone()),
                if active { Span::styled("▏", Style::new().fg(ACCENT)) } else { Span::raw("") },
            ])
        };
        f.render_widget(Paragraph::new(body), left_r);
        f.render_widget(Paragraph::new(Span::styled(hint, Style::new().fg(TEAL).bold())), right_r);
    }

    fn draw_commands(&mut self, f: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(ACCENT);
        self.cmd_rect = block.inner(area);

        let cmds = self.matching_commands();
        let items: Vec<ListItem> = cmds
            .iter()
            .map(|c| {
                let tag = format!("[{}]", c.tag);
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{tag:<11} "), Style::new().fg(c.color).bold()),
                    Span::styled(format!("{:<12} ", c.name), Style::new().bold()),
                    Span::styled(c.desc, Style::new().dark_gray()),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items)
                .block(block)
                .highlight_style(Style::new().bg(ACCENT).fg(Color::White).add_modifier(Modifier::BOLD)),
            area,
            &mut self.cmd_state,
        );
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        let title = match self.view {
            View::Library => " Library ",
            View::Favorites => " Favorites ",
            View::History => " History ",
            View::Settings => " Settings ",
        };
        let count = format!(" {} ", self.visible.len());
        let border = if self.focus == Focus::Main { Color::Gray } else { Color::DarkGray };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .title(Line::from(title).bold())
            .title(Line::from(count).fg(TEAL).right_aligned());
        if self.view != View::Library {
            block = block.title_bottom(Line::from(" Esc back · /library ").dark_gray().right_aligned());
        }
        self.list_rect = block.inner(area);

        if self.visible.is_empty() {
            let msg = match self.view {
                View::Favorites => "No favorites yet. Press [f] or click ★ on a song.",
                View::History => "No playback history yet.",
                _ if self.songs.is_empty() => "No audio files here. Type /folder to choose a folder.",
                _ => "No matching songs.",
            };
            f.render_widget(
                Paragraph::new(msg.dark_gray()).alignment(Alignment::Center).block(block),
                area,
            );
            return;
        }

        let inner_w = area.width.saturating_sub(2) as usize;
        let items: Vec<ListItem> = self
            .visible
            .iter()
            .map(|&i| {
                let s = &self.songs[i];
                let playing = self.current == Some(i);
                let fav = self.favorites.contains(&s.path);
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
                let style = if playing { Style::new().fg(ACCENT).bold() } else { Style::new() };
                ListItem::new(Line::from(vec![
                    lead,
                    Span::styled(name, style),
                    Span::raw(" ".repeat(pad + 1)),
                    Span::styled(tag, Style::new().fg(TEAL)),
                ]))
            })
            .collect();

        f.render_stateful_widget(
            List::new(items)
                .block(block)
                .highlight_style(Style::new().bg(ACCENT).fg(Color::White).add_modifier(Modifier::BOLD)),
            area,
            &mut self.list_state,
        );
    }

    fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(ACCENT)
            .title(Line::from(" Settings & Preferences ").fg(ACCENT).bold())
            .title_bottom(Line::from(" Tab switch · Enter/←→ change · Esc back ").dark_gray().right_aligned());
        let inner = block.inner(area);
        f.render_widget(block, area);

        let [tabs_r, _, rows_r] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);

        // Tabs
        let t0 = if self.settings_tab == 0 {
            Span::styled(" Playback ", Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(" Playback ", Style::new().dark_gray())
        };
        let t1 = if self.settings_tab == 1 {
            Span::styled(" Library ", Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(" Library ", Style::new().dark_gray())
        };
        let back = Span::styled("[← Back]", Style::new().fg(TEAL));
        self.buttons.push((Rect { x: tabs_r.x + 1, y: tabs_r.y, width: 10, height: 1 }, Click::SettingsTab(0)));
        self.buttons.push((Rect { x: tabs_r.x + 13, y: tabs_r.y, width: 9, height: 1 }, Click::SettingsTab(1)));
        let bw = 8u16;
        let br = Rect { x: tabs_r.x + tabs_r.width.saturating_sub(bw + 1), y: tabs_r.y, width: bw, height: 1 };
        self.buttons.push((br, Click::BackToLibrary));
        f.render_widget(Paragraph::new(Line::from(vec![Span::raw(" "), t0, Span::raw("  "), t1])), tabs_r);
        f.render_widget(Paragraph::new(back), br);

        let dir_str = self
            .dir
            .as_ref()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| "None".into());
        let rows: Vec<(&str, String)> = if self.settings_tab == 0 {
            vec![
                ("Repeat Mode", self.repeat.label().into()),
                ("Shuffle", if self.shuffle { "ON" } else { "OFF" }.into()),
                ("Volume", format!("{}%", (self.volume * 100.0).round() as u32)),
            ]
        } else {
            vec![
                ("Music Folder", dir_str),
                ("Clear History", format!("{} track(s)", self.history_paths.len())),
                ("Clear Favorites", format!("{} track(s)", self.favorites.len())),
            ]
        };

        self.settings_rows_rect = rows_r;
        let w = rows_r.width as usize;
        let lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .map(|(idx, (k, v))| {
                let sel = idx == self.settings_row;
                let max_v = w.saturating_sub(k.len() + 4);
                let val: String = if v.chars().count() > max_v && max_v > 1 {
                    let tail: String = v.chars().rev().take(max_v - 1).collect();
                    format!("…{}", tail.chars().rev().collect::<String>())
                } else {
                    v
                };
                let pad = w.saturating_sub(k.len() + val.chars().count() + 2);
                if sel {
                    Line::from(vec![
                        Span::styled(format!(" {k}"), Style::new().bg(ACCENT).fg(Color::White).bold()),
                        Span::styled(" ".repeat(pad), Style::new().bg(ACCENT)),
                        Span::styled(format!("{val} "), Style::new().bg(ACCENT).fg(Color::White).bold()),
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

    fn draw_now_playing(&mut self, f: &mut Frame, area: Rect) {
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
            f.render_widget(Paragraph::new(msg.clone().red()), inner);
            return;
        }
        let Some(i) = self.current else { return };

        let [top, bar] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        let playing = !self.player.is_paused();
        let fav = self.favorites.contains(&self.songs[i].path);

        // Right-side compact clickable transport icons + volume.
        let controls: [(&str, Click, Color); 4] = [
            ("|◀", Click::Prev, TEAL),
            (if playing { "⏸" } else { "▶" }, Click::PlayPause, ACCENT),
            ("▶|", Click::Next, TEAL),
            (if fav { "★" } else { "☆" }, Click::StarCurrent, if fav { AMBER } else { Color::Gray }),
        ];
        let vol_str = format!("  {:>3}%", (self.volume * 100.0).round() as u32);
        let ctrl_w: u16 = 12 + vol_str.len() as u16;
        let title_w = top.width.saturating_sub(ctrl_w + 1) as usize;
        let mut title: String = self.songs[i].title.chars().take(title_w.saturating_sub(2)).collect();
        if self.songs[i].title.chars().count() > title_w.saturating_sub(2) && title_w > 3 {
            title.pop();
            title.push('…');
        }
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(if playing { "▶ " } else { "⏸ " }, Style::new().fg(ACCENT)),
                Span::styled(title, Style::new().bold()),
            ])),
            Rect { width: title_w as u16, ..top },
        );

        let mut x = top.x + top.width.saturating_sub(ctrl_w);
        let mut spans = vec![];
        for (lbl, click, col) in controls {
            self.buttons.push((Rect { x, y: top.y, width: 2, height: 1 }, click));
            spans.push(Span::styled(lbl, Style::new().fg(col).bold()));
            spans.push(Span::raw(" "));
            x += 3;
        }
        spans.push(Span::styled(vol_str, Style::new().fg(TEAL)));
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect { x: top.x + top.width.saturating_sub(ctrl_w), width: ctrl_w, ..top },
        );

        let pos = self.player.get_pos();
        let ratio = self
            .total
            .filter(|t| !t.is_zero())
            .map(|t| (pos.as_secs_f64() / t.as_secs_f64()).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let label = match self.total {
            Some(t) => format!("{} / {}", fmt_time(pos), fmt_time(t)),
            None => fmt_time(pos),
        };
        self.gauge_rect = bar;
        f.render_widget(
            Gauge::default()
                .gauge_style(Style::new().fg(ACCENT))
                .use_unicode(true)
                .ratio(ratio)
                .label(label),
            bar,
        );
    }

    fn draw_footer(&mut self, f: &mut Frame, area: Rect) {
        let items: [(&str, &str, Click); 4] = [
            ("/", "Commands", Click::OpenCommands),
            ("f", "Favorite", Click::FavoriteKey),
            ("?", "Help", Click::HelpKey),
            ("q", "Quit", Click::QuitKey),
        ];
        let total_w: usize = items.iter().map(|(k, d, _)| k.len() + d.len() + 6).sum();
        let mut x = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        let mut spans = vec![];
        for (k, d, click) in items {
            let w = (k.len() + d.len() + 3) as u16;
            self.buttons.push((Rect { x, y: area.y, width: w, height: 1 }, click));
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
            Rect { x: start, width: area.width.saturating_sub(start - area.x), ..area },
        );
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let rows = [
            ("/ or click bar", "Slash commands (/settings, /favorites, /history, /folder)"),
            ("Enter / dbl-click", "Play selected track"),
            ("Space / click ⏸", "Pause or resume"),
            ("n / p", "Next / previous (p restarts after 3s)"),
            ("← → / click bar", "Seek -5s / +5s"),
            ("+ / -", "Volume up / down"),
            ("f / click ★", "Star / unstar favorite"),
            ("r / z", "Cycle repeat / toggle shuffle"),
            ("o", "Open folder picker"),
            ("Esc / q", "Back / clear / quit"),
        ];
        let lines: Vec<Line> = rows
            .iter()
            .map(|(k, d)| {
                Line::from(vec![
                    Span::styled(format!("{k:<19}"), Style::new().fg(TEAL).bold()),
                    Span::raw(*d),
                ])
            })
            .collect();
        let w = 78.min(area.width);
        let h = (rows.len() as u16 + 2).min(area.height);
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
                    .title(Line::from(" Help ").bold()),
            ),
            r,
        );
    }

    fn draw_picker(&mut self, f: &mut Frame, area: Rect) {
        let Some(p) = self.picker.as_mut() else { return };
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
            .title(Line::from(" Choose music folder ").bold())
            .title_bottom(
                Line::from(" Enter open · ← back · Space select · . hidden · ~ home · Esc cancel ")
                    .dark_gray(),
            );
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
                Line::from(p.cwd.to_string_lossy().to_string()).fg(ACCENT).bold(),
                Line::from(format!("{} audio file(s) in this folder", p.audio_count)).fg(TEAL),
            ]),
            head,
        );

        p.list_rect = list;
        let items: Vec<ListItem> = p
            .entries
            .iter()
            .map(|(name, _)| {
                if name == ".." {
                    ListItem::new(Line::from("↑ .. (parent folder)").dark_gray())
                } else {
                    ListItem::new(Line::from(vec![
                        Span::styled("▸ ", Style::new().fg(ACCENT)),
                        Span::raw(format!("{name}/")),
                    ]))
                }
            })
            .collect();
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(Style::new().bg(ACCENT).fg(Color::White).add_modifier(Modifier::BOLD)),
            list,
            &mut p.state,
        );

        let label = "[ ✓ Select this folder ]";
        let bw = label.chars().count() as u16;
        p.button_rect = Rect { x: button.x + (button.width.saturating_sub(bw)) / 2, width: bw.min(button.width), ..button };
        f.render_widget(Paragraph::new(Span::styled(label, Style::new().fg(ACCENT).bold())), p.button_rect);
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

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> std::io::Result<()> {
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let cfg = Config::load();
    let dir = match cli.dir {
        Some(d) if d.is_dir() => Some(d),
        Some(d) => return Err(format!("Not a directory: {}", d.display()).into()),
        None => cfg.dir.clone(),
    };
    let mut app = App::new(dir, cfg)?;
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let result = run(&mut terminal, &mut app);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    app.save_config();
    result?;
    Ok(())
}
