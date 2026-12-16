//! Local streaming audio. A dedicated decoder feeds a fixed-size PCM ring;
//! the CPAL callback consumes available samples without waiting or allocating.

mod decoder;
mod media_queue;
mod output;
mod pcm;
mod pcm_stream;
mod resample;
mod stream;
pub use media_queue::StreamCancel;
pub use pcm_stream::{PCM_WINDOW_FRAMES, PcmReopen, PcmSender, PcmStream, SourceFormat};
pub use stream::{
    ENCODED_WINDOW, EncodedPacket, EncodedStream, PacketCodec, PacketSender, StreamFormat,
};
/// 本地文件或由来源适配器准备的当前播放会话。
pub enum PreparedSource {
    File(PathBuf),
    Stream(EncodedStream),
    Pcm(PcmStream),
}
impl PreparedSource {
    /// 供准备任务在等待媒体数据或打开设备期间取消会话。
    pub fn cancellation(&self) -> Option<StreamCancel> {
        match self {
            Self::File(_) => None,
            Self::Stream(stream) => Some(stream.cancellation()),
            Self::Pcm(stream) => Some(stream.cancellation()),
        }
    }
}
enum Decoder {
    File(FileDecoder),
    Stream(stream::StreamDecoder),
    Pcm(PcmStream),
}
impl Decoder {
    fn next(&mut self) -> Result<Option<DecodedAudio>, AudioError> {
        match self {
            Self::File(f) => f.next(),
            Self::Stream(s) => s.next(),
            Self::Pcm(s) => s.next(),
        }
    }
}

pub use output::{OutputDevice, OutputFormat, OutputHealth, output_devices};

use cpal::{
    Data, FromSample, HostId, Sample, SampleFormat, SizedSample, Stream,
    traits::{DeviceTrait, StreamTrait},
};
use decoder::FileDecoder;
use pcm::PcmRing;
use resample::Converter;
use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};
const MAX_SAMPLE_RATE: u32 = 192_000;
const OUTPUT_FRAMES: usize = 16_384;
/// A decoded interleaved PCM clip in normalized `f32` samples.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedAudio {
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
}

impl DecodedAudio {
    /// Creates a validated PCM clip.
    pub fn new(samples: Vec<f32>, channels: u16, sample_rate: u32) -> Result<Self, AudioError> {
        if !(1..=2).contains(&channels) {
            return Err(AudioError::UnsupportedFormat {
                message: "only mono and stereo output are supported".to_owned(),
            });
        }
        if !(1..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(AudioError::UnsupportedFormat {
                message: format!("sample rate must be between 1 and {MAX_SAMPLE_RATE} Hz"),
            });
        }
        if samples.is_empty() || !samples.len().is_multiple_of(usize::from(channels)) {
            return Err(AudioError::InvalidPcm {
                message: "PCM must contain at least one complete interleaved frame".to_owned(),
            });
        }
        Ok(Self {
            samples,
            channels,
            sample_rate,
        })
    }

    /// Returns the interleaved samples.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Returns the source channel count.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Returns the source sample rate.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the number of complete PCM frames.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }
}

/// Errors from local decoding, output setup, or stream control.
#[derive(Debug)]
pub enum AudioError {
    /// The input path could not be opened or read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Symphonia could not identify or decode the file.
    Decode { path: PathBuf, message: String },
    /// The input or output format is outside this backend's verified scope.
    UnsupportedFormat { message: String },
    /// The decoded PCM violates the backend's buffer invariants.
    InvalidPcm { message: String },
    /// CPAL could not enumerate or configure the output device.
    Output { message: String },
    /// Reopening the same output later may succeed (unplugged device or daemon loss).
    OutputUnavailable { message: String },
    /// The output stream has reported an asynchronous failure.
    StreamFailed,
    /// An encoded source ended abnormally or supplied an invalid format.
    Source(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "could not read {}: {source}", path.display())
            }
            Self::Decode { path, message } => {
                write!(formatter, "could not decode {}: {message}", path.display())
            }
            Self::UnsupportedFormat { message } => {
                write!(formatter, "unsupported audio format: {message}")
            }
            Self::InvalidPcm { message } => write!(formatter, "invalid PCM: {message}"),
            Self::Output { message } => write!(formatter, "audio output error: {message}"),
            Self::OutputUnavailable { message } => write!(formatter, "输出暂不可用：{message}"),
            Self::Source(reason) => write!(formatter, "媒体流：{reason}"),
            Self::StreamFailed => formatter.write_str("audio output stream failed"),
        }
    }
}

