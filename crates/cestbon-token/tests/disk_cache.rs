mod support;
use cestbon_token::{BundleSource, Clock, TokenError, WebPlayerTokenManager};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
struct Time;
impl Clock for Time {
    fn unix_seconds(&self) -> Result<u64, TokenError> {
        Ok(support::NOW)
    }
}
struct Source(Arc<AtomicUsize>);
impl BundleSource for Source {
    async fn fetch_bundle(&self) -> Result<String, TokenError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(support::bundle(support::NOW + 3600))
    }
}
struct Cache(PathBuf);
impl Drop for Cache {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
#[tokio::test]
async fn persisted_cache_skips_fetch_but_rejected_and_expired_tokens_do_not() {
    let directory = std::env::temp_dir().join(format!("cestbon-jwt-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let _cleanup = Cache(directory.clone());
    let path = directory.join("web.jwt");
    let calls = Arc::new(AtomicUsize::new(0));
    let create =
        || WebPlayerTokenManager::with_clock_and_cache(Source(calls.clone()), Time, path.clone());
    let manager = create();
    manager.web_player_jwt().await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    drop(manager);
    let manager = create();
    manager.web_player_jwt().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let result = manager
        .request(|_| async {
            Err::<(), _>(TokenError::HttpStatus {
                status: 401,
                retry_after: None,
            })
        })
        .await;
    assert!(result.is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(!path.exists());
    drop(manager);
    let manager = create();
    manager.web_player_jwt().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    drop(manager);
    std::fs::write(&path, support::bundle(support::NOW - 1)).unwrap();
    create().web_player_jwt().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    std::fs::write(&path, "invalid cached data").unwrap();
    create().web_player_jwt().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 5);
    let manager = create();
    let before = std::fs::read(&path).unwrap();
    let _: Result<(), _> = manager
        .request(|_| async {
            Err(TokenError::HttpStatus {
                status: 403,
                retry_after: Some(Duration::from_secs(1)),
            })
        })
        .await;
    assert_eq!(before, std::fs::read(path).unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn explicit_clear_drops_disk_and_memory() {
    let root = std::env::temp_dir().join(format!("cestbon-explicit-clear-{}", std::process::id()));
    let path = root.join("web.jwt");
    let calls = Arc::new(AtomicUsize::new(0));
    let manager =
        WebPlayerTokenManager::with_clock_and_cache(Source(calls.clone()), Time, path.clone());
    manager.web_player_jwt().await.unwrap();
    manager.clear_cache().await.unwrap();
    assert!(!path.exists());
    manager.web_player_jwt().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    std::fs::remove_dir_all(root).unwrap();
}
