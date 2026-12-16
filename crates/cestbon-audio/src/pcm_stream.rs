//! 当前播放会话渲染的交错 PCM，经播放线程完成重采样和声道转换。
use super::{
    AudioError, DecodedAudio, PacketCodec, StreamCancel,
    media_queue::{self, End, Reader, Writer},
};

/// 输入队列可暂存的源帧数，也是单个 PCM 块的上限。
/// 44.1/48 kHz 时可缓冲约三秒，覆盖授权媒体切换配置时的短暂等待。
pub const PCM_WINDOW_FRAMES: usize = 131_072;

/// 已由当前媒体会话确认的源格式；独立于设备输出格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceFormat {
    pub codec: PacketCodec,
    /// 无损源的有效位深；AAC 表示渲染 PCM 的位深。
    pub bits_per_sample: u32,
    pub sample_rate: u32,
    pub channels: u16,
}

/// 单个渲染会话的写入端。提前丢弃时向播放器报告来源错误。
pub struct PcmSender(Writer<DecodedAudio>);

impl PcmSender {
    /// 按渲染顺序写入一块 PCM，队列已满时等待空间或取消。
    pub async fn send(&mut self, block: DecodedAudio) -> Result<(), AudioError> {
        let frames = block.frames();
        if frames > PCM_WINDOW_FRAMES {
            return Err(AudioError::Source(format!(
                "单块 PCM 超过 {PCM_WINDOW_FRAMES} 帧"
            )));
        }
        self.0.send(block, frames as u32).await
    }

    /// 标记自然结束，播放器在消费最后一帧后报告曲终。
    pub fn finish(self) {
        self.0.end(End::Eof);
    }

    /// 向播放器传递渲染失败原因。
    pub fn fail(self, reason: String) {
        self.0.end(End::Failed(reason));
    }
}

