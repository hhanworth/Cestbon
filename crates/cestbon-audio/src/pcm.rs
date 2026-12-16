use cpal::{FromSample, Sample};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Single decoder writer and single callback reader. Release publishes a whole
/// batch; the opposite cursor is acquired before recycling any of its slots.
/// Both indices count interleaved samples; no silence is counted as progress.
pub(super) struct PcmRing {
    slots: Box<[AtomicU32]>,
    read: AtomicU64,
    written: AtomicU64,
    silence: AtomicU64,
    fade_start: AtomicU64,
    fade_len: AtomicU64,
    fade_in: std::sync::atomic::AtomicBool,
}
impl PcmRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            read: 0.into(),
            written: 0.into(),
            silence: 0.into(),
            fade_start: 0.into(),
            fade_len: 0.into(),
            fade_in: false.into(),
        }
    }
    pub fn consumed(&self) -> u64 {
        self.read.load(Ordering::Acquire)
    }
    pub fn drained(&self) -> bool {
        self.consumed() == self.written.load(Ordering::Acquire)
    }
    fn slot(&self, position: u64) -> &AtomicU32 {
        &self.slots[position as usize % self.slots.len()]
    }
    pub fn push(&self, src: &[f32]) -> usize {
        let w = self.written.load(Ordering::Relaxed);
        let n = src
            .len()
            .min(self.slots.len() - (w - self.consumed()) as usize);
        for (i, sample) in src[..n].iter().enumerate() {
            self.slot(w + i as u64)
                .store(sample.to_bits(), Ordering::Relaxed);
        }
        self.written.store(w + n as u64, Ordering::Release);
        n
    }
    pub fn fade(&self, delay: u64, length: u64, incoming: bool) {
        let silence = if incoming { delay } else { 0 };
        self.silence.store(silence, Ordering::Relaxed);
        self.fade_start
            .store(self.consumed() + delay - silence, Ordering::Relaxed);
        self.fade_in.store(incoming, Ordering::Relaxed);
        self.fade_len.store(length, Ordering::Release);
    }
    pub fn clear_fade(&self) {
        self.fade_len.store(0, Ordering::Release);
        self.silence.store(0, Ordering::Relaxed);
    }
    pub fn render<T: Sample + FromSample<f32>>(&self, dst: &mut [T], volume: f32) {
        let len = self.fade_len.load(Ordering::Acquire);
        let skip = self.silence.load(Ordering::Relaxed).min(dst.len() as u64) as usize;
        if skip > 0 {
            self.silence
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    Some(n.saturating_sub(skip as u64))
                })
                .ok();
            dst[..skip].fill(T::from_sample(0.));
        }
        let dst = &mut dst[skip..];
        let r = self.read.load(Ordering::Relaxed);
        let n = dst
            .len()
            .min((self.written.load(Ordering::Acquire) - r) as usize);
        let start = self.fade_start.load(Ordering::Relaxed);
        let incoming = self.fade_in.load(Ordering::Relaxed);
        for (i, sample) in dst[..n].iter_mut().enumerate() {
            let pos = r + i as u64;
            let gain = if len == 0 {
                volume
            } else {
                let phase = (pos.saturating_sub(start) as f32 / len as f32).min(1.);
                volume * (if incoming { phase } else { 1. - phase }).sqrt()
            };
            *sample = T::from_sample(f32::from_bits(self.slot(pos).load(Ordering::Relaxed)) * gain);
        }
        self.read.store(r + n as u64, Ordering::Release);
        dst[n..].fill(T::from_sample(0.));
    }
    pub fn available_samples(&self) -> usize {
        let consumed = self.consumed();
        self.written
            .load(Ordering::Acquire)
            .saturating_sub(consumed) as usize
    }
    /// Copies complete interleaved frames at the playhead without consuming
    /// them. Stereo meters must not cancel opposing channels during a downmix.
    pub fn peek(&self, channels: usize, max_frames: usize) -> Vec<f32> {
        let r = self.consumed();
        let frames =
            ((self.written.load(Ordering::Acquire) - r) as usize / channels).min(max_frames);
        (0..frames * channels)
            .map(|i| f32::from_bits(self.slot(r + i as u64).load(Ordering::Relaxed)))
            .collect()
    }
}
