#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Bounded, UI-independent audio visualization analysis.

use std::sync::Arc;

use rustfft::{FftPlanner, num_complex::Complex};

/// Linear PCM sample levels, measured before windowing, FFT or output gain.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SignalLevels {
    /// Root mean square over all supplied channel samples (not downmixed).
    pub rms: f32,
    /// Largest absolute sample over all channels.
    pub peak: f32,
}
impl SignalLevels {
    /// No samples means no measurement; zero-valued samples are real silence.
    pub fn measure(samples: &[f32]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let (mut energy, mut peak) = (0.0_f64, 0.0_f32);
        for &v in samples {
            energy += f64::from(v) * f64::from(v);
            peak = peak.max(v.abs());
        }
        Some(Self {
            rms: (energy / samples.len() as f64).sqrt() as f32,
            peak,
        })
    }
}

/// A normalized one-sided FFT magnitude frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SpectrumFrame {
    sequence: u64,
    magnitudes: Arc<[f32]>,
}

impl SpectrumFrame {
    /// Returns the producer sequence number.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    /// Returns the number of frequency bins.
    pub fn bin_count(&self) -> usize {
        self.magnitudes.len()
    }
    /// Returns one normalized bin amplitude.
    pub fn amplitude(&self, index: usize) -> Option<f32> {
        self.magnitudes.get(index).copied()
    }
    /// Returns all normalized magnitudes.
    pub fn magnitudes(&self) -> &[f32] {
        &self.magnitudes
    }
}

/// Errors from spectrum analysis configuration or input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnalysisError {
    /// FFT size must be a non-zero power of two.
    InvalidWindowSize,
    /// PCM must contain complete frames and have one or two channels.
    InvalidFrameLayout,
    /// Input must fit in the configured finite analysis window.
    InputTooLong {
        /// Number of input frames supplied.
        actual: usize,
        /// Configured maximum window size.
        max: usize,
    },
}

/// Computes a bounded one-sided spectrum from a mono PCM window.
pub struct FftAnalyzer {
    window_size: usize,
    fft: Arc<dyn rustfft::Fft<f32>>,
    sequence: u64,
}

impl FftAnalyzer {
    /// Creates an analyzer for a power-of-two window size.
    pub fn new(window_size: usize) -> Result<Self, AnalysisError> {
        if window_size == 0 || !window_size.is_power_of_two() {
            return Err(AnalysisError::InvalidWindowSize);
        }
        let mut planner = FftPlanner::new();
        Ok(Self {
            window_size,
            fft: planner.plan_fft_forward(window_size),
            sequence: 0,
        })
    }

    /// Returns the configured input window size.
    pub fn window_size(&self) -> usize {
        self.window_size
    }

    /// Analyzes a finite input window. Short input is zero-padded.
    pub fn analyze(&mut self, samples: &[f32]) -> Result<SpectrumFrame, AnalysisError> {
        self.analyze_interleaved(samples, 1)
    }
    /// Averages complete PCM frames for a mono spectrum and zero-pads short windows.
    /// Callers can measure unmodified channel levels with [`SignalLevels::measure`].
    pub fn analyze_interleaved(
        &mut self,
        samples: &[f32],
        channels: usize,
    ) -> Result<SpectrumFrame, AnalysisError> {
        if !(1..=2).contains(&channels) || !samples.len().is_multiple_of(channels) {
            return Err(AnalysisError::InvalidFrameLayout);
        }
        let n = samples.len() / channels;
        if n > self.window_size {
            return Err(AnalysisError::InputTooLong {
                actual: n,
                max: self.window_size,
            });
        }
        let mut buffer = vec![Complex::new(0.0, 0.0); self.window_size];
        let mut window_sum = 0.0;
        for (index, frame) in samples.chunks_exact(channels).enumerate() {
            let window = 0.5
                - 0.5 * (2.0 * std::f32::consts::PI * index as f32 / self.window_size as f32).cos();
            window_sum += window;
            buffer[index].re = frame.iter().sum::<f32>() / channels as f32 * window;
        }
        self.fft.process(&mut buffer);
        let scale = 1.0 / window_sum.max(1.0);
        let magnitudes = buffer[..=self.window_size / 2]
            .iter()
            .map(|value| (value.norm() * scale).min(1.0))
            .collect::<Vec<_>>()
            .into();
        let frame = SpectrumFrame {
            sequence: self.sequence,
            magnitudes,
        };
        self.sequence = self.sequence.wrapping_add(1);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_window_sizes() {
        assert!(matches!(
            FftAnalyzer::new(0),
            Err(AnalysisError::InvalidWindowSize)
        ));
        assert!(matches!(
            FftAnalyzer::new(3),
            Err(AnalysisError::InvalidWindowSize)
        ));
    }
    #[test]
    fn analyzes_short_input_with_bounded_bins() {
        let mut analyzer = FftAnalyzer::new(8).expect("valid window");
        let frame = analyzer.analyze(&[1.0, 0.0, -1.0]).expect("valid input");
        assert_eq!(frame.bin_count(), 5);
        assert!(
            frame
                .magnitudes()
                .iter()
                .all(|value| (0.0..=1.0).contains(value))
        );
    }
}
