//! 订阅曲目的租约、网络分片及原生渲染协调。
use crate::{
    Command, NativeError, NativeRuntime, Operation,
    auth::AuthInteraction,
    fragment::{AudioDescription, AudioSample, AudioTrack},
    hls::{HlsPart, HlsVod},
};
use cestbon_audio::{DecodedAudio, PacketCodec, PcmSender, PcmStream, SourceFormat};
use cestbon_domain::StreamingQuality;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};

// 原生 getAsset 的超时为 10 秒。给回调留出余量，仍在原有的 30 秒内重试一次。
const ASSET_WAITS: [Duration; 2] = [Duration::from_secs(12), Duration::from_secs(18)];

pub(crate) struct OpenedMedia {
    pub url: String,
}
pub(crate) struct AudioFormat {
    pub rate: u32,
    pub channels: u16,
    pub codec: u32,
    pub bits_per_sample: u32,
    pub frames_per_packet: u32,
    pub config: Vec<u8>,
}
pub(crate) struct MediaSample {
    pub bytes: Vec<u8>,
    pub time_us: u64,
    pub duration_us: u64,
    pub protected: bool,
}
pub(crate) struct PcmBlock {
    pub samples: Vec<f32>,
    pub ended: bool,
    pub time_us: u64,
}
pub(crate) enum MediaCommand {
    Open {
        song: u64,
        lease: Arc<Lease>,
        reply: oneshot::Sender<Result<(), NativeError>>,
    },
    Poll {
        id: u64,
        reply: oneshot::Sender<Result<Option<OpenedMedia>, NativeError>>,
    },
    Configure {
        id: u64,
        format: AudioFormat,
        content_id: String,
        reply: oneshot::Sender<Result<(), NativeError>>,
    },
    Push {
        id: u64,
        samples: Vec<MediaSample>,
        end: bool,
        reply: oneshot::Sender<Result<(), NativeError>>,
    },
    Read {
        id: u64,
        reply: oneshot::Sender<Result<PcmBlock, NativeError>>,
    },
    Close {
        id: u64,
    },
}
impl MediaCommand {
    pub(crate) fn abandoned(&self) -> bool {
        match self {
            Self::Open { reply, .. } | Self::Configure { reply, .. } | Self::Push { reply, .. } => {
                reply.is_closed()
            }
            Self::Poll { reply, .. } => reply.is_closed(),
            Self::Read { reply, .. } => reply.is_closed(),
            Self::Close { .. } => false,
        }
    }

