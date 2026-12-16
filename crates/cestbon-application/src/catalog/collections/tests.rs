use super::*;
use cestbon_domain::{
    BrowseFuture, BrowsePage, CatalogKind, CatalogSearchFuture, Thumbnail, ThumbnailFuture,
};

type PageReply = oneshot::Sender<Result<BrowsePage, CatalogFailure>>;
type CoverReply = oneshot::Sender<Result<Thumbnail, CatalogFailure>>;
struct Probe {
    pages: mpsc::Sender<(BrowseTarget, u32, PageReply)>,
    covers: mpsc::Sender<(String, CoverReply)>,
}
impl CatalogProvider for Probe {
    fn browse(&self, target: BrowseTarget, offset: u32) -> BrowseFuture<'_> {
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            self.pages.send((target, offset, send)).await.unwrap();
            receive.await.unwrap()
        })
    }
    fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            self.covers.send((url, send)).await.unwrap();
            receive.await.unwrap()
        })
    }
}
struct Fixture {
    service: Collections,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    pages: mpsc::Receiver<(BrowseTarget, u32, PageReply)>,
    covers: mpsc::Receiver<(String, CoverReply)>,
}
impl Fixture {
    fn new() -> Self {
        let (pages_send, pages) = mpsc::channel(8);
        let (covers_send, covers) = mpsc::channel(8);
        let (stop, done) = oneshot::channel();
        let (service, task) = Collections::spawn(
            &Handle::current(),
            Some(Arc::new(Probe {
                pages: pages_send,
                covers: covers_send,
            })),
            done,
        );
        Self {
            service,
            stop,
            task,
            pages,
            covers,
        }
    }
    async fn finish(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}
async fn next<T>(receiver: &mut mpsc::Receiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), receiver.recv())
        .await
        .expect("未收到预期请求")
        .expect("请求通道提前关闭")
}
async fn wait_for(
    state: &mut watch::Receiver<CollectionSnapshot>,
    ready: impl Fn(&CollectionSnapshot) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(3), state.wait_for(ready))
        .await
        .expect("页面没有到达预期状态")
        .unwrap();
}
fn hit(id: &str) -> SearchHit {
    SearchHit {
        external_id: id.into(),
        track: None,
        title: id.into(),
        subtitle: String::new(),
        kind: CatalogKind::Album,
        top: false,
        share_url: None,
        artwork_url: Some(format!("{id}-cover")),
        artwork: None,
    }
}
fn cover() -> Thumbnail {
    Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![80, 100, 120, 255],
    }
}

/// 已完成的封面保留，返回页面只恢复尚未完成的下载。
#[tokio::test]
async fn back_resumes_missing_covers_without_reloading_metadata_or_finished_covers() {
    let mut fixture = Fixture::new();
    let mut state = fixture.service.subscribe();
    fixture
        .service
        .open(BrowseTarget::Discovery, "新发现".into())
        .unwrap();
    let (target, offset, reply) = next(&mut fixture.pages).await;
    assert_eq!((target, offset), (BrowseTarget::Discovery, 0));
    reply
        .send(Ok(BrowsePage {
            items: vec![hit("ready"), hit("waiting")],
            next_offset: None,
        }))
        .unwrap();
    let mut covers = HashMap::from([
        next(&mut fixture.covers).await,
        next(&mut fixture.covers).await,
    ]);
    covers
        .remove("ready-cover")
        .unwrap()
        .send(Ok(cover()))
        .unwrap();
    let mut cancelled = covers.remove("waiting-cover").unwrap();
    wait_for(&mut state, |page| page.rows[0].artwork.is_some()).await;

    fixture
        .service
        .open(BrowseTarget::Album("ready".into()), "专辑".into())
        .unwrap();
    let (target, _, reply) = next(&mut fixture.pages).await;
    assert_eq!(target, BrowseTarget::Album("ready".into()));
    tokio::time::timeout(Duration::from_secs(3), cancelled.closed())
        .await
        .unwrap();
    reply.send(Ok(BrowsePage::default())).unwrap();
    wait_for(&mut state, |page| {
        page.target == Some(BrowseTarget::Album("ready".into()))
            && page.state == CatalogSearchState::Ready
    })
    .await;
    fixture.service.back().unwrap();
    let (url, reply) = next(&mut fixture.covers).await;
    assert_eq!(url, "waiting-cover");
    assert!(fixture.pages.try_recv().is_err());
    assert!(fixture.covers.try_recv().is_err());
    reply.send(Ok(cover())).unwrap();
    wait_for(&mut state, |page| {
        page.target == Some(BrowseTarget::Discovery)
            && page.rows.iter().all(|row| row.artwork.is_some())
    })
    .await;
    assert_eq!(state.borrow().rows.len(), 2);
    fixture.finish().await;
}

