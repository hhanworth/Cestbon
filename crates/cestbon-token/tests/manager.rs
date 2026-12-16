mod support;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cestbon_token::{BundleSource, Clock, REFRESH_TIMEOUT, TokenError, WebPlayerTokenManager};
use futures_util::future::join_all;
use tokio::sync::{Barrier, Semaphore};

use support::{NOW, bundle};

#[derive(Clone)]
struct TestClock(Arc<AtomicU64>);

impl TestClock {
    fn new() -> Self {
        Self(Arc::new(AtomicU64::new(NOW)))
    }

    fn advance(&self, seconds: u64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn unix_seconds(&self) -> Result<u64, TokenError> {
        Ok(self.0.load(Ordering::SeqCst))
    }
}

#[derive(Clone)]
struct Source {
    calls: Arc<AtomicUsize>,
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
    outcomes: Arc<Mutex<VecDeque<Result<String, TokenError>>>>,
}

impl Source {
    fn new(outcomes: Vec<Result<String, TokenError>>, permits: usize) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            entered: Arc::new(Semaphore::new(0)),
            release: Arc::new(Semaphore::new(permits)),
            outcomes: Arc::new(Mutex::new(outcomes.into())),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl BundleSource for Source {
    async fn fetch_bundle(&self) -> Result<String, TokenError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        self.outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(TokenError::Transport))
    }
}

fn status(status: u16) -> TokenError {
    TokenError::HttpStatus {
        status,
        retry_after: None,
    }
}

