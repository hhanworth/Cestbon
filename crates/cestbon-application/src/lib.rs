//! Application commands and lifecycle independent of the desktop and UI.
mod browse;
pub use browse::{ArtistSortKey, SortOrder, artist_sort_key};
mod catalog;
mod interaction;
mod local_collection;
pub use interaction::{InteractionError, TrackDetails};
mod output;
pub use local_collection::{LocalCollection, LocalDetail};
mod player;
pub use output::{
    DeviceDiscovery, OutputDevice, OutputFormat, OutputHealth, OutputRecovery, OutputSnapshot,
};
mod sources;
mod store;
pub use catalog::{
    CatalogRuntime, CatalogSearchState, CatalogService, CatalogSnapshot, CollectionSnapshot,
    Collections, FeedSnapshot, Feeds,
};
pub use cestbon_audio::{PacketCodec, SourceFormat};
pub use cestbon_domain::StreamingQuality;
use cestbon_domain::{PlaybackState, QueueEntry, QueueEntryId, Track, TrackId};
pub use cestbon_domain::{RecentSearch, SearchScope};
pub use cestbon_playback::RepeatMode;
pub use cestbon_visualization::SignalLevels;
pub use sources::{
    LyricsSource, OpenSource, PlaybackProvider, PlaybackRequest, RelatedSource, Station,
    StationPage, StationSeed, StationSource,
};
use std::{fmt, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

/// Coarse library scan state exposed to desktop adapters.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum LibraryScanState {
    #[default]
    NotConfigured,
    Scanning,
    Ready,
    Failed,
}

/// Published read model. Collections are immutable and shared across clock
/// ticks; filtering a library never reorders or replaces the playback queue.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplicationSnapshot {
    pub playback: PlaybackState,
    pub output: OutputSnapshot,
    /// 当前已打开媒体的源格式，与输出设备格式分开报告。
    pub source_format: Option<SourceFormat>,
    /// Preference captured by each new provider preparation; current audio keeps its source format.
    pub streaming_quality: StreamingQuality,
    pub library_count: usize,
    pub library_scan: LibraryScanState,
    pub scan_issues: usize,
    pub scan_error: Option<String>,
    pub tracks: Arc<[Track]>,
    /// 按来源导入顺序排列的歌曲，与搜索筛选结果独立。
    pub added: Arc<[Track]>,
    pub queue: Arc<[QueueEntry]>,
    pub current: Option<QueueEntry>,
    /// 正在准备的手动切歌目标；原输出在等待期间暂停。
    pub preparing: Option<QueueEntry>,
    /// 加载完成后是否立即播放，供播放条的暂停操作使用。
    pub play_when_ready: bool,
    pub preparing_audio: bool,
    pub current_track_duration_us: Option<i64>,
    pub live_stream: bool,
    pub playback_position_us: i64,
    pub seek_serial: u64,
    pub playback_error: Option<String>,
    pub volume: f64,
    pub repeat: RepeatMode,
    pub shuffled: bool,
    pub autoplay: bool,
    pub station: Option<Station>,
    pub tuning: bool,
    pub station_stream: Option<String>,
    pub auto_mix: bool,
    pub auto_start: Option<QueueEntryId>,
    pub recommendation_status: String,
    pub can_next: bool,
    pub can_previous: bool,
    pub visualization_enabled: bool,
    pub spectrum: Arc<[f32]>,
    pub levels: Option<SignalLevels>,
    pub reduced_motion: bool,
    pub lyrics: Option<Arc<cestbon_lyrics::Lyrics>>,
    pub artwork: Option<Arc<cestbon_library::Artwork>>,
    pub artwork_error: Option<String>,
    pub lyrics_error: Option<String>,
    pub lyrics_override: bool,
    pub lyric_line: Option<usize>,
    pub artists: Arc<[String]>,
    pub albums: Arc<[String]>,
    pub recent: Arc<[Track]>,
    /// Explicit search submissions, newest first across both scopes.
    pub recent_searches: Arc<[RecentSearch]>,
    /// Search history failures are independent of search/provider failures.
    pub search_history_error: Option<String>,
    pub local_detail: Option<Arc<LocalDetail>>,
    pub storage_available: bool,
    pub storage_message: String,
}
impl Default for ApplicationSnapshot {
    fn default() -> Self {
        Self {
            playback: PlaybackState::Idle,
            output: OutputSnapshot::default(),
            source_format: None,
            streaming_quality: StreamingQuality::default(),
            library_count: 0,
            library_scan: LibraryScanState::NotConfigured,
            scan_issues: 0,
            scan_error: None,
            tracks: Arc::default(),
            added: Arc::default(),
            queue: Arc::default(),
            current: None,
            preparing: None,
            play_when_ready: false,
            preparing_audio: false,
            current_track_duration_us: None,
            live_stream: false,
            playback_position_us: 0,
            seek_serial: 0,
            playback_error: None,
            volume: 1.,
            repeat: RepeatMode::Off,
            shuffled: false,
            autoplay: false,
            station: None,
            tuning: false,
            station_stream: None,
            auto_mix: false,
            auto_start: None,
            recommendation_status: String::new(),
            can_next: false,
            can_previous: false,
            visualization_enabled: false,
            lyrics: None,
            artwork: None,
            artwork_error: None,
            lyrics_error: None,
            lyrics_override: false,
            lyric_line: None,
            artists: Arc::default(),
            albums: Arc::default(),
            recent: Arc::default(),
            recent_searches: Arc::default(),
            search_history_error: None,
            local_detail: None,
            storage_available: false,
            storage_message: String::new(),
            spectrum: Arc::default(),
            levels: None,
            reduced_motion: false,
        }
    }
}
impl ApplicationSnapshot {
    /// 有限时间线可定位，加载期间的新定位请求替换旧目标。
    pub fn can_seek(&self) -> bool {
        self.preparing.is_none()
            && !self.live_stream
            && matches!(
                self.playback,
                PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Loading
            )
            && self.current_track_duration_us.is_some_and(|d| d > 0)
    }
}

