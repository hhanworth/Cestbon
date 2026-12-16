use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::{TokenError, WebPlayerJwt, select_web_player_jwt};

/// Maximum time allowed for a single shared source fetch.
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(15);
const FAILURE_COOLDOWN: Duration = Duration::from_secs(1);

/// A bounded source of JavaScript bundle text, independent of UI and playback.
///
/// Implementations must bound transport reads, validate their source, and map
/// failures to credential-safe errors. This crate supplies no live Apple scraper.
pub trait BundleSource: Send + Sync + 'static {
    /// Fetches one bundle; dropping this future must release its request resources.
    fn fetch_bundle(&self) -> impl Future<Output = Result<String, TokenError>> + Send;
}

/// Unix time used for JWT lifetime decisions, injectable for deterministic tests.
pub trait Clock: Send + Sync + 'static {
    /// Returns seconds since the Unix epoch without I/O or blocking work.
    fn unix_seconds(&self) -> Result<u64, TokenError>;
}

/// A wall clock backed by the operating system.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_seconds(&self) -> Result<u64, TokenError> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .map_err(|_| TokenError::ClockUnavailable)
    }
}

type Refresh = Shared<BoxFuture<'static, Result<(WebPlayerJwt, bool), TokenError>>>;

struct Flight {
    result: Refresh,
}

struct Failure {
    error: TokenError,
    finished: Instant,
    delay: Duration,
}

impl Failure {
    fn new(error: TokenError) -> Self {
        let delay = match &error {
            TokenError::HttpStatus {
                status: 429,
                retry_after: Some(delay),
            } => (*delay).max(FAILURE_COOLDOWN),
            _ => FAILURE_COOLDOWN,
        };
        Self {
            error,
            finished: Instant::now(),
            delay,
        }
    }

    fn is_cooling_down(&self) -> bool {
        self.finished.elapsed() < self.delay
    }
}

#[derive(Default)]
struct State {
    cached: Option<WebPlayerJwt>,
    flight: Option<Arc<Flight>>,
    failure: Option<Failure>,
    disk_checked: bool,
}

struct Inner<S, C> {
    source: Arc<S>,
    clock: Arc<C>,
    state: Mutex<State>,
    cache: Option<crate::cache::DiskCache>,
}

/// A cloneable handle to one web-player cache and refresh coordinator.
///
/// Clones share both successful and failed refreshes. No detached task is spawned:
/// cancelling one waiter does not cancel other waiters, and dropping all handles
/// and callers releases the pending source future. A subsequent caller can resume
/// a refresh whose previous waiter was cancelled, under the same deadline.
///
/// Tokens are kept only in memory. Errors have a short shared cooldown; a source
/// 429 uses at least its Retry-After delay. The manager never loops on a failed fetch.
pub struct WebPlayerTokenManager<S, C = SystemClock> {
    inner: Arc<Inner<S, C>>,
}

impl<S, C> Clone for WebPlayerTokenManager<S, C> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S: BundleSource> WebPlayerTokenManager<S> {
    /// Creates an independent manager using the system clock.
    pub fn new(source: S) -> Self {
        Self::with_clock(source, SystemClock)
    }
}

impl<S: BundleSource, C: Clock> WebPlayerTokenManager<S, C> {
    /// Creates an independent manager with an explicit clock.
    pub fn with_clock(source: S, clock: C) -> Self {
        Self {
            inner: Arc::new(Inner {
                source: Arc::new(source),
                clock: Arc::new(clock),
                state: Mutex::new(State::default()),
                cache: None,
            }),
        }
    }

