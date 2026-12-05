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
    fn key(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }
    fn label(self, s: &Strings) -> &'static str {
        match self {
            Repeat::Off => s.repeat_off,
            Repeat::All => s.repeat_all,
            Repeat::One => s.repeat_one,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Lang {
    En,
    Fr,
    Es,
    Zh,
}

impl Lang {
    fn next(self) -> Self {
        match self {
            Lang::En => Lang::Fr,
            Lang::Fr => Lang::Es,
            Lang::Es => Lang::Zh,
            Lang::Zh => Lang::En,
        }
    }
    fn prev(self) -> Self {
        match self {
            Lang::En => Lang::Zh,
            Lang::Fr => Lang::En,
            Lang::Es => Lang::Fr,
            Lang::Zh => Lang::Es,
        }
    }
    fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
            Lang::Es => "es",
            Lang::Zh => "zh",
        }
    }
    fn from_code(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "fr" => Lang::Fr,
            "es" => Lang::Es,
            "zh" => Lang::Zh,
            _ => Lang::En,
        }
    }
    fn display_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "Français",
            Lang::Es => "Español",
            Lang::Zh => "中文 (Mandarin)",
        }
    }
    fn strings(self) -> &'static Strings {
        match self {
            Lang::En => &EN,
            Lang::Fr => &FR,
            Lang::Es => &ES,
            Lang::Zh => &ZH,
        }
    }
}

struct Strings {
    search_placeholder: &'static str,
    btn_clear: &'static str,
    btn_commands: &'static str,
    tag_settings: &'static str,
    tag_favorites: &'static str,
    tag_history: &'static str,
    tag_cmd: &'static str,
    cmd_settings: &'static str,
    cmd_favorites: &'static str,
    cmd_history: &'static str,
    cmd_library: &'static str,
    cmd_folder: &'static str,
    cmd_clear: &'static str,
    cmd_help: &'static str,
    view_library: &'static str,
    view_favorites: &'static str,
    view_history: &'static str,
    list_back_hint: &'static str,
    empty_favorites: &'static str,
    empty_history: &'static str,
    empty_folder: &'static str,
    empty_search: &'static str,
    settings_title: &'static str,
    settings_hint: &'static str,
    tab_playback: &'static str,
    tab_library: &'static str,
    btn_back: &'static str,
    set_repeat: &'static str,
    set_shuffle: &'static str,
    set_volume: &'static str,
    set_language: &'static str,
    set_folder: &'static str,
    set_clear_hist: &'static str,
    set_clear_fav: &'static str,
    repeat_off: &'static str,
    repeat_all: &'static str,
    repeat_one: &'static str,
    on: &'static str,
    off: &'static str,
    none: &'static str,
    tracks_suffix: &'static str,
    foot_commands: &'static str,
    foot_favorite: &'static str,
    foot_help: &'static str,
    foot_quit: &'static str,
    help_title: &'static str,
    help_rows: [(&'static str, &'static str); 10],
    picker_title: &'static str,
    picker_hint: &'static str,
    picker_audio_suffix: &'static str,
    picker_parent: &'static str,
    picker_select: &'static str,
    err_open_folder: &'static str,
    err_play: &'static str,
}

