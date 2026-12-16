//! Playback sources are opened off the player loop. Local files do not require
//! a provider or a native runtime. An online provider is injected only when its
//! authorization and media entry points are available.
use crate::*;
use cestbon_audio::{AudioError, AudioPlayer, PreparedSource, StreamCancel};
use std::{future::Future, pin::Pin};
use tokio::sync::Semaphore;

#[derive(Clone, Debug)]
pub struct PlaybackRequest {
    pub entry: QueueEntryId,
    pub track: Track,
    pub generation: u64,
    /// 仅后台准备，不弹出播放确认。
    pub preload: bool,
    pub position_us: u64,
    pub quality: StreamingQuality,
}
pub type OpenSource<'a> =
    Pin<Box<dyn Future<Output = Result<PreparedSource, AudioError>> + Send + 'a>>;
/// 来源歌词只在当前曲目展示任务内请求，取消任务会丢弃尚未完成的结果。
pub type LyricsSource<'a> =
    Pin<Box<dyn Future<Output = Result<Option<cestbon_lyrics::Lyrics>, String>> + Send + 'a>>;
pub type RelatedSource<'a> = Pin<Box<dyn Future<Output = Result<Vec<Track>, String>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq)]
pub enum StationSeed {
    Station(String),
    Artist(String),
    Song(TrackId),
    Continue(Station),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Station {
    pub id: String,
    pub title: String,
}
pub enum StationPage {
    Tracks(Station, Vec<Track>),
    Stream(String),
}
pub type StationSource<'a> = Pin<Box<dyn Future<Output = Result<StationPage, String>> + Send + 'a>>;

pub trait PlaybackProvider: Send + Sync + 'static {
    /// Dropping this future cancels preparation. A stream has an independent
    /// cancellation handle for the blocking codec/device open that follows.
    fn open(&self, request: PlaybackRequest) -> OpenSource<'_>;
    /// 读取当前曲目的授权歌词，返回 None 表示来源没有该曲目的歌词。
    fn lyrics(&self, _track: TrackId) -> LyricsSource<'_> {
        Box::pin(async { Ok(None) })
    }
    fn related(&self, _track: TrackId) -> RelatedSource<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn station(&self, _seed: StationSeed) -> StationSource<'_> {
        Box::pin(async { Err("此来源没有可用的电台".into()) })
    }
    /// 构建队列时排除无映射的歌曲；来源可为用户点选的歌曲保留一次在线查找机会。此处不得访问网络。
    fn unavailable_tracks(&self, _requested: &TrackId) -> std::collections::HashSet<TrackId> {
        Default::default()
    }
    /// 来源准备的最长等待时间，包含该来源需要的用户确认。
    fn preparation_timeout(&self) -> Duration {
        Duration::from_secs(30)
    }
}
struct Opening(Option<StreamCancel>);
impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(c) = &self.0 {
            c.cancel();
        }
    }
}
pub(super) async fn prepare(
    request: PlaybackRequest,
    provider: Option<Arc<dyn PlaybackProvider>>,
    slot: Arc<Semaphore>,
    device: Option<String>,
    reopen: Option<cestbon_audio::PcmReopen>,
    standby: bool,
) -> Result<AudioPlayer, AudioError> {
    let offset = request.position_us;
    let reused = if let Some(reopen) = reopen {
        reopen(offset).await.ok()
    } else {
        None
    };
    let source = if let Some(stream) = reused {
        PreparedSource::Pcm(stream)
    } else if let Some(path) = request.track.id().as_str().strip_prefix("local:") {
        PreparedSource::File(path.into())
    } else {
        let provider =
            provider.ok_or_else(|| AudioError::Source("此来源没有已验收的授权播放会话".into()))?;
        tokio::time::timeout(provider.preparation_timeout(), provider.open(request))
            .await
            .map_err(|_| AudioError::Source("媒体准备超时".into()))??
    };
    let mut guard = Opening(source.cancellation());
    let permit = slot
        .acquire_owned()
        .await
        .map_err(|_| AudioError::Source("播放器已关闭".into()))?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        AudioPlayer::open_buffered(source, offset, device.as_deref(), standby)
    });
    let result = tokio::time::timeout(Duration::from_secs(30), job)
        .await
        .map_err(|_| AudioError::Source("等待首包或输出设备超时".into()))?
        .map_err(|e| AudioError::Output {
            message: e.to_string(),
        })?;
    guard.0.take();
    result
}