    /// Creates a manager with an explicit clock and a private disk cache.
    /// Cache errors are logged without contents and do not disable network refresh.
    pub fn with_clock_and_cache(source: S, clock: C, path: std::path::PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                source: Arc::new(source),
                clock: Arc::new(clock),
                state: Mutex::new(State::default()),
                cache: Some(crate::cache::DiskCache(path)),
            }),
        }
    }

    /// Clear memory and the dedicated cache file, without touching an account.
    /// Results of already-running reads cannot refill this cache after clearing.
    pub async fn clear_cache(&self) -> Result<(), TokenError> {
        let mut state = self.inner.state.lock().await;
        *state = State {
            disk_checked: true,
            ..State::default()
        };
        if let Some(cache) = &self.inner.cache {
            cache.remove(None).await?;
        }
        Ok(())
    }
    /// Returns a usable in-memory token or awaits one shared refresh.
    pub async fn web_player_jwt(&self) -> Result<WebPlayerJwt, TokenError> {
        self.acquire(None).await
    }

    /// Executes an idempotent/read-only request with at most one retry on HTTP 401.
    ///
    /// The callback must not retain or log credentials. Only the rejected lease
    /// is invalidated, so a late 401 cannot evict a newer token. A second 401 is
    /// returned without refreshing again. Other errors, including 403, 429 and
    /// 5xx, are returned as-is with no automatic replay.
    pub async fn request<T, F, Fut>(&self, mut request: F) -> Result<T, TokenError>
    where
        F: FnMut(WebPlayerJwt) -> Fut,
        Fut: Future<Output = Result<T, TokenError>>,
    {
        let token = self.web_player_jwt().await?;
        match request(token.clone()).await {
            Err(TokenError::HttpStatus { status: 401, .. }) => {
                let fresh = self.acquire(Some(&token)).await?;
                let result = request(fresh.clone()).await;
                if let Err(error @ TokenError::HttpStatus { status: 401, .. }) = &result {
                    let mut state = self.inner.state.lock().await;
                    if state
                        .cached
                        .as_ref()
                        .is_some_and(|cached| cached.same_lease(&fresh))
                    {
                        state.cached = None;
                        state.failure = Some(Failure::new(error.clone()));
                        if let Some(cache) = &self.inner.cache {
                            let _ = cache.remove(Some(fresh.clone())).await;
                        }
                    }
                }
                result
            }
            result => result,
        }
    }

    async fn acquire(&self, rejected: Option<&WebPlayerJwt>) -> Result<WebPlayerJwt, TokenError> {
        let flight = {
            let mut state = self.inner.state.lock().await;
            let now = self.inner.clock.unix_seconds()?;
            if let Some(token) = &state.cached {
                let is_rejected = rejected.is_some_and(|old| token.same_lease(old));
                if !is_rejected && token.is_usable_at(now) {
                    return Ok(token.clone());
                }
                state.cached = None;
            }
            if let Some(failure) = &state.failure
                && failure.is_cooling_down()
            {
                return Err(failure.error.clone());
            }
            match &state.flight {
                Some(flight) => Arc::clone(flight),
                None => {
                    let source = Arc::clone(&self.inner.source);
                    let clock = Arc::clone(&self.inner.clock);
                    let cache = self.inner.cache.clone();
                    let rejected = rejected.cloned();
                    let use_disk = !state.disk_checked && rejected.is_none();
                    state.disk_checked = true;
                    let future = async move {
                        if let Some(cache) = &cache {
                            if use_disk {
                                if let Some(token) = cache.load(clock.unix_seconds()?).await {
                                    return Ok((token, false));
                                }
                            } else if let Some(old) = rejected {
                                let _ = cache.remove(Some(old)).await;
                            }
                        }
                        let bundle = tokio::time::timeout(REFRESH_TIMEOUT, source.fetch_bundle())
                            .await
                            .map_err(|_| TokenError::RefreshTimedOut)??;
                        let token = select_web_player_jwt(&bundle, clock.unix_seconds()?)?;
                        Ok((token, true))
                    };
                    let flight = Arc::new(Flight {
                        result: future.boxed().shared(),
                    });
                    state.failure = None;
                    state.flight = Some(Arc::clone(&flight));
                    flight
                }
            }
        };

        let result = flight.result.clone().await.and_then(|(token, write)| {
            if token.is_usable_at(self.inner.clock.unix_seconds()?) {
                Ok((token, write))
            } else {
                Err(TokenError::Expired)
            }
        });
        let mut state = self.inner.state.lock().await;
        if state
            .flight
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &flight))
        {
            state.flight = None;
            match &result {
                Ok((token, write)) => {
                    if *write && let Some(cache) = &self.inner.cache {
                        cache.save(token.clone()).await;
                    }
                    state.cached = Some(token.clone());
                    state.failure = None;
                }
                Err(error) => {
                    state.failure = Some(Failure::new(error.clone()));
                }
            }
        }
        result.map(|(token, _)| token)
    }
}