const EN: Strings = Strings {
    search_placeholder: "Search songs or type / for commands…",
    btn_clear: "[× clear]",
    btn_commands: "[/] Commands",
    tag_settings: "SETTINGS",
    tag_favorites: "FAVORITES",
    tag_history: "HISTORY",
    tag_cmd: "CMD",
    cmd_settings: "Playback preferences, language & folder",
    cmd_favorites: "Starred tracks",
    cmd_history: "Recently played tracks",
    cmd_library: "All tracks in current folder",
    cmd_folder: "Choose music folder",
    cmd_clear: "Clear search & return to library",
    cmd_help: "Keybindings & mouse controls",
    view_library: " Library ",
    view_favorites: " Favorites ",
    view_history: " History ",
    list_back_hint: " Esc back · /library ",
    empty_favorites: "No favorites yet. Press [f] or click ★ on a song.",
    empty_history: "No playback history yet.",
    empty_folder: "No audio files here. Type /folder to choose a folder.",
    empty_search: "No matching songs.",
    settings_title: " Settings & Preferences ",
    settings_hint: " Tab switch · Enter/←→ change · Esc back ",
    tab_playback: " Playback ",
    tab_library: " Library ",
    btn_back: "[← Back]",
    set_repeat: "Repeat Mode",
    set_shuffle: "Shuffle",
    set_volume: "Volume",
    set_language: "Language",
    set_folder: "Music Folder",
    set_clear_hist: "Clear History",
    set_clear_fav: "Clear Favorites",
    repeat_off: "OFF",
    repeat_all: "ALL",
    repeat_one: "ONE",
    on: "ON",
    off: "OFF",
    none: "None",
    tracks_suffix: "track(s)",
    foot_commands: "Commands",
    foot_favorite: "Favorite",
    foot_help: "Help",
    foot_quit: "Quit",
    help_title: " Help ",
    help_rows: [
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
    ],
    picker_title: " Choose music folder ",
    picker_hint: " Enter open · ← back · Space select · . hidden · ~ home · Esc cancel ",
    picker_audio_suffix: "audio file(s) in this folder",
    picker_parent: "↑ .. (parent folder)",
    picker_select: "[ ✓ Select this folder ]",
    err_open_folder: "Cannot open folder",
    err_play: "Cannot play",
};

const FR: Strings = Strings {
    search_placeholder: "Rechercher un titre ou taper / pour les commandes…",
    btn_clear: "[× effacer]",
    btn_commands: "[/] Commandes",
    tag_settings: "PARAMS",
    tag_favorites: "FAVORIS",
    tag_history: "HISTO",
    tag_cmd: "CMD",
    cmd_settings: "Préférences de lecture, langue & dossier",
    cmd_favorites: "Titres favoris",
    cmd_history: "Titres écoutés récemment",
    cmd_library: "Tous les titres du dossier actuel",
    cmd_folder: "Choisir le dossier musical",
    cmd_clear: "Effacer la recherche & retour",
    cmd_help: "Raccourcis clavier & souris",
    view_library: " Bibliothèque ",
    view_favorites: " Favoris ",
    view_history: " Historique ",
    list_back_hint: " Esc retour · /library ",
    empty_favorites: "Aucun favori. Appuyez sur [f] ou cliquez ★ sur un titre.",
    empty_history: "Aucun historique de lecture.",
    empty_folder: "Aucun fichier audio ici. Tapez /folder pour choisir.",
    empty_search: "Aucun titre correspondant.",
    settings_title: " Paramètres & Préférences ",
    settings_hint: " Tab onglet · Entrée/←→ changer · Esc retour ",
    tab_playback: " Lecture ",
    tab_library: " Bibliothèque ",
    btn_back: "[← Retour]",
    set_repeat: "Mode Répétition",
    set_shuffle: "Aléatoire",
    set_volume: "Volume",
    set_language: "Langue",
    set_folder: "Dossier Musical",
    set_clear_hist: "Effacer l'historique",
    set_clear_fav: "Effacer les favoris",
    repeat_off: "NON",
    repeat_all: "TOUT",
    repeat_one: "UN",
    on: "OUI",
    off: "NON",
    none: "Aucun",
    tracks_suffix: "titre(s)",
    foot_commands: "Commandes",
    foot_favorite: "Favori",
    foot_help: "Aide",
    foot_quit: "Quitter",
    help_title: " Aide ",
    help_rows: [
        ("/ ou clic barre", "Commandes (/settings, /favorites, /history, /folder)"),
        ("Entrée / dbl-clic", "Lire le titre sélectionné"),
        ("Espace / clic ⏸", "Pause ou reprendre"),
        ("n / p", "Suivant / précédent (p redémarre après 3s)"),
        ("← → / clic barre", "Avancer / reculer de 5s"),
        ("+ / -", "Augmenter / baisser le volume"),
        ("f / clic ★", "Ajouter / retirer des favoris"),
        ("r / z", "Changer répétition / aléatoire"),
        ("o", "Ouvrir le sélecteur de dossier"),
        ("Esc / q", "Retour / effacer / quitter"),
    ],
    picker_title: " Choisir le dossier musical ",
    picker_hint: " Entrée ouvrir · ← retour · Espace choisir · . cachés · ~ accueil · Esc annuler ",
    picker_audio_suffix: "fichier(s) audio dans ce dossier",
    picker_parent: "↑ .. (dossier parent)",
    picker_select: "[ ✓ Choisir ce dossier ]",
    err_open_folder: "Impossible d'ouvrir le dossier",
    err_play: "Impossible de lire",
};

