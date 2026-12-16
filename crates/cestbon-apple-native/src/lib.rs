//! Optional Apple Android runtime inside the application process.
//!
//! Only the owner thread loads libraries or calls the ABI. Runtime readiness is
//! not account authorization or playback support. Libraries are never unloaded:
//! initialization and account timeouts stop admission. A timed-out media lease
//! is cancelled separately, and the owner thread remains the only ABI caller.
mod android;
pub mod auth;
mod bundle;
mod device;
pub use bundle::RuntimeBundle;
mod ffi;
mod ffi_account;
mod ffi_library_access;
mod ffi_lyrics;
mod library_access;
pub use library_access::LibraryAccess;
mod ffi_media;
mod fragment;
mod hls;
mod lyrics;
mod media;
mod network;
use auth::{AccountState, AuthInteraction};

use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

/// Fixed x86_64/glibc runtime layout. Constructing this does no I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub host_library: PathBuf,
    pub linker: PathBuf,
    pub shim: PathBuf,
    pub libraries: PathBuf,
    /// Caller-owned directory for this runtime's Android data and system roots.
    pub state: PathBuf,
}
impl RuntimeConfig {
    /// `native` is the CMake output directory; `runtime` contains `lib64`.
    pub fn from_directories(native: PathBuf, runtime: PathBuf) -> Self {
        let state = native.join("android-state");
        Self::with_state(native, runtime, state)
    }
    /// `state` receives the runtime's own Android directories and may be shared
    /// by every initialization that uses the same library directories.
    pub fn with_state(native: PathBuf, runtime: PathBuf, state: PathBuf) -> Self {
        Self {
            host_library: native.join("hybris/libhybris-common.so"),
            linker: native.join("hybris/linker/mm.so"),
            shim: native.join("android/libcestbon_apple_abi.so"),
            libraries: runtime.join("lib64"),
            state,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Initialize,
    AbiProbe,
    Account,
    Authenticate,
    AssetProbe,
    Media,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeError {
    UnsupportedPlatform,
    InvalidPath(PathBuf),
    Load {
        path: PathBuf,
        reason: String,
    },
    WrongElf(PathBuf),
    MissingSymbol(String),
    Initialization(String),
    ProbeFailed,
    InvalidCredentials,
    Authentication(i32),
    AuthenticationResponse {
        code: i32,
        service: i32,
        transport: Option<(i32, u16)>,
        message: String,
    },
    Cancelled,
    ChallengeExpired,
    TransferRequested,
    PlaybackConflict,
    StaleChallenge,
    AccountUnavailable,
    DeviceUnconfigured,
    DeviceConfiguration(i32),
    AssetProbe(i32),
    AssetTimeout,
    Media {
        stage: &'static str,
        code: i32,
    },
    MediaSource(String),
    NotInitialized,
    RestartRequired,
    Busy,
    LibraryAccessTimeout,
    Timeout(Operation),
    Unavailable,
    ThreadStart(String),
}
impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("Apple runtime requires Linux x86_64/glibc"),
            Self::InvalidPath(p) => write!(
                f,
                "native runtime requires an absolute, NUL-free path: {}",
                p.display()
            ),
            Self::Load { path, reason } => write!(f, "load {}: {reason}", path.display()),
            Self::WrongElf(p) => {
                write!(f, "expected x86_64 little-endian ELF DSO: {}", p.display())
            }
            Self::MissingSymbol(s) => write!(f, "missing native symbol: {s}"),
            Self::Initialization(s) => write!(f, "native initialization: {s}"),
            Self::InvalidCredentials => f.write_str("invalid account input"),
            Self::Authentication(code) => write!(f, "native authentication failed ({code})"),
            Self::AuthenticationResponse {
                code,
                service,
                transport,
                message,
            } => {
                write!(f, "Apple 原生认证未完成（认证 {code}，服务 {service}")?;
                if let Some((curl, http)) = transport {
                    write!(f, "，传输 {curl}，HTTP {http}")?;
                }
                write!(f, "）")?;
                if !message.is_empty() {
                    write!(f, "。{message}")?;
                }
                Ok(())
            }
            Self::Cancelled => f.write_str("authentication cancelled"),
            Self::TransferRequested => f.write_str("已请求在此设备播放"),
            Self::PlaybackConflict => f.write_str("Apple Music 暂未释放播放会话，请稍后再试。"),
            Self::ChallengeExpired => f.write_str("authentication challenge timed out"),
            Self::StaleChallenge => f.write_str("authentication challenge expired"),
            Self::AccountUnavailable => f.write_str("native account ABI is unavailable"),
            Self::DeviceUnconfigured => {
                f.write_str("native account runtime has no configured device identity")
            }
            Self::DeviceConfiguration(code) => write!(f, "Apple 原生设备身份初始化失败（{code}）"),
            Self::AssetTimeout => f.write_str("曲目资产请求超时"),
            Self::AssetProbe(code) => write!(f, "Apple 原生曲目授权检查失败（{code}）"),
            Self::Media { stage, code } => write!(f, "{stage}失败（{code}）"),
            Self::MediaSource(reason) => f.write_str(reason),
            Self::ProbeFailed => f.write_str("native ABI probe failed"),
            Self::NotInitialized => f.write_str("native runtime is not initialized"),
            Self::RestartRequired => {
                f.write_str("native runtime configuration changed; restart required")
            }
            Self::Busy => f.write_str("native runtime is busy"),
            Self::LibraryAccessTimeout => f.write_str("Apple 资料库授权请求超时"),
            Self::Timeout(Operation::Media) => f.write_str("当前歌曲的原生播放请求超时"),
            Self::Timeout(op) => write!(f, "native {op:?} timed out; restart required"),
            Self::Unavailable => f.write_str("native runtime is unavailable"),
            Self::ThreadStart(s) => write!(f, "cannot start native owner thread: {s}"),
        }
    }
}
impl std::error::Error for NativeError {}

