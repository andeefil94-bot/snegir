//! Ограниченная, плавная автоматическая регулировка уровня каждого источника.
use rodio::{source::SeekError, Source};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub static ENABLED: AtomicBool = AtomicBool::new(false);

pub struct Normalize<S> {
    inner: S,
    power: f32,
    gain: f32,
    smoothing: f32,
    count: u32,
    enabled: bool,
}

impl<S: Source<Item = f32>> Normalize<S> {
    pub fn new(inner: S) -> Self {
        let samples = inner.sample_rate().max(8000) as f32 * inner.channels().max(1) as f32;
        Self { inner, power: 0.18 * 0.18, gain: 1.0, smoothing: 1.0 / (samples * 3.0), count: 0, enabled: ENABLED.load(Ordering::Relaxed) }
    }
}

impl<S: Source<Item = f32>> Iterator for Normalize<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let sample = self.inner.next()?;
        self.count += 1;
        if self.count >= 512 {
            self.count = 0;
            self.enabled = ENABLED.load(Ordering::Relaxed);
        }
        self.power += self.smoothing * (sample * sample - self.power);
        // Тишина не должна вызывать неконтролируемое усиление.
        let target = if self.enabled && self.power > 0.0001 {
            (0.18 / self.power.sqrt()).clamp(0.5, 2.0)
        } else { 1.0 };
        self.gain += self.smoothing * (target - self.gain);
        Some(sample * self.gain)
    }
}

impl<S: Source<Item = f32>> Source for Normalize<S> {
    fn current_frame_len(&self) -> Option<usize> { self.inner.current_frame_len() }
    fn channels(&self) -> u16 { self.inner.channels() }
    fn sample_rate(&self) -> u32 { self.inner.sample_rate() }
    fn total_duration(&self) -> Option<Duration> { self.inner.total_duration() }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.power = 0.18 * 0.18;
        self.gain = 1.0;
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_is_bounded_and_can_be_switched_off() {
        ENABLED.store(true, Ordering::Relaxed);
        let src = rodio::buffer::SamplesBuffer::new(1, 8000, vec![0.05f32; 100_000]);
        let mut normalized = Normalize::new(src);
        let last = normalized.by_ref().take(80_000).last().unwrap();
        assert!(last > 0.05 && last <= 0.1, "{last}");
        ENABLED.store(false, Ordering::Relaxed);
        let tail = normalized.last().unwrap();
        assert!(tail < last && tail >= 0.05, "{tail}");
    }
}