    pub(crate) fn fail(self, error: NativeError) {
        match self {
            Self::Poll { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Open { reply, .. } | Self::Configure { reply, .. } | Self::Push { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Read { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Close { .. } => {}
        }
    }
}
pub(crate) struct Lease {
    runtime: NativeRuntime,
    pub(crate) id: AtomicU64,
    handle: tokio::runtime::Handle,
    pub(crate) interaction: Arc<AuthInteraction>,
}
struct Preparing(Option<Arc<AuthInteraction>>);
impl Drop for Preparing {
    fn drop(&mut self) {
        if let Some(i) = self.0.take() {
            i.cancel();
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.interaction.cancel();
        let commands = self.runtime.0.commands.clone();
        let id = self.id.load(Ordering::Acquire);
        if id == 0 {
            return;
        }
        // 正常情况下先排入释放命令，再允许下一次播放申请租约。
        if let Err(std::sync::mpsc::TrySendError::Full(command)) =
            commands.try_send(Command::Media(MediaCommand::Close { id }))
        {
            self.handle.spawn_blocking(move || {
                let _ = commands.send(command);
            });
        }
    }
}
// 解码任务只持有会话内部资源。最后一个用户释放重开句柄时立即中止等待中的授权交互。
struct PlaybackSession(Arc<SessionData>);
impl Drop for PlaybackSession {
    fn drop(&mut self) {
        self.0.lease.interaction.cancel();
    }
}
struct SessionData {
    lease: Arc<Lease>,
    vod: HlsVod,
    duration_us: Option<u64>,
    // 同一会话的两个定位操作不能同时向原生渲染器写入。
    rendering: tokio::sync::Mutex<()>,
}
struct StreamOwner(watch::Sender<bool>);
impl Drop for StreamOwner {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}
impl NativeRuntime {
    /// 打开当前账户授权的目录曲目。返回的 PCM 流持有租约至输出所有者释放。
    pub async fn open_pcm(
        &self,
        song: u64,
        position_us: u64,
        duration_us: Option<u64>,
        quality: StreamingQuality,
    ) -> Result<PcmStream, NativeError> {
        self.open_pcm_with_interaction(
            song,
            position_us,
            duration_us,
            quality,
            AuthInteraction::for_playback(),
        )
        .await
    }
    /// 使用已连接界面的交互邮箱处理播放期间 Apple 提供的确认。
    pub async fn open_pcm_with_interaction(
        &self,
        song: u64,
        position_us: u64,
        duration_us: Option<u64>,
        quality: StreamingQuality,
        interaction: Arc<AuthInteraction>,
    ) -> Result<PcmStream, NativeError> {
        if song == 0 {
            return Err(NativeError::MediaSource("目录曲目 ID 无效".into()));
        }
        let mut preparing = Preparing(Some(interaction.clone()));
        let (lease, opened) = self.request_asset(song, interaction, ASSET_WAITS).await?;
        let session = Arc::new(PlaybackSession(Arc::new(SessionData {
            lease,
            vod: HlsVod::open(&opened.url, quality).await.map_err(source)?,
            duration_us,
            rendering: tokio::sync::Mutex::new(()),
        })));
        let stream = session.stream(position_us).await?;
        preparing.0.take();
        Ok(stream)
    }
    pub(crate) async fn request_asset(
        &self,
        song: u64,
        interaction: Arc<AuthInteraction>,
        waits: [Duration; 2],
    ) -> Result<(Arc<Lease>, OpenedMedia), NativeError> {
        let lease = Arc::new(Lease {
            runtime: self.clone(),
            id: AtomicU64::new(0),
            handle: tokio::runtime::Handle::current(),
            interaction,
        });
        // 接续请求只发送一次；普通请求才允许对无响应的资产请求重试。
        let attempts = if lease.interaction.transferring() {
            1
        } else {
            waits.len()
        };
        for mut remaining in waits.into_iter().take(attempts) {
            if let Some(error) = lease.interaction.interruption() {
                return Err(error);
            }
            let (tx, rx) = oneshot::channel();
            self.submit(Command::Media(MediaCommand::Open {
                song,
                lease: lease.clone(),
                reply: tx,
            }))?;
            self.wait_for_media(rx, &lease.interaction).await?;
            let id = lease.id.load(Ordering::Acquire);
            loop {
                if let Some(error) = lease.interaction.interruption() {
                    return Err(error);
                }
                let (tx, rx) = oneshot::channel();
                self.submit(Command::Media(MediaCommand::Poll { id, reply: tx }))?;
                if let Some(opened) = self.wait_for_media(rx, &lease.interaction).await? {
                    return Ok((lease, opened));
                }
                if remaining.is_zero() {
                    break;
                }
                // 只计等待异步响应的时间，原生认证对话框有独立的时限。
                let started = Instant::now();
                tokio::time::sleep(remaining.min(Duration::from_millis(25))).await;
                remaining = remaining.saturating_sub(started.elapsed());
            }
        }
        Err(NativeError::AssetTimeout)
    }
}
impl PlaybackSession {
    async fn stream(self: Arc<Self>, position_us: u64) -> Result<PcmStream, NativeError> {
        let (cancel, mut cancelled) = watch::channel(false);
        let (mut output, stream) = PcmStream::channel(position_us, self.0.duration_us);
        let stream = stream.with_playback_guard(StreamOwner(cancel));
        let session = self.0.clone();
        let (ready, ready_rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut ready = Some(ready);
            let run = async {
                let _owner = session.rendering.lock().await;
                let reader = session.vod.at(position_us);
                render(
                    &session.lease,
                    reader,
                    position_us,
                    session.duration_us,
                    &mut output,
                    &mut ready,
                )
                .await
            };
            let result = tokio::select! {
                result=run=>Some(result),
                _=cancelled.changed()=>None,
            };
            match result {
                Some(Ok(format)) => {
                    if let Some(ready) = ready.take() {
                        let result = if position_us == 0 {
                            Err(source("曲目没有有效音频帧"))
                        } else {
                            Ok(format)
                        };
                        let _ = ready.send(result);
                    }
                    output.finish();
                }
                Some(Err(error)) => {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(error.clone()));
                    }
                    output.fail(error.to_string());
                }
                None => {}
            }
        });
        let format = ready_rx.await.map_err(|_| NativeError::Cancelled)??;
        Ok(stream
            .with_source_format(format)
            .with_reopen(self.reopener()))
    }
    fn reopener(self: Arc<Self>) -> cestbon_audio::PcmReopen {
        Arc::new(move |offset| {
            let session = self.clone();
            Box::pin(async move {
                session
                    .stream(offset)
                    .await
                    .map_err(|err| cestbon_audio::AudioError::Source(err.to_string()))
            })
        })
    }
}
impl NativeRuntime {
    async fn wait_for_media<T>(
        &self,
        mut result: oneshot::Receiver<Result<T, NativeError>>,
        interaction: &AuthInteraction,
    ) -> Result<T, NativeError> {
        Self::wait_for_reply(&mut result, interaction, Duration::from_secs(65)).await
    }