#[tokio::test]
async fn clones_share_memory_cache_and_refresh_at_the_margin() {
    let clock = TestClock::new();
    let source = Source::new(vec![Ok(bundle(NOW + 121)), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), clock.clone());
    let old = manager.web_player_jwt().await.unwrap();
    assert_eq!(
        manager.clone().web_player_jwt().await.unwrap().metadata(),
        old.metadata()
    );
    assert_eq!(source.calls(), 1);
    clock.advance(1);
    assert_eq!(
        manager
            .web_player_jwt()
            .await
            .unwrap()
            .metadata()
            .expires_at,
        NOW + 900
    );
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn cold_start_waiters_share_one_source_fetch() {
    let source = Source::new(vec![Ok(bundle(NOW + 900))], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let requests = (0..16).map(|_| manager.web_player_jwt());
    let (results, ()) = tokio::join!(join_all(requests), async {
        source.entered.acquire().await.unwrap().forget();
        assert_eq!(source.calls(), 1);
        source.release.add_permits(1);
    });
    assert!(results.into_iter().all(|result| result.is_ok()));
    assert_eq!(source.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn failures_are_shared_and_retry_only_after_the_cooldown() {
    let source = Source::new(vec![Err(TokenError::Transport), Ok(bundle(NOW + 900))], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let (results, ()) = tokio::join!(join_all((0..16).map(|_| manager.web_player_jwt())), async {
        source.entered.acquire().await.unwrap().forget();
        source.release.add_permits(1);
    });
    assert!(
        results
            .into_iter()
            .all(|result| matches!(result, Err(TokenError::Transport)))
    );
    assert!(matches!(
        manager.web_player_jwt().await,
        Err(TokenError::Transport)
    ));
    assert_eq!(source.calls(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    source.release.add_permits(1);
    assert!(manager.web_player_jwt().await.is_ok());
    assert_eq!(source.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn source_rate_limit_honors_retry_after_without_a_refresh_storm() {
    let limited = TokenError::HttpStatus {
        status: 429,
        retry_after: Some(Duration::from_secs(30)),
    };
    let source = Source::new(vec![Err(limited.clone()), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    assert_eq!(manager.web_player_jwt().await.unwrap_err(), limited);
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(manager.web_player_jwt().await.unwrap_err(), limited);
    assert_eq!(source.calls(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(manager.web_player_jwt().await.is_ok());
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn a_401_refreshes_and_retries_once() {
    let source = Source::new(vec![Ok(bundle(NOW + 800)), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let calls = AtomicUsize::new(0);
    let expiry = manager
        .request(|token| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if token.metadata().expires_at == NOW + 800 {
                    Err(status(401))
                } else {
                    Ok(token.metadata().expires_at)
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(expiry, NOW + 900);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn a_second_401_is_reported_without_a_third_attempt() {
    let source = Source::new(vec![Ok(bundle(NOW + 800)), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let calls = AtomicUsize::new(0);
    let result = manager
        .request(|_| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), _>(status(401)) }
        })
        .await;
    assert_eq!(result.unwrap_err(), status(401));
    assert_eq!(manager.web_player_jwt().await.unwrap_err(), status(401));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn non_401_errors_do_not_invalidate_the_web_token_or_replay() {
    for error in [status(403), status(429), status(503), TokenError::Transport] {
        let source = Source::new(vec![Ok(bundle(NOW + 900))], 1);
        let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
        let calls = AtomicUsize::new(0);
        let result = manager
            .request(|_| {
                calls.fetch_add(1, Ordering::SeqCst);
                let error = error.clone();
                async move { Err::<(), _>(error) }
            })
            .await;
        assert_eq!(result.unwrap_err(), error);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(manager.web_player_jwt().await.is_ok());
        assert_eq!(source.calls(), 1);
    }
}

#[tokio::test]
async fn concurrent_401_responses_share_one_refresh() {
    let source = Source::new(vec![Ok(bundle(NOW + 800)), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    manager.web_player_jwt().await.unwrap();
    let barrier = Barrier::new(12);
    let barrier = &barrier;
    let requests = (0..12).map(|_| {
        manager.request(|token| async move {
            if token.metadata().expires_at == NOW + 800 {
                barrier.wait().await;
                Err(status(401))
            } else {
                Ok(())
            }
        })
    });
    let results = join_all(requests).await;
    assert!(results.into_iter().all(|result| result.is_ok()));
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn a_late_401_cannot_evict_a_newer_cached_token() {
    let source = Source::new(vec![Ok(bundle(NOW + 800)), Ok(bundle(NOW + 900))], 2);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    manager.web_player_jwt().await.unwrap();
    let barrier = Barrier::new(2);
    let late = Semaphore::new(0);
    let barrier = &barrier;
    let late = &late;
    let (fast, slow) = tokio::join!(
        async {
            let result = manager
                .request(|token| async move {
                    if token.metadata().expires_at == NOW + 800 {
                        barrier.wait().await;
                        Err(status(401))
                    } else {
                        Ok(())
                    }
                })
                .await;
            late.add_permits(1);
            result
        },
        manager.request(|token| async move {
            if token.metadata().expires_at == NOW + 800 {
                barrier.wait().await;
                late.acquire().await.unwrap().forget();
                Err(status(401))
            } else {
                Ok(())
            }
        })
    );
    assert!(fast.is_ok() && slow.is_ok());
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn cancelled_initiator_does_not_orphan_the_shared_refresh() {
    let source = Source::new(vec![Ok(bundle(NOW + 900))], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let caller = manager.clone();
    let initiator = tokio::spawn(async move { caller.web_player_jwt().await });
    source.entered.acquire().await.unwrap().forget();
    initiator.abort();
    assert!(initiator.await.unwrap_err().is_cancelled());
    source.release.add_permits(1);
    assert!(manager.web_player_jwt().await.is_ok());
    assert_eq!(source.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn stuck_source_times_out_and_can_be_retried_later() {
    let source = Source::new(vec![Ok(bundle(NOW + 900))], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let (result, ()) = tokio::join!(manager.web_player_jwt(), async {
        source.entered.acquire().await.unwrap().forget();
        tokio::time::advance(REFRESH_TIMEOUT).await;
    });
    assert_eq!(result.unwrap_err(), TokenError::RefreshTimedOut);
    tokio::time::advance(Duration::from_secs(1)).await;
    source.release.add_permits(1);
    assert!(manager.web_player_jwt().await.is_ok());
    assert_eq!(source.calls(), 2);
}

#[tokio::test]
async fn expiry_is_evaluated_after_the_fetch_not_before_it() {
    let source = Source::new(vec![Ok(bundle(NOW + 121))], 0);
    let clock = TestClock::new();
    let manager = WebPlayerTokenManager::with_clock(source.clone(), clock.clone());
    let (result, ()) = tokio::join!(manager.web_player_jwt(), async {
        source.entered.acquire().await.unwrap().forget();
        clock.advance(2);
        source.release.add_permits(1);
    });
    assert_eq!(result.unwrap_err(), TokenError::CandidateNotFound);
}

#[tokio::test]
async fn invalid_clock_does_not_start_a_fetch() {
    struct MissingClock;
    impl Clock for MissingClock {
        fn unix_seconds(&self) -> Result<u64, TokenError> {
            Err(TokenError::ClockUnavailable)
        }
    }
    let source = Source::new(vec![], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), MissingClock);
    assert_eq!(
        manager.web_player_jwt().await.unwrap_err(),
        TokenError::ClockUnavailable
    );
    assert_eq!(source.calls(), 0);
}

#[tokio::test]
async fn dropping_the_manager_releases_a_cancelled_source_future() {
    let source = Source::new(vec![Ok(bundle(NOW + 900))], 0);
    let manager = WebPlayerTokenManager::with_clock(source.clone(), TestClock::new());
    let caller = manager.clone();
    let task = tokio::spawn(async move { caller.web_player_jwt().await });
    source.entered.acquire().await.unwrap().forget();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(manager);
    assert_eq!(Arc::strong_count(&source.release), 1);
}
