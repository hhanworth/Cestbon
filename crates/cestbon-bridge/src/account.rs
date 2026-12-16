//! Native account application service. UI snapshots never contain credentials.
mod library_cache;
mod library_sync;
use crate::library::Written;
pub use crate::library::{CloudPlaylist, CloudTrack, LibraryWrite, PlaylistSource};
use crate::native::{
    NativeError, NativeRuntime, RuntimeBundle,
    auth::{AccountState, AuthInteraction, Challenge, ChallengeAnswer, ChallengeKind},
};
use cestbon_domain::PlaylistId;
use library_cache::LibraryCache;
use library_sync::{Event as LibraryEvent, LibraryJob};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    SignedOut,
    Restoring,
    Authenticating,
    AwaitingChallenge,
    SignedIn,
    Expired,
    SigningOut,
}
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum LibraryState {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed(&'static str),
}
#[derive(Clone, Default)]
pub struct AccountSnapshot {
    pub phase: Phase,
    pub display_name: String,
    pub storefront: Option<String>,
    pub status: String,
    pub library: LibraryState,
    /// 已有完整资料库，可在会话恢复和后台刷新期间继续显示。
    pub library_cached: bool,
    /// 主页缓存可以先于首次完整资料库同步写入。
    pub home_cached: bool,
    /// 启动时账号恢复标记与资料库缓存已读取完成。
    pub restoration_complete: bool,
    pub library_progress: crate::library::Progress,
    pub library_error: String,
    pub library_songs: Arc<[CloudTrack]>,
    pub library_albums: Arc<[crate::library::Collection]>,
    pub library_artists: Arc<[crate::library::Collection]>,
    pub lists: Arc<[CloudPlaylist]>,
    pub recent_playlists: Arc<[PlaylistId]>,
    pub selected: Option<CloudPlaylist>,
    pub tracks: Arc<[CloudTrack]>,
    pub selection_pending: bool,
    pub login_visible: bool,
    pub login_ready: bool,
    pub challenge: Option<Challenge>,
}
/// Account commands have no Debug/Serialize implementation: login carries secrets.
pub enum AccountCommand {
    Login,
    Submit {
        username: String,
        password: String,
    },
    Answer {
        challenge: u64,
        answer: ChallengeAnswer,
    },
    /// 观察当前播放会话的原生确认，账号仍保持已登录。
    ObservePlayback(Arc<AuthInteraction>),
    /// 原生流已产出可播放的首帧。
    PlaybackReady,
    /// 只接受基于当前资料库快照的目录映射修复。
    RepairSongs {
        original: Arc<[CloudTrack]>,
        refreshed: Arc<[CloudTrack]>,
    },
    Cancel,
    Logout,
    Refresh,
    Write {
        change: LibraryWrite,
        reply: oneshot::Sender<Result<String, String>>,
    },
    Open(PlaylistId),
    Back,
}
#[derive(Clone)]
pub struct AccountService {
    tx: mpsc::Sender<AccountCommand>,
    state: watch::Receiver<AccountSnapshot>,
}
impl AccountService {
    pub fn send(&self, command: AccountCommand) -> Result<(), &'static str> {
        self.tx.try_send(command).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => "账户操作繁忙，请重试",
            _ => "账户服务已退出",
        })
    }
    pub async fn write(&self, change: LibraryWrite) -> Result<String, String> {
        let (reply, result) = oneshot::channel();
        self.send(AccountCommand::Write { change, reply })?;
        result
            .await
            .map_err(|_| "账号已断开，请刷新资料库确认结果".to_owned())?
    }
    pub fn subscribe(&self) -> watch::Receiver<AccountSnapshot> {
        self.state.clone()
    }
    /// 原生流打开成功后记录在线播放确认。
    pub async fn confirm_playback(&self) -> Result<(), &'static str> {
        self.tx
            .send(AccountCommand::PlaybackReady)
            .await
            .map_err(|_| "账户服务已退出")
    }
    /// 在请求媒体租约前注册播放确认窗口。
    pub async fn observe_playback(
        &self,
        interaction: Arc<AuthInteraction>,
    ) -> Result<(), &'static str> {
        self.tx
            .send(AccountCommand::ObservePlayback(interaction))
            .await
            .map_err(|_| "账户服务已退出")?;
        Ok(())
    }
}
pub struct AccountRuntime {
    service: AccountService,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}
