use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

fn database_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "cestbon-search-history-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

async fn wait_for(service: &ApplicationService, ready: impl Fn(&ApplicationSnapshot) -> bool) {
    let mut updates = service.subscribe();
    tokio::time::timeout(Duration::from_secs(5), updates.wait_for(ready))
        .await
        .unwrap()
        .unwrap();
}

fn search(scope: SearchScope, query: &str) -> RecentSearch {
    RecentSearch::new(scope, query).unwrap()
}

#[tokio::test]
async fn search_history_restores_after_restart_and_clears_only_requested_scope() {
    let path = database_path();
    let runtime = ApplicationRuntime::with_database(
        &Handle::current(),
        Default::default(),
        Some(path.clone()),
    );
    let service = runtime.service();
    wait_for(&service, |s| s.storage_available).await;
    let catalog = search(SearchScope::Catalog, "Enya");
    let library = search(SearchScope::Library, "花海");
    for (index, entry) in [catalog.clone(), library.clone()].into_iter().enumerate() {
        service
            .dispatch(LocalCommand::RememberSearch(entry))
            .await
            .unwrap();
        wait_for(&service, |s| s.recent_searches.len() == index + 1).await;
    }
    let before = service.current_snapshot();
    assert!(before.queue.is_empty());
    assert_eq!(before.playback, PlaybackState::Idle);
    runtime.shutdown().await.unwrap();

    let runtime = ApplicationRuntime::with_database(
        &Handle::current(),
        Default::default(),
        Some(path.clone()),
    );
    let service = runtime.service();
    wait_for(&service, |s| s.storage_available).await;
    assert_eq!(
        &*service.current_snapshot().recent_searches,
        &[library.clone(), catalog]
    );
    service
        .dispatch(LocalCommand::ClearRecentSearches(SearchScope::Catalog))
        .await
        .unwrap();
    wait_for(&service, |s| s.recent_searches.len() == 1).await;
    assert_eq!(
        &*service.current_snapshot().recent_searches,
        std::slice::from_ref(&library)
    );
    runtime.shutdown().await.unwrap();

    let database = cestbon_persistence::Database::open_existing(&path).unwrap();
    assert_eq!(database.recent_searches().unwrap(), [library]);
    drop(database);
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn search_history_reports_write_failure_keeps_entries_and_recovers() {
    let path = database_path();
    let runtime = ApplicationRuntime::with_database(
        &Handle::current(),
        Default::default(),
        Some(path.clone()),
    );
    let service = runtime.service();
    wait_for(&service, |s| s.storage_available).await;
    let original = search(SearchScope::Catalog, "保留关键词");
    service
        .dispatch(LocalCommand::RememberSearch(original.clone()))
        .await
        .unwrap();
    wait_for(&service, |s| s.recent_searches.len() == 1).await;
    let journal = path.with_extension("sqlite-journal");
    std::fs::create_dir(&journal).unwrap();
    service
        .dispatch(LocalCommand::ClearRecentSearches(SearchScope::Catalog))
        .await
        .unwrap();
    wait_for(&service, |s| s.search_history_error.is_some()).await;
    assert_eq!(&*service.current_snapshot().recent_searches, &[original]);
    assert!(
        service
            .current_snapshot()
            .search_history_error
            .unwrap()
            .contains("无法保存最近搜索")
    );
    std::fs::remove_dir(journal).unwrap();
    service
        .dispatch(LocalCommand::ClearRecentSearches(SearchScope::Catalog))
        .await
        .unwrap();
    wait_for(&service, |s| {
        s.recent_searches.is_empty() && s.search_history_error.is_none()
    })
    .await;
    runtime.shutdown().await.unwrap();
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn search_history_without_storage_reports_failure_without_affecting_library_search() {
    let runtime = ApplicationRuntime::spawn(&Handle::current(), Default::default());
    let service = runtime.service();
    service
        .dispatch(LocalCommand::Library {
            tracks: vec![Track::new(TrackId::new("local:fixture").unwrap(), "花海").unwrap()],
            issues: 0,
        })
        .await
        .unwrap();
    service
        .dispatch(LocalCommand::RememberSearch(search(
            SearchScope::Library,
            "花海",
        )))
        .await
        .unwrap();
    assert!(service.current_snapshot().recent_searches.is_empty());
    assert!(service.current_snapshot().search_history_error.is_some());
    assert_eq!(service.search_library("花海").len(), 1);
    assert_eq!(service.current_snapshot().playback, PlaybackState::Idle);
    runtime.shutdown().await.unwrap();
}