/// User or adapter intent. Queue mutations address occurrences, not mutable row indices.
#[derive(Debug)]
pub enum LocalCommand {
    Scanning,
    ScanFailed(String),
    /// 更新本地资料库，保留其他来源的曲目。
    Library {
        tracks: Vec<Track>,
        issues: usize,
    },
    /// 替换指定来源的资料库，prefix 为完整身份前缀，例如 `apple-music:`。
    ProviderLibrary {
        prefix: String,
        tracks: Vec<Track>,
    },
    Search(String),
    Artist(Option<String>),
    Album(Option<String>),
    Sort(SortOrder),
    SortDescending(SortOrder),
    OpenCollection(LocalCollection),
    PlayRecent(TrackId),
    Open(PathBuf),
    PlayTrack(TrackId),
    /// 将来源曲目加入统一队列，暂停旧输出并准备目标歌曲。
    PlaySource(Track),
    PlayStation(StationSeed),
    DismissStream,
    /// 用集合的有序歌曲替换播放队列，并从指定位置开始。
    PlayTracks {
        tracks: Vec<Track>,
        first: usize,
    },
    Enqueue(TrackId),
    EnqueueNext(TrackId),
    /// 多个歌曲按传入顺序入队；身份全部有效时才修改队列。
    EnqueueSelection {
        tracks: Vec<TrackId>,
        next: bool,
    },
    /// 清除当前项之后的队列项，保留当前输出与已播放项。
    ClearUpcoming,
    /// 清空持久播放历史，成功后再发布新的历史快照。
    ClearHistory,
    /// Records an explicit user submission, never a suggestion or automatic refresh.
    RememberSearch(RecentSearch),
    /// Clears search terms in one scope after the storage transaction succeeds.
    ClearRecentSearches(SearchScope),
    /// Insert provider metadata without requiring a playable network session.
    QueueTracks {
        tracks: Vec<Track>,
        next: bool,
    },
    ShuffleUpcoming,
    ToggleAutoplay,
    ToggleAutoMix,
    CycleRepeat,
    PlayShuffled(Vec<Track>),
    PlayLibraryRow(TrackId),
    MoveEntry(QueueEntryId, QueueEntryId),
    /// Select a lyrics file or restore automatic selection for the active track.
    ChooseLyrics(TrackId, Option<PathBuf>),
    Select(QueueEntryId),
    MoveUp(QueueEntryId),
    MoveDown(QueueEntryId),
    Remove(QueueEntryId),
    Repeat(RepeatMode),
    Play,
    PlayPause,
    Pause,
    Stop,
    /// 停止指定来源的当前播放和后台准备，参数为曲目 ID 的来源前缀。
    StopProvider(String),
    Next,
    Previous,
    /// The supplied entry must still be current when the command is handled.
    SeekTo(QueueEntryId, i64),
    SeekBy(i64),
    /// 按当前队列项与真实歌词行时间定位。
    SeekLyric(QueueEntryId, usize),
    Volume(f64),
    /// Enumerate once; concurrent refresh requests coalesce.
    RefreshOutputs,
    /// Change routing without changing queue identity or playback position.
    SelectOutput(Option<String>),
    /// Applies to the next media preparation without interrupting the current stream.
    SetStreamingQuality(StreamingQuality),
    Visualization(bool),
    /// Demand from a visible Now Playing panel, independent of saved preferences.
    ObserveVisualization(bool),
    ReducedMotion(bool),
}

