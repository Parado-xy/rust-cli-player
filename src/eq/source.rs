//! Rodio adapter: runs an [`Equalizer`] over any `Source`.
//!
//! `RodioAdapter::load` wraps the decoder in an `EqSource` before
//! `player.append`. The shared handle lets the UI change bands while audio plays.

use super::engine::Equalizer;
use rodio::{
    source::SeekError,
    {ChannelCount, Sample, SampleRate, Source},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

pub type SharedEqualizer = Arc<Mutex<Equalizer>>;

/// Frames processed per EQ block (~5.3 ms at 48 kHz).
const BLOCK_FRAMES: usize = 256;

pub struct EqSource<S: Source> {
    inner: S,
    eq: SharedEqualizer,
    buf: Vec<f32>,
    pos: usize,
}

impl<S: Source> EqSource<S> {
    /// `eq` must have been created with this source's sample rate and
    /// channel count.
    pub fn new(inner: S, eq: SharedEqualizer) -> Self {
        let n = usize::from(inner.channels().get());
        Self {
            inner,
            eq,
            buf: Vec::with_capacity(n * BLOCK_FRAMES),
            pos: 0,
        }
    }

    fn refill(&mut self) -> bool {
        let n = usize::from(self.inner.channels().get());
        let cap = n * BLOCK_FRAMES;
        self.buf.clear();
        self.pos = 0;
        for _ in 0..cap {
            match self.inner.next() {
                Some(s) => self.buf.push(s),
                None => break,
            }
        }
        if self.buf.is_empty() {
            return false;
        }
        if let Ok(mut eq) = self.eq.lock() {
            eq.process(&mut self.buf);
            eq.analyze_spectrum(&self.buf);
        }
        true
    }
}

impl<S: Source> Iterator for EqSource<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.pos >= self.buf.len() && !self.refill() {
            return None;
        }
        let s = self.buf[self.pos];
        self.pos += 1;
        Some(s)
    }
}

impl<S: Source> Source for EqSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.buf.clear();
        self.pos = 0;
        if let Ok(mut eq) = self.eq.lock() {
            eq.reset();
        }
        Ok(())
    }
}