const ES: Strings = Strings {
    search_placeholder: "Buscar canciones o escribe / para comandos…",
    btn_clear: "[× limpiar]",
    btn_commands: "[/] Comandos",
    tag_settings: "AJUSTES",
    tag_favorites: "FAVORITOS",
    tag_history: "HISTORIAL",
    tag_cmd: "CMD",
    cmd_settings: "Preferencias, idioma y carpeta",
    cmd_favorites: "Canciones favoritas",
    cmd_history: "Reproducidas recientemente",
    cmd_library: "Todas las pistas de la carpeta",
    cmd_folder: "Elegir carpeta de música",
    cmd_clear: "Limpiar búsqueda y volver",
    cmd_help: "Atajos de teclado y ratón",
    view_library: " Biblioteca ",
    view_favorites: " Favoritos ",
    view_history: " Historial ",
    list_back_hint: " Esc volver · /library ",
    empty_favorites: "Sin favoritos. Pulsa [f] o haz clic en ★.",
    empty_history: "Sin historial de reproducción.",
    empty_folder: "No hay archivos de audio. Escribe /folder para elegir.",
    empty_search: "No hay canciones coincidentes.",
    settings_title: " Ajustes y Preferencias ",
    settings_hint: " Tab cambiar · Enter/←→ ajustar · Esc volver ",
    tab_playback: " Reproducción ",
    tab_library: " Biblioteca ",
    btn_back: "[← Volver]",
    set_repeat: "Modo Repetir",
    set_shuffle: "Aleatorio",
    set_volume: "Volumen",
    set_language: "Idioma",
    set_folder: "Carpeta de Música",
    set_clear_hist: "Limpiar historial",
    set_clear_fav: "Limpiar favoritos",
    repeat_off: "NO",
    repeat_all: "TODO",
    repeat_one: "UNO",
    on: "SÍ",
    off: "NO",
    none: "Ninguno",
    tracks_suffix: "pista(s)",
    foot_commands: "Comandos",
    foot_favorite: "Favorito",
    foot_help: "Ayuda",
    foot_quit: "Salir",
    help_title: " Ayuda ",
    help_rows: [
        ("/ o clic barra", "Comandos (/settings, /favorites, /history, /folder)"),
        ("Enter / dbl-clic", "Reproducir pista seleccionada"),
        ("Espacio / clic ⏸", "Pausar o reanudar"),
        ("n / p", "Siguiente / anterior (p reinicia tras 3s)"),
        ("← → / clic barra", "Buscar -5s / +5s"),
        ("+ / -", "Subir / bajar volumen"),
        ("f / clic ★", "Marcar / desmarcar favorito"),
        ("r / z", "Cambiar repetir / aleatorio"),
        ("o", "Abrir selector de carpeta"),
        ("Esc / q", "Volver / limpiar / salir"),
    ],
    picker_title: " Elegir carpeta de música ",
    picker_hint: " Enter abrir · ← atrás · Espacio elegir · . ocultos · ~ inicio · Esc cancelar ",
    picker_audio_suffix: "archivo(s) de audio en esta carpeta",
    picker_parent: "↑ .. (carpeta superior)",
    picker_select: "[ ✓ Seleccionar carpeta ]",
    err_open_folder: "No se puede abrir la carpeta",
    err_play: "No se puede reproducir",
};

