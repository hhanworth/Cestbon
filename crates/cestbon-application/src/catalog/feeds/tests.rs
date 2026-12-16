use super::*;
use cestbon_domain::{
    BrowseFuture, BrowseTarget, CatalogSearchFuture, FeedCard, FeedFuture, FeedSection,
    ThumbnailFuture,
};
use std::sync::atomic::{AtomicUsize, Ordering};

type Reply = oneshot::Sender<Result<FeedPage, CatalogFailure>>;
struct Probe(mpsc::Sender<(FeedTarget, Reply)>, Arc<AtomicUsize>);
impl CatalogProvider for Probe {
    fn feed(&self, target: FeedTarget) -> FeedFuture<'_> {
        Box::pin(async move {
            let (reply, result) = oneshot::channel();
            self.0.send((target, reply)).await.unwrap();
            result.await.unwrap()
        })
    }
    fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn thumbnail(&self, _: String) -> ThumbnailFuture<'_> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
}
async fn next(rx: &mut mpsc::Receiver<(FeedTarget, Reply)>) -> (FeedTarget, Reply) {
    tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap()
}
async fn ready(
    state: &mut watch::Receiver<FeedSnapshot>,
    predicate: impl Fn(&FeedSnapshot) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(3), state.wait_for(predicate))
        .await
        .unwrap()
        .unwrap();
}
fn page(title: &str) -> FeedPage {
    FeedPage {
        sections: vec![FeedSection {
            items: vec![FeedCard {
                title: title.into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn only_visible_cards_are_loaded_and_departing_cards_release_pixels() {
    struct ArtworkProvider(Arc<AtomicUsize>);
    impl CatalogProvider for ArtworkProvider {
        fn feed(&self, _: FeedTarget) -> FeedFuture<'_> {
            Box::pin(async {
                Ok(FeedPage {
                    sections: vec![FeedSection {
                        items: (0..100)
                            .map(|i| FeedCard {
                                key: i.to_string(),
                                artwork_url: Some(format!("cover-{i}")),
                                ..Default::default()
                            })
                            .collect(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
            })
        }
        fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
            Box::pin(async { Ok(vec![]) })
        }
        fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn thumbnail(&self, _: String) -> ThumbnailFuture<'_> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(cestbon_domain::Thumbnail {
                    width: 2,
                    height: 2,
                    rgba: vec![255; 16],
                })
            })
        }
    }
    let requests = Arc::new(AtomicUsize::new(0));
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(ArtworkProvider(requests.clone()))),
        done,
    );
    let mut state = feeds.subscribe();
    feeds.open(FeedTarget::Discover, "新发现".into()).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    feeds.visible_artwork(vec!["0".into(), "1".into()]);
    ready(&mut state, |s| {
        s.page.sections[0].items[1].artwork.is_some()
    })
    .await;
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    feeds.visible_artwork(vec!["1".into(), "2".into()]);
    ready(&mut state, |s| {
        s.page.sections[0].items[2].artwork.is_some()
    })
    .await;
    assert!(state.borrow().page.sections[0].items[0].artwork.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    feeds.visible_artwork(vec!["0".into()]);
    ready(&mut state, |s| {
        s.page.sections[0].items[0].artwork.is_some()
    })
    .await;
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn replacement_and_logout_cancel_personal_requests_and_erase_history() {
    let (requests, mut rx) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(Probe(requests, Default::default()))),
        done,
    );
    let mut state = feeds.subscribe();
    feeds
        .open(FeedTarget::Home { personalized: true }, "主页".into())
        .unwrap();
    let (_, old) = next(&mut rx).await;
    feeds.open(FeedTarget::Search, "搜索".into()).unwrap();
    let (target, new) = next(&mut rx).await;
    assert_eq!(target, FeedTarget::Search);
    assert!(old.send(Ok(page("private"))).is_err());
    new.send(Ok(page("public"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    feeds
        .open(
            FeedTarget::Page("https://music.apple.com/cn/room/1".into()),
            "专题".into(),
        )
        .unwrap();
    let (_, category) = next(&mut rx).await;
    assert_eq!(feeds.snapshot().parent, Some(FeedTarget::Search));
    feeds.clear().unwrap();
    ready(&mut state, |s| s.target.is_none()).await;
    assert!(category.send(Ok(page("category"))).is_err());
    assert!(feeds.snapshot().page.sections.is_empty());
    feeds.back().unwrap();
    tokio::task::yield_now().await;
    assert!(feeds.snapshot().target.is_none());
    feeds.open(FeedTarget::Search, "搜索".into()).unwrap();
    let (target, after_clear) = next(&mut rx).await;
    assert_eq!(target, FeedTarget::Search);
    assert!(feeds.snapshot().page.sections.is_empty());
    after_clear.send(Ok(page("new session"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn failed_refresh_keeps_visible_content_and_retries_same_page() {
    let (requests, mut rx) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(Probe(requests, Default::default()))),
        done,
    );
    let mut state = feeds.subscribe();
    feeds.open(FeedTarget::Discover, "新发现".into()).unwrap();
    next(&mut rx).await.1.send(Ok(page("editorial"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    feeds.refresh().unwrap();
    let (target, reply) = next(&mut rx).await;
    assert_eq!(target, FeedTarget::Discover);
    reply.send(Err(CatalogFailure::TimedOut)).unwrap();
    ready(&mut state, |s| {
        matches!(s.state, CatalogSearchState::Failed(_))
    })
    .await;
    assert_eq!(
        feeds.snapshot().page.sections[0].items[0].title,
        "editorial"
    );
    feeds.refresh().unwrap();
    next(&mut rx).await.1.send(Ok(page("updated"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    assert_eq!(feeds.snapshot().page.sections[0].items[0].title, "updated");
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn switching_and_back_restore_fresh_content_and_shared_covers_without_requests() {
    let (requests, mut rx) = mpsc::channel(8);
    let thumbnails = Arc::new(AtomicUsize::new(0));
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(Probe(requests, thumbnails.clone()))),
        done,
    );
    let mut state = feeds.subscribe();
    let artwork = Arc::new(cestbon_domain::Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![20, 40, 60, 255],
    });
    let mut search = page("category");
    search.sections[0].items[0].artwork_url = Some("https://example.org/cover".into());
    search.sections[0].items[0].artwork = Some(artwork.clone());
    feeds.open(FeedTarget::Search, "搜索".into()).unwrap();
    next(&mut rx).await.1.send(Ok(search)).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;

    let category = FeedTarget::Page("https://music.apple.com/cn/room/1".into());
    feeds.open(category.clone(), "专题".into()).unwrap();
    next(&mut rx).await.1.send(Ok(page("editorial"))).unwrap();
    ready(&mut state, |s| {
        s.target.as_ref() == Some(&category) && s.state == CatalogSearchState::Ready
    })
    .await;
    feeds.back().unwrap();
    ready(&mut state, |s| s.target == Some(FeedTarget::Search)).await;
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Ready);
    assert!(feeds.snapshot().parent.is_none());
    assert!(Arc::ptr_eq(
        feeds.snapshot().page.sections[0].items[0]
            .artwork
            .as_ref()
            .unwrap(),
        &artwork
    ));

    feeds.open(FeedTarget::Discover, "新发现".into()).unwrap();
    let (target, reply) = next(&mut rx).await;
    assert_eq!(target, FeedTarget::Discover);
    reply.send(Ok(page("discovery"))).unwrap();
    ready(&mut state, |s| {
        s.target == Some(FeedTarget::Discover) && s.state == CatalogSearchState::Ready
    })
    .await;
    feeds.open(FeedTarget::Search, "搜索".into()).unwrap();
    ready(&mut state, |s| s.target == Some(FeedTarget::Search)).await;
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Ready);
    assert_eq!(feeds.snapshot().page.sections[0].items[0].title, "category");
    tokio::task::yield_now().await;
    assert!(rx.try_recv().is_err(), "缓存命中不应发出页面请求");
    assert_eq!(
        thumbnails.load(Ordering::Relaxed),
        0,
        "已解码封面不应重新下载"
    );
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn expired_page_stays_visible_during_refresh_and_failure() {
    let (requests, mut rx) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(Probe(requests, Default::default()))),
        done,
    );
    let mut state = feeds.subscribe();
    feeds.open(FeedTarget::Discover, "新发现".into()).unwrap();
    next(&mut rx).await.1.send(Ok(page("cached"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    feeds.open(FeedTarget::Radio, "广播".into()).unwrap();
    next(&mut rx).await.1.send(Ok(page("radio"))).unwrap();
    ready(&mut state, |s| {
        s.target == Some(FeedTarget::Radio) && s.state == CatalogSearchState::Ready
    })
    .await;
    tokio::time::advance(CACHE_LIFETIME + Duration::from_secs(1)).await;

    feeds.open(FeedTarget::Discover, "新发现".into()).unwrap();
    let (target, refresh) = next(&mut rx).await;
    assert_eq!(target, FeedTarget::Discover);
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Loading);
    assert_eq!(feeds.snapshot().page.sections[0].items[0].title, "cached");
    refresh.send(Err(CatalogFailure::TimedOut)).unwrap();
    ready(&mut state, |s| {
        matches!(s.state, CatalogSearchState::Failed(_))
    })
    .await;
    assert_eq!(feeds.snapshot().page.sections[0].items[0].title, "cached");

    feeds.refresh().unwrap();
    next(&mut rx).await.1.send(Ok(page("updated"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    assert_eq!(feeds.snapshot().page.sections[0].items[0].title, "updated");
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn cache_evicts_the_least_recently_visited_page() {
    let (requests, mut rx) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(Probe(requests, Default::default()))),
        done,
    );
    let mut state = feeds.subscribe();
    let target = |index| FeedTarget::Page(format!("https://music.apple.com/cn/room/{index}"));
    for index in 0..CACHE_CAPACITY {
        feeds.open(target(index), format!("专题 {index}")).unwrap();
        next(&mut rx).await.1.send(Ok(page("loaded"))).unwrap();
        ready(&mut state, |s| {
            s.target == Some(target(index)) && s.state == CatalogSearchState::Ready
        })
        .await;
    }
    feeds.open(target(0), "专题 0".into()).unwrap();
    ready(&mut state, |s| s.target == Some(target(0))).await;
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Ready);
    feeds.open(target(CACHE_CAPACITY), "新专题".into()).unwrap();
    let (requested, reply) = next(&mut rx).await;
    assert_eq!(requested, target(CACHE_CAPACITY));
    reply.send(Ok(page("new"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    feeds.open(target(0), "专题 0".into()).unwrap();
    ready(&mut state, |s| s.target == Some(target(0))).await;
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Ready);
    feeds.open(target(1), "专题 1".into()).unwrap();
    let (requested, reply) = next(&mut rx).await;
    assert_eq!(requested, target(1));
    assert!(feeds.snapshot().page.sections.is_empty());
    reply.send(Ok(page("reloaded"))).unwrap();
    ready(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn refresh_keeps_visible_pixels_and_artwork_updates_replace_only_changed_pixels() {
    struct RefreshProvider {
        pages: mpsc::Sender<(FeedTarget, Reply)>,
        revision: Arc<AtomicUsize>,
        red: Arc<AtomicUsize>,
    }
    impl CatalogProvider for RefreshProvider {
        fn feed(&self, target: FeedTarget) -> FeedFuture<'_> {
            Box::pin(async move {
                let (reply, receive) = oneshot::channel();
                self.pages.send((target, reply)).await.unwrap();
                receive.await.unwrap()
            })
        }
        fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
            Box::pin(async { Ok(vec![]) })
        }
        fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn thumbnail(&self, _: String) -> ThumbnailFuture<'_> {
            let red = self.red.load(Ordering::Relaxed) as u8;
            Box::pin(async move {
                Ok(cestbon_domain::Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![red, 40, 60, 255],
                })
            })
        }
        fn artwork_revision(&self) -> u64 {
            self.revision.load(Ordering::Relaxed) as u64
        }
        fn refresh_artwork(&self) {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }
    let (requests, mut pages) = mpsc::channel(8);
    let revision = Arc::new(AtomicUsize::new(0));
    let red = Arc::new(AtomicUsize::new(20));
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(
        &Handle::current(),
        Some(Arc::new(RefreshProvider {
            pages: requests,
            revision: revision.clone(),
            red: red.clone(),
        })),
        done,
    );
    let make_page = || {
        let mut page = page("cover");
        page.sections[0].items[0].key = "visible".into();
        page.sections[0].items[0].artwork_url = Some("cover".into());
        page
    };
    feeds.visible_artwork(vec!["visible".into()]);
    let mut state = feeds.subscribe();
    feeds.open(FeedTarget::Discover, "发现".into()).unwrap();
    next(&mut pages).await.1.send(Ok(make_page())).unwrap();
    ready(&mut state, |snapshot| {
        snapshot
            .page
            .sections
            .first()
            .is_some_and(|section| section.items[0].artwork.is_some())
    })
    .await;
    let original = feeds.snapshot().page.sections[0].items[0]
        .artwork
        .clone()
        .unwrap();
    feeds.refresh().unwrap();
    let (_, reply) = next(&mut pages).await;
    assert_eq!(feeds.snapshot().state, CatalogSearchState::Loading);
    assert!(Arc::ptr_eq(
        feeds.snapshot().page.sections[0].items[0]
            .artwork
            .as_ref()
            .unwrap(),
        &original
    ));
    reply.send(Ok(make_page())).unwrap();
    ready(&mut state, |snapshot| {
        snapshot.state == CatalogSearchState::Ready
    })
    .await;
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(Arc::ptr_eq(
        feeds.snapshot().page.sections[0].items[0]
            .artwork
            .as_ref()
            .unwrap(),
        &original
    ));
    red.store(90, Ordering::Relaxed);
    revision.fetch_add(1, Ordering::Relaxed);
    ready(&mut state, |snapshot| {
        snapshot.page.sections[0].items[0]
            .artwork
            .as_ref()
            .is_some_and(|image| image.rgba[0] == 90)
    })
    .await;
    assert_ne!(
        feeds.snapshot().page.sections[0].items[0]
            .artwork
            .as_ref()
            .unwrap(),
        &original
    );
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn portrait_pixels_do_not_replace_the_resource_square_pixels() {
    struct Posters;
    impl CatalogProvider for Posters {
        fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
            Box::pin(async { Ok(vec![]) })
        }
        fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
            assert_eq!(url, "poster-cover");
            Box::pin(async {
                Ok(cestbon_domain::Thumbnail {
                    width: 3,
                    height: 4,
                    rgba: vec![255; 48],
                })
            })
        }
    }
    let square = Arc::new(cestbon_domain::Thumbnail {
        width: 2,
        height: 2,
        rgba: vec![10; 16],
    });
    let hit = SearchHit {
        kind: cestbon_domain::CatalogKind::Playlist,
        external_id: "mix".into(),
        track: None,
        title: "推荐".into(),
        subtitle: String::new(),
        top: false,
        share_url: None,
        artwork_url: Some("square-cover".into()),
        artwork: Some(square.clone()),
    };
    let (publish, state) = watch::channel(FeedSnapshot {
        page: FeedPage {
            sections: vec![FeedSection {
                items: vec![FeedCard {
                    key: "mix".into(),
                    artwork_url: Some("poster-cover".into()),
                    resource: Some(hit),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    });
    complete_covers(Arc::new(Posters), publish, vec!["mix".into()], false).await;
    let page = state.borrow();
    let card = &page.page.sections[0].items[0];
    assert_eq!(card.artwork.as_ref().unwrap().height, 4);
    assert!(Arc::ptr_eq(
        card.resource.as_ref().unwrap().artwork.as_ref().unwrap(),
        &square
    ));
}

struct CachedHome {
    requests: mpsc::Sender<(FeedTarget, Reply)>,
    revision: Arc<AtomicUsize>,
    covers: Arc<AtomicUsize>,
    clear_count: Arc<AtomicUsize>,
}
impl CatalogProvider for CachedHome {
    fn cached_feed(&self, _: FeedTarget) -> FeedFuture<'_> {
        Box::pin(async {
            let mut cached = page("上次的推荐");
            cached.sections[0].items = (0..4)
                .map(|i| FeedCard {
                    key: format!("mix-{i}"),
                    title: format!("上次的推荐 {i}"),
                    artwork_url: Some(format!("poster-{i}")),
                    ..Default::default()
                })
                .collect();
            Ok(cached)
        })
    }
    fn clear_personal_feed_cache(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            self.clear_count.fetch_add(1, Ordering::SeqCst);
        })
    }
    fn feed(&self, target: FeedTarget) -> FeedFuture<'_> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.requests.send((target, tx)).await.unwrap();
            rx.await.unwrap()
        })
    }
    fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn artwork_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst) as u64
    }
    fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
        self.covers.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if self.revision.load(Ordering::SeqCst) == 0 {
                pending::<()>().await;
            }
            if url == "poster-3" {
                return Err(CatalogFailure::TimedOut);
            }
            Ok(cestbon_domain::Thumbnail {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255],
            })
        })
    }
}

#[tokio::test(start_paused = true)]
async fn restored_home_prefetch_survives_artwork_invalidation_and_partial_failure() {
    let (requests, mut network) = mpsc::channel(2);
    let provider = Arc::new(CachedHome {
        requests,
        revision: Default::default(),
        covers: Default::default(),
        clear_count: Default::default(),
    });
    let (stop, done) = oneshot::channel();
    let (feeds, task) = Feeds::spawn(&Handle::current(), Some(provider.clone()), done);
    let mut state = feeds.subscribe();
    let home = FeedTarget::Home { personalized: true };
    // Stale viewport keys from another page must not suppress first-screen requests.
    feeds.visible_artwork(vec!["mix-0".into()]);
    feeds.open_cached(home.clone(), "主页".into()).unwrap();
    ready(&mut state, |snapshot| !snapshot.page.sections.is_empty()).await;
    tokio::task::yield_now().await;
    assert_eq!(provider.covers.load(Ordering::SeqCst), 4);
    assert!(!state.borrow().initial_covers_ready);
    assert!(network.try_recv().is_err());
    feeds.visible_artwork(Vec::new());
    provider.revision.store(1, Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(1)).await;
    ready(&mut state, |s| s.initial_covers_ready).await;
    assert_eq!(
        state.borrow().page.sections[0]
            .items
            .iter()
            .filter(|card| card.artwork.is_some())
            .count(),
        3
    );
    assert!(network.try_recv().is_err());
    feeds.open(home.clone(), "主页".into()).unwrap();
    let (target, reply) = next(&mut network).await;
    assert_eq!(target, home);
    assert_eq!(state.borrow().state, CatalogSearchState::Loading);
    assert!(state.borrow().initial_covers_ready);
    reply.send(Err(CatalogFailure::TimedOut)).unwrap();
    ready(&mut state, |s| {
        matches!(s.state, CatalogSearchState::Failed(_))
    })
    .await;
    assert_eq!(
        state.borrow().page.sections[0].items[0].title,
        "上次的推荐 0"
    );
    feeds.clear().unwrap();
    ready(&mut state, |s| s.target.is_none()).await;
    assert_eq!(provider.clear_count.load(Ordering::SeqCst), 1);
    assert!(!state.borrow().initial_covers_ready);
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn home_readiness_does_not_wait_for_secondary_shelves_even_on_cover_errors() {
    struct FailedPosters(bool);
    impl CatalogProvider for FailedPosters {
        fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
            Box::pin(async { Ok(vec![]) })
        }
        fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
            Box::pin(async move {
                if url.starts_with("slow") {
                    pending::<()>().await;
                }
                if self.0 || url == "poster-3" {
                    return Err(CatalogFailure::TimedOut);
                }
                Ok(cestbon_domain::Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![1, 2, 3, 255],
                })
            })
        }
    }
    for fail_all in [false, true] {
        let mut home = page("主页");
        home.sections[0].items = (0..4)
            .map(|i| FeedCard {
                key: format!("first-{i}"),
                artwork_url: Some(format!("poster-{i}")),
                ..Default::default()
            })
            .collect();
        home.sections.push(FeedSection {
            items: (0..6)
                .map(|i| FeedCard {
                    key: format!("second-{i}"),
                    artwork_url: Some(format!("slow-{i}")),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        let (publish, mut rx) = watch::channel(FeedSnapshot {
            target: Some(FeedTarget::Home { personalized: true }),
            page: home,
            ..Default::default()
        });
        let keys = initial_artwork(&publish.borrow(), &["stale".into()]);
        let task = tokio::spawn(complete_covers(
            Arc::new(FailedPosters(fail_all)),
            publish,
            keys,
            false,
        ));
        ready(&mut rx, |snapshot| snapshot.initial_covers_ready).await;
        assert_eq!(rx.borrow().cover_errors, if fail_all { 4 } else { 1 });
        assert!(!task.is_finished(), "the secondary shelf is still loading");
        task.abort();
        let _ = task.await;
    }
}
