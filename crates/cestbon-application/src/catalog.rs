//! Search is user initiated. Replacing the query cancels both metadata and thumbnail work.
mod collections;
mod feeds;
use crate::ApplicationError;
use cestbon_domain::{CatalogFailure, CatalogProvider, SearchHit};
pub use collections::{CollectionSnapshot, Collections};
pub use feeds::{FeedSnapshot, Feeds};
use std::{
    collections::HashMap,
    future::{Future, pending},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::Instant,
};
const SEARCH_LIMIT: u32 = 8; // per resource type, including top results
const MAX_QUERY_BYTES: usize = 4096;
const DEBOUNCE: Duration = Duration::from_millis(250);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(60);

/// Search state; no request is made while the text field is empty.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum CatalogSearchState {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed(CatalogFailure),
}
/// Ordered sections from the catalog. Cover failures leave usable metadata in place.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogSnapshot {
    pub query: String,
    pub state: CatalogSearchState,
    pub hits: Vec<SearchHit>,
    pub cover_errors: usize,
}
#[derive(Clone)]
pub struct CatalogService {
    pub collections: Collections,
    pub feeds: Feeds,
    provider: Option<Arc<dyn CatalogProvider>>,
    commands: mpsc::Sender<String>,
    state: watch::Receiver<CatalogSnapshot>,
}
impl CatalogService {
    /// 从卡片发起的播放与页面浏览互不覆盖，保持服务端曲序和重复项。
    pub async fn collection_tracks(
        &self,
        target: cestbon_domain::BrowseTarget,
    ) -> Result<Vec<cestbon_domain::Track>, CatalogFailure> {
        let provider = self.provider.as_ref().ok_or(CatalogFailure::Unavailable)?;
        tokio::time::timeout(SEARCH_TIMEOUT, async {
            let mut offset = 0;
            let mut tracks = Vec::new();
            loop {
                let page = provider.browse(target.clone(), offset).await?;
                tracks.extend(page.items.into_iter().filter_map(|hit| {
                    Some(hit.track?.with_artwork_url(hit.artwork_url.as_deref()))
                }));
                match page.next_offset {
                    Some(next) if next > offset => offset = next,
                    None if !tracks.is_empty() => return Ok(tracks),
                    _ => return Err(CatalogFailure::InvalidResponse),
                }
            }
        })
        .await
        .map_err(|_| CatalogFailure::TimedOut)?
    }
    pub async fn motion_artwork(
        &self,
        kind: cestbon_domain::CatalogKind,
        id: String,
        layout: cestbon_domain::FeedLayout,
    ) -> Result<Option<cestbon_domain::MotionArtwork>, CatalogFailure> {
        let provider = self.provider.as_ref().ok_or(CatalogFailure::Unavailable)?;
        tokio::time::timeout(
            Duration::from_secs(20),
            provider.motion_artwork(kind, id, layout),
        )
        .await
        .map_err(|_| CatalogFailure::TimedOut)?
    }
    /// 恢复队列时按歌曲身份读取封面，不更新搜索快照。
    pub async fn playing_artwork(
        &self,
        track: &cestbon_domain::TrackId,
    ) -> Result<Option<cestbon_domain::Thumbnail>, CatalogFailure> {
        let Some(id) = track.as_str().strip_prefix("apple-music:song:") else {
            return Ok(None);
        };
        let provider = self.provider.as_ref().ok_or(CatalogFailure::Unavailable)?;
        tokio::time::timeout(Duration::from_secs(30), async {
            let Some(hit) = provider.song(id.into()).await? else {
                return Ok(None);
            };
            if hit.track.as_ref().is_none_or(|found| found.id() != track) {
                return Err(CatalogFailure::InvalidResponse);
            }
            match hit.artwork_url {
                Some(url) => provider.artwork(url, 1024).await.map(Some),
                None => Ok(None),
            }
        })
        .await
        .map_err(|_| CatalogFailure::TimedOut)?
    }
    /// 资料库封面复用目录适配器的有界图像读取。
    pub async fn thumbnail(
        &self,
        url: String,
    ) -> Result<cestbon_domain::Thumbnail, CatalogFailure> {
        self.provider
            .as_ref()
            .ok_or(CatalogFailure::Unavailable)?
            .thumbnail(url)
            .await
    }
    pub async fn clear_cache(&self) -> Result<(), CatalogFailure> {
        self.provider
            .as_ref()
            .ok_or(CatalogFailure::Unavailable)?
            .clear_cache()
            .await
    }
    /// Changes when the shared artwork cache publishes new pixels.
    pub fn artwork_revision(&self) -> u64 {
        self.provider
            .as_ref()
            .map_or(0, |provider| provider.artwork_revision())
    }
    /// Keep current covers visible and revalidate requested URLs in the background.
    pub fn refresh_artwork(&self) {
        if let Some(provider) = &self.provider {
            provider.refresh_artwork();
        }
    }
    /// Replaces current input; clearing it cancels all page work.
    pub fn try_search(&self, query: String) -> Result<(), ApplicationError> {
        self.commands.try_send(query).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => ApplicationError::Busy,
            mpsc::error::TrySendError::Closed(_) => ApplicationError::Closed,
        })
    }
    pub fn snapshot(&self) -> CatalogSnapshot {
        self.state.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<CatalogSnapshot> {
        self.state.clone()
    }
}
pub struct CatalogRuntime {
    service: CatalogService,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<()>,
    close_collections: oneshot::Sender<()>,
    browse_task: JoinHandle<()>,
    close_feeds: oneshot::Sender<()>,
    feed_task: JoinHandle<()>,
}
impl CatalogRuntime {
    pub fn spawn(handle: &Handle, provider: Option<Arc<dyn CatalogProvider>>) -> Self {
        let (commands, mut rx) = mpsc::channel::<String>(8);
        let (publish, state) = watch::channel(CatalogSnapshot::default());
        let (shutdown, mut stop) = oneshot::channel();
        let (close_collections, browse_stop) = oneshot::channel();
        let (collections, browse_task) = Collections::spawn(handle, provider.clone(), browse_stop);
        let (close_feeds, feed_stop) = oneshot::channel();
        let (feeds, feed_task) = Feeds::spawn(handle, provider.clone(), feed_stop);
        let maintenance = provider.clone();
        let task=handle.spawn(async move {
            type Work=Pin<Box<dyn Future<Output=Result<(),CatalogFailure>>+Send>>;
            let mut work:Work=Box::pin(pending()); let mut limited:Option<(Instant,Duration)>=None;
            let mut artwork_tick = tokio::time::interval(Duration::from_millis(500));
            let mut artwork_revision = provider.as_ref().map_or(0, |provider| provider.artwork_revision());
            loop {tokio::select! {biased;
                _=&mut stop=>break,
                _ = artwork_tick.tick() => {
                    let revision = provider.as_ref().map_or(0, |provider| provider.artwork_revision());
                    if revision != artwork_revision && publish.borrow().state != CatalogSearchState::Loading {
                        artwork_revision = revision;
                        if let Some(provider) = provider.clone() {
                            let publish = publish.clone();
                            work = Box::pin(async move { refresh_covers(provider, publish, true).await; Ok(()) });
                        }
                    }
                }
                cmd=rx.recv()=>{
                    let Some(query)=cmd else {break};let query=query.trim().to_owned();work=Box::pin(pending());
                    let state=if query.is_empty(){CatalogSearchState::Idle}else if query.len()>MAX_QUERY_BYTES {CatalogSearchState::Failed(CatalogFailure::InvalidQuery)}
                    else if let Some((start,delay))=limited && start.elapsed()<delay {CatalogSearchState::Failed(CatalogFailure::RateLimited{retry_after:Some(delay.saturating_sub(start.elapsed()))})}
                    else if let Some(p)=provider.clone(){work=Box::pin(search(p,query.clone(),publish.clone()));CatalogSearchState::Loading}
                    else {CatalogSearchState::Failed(CatalogFailure::Unavailable)};
                    let previous = publish.borrow().clone();
                    let hits = if query == previous.query { previous.hits } else { Vec::new() };
                    publish.send_replace(CatalogSnapshot{state,query,hits,..Default::default()});
                }
                result=&mut work=>{
                    work=Box::pin(pending());if let Err(mut err)=result {
                        if let CatalogFailure::RateLimited{retry_after}=&mut err{let delay=retry_after.unwrap_or(Duration::from_secs(1)).max(Duration::from_secs(1));limited=Some((Instant::now(),delay));*retry_after=Some(delay);}
                        publish.send_modify(|s|s.state=CatalogSearchState::Failed(err));
                    }
                }
            }}
        });
        Self {
            service: CatalogService {
                commands,
                state,
                collections,
                feeds,
                provider: maintenance,
            },
            close_collections,
            close_feeds,
            feed_task,
            browse_task,
            shutdown,
            task,
        }
    }
    pub fn service(&self) -> CatalogService {
        self.service.clone()
    }
    pub async fn shutdown(self) -> Result<(), ApplicationError> {
        let _ = self.close_collections.send(());
        let _ = self.close_feeds.send(());
        let _ = self.shutdown.send(());
        self.browse_task
            .await
            .map_err(|_| ApplicationError::TaskFailed)?;
        self.feed_task
            .await
            .map_err(|_| ApplicationError::TaskFailed)?;
        self.task.await.map_err(|_| ApplicationError::TaskFailed)
    }
}
async fn search(
    provider: Arc<dyn CatalogProvider>,
    query: String,
    publish: watch::Sender<CatalogSnapshot>,
) -> Result<(), CatalogFailure> {
    tokio::time::sleep(DEBOUNCE).await;
    let mut hits = tokio::time::timeout(SEARCH_TIMEOUT, provider.search(query, SEARCH_LIMIT))
        .await
        .map_err(|_| CatalogFailure::TimedOut)??;
    hits.truncate((SEARCH_LIMIT * 6) as usize);
    let previous = publish.borrow().hits.clone();
    for hit in &mut hits {
        if hit.artwork.is_none() {
            hit.artwork = previous
                .iter()
                .find(|old| old.artwork_url == hit.artwork_url)
                .and_then(|old| old.artwork.clone());
        }
    }
    publish.send_modify(|s| {
        s.hits = hits;
        s.state = CatalogSearchState::Ready
    });
    refresh_covers(
        provider,
        publish,
        previous.iter().any(|hit| hit.artwork.is_some()),
    )
    .await;
    Ok(())
}