const ZH: Strings = Strings {
    search_placeholder: "搜索歌曲或输入 / 查看命令…",
    btn_clear: "[× 清除]",
    btn_commands: "[/] 命令",
    tag_settings: "设置",
    tag_favorites: "收藏",
    tag_history: "历史",
    tag_cmd: "命令",
    cmd_settings: "播放偏好、语言与文件夹",
    cmd_favorites: "收藏的歌曲",
    cmd_history: "最近播放的歌曲",
    cmd_library: "当前文件夹中的所有歌曲",
    cmd_folder: "选择音乐文件夹",
    cmd_clear: "清除搜索并返回曲库",
    cmd_help: "快捷键与鼠标操作",
    view_library: " 曲库 ",
    view_favorites: " 收藏 ",
    view_history: " 历史 ",
    list_back_hint: " Esc 返回 · /library ",
    empty_favorites: "暂无收藏。按 [f] 或点击 ★ 收藏歌曲。",
    empty_history: "暂无播放历史。",
    empty_folder: "此文件夹没有音频文件。输入 /folder 选择文件夹。",
    empty_search: "没有匹配的歌曲。",
    settings_title: " 设置与偏好 ",
    settings_hint: " Tab 切换 · Enter/←→ 修改 · Esc 返回 ",
    tab_playback: " 播放 ",
    tab_library: " 曲库 ",
    btn_back: "[← 返回]",
    set_repeat: "循环模式",
    set_shuffle: "随机播放",
    set_volume: "音量",
    set_language: "语言",
    set_folder: "音乐文件夹",
    set_clear_hist: "清除历史",
    set_clear_fav: "清除收藏",
    repeat_off: "关闭",
    repeat_all: "全部",
    repeat_one: "单曲",
    on: "开启",
    off: "关闭",
    none: "无",
    tracks_suffix: "首",
    foot_commands: "命令",
    foot_favorite: "收藏",
    foot_help: "帮助",
    foot_quit: "退出",
    help_title: " 帮助 ",
    help_rows: [
        ("/ 或点击搜索栏", "命令 (/settings, /favorites, /history, /folder)"),
        ("Enter / 双击", "播放选中歌曲"),
        ("空格 / 点击 ⏸", "暂停或继续"),
        ("n / p", "下一首 / 上一首 (3秒后 p 重播)"),
        ("← → / 点击进度条", "快退 5s / 快进 5s"),
        ("+ / -", "音量加 / 减"),
        ("f / 点击 ★", "收藏 / 取消收藏"),
        ("r / z", "切换循环 / 随机播放"),
        ("o", "打开文件夹选择器"),
        ("Esc / q", "返回 / 清除 / 退出"),
    ],
    picker_title: " 选择音乐文件夹 ",
    picker_hint: " Enter 打开 · ← 返回 · 空格 选择 · . 隐藏 · ~ 主目录 · Esc 取消 ",
    picker_audio_suffix: "个音频文件在此文件夹",
    picker_parent: "↑ .. (上级文件夹)",
    picker_select: "[ ✓ 选择此文件夹 ]",
    err_open_folder: "无法打开文件夹",
    err_play: "无法播放",
};