impl AccountRuntime {
    pub fn spawn(
        handle: &Handle,
        runtime: Option<RuntimeBundle>,
        directory: Option<PathBuf>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(8);
        let (publish, state) = watch::channel(AccountSnapshot::default());
        let (stop, done) = oneshot::channel();
        let task = handle.spawn(coordinate(rx, publish, done, runtime, directory));
        Self {
            service: AccountService { tx, state },
            stop,
            task,
        }
    }
    pub fn service(&self) -> AccountService {
        self.service.clone()
    }
    pub async fn shutdown(self) -> Result<(), tokio::task::JoinError> {
        let _ = self.stop.send(());
        self.task.await
    }
}
fn message(error: NativeError) -> String {
    match error {
        NativeError::InvalidCredentials => "请检查账号、密码或验证码。".into(),
        NativeError::Cancelled => "已取消登录。".into(),
        NativeError::ChallengeExpired => "验证等待已超过 10 分钟，请重新登录。".into(),
        NativeError::AccountUnavailable => "当前原生组件缺少账号接口或可信网络配置。".into(),
        NativeError::DeviceUnconfigured => {
            "当前原生运行库尚未初始化设备身份，无法连接账号服务。".into()
        }
        NativeError::Timeout(crate::native::Operation::Authenticate) => {
            "Apple 原生认证请求超时。请重启应用后重试。".into()
        }
        NativeError::AuthenticationResponse {
            transport, message, ..
        } => match transport {
            Some((28, _)) => "连接 Apple Music 超时。请检查网络后重试。".into(),
            Some((_, 429)) => "尝试次数过多，请稍后再登录。".into(),
            Some((_, 500..=599)) => "Apple Music 暂时不可用，请稍后重试。".into(),
            Some((1.., _)) => "无法连接 Apple Music。请检查网络后重试。".into(),
            _ if !message.trim().is_empty() => login_text(&message).to_owned(),
            _ => "未能登录 Apple Music。请检查 Apple 账户和密码后重试。".into(),
        },
        NativeError::Authentication(_) => "无法打开 Apple 账户会话，请重新登录。".into(),
        NativeError::StaleChallenge => "此请求已失效，请使用最新的验证提示。".into(),
        NativeError::Busy => "Apple Music 正在处理其他请求，请稍后重试。".into(),
        NativeError::Timeout(_) | NativeError::Unavailable => {
            "无法连接账户服务，请重新启动 Cestbon。".into()
        }
        NativeError::RestartRequired => "原生运行库已固定，请重启应用后更换运行库。".into(),
        other => other.to_string(),
    }
}

fn login_text(text: &str) -> &str {
    match text.trim().trim_end_matches('.') {
        "Sign In" => "登录 Apple Music",
        "Use Existing Apple ID" => "使用已有 Apple 账户",
        "Create New Apple ID" => "创建 Apple 账户",
        "Check the account information you entered and try again" => {
            "请检查你输入的 Apple 账户和密码，然后重试。"
        }
        "Your Apple ID or password was incorrect" => "Apple 账户或密码不正确，请重试。",
        "Two-Factor Authentication" => "双重认证",
        "Verification Code" => "验证码",
        "Cancel" => "取消",
        "Retry" | "Try Again" => "重试",
        "Continue" => "继续",
        "OK" => "好",
        _ => text,
    }
}

fn present_challenge(state: &mut AccountSnapshot, mut challenge: Option<Challenge>) {
    if let Some(next) = &mut challenge {
        next.title = login_text(&next.title).into();
        next.message = login_text(&next.message).into();
        for label in &mut next.choices {
            *label = login_text(label).into();
        }
    }
    state.challenge = challenge;
    if state.phase == Phase::SignedIn {
        state.login_visible = state.challenge.is_some();
        state.login_ready = false;
        if state.login_visible {
            state.status = "请确认 Apple Music 播放请求。".into();
        } else if state.status == "请确认 Apple Music 播放请求。" {
            state.status.clear();
        }
    } else if state.challenge.is_some() {
        state.phase = Phase::AwaitingChallenge;
        state.status.clear();
    } else {
        state.phase = Phase::Authenticating;
        state.status = "正在登录 Apple Music…".into();
    }
}
async fn marker(directory: &Path, enabled: bool) -> Result<(), String> {
    let path = directory.join("restore.enabled");
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || {
        if !enabled {
            return match std::fs::remove_file(path) {
                Ok(()) => std::fs::File::open(directory)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|e| e.to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            };
        }
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|e| e.to_string())?;
        file.write_all(b"1\n")
            .and_then(|_| file.sync_all())
            .and_then(|_| std::fs::File::open(directory)?.sync_all())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
async fn release_session(runtime_used: bool, cleanup: Option<&Path>) -> Result<(), String> {
    if runtime_used {
        let native = NativeRuntime::shared().map_err(message)?;
        let phase = native.subscribe().borrow().phase;
        if !matches!(
            phase,
            crate::native::Phase::Dormant | crate::native::Phase::Failed
        ) {
            native.close_account().await.map_err(message)?;
        }
    }
    if let Some(directory) = cleanup
        && let Err(error) = tokio::fs::remove_dir_all(directory).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("会话清理未完成：{error}"));
    }
    Ok(())
}
// A failed sign-in invalidates the native session but leaves offline browsing intact.
const OFFLINE_FILES: [&str; 3] = ["library-cache.json", "library-sync.time", "feed-cache.json"];