async fn refresh_covers(
    provider: Arc<dyn CatalogProvider>,
    publish: watch::Sender<CatalogSnapshot>,
    refresh: bool,
) {
    let urls = artwork_urls(&publish.borrow().hits, refresh);
    load_thumbnails(provider, urls, |indices, result| {
        publish.send_if_modified(|snapshot| {
            let mut changed = false;
            if let Ok(cover) = result {
                for index in indices {
                    if snapshot.hits[index].artwork.as_ref() != Some(&cover) {
                        snapshot.hits[index].artwork = Some(cover.clone());
                        changed = true;
                    }
                }
            } else {
                snapshot.cover_errors += 1;
                changed = true;
            }
            changed
        });
    })
    .await;
}

fn artwork_urls(hits: &[SearchHit], refresh: bool) -> Vec<(String, Vec<usize>)> {
    let mut by_url: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, hit) in hits.iter().enumerate() {
        if (refresh || hit.artwork.is_none())
            && let Some(url) = &hit.artwork_url
        {
            by_url.entry(url.clone()).or_default().push(index);
        }
    }
    let mut urls: Vec<_> = by_url.into_iter().collect();
    urls.sort_unstable_by_key(|(_, rows)| rows[0]);
    urls
}

async fn load_thumbnails(
    provider: Arc<dyn CatalogProvider>,
    urls: Vec<(String, Vec<usize>)>,
    mut publish: impl FnMut(Vec<usize>, Result<Arc<cestbon_domain::Thumbnail>, CatalogFailure>),
) {
    let mut urls = urls.into_iter();
    let mut jobs = JoinSet::new();
    loop {
        while jobs.len() < 4 {
            let Some((url, indices)) = urls.next() else {
                break;
            };
            let p = provider.clone();
            jobs.spawn(async move { (indices, p.thumbnail(url).await) });
        }
        match jobs.join_next().await {
            None => break,
            Some(Ok((indices, result))) => publish(indices, result.map(Arc::new)),
            Some(Err(_)) => publish(Vec::new(), Err(CatalogFailure::Unavailable)),
        }
    }
}
#[cfg(test)]
mod tests;
