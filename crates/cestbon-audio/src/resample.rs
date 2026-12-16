use super::{AudioError, DecodedAudio};
use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction};

const BLOCK: usize = 512;
fn unsupported(error: impl ToString) -> AudioError {
    AudioError::UnsupportedFormat {
        message: error.to_string(),
    }
}

/// The decoder worker owns this filter for a contiguous run of one rate. A new
/// device stream or seek gets a new filter; callback threads never resample.
#[derive(Default)]
pub(super) struct Converter(Option<Filter>);
struct Filter {
    rates: (u32, u32),
    channels: usize,
    sinc: Async<f32>,
    input: Vec<f32>,
    output: Vec<f32>,
    input_frames: u64,
    emitted: u64,
    skip: usize,
}
impl Filter {
    fn new(from: u32, to: u32, channels: usize) -> Result<Self, AudioError> {
        let ratio = f64::from(to) / f64::from(from);
        let params = SincInterpolationParameters::new(128, WindowFunction::Blackman2);
        let sinc = Async::<f32>::new_sinc(ratio, 1., &params, BLOCK, channels, FixedAsync::Input)
            .map_err(unsupported)?;
        let output = vec![0.; sinc.output_frames_max() * channels];
        let skip = sinc.output_delay();
        Ok(Self {
            rates: (from, to),
            channels,
            sinc,
            input: Vec::with_capacity(BLOCK * channels),
            output,
            input_frames: 0,
            emitted: 0,
            skip,
        })
    }
    fn wanted(&self) -> u64 {
        let (from, to) = self.rates;
        ((u128::from(self.input_frames) * u128::from(to) + u128::from(from / 2)) / u128::from(from))
            as u64
    }
    fn process(&mut self, emit: &mut impl FnMut(&[f32]) -> bool) -> Result<bool, AudioError> {
        let capacity = self.output.len() / self.channels;
        let source =
            InterleavedSlice::new(&self.input, self.channels, BLOCK).map_err(unsupported)?;
        let mut dst = InterleavedSlice::new_mut(&mut self.output, self.channels, capacity)
            .map_err(unsupported)?;
        let (_, written) = self
            .sinc
            .process_into_buffer(&source, &mut dst, None)
            .map_err(unsupported)?;
        self.input.clear();
        let skip = self.skip.min(written);
        self.skip -= skip;
        let n = (written - skip).min((self.wanted() - self.emitted) as usize);
        self.emitted += n as u64;
        Ok(n == 0 || emit(&self.output[skip * self.channels..(skip + n) * self.channels]))
    }
    fn drain(&mut self, emit: &mut impl FnMut(&[f32]) -> bool) -> Result<bool, AudioError> {
        // Supply the filter's right-hand context for the last real input. Do
        // not present tail padding or count it in the device clock.
        while self.emitted < self.wanted() {
            self.input.resize(BLOCK * self.channels, 0.);
            if !self.process(emit)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
impl Converter {
    pub fn convert(
        &mut self,
        pcm: &DecodedAudio,
        rate: u32,
        channels: u16,
        emit: &mut impl FnMut(&[f32]) -> bool,
    ) -> Result<bool, AudioError> {
        let ch = usize::from(channels);
        if self
            .0
            .as_ref()
            .is_some_and(|f| f.rates != (pcm.sample_rate(), rate) || f.channels != ch)
            && !self.finish(emit)?
        {
            return Ok(false);
        }
        if pcm.sample_rate() == rate && channels == pcm.channels() {
            return Ok(emit(pcm.samples()));
        }
        if self.0.is_none() && pcm.sample_rate() != rate {
            self.0 = Some(Filter::new(pcm.sample_rate(), rate, ch)?);
        }
        // The common stereo-to-stereo path only needs to pack contiguous filter blocks.
        if channels == pcm.channels()
            && let Some(f) = &mut self.0
        {
            let mut samples = pcm.samples();
            while !samples.is_empty() {
                let n = (BLOCK * ch - f.input.len()).min(samples.len());
                f.input.extend_from_slice(&samples[..n]);
                f.input_frames += (n / ch) as u64;
                samples = &samples[n..];
                if f.input.len() == BLOCK * ch && !f.process(emit)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        let mut direct = [0.; BLOCK * 2];
        let mut n = 0;
        for frame in pcm.samples().chunks_exact(usize::from(pcm.channels())) {
            let (left, right) = (frame[0], frame[frame.len() - 1]);
            let pair = if ch == 1 {
                [(left + right) * 0.5, 0.]
            } else {
                [left, right]
            };
            if let Some(f) = &mut self.0 {
                f.input.extend_from_slice(&pair[..ch]);
                f.input_frames += 1;
                if f.input.len() == BLOCK * ch && !f.process(emit)? {
                    return Ok(false);
                }
            } else {
                direct[n..n + ch].copy_from_slice(&pair[..ch]);
                n += ch;
                if n == direct.len() {
                    if !emit(&direct) {
                        return Ok(false);
                    }
                    n = 0;
                }
            }
        }
        Ok(n == 0 || emit(&direct[..n]))
    }
    pub fn finish(&mut self, emit: &mut impl FnMut(&[f32]) -> bool) -> Result<bool, AudioError> {
        match self.0.take() {
            Some(mut f) => f.drain(emit),
            None => Ok(true),
        }
    }
}
