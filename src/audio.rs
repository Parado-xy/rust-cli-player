//! The audio seam: everything `PlaybackController` needs from a sound device.

use crate::eq::{DecodedPreset, EqPreset, EqSource, Equalizer, SharedEqualizer};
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
    /// Load `path` in a paused state at `position` without starting audible playback.
    fn load_paused(&mut self, path: &Path, position: Duration) -> Result<Option<Duration>, String> {
        let total = self.load(path)?;
        self.pause();
        let target = clamp_restore_position(position, total);
        if !target.is_zero() {
            self.seek(target);
        }
        Ok(total)
    }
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
    /// Select a decoded preset (`None` = off), preserving its graphic/parametric mode and preamp.
    fn set_equalizer_preset(&mut self, _preset: Option<&DecodedPreset>) {}
    /// Override equalizer preamp in dB (`None` = use preset's preamp).
    fn set_eq_preamp_db(&mut self, _preamp_db: Option<f32>) {}
    /// Override equalizer headroom in dB (`None` = automatic).
    fn set_eq_headroom_db(&mut self, _headroom_db: Option<f32>) {}
    /// Enable or disable the post-EQ peak limiter.
    fn set_eq_limiter(&mut self, _enabled: bool) {}
    /// Current 10-band audio spectrum levels (`0.0..=1.0`) for live visualization.
    fn spectrum(&self) -> [f32; 10] {
        [0.0; 10]
    }
}

fn clamp_restore_position(position: Duration, total: Option<Duration>) -> Duration {
    match total {
        Some(t) if position >= t => t.saturating_sub(Duration::from_secs(1)),
        _ => position,
    }
}