/// 在同一授权会话中从新位置创建独立的有界 PCM 流。旧流先取消，再提交新解码。
pub type PcmReopen = std::sync::Arc<
    dyn Fn(
            u64,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<PcmStream, AudioError>> + Send>,
        > + Send
        + Sync,
>;

/// 一次播放或定位请求的 PCM。生产者从请求的位置起按顺序提供完整帧。
pub struct PcmStream {
    reader: Reader<DecodedAudio>,
    pub(super) reopen: Option<PcmReopen>,
    pub(super) source_format: Option<SourceFormat>,
    pub(super) start_us: u64,
    pub(super) duration_us: Option<u64>,
    pub(super) guard: Option<Box<dyn Send>>,
}

impl PcmStream {
    /// 创建有界通道。起点和整首曲目的时长以微秒计。
    pub fn channel(start_us: u64, duration_us: Option<u64>) -> (PcmSender, Self) {
        let (writer, reader) = media_queue::channel(PCM_WINDOW_FRAMES);
        (
            PcmSender(writer),
            Self {
                reader,
                source_format: None,
                reopen: None,
                start_us,
                duration_us,
                guard: None,
            },
        )
    }

    pub fn with_reopen(mut self, reopen: PcmReopen) -> Self {
        self.reopen = Some(reopen);
        self
    }
    pub fn reopen(&self) -> Option<PcmReopen> {
        self.reopen.clone()
    }

    /// 附加当前已准备媒体的实际源格式，不使用目录中的可选音质标记。
    pub fn with_source_format(mut self, format: SourceFormat) -> Self {
        self.source_format = Some(format);
        self
    }

    /// 播放器持有会话直至输出排空后关闭、主动停止或出错。
    pub fn with_playback_guard(mut self, guard: impl Send + 'static) -> Self {
        self.guard = Some(Box::new(guard));
        self
    }

    /// 获取独立的取消句柄，等待首帧时也可中断。
    pub fn cancellation(&self) -> StreamCancel {
        self.reader.cancellation()
    }

    pub(super) fn next(&mut self) -> Result<Option<DecodedAudio>, AudioError> {
        self.reader.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioPlayer, PreparedSource};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    fn block(frames: usize) -> DecodedAudio {
        DecodedAudio::new(vec![0.25; frames * 2], 2, 8_000).unwrap()
    }

    #[tokio::test]
    async fn pcm_queue_counts_frames_and_wakes_full_writer_on_cancel() {
        let (mut writer, mut stream) = PcmStream::channel(0, None);
        assert!(writer.send(block(PCM_WINDOW_FRAMES + 1)).await.is_err());
        writer.send(block(PCM_WINDOW_FRAMES)).await.unwrap();
        let mut waiting = Box::pin(writer.send(block(1)));
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("队列已满时写入必须等待"),
            () = std::future::ready(()) => {}
        }
        stream.cancellation().cancel();
        assert!(waiting.await.is_err());
        assert!(stream.next().is_err());
    }

    #[tokio::test]
    async fn pcm_queue_preserves_samples_and_distinguishes_eof_from_failure() {
        let (mut writer, mut stream) = PcmStream::channel(0, None);
        let samples = DecodedAudio::new(vec![-0.75, 0.125, 0.25, -0.5], 2, 44_100).unwrap();
        writer.send(samples.clone()).await.unwrap();
        writer.finish();
        assert_eq!(stream.next().unwrap(), Some(samples));
        assert!(stream.next().unwrap().is_none());

        let (writer, mut stream) = PcmStream::channel(0, None);
        writer.fail("会话中断".into());
        assert!(matches!(stream.next(), Err(AudioError::Source(reason)) if reason == "会话中断"));
        let (writer, mut stream) = PcmStream::channel(0, None);
        drop(writer);
        assert!(stream.next().is_err());
    }

    #[test]
    fn pcm_open_rejects_wrong_seek_and_cancels_first_frame_wait() {
        let (_writer, stream) = PcmStream::channel(0, None);
        assert!(matches!(
            AudioPlayer::open_source(PreparedSource::Pcm(stream), 1, None),
            Err(AudioError::Source(reason)) if reason == "PCM 渲染起点与请求位置不一致"
        ));

        let (_writer, stream) = PcmStream::channel(0, None);
        let source = PreparedSource::Pcm(stream);
        let cancel = source.cancellation().unwrap();
        let open = std::thread::spawn(move || AudioPlayer::open_source(source, 0, None));
        cancel.cancel();
        assert!(
            matches!(open.join().unwrap(), Err(AudioError::Source(reason)) if reason == "媒体流已取消")
        );
    }

    #[tokio::test]
    async fn source_format_must_match_rendered_pcm_before_opening_output() {
        let (mut writer, stream) = PcmStream::channel(0, None);
        writer.send(block(1)).await.unwrap();
        writer.finish();
        let stream = stream.with_source_format(SourceFormat {
            codec: PacketCodec::Alac,
            bits_per_sample: 24,
            sample_rate: 96_000,
            channels: 2,
        });
        assert!(matches!(
            AudioPlayer::open_source(PreparedSource::Pcm(stream), 0, None),
            Err(AudioError::Source(reason)) if reason == "源格式与渲染 PCM 不一致"
        ));
    }

    #[tokio::test]
    #[ignore = "需要正在运行的 PipeWire 输出设备"]
    async fn pcm_output_drains_before_guard_release() {
        let start_us = 2_000_000;
        let end_us = start_us + 40_000;
        let (mut writer, stream) = PcmStream::channel(start_us, Some(end_us));
        let lease = Arc::new(());
        let format = SourceFormat {
            codec: PacketCodec::Alac,
            bits_per_sample: 24,
            sample_rate: 8_000,
            channels: 2,
        };
        let source = PreparedSource::Pcm(
            stream
                .with_source_format(format)
                .with_playback_guard(lease.clone()),
        );
        writer.send(block(133)).await.unwrap();
        writer.send(block(187)).await.unwrap();
        writer.finish();

        let player =
            tokio::task::spawn_blocking(move || AudioPlayer::open_source(source, start_us, None))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(player.source_format(), Some(format));
        player.set_volume(0.).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !player.eof.load(std::sync::atomic::Ordering::Acquire) {
            assert!(Instant::now() < deadline, "PCM 渲染未结束");
            assert!(player.take_error().is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.position_us(), start_us);
        assert_eq!(player.duration_us(), Some(end_us));
        assert!(!player.finished());
        assert_eq!(Arc::strong_count(&lease), 2);
        player.play().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !player.finished() {
            assert!(Instant::now() < deadline, "输出设备未排空");
            assert!(player.take_error().is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        let rate = u64::from(player.output_format().sample_rate);
        let output_frames = (320 * rate + 4_000) / 8_000;
        assert_eq!(
            player.position_us(),
            start_us + output_frames * 1_000_000 / rate
        );
        assert_eq!(Arc::strong_count(&lease), 2);
        drop(player);
        assert_eq!(Arc::strong_count(&lease), 1);
    }
}