impl Error for AudioError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Decode { .. }
            | Self::UnsupportedFormat { .. }
            | Self::InvalidPcm { .. }
            | Self::Output { .. }
            | Self::OutputUnavailable { .. }
            | Self::Source(_)
            | Self::StreamFailed => None,
        }
    }
}

/// A local file stream. Reopening at an offset gives each seek its own decoder,
/// buffer and clock; an old callback cannot advance the newly selected track.
pub struct AudioPlayer {
    stream: Stream,
    pcm: Arc<PcmRing>,
    rate: u32,
    channels: u16,
    start_us: u64,
    duration_us: Option<u64>,
    live: bool,
    volume: Arc<AtomicU32>,
    eof: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    events: Arc<output::StreamEvents>,
    format: OutputFormat,
    source_format: Option<SourceFormat>,
    decode_error: Arc<Mutex<Option<AudioError>>>,
    worker: Option<thread::JoinHandle<()>>,
    input_cancel: Option<StreamCancel>,
    _session: Option<Box<dyn Send>>,
    reopen: Option<PcmReopen>,
}

impl AudioPlayer {
    /// Opens a stopped stream at a media timestamp in microseconds. All file and
    /// device initialization belongs on a blocking worker, not the UI thread.
    pub fn open_file(path: &Path, start_us: u64) -> Result<Self, AudioError> {
        Self::open_on(path, start_us, None)
    }
    /// Opens the requested concrete sink or follows system routing (`None`). A
    /// missing explicit target never silently falls back to another device.
    pub fn open_on(
        path: &Path,
        start_us: u64,
        requested: Option<&str>,
    ) -> Result<Self, AudioError> {
        Self::open_source(PreparedSource::File(path.into()), start_us, requested)
    }
    /// 在后台工作线程准备输出。等待首帧期间可用 `PreparedSource::cancellation` 中断。
    pub fn open_source(
        source: PreparedSource,
        start_us: u64,
        requested: Option<&str>,
    ) -> Result<Self, AudioError> {
        Self::open_buffered(source, start_us, requested, false)
    }
    /// 待播音源只预读开头几秒，供节拍分析和无等待切换。
    pub fn open_buffered(
        source: PreparedSource,
        start_us: u64,
        requested: Option<&str>,
        standby: bool,
    ) -> Result<Self, AudioError> {
        let reopen = match &source {
            PreparedSource::Pcm(stream) => stream.reopen(),
            _ => None,
        };
        let input_cancel = source.cancellation();
        // 准备失败时先关闭解码器输入，唤醒生产者，再释放播放会话。
        let (session, mut decoder, duration_us, live) = match source {
            PreparedSource::File(path) => {
                let file = FileDecoder::open(&path, start_us)?;
                let duration = file.duration_us;
                (None, Decoder::File(file), duration, false)
            }
            PreparedSource::Stream(mut input) => {
                let duration = input.duration_us;
                let live = input.live;
                if live && start_us != 0 {
                    return Err(AudioError::Source("直播流只能从直播位置打开".into()));
                }
                let guard = input.guard.take();
                (
                    guard,
                    Decoder::Stream(stream::StreamDecoder::new(input, start_us)?),
                    duration,
                    live,
                )
            }
            PreparedSource::Pcm(mut input) => {
                if input.start_us != start_us {
                    return Err(AudioError::Source("PCM 渲染起点与请求位置不一致".into()));
                }
                let duration = input.duration_us;
                (input.guard.take(), Decoder::Pcm(input), duration, false)
            }
        };
        let first = decoder.next()?;
        if first.is_none() && start_us == 0 {
            return Err(AudioError::Source("没有可解码的音频帧".into()));
        }
        let source_format = match &decoder {
            Decoder::File(file) => first.as_ref().and_then(|pcm| file.lossless_format(pcm)),
            Decoder::Pcm(input) => input.source_format,
            // Packet streams can switch codecs within one session.
            Decoder::Stream(_) => None,
        };
        if let (Some(format), Some(pcm)) = (source_format, &first)
            && (format.sample_rate != pcm.sample_rate() || format.channels != pcm.channels())
        {
            return Err(AudioError::Source("源格式与渲染 PCM 不一致".into()));
        }
        let output = |message: String| AudioError::Output { message };
        let host = cpal::host_from_id(HostId::PipeWire).map_err(output::cpal_error)?;
        let (device, chosen) = output::resolve(&host, requested)?;
        let config = device.default_output_config().map_err(output::cpal_error)?;
        let (rate, channels, format) = (
            config.sample_rate(),
            config.channels(),
            config.sample_format(),
        );
        if !(1..=MAX_SAMPLE_RATE).contains(&rate)
            || !(1..=2).contains(&channels)
            || !matches!(
                format,
                SampleFormat::F32
                    | SampleFormat::F64
                    | SampleFormat::I8
                    | SampleFormat::I16
                    | SampleFormat::I32
                    | SampleFormat::I64
                    | SampleFormat::U8
                    | SampleFormat::U16
                    | SampleFormat::U32
                    | SampleFormat::U64
            )
        {
            return Err(AudioError::UnsupportedFormat {
                message: format!("output: {rate} Hz, {channels} channels, {format}"),
            });
        }
        let capacity = if standby {
            (rate as usize * 4).min(384_000)
        } else {
            OUTPUT_FRAMES
        };
        let pcm = Arc::new(PcmRing::new(capacity * usize::from(channels)));
        let volume = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let events = Arc::new(output::StreamEvents::default());
        let stream = {
            let pcm = pcm.clone();
            let volume = volume.clone();
            let events = events.clone();
            device.build_output_stream_raw(config.config(), format, move |data, _| {
                let gain = f32::from_bits(volume.load(Ordering::Relaxed));
                macro_rules! render { ($($variant:ident => $ty:ty),*) => {match format {
                    $(SampleFormat::$variant => render::<$ty>(&pcm, data, gain),)* _ => ()
                }}; }
                render!(F32=>f32, F64=>f64, I8=>i8, I16=>i16, I32=>i32, I64=>i64, U8=>u8, U16=>u16, U32=>u32, U64=>u64);
            }, move |e| events.report(e.kind()), Some(Duration::from_secs(3))).map_err(output::cpal_error)?
        };
        let eof = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let decode_error = Arc::new(Mutex::new(None));
        let worker = {
            let pcm = pcm.clone();
            let eof = eof.clone();
            let cancelled = cancelled.clone();
            let error = decode_error.clone();
            thread::Builder::new()
                .name("cestbon-decode".into())
                .spawn(move || {
                    let mut packet = first;
                    let mut converter = Converter::default();
                    // A full ring has at least 85 ms queued, even at 192 kHz. Refill in
                    // batches without polling the paused device every few milliseconds.
                    let refill =
                        Duration::from_secs_f64(OUTPUT_FRAMES as f64 / f64::from(rate) / 4.)
                            .min(Duration::from_millis(50));
                    let mut emit = |mut samples: &[f32]| {
                        while !samples.is_empty() {
                            if cancelled.load(Ordering::Acquire) {
                                return false;
                            }
                            let n = pcm.push(samples);
                            samples = &samples[n..];
                            if n == 0 {
                                thread::park_timeout(refill);
                            }
                        }
                        true
                    };
                    let decoded = (|| -> Result<bool, AudioError> {
                        while let Some(block) = packet {
                            if cancelled.load(Ordering::Acquire)
                                || !converter.convert(&block, rate, channels, &mut emit)?
                            {
                                return Ok(false);
                            }
                            packet = decoder.next()?;
                        }
                        converter.finish(&mut emit)
                    })();
                    match decoded {
                        Ok(true) => eof.store(true, Ordering::Release),
                        Ok(false) => (), // The stream owner cancelled the worker.
                        Err(e) => *error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e),
                    }
                })
                .map_err(|e| output(e.to_string()))?
        };
        Ok(Self {
            stream,
            pcm,
            rate,
            channels,
            start_us,
            duration_us,
            live,
            volume,
            eof,
            cancelled,
            events,
            format: OutputFormat {
                device: chosen,
                sample_rate: rate,
                channels,
            },
            source_format,
            decode_error,
            worker: Some(worker),
            input_cancel,
            _session: session,
            reopen,
        })
    }
    pub fn reopen(&self) -> Option<PcmReopen> {
        self.reopen.clone()
    }
    fn samples_for(&self, us: u64) -> u64 {
        us * u64::from(self.rate) / 1_000_000 * u64::from(self.channels)
    }
    pub fn fade_in(&self, delay_us: u64, duration_us: u64) {
        self.pcm.fade(
            self.samples_for(delay_us),
            self.samples_for(duration_us),
            true,
        );
    }
    pub fn fade_out(&self, delay_us: u64, duration_us: u64) {
        self.pcm.fade(
            self.samples_for(delay_us),
            self.samples_for(duration_us),
            false,
        );
    }
    pub fn clear_fade(&self) {
        self.pcm.clear_fade();
    }
    /// Starts or resumes the stream without resetting the media clock.
    pub fn play(&self) -> Result<(), AudioError> {
        self.stream.play().map_err(output::cpal_error)
    }
    /// Suspends the callback while retaining queued samples.
    pub fn pause(&self) -> Result<(), AudioError> {
        self.stream.pause().map_err(output::cpal_error)
    }
    /// Sets the gain applied by the output callback.
    pub fn set_volume(&self, gain: f32) -> Result<(), AudioError> {
        if !(0.0..=1.0).contains(&gain) {
            return Err(AudioError::Output {
                message: "volume must be in 0..=1".into(),
            });
        }
        self.volume.store(gain.to_bits(), Ordering::Relaxed);
        Ok(())
    }
    /// True after the device consumed actual decoded samples, not underrun silence.
    pub fn has_rendered(&self) -> bool {
        self.pcm.consumed() != 0
    }
    /// Position of real PCM consumed by the device, excluding underrun silence.
    pub fn position_us(&self) -> u64 {
        self.start_us.saturating_add(
            self.pcm.consumed() / u64::from(self.channels) * 1_000_000 / u64::from(self.rate),
        )
    }
    /// Container-reported duration, independent of buffer size.
    pub fn duration_us(&self) -> Option<u64> {
        self.duration_us
    }
    /// A continuous provider stream has no finite duration or seek target.
    pub fn is_live(&self) -> bool {
        self.live
    }
    /// True after successful decode and consumption of the last buffered frame.
    pub fn finished(&self) -> bool {
        self.eof.load(Ordering::Acquire) && self.pcm.drained()
    }
    /// Takes a worker diagnostic. The CPAL error callback only sets an atomic flag.
    pub fn take_error(&self) -> Option<AudioError> {
        self.events.take_error().or_else(|| {
            self.decode_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        })
    }
    /// 已准备媒体的源格式；设备重采样不改变此描述。
    pub fn source_format(&self) -> Option<SourceFormat> {
        self.source_format
    }
    /// Resolved CPAL route and format for settings/diagnostics.
    pub fn output_format(&self) -> &OutputFormat {
        &self.format
    }
    /// Nonterminal diagnostics for this output stream, not cumulative application totals.
    pub fn output_health(&self) -> OutputHealth {
        OutputHealth {
            xruns: self.events.xruns.load(Ordering::Relaxed),
            reroutes: self.events.reroutes.load(Ordering::Relaxed),
            realtime_denied: self.events.rt_denied.load(Ordering::Relaxed),
        }
    }
    pub fn buffered_frames(&self) -> usize {
        self.pcm.available_samples() / usize::from(self.channels)
    }
    /// Returns at most `frames` complete interleaved frames in the current
    /// output format, before software gain. Never called from the device callback.
    pub fn analysis_window(&self, frames: usize) -> Vec<f32> {
        self.pcm.peek(self.channels.into(), frames)
    }
}
impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(cancel) = &self.input_cancel {
            cancel.cancel();
        }
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
fn render<T: Sample + SizedSample + FromSample<f32>>(pcm: &PcmRing, data: &mut Data, gain: f32) {
    if let Some(out) = data.as_slice_mut::<T>() {
        pcm.render(out, gain);
    }
}

#[cfg(test)]
mod tests;