    async fn wait_for_reply<T>(
        result: &mut oneshot::Receiver<Result<T, NativeError>>,
        interaction: &AuthInteraction,
        idle_timeout: Duration,
    ) -> Result<T, NativeError> {
        let mut events = interaction.subscribe();
        loop {
            let timeout = if events.borrow_and_update().is_some() {
                crate::auth::CHALLENGE_TIMEOUT + Duration::from_secs(5)
            } else {
                idle_timeout
            };
            tokio::select! {
                value=&mut *result=>return value.map_err(|_|NativeError::Unavailable)?,
                update=events.changed()=>{if update.is_err() {return Err(NativeError::Cancelled);}},
                _=tokio::time::sleep(timeout)=>{
                    // 所有媒体调用仍串行执行。晚到的响应随接收端丢弃，Lease 负责排队关闭句柄。
                    interaction.cancel();
                    return Err(NativeError::Timeout(Operation::Media));
                }
            }
        }
    }
}
impl Lease {
    async fn configure(&self, format: AudioFormat, content_id: String) -> Result<(), NativeError> {
        let (tx, rx) = oneshot::channel();
        self.runtime
            .submit(Command::Media(MediaCommand::Configure {
                id: self.id.load(Ordering::Acquire),
                format,
                content_id,
                reply: tx,
            }))?;
        self.runtime.wait_for_media(rx, &self.interaction).await
    }
    async fn push(&self, samples: Vec<MediaSample>, end: bool) -> Result<(), NativeError> {
        let (tx, rx) = oneshot::channel();
        self.runtime.submit(Command::Media(MediaCommand::Push {
            id: self.id.load(Ordering::Acquire),
            samples,
            end,
            reply: tx,
        }))?;
        self.runtime.wait_for_media(rx, &self.interaction).await
    }
    async fn read(&self) -> Result<PcmBlock, NativeError> {
        let (tx, rx) = oneshot::channel();
        self.runtime.submit(Command::Media(MediaCommand::Read {
            id: self.id.load(Ordering::Acquire),
            reply: tx,
        }))?;
        self.runtime.wait_for_media(rx, &self.interaction).await
    }
}
fn source(error: impl std::fmt::Display) -> NativeError {
    NativeError::MediaSource(error.to_string())
}
fn source_format(
    desc: AudioDescription<'_>,
    selected_codec: u32,
) -> Result<SourceFormat, NativeError> {
    if desc.codec != selected_codec {
        return Err(source("HLS 版本与音轨编码不一致"));
    }
    let codec = match desc.codec {
        0x61616320 => PacketCodec::Aac,
        0x616c6163 => PacketCodec::Alac,
        _ => return Err(source("不支持此音轨编码")),
    };
    Ok(SourceFormat {
        codec,
        bits_per_sample: desc.bits_per_sample,
        sample_rate: desc.sample_rate,
        channels: desc.channels,
    })
}
async fn render(
    lease: &Lease,
    mut vod: HlsVod,
    start: u64,
    duration: Option<u64>,
    writer: &mut PcmSender,
    ready: &mut Option<oneshot::Sender<Result<SourceFormat, NativeError>>>,
) -> Result<SourceFormat, NativeError> {
    let selected_codec = vod.codec();
    let mut initialization = Vec::new();
    let mut current_content = String::new();
    let mut format = None;
    let mut codec_config = Vec::new();
    let mut media_start = start;
    let mut media_end = duration;
    let mut input_frames = 0u64;
    let mut output_frames = 0u64;
    let mut submitted = 0;
    while let Some(part) = vod.next().await.map_err(source)? {
        match part {
            HlsPart::Init(bytes) => {
                initialization.clear();
                initialization.extend_from_slice(bytes);
                let track = AudioTrack::parse(&initialization).map_err(source)?;
                if format.is_none() {
                    let priming = track.priming_media_time * 1_000_000 / u64::from(track.timescale);
                    media_start = start.saturating_add(priming);
                    media_end = duration.map(|end| end.saturating_add(priming));
                }
                if let Some(desc) = track.common_description()
                    && let Some(content) = vod.next_content_id()
                    && format.is_none()
                {
                    let source_format = source_format(desc, selected_codec)?;
                    lease
                        .configure(
                            AudioFormat {
                                rate: desc.sample_rate,
                                channels: desc.channels,
                                codec: desc.codec,
                                bits_per_sample: desc.bits_per_sample,
                                frames_per_packet: desc.frames_per_packet,
                                config: desc.codec_config.to_vec(),
                            },
                            content.to_owned(),
                        )
                        .await?;
                    current_content = content.to_owned();
                    codec_config = desc.codec_config.to_vec();
                    format = Some(source_format);
                }
            }
            HlsPart::Media {
                bytes,
                total,
                offset,
                content_id,
            } => {
                let track = AudioTrack::parse(&initialization).map_err(source)?;
                let partial = bytes.len() < total;
                let samples = if partial {
                    track.leading_samples(bytes, offset, total)
                } else {
                    track.samples(bytes, offset)
                }
                .map_err(source)?;
                let start_index = submitted;
                let until = if partial {
                    samples.len() / 8 * 8
                } else {
                    samples.len()
                };
                submitted = if partial { until } else { 0 };
                let samples = samples
                    .get(start_index..until)
                    .ok_or_else(|| source("分片样本次序已改变"))?;
                let content = content_id.ok_or_else(|| source("媒体段缺少 FairPlay 内容标识"))?;
                for description_group in
                    samples.chunk_by(|a, b| a.description_index == b.description_index)
                {
                    for group in description_group.chunks(8) {
                        let first = group.first().ok_or_else(|| source("媒体段为空"))?;
                        let desc = track.description(first.description_index).map_err(source)?;
                        let source_format = source_format(desc, selected_codec)?;
                        if format.is_some_and(|previous| previous != source_format) {
                            return Err(source("音频分片在当前会话中改变了源格式"));
                        }
                        if current_content != content
                            || codec_config != desc.codec_config
                            || format != Some(source_format)
                        {
                            if let Some(format) = format {
                                drain(lease, format, media_start, media_end, writer, ready).await?;
                            }
                            let priming =
                                track.priming_media_time * 1_000_000 / u64::from(track.timescale);
                            media_start = start.saturating_add(priming);
                            media_end = duration.map(|end| end.saturating_add(priming));
                            codec_config = desc.codec_config.to_vec();
                            lease
                                .configure(
                                    AudioFormat {
                                        rate: desc.sample_rate,
                                        channels: desc.channels,
                                        codec: desc.codec,
                                        bits_per_sample: desc.bits_per_sample,
                                        frames_per_packet: desc.frames_per_packet,
                                        config: desc.codec_config.to_vec(),
                                    },
                                    content.to_owned(),
                                )
                                .await?;
                            current_content = content.to_owned();
                            format = Some(source_format);
                            input_frames = 0;
                            output_frames = 0;
                        }
                        let mut input = Vec::with_capacity(group.len());
                        for sample in group {
                            let description = track
                                .description(sample.description_index)
                                .map_err(source)?;
                            if sample.pts < 0 || sample.pts as u64 != sample.dts {
                                return Err(source("音频样本时间戳不连续"));
                            }
                            let protected = sample_is_protected(description, sample)?;
                            input_frames += u64::from(sample.duration)
                                * u64::from(desc.sample_rate)
                                / u64::from(track.timescale);
                            input.push(MediaSample {
                                bytes: sample.data.to_vec(),
                                time_us: sample.pts.max(0) as u64 * 1_000_000
                                    / u64::from(track.timescale),
                                duration_us: u64::from(sample.duration) * 1_000_000
                                    / u64::from(track.timescale),
                                protected,
                            });
                        }
                        lease.push(input, false).await?;
                        let format = format.ok_or_else(|| source("缺少音频格式"))?;
                        let mut progress = Instant::now();
                        loop {
                            let pcm = lease.read().await?;
                            let count = pcm.samples.len() as u64 / u64::from(format.channels);
                            output_frames += count;
                            publish(pcm, format, media_start, media_end, writer, ready).await?;
                            if input_frames.saturating_sub(output_frames)
                                < (u64::from(desc.frames_per_packet) * 8).min(8192)
                            {
                                break;
                            }
                            if count != 0 {
                                progress = Instant::now();
                            } else {
                                if progress.elapsed() > Duration::from_secs(5) {
                                    return Err(source("Apple 渲染器等待输出超时"));
                                }
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        }
                    }
                }
            }
        }
    }
    let format = format.ok_or_else(|| source("未取得可播放音频段"))?;
    drain(lease, format, media_start, media_end, writer, ready).await?;
    Ok(format)
}
async fn drain(
    lease: &Lease,
    format: SourceFormat,
    start: u64,
    duration: Option<u64>,
    writer: &mut PcmSender,
    ready: &mut Option<oneshot::Sender<Result<SourceFormat, NativeError>>>,
) -> Result<(), NativeError> {
    lease.push(Vec::new(), true).await?;
    let mut progress = Instant::now();
    loop {
        let pcm = lease.read().await?;
        let ended = pcm.ended;
        let has_samples = !pcm.samples.is_empty();
        publish(pcm, format, start, duration, writer, ready).await?;
        if has_samples {
            progress = Instant::now();
        }
        if ended {
            return Ok(());
        }
        if progress.elapsed() > Duration::from_secs(5) {
            return Err(source("Apple 渲染器未确认曲终"));
        }
        if !has_samples {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
async fn publish(
    block: PcmBlock,
    format: SourceFormat,
    start: u64,
    duration: Option<u64>,
    writer: &mut PcmSender,
    ready: &mut Option<oneshot::Sender<Result<SourceFormat, NativeError>>>,
) -> Result<(), NativeError> {
    let (rate, channels) = (format.sample_rate, format.channels);
    let frame_count = block.samples.len() / usize::from(channels);
    let range = pcm_frame_range(block.time_us, frame_count, rate, start, duration);
    if range.is_empty() {
        return Ok(());
    }
    let mut data = block.samples;
    data.truncate(range.end * usize::from(channels));
    if range.start > 0 {
        data.drain(..range.start * usize::from(channels));
    }
    writer
        .send(DecodedAudio::new(data, channels, rate).map_err(source)?)
        .await
        .map_err(source)?;
    if let Some(ready) = ready.take() {
        let _ = ready.send(Ok(format));
    }
    Ok(())
}

// 原生时间戳以整微秒传递；恢复最近的源帧后再裁帧，避免包起点截断使 Seek 多跳一帧。
fn pcm_frame_range(
    time_us: u64,
    frames: usize,
    rate: u32,
    start_us: u64,
    end_us: Option<u64>,
) -> std::ops::Range<usize> {
    let rate = u128::from(rate);
    let origin = (u128::from(time_us) * rate + 500_000) / 1_000_000;
    let start = (u128::from(start_us) * rate).div_ceil(1_000_000);
    let first = start.saturating_sub(origin).min(frames as u128) as usize;
    let last = end_us.map_or(frames, |end| {
        (u128::from(end) * rate / 1_000_000)
            .saturating_sub(origin)
            .min(frames as u128) as usize
    });
    first..last.max(first)
}

fn sample_is_protected(
    description: AudioDescription<'_>,
    sample: &AudioSample<'_>,
) -> Result<bool, NativeError> {
    if !description.protected {
        return Ok(false);
    }
    let protection = sample
        .protection
        .as_ref()
        .ok_or_else(|| source("缺少样本保护参数"))?;
    // 同一受保护音轨也可含 senc 明确标记为整帧明文的音频样本。
    if !protection.subsamples.is_empty()
        && protection.ranges().all(|range| range.protected_bytes == 0)
    {
        return Ok(false);
    }
    let track = description
        .protection
        .ok_or_else(|| source("缺少音轨保护参数"))?;
    if track.scheme != *b"cbcs"
        || track.crypt_byte_block != 0
        || track.skip_byte_block != 0
        || track.per_sample_iv_size != 0
        || track.default_iv != Some(protection.iv.as_slice())
    {
        return Err(source("当前 Apple 音频渲染器不支持该 CBCS 保护参数"));
    }
    let mut ranges = protection.ranges();
    if let Some(range) = ranges.next()
        && (range.clear_bytes != 0
            || range.protected_bytes as usize != sample.data.len()
            || ranges.next().is_some())
    {
        return Err(source("当前 Apple 音频渲染器不支持部分样本保护"));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fragment::{AudioProtection, SampleProtection};

    #[tokio::test]
    async fn media_reply_timeout_cancels_only_the_expired_interaction() {
        let expired = AuthInteraction::for_playback();
        let (tx, mut rx) = oneshot::channel::<Result<(), NativeError>>();
        let result =
            NativeRuntime::wait_for_reply(&mut rx, &expired, Duration::from_millis(1)).await;
        assert_eq!(result, Err(NativeError::Timeout(Operation::Media)));
        assert!(expired.is_cancelled());
        drop(rx);
        assert!(
            MediaCommand::Push {
                id: 1,
                samples: vec![],
                end: true,
                reply: tx
            }
            .abandoned()
        );
        assert!(!MediaCommand::Close { id: 1 }.abandoned());
        let next = AuthInteraction::for_playback();
        let (tx, mut rx) = oneshot::channel();
        tx.send(Ok(42)).unwrap();
        assert_eq!(
            NativeRuntime::wait_for_reply(&mut rx, &next, Duration::from_secs(1)).await,
            Ok(42)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "需要正在运行的 PipeWire，使用静音 PCM 且不启动输出"]
    async fn paused_pcm_backpressure_does_not_fail_native_drain() {
        struct RenderFixture {
            read_started: Option<oneshot::Sender<()>>,
        }
        impl crate::Backend for RenderFixture {
            fn probe(&mut self) -> Result<crate::AbiProbe, NativeError> {
                Err(NativeError::ProbeFailed)
            }
            fn media(&mut self, request: MediaCommand) {
                match request {
                    MediaCommand::Push { end, reply, .. } => {
                        assert!(end);
                        let _ = reply.send(Ok(()));
                    }
                    MediaCommand::Read { reply, .. } => {
                        let first = self.read_started.take();
                        let _ = reply.send(Ok(PcmBlock {
                            samples: if first.is_some() {
                                vec![0.; 1024]
                            } else {
                                vec![]
                            },
                            ended: first.is_none(),
                            time_us: 0,
                        }));
                        if let Some(started) = first {
                            let _ = started.send(());
                        }
                    }
                    MediaCommand::Close { .. } => {}
                    other => other.fail(NativeError::Unavailable),
                }
            }
        }
        let (read_started, first_read) = oneshot::channel();
        let runtime = NativeRuntime::spawn(
            Box::new(move |_| {
                Ok(Box::new(RenderFixture {
                    read_started: Some(read_started),
                }))
            }),
            Duration::from_secs(2),
        )
        .unwrap();
        runtime
            .initialize(crate::RuntimeConfig::from_directories(
                "/native-fixture".into(),
                "/runtime-fixture".into(),
            ))
            .await
            .unwrap();
        let lease = Lease {
            runtime,
            id: AtomicU64::new(1),
            handle: tokio::runtime::Handle::current(),
            interaction: AuthInteraction::for_playback(),
        };
        let (mut writer, stream) = PcmStream::channel(0, None);
        writer
            .send(DecodedAudio::new(vec![0.; cestbon_audio::PCM_WINDOW_FRAMES], 1, 8000).unwrap())
            .await
            .unwrap();
        let task = tokio::spawn(async move {
            let result = drain(
                &lease,
                SourceFormat {
                    codec: PacketCodec::Aac,
                    bits_per_sample: 16,
                    sample_rate: 8000,
                    channels: 1,
                },
                0,
                None,
                &mut writer,
                &mut None,
            )
            .await;
            writer.finish();
            result
        });
        first_read.await.unwrap();
        // 模拟播放器暂停，输入队列在首个渲染块写入时持续占满。
        tokio::time::sleep(Duration::from_millis(5200)).await;
        assert!(!task.is_finished());
        let output = tokio::task::spawn_blocking(move || {
            cestbon_audio::AudioPlayer::open_source(
                cestbon_audio::PreparedSource::Pcm(stream),
                0,
                None,
            )
        })
        .await
        .unwrap()
        .unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(output);
    }

    #[test]
    fn seek_and_end_trim_use_absolute_source_frames() {
        // 48 kHz ALAC 的第二个 4096 帧包从第 4096 帧开始，时间戳截断到 85333 µs。
        assert_eq!(
            pcm_frame_range(85_333, 4096, 48_000, 100_000, None),
            704..4096
        );
        assert_eq!(
            pcm_frame_range(85_333, 4096, 48_000, 100_001, None),
            705..4096
        );
        assert_eq!(
            pcm_frame_range(85_333, 4096, 48_000, 0, Some(100_000)),
            0..704
        );
        assert_eq!(
            pcm_frame_range(85_333, 4096, 48_000, 200_000, Some(100_000)),
            4096..4096
        );
        assert_eq!(
            pcm_frame_range(21_333, 4096, 192_000, 25_000, None),
            704..4096
        );
    }

    #[test]
    fn clear_aac_samples_in_protected_track_bypass_protection_processing() {
        let iv = [0; 16];
        let description = AudioDescription {
            sample_rate: 48_000,
            channels: 2,
            codec: 0x61616320,
            bits_per_sample: 16,
            frames_per_packet: 1024,
            codec_config: &[],
            protected: true,
            protection: Some(AudioProtection {
                scheme: *b"cbcs",
                default_iv: Some(&iv),
                per_sample_iv_size: 0,
                crypt_byte_block: 0,
                skip_byte_block: 0,
            }),
        };
        let mut sample: AudioSample<'_> = AudioSample {
            dts: 0,
            pts: 0,
            duration: 1024,
            description_index: 1,
            data: &[0; 106],
            protection: Some(SampleProtection {
                iv,
                subsamples: &[0, 106, 0, 0, 0, 0],
            }),
        };
        assert!(!sample_is_protected(description, &sample).unwrap());
        sample.protection.as_mut().unwrap().subsamples = &[0, 0, 0, 0, 0, 106];
        assert!(sample_is_protected(description, &sample).unwrap());
        sample.protection.as_mut().unwrap().subsamples = &[];
        assert!(sample_is_protected(description, &sample).unwrap());
        sample.protection.as_mut().unwrap().subsamples = &[0, 10, 0, 0, 0, 96];
        assert!(sample_is_protected(description, &sample).is_err());
    }
}