/// Each capability requires its own evidence, not merely successful dlopen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeCapabilities {
    pub abi_loaded: bool,
    pub account: bool,
    pub playback: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Dormant,
    Initializing,
    Ready,
    Failed,
    Unavailable,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub phase: Phase,
    pub capabilities: RuntimeCapabilities,
    pub error: Option<NativeError>,
}
/// Result of the explicitly requested, offline ABI diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbiProbe {
    pub process_id: u32,
    pub string_roundtrip: bool,
    pub http_header_roundtrip: bool,
    pub exception_contained: bool,
}

/// 原生会话的目录曲目授权结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetProbe {
    pub has_asset: bool,
    pub service_status: i32,
    pub has_protection: bool,
    pub protection_protocol: Option<String>,
}

trait Backend {
    fn library_access(&mut self, command: library_access::AccessCommand) {
        command.fail(NativeError::AccountUnavailable);
    }
    fn lyrics(&mut self, command: lyrics::LyricsCommand) {
        command.fail(NativeError::AccountUnavailable);
    }
    fn media(&mut self, command: media::MediaCommand) {
        command.fail(NativeError::AccountUnavailable);
    }
    fn probe(&mut self) -> Result<AbiProbe, NativeError>;
    fn can_authenticate(&self) -> bool {
        false
    }
    fn check_account(&self) -> Result<(), NativeError> {
        Err(NativeError::AccountUnavailable)
    }
    fn prepare_account(&mut self, _: &std::path::Path) -> Result<(), NativeError> {
        Err(NativeError::AccountUnavailable)
    }
    fn open_account(&mut self, _: &std::path::Path) -> Result<AccountState, NativeError> {
        Err(NativeError::AccountUnavailable)
    }
    fn authenticate(&mut self, _: Arc<AuthInteraction>) -> Result<AccountState, NativeError> {
        Err(NativeError::AccountUnavailable)
    }
    fn close_account(&mut self) -> Result<(), NativeError> {
        Ok(())
    }
    fn probe_asset(&mut self, _: u64) -> Result<AssetProbe, NativeError> {
        Err(NativeError::AccountUnavailable)
    }
}
type Loader = Box<dyn FnOnce(&RuntimeConfig) -> Result<Box<dyn Backend>, NativeError> + Send>;
enum Command {
    LibraryAccess(library_access::AccessCommand),
    Lyrics(lyrics::LyricsCommand),
    Media(media::MediaCommand),
    CheckAccount(oneshot::Sender<Result<(), NativeError>>),
    PrepareAccount(PathBuf, oneshot::Sender<Result<(), NativeError>>),
    OpenAccount(PathBuf, oneshot::Sender<Result<AccountState, NativeError>>),
    Authenticate(
        Arc<AuthInteraction>,
        oneshot::Sender<Result<AccountState, NativeError>>,
    ),
    CloseAccount(oneshot::Sender<Result<(), NativeError>>),
    ProbeAsset(u64, oneshot::Sender<Result<AssetProbe, NativeError>>),
    Initialize(
        RuntimeConfig,
        oneshot::Sender<Result<RuntimeCapabilities, NativeError>>,
    ),
    Probe(oneshot::Sender<Result<AbiProbe, NativeError>>),
}
struct Inner {
    commands: mpsc::SyncSender<Command>,
    state: watch::Sender<RuntimeSnapshot>,
    timeout: Duration,
    library_access: Arc<tokio::sync::Mutex<()>>,
    library_access_cache: Mutex<library_access::AccessCache>,
}
/// Cloneable access to the process's one native owner thread. No FFI values cross it.
#[derive(Clone)]
pub struct NativeRuntime(Arc<Inner>);
static RUNTIME: Mutex<Option<NativeRuntime>> = Mutex::new(None);

