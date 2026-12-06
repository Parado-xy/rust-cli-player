# MusicBox (`rust-cli-player`)

Terminal music player in Rust with a multi-band graphic & parametric equalizer.

## Context pointers

- **Domain terms**: read [GLOSSARY.md](GLOSSARY.md) before naming or documenting player concepts (`Track`, `Library`, `Favorites`, `Play history`, `Skip-back stack`, `Command palette`).
- **EQ DSP vs. UI visualization**: [src/eq/](src/eq/mod.rs) (`engine.rs`, `limiter.rs`, `preset.rs`, `import.rs`) processes arbitrary band counts (`Vec<BandSetting>`) in parallel (`0..=2`) + series (`3..=6`) stages; [src/ui/eq.rs](src/ui/eq.rs) renders the 10-column right-panel meter and the `Presets EQ` browser modal, while [src/ui/mod.rs](src/ui/mod.rs) owns the remaining TUI layout and panels.
- **App state & input**: [src/lib.rs](src/lib.rs) owns `App`, event handling, and `run()`, delegating rendering to [src/ui/](src/ui/mod.rs) and audio I/O to [src/audio.rs](src/audio.rs) / [src/playback.rs](src/playback.rs).
- **Preset catalog packaging**: [build.rs](build.rs) embeds `assets/eq-presets/auto_eq.db` (gitignored) via `has_embedded_auto_eq_db` when present; [src/eq_browser.rs](src/eq_browser.rs) and tests must stay green both with and without the database on disk.
- **Diagnostic logging**: set `MUSICBOX_DEBUG_LOG=/path/to/file` to trace playback, shuffle, and UI events.
- **Verification**: run `cargo test --locked`, `cargo clippy --all-targets --all-features`, and `cargo build --release --locked` (matching [.github/workflows/ci.yml](.github/workflows/ci.yml)); reinstall global binaries with `cargo install --path . --locked` after CLI/TUI changes when testing outside `cargo run`.