/// Read the exact track duration from an MP4/M4A `moov -> mvhd` box.
/// Avoids timescale mismatch when a container also carries a video/cover stream.
fn mp4_mvhd_duration(path: &Path) -> Option<Duration> {
    use std::io::{Read, Seek, SeekFrom};
    let ext = path.extension()?.to_str()?;
    if !ext.eq_ignore_ascii_case("m4a") && !ext.eq_ignore_ascii_case("mp4") {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let file_len = f.metadata().ok()?.len();

    fn find_box(
        f: &mut File,
        mut pos: u64,
        end: u64,
        target: &[u8; 4],
    ) -> Option<(u64, u64)> {
        let mut hdr = [0u8; 16];
        while pos + 8 <= end {
            f.seek(SeekFrom::Start(pos)).ok()?;
            f.read_exact(&mut hdr[..8]).ok()?;
            let size32 = u32::from_be_bytes(hdr[0..4].try_into().ok()?) as u64;
            let (box_size, header_len) = if size32 == 1 {
                if pos + 16 > end {
                    return None;
                }
                f.read_exact(&mut hdr[8..16]).ok()?;
                (u64::from_be_bytes(hdr[8..16].try_into().ok()?), 16u64)
            } else if size32 == 0 {
                (end - pos, 8u64)
            } else {
                (size32, 8u64)
            };
            if box_size < header_len || pos + box_size > end {
                return None;
            }
            if &hdr[4..8] == target {
                return Some((pos + header_len, pos + box_size));
            }
            pos += box_size;
        }
        None
    }

    let (moov_start, moov_end) = find_box(&mut f, 0, file_len, b"moov")?;
    let (mvhd_start, mvhd_end) = find_box(&mut f, moov_start, moov_end, b"mvhd")?;
    if mvhd_end - mvhd_start < 20 {
        return None;
    }
    f.seek(SeekFrom::Start(mvhd_start)).ok()?;
    let mut buf = [0u8; 32];
    let to_read = ((mvhd_end - mvhd_start) as usize).min(buf.len());
    f.read_exact(&mut buf[..to_read]).ok()?;
    let version = buf[0];
    let (timescale, duration) = if version == 0 && to_read >= 20 {
        let ts = u32::from_be_bytes(buf[12..16].try_into().ok()?) as u64;
        let dur = u32::from_be_bytes(buf[16..20].try_into().ok()?) as u64;
        (ts, dur)
    } else if version == 1 && to_read >= 32 {
        let ts = u32::from_be_bytes(buf[20..24].try_into().ok()?) as u64;
        let dur = u64::from_be_bytes(buf[24..32].try_into().ok()?);
        (ts, dur)
    } else {
        return None;
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    Some(Duration::from_secs_f64(duration as f64 / timescale as f64))
}

/// Production adapter: the default system output through `rodio`.
pub struct RodioAdapter {
    // Kept alive for as long as the player is: dropping it silences the output.
    device: MixerDeviceSink,
    player: Player,
    volume: f32,
    eq_preset: Option<DecodedPreset>,
    eq_auto_headroom: bool,
    eq_preamp_override_db: Option<f32>,
    eq_headroom_override_db: Option<f32>,
    eq_limiter: bool,
    /// Equalizer of the track being played (rate/channels are per track).
    eq: Option<SharedEqualizer>,
}

impl RodioAdapter {
    pub fn open(volume: f32) -> Result<Self, Box<dyn std::error::Error>> {
        let mut device = DeviceSinkBuilder::from_default_device()?
            .with_buffer_size(rodio::cpal::BufferSize::Fixed(4096))
            .with_error_callback(|err| {
                // XRuns are recoverable device timing glitches; stderr corrupts the active TUI.
                if err.kind() != rodio::CpalErrorKind::Xrun {
                    eprintln!("audio stream error: {err}");
                }
            })
            .open_sink_or_fallback()?;
        device.log_on_drop(false);
        let player = Player::connect_new(device.mixer());
        player.set_volume(volume);
        Ok(Self {
            device,
            player,
            volume,
            eq_preset: None,
            eq_auto_headroom: false,
            eq_preamp_override_db: None,
            eq_headroom_override_db: None,
            eq_limiter: false,
            eq: None,
        })
    }

    fn apply_eq_state(&self, eq: &SharedEqualizer, snap: bool) {
        let Ok(mut eq) = eq.lock() else { return };
        eq.set_limiter_enabled(self.eq_limiter);
        match &self.eq_preset {
            Some(p) => {
                // Keep the old bands if the maths rejects the preset.
                if eq.apply_preset(p).is_ok() {
                    if let Some(preamp_db) = self.eq_preamp_override_db {
                        eq.set_preamp_mb(preamp_db * 100.0);
                    }
                    let headroom_mb = match self.eq_headroom_override_db {
                        Some(h_db) => h_db * 100.0,
                        None if self.eq_auto_headroom => p.headroom_mb(),
                        None => 0.0,
                    };
                    eq.set_no_dvc_headroom_mb(headroom_mb);
                    eq.set_enabled(true);
                    if snap {
                        eq.snap_gains();
                    }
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

    fn load_inner(
        &mut self,
        path: &Path,
        paused: bool,
        position: Duration,
    ) -> Result<Option<Duration>, String> {
        // `Decoder::try_from(File)` (not `BufReader`) lets rodio read the byte
        // length, which is what makes seeking and full-length playback work.
        let source = File::open(path)
            .map_err(|e| e.to_string())
            .and_then(|f| Decoder::try_from(f).map_err(|e| e.to_string()))?;
        let total = mp4_mvhd_duration(path).or_else(|| source.total_duration());
        let eq = Arc::new(Mutex::new(Equalizer::new(
            source.sample_rate().get() as i32,
            usize::from(source.channels().get()),
        )));
        self.apply_eq_state(&eq, true);
        self.eq = Some(eq.clone());
        self.fresh_player();
        // Pause before appending so `PeriodicAccess` pauses on sample 0 with no audio blip.
        if paused {
            self.player.pause();
        }
        self.player.append(EqSource::new(source, eq));
        let target = clamp_restore_position(position, total);
        if !target.is_zero() {
            let _ = self.player.try_seek(target);
        }
        Ok(total)
    }
}

impl AudioBackend for RodioAdapter {
    fn load(&mut self, path: &Path) -> Result<Option<Duration>, String> {
        self.load_inner(path, false, Duration::ZERO)
    }

    fn load_paused(&mut self, path: &Path, position: Duration) -> Result<Option<Duration>, String> {
        self.load_inner(path, true, position)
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
        self.eq_preset = preset.map(EqPreset::to_decoded);
        self.eq_auto_headroom = preset.is_some();
        if let Some(eq) = &self.eq {
            self.apply_eq_state(eq, false);
        }
    }

    fn set_equalizer_preset(&mut self, preset: Option<&DecodedPreset>) {
        self.eq_preset = preset.cloned();
        self.eq_auto_headroom = false;
        if let Some(eq) = &self.eq {
            self.apply_eq_state(eq, false);
        }
    }

    fn set_eq_preamp_db(&mut self, preamp_db: Option<f32>) {
        self.eq_preamp_override_db = preamp_db;
        if let Some(eq) = &self.eq {
            self.apply_eq_state(eq, false);
        }
    }

    fn set_eq_headroom_db(&mut self, headroom_db: Option<f32>) {
        self.eq_headroom_override_db = headroom_db;
        if let Some(eq) = &self.eq {
            self.apply_eq_state(eq, false);
        }
    }

    fn set_eq_limiter(&mut self, enabled: bool) {
        self.eq_limiter = enabled;
        if let Some(eq) = &self.eq {
            self.apply_eq_state(eq, false);
        }
    }

    fn spectrum(&self) -> [f32; 10] {
        if self.player.is_paused() || self.player.empty() {
            return [0.0; 10];
        }
        self.eq
            .as_ref()
            .and_then(|eq| eq.lock().ok().map(|e| e.spectrum()))
            .unwrap_or([0.0; 10])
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

    #[test]
    fn mp4_mvhd_duration_parses_long_tracks() {
        // Minimal MP4 with moov -> mvhd v0: timescale=12800, duration=54924220 (~1:11:30.95).
        let mut mvhd = vec![0u8; 28];
        mvhd[0..4].copy_from_slice(&28u32.to_be_bytes());
        mvhd[4..8].copy_from_slice(b"mvhd");
        // version=0, flags=0 (bytes 8..12), ctime/mtime (12..20)
        mvhd[20..24].copy_from_slice(&12_800u32.to_be_bytes());
        mvhd[24..28].copy_from_slice(&54_924_220u32.to_be_bytes());

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&((8 + mvhd.len()) as u32).to_be_bytes());
        mp4.extend_from_slice(b"moov");
        mp4.extend_from_slice(&mvhd);

        let path = std::env::temp_dir().join(format!("musicbox-mvhd-{}.m4a", std::process::id()));
        std::fs::write(&path, &mp4).unwrap();
        let dur = mp4_mvhd_duration(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(dur.as_secs(), 4290); // 1:11:30
    }
}