impl NativeRuntime {
    /// Disable process memory dumps before account input or session files are opened.
    pub fn protect_account_memory() -> Result<(), NativeError> {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: PR_SET_DUMPABLE takes integer arguments and no pointers.
            let zero: libc::c_ulong = 0;
            if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, zero, zero, zero, zero) } == 0 {
                Ok(())
            } else {
                Err(NativeError::Initialization(
                    std::io::Error::last_os_error().to_string(),
                ))
            }
        }
        #[cfg(not(target_os = "linux"))]
        Err(NativeError::UnsupportedPlatform)
    }
    /// Obtain the application's single runtime. Starts an idle thread, not libraries.
    pub fn shared() -> Result<Self, NativeError> {
        let mut global = RUNTIME.lock().map_err(|_| NativeError::Unavailable)?;
        if let Some(runtime) = global.as_ref() {
            return Ok(runtime.clone());
        }
        let runtime = Self::spawn(Box::new(ffi::load), Duration::from_secs(15))?;
        *global = Some(runtime.clone());
        Ok(runtime)
    }
    fn spawn(loader: Loader, timeout: Duration) -> Result<Self, NativeError> {
        let (commands, receiver) = mpsc::sync_channel(8);
        let (state, _) = watch::channel(RuntimeSnapshot::default());
        let publish = state.clone();
        std::thread::Builder::new()
            .name("cestbon-apple-native".into())
            .spawn(move || run(receiver, publish, loader))
            .map_err(|e| NativeError::ThreadStart(e.to_string()))?;
        Ok(Self(Arc::new(Inner {
            commands,
            state,
            timeout,
            library_access: Arc::new(tokio::sync::Mutex::new(())),
            library_access_cache: Mutex::new(library_access::AccessCache::default()),
        })))
    }
    pub fn subscribe(&self) -> watch::Receiver<RuntimeSnapshot> {
        self.0.state.subscribe()
    }
    /// Initialize once. Repeating the same config returns the existing capabilities.
    pub async fn initialize(
        &self,
        config: RuntimeConfig,
    ) -> Result<RuntimeCapabilities, NativeError> {
        let (send, receive) = oneshot::channel();
        self.submit(Command::Initialize(config, send))?;
        self.wait(receive, Operation::Initialize).await
    }
    /// Execute the fixed self-owned string/HTTP/exception diagnostic, without login.
    pub async fn probe(&self) -> Result<AbiProbe, NativeError> {
        let (send, receive) = oneshot::channel();
        self.submit(Command::Probe(send))?;
        self.wait(receive, Operation::AbiProbe).await
    }
    /// 在接收凭据前检查原生认证条件。
    pub async fn check_account(&self) -> Result<(), NativeError> {
        let (send, receive) = oneshot::channel();
        self.submit(Command::CheckAccount(send))?;
        self.wait(receive, Operation::Account).await
    }
    /// 在专属线程为登录及恢复初始化设备身份，标识与账号状态分开保存。
    pub async fn prepare_account(&self, identity_path: PathBuf) -> Result<(), NativeError> {
        let (send, receive) = oneshot::channel();
        self.submit(Command::PrepareAccount(identity_path, send))?;
        self.wait(receive, Operation::Account).await
    }
    pub async fn open_account(&self, directory: PathBuf) -> Result<AccountState, NativeError> {
        Self::protect_account_memory()?;
        self.reset_library_access();
        let (tx, rx) = oneshot::channel();
        self.submit(Command::OpenAccount(directory, tx))?;
        self.wait(rx, Operation::Account).await
    }
    pub async fn close_account(&self) -> Result<(), NativeError> {
        self.reset_library_access();
        let (tx, rx) = oneshot::channel();
        self.submit(Command::CloseAccount(tx))?;
        self.wait(rx, Operation::Account).await
    }
    /// 使用已打开的原生账号和单一曲目 ID 检查媒体授权。
    pub async fn probe_asset(&self, song: u64) -> Result<AssetProbe, NativeError> {
        let (send, receive) = oneshot::channel();
        self.submit(Command::ProbeAsset(song, send))?;
        self.wait(receive, Operation::AssetProbe).await
    }
    pub async fn authenticate(
        &self,
        interaction: Arc<AuthInteraction>,
    ) -> Result<AccountState, NativeError> {
        self.reset_library_access();
        let (tx, mut rx) = oneshot::channel();
        let mut events = interaction.subscribe();
        let mut transfers = interaction.transfers.subscribe();
        self.submit(Command::Authenticate(interaction.clone(), tx))?;
        loop {
            // One login can make several consecutive requests. The watchdog covers
            // a stalled call, not the sum of healthy transfers or user input time.
            let waiting = events.borrow_and_update().is_some();
            let timeout = if waiting {
                auth::CHALLENGE_TIMEOUT + Duration::from_secs(5)
            } else {
                Duration::from_secs(35)
            };
            tokio::select! {
                result=&mut rx=>return result.map_err(|_|NativeError::Unavailable)?,
                changed=events.changed()=>{if changed.is_err(){return Err(NativeError::Unavailable);}},
                _=transfers.changed(), if !waiting=>{},
                _=tokio::time::sleep(timeout)=>{
                    interaction.cancel(); let error=NativeError::Timeout(Operation::Authenticate);
                    disable(&self.0.state,error.clone()); return Err(error);
                }
            }
        }
    }
    fn submit(&self, command: Command) -> Result<(), NativeError> {
        if self.0.state.borrow().phase == Phase::Unavailable {
            return Err(self
                .0
                .state
                .borrow()
                .error
                .clone()
                .unwrap_or(NativeError::Unavailable));
        }
        self.0.commands.try_send(command).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => NativeError::Busy,
            mpsc::TrySendError::Disconnected(_) => NativeError::Unavailable,
        })
    }
    async fn wait<T>(
        &self,
        receive: oneshot::Receiver<Result<T, NativeError>>,
        op: Operation,
    ) -> Result<T, NativeError> {
        let timeout = if matches!(op, Operation::AssetProbe | Operation::Media) {
            Duration::from_secs(65)
        } else {
            self.0.timeout
        };
        match tokio::time::timeout(timeout, receive).await {
            Ok(Ok(value)) => value,
            Ok(Err(_)) => {
                disable(&self.0.state, NativeError::Unavailable);
                Err(NativeError::Unavailable)
            }
            Err(_) => {
                let error = NativeError::Timeout(op);
                disable(&self.0.state, error.clone());
                Err(error)
            }
        }
    }
}
fn disable(state: &watch::Sender<RuntimeSnapshot>, error: NativeError) {
    state.send_modify(|s| {
        if s.phase != Phase::Unavailable {
            *s = RuntimeSnapshot {
                phase: Phase::Unavailable,
                error: Some(error),
                ..Default::default()
            };
        }
    });
}
fn publish(state: &watch::Sender<RuntimeSnapshot>, next: RuntimeSnapshot) {
    state.send_if_modified(|s| {
        if s.phase == Phase::Unavailable {
            return false;
        }
        *s = next;
        true
    });
}
fn run(receiver: mpsc::Receiver<Command>, state: watch::Sender<RuntimeSnapshot>, loader: Loader) {
    let mut loader = Some(loader);
    let mut configured = None;
    let mut backend: Option<Box<dyn Backend>> = None;
    for command in receiver {
        match command {
            Command::LibraryAccess(command) => {
                if state.borrow().phase == Phase::Ready {
                    if let Some(backend) = &mut backend {
                        backend.library_access(command);
                    } else {
                        command.fail(NativeError::NotInitialized);
                    }
                } else {
                    command.fail(NativeError::Unavailable);
                }
            }
            Command::Lyrics(command) => {
                if state.borrow().phase == Phase::Ready {
                    if let Some(backend) = &mut backend {
                        backend.lyrics(command);
                    } else {
                        command.fail(NativeError::NotInitialized);
                    }
                } else {
                    command.fail(NativeError::Unavailable);
                }
            }
            Command::Media(command) => {
                if command.abandoned() {
                    continue;
                }
                if state.borrow().phase == Phase::Ready {
                    if let Some(b) = backend.as_mut() {
                        b.media(command);
                    } else {
                        command.fail(NativeError::NotInitialized);
                    }
                } else {
                    command.fail(NativeError::Unavailable);
                }
            }
            Command::ProbeAsset(song, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::NotInitialized)
                } else {
                    backend
                        .as_mut()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.probe_asset(song))
                };
                let _ = reply.send(result);
            }
            Command::CheckAccount(reply) => {
                if reply.is_closed() {
                    continue;
                }
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::NotInitialized)
                } else {
                    backend
                        .as_ref()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.check_account())
                };
                let _ = reply.send(result);
            }
            Command::PrepareAccount(path, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::NotInitialized)
                } else {
                    backend
                        .as_mut()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.prepare_account(&path))
                };
                let _ = reply.send(result);
            }
            Command::OpenAccount(path, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::NotInitialized)
                } else {
                    backend
                        .as_mut()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.open_account(&path))
                };
                let _ = reply.send(result);
            }
            Command::Authenticate(interaction, reply) => {
                if reply.is_closed() {
                    continue;
                }
                if interaction.is_cancelled() {
                    let _ = reply.send(Err(NativeError::Cancelled));
                    continue;
                }
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::NotInitialized)
                } else {
                    backend
                        .as_mut()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.authenticate(interaction))
                };
                let _ = reply.send(result);
            }
            Command::CloseAccount(reply) => {
                let result = if state.borrow().phase != Phase::Ready {
                    Err(NativeError::Unavailable)
                } else {
                    backend
                        .as_mut()
                        .ok_or(NativeError::NotInitialized)
                        .and_then(|b| b.close_account())
                };
                let _ = reply.send(result);
            }
            Command::Initialize(config, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let snapshot = state.borrow().clone();
                let result = if snapshot.phase == Phase::Unavailable {
                    Err(snapshot.error.unwrap_or(NativeError::Unavailable))
                } else if let Some(previous) = &configured {
                    if previous != &config {
                        Err(NativeError::RestartRequired)
                    } else if backend.is_some() {
                        Ok(snapshot.capabilities)
                    } else {
                        Err(snapshot.error.unwrap_or(NativeError::Unavailable))
                    }
                } else if let Some(load) = loader.take() {
                    configured = Some(config.clone());
                    publish(
                        &state,
                        RuntimeSnapshot {
                            phase: Phase::Initializing,
                            ..Default::default()
                        },
                    );
                    match load(&config) {
                        Ok(loaded) => {
                            let capabilities = RuntimeCapabilities {
                                abi_loaded: true,
                                account: loaded.can_authenticate(),
                                ..Default::default()
                            };
                            backend = Some(loaded);
                            publish(
                                &state,
                                RuntimeSnapshot {
                                    phase: Phase::Ready,
                                    capabilities,
                                    error: None,
                                },
                            );
                            if state.borrow().phase == Phase::Unavailable {
                                Err(NativeError::Unavailable)
                            } else {
                                Ok(capabilities)
                            }
                        }
                        Err(error) => {
                            publish(
                                &state,
                                RuntimeSnapshot {
                                    phase: Phase::Failed,
                                    error: Some(error.clone()),
                                    ..Default::default()
                                },
                            );
                            Err(error)
                        }
                    }
                } else {
                    Err(NativeError::Unavailable)
                };
                let _ = reply.send(result);
            }
            Command::Probe(reply) => {
                if reply.is_closed() {
                    continue;
                }
                let snapshot = state.borrow().clone();
                let result =
                    if snapshot.phase == Phase::Unavailable || snapshot.phase == Phase::Failed {
                        Err(snapshot.error.unwrap_or(NativeError::Unavailable))
                    } else if let Some(native) = backend.as_mut() {
                        let result = native.probe();
                        if let Err(error) = &result {
                            disable(&state, error.clone());
                        }
                        result
                    } else {
                        Err(NativeError::NotInitialized)
                    };
                let _ = reply.send(result);
            }
        }
    }
}

#[cfg(test)]
mod tests;
