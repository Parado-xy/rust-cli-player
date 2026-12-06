//! The audio seam: everything `PlaybackController` needs from a sound device.

use crate::eq::{EqPreset, EqSource, Equalizer, SharedEqualizer};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::{
    fs::File,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// What the playback logic needs from an audio device.
///
/// `load` replaces whatever is playing and starts the new track immediately.
/// Volume is a property of the backend and survives `load` and `stop`.
pub trait AudioBackend {
    /// Start playing `path`. Returns the track length when known.
    fn load(&mut self, path: &Path) -> Result<Option<Duration>, String>;
    fn stop(&mut self);
    fn pause(&mut self);
    fn resume(&mut self);
    fn is_paused(&self) -> bool;
    fn position(&self) -> Duration;
    fn seek(&mut self, to: Duration);
    /// True once the loaded track has played to its end.
    fn is_finished(&self) -> bool;
    fn set_volume(&mut self, volume: f32);
    /// Select the equalizer preset (`None` = off). Applies to the current
    /// track and to every later one. Backends without an equalizer ignore it.
    fn set_equalizer(&mut self, _preset: Option<&EqPreset>) {}
}

/// Production adapter: the default system output through `rodio`.
pub struct RodioAdapter {
    // Kept alive for as long as the player is: dropping it silences the output.
    device: MixerDeviceSink,
    player: Player,
    volume: f32,
    eq_preset: Option<EqPreset>,
    /// Equalizer of the track being played (rate/channels are per track).
    eq: Option<SharedEqualizer>,
}

impl RodioAdapter {
    pub fn open(volume: f32) -> Result<Self, Box<dyn std::error::Error>> {
        let device = DeviceSinkBuilder::from_default_device()?
            .with_buffer_size(rodio::cpal::BufferSize::Fixed(4096))
            .with_error_callback(|err| {
                // XRuns are recoverable device timing glitches; stderr corrupts the active TUI.
                if err.kind() != rodio::CpalErrorKind::Xrun {
                    eprintln!("audio stream error: {err}");
                }
            })
            .open_sink_or_fallback()?;
        let player = Player::connect_new(device.mixer());
        player.set_volume(volume);
        Ok(Self {
            device,
            player,
            volume,
            eq_preset: None,
            eq: None,
        })
    }

    fn apply_preset(eq: &SharedEqualizer, preset: Option<&EqPreset>) {
        let Ok(mut eq) = eq.lock() else { return };
        match preset {
            Some(p) => {
                // Keep the old bands if the maths rejects the preset.
                if eq.set_bands(p.settings()).is_ok() {
                    eq.set_preamp_mb(p.headroom_mb());
                    eq.set_enabled(true);
                }
            }
            None => eq.set_enabled(false),
        }
    }

    fn fresh_player(&mut self) {
        self.player.stop();
        self.player = Player::connect_new(self.device.mixer());
        self.player.set_volume(self.volume);
    }
}

impl AudioBackend for RodioAdapter {
    fn load(&mut self, path: &Path) -> Result<Option<Duration>, String> {
        // `Decoder::try_from(File)` (not `BufReader`) lets rodio read the byte
        // length, which is what makes seeking and full-length playback work.
        let source = File::open(path)
            .map_err(|e| e.to_string())
            .and_then(|f| Decoder::try_from(f).map_err(|e| e.to_string()))?;
        let total = source.total_duration();
        let eq = Arc::new(Mutex::new(Equalizer::new(
            source.sample_rate().get() as i32,
            usize::from(source.channels().get()),
        )));
        Self::apply_preset(&eq, self.eq_preset.as_ref());
        self.eq = Some(eq.clone());
        self.fresh_player();
        self.player.append(EqSource::new(source, eq));
        Ok(total)
    }

    fn stop(&mut self) {
        self.fresh_player();
    }

    fn pause(&mut self) {
        self.player.pause();
    }

    fn resume(&mut self) {
        self.player.play();
    }

    fn is_paused(&self) -> bool {
        self.player.is_paused()
    }

    fn position(&self) -> Duration {
        self.player.get_pos()
    }

    fn seek(&mut self, to: Duration) {
        let _ = self.player.try_seek(to);
    }

    fn is_finished(&self) -> bool {
        self.player.empty()
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        self.player.set_volume(volume);
    }

    fn set_equalizer(&mut self, preset: Option<&EqPreset>) {
        self.eq_preset = preset.copied();
        if let Some(eq) = &self.eq {
            Self::apply_preset(eq, preset);
        }
    }
}

/// Test adapter: records what was asked of it and lets tests drive the clock.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::path::PathBuf;

    #[derive(Default)]
    pub struct FakeAudio {
        pub loaded: Vec<PathBuf>,
        pub playing: bool,
        pub paused: bool,
        pub pos: Duration,
        pub volume: f32,
        pub finished: bool,
        pub total: Option<Duration>,
        /// Paths whose `load` fails.
        pub broken: Vec<PathBuf>,
    }

    impl AudioBackend for FakeAudio {
        fn load(&mut self, path: &Path) -> Result<Option<Duration>, String> {
            if self.broken.iter().any(|p| p == path) {
                return Err("boom".into());
            }
            self.loaded.push(path.to_path_buf());
            self.playing = true;
            self.paused = false;
            self.finished = false;
            self.pos = Duration::ZERO;
            Ok(self.total)
        }
        fn stop(&mut self) {
            self.playing = false;
            self.pos = Duration::ZERO;
        }
        fn pause(&mut self) {
            self.paused = true;
        }
        fn resume(&mut self) {
            self.paused = false;
        }
        fn is_paused(&self) -> bool {
            self.paused
        }
        fn position(&self) -> Duration {
            self.pos
        }
        fn seek(&mut self, to: Duration) {
            self.pos = to;
        }
        fn is_finished(&self) -> bool {
            self.finished
        }
        fn set_volume(&mut self, volume: f32) {
            self.volume = volume;
        }
    }
}