/// 读取下一页时，旧页中被取消的封面与新页封面一起补齐。
#[tokio::test]
async fn more_resumes_missing_covers_from_previous_pages() {
    let mut fixture = Fixture::new();
    let mut state = fixture.service.subscribe();
    fixture
        .service
        .open(BrowseTarget::Artist("artist".into()), "艺人".into())
        .unwrap();
    let (_, _, reply) = next(&mut fixture.pages).await;
    reply
        .send(Ok(BrowsePage {
            items: vec![hit("ready"), hit("waiting")],
            next_offset: Some(2),
        }))
        .unwrap();
    let mut covers = HashMap::from([
        next(&mut fixture.covers).await,
        next(&mut fixture.covers).await,
    ]);
    covers
        .remove("ready-cover")
        .unwrap()
        .send(Ok(cover()))
        .unwrap();
    let mut cancelled = covers.remove("waiting-cover").unwrap();
    wait_for(&mut state, |page| page.rows[0].artwork.is_some()).await;
    fixture.service.more().unwrap();
    let (target, offset, reply) = next(&mut fixture.pages).await;
    assert_eq!((target, offset), (BrowseTarget::Artist("artist".into()), 2));
    tokio::time::timeout(Duration::from_secs(3), cancelled.closed())
        .await
        .unwrap();
    reply
        .send(Ok(BrowsePage {
            items: vec![hit("new")],
            next_offset: None,
        }))
        .unwrap();
    let mut covers = HashMap::from([
        next(&mut fixture.covers).await,
        next(&mut fixture.covers).await,
    ]);
    assert_eq!(covers.len(), 2);
    for url in ["waiting-cover", "new-cover"] {
        covers.remove(url).unwrap().send(Ok(cover())).unwrap();
    }
    assert!(fixture.covers.try_recv().is_err());
    wait_for(&mut state, |page| {
        page.rows.len() == 3 && page.rows.iter().all(|row| row.artwork.is_some())
    })
    .await;
    assert_eq!(
        state
            .borrow()
            .rows
            .iter()
            .map(|row| row.external_id.as_str())
            .collect::<Vec<_>>(),
        ["ready", "waiting", "new"]
    );
    fixture.finish().await;
}

type RelatedReply = oneshot::Sender<Result<cestbon_domain::CollectionPage, CatalogFailure>>;
struct RelatedProbe {
    pages: mpsc::Sender<(BrowseTarget, u32, PageReply)>,
    related: mpsc::Sender<(BrowseTarget, RelatedReply)>,
}
impl CatalogProvider for RelatedProbe {
    fn browse(&self, target: BrowseTarget, offset: u32) -> BrowseFuture<'_> {
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            self.pages.send((target, offset, send)).await.unwrap();
            receive.await.unwrap()
        })
    }
    fn collection_page(&self, target: BrowseTarget) -> cestbon_domain::CollectionPageFuture<'_> {
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            self.related.send((target, send)).await.unwrap();
            receive.await.unwrap()
        })
    }
    fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn thumbnail(&self, _: String) -> ThumbnailFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
}