/// Failure to deliver a command to the local service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApplicationError {
    Closed,
    Busy,
    TaskFailed,
    Storage(String),
}
impl fmt::Display for ApplicationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Closed => "应用服务已关闭",
            Self::Busy => "操作过于频繁，请稍后重试",
            Self::Storage(e) => e,
            Self::TaskFailed => "应用服务运行失败",
        })
    }
}
impl std::error::Error for ApplicationError {}

type Receipt = Option<oneshot::Sender<()>>;
/// Bounded command port shared by UI, library and desktop adapters.
#[derive(Clone)]
pub struct ApplicationService {
    commands: mpsc::Sender<(LocalCommand, Receipt)>,
    state: watch::Receiver<ApplicationSnapshot>,
}
impl ApplicationService {
    /// Returns the latest committed state, including the device clock.
    pub fn current_snapshot(&self) -> ApplicationSnapshot {
        self.state.borrow().clone()
    }
    /// 在已同步的完整资料库中只读检索；不改变歌曲页过滤、排序或播放队列。
    pub fn search_library(&self, query: &str) -> Vec<Track> {
        let tracks = self.state.borrow().added.clone();
        browse::search_library(&tracks, query)
    }
    /// Subscribes to committed changes; a slow reader only sees the latest state.
    pub fn subscribe(&self) -> watch::Receiver<ApplicationSnapshot> {
        self.state.clone()
    }
    /// Enqueues an intent without blocking the UI or session bus.
    pub fn try_dispatch(&self, command: LocalCommand) -> Result<(), ApplicationError> {
        self.commands
            .try_send((command, None))
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => ApplicationError::Busy,
                mpsc::error::TrySendError::Closed(_) => ApplicationError::Closed,
            })
    }
    /// Waits until the command's snapshot is published, not for audio I/O to complete.
    pub async fn dispatch(&self, command: LocalCommand) -> Result<(), ApplicationError> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send((command, Some(tx)))
            .await
            .map_err(|_| ApplicationError::Closed)?;
        rx.await.map_err(|_| ApplicationError::Closed)
    }
}
/// Owns the local player, clock and cancellable load task.
pub struct ApplicationRuntime {
    service: ApplicationService,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<Result<(), ApplicationError>>,
}
impl ApplicationRuntime {
    /// Starts a local-only player. No audio device is opened until requested.
    pub fn spawn(handle: &Handle, initial: ApplicationSnapshot) -> Self {
        Self::with_database(handle, initial, None)
    }
    /// Enables durable local collections at the supplied path. A database error
    /// is visible but leaves local playback and the command port available.
    pub fn with_database(
        handle: &Handle,
        initial: ApplicationSnapshot,
        path: Option<PathBuf>,
    ) -> Self {
        Self::with_playback_provider(handle, initial, path, None)
    }
    /// Uses one playback controller and output pipeline for files and a registered provider.
    pub fn with_playback_provider(
        handle: &Handle,
        initial: ApplicationSnapshot,
        path: Option<PathBuf>,
        provider: Option<Arc<dyn PlaybackProvider>>,
    ) -> Self {
        let (commands, rx) = mpsc::channel::<(LocalCommand, Receipt)>(16);
        let (publish, state) = watch::channel(initial.clone());
        let (shutdown, quit) = oneshot::channel();
        let task = handle.spawn(serve_player(initial, path, provider, rx, quit, publish));
        Self {
            service: ApplicationService { commands, state },
            shutdown,
            task,
        }
    }
    pub fn service(&self) -> ApplicationService {
        self.service.clone()
    }
    pub async fn shutdown(self) -> Result<(), ApplicationError> {
        let _ = self.shutdown.send(());
        self.task.await.map_err(|_| ApplicationError::TaskFailed)?
    }
}
async fn serve_player(
    initial: ApplicationSnapshot,
    path: Option<PathBuf>,
    provider: Option<Arc<dyn PlaybackProvider>>,
    mut commands: mpsc::Receiver<(LocalCommand, Receipt)>,
    mut shutdown: oneshot::Receiver<()>,
    publish: watch::Sender<ApplicationSnapshot>,
) -> Result<(), ApplicationError> {
    let mut player = player::Player::new(initial);
    player.provider = provider;
    let mut store = None;
    if let Some(path) = path {
        match store::Store::open(path).await {
            Ok((db, queue)) => {
                player.connect_store(&db, queue);
                store = Some(db);
            }
            Err(e) => player.snapshot.storage_message = format!("本地存储不可用：{e}"),
        }
        player.refresh();
        publish.send_replace(player.snapshot.clone());
    }
    let mut clock = tokio::time::interval(Duration::from_millis(80));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let mut receipt = None;
        tokio::select! {
            _ = &mut shutdown => break,
            request = commands.recv() => {
                let Some((intent,reply)) = request else {break};
                if let Some(cancelled) = player.apply(intent) {
                    // 来源退出的回执等待在途任务释放其音频和会话。
                    let _ = cancelled.await;
                }
                receipt = reply;
            }
            update = async {store.as_mut().expect("store arm enabled").updates.changed().await}, if store.is_some() => {
                match (&store,update) {
                    (Some(db), Ok(())) => player.stored(db.updates.borrow().clone()),
                    _ => {player.snapshot.storage_available=false;player.snapshot.storage_message="本地存储已关闭".into();store=None;}
                }
            }
            load = async {player.load.as_mut().expect("load arm enabled").await}, if player.load.is_some() => player.loaded(load),
            standby = async {player.standby.as_mut().expect("standby arm enabled").await}, if player.standby.is_some() => player.standby_loaded(standby),
            related = async {player.related.as_mut().expect("related arm enabled").await}, if player.related.is_some() => player.related_loaded(related),
            station = async {player.station_task.as_mut().expect("station arm enabled").await}, if player.station_task.is_some() => player.station_loaded(station),
            extras = async {player.extras_task.as_mut().expect("media arm enabled").await}, if player.extras_task.is_some() => player.extras_loaded(extras),
            devices = async {player.discovery.as_mut().expect("discovery arm enabled").await}, if player.discovery.is_some()=>player.devices_ready(devices),
            _ = clock.tick(), if player.needs_clock() => {if !player.tick(){continue;}},
        }
        player.refresh();
        publish.send_replace(player.snapshot.clone());
        if let Some(reply) = receipt {
            let _ = reply.send(());
        }
    }
    if let Some(pending) = player.load.take() {
        pending.abort();
        let _ = pending.await;
    }
    let queue = player.saved_queue();
    drop(player);
    if let Some(store) = store {
        store.close(queue).await?;
    }
    Ok(())
}

#[cfg(test)]
mod search_history_tests;
#[cfg(test)]
mod tests;
