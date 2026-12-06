<div align="center">

# 🎵 MusicBox (`rust-cli-player`)

**A fast, modern terminal music player in Rust with a multi-band graphic & parametric equalizer, adaptive 3-pane TUI, and full mouse & keyboard control.**

[![CI](https://img.shields.io/github/actions/workflow/status/Parado-xy/rust-cli-player/ci.yml?branch=master&label=CI&logo=github)](.github/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![Tests](https://img.shields.io/badge/tests-116%20passing-brightgreen)
![License](https://img.shields.io/badge/license-MIT-blue)

</div>

---

## 📸 Screenshots

### Adaptive 3-Pane Player, Live Spectrum & Parametric/Graphic EQ
![MusicBox 3-pane TUI with live 10-band equalizer](assets/screenshots/tui-main.png)

### Live-Preview Equalizer Preset Browser (AutoEQ + Custom Profiles)
![Searchable Presets EQ modal with live preview](assets/screenshots/tui-eq-browser.png)

---

## ✨ What's New & Key Benefits

- **🎛️ Studio-Grade Multi-Band Equalizer (`src/eq/`)**
  - **Graphic & Parametric DSP**: arbitrary band counts routed across parallel low/high-shelf + bandpass filters (`types 0..=2`) and series biquad cascades (`types 3..=6`).
  - **Clean Output Protection**: `-24..=+24 dB` preamp, automatic/manual headroom compensation, and a post-EQ soft peak limiter (`L` / `[` `]`).
  - **Live Audition & Persistence**: hover, scroll, or arrow through presets in `Presets EQ` for instant zero-commit preview (`Esc` reverts, `Enter` saves); your active preset—even custom AutoEQ/JSON/`PaP1` profiles—is restored and preselected on next launch.
  - **20,500+ AutoEQ Profiles**: searches local overrides (`~/.config/musicbox/presets/`, `~/.config/musicbox/auto_eq.db`) or an embedded `auto_eq.db` catalog materialized into cache for standalone global installs.
- **🔀 True Non-Repeating Shuffle (`src/playback.rs`)**
  - Uses a **Fisher–Yates shuffle bag without replacement**: every **Track** in the active view plays once before any track can repeat (no boundary `X → X` repeats), stops cleanly after one pass under `Repeat::Off`, and adapts dynamically when filtering or switching to **Favorites**.
- **⏯️ Seamless Session Resume (`src/config.rs`, `src/audio.rs`)**
  - Reopens directly on your last playing **Track** paused at its exact saved timestamp—zero audio blip—alongside volume, repeat/shuffle modes, language, theme, **Favorites**, **Play history** (up to 30 tracks), and active EQ settings.
- **🖱️ Spacious Adaptive TUI & Full Mouse Support (`src/ui/`)**
  - Automatically adapts between **Dark** and **Light** palettes matching your desktop (`gsettings`, `GTK_THEME`, `COLORFGBG`) or switches manually in Settings.
  - Click/double-click tracks, scrub the progress/volume bars, scroll cleanly with non-wrapping wheel + proportional scrollbars, star favorites (`★`), browse folders interactively, or trigger actions via the `/` **Command palette**.
- **🎧 Wide Format Support & Accurate Long-Track Durations**
  - Plays `MP3`, `FLAC`, `M4A`, `AAC`, `WAV`, `OGG`, `OPUS`, and `MP4` (`mvhd` v0/v1 parsing fixes durations for `> 1h` mixes).
- **🌍 Multi-Language UI**: English (`en`), Français (`fr`), Español (`es`), and 中文 (`zh`).

---

## 📦 Installation

### Prerequisites

- **Rust** stable toolchain (`cargo`, `rustc`)
- **Linux (Debian/Ubuntu)**: ALSA development headers for audio output:
  ```bash
  sudo apt-get update && sudo apt-get install -y libasound2-dev pkg-config
  ```

### Build & Install Globally

```bash
git clone https://github.com/Parado-xy/rust-cli-player.git
cd rust-cli-player

# Install `musicbox-tui`, `rclip`, and `rust-cli-player` into ~/.cargo/bin
cargo install --path . --locked
```

> **Tip:** To bundle an offline AutoEQ SQLite catalog (`auto_eq.db`) directly into the compiled binary, place it at `assets/eq-presets/auto_eq.db` (gitignored) before building/installing, or drop it into `~/.config/musicbox/auto_eq.db` at runtime.

---

## 🚀 Usage

Run any of the three installed binaries (`musicbox-tui`, `rclip`, or `rust-cli-player`):

```bash
# Launch with your music folder (remembers last folder, track, position, and EQ)
musicbox-tui --dir ~/Music

# Launch with a startup preset file, preamp override, and limiter enabled
musicbox-tui --dir ~/Music --eq-preset ./my-headphones.pa-eq-preset --eq-preamp -3.5 --eq-limiter
```

### CLI Options

| Flag | Description |
|---|---|
| `-d, --dir <DIRECTORY>` | Music folder to open (defaults to last saved folder, or opens the folder picker) |
| `--eq-preset <FILE>` | Load a `.pa-eq-preset` (`PaP1` binary or JSON) file at startup |
| `--eq-preamp <DB>` | Override EQ preamp gain in dB (`-24..=24`) |
| `--eq-headroom <DB>` | Override EQ auto-headroom in dB (`-24..=0`) |
| `--eq-limiter` | Enable the post-EQ peak limiter to prevent output clipping |
| `-h, --help` | Print CLI help |
| `-V, --version` | Print version |

### Diagnostics

Set `MUSICBOX_DEBUG_LOG` to append timestamped playback, shuffle, track-restore, and EQ events to a file without disturbing the terminal UI:

```bash
MUSICBOX_DEBUG_LOG=/tmp/musicbox.log musicbox-tui
```

---

## ⌨️ Keyboard & Mouse Controls

| Input | Action |
|---|---|
| `/` or click search bar | Filter **Library** or run slash commands (`/settings`, `/favorites`, `/history`, `/folder`, `/help`) |
| `Enter` / Double-click | Play selected **Track** |
| `Space` / Click `⏸` | Pause or resume playback |
| `n` / `p` | Next track / Previous (**Skip-back stack**; `p` restarts track after 3s) |
| `←` `→` / Click progress bar | Seek `-5s` / `+5s` or jump directly to timestamp |
| `+` / `-` / Click volume bar | Adjust volume |
| `f` / Click `★` | Toggle **Favorites** |
| `r` / `z` | Cycle repeat (`Off` / `All` / `One`) / Toggle Fisher–Yates shuffle |
| `e` / `P` | Cycle active EQ preset / Open `Presets EQ` live-preview browser |
| `L` / `[` `]` | Toggle post-EQ limiter / Adjust preamp (`-1 dB` / `+1 dB`) |
| `1`–`4` / `o` | Switch view (**Library**, **Favorites**, **Play history**, **Settings**) / Choose music folder |
| Mouse wheel | Smooth non-wrapping scroll inside lists & modals |
| `?` / `Esc` / `q` | Toggle help overlay / Back or clear filter / Quit (saving session) |

---

## 🏗️ Architecture

```text
src/
├── main.rs            # `rust-cli-player` entrypoint
├── bin/
│   ├── musicbox-tui.rs
│   └── rclip.rs
├── lib.rs             # App state, event loop, keyboard/mouse dispatch, integration tests
├── ui/
│   ├── mod.rs         # Adaptive 3-pane TUI layout, views, dock, settings, picker
│   └── eq.rs          # 10-column spectrum/EQ panel & live-preview Presets EQ browser
├── eq/                # Multi-band biquad DSP (parallel + series stages), limiter, PaP1/JSON/SQLite importers
├── eq_browser.rs      # Embedded & user EQ preset discovery + active preset preselection
├── playback.rs        # Playback policy, Fisher-Yates shuffle bag, Repeat modes, Skip-back stack
├── audio.rs           # `AudioBackend` seam, `rodio` adapter, seamless paused startup restore
├── library.rs         # Folder scanner, Library/Favorites/Play history views, search filtering
├── config.rs          # Atomic `ConfigStore` persistence (track, position, EQ preset data, preferences)
├── hitmap.rs          # Frame-accurate mouse hit-testing
├── palette.rs         # Slash Command palette
├── picker.rs          # Interactive folder browser
├── settings.rs        # Settings tabs & actions
├── i18n.rs            # Translations (`en`, `fr`, `es`, `zh`) & CJK display width helpers
├── theme.rs           # System light/dark auto-detection & palettes
└── debug_log.rs       # Opt-in `MUSICBOX_DEBUG_LOG` file logger
```

---

## 🧪 Verification & Contributing

Contributions are welcome! This repository includes a CI workflow ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) and a versioned pre-commit hook ([`.githooks/pre-commit`](.githooks/pre-commit)):

```bash
# Optional: enable the tracked pre-commit hook locally
git config --local core.hooksPath .githooks

# Run the full verification suite
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
cargo build --release --locked
```

---

## 📄 License & Credits

- **License:** MIT
- **Author:** ojalla (with adaptive TUI, multi-band EQ DSP, and modular architecture extensions)
- **Built with:** [ratatui](https://github.com/ratatui/ratatui) · [rodio](https://github.com/RustAudio/rodio) · [clap](https://github.com/clap-rs/clap) · [rusqlite](https://github.com/rusqlite/rusqlite) · [serde](https://github.com/serde-rs/serde)