#[tokio::test]
async fn related_content_survives_later_tracks_and_failure_keeps_playable_page() {
    let (pages_send, mut pages) = mpsc::channel(8);
    let (related_send, mut related) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (service, task) = Collections::spawn(
        &Handle::current(),
        Some(Arc::new(RelatedProbe {
            pages: pages_send,
            related: related_send,
        })),
        done,
    );
    let mut state = service.subscribe();
    service
        .open(BrowseTarget::Album("first".into()), "第一张".into())
        .unwrap();
    let (_, _, tracks) = next(&mut pages).await;
    let (_, details) = next(&mut related).await;
    details
        .send(Ok(cestbon_domain::CollectionPage {
            metadata: "国语流行 · 2026年".into(),
            footer: "2首歌曲".into(),
            ..Default::default()
        }))
        .unwrap();
    wait_for(&mut state, |page| page.related_complete).await;
    tracks
        .send(Ok(BrowsePage {
            items: vec![hit("first-track")],
            next_offset: None,
        }))
        .unwrap();
    wait_for(&mut state, |page| page.state == CatalogSearchState::Ready).await;
    assert_eq!(state.borrow().metadata, "国语流行 · 2026年");
    assert_eq!(state.borrow().footer, "2首歌曲");
    service
        .open(BrowseTarget::Album("second".into()), "第二张".into())
        .unwrap();
    let (_, _, tracks) = next(&mut pages).await;
    let (_, details) = next(&mut related).await;
    tracks
        .send(Ok(BrowsePage {
            items: vec![hit("second-track")],
            next_offset: None,
        }))
        .unwrap();
    details.send(Err(CatalogFailure::Unavailable)).unwrap();
    wait_for(&mut state, |page| page.state == CatalogSearchState::Ready).await;
    assert_eq!(state.borrow().rows[0].external_id, "second-track");
    service.back().unwrap();
    wait_for(&mut state, |page| page.title == "第一张").await;
    assert!(state.borrow().related_complete);
    assert_eq!(state.borrow().metadata, "国语流行 · 2026年");
    assert!(related.try_recv().is_err());
    stop.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn opening_portrait_card_keeps_the_detail_square_cover() {
    let mut fixture = Fixture::new();
    let mut resource = hit("mix");
    let square = Arc::new(cover());
    resource.artwork = Some(square.clone());
    let poster = Arc::new(Thumbnail {
        width: 3,
        height: 4,
        rgba: vec![255; 48],
    });
    fixture
        .service
        .open_card(
            BrowseTarget::Playlist("mix".into()),
            FeedCard {
                title: "推荐歌单".into(),
                resource: Some(resource),
                artwork_url: Some("poster-cover".into()),
                artwork: Some(poster),
                ..Default::default()
            },
        )
        .unwrap();
    let (_, _, metadata) = next(&mut fixture.pages).await;
    let state = fixture.service.subscribe();
    let header = state.borrow().header.clone().unwrap();
    assert_eq!(header.artwork_url.as_deref(), Some("mix-cover"));
    assert!(Arc::ptr_eq(header.artwork.as_ref().unwrap(), &square));
    metadata.send(Ok(BrowsePage::default())).unwrap();
    let (url, response) = next(&mut fixture.covers).await;
    assert_eq!(url, "mix-cover");
    response.send(Ok(cover())).unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn artist_editorial_page_uses_only_shelf_cursors_and_restores_after_drilldown() {
    let (pages_send, mut pages) = mpsc::channel(8);
    let (related_send, mut related) = mpsc::channel(8);
    let (stop, done) = oneshot::channel();
    let (service, task) = Collections::spawn(
        &Handle::current(),
        Some(Arc::new(RelatedProbe {
            pages: pages_send,
            related: related_send,
        })),
        done,
    );
    let mut state = service.subscribe();
    let artist = BrowseTarget::Artist("101".into());
    service.open(artist.clone(), "艺人".into()).unwrap();
    let (_, reply) = next(&mut related).await;
    reply
        .send(Ok(cestbon_domain::CollectionPage {
            artist_banner_url: Some("banner".into()),
            related: FeedPage {
                sections: vec![cestbon_domain::FeedSection {
                    title: "歌曲排行".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
    wait_for(&mut state, |s| s.state == CatalogSearchState::Ready).await;
    assert!(state.borrow().next_offset.is_none());
    let chart = BrowseTarget::Editorial(
        "/v1/editorial/cn/canvas-shelves-collection/artists_101_default.marker.TopSongs".into(),
    );
    service.more().unwrap();
    service.open(chart.clone(), "歌曲排行".into()).unwrap();
    let (target, offset, page) = next(&mut pages).await;
    assert_eq!((target, offset), (chart, 0));
    let (_, reply) = next(&mut related).await;
    reply.send(Ok(Default::default())).unwrap();
    page.send(Ok(BrowsePage {
        items: vec![hit("1")],
        next_offset: Some(1),
    }))
    .unwrap();
    wait_for(&mut state, |s| s.next_offset == Some(1)).await;
    service.more().unwrap();
    service.more().unwrap();
    let (_, offset, mut page) = next(&mut pages).await;
    assert_eq!(offset, 1);
    service.back().unwrap();
    wait_for(&mut state, |s| s.target == Some(artist.clone())).await;
    page.closed().await;
    assert!(pages.try_recv().is_err());
    assert_eq!(state.borrow().artist_banner_url.as_deref(), Some("banner"));
    let _ = stop.send(());
    task.await.unwrap();
}