fn char_width(c: char) -> usize {
    if ('\u{2E80}'..='\u{9FFF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
        || ('\u{FF00}'..='\u{FFEF}').contains(&c)
    {
        2
    } else {
        1
    }
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

struct Config {
    dir: Option<PathBuf>,
    volume: f32,
    repeat: Repeat,
    shuffle: bool,
    lang: Lang,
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
            lang: Lang::En,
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
                "lang" => c.lang = Lang::from_code(v),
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
        s.push_str(&format!("repeat={}\n", self.repeat.key()));
        s.push_str(&format!("shuffle={}\n", self.shuffle));
        s.push_str(&format!("lang={}\n", self.lang.code()));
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
    tag: fn(&Strings) -> &'static str,
    name: &'static str,
    desc: fn(&Strings) -> &'static str,
    cmd: Cmd,
    color: Color,
}

const COMMANDS: &[CmdItem] = &[
    CmdItem { tag: |s| s.tag_settings, name: "settings", desc: |s| s.cmd_settings, cmd: Cmd::Settings, color: TEAL },
    CmdItem { tag: |s| s.tag_favorites, name: "favorites", desc: |s| s.cmd_favorites, cmd: Cmd::Favorites, color: AMBER },
    CmdItem { tag: |s| s.tag_history, name: "history", desc: |s| s.cmd_history, cmd: Cmd::History, color: TEAL },
    CmdItem { tag: |s| s.tag_cmd, name: "library", desc: |s| s.cmd_library, cmd: Cmd::Library, color: TEAL },
    CmdItem { tag: |s| s.tag_cmd, name: "folder", desc: |s| s.cmd_folder, cmd: Cmd::Folder, color: TEAL },
    CmdItem { tag: |s| s.tag_cmd, name: "clear", desc: |s| s.cmd_clear, cmd: Cmd::Clear, color: TEAL },
    CmdItem { tag: |s| s.tag_cmd, name: "help", desc: |s| s.cmd_help, cmd: Cmd::Help, color: TEAL },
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
    lang: Lang,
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
            lang: cfg.lang,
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
            lang: self.lang,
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
            Err(e) => self.message = Some(format!("{}: {e}", self.lang.strings().err_open_folder)),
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
        let s = self.lang.strings();
        COMMANDS
            .iter()
            .filter(|c| q.is_empty() || c.name.contains(&q) || (c.desc)(s).to_lowercase().contains(&q))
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
            Err(e) => self.message = Some(format!("{}: {e}", self.lang.strings().err_play)),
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
        if self.settings_tab == 0 { 4 } else { 3 }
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
            (0, 3) => {
                self.lang = if delta < 0 { self.lang.prev() } else { self.lang.next() };
                self.save_config();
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
        let s = self.lang.strings();
        let active = self.focus == Focus::Search;
        let border = if active { ACCENT } else { Color::Gray };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border);
        let inner = block.inner(area);
        f.render_widget(block, area);

        let (hint, click) = if !self.query.is_empty() || self.view != View::Library {
            (s.btn_clear, Click::ClearSearch)
        } else {
            (s.btn_commands, Click::OpenCommands)
        };
        let hw = display_width(hint) as u16;
        let left_w = inner.width.saturating_sub(hw + 1);
        let left_r = Rect { width: left_w, ..inner };
        let right_r = Rect { x: inner.x + left_w + 1, width: hw.min(inner.width), ..inner };
        self.buttons.push((right_r, click));
        self.buttons.push((left_r, Click::Search));

        let body = if self.query.is_empty() && !active {
            Line::from(vec![
                Span::styled("❯ ", Style::new().fg(ACCENT)),
                Span::styled(s.search_placeholder, Style::new().dark_gray()),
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
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(ACCENT);
        self.cmd_rect = block.inner(area);

        let cmds = self.matching_commands();
        let items: Vec<ListItem> = cmds
            .iter()
            .map(|c| {
                let tag = format!("[{}]", (c.tag)(s));
                let tag_pad = 12usize.saturating_sub(display_width(&tag));
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{tag}{}", " ".repeat(tag_pad)), Style::new().fg(c.color).bold()),
                    Span::styled(format!("{:<12} ", c.name), Style::new().bold()),
                    Span::styled((c.desc)(s), Style::new().dark_gray()),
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
        let s = self.lang.strings();
        let title = match self.view {
            View::Library => s.view_library,
            View::Favorites => s.view_favorites,
            View::History => s.view_history,
            View::Settings => s.settings_title,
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
            block = block.title_bottom(Line::from(s.list_back_hint).dark_gray().right_aligned());
        }
        self.list_rect = block.inner(area);

        if self.visible.is_empty() {
            let msg = match self.view {
                View::Favorites => s.empty_favorites,
                View::History => s.empty_history,
                _ if self.songs.is_empty() => s.empty_folder,
                _ => s.empty_search,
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
        let t0 = if self.settings_tab == 0 {
            Span::styled(s.tab_playback, Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(s.tab_playback, Style::new().dark_gray())
        };
        let t1 = if self.settings_tab == 1 {
            Span::styled(s.tab_library, Style::new().fg(TEAL).bold().underlined())
        } else {
            Span::styled(s.tab_library, Style::new().dark_gray())
        };
        let t0_w = display_width(s.tab_playback) as u16;
        let t1_w = display_width(s.tab_library) as u16;
        let back = Span::styled(s.btn_back, Style::new().fg(TEAL));
        self.buttons.push((Rect { x: tabs_r.x + 1, y: tabs_r.y, width: t0_w, height: 1 }, Click::SettingsTab(0)));
        self.buttons.push((Rect { x: tabs_r.x + 1 + t0_w + 2, y: tabs_r.y, width: t1_w, height: 1 }, Click::SettingsTab(1)));
        let bw = display_width(s.btn_back) as u16;
        let br = Rect { x: tabs_r.x + tabs_r.width.saturating_sub(bw + 1), y: tabs_r.y, width: bw, height: 1 };
        self.buttons.push((br, Click::BackToLibrary));
        f.render_widget(Paragraph::new(Line::from(vec![Span::raw(" "), t0, Span::raw("  "), t1])), tabs_r);
        f.render_widget(Paragraph::new(back), br);

        let dir_str = self
            .dir
            .as_ref()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| s.none.into());
        let rows: Vec<(&str, String)> = if self.settings_tab == 0 {
            vec![
                (s.set_repeat, self.repeat.label(s).into()),
                (s.set_shuffle, if self.shuffle { s.on } else { s.off }.into()),
                (s.set_volume, format!("{}%", (self.volume * 100.0).round() as u32)),
                (s.set_language, format!("‹ {} ›", self.lang.display_name())),
            ]
        } else {
            vec![
                (s.set_folder, dir_str),
                (s.set_clear_hist, format!("{} {}", self.history_paths.len(), s.tracks_suffix)),
                (s.set_clear_fav, format!("{} {}", self.favorites.len(), s.tracks_suffix)),
            ]
        };

        self.settings_rows_rect = rows_r;
        let w = rows_r.width as usize;
        let lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .map(|(idx, (k, v))| {
                let sel = idx == self.settings_row;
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
        let s = self.lang.strings();
        let items: [(&str, &str, Click); 4] = [
            ("/", s.foot_commands, Click::OpenCommands),
            ("f", s.foot_favorite, Click::FavoriteKey),
            ("?", s.foot_help, Click::HelpKey),
            ("q", s.foot_quit, Click::QuitKey),
        ];
        let total_w: usize = items.iter().map(|(k, d, _)| k.len() + display_width(d) + 6).sum();
        let mut x = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        let mut spans = vec![];
        for (k, d, click) in items {
            let w = (k.len() + display_width(d) + 3) as u16;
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
        let s = self.lang.strings();
        let lines: Vec<Line> = s
            .help_rows
            .iter()
            .map(|(k, d)| {
                let pad = 19usize.saturating_sub(display_width(k));
                Line::from(vec![
                    Span::styled(format!("{k}{}", " ".repeat(pad)), Style::new().fg(TEAL).bold()),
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

    fn draw_picker(&mut self, f: &mut Frame, area: Rect) {
        let s = self.lang.strings();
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
                Line::from(p.cwd.to_string_lossy().to_string()).fg(ACCENT).bold(),
                Line::from(format!("{} {}", p.audio_count, s.picker_audio_suffix)).fg(TEAL),
            ]),
            head,
        );

        p.list_rect = list;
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
            List::new(items)
                .highlight_style(Style::new().bg(ACCENT).fg(Color::White).add_modifier(Modifier::BOLD)),
            list,
            &mut p.state,
        );

        let label = s.picker_select;
        let bw = display_width(label) as u16;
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
