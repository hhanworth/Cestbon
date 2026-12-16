use super::*;
use cestbon_domain::{CatalogKind, CatalogSearchFuture, Thumbnail, ThumbnailFuture};
type Answer = oneshot::Sender<Result<Vec<SearchHit>, CatalogFailure>>;
type Cover = oneshot::Sender<Result<Thumbnail, CatalogFailure>>;
struct Probe(
    mpsc::Sender<(String, Answer)>,
    mpsc::Sender<(String, Cover)>,
);
impl CatalogProvider for Probe {
    fn browse(&self, _: cestbon_domain::BrowseTarget, _: u32) -> cestbon_domain::BrowseFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn search(&self, q: String, limit: u32) -> CatalogSearchFuture<'_> {
        assert_eq!(limit, SEARCH_LIMIT);
        Box::pin(async move {
            let (a, b) = oneshot::channel();
            self.0.send((q, a)).await.unwrap();
            b.await.unwrap()
        })
    }
    fn thumbnail(&self, u: String) -> ThumbnailFuture<'_> {
        Box::pin(async move {
            let (a, b) = oneshot::channel();
            self.1.send((u, a)).await.unwrap();
            b.await.unwrap()
        })
    }
}
type Requests<T> = mpsc::Receiver<(String, T)>;
fn start() -> (CatalogRuntime, Requests<Answer>, Requests<Cover>) {
    let (a, b) = mpsc::channel(8);
    let (c, d) = mpsc::channel(8);
    (
        CatalogRuntime::spawn(&Handle::current(), Some(Arc::new(Probe(a, c)))),
        b,
        d,
    )
}
fn hit(id: &str) -> SearchHit {
    SearchHit {
        external_id: id.into(),
        track: None,
        title: id.into(),
        subtitle: String::new(),
        kind: CatalogKind::Song,
        top: false,
        share_url: None,
        artwork_url: Some("one-cover".into()),
        artwork: None,
    }
}
#[tokio::test(start_paused = true)]
async fn idle_debounce_order_cover_reuse_and_cancel() {
    let (rt, mut req, mut covers) = start();
    let svc = rt.service();
    let mut updates = svc.subscribe();
    assert!(req.try_recv().is_err());
    svc.try_search("aa".into()).unwrap();
    svc.try_search("  bb  ".into()).unwrap();
    let (q, old) = req.recv().await.unwrap();
    assert_eq!(q, "bb");
    svc.try_search("cc".into()).unwrap();
    let (_, a) = req.recv().await.unwrap();
    assert!(old.is_closed());
    a.send(Ok(vec![hit("9"), hit("1")])).unwrap();
    let (_, cover) = covers.recv().await.unwrap();
    assert!(covers.try_recv().is_err());
    assert_eq!(svc.snapshot().hits[0].external_id, "9");
    cover
        .send(Ok(Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }))
        .unwrap();
    updates
        .wait_for(|s| s.hits.get(1).is_some_and(|h| h.artwork.is_some()))
        .await
        .unwrap();
    svc.try_search("dd".into()).unwrap();
    req.recv()
        .await
        .unwrap()
        .1
        .send(Ok(vec![hit("stale")]))
        .unwrap();
    let (_, old) = covers.recv().await.unwrap();
    svc.try_search(String::new()).unwrap();
    updates
        .wait_for(|s| s.state == CatalogSearchState::Idle)
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(old.is_closed());
    assert!(svc.snapshot().hits.is_empty());
    rt.shutdown().await.unwrap();
}
#[tokio::test(start_paused = true)]
async fn deadline_rate_limit_and_empty_states() {
    let (rt, mut req, _) = start();
    let svc = rt.service();
    let mut rx = svc.subscribe();
    svc.try_search("a".into()).unwrap();
    let (_, a) = req.recv().await.unwrap();
    rx.wait_for(|s| s.state == CatalogSearchState::Failed(CatalogFailure::TimedOut))
        .await
        .unwrap();
    assert!(a.is_closed());
    svc.try_search("b".into()).unwrap();
    req.recv()
        .await
        .unwrap()
        .1
        .send(Err(CatalogFailure::RateLimited {
            retry_after: Some(Duration::from_secs(5)),
        }))
        .unwrap();
    rx.wait_for(|s| {
        matches!(
            s.state,
            CatalogSearchState::Failed(CatalogFailure::RateLimited { .. })
        )
    })
    .await
    .unwrap();
    svc.try_search("x".into()).unwrap();
    rx.wait_for(|s| s.query == "x").await.unwrap();
    assert!(req.try_recv().is_err());
    tokio::time::advance(Duration::from_secs(6)).await;
    svc.try_search("x".into()).unwrap();
    req.recv().await.unwrap().1.send(Ok(vec![])).unwrap();
    rx.wait_for(|s| s.state == CatalogSearchState::Ready && s.hits.is_empty())
        .await
        .unwrap();
    rt.shutdown().await.unwrap();
}

struct PlayingCover;
impl CatalogProvider for PlayingCover {
    fn search(&self, _: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async { Ok(vec![]) })
    }
    fn browse(&self, _: cestbon_domain::BrowseTarget, _: u32) -> cestbon_domain::BrowseFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    fn song(&self, id: String) -> cestbon_domain::CatalogSongFuture<'_> {
        Box::pin(async move {
            let mut result = hit(&id);
            result.track = Some(
                cestbon_domain::Track::new(
                    cestbon_domain::TrackId::new(format!("apple-music:song:{id}")).unwrap(),
                    "夜航",
                )
                .unwrap(),
            );
            Ok(Some(result))
        })
    }
    fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
        assert_eq!(url, "one-cover");
        Box::pin(async {
            Ok(Thumbnail {
                width: 1,
                height: 1,
                rgba: vec![25, 50, 75, 255],
            })
        })
    }
}
#[tokio::test]
async fn restored_track_cover_does_not_replace_search_state() {
    let runtime = CatalogRuntime::spawn(&Handle::current(), Some(Arc::new(PlayingCover)));
    let service = runtime.service();
    let before = service.snapshot();
    let track = cestbon_domain::TrackId::new("apple-music:song:42").unwrap();
    let cover = service.playing_artwork(&track).await.unwrap().unwrap();
    assert_eq!(cover.rgba, [25, 50, 75, 255]);
    assert_eq!(service.snapshot(), before);
    assert!(
        service
            .playing_artwork(&cestbon_domain::TrackId::new("local:/music.wav").unwrap())
            .await
            .unwrap()
            .is_none()
    );
    runtime.shutdown().await.unwrap();
}
