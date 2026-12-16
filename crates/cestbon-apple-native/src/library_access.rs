//! 当前已授权账号的异步原生资料库授权请求。
use crate::{Command, NativeError, NativeRuntime};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

pub(crate) enum AccessCommand {
    Start(String, u64, oneshot::Sender<Result<u64, NativeError>>),
    Poll(u64, oneshot::Sender<Result<Option<String>, NativeError>>),
    Close(u64, Option<oneshot::Sender<Result<(), NativeError>>>),
}
impl AccessCommand {
    pub(crate) fn fail(self, error: NativeError) {
        match self {
            Self::Start(_, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Poll(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Close(_, reply) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error));
                }
            }
        }
    }
}
struct Request {
    runtime: NativeRuntime,
    id: Option<u64>,
    lease: Arc<tokio::sync::OwnedMutexGuard<()>>,
}
struct Starting {
    runtime: NativeRuntime,
    response: Option<oneshot::Receiver<Result<u64, NativeError>>>,
    lease: Arc<tokio::sync::OwnedMutexGuard<()>>,
}
impl Starting {
    async fn receive(&mut self) -> Result<u64, NativeError> {
        let result = self.response.as_mut().expect("pending start").await;
        self.response = None;
        result.map_err(|_| NativeError::Unavailable)?
    }
}
impl Drop for Starting {
    fn drop(&mut self) {
        let Some(response) = self.response.take() else {
            return;
        };
        let commands = self.runtime.0.commands.clone();
        let lease = self.lease.clone();
        tokio::spawn(async move {
            let lease = lease;
            if let Ok(Ok(id)) = response.await {
                let _ = tokio::task::spawn_blocking(move || {
                    let _lease = lease;
                    let _ = commands.send(Command::LibraryAccess(AccessCommand::Close(id, None)));
                })
                .await;
            }
        });
    }
}
impl Request {
    async fn close(&mut self) -> Result<(), NativeError> {
        let (send, receive) = oneshot::channel();
        let Some(id) = self.id else {
            return Ok(());
        };
        self.runtime
            .submit(Command::LibraryAccess(AccessCommand::Close(id, Some(send))))?;
        self.id = None;
        receive.await.map_err(|_| NativeError::Unavailable)?
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        let commands = self.runtime.0.commands.clone();
        let Some(id) = self.id.take() else { return };
        let lease = self.lease.clone();
        tokio::runtime::Handle::current().spawn_blocking(move || {
            let _lease = lease;
            let _ = commands.send(Command::LibraryAccess(AccessCommand::Close(id, None)));
        });
    }
}
/// 原生账号授权产生的 API 与用户凭据，只用于当前进程的个人资料库请求。
#[derive(Clone, PartialEq, Eq)]
pub struct LibraryAccess {
    pub application_token: String,
    pub music_user_token: String,
}
const ACCESS_LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct AccessCache {
    generation: u64,
    value: Option<CachedAccess>,
}
struct CachedAccess {
    access: LibraryAccess,
    expires: Instant,
}
fn token_expiration(token: &str) -> Option<u64> {
    let payload = token.split('.').nth(1)?;
    let payload = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<serde_json::Value>(&payload)
        .ok()?
        .get("exp")?
        .as_u64()
}
fn access_lifetime(access: &LibraryAccess, now: SystemTime) -> Duration {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    [&access.application_token, &access.music_user_token]
        .into_iter()
        .filter_map(|token| token_expiration(token))
        .map(|expires| Duration::from_secs(expires.saturating_sub(now.saturating_add(30))))
        .fold(ACCESS_LIFETIME, Duration::min)
}