async fn expire_session(runtime_used: bool, directory: Option<&Path>) -> Result<(), String> {
    release_session(runtime_used, None).await?;
    let Some(directory) = directory else {
        return Ok(());
    };
    let mut entries = match tokio::fs::read_dir(directory).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    while let Some(entry) = entries.next_entry().await.map_err(|e| e.to_string())? {
        if OFFLINE_FILES.iter().any(|name| entry.file_name() == *name) {
            continue;
        }
        let result = if entry.file_type().await.map_err(|e| e.to_string())?.is_dir() {
            tokio::fs::remove_dir_all(entry.path()).await
        } else {
            tokio::fs::remove_file(entry.path()).await
        };
        result.map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn clear_offline_files(directory: &Path) -> Result<(), String> {
    for name in OFFLINE_FILES {
        if let Err(error) = tokio::fs::remove_file(directory.join(name)).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("无法清理上次账号的资料库缓存：{error}"));
        }
    }
    Ok(())
}

impl AccountSnapshot {
    fn clear_library(&mut self) {
        self.library_cached = false;
        self.home_cached = false;
        self.library_songs = Arc::default();
        self.library_albums = Arc::default();
        self.library_artists = Arc::default();
        self.lists = Arc::default();
        self.recent_playlists = Arc::default();
        self.selected = None;
        self.tracks = Arc::default();
        self.selection_pending = false;
        self.library = LibraryState::Idle;
        self.library_progress = Default::default();
        self.library_error.clear();
    }
}

enum AccountOutcome {
    ReadyForLogin,
    Session(AccountState),
}
type WriteReply = oneshot::Sender<Result<String, String>>;
type WriteOutcome = (WriteReply, Result<Written, String>);

fn check_write(state: &AccountSnapshot, change: &LibraryWrite) -> Result<(), String> {
    if state.phase != Phase::SignedIn {
        return Err("请先登录 Apple Music".into());
    }
    if let LibraryWrite::Append { playlist, .. } = change
        && !state
            .lists
            .iter()
            .any(|list| list.id == *playlist && list.can_edit)
    {
        return Err("无法编辑此播放列表，请刷新资料库".into());
    }
    Ok(())
}

