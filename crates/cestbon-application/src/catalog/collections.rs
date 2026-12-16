//! Browsing is independent of search: opening a detail never issues the search
//! again. Replacing/leaving a page drops its in-flight request.
use super::*;
use cestbon_domain::{BrowseTarget, FeedCard, FeedPage, Track};
mod related;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectionSnapshot {
    pub title: String,
    pub target: Option<BrowseTarget>,
    pub rows: Arc<[SearchHit]>,
    pub next_offset: Option<u32>,
    pub has_parent: bool,
    pub parent_target: Option<BrowseTarget>,
    pub state: CatalogSearchState,
    pub header: Option<FeedCard>,
    pub header_artwork_complete: bool,
    pub related: FeedPage,
    pub artist_link: Option<(String, String)>,
    pub metadata: String,
    pub footer: String,
    pub backdrop: Option<String>,
    pub artist_banner_url: Option<String>,
    pub artist_banner: Option<Arc<cestbon_domain::Thumbnail>>,
    pub related_complete: bool,
}
enum Command {
    Open(BrowseTarget, String, Option<Box<FeedCard>>),
    More,
    Back,
    Clear,
}
#[derive(Clone)]
pub struct Collections {
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<CollectionSnapshot>,
}
impl Collections {
    pub(super) fn spawn(
        handle: &Handle,
        provider: Option<Arc<dyn CatalogProvider>>,
        stop: oneshot::Receiver<()>,
    ) -> (Self, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(8);
        let (publish, state) = watch::channel(Default::default());
        (
            Self {
                commands: tx,
                state,
            },
            handle.spawn(run(rx, publish, provider, stop)),
        )
    }
    fn send(&self, c: Command) -> Result<(), ApplicationError> {
        self.commands.try_send(c).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => ApplicationError::Busy,
            _ => ApplicationError::Closed,
        })
    }
    pub fn open(&self, target: BrowseTarget, title: String) -> Result<(), ApplicationError> {
        self.send(Command::Open(target, title, None))
    }
    /// Preserve the selected collection's own cover and editorial information through navigation.
    pub fn open_card(
        &self,
        target: BrowseTarget,
        mut card: FeedCard,
    ) -> Result<(), ApplicationError> {
        if let Some(hit) = &card.resource {
            if card.artwork_url != hit.artwork_url {
                card.artwork = hit.artwork.clone();
            } else if hit.artwork.is_some() {
                card.artwork.clone_from(&hit.artwork);
            }
            card.artwork_url.clone_from(&hit.artwork_url);
        }
        self.send(Command::Open(
            target,
            card.title.clone(),
            Some(Box::new(card)),
        ))
    }
    pub fn more(&self) -> Result<(), ApplicationError> {
        self.send(Command::More)
    }
    pub fn back(&self) -> Result<(), ApplicationError> {
        self.send(Command::Back)
    }
    pub fn clear(&self) -> Result<(), ApplicationError> {
        self.send(Command::Clear)
    }
    pub fn subscribe(&self) -> watch::Receiver<CollectionSnapshot> {
        self.state.clone()
    }
    pub fn song(&self, id: &str) -> Option<Track> {
        self.state
            .borrow()
            .rows
            .iter()
            .find(|r| r.external_id == id)?
            .track
            .clone()
    }
}
async fn run(
    mut rx: mpsc::Receiver<Command>,
    publish: watch::Sender<CollectionSnapshot>,
    provider: Option<Arc<dyn CatalogProvider>>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut history: Vec<(CollectionSnapshot, u64)> = Vec::new();
    type Work = Pin<Box<dyn Future<Output = Result<(), CatalogFailure>> + Send>>;
    let mut work: Work = Box::pin(pending());
    let mut related_work: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(pending());
    let mut rendered_revision = 0;
    let mut artwork_tick = tokio::time::interval(Duration::from_millis(500));
    let mut artwork_revision = provider
        .as_ref()
        .map_or(0, |provider| provider.artwork_revision());
    loop {
        tokio::select! {biased;
            _=&mut stop=>break,
            _ = artwork_tick.tick() => {
                let revision = provider.as_ref().map_or(0, |provider| provider.artwork_revision());
                if revision != artwork_revision && publish.borrow().state != CatalogSearchState::Loading {
                    artwork_revision = revision;
                    if let Some(provider) = provider.clone() {
                        let publish = publish.clone();
                        if publish.borrow().related_complete {
                            related_work = Box::pin(related::covers(provider.clone(), publish.clone(), true));
                        }
                        work = Box::pin(async move { complete_covers(provider, publish, true).await; Ok(()) });
                    }
                }
            }
            cmd=rx.recv()=>{
                let mut page = publish.borrow().clone();
                let offset=match cmd {
                    None=>break,
                    Some(Command::Clear)=>{history.clear();work=Box::pin(pending());related_work=Box::pin(pending()); page=Default::default();publish.send_replace(page.clone());continue;}
                    Some(Command::Back) => {
                        work = Box::pin(pending());
                        related_work = Box::pin(pending());
                        let (restored, revision) = history.pop().unwrap_or_default();
                        page = restored;
                        rendered_revision = revision;
                        let refresh = revision != artwork_revision;
                        publish.send_replace(page);
                        if let Some(provider) = provider.clone() {
                            let publish = publish.clone();
                            related_work = Box::pin(related::load(provider.clone(), publish.clone(), refresh));
                            work = Box::pin(async move {
                                complete_covers(provider, publish, refresh).await;
                                Ok(())
                            });
                        }
                        continue;
                    }
                    Some(Command::More)=>{if matches!(page.state,CatalogSearchState::Loading) {continue;}
                    if let Some(n)=page.next_offset {n}else if matches!(page.state,CatalogSearchState::Failed(_)){0}else{continue}}
                    Some(Command::Open(target,title,header))=>{
                        if matches!(target, BrowseTarget::Stations(_) | BrowseTarget::Discovery) {
                            history.clear();
                        } else if page.target.as_ref() != Some(&target) && page.target.is_some() && (page.state == CatalogSearchState::Ready || !page.rows.is_empty() || !page.related.sections.is_empty()) {
                            if page.state == CatalogSearchState::Loading { page.state = CatalogSearchState::Ready; }
                            history.push((page.clone(), rendered_revision));
                            while history.len() > 1 && (history.len() > 8 || history.iter().flat_map(|(page, _)| page.rows.iter())
                                .filter_map(|hit| hit.artwork.as_ref()).map(|art| art.rgba.len()).sum::<usize>() > 32 * 1024 * 1024) {
                                history.remove(0);
                            }
                        }
                        page=CollectionSnapshot{
                            target:Some(target), title, header:header.map(|card| *card), has_parent:!history.is_empty(),
                            parent_target: history.last().and_then(|(parent, _)| parent.target.clone()),
                            ..Default::default()
                        };0
                    }
                };
                let Some(target)=page.target.clone() else {continue;};
                let mut loading = page.clone();
                loading.state = CatalogSearchState::Loading;
                publish.send_replace(loading.clone());
                let artist = matches!(target,BrowseTarget::Artist(_));
                if offset == 0 {
                    related_work = match provider.clone() {
                        Some(provider) if !artist => Box::pin(related::load(provider, publish.clone(), false)),
                        _ => Box::pin(pending()),
                    };
                }
                let provider = provider.clone();
                let publish = publish.clone();
                let refresh_artwork = rendered_revision != artwork_revision;
                work = Box::pin(async move {
                    let provider = provider.ok_or(CatalogFailure::Unavailable)?;
                    if artist && offset == 0 {
                        // 艺人的编辑页自带歌曲排行和作品栏；只有无编辑内容时才分页展示专辑列表。
                        related::metadata(&provider, &publish).await;
                        if !publish.borrow().related.sections.is_empty() {
                            publish.send_modify(|page| page.state = CatalogSearchState::Ready);
                            related::covers(provider, publish, refresh_artwork).await;
                            return Ok(());
                        }
                    }
                    let data = tokio::time::timeout(SEARCH_TIMEOUT, provider.browse(target, offset))
                        .await.map_err(|_| CatalogFailure::TimedOut)??;
                    let mut rows = loading.rows.to_vec();
                    rows.extend(data.items);
                    publish.send_modify(|page| {
                        page.rows = rows.into();
                        page.next_offset = data.next_offset;
                        page.state = CatalogSearchState::Ready;
                    });
                    complete_covers(provider, publish, refresh_artwork).await;
                    Ok(())
                });
            }
            _ = &mut related_work => { related_work = Box::pin(pending()); }
            result=&mut work=>{
                work=Box::pin(pending());
                if result.is_ok() { rendered_revision = artwork_revision; }
                if let Err(error) = result {
                    publish.send_modify(|page| page.state = CatalogSearchState::Failed(error));
                }
            }
        }
    }
}