impl NativeRuntime {
    pub(super) fn reset_library_access(&self) {
        let mut cache = self.0.library_access_cache.lock().unwrap();
        cache.generation = cache.generation.wrapping_add(1);
        cache.value = None;
    }
    /// Discards only the rejected credential pair; an older request cannot evict newer authorization.
    pub fn invalidate_library_access(&self, rejected: &LibraryAccess) {
        let mut cache = self.0.library_access_cache.lock().unwrap();
        if cache
            .value
            .as_ref()
            .is_some_and(|cached| &cached.access == rejected)
        {
            cache.value = None;
        }
    }
    /// 共享当前会话的内存授权，过期后合并并发刷新。
    pub async fn library_access(&self) -> Result<LibraryAccess, NativeError> {
        match self.read_library_access().await {
            Err(NativeError::LibraryAccessTimeout) => self.read_library_access().await,
            result => result,
        }
    }
    async fn read_library_access(&self) -> Result<LibraryAccess, NativeError> {
        let lease = Arc::new(self.0.library_access.clone().lock_owned().await);
        if self.0.state.borrow().phase != crate::Phase::Ready {
            return Err(NativeError::Unavailable);
        }
        let generation = {
            let cache = self.0.library_access_cache.lock().unwrap();
            if let Some(cached) = &cache.value
                && cached.expires > Instant::now()
            {
                return Ok(cached.access.clone());
            }
            cache.generation
        };
        let response = self
            .access_request(String::new(), lease.clone())
            .await
            .map_err(|error| match error {
                NativeError::LibraryAccessTimeout => error,
                error => NativeError::MediaSource(format!("原生应用凭据申请失败（{error}）")),
            })?;
        let response: serde_json::Value = serde_json::from_str(&response)
            .map_err(|_| NativeError::MediaSource("原生应用凭据响应无效".into()))?;
        let assertion = response
            .get("token")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| NativeError::MediaSource("原生应用凭据缺失".into()))?;
        let application_token = assertion.to_owned();
        let response = self
            .access_request(application_token.clone(), lease.clone())
            .await?;
        let response: serde_json::Value = serde_json::from_str(&response)
            .map_err(|_| NativeError::MediaSource("原生用户授权响应无效".into()))?;
        let music_user_token = response
            .get("music_token")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| NativeError::MediaSource("原生用户授权响应缺少凭据".into()))?
            .to_owned();
        let access = LibraryAccess {
            application_token,
            music_user_token,
        };
        let lifetime = access_lifetime(&access, SystemTime::now());
        let mut cache = self.0.library_access_cache.lock().unwrap();
        if cache.generation == generation && !lifetime.is_zero() {
            cache.value = Some(CachedAccess {
                access: access.clone(),
                expires: Instant::now() + lifetime,
            });
        }
        Ok(access)
    }
    async fn access_request(
        &self,
        assertion: String,
        lease: Arc<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<String, NativeError> {
        let accepted = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| NativeError::Unavailable)?
            .as_millis() as u64;
        let mut closing = false;
        let run = async {
            let (send, receive) = oneshot::channel();
            self.submit(Command::LibraryAccess(AccessCommand::Start(
                assertion, accepted, send,
            )))?;
            let mut starting = Starting {
                runtime: self.clone(),
                response: Some(receive),
                lease: lease.clone(),
            };
            let id = starting.receive().await?;
            let mut request = Request {
                runtime: self.clone(),
                id: Some(id),
                lease,
            };
            loop {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let (send, receive) = oneshot::channel();
                match self.submit(Command::LibraryAccess(AccessCommand::Poll(id, send))) {
                    Err(NativeError::Busy) => continue,
                    other => other?,
                }
                if let Some(text) = receive.await.map_err(|_| NativeError::Unavailable)?? {
                    closing = true;
                    request.close().await?;
                    return Ok(text);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(35), run)
            .await
            .map_err(|_| {
                if closing {
                    NativeError::MediaSource("Apple 资料库授权请求释放超时".into())
                } else {
                    NativeError::LibraryAccessTimeout
                }
            })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AbiProbe, Backend, RuntimeConfig};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Counts {
        starts: AtomicUsize,
        closes: AtomicUsize,
        maximum: AtomicUsize,
    }
    #[derive(Clone, Copy)]
    enum Failure {
        None,
        TimeoutOnce,
        TimeoutAlways,
        Denied,
        Close,
    }
    struct AccessBackend {
        counts: Arc<Counts>,
        active: Option<(u64, bool)>,
        hold_first: bool,
        delay_first_start: bool,
        failure: Failure,
        account_open: bool,
    }
    impl Backend for AccessBackend {
        fn probe(&mut self) -> Result<AbiProbe, NativeError> {
            Err(NativeError::ProbeFailed)
        }
        fn open_account(
            &mut self,
            _: &std::path::Path,
        ) -> Result<crate::auth::AccountState, NativeError> {
            self.account_open = true;
            Ok(crate::auth::AccountState {
                has_account: true,
                ..Default::default()
            })
        }
        fn authenticate(
            &mut self,
            _: Arc<crate::auth::AuthInteraction>,
        ) -> Result<crate::auth::AccountState, NativeError> {
            self.account_open = true;
            Ok(crate::auth::AccountState {
                has_account: true,
                ..Default::default()
            })
        }
        fn close_account(&mut self) -> Result<(), NativeError> {
            self.account_open = false;
            Ok(())
        }
        fn library_access(&mut self, command: AccessCommand) {
            if !self.account_open {
                command.fail(NativeError::AccountUnavailable);
                return;
            }
            match command {
                AccessCommand::Start(assertion, _, reply) => {
                    if self.active.is_some() {
                        let _ = reply.send(Err(NativeError::Busy));
                        return;
                    }
                    let id = self.counts.starts.fetch_add(1, Ordering::SeqCst) as u64 + 1;
                    let failure = match self.failure {
                        Failure::TimeoutOnce if id == 1 => Some(NativeError::LibraryAccessTimeout),
                        Failure::TimeoutAlways => Some(NativeError::LibraryAccessTimeout),
                        Failure::Denied => Some(NativeError::MediaSource(
                            "Apple 资料库授权请求失败（403）".into(),
                        )),
                        _ => None,
                    };
                    if let Some(error) = failure {
                        let _ = reply.send(Err(error));
                        return;
                    }
                    self.active = Some((id, assertion.is_empty()));
                    self.counts.maximum.fetch_max(1, Ordering::SeqCst);
                    if id == 1 && self.delay_first_start {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    let _ = reply.send(Ok(id));
                }
                AccessCommand::Poll(id, reply) => {
                    assert_eq!(self.active.as_ref().map(|active| active.0), Some(id));
                    let response = if id == 1 && self.hold_first {
                        None
                    } else if self.active.unwrap().1 {
                        Some(format!(r#"{{"token":"application-fixture-{id}"}}"#))
                    } else {
                        Some(format!(r#"{{"music_token":"user-fixture-{id}"}}"#))
                    };
                    let _ = reply.send(Ok(response));
                }
                AccessCommand::Close(id, reply) => {
                    assert_eq!(self.active.as_ref().map(|active| active.0), Some(id));
                    std::thread::sleep(Duration::from_millis(15));
                    self.active = None;
                    self.counts.closes.fetch_add(1, Ordering::SeqCst);
                    if let Some(reply) = reply {
                        let result = if matches!(self.failure, Failure::Close) {
                            Err(NativeError::MediaSource(
                                "Apple 资料库授权请求释放失败".into(),
                            ))
                        } else {
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                }
            }
        }
    }

    async fn runtime(
        hold_first: bool,
        delay_first_start: bool,
        failure: Failure,
    ) -> (NativeRuntime, Arc<Counts>) {
        let counts = Arc::new(Counts::default());
        let observed = counts.clone();
        let runtime = NativeRuntime::spawn(
            Box::new(move |_| {
                Ok(Box::new(AccessBackend {
                    counts: observed,
                    active: None,
                    hold_first,
                    delay_first_start,
                    failure,
                    account_open: true,
                }))
            }),
            Duration::from_secs(2),
        )
        .unwrap();
        runtime
            .initialize(RuntimeConfig::from_directories(
                "/native".into(),
                "/runtime".into(),
            ))
            .await
            .unwrap();
        (runtime, counts)
    }

    #[tokio::test]
    async fn simultaneous_library_and_personal_requests_wait_for_each_native_handle_to_close() {
        let (runtime, counts) = runtime(false, false, Failure::None).await;
        let mut jobs = tokio::task::JoinSet::new();
        for _ in 0..6 {
            let runtime = runtime.clone();
            jobs.spawn(async move { runtime.library_access().await });
        }
        while let Some(result) = jobs.join_next().await {
            assert!(
                result.unwrap().is_ok(),
                "concurrent account reads must not return Busy"
            );
        }
        assert_eq!(counts.starts.load(Ordering::SeqCst), 2);
        assert_eq!(counts.closes.load(Ordering::SeqCst), 2);
        assert!(runtime.library_access().await.is_ok());
        assert_eq!(counts.starts.load(Ordering::SeqCst), 2);
        assert_eq!(counts.maximum.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cache_lifetime_uses_the_earliest_token_expiry_with_a_bounded_fallback() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let jwt = |expires| {
            format!(
                "header.{}.signature",
                URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{expires}}}"#))
            )
        };
        let mut access = LibraryAccess {
            application_token: "opaque-app".into(),
            music_user_token: "opaque-user".into(),
        };
        assert_eq!(access_lifetime(&access, now), ACCESS_LIFETIME);
        access.application_token = jwt(1_090);
        assert_eq!(access_lifetime(&access, now), Duration::from_secs(60));
        access.music_user_token = jwt(1_050);
        assert_eq!(access_lifetime(&access, now), Duration::from_secs(20));
        access.music_user_token = jwt(1_005);
        assert_eq!(access_lifetime(&access, now), Duration::ZERO);
    }

    #[tokio::test]
    async fn expired_authorization_is_refreshed_and_rejected_old_values_do_not_evict_new_values() {
        let (runtime, counts) = runtime(false, false, Failure::None).await;
        let first = runtime.library_access().await.unwrap();
        runtime
            .0
            .library_access_cache
            .lock()
            .unwrap()
            .value
            .as_mut()
            .unwrap()
            .expires = Instant::now();
        let second = runtime.library_access().await.unwrap();
        assert!(first != second);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 4);
        runtime.invalidate_library_access(&first);
        assert!(runtime.library_access().await.unwrap() == second);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 4);
        runtime.invalidate_library_access(&second);
        assert!(runtime.library_access().await.unwrap() != second);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn closing_opening_and_authenticating_an_account_discard_cached_authorization() {
        let (runtime, counts) = runtime(false, false, Failure::None).await;
        let first = runtime.library_access().await.unwrap();
        runtime.close_account().await.unwrap();
        assert!(runtime.library_access().await.is_err());
        runtime.open_account("/account".into()).await.unwrap();
        let second = runtime.library_access().await.unwrap();
        assert!(second != first);
        let interaction =
            crate::auth::AuthInteraction::new("fixture@example.test".into(), "fixture".into())
                .unwrap();
        runtime.authenticate(interaction).await.unwrap();
        assert!(runtime.library_access().await.unwrap() != second);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn an_inflight_result_cannot_repopulate_an_invalidated_account_cache() {
        let (runtime, counts) = runtime(false, true, Failure::None).await;
        let client = runtime.clone();
        let pending = tokio::spawn(async move { client.library_access().await });
        while counts.starts.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        runtime.reset_library_access();
        assert!(pending.await.unwrap().is_ok());
        assert!(runtime.library_access().await.is_ok());
        assert_eq!(counts.starts.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn transient_authorization_timeout_is_retried_once() {
        let (runtime, counts) = runtime(false, false, Failure::TimeoutOnce).await;
        assert!(runtime.library_access().await.is_ok());
        assert_eq!(counts.starts.load(Ordering::SeqCst), 3);
        assert_eq!(counts.closes.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn timeout_retry_is_bounded_and_denials_or_release_failures_are_not_retried() {
        for (failure, expected_starts, expected_closes) in [
            (Failure::TimeoutAlways, 2, 0),
            (Failure::Denied, 1, 0),
            (Failure::Close, 1, 1),
        ] {
            let (runtime, counts) = runtime(false, false, failure).await;
            assert!(runtime.library_access().await.is_err());
            assert_eq!(counts.starts.load(Ordering::SeqCst), expected_starts);
            assert_eq!(counts.closes.load(Ordering::SeqCst), expected_closes);
        }
    }

    #[tokio::test]
    async fn cancelled_authorization_releases_its_handle_before_the_next_reader() {
        for delay_start in [false, true] {
            let (runtime, counts) = runtime(true, delay_start, Failure::None).await;
            let first = runtime.clone();
            let job = tokio::spawn(async move { first.library_access().await });
            tokio::time::timeout(Duration::from_secs(2), async {
                while counts.starts.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                if !delay_start {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            job.abort();
            let _ = job.await;
            assert!(runtime.library_access().await.is_ok());
            assert_eq!(counts.starts.load(Ordering::SeqCst), 3);
            assert_eq!(counts.closes.load(Ordering::SeqCst), 3);
        }
    }
}