type AccountTask = JoinHandle<Result<AccountOutcome, String>>;
async fn coordinate(
    mut commands: mpsc::Receiver<AccountCommand>,
    publish: watch::Sender<AccountSnapshot>,
    mut stop: oneshot::Receiver<()>,
    bundled: Option<RuntimeBundle>,
    directory: Option<PathBuf>,
) {
    let mut state = AccountSnapshot::default();
    let mut library_cache = LibraryCache::default();
    let mut task: Option<AccountTask> = None;
    let mut interaction: Option<Arc<AuthInteraction>> = None;
    let mut events: Option<watch::Receiver<Option<Challenge>>> = None;
    let mut logging_out = false;
    let mut cancelled = false;
    let mut runtime_used = false;
    let mut restoring = false;
    let mut checking = false;
    let mut prepared = false;
    let mut library_client: Option<Arc<crate::library::Client>> = None;
    let mut library_job = LibraryJob::new();
    let mut detail_job = LibraryJob::new();
    // 写操作独立于分页和详情请求；切换页面不会取消 POST，退出账号会取消。
    let mut write: Option<std::pin::Pin<Box<dyn Future<Output = WriteOutcome> + Send>>> = None;
    let mut refresh_due: Option<tokio::time::Instant> = None;
    let (library_send, mut library_receive) = mpsc::channel(8);
    let (detail_send, mut detail_receive) = mpsc::channel(4);
    if let Some(dir) = &directory {
        state.home_cached = tokio::fs::metadata(dir.join("feed-cache.json"))
            .await
            .is_ok_and(|m| m.is_file());
        match LibraryCache::load(dir).await {
            Ok(cache) => {
                cache.restore(&mut state);
                library_cache = cache;
            }
            Err(error) => tracing::warn!(%error, "无法恢复 Apple Music 资料库缓存"),
        }
    }
    if let (Some(bundle), Some(dir)) = (bundled.clone(), directory.clone()) {
        let saved = match tokio::fs::metadata(dir.join("restore.enabled")).await {
            Ok(m) => m.is_file(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                state.status = format!("无法读取会话恢复标记：{e}");
                false
            }
        };
        if saved {
            runtime_used = true;
            restoring = true;
            state.phase = Phase::Restoring;
            state.status = "正在恢复 Apple Music 会话…".into();
            task = Some(tokio::spawn(async move {
                let config = bundle
                    .prepare(dir.with_file_name("apple-runtime"))
                    .await
                    .map_err(message)?;
                let native = NativeRuntime::shared().map_err(message)?;
                native.initialize(config).await.map_err(message)?;
                native
                    .prepare_account(dir.with_file_name("apple-device-id"))
                    .await
                    .map_err(message)?;
                native
                    .open_account(dir)
                    .await
                    .map(AccountOutcome::Session)
                    .map_err(message)
            }));
        }
    }
    state.restoration_complete = true;
    publish.send_replace(state.clone());
    let mut shutting_down = false;
    while !shutting_down || task.is_some() {
        enum Input {
            Stop,
            Command(Option<AccountCommand>),
            Finished(Result<Result<AccountOutcome, String>, tokio::task::JoinError>),
            Challenge,
            Written(WriteOutcome),
            Library(Option<(u64, LibraryEvent)>),
            Detail(Option<(u64, LibraryEvent)>),
        }
        let input = tokio::select! {
            outcome = async { write.as_mut().unwrap().await }, if write.is_some() => Input::Written(outcome),
            _ = async { tokio::time::sleep_until(refresh_due.unwrap()).await },
                if refresh_due.is_some() && state.library != LibraryState::Loading => Input::Command(Some(AccountCommand::Refresh)),
            event=library_receive.recv()=>Input::Library(event),
            event=detail_receive.recv()=>Input::Detail(event),
            result=async{match &mut task {Some(t)=>t.await,None=>std::future::pending().await}}=>Input::Finished(result),
            _=&mut stop, if !shutting_down=>Input::Stop,
            command=commands.recv(), if !shutting_down=>Input::Command(command),
            _=async{match &mut events {Some(e)=>{if e.changed().await.is_err(){std::future::pending::<()>().await}},None=>std::future::pending().await}}, if !shutting_down=>Input::Challenge,
        };
        match input {
            Input::Written((reply, result)) => {
                write = None;
                let message = match result {
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                    Ok(status @ (Written::Accepted | Written::Favorited)) => {
                        // 202 只确认受理，等服务端建好索引再同步；连续添加合并为一次读取。
                        refresh_due =
                            Some(tokio::time::Instant::now() + std::time::Duration::from_secs(2));
                        library_cache.invalidate_sync();
                        if matches!(status, Written::Favorited) {
                            "已向 Apple Music 提交喜爱请求".to_owned()
                        } else {
                            "已提交到 Apple Music，稍后同步资料库".to_owned()
                        }
                    }
                    Ok(Written::Created(list)) => {
                        let text = format!("已创建播放列表「{}」", list.name);
                        library_cache.remember_playlist(&mut state, &list.id);
                        library_cache.created(&mut state, list);
                        text
                    }
                    Ok(Written::Appended(id)) => {
                        library_cache.remember_playlist(&mut state, &id);
                        library_cache.invalidate_tracks(&id);
                        if state.selected.as_ref().is_some_and(|list| list.id == id)
                            && let Some(client) = library_client.clone()
                        {
                            state.selection_pending = true;
                            state.library_error.clear();
                            detail_job.tracks(client, id, detail_send.clone());
                        }
                        "已添加到播放列表".to_owned()
                    }
                };
                let _ = reply.send(Ok(message));
                if let Some(dir) = &directory
                    && let Err(error) = library_cache.save(dir).await
                {
                    state.library_error = format!("云端已更新，但缓存无法保存：{error}");
                }
            }
            Input::Library(Some((generation, mut event)))
                if generation == library_job.generation && state.phase == Phase::SignedIn =>
            {
                if let LibraryEvent::Finished(snapshot) = &mut event {
                    library_cache.reconcile_created(snapshot);
                    library_cache.update(snapshot.clone());
                    if refresh_due.is_some() {
                        library_cache.invalidate_sync();
                    }
                }
                let finished = matches!(event, LibraryEvent::Finished(_));
                if let Some(client) = library_sync::apply_update(&mut state, event) {
                    if let Some(selected) = &state.selected {
                        state.selection_pending = true;
                        detail_job.tracks(client.clone(), selected.id.clone(), detail_send.clone());
                    }
                    library_client = Some(client);
                }
                if finished && let Some(selected) = &state.selected {
                    if let Some(current) = state.lists.iter().find(|list| list.id == selected.id) {
                        state.selected = Some(current.clone());
                    } else {
                        detail_job.cancel();
                        state.selected = None;
                        state.tracks = Arc::default();
                        state.selection_pending = false;
                    }
                }
                if finished
                    && let Some(dir) = &directory
                    && let Err(error) = library_cache.save(dir).await
                {
                    state.library_error = format!("资料库已同步，但缓存无法保存：{error}");
                }
            }
            Input::Detail(Some((generation, event)))
                if generation == detail_job.generation && state.phase == Phase::SignedIn =>
            {
                state.selection_pending = false;
                match event {
                    LibraryEvent::Tracks(id, tracks)
                        if state
                            .selected
                            .as_ref()
                            .is_some_and(|selected| selected.id == id) =>
                    {
                        let tracks: Arc<[CloudTrack]> = tracks.into();
                        library_cache.update_tracks(&id, tracks.clone());
                        library_sync::replace_changed(&mut state.tracks, tracks);
                        if let Some(dir) = &directory
                            && let Err(error) = library_cache.save(dir).await
                        {
                            state.library_error =
                                format!("播放列表已更新，但缓存无法保存：{error}");
                        }
                    }
                    LibraryEvent::Failed(error) => state.library_error = error,
                    _ => {}
                }
            }
            Input::Library(_) | Input::Detail(_) => continue,
            Input::Stop | Input::Command(None) => {
                if let Some(i) = &interaction {
                    i.cancel();
                }
                library_job.cancel();
                detail_job.cancel();
                write = None;
                refresh_due = None;
                // 先处理在途任务的结果，已完成的登录仍由 Finished 分支保存。
                shutting_down = true;
            }
            Input::Challenge => {
                if state.phase == Phase::SignedIn
                    || interaction.as_ref().is_some_and(|i| !i.is_cancelled())
                {
                    let pending = events.as_mut().and_then(|e| e.borrow_and_update().clone());
                    present_challenge(&mut state, pending);
                }
            }
            Input::Finished(result) => {
                task = None;
                events = None;
                state.challenge = None;
                let was_restore = std::mem::take(&mut restoring);
                let was_check = std::mem::take(&mut checking);
                drop(interaction.take());
                if was_check && !logging_out {
                    state.phase = Phase::SignedOut;
                    prepared = matches!(result, Ok(Ok(AccountOutcome::ReadyForLogin)));
                    if !std::mem::take(&mut cancelled) {
                        state.status = match result {
                            Ok(Ok(AccountOutcome::ReadyForLogin)) => {
                                state.login_ready = true;
                                String::new()
                            }
                            Ok(Err(error)) => error,
                            _ => "原生账号前置检查未完成。".into(),
                        };
                    }
                } else if cancelled || logging_out {
                    let cleanup = if logging_out {
                        release_session(runtime_used, directory.as_deref()).await
                    } else {
                        expire_session(runtime_used, directory.as_deref()).await
                    };
                    state.status = match cleanup {
                        Ok(()) if logging_out => "已退出 Apple Music。".into(),
                        Ok(()) if state.login_visible => {
                            state.login_ready = prepared;
                            String::new()
                        }
                        Ok(()) => "已取消登录。".into(),
                        Err(error) => {
                            prepared = false;
                            format!("会话清理未完成：{error}")
                        }
                    };
                    state.phase = Phase::SignedOut;
                    logging_out = false;
                    cancelled = false;
                } else {
                    match result {
                        Ok(Ok(AccountOutcome::Session(account))) if account.has_account => {
                            if !was_restore {
                                if let Some(dir) = &directory
                                    && let Err(error) = clear_offline_files(dir).await
                                {
                                    state.status = error;
                                    state.phase = Phase::SignedOut;
                                    if let Err(error) =
                                        expire_session(runtime_used, Some(dir)).await
                                    {
                                        state.login_ready = false;
                                        prepared = false;
                                        state.status.push_str(&format!(" 会话清理未完成：{error}"));
                                    }
                                    publish.send_replace(state.clone());
                                    continue;
                                }
                                library_cache = LibraryCache::default();
                                state.clear_library();
                            }
                            state.phase = Phase::SignedIn;
                            state.display_name = account.display_name;
                            state.login_visible = false;
                            state.login_ready = false;
                            if !shutting_down {
                                state.library_progress = Default::default();
                                state.library_error.clear();
                                library_client = None;
                                if was_restore && library_cache.fresh() {
                                    state.library = LibraryState::Ready;
                                    library_job.authorize(library_send.clone());
                                } else {
                                    state.library = LibraryState::Loading;
                                    library_job.synchronize(None, library_send.clone());
                                }
                            }
                            state.status = if was_restore {
                                "已载入本机账号会话，等待在线权限确认。".into()
                            } else {
                                "Apple Music 已连接。".into()
                            };
                            if !was_restore
                                && let Some(dir) = &directory
                                && let Err(error) = marker(dir, true).await
                            {
                                tracing::warn!(%error, "无法保存 Apple Music 会话恢复状态");
                                state.status = format!("已登录，但无法保存恢复状态：{error}");
                            }
                        }
                        Ok(Ok(AccountOutcome::Session(_))) => {
                            if let Some(dir) = &directory
                                && let Err(error) = marker(dir, false).await
                            {
                                state.status = format!("会话恢复状态无法清理：{error}");
                                state.phase = Phase::SignedOut;
                                publish.send_replace(state.clone());
                                continue;
                            }
                            state.phase = if was_restore {
                                Phase::Expired
                            } else {
                                Phase::SignedOut
                            };
                            state.status = "未发现有效的原生账号会话，请重新登录。".into();
                            if let Err(error) =
                                expire_session(runtime_used, directory.as_deref()).await
                            {
                                state.status = format!("{} 会话清理未完成：{error}", state.status);
                            }
                        }
                        Ok(Err(error)) => {
                            state.phase = Phase::SignedOut;
                            state.status = error;
                            let cleanup = if was_restore {
                                release_session(runtime_used, None).await
                            } else {
                                expire_session(runtime_used, directory.as_deref()).await
                            };
                            if let Err(error) = cleanup {
                                prepared = false;
                                state.login_ready = false;
                                if state.status != error {
                                    state.status =
                                        format!("{} 会话清理未完成：{error}", state.status);
                                }
                            }
                        }
                        Ok(Ok(AccountOutcome::ReadyForLogin)) | Err(_) => {
                            state.phase = Phase::SignedOut;
                            state.status = "原生账号任务未完成。".into();
                        }
                    }
                }
            }
            Input::Command(Some(command)) => match command {
                AccountCommand::RepairSongs {
                    original,
                    refreshed,
                } => {
                    if state.phase == Phase::SignedIn
                        && Arc::ptr_eq(&state.library_songs, &original)
                    {
                        library_cache.repair_songs(&original, &refreshed);
                        state.library_songs = refreshed;
                        if let Some(dir) = &directory
                            && let Err(error) = library_cache.save(dir).await
                        {
                            state.library_error = format!("无法保存目录映射：{error}");
                        }
                    }
                }
                AccountCommand::PlaybackReady => {
                    if state.phase == Phase::SignedIn {
                        state.status = "Apple Music 已连接。".into();
                    }
                }
                AccountCommand::ObservePlayback(attempt) => {
                    if state.phase != Phase::SignedIn {
                        attempt.cancel();
                        continue;
                    }
                    present_challenge(&mut state, None);
                    let mut observed = attempt.subscribe();
                    observed.mark_changed();
                    events = Some(observed);
                    interaction = Some(attempt);
                }
                AccountCommand::Login => {
                    if !matches!(state.phase, Phase::SignedOut | Phase::Expired) {
                        continue;
                    }
                    state.login_visible = true;
                    state.login_ready = false;
                    if cancelled {
                        // The old native call still owns the session. Reopen the sheet now,
                        // and enable input after cleanup (or the in-flight preflight).
                        cancelled = !checking;
                        state.phase = Phase::Authenticating;
                        state.status = "正在准备登录…".into();
                    } else if prepared {
                        state.phase = Phase::SignedOut;
                        state.login_ready = true;
                        state.status.clear();
                    } else {
                        match (bundled.clone(), directory.as_ref()) {
                            (Some(bundle), Some(dir)) => {
                                let runtime_state = dir.with_file_name("apple-runtime");
                                let identity = dir.with_file_name("apple-device-id");
                                checking = true;
                                state.phase = Phase::Authenticating;
                                state.status = "正在准备登录…".into();
                                task = Some(tokio::spawn(async move {
                                    let config =
                                        bundle.prepare(runtime_state).await.map_err(message)?;
                                    let native = NativeRuntime::shared().map_err(message)?;
                                    native.initialize(config).await.map_err(message)?;
                                    native.prepare_account(identity).await.map_err(message)?;
                                    NativeRuntime::protect_account_memory().map_err(message)?;
                                    Ok(AccountOutcome::ReadyForLogin)
                                }));
                            }
                            (None, _) => state.status =
                                "未找到 Apple 账号运行库，请使用包含 apple-runtime 的完整安装包。"
                                    .into(),
                            (_, None) => state.status = "无法确定应用会话目录。".into(),
                        }
                    }
                }
                AccountCommand::Submit { username, password } => {
                    if task.is_some() || !state.login_ready || !state.login_visible {
                        continue;
                    } else if let Some(dir) = directory.clone() {
                        match AuthInteraction::new(username, password) {
                            Ok(attempt) => {
                                runtime_used = true;
                                restoring = false;
                                cancelled = false;
                                let callback = attempt.clone();
                                events = Some(attempt.subscribe());
                                interaction = Some(attempt);
                                state.phase = Phase::Authenticating;
                                state.status = "正在登录 Apple Music…".into();
                                task = Some(tokio::spawn(async move {
                                    marker(&dir, false).await?;
                                    let native = NativeRuntime::shared().map_err(message)?;
                                    if callback.is_cancelled() {
                                        return Err(message(NativeError::Cancelled));
                                    }
                                    native.open_account(dir).await.map_err(message)?;
                                    native
                                        .authenticate(callback)
                                        .await
                                        .map(AccountOutcome::Session)
                                        .map_err(message)
                                }));
                            }
                            Err(error) => state.status = message(error),
                        }
                    } else {
                        state.status = "无法确定应用会话目录。".into();
                    }
                }
                AccountCommand::Answer { challenge, answer } => {
                    if let Some(i) = &interaction {
                        match i.answer(challenge, answer) {
                            Ok(()) => {
                                let next =
                                    events.as_mut().and_then(|e| e.borrow_and_update().clone());
                                present_challenge(&mut state, next);
                            }
                            Err(NativeError::StaleChallenge) => continue,
                            Err(NativeError::InvalidCredentials)
                                if state
                                    .challenge
                                    .as_ref()
                                    .is_some_and(|c| c.kind == ChallengeKind::VerificationCode) =>
                            {
                                state.status = "请输入六位数字验证码。".into();
                            }
                            Err(error) => state.status = message(error),
                        }
                    }
                }
                AccountCommand::Cancel => {
                    if state.phase == Phase::SignedIn {
                        if let Some(interaction) = &interaction {
                            interaction.cancel();
                        }
                        state.login_visible = false;
                        state.login_ready = false;
                        state.challenge = None;
                        state.status = "已取消 Apple Music 播放确认。".into();
                    } else if matches!(state.phase, Phase::Restoring | Phase::SigningOut) {
                        continue;
                    } else {
                        cancelled = task.is_some();
                        if let Some(i) = &interaction {
                            i.cancel();
                        }
                        state.login_visible = false;
                        state.login_ready = false;
                        state.challenge = None;
                        state.phase = Phase::SignedOut;
                        state.status = "已取消登录。".into();
                    }
                }
                AccountCommand::Logout => {
                    if state.phase == Phase::SigningOut {
                        continue;
                    }
                    if let Some(dir) = &directory
                        && let Err(error) = marker(dir, false).await
                    {
                        state.status = format!("无法禁用会话恢复：{error}");
                        publish.send_replace(state.clone());
                        continue;
                    }
                    logging_out = true;
                    write = None;
                    refresh_due = None;
                    library_job.cancel();
                    detail_job.cancel();
                    library_client = None;
                    library_cache = LibraryCache::default();
                    state.clear_library();
                    if let Some(i) = &interaction {
                        i.cancel();
                    }
                    if task.is_none() {
                        task = Some(tokio::spawn(async {
                            Ok(AccountOutcome::Session(AccountState::default()))
                        }));
                    }
                    state.phase = Phase::SigningOut;
                    state.display_name.clear();
                    state.login_visible = false;
                    state.login_ready = false;
                    state.challenge = None;
                    state.status = "正在清理原生会话…".into();
                }
                AccountCommand::Back => {
                    detail_job.cancel();
                    state.selection_pending = false;
                    state.selected = None;
                    state.tracks = Arc::default();
                }
                AccountCommand::Write { change, reply } => {
                    if let Err(error) = check_write(&state, &change) {
                        let _ = reply.send(Err(error));
                    } else if write.is_some() {
                        let _ = reply.send(Err("正在更新资料库，请稍后重试".into()));
                    } else if let Some(client) = library_client.clone() {
                        write = Some(Box::pin(async move { (reply, client.write(change).await) }));
                    } else {
                        let _ = reply.send(Err("资料库尚未连接，请同步后重试".into()));
                    }
                    continue;
                }
                AccountCommand::Refresh => {
                    if state.phase != Phase::SignedIn || state.library == LibraryState::Loading {
                        continue;
                    }
                    refresh_due = None;
                    state.library = LibraryState::Loading;
                    state.library_progress = Default::default();
                    state.library_error.clear();
                    library_job.synchronize(library_client.clone(), library_send.clone());
                }
                AccountCommand::Open(id) => {
                    if state.phase != Phase::SignedIn && !state.library_cached {
                        continue;
                    }
                    if let Some(selected) = state.lists.iter().find(|p| p.id == id).cloned() {
                        detail_job.cancel();
                        state.selected = Some(selected);
                        state.tracks = library_cache.tracks(&id);
                        state.selection_pending = false;
                        state.library_error.clear();
                        if state.phase == Phase::SignedIn
                            && let Some(client) = &library_client
                        {
                            state.selection_pending = true;
                            detail_job.tracks(client.clone(), id, detail_send.clone());
                        }
                    }
                }
            },
        }
        publish.send_replace(state.clone());
    }
    if let Err(error) = release_session(runtime_used, None).await {
        tracing::warn!(%error, "原生账号上下文释放未完成");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_signed_in_accounts_editable_lists_accept_tracks() {
        let id = PlaylistId::new("apple-music:library-playlist:p.1").unwrap();
        let append = || LibraryWrite::Append {
            playlist: id.clone(),
            tracks: PlaylistSource::Tracks(vec![
                cestbon_domain::TrackId::new("apple-music:song:42").unwrap(),
            ]),
        };
        let runtime = AccountRuntime::spawn(&Handle::current(), None, None);
        assert_eq!(
            runtime.service().write(append()).await.unwrap_err(),
            "请先登录 Apple Music"
        );
        runtime.shutdown().await.unwrap();
        let mut state = AccountSnapshot {
            phase: Phase::SignedIn,
            ..Default::default()
        };
        assert!(check_write(&state, &append()).is_err());
        state.lists = vec![CloudPlaylist {
            id: id.clone(),
            name: "歌单".into(),
            can_edit: false,
            artwork: None,
        }]
        .into();
        assert!(check_write(&state, &append()).is_err());
        Arc::make_mut(&mut state.lists)[0].can_edit = true;
        assert!(check_write(&state, &append()).is_ok());
        state.phase = Phase::Expired;
        assert!(check_write(&state, &append()).is_err());
    }

    #[test]
    fn login_dialog_shows_the_reason_and_preserves_native_indices() {
        let mut state = AccountSnapshot {
            phase: Phase::Authenticating,
            status: "正在登录 Apple Music…".into(),
            login_visible: true,
            ..Default::default()
        };
        present_challenge(
            &mut state,
            Some(Challenge {
                id: 42,
                kind: ChallengeKind::Dialog,
                title: "Check the account information you entered and try again.".into(),
                message: String::new(),
                choices: vec!["Cancel".into(), "Retry".into()],
            }),
        );
        assert!(state.status.is_empty());
        assert_eq!(state.phase, Phase::AwaitingChallenge);
        let dialog = state.challenge.as_ref().unwrap();
        assert_eq!(dialog.id, 42);
        assert!(dialog.title.contains("密码"));
        assert_eq!(dialog.choices, ["取消", "重试"]);
        present_challenge(&mut state, None);
        assert_eq!(state.phase, Phase::Authenticating);
        assert!(state.challenge.is_none());
        assert!(state.status.contains("正在登录"));
        state.phase = Phase::SignedIn;
        present_challenge(
            &mut state,
            Some(Challenge {
                id: 43,
                kind: ChallengeKind::Dialog,
                title: "确认播放".into(),
                message: String::new(),
                choices: vec!["Continue".into(), "Cancel".into()],
            }),
        );
        assert_eq!(state.phase, Phase::SignedIn);
        assert_eq!(state.challenge.as_ref().unwrap().choices, ["继续", "取消"]);
        present_challenge(&mut state, None);
        assert!(!state.login_visible);
        assert_eq!(state.phase, Phase::SignedIn);
    }

    #[test]
    fn response_errors_distinguish_account_network_and_rate_limit() {
        let describe = |transport, text: &str| {
            message(NativeError::AuthenticationResponse {
                code: 1,
                service: 0,
                transport: Some(transport),
                message: text.into(),
            })
        };
        assert!(!describe((0, 200), "").contains("HTTP"));
        assert_eq!(describe((0, 200), "需要检查账户设置"), "需要检查账户设置");
        assert!(describe((28, 0), "").contains("超时"));
        assert!(describe((0, 429), "").contains("次数过多"));
        assert!(describe((0, 503), "").contains("暂时不可用"));
    }

    #[tokio::test]
    async fn unavailable_login_can_be_closed_and_reopened_without_accepting_credentials() {
        let runtime = AccountRuntime::spawn(&Handle::current(), None, None);
        let service = runtime.service();
        let mut state = service.subscribe();
        for _ in 0..2 {
            service.send(AccountCommand::Login).unwrap();
            let open = state.wait_for(|s| s.login_visible).await.unwrap().clone();
            assert!(!open.login_ready);
            assert!(open.status.contains("运行库"));
            service
                .send(AccountCommand::Submit {
                    username: "a@example.invalid".into(),
                    password: "fixture".into(),
                })
                .unwrap();
            service.send(AccountCommand::Cancel).unwrap();
            let closed = state.wait_for(|s| !s.login_visible).await.unwrap().clone();
            assert_eq!(closed.phase, Phase::SignedOut);
        }
        runtime.shutdown().await.unwrap();
    }
}