/// 返回页面和加载下一页后，补齐当前已显示内容中缺失的封面。
async fn complete_covers(
    provider: Arc<dyn CatalogProvider>,
    publish: watch::Sender<CollectionSnapshot>,
    refresh: bool,
) {
    if matches!(publish.borrow().target, Some(BrowseTarget::Artist(_)))
        && !publish.borrow().related.sections.is_empty()
    {
        return;
    }
    let fallback_url = {
        let page = publish.borrow();
        page.rows
            .first()
            .filter(|row| {
                page.header.is_none()
                    && row.kind == cestbon_domain::CatalogKind::Song
                    && (refresh || row.artwork.is_none())
            })
            .and_then(|row| row.artwork_url.clone())
    };
    if let Some(url) = fallback_url
        && let Ok(Ok(cover)) =
            tokio::time::timeout(Duration::from_secs(20), provider.artwork(url, 1024)).await
    {
        let cover = Arc::new(cover);
        publish.send_if_modified(|page| {
            if page.rows[0].artwork.as_ref() == Some(&cover) {
                return false;
            }
            Arc::make_mut(&mut page.rows)[0].artwork = Some(cover);
            true
        });
    }
    let header_url = {
        let page = publish.borrow();
        page.header
            .as_ref()
            .filter(|header| {
                refresh
                    || (!page.header_artwork_complete
                        && header
                            .artwork
                            .as_ref()
                            .is_none_or(|art| art.width.max(art.height) < 1024))
            })
            .and_then(|header| header.artwork_url.clone())
    };
    if let Some(url) = header_url
        && let Ok(Ok(cover)) =
            tokio::time::timeout(Duration::from_secs(20), provider.artwork(url, 1024)).await
    {
        let cover = Arc::new(cover);
        publish.send_if_modified(|page| {
            let mut changed = !page.header_artwork_complete;
            page.header_artwork_complete = true;
            if let Some(header) = &mut page.header
                && header.artwork.as_ref() != Some(&cover)
            {
                header.artwork = Some(cover.clone());
                if let Some(hit) = &mut header.resource {
                    hit.artwork = Some(cover.clone());
                }
                changed = true;
            }
            changed
        });
    }
    let mut urls = artwork_urls(&publish.borrow().rows, refresh);
    {
        let page = publish.borrow();
        for (_, indices) in &mut urls {
            indices.retain(|index| {
                matches!(page.target, Some(BrowseTarget::Playlist(_)))
                    || page.rows[*index].kind != cestbon_domain::CatalogKind::Song
                    || (page.header.is_none() && *index == 0 && page.rows[*index].artwork.is_none())
            });
        }
        urls.retain(|(_, indices)| !indices.is_empty());
    }
    if let Some(header) = &publish.borrow().header
        && header.artwork.is_none()
        && let Some(url) = &header.artwork_url
    {
        if let Some((_, indices)) = urls.iter_mut().find(|(existing, _)| existing == url) {
            indices.push(usize::MAX);
        } else {
            urls.insert(0, (url.clone(), vec![usize::MAX]));
        }
    }
    load_thumbnails(provider, urls, |indices, result| {
        if let Ok(cover) = result {
            publish.send_if_modified(|page| {
                let mut changed = false;
                for index in indices {
                    if index == usize::MAX {
                        if let Some(header) = &mut page.header
                            && header.artwork.as_ref() != Some(&cover)
                        {
                            header.artwork = Some(cover.clone());
                            if let Some(hit) = &mut header.resource {
                                hit.artwork = Some(cover.clone());
                            }
                            changed = true;
                        }
                    } else if page.rows[index].artwork.as_ref() != Some(&cover) {
                        Arc::make_mut(&mut page.rows)[index].artwork = Some(cover.clone());
                        changed = true;
                    }
                }
                changed
            });
        }
    })
    .await;
}

#[cfg(test)]
mod tests;
