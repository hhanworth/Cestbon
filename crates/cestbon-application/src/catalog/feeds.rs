//! Recommendation pages retain session content independently of search/detail.
use super::*;
use cestbon_domain::{FeedPage, FeedTarget};
use std::collections::{HashSet, VecDeque};

const CACHE_CAPACITY: usize = 8;
const CACHE_LIFETIME: Duration = Duration::from_secs(5 * 60);
const CACHE_ARTWORK_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FeedSnapshot {
    pub target: Option<FeedTarget>,
    pub title: String,
    pub page: FeedPage,
    pub state: CatalogSearchState,
    pub parent: Option<FeedTarget>,
    pub cover_errors: usize,
    pub initial_covers_ready: bool,
}
enum Command {
    Open(FeedTarget, String),
    OpenCached(FeedTarget, String),
    Refresh,
    Back,
    Clear,
}
#[derive(Clone)]
pub struct Feeds {
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<FeedSnapshot>,
    visible: watch::Sender<Vec<String>>,
}
impl Feeds {
    pub(super) fn spawn(
        handle: &Handle,
        provider: Option<Arc<dyn CatalogProvider>>,
        stop: oneshot::Receiver<()>,
    ) -> (Self, JoinHandle<()>) {
        let (commands, rx) = mpsc::channel(8);
        let (publish, state) = watch::channel(Default::default());
        let (visible, visible_rx) = watch::channel(Vec::new());
        (
            Self {
                commands,
                state,
                visible,
            },
            handle.spawn(run(rx, publish, provider, stop, visible_rx)),
        )
    }
    /// Only visible cards own decoded pixels; updates coalesce during scrolling.
    pub fn visible_artwork(&self, keys: Vec<String>) {
        self.visible.send_if_modified(|current| {
            if *current == keys {
                return false;
            }
            *current = keys;
            true
        });
    }
    fn send(&self, command: Command) -> Result<(), ApplicationError> {
        self.commands.try_send(command).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => ApplicationError::Busy,
            _ => ApplicationError::Closed,
        })
    }
    /// Reuses recent session content; stale content stays visible while it is refreshed.
    pub fn open(&self, target: FeedTarget, title: String) -> Result<(), ApplicationError> {
        self.send(Command::Open(target, title))
    }
    /// Restores a page while account restoration is still in progress; does not request metadata online.
    pub fn open_cached(&self, target: FeedTarget, title: String) -> Result<(), ApplicationError> {
        self.send(Command::OpenCached(target, title))
    }
    /// Requests fresh metadata regardless of the session cache age.
    pub fn refresh(&self) -> Result<(), ApplicationError> {
        self.send(Command::Refresh)
    }
    pub fn back(&self) -> Result<(), ApplicationError> {
        self.send(Command::Back)
    }
    /// Cancels work and removes visible, cached, and historical account content.
    pub fn clear(&self) -> Result<(), ApplicationError> {
        self.send(Command::Clear)
    }
    pub fn snapshot(&self) -> FeedSnapshot {
        self.state.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<FeedSnapshot> {
        self.state.clone()
    }
}

#[derive(Clone)]
struct CachedPage {
    target: FeedTarget,
    page: FeedPage,
    fetched_at: Instant,
    cover_errors: usize,
    artwork_revision: u64,
}

#[derive(Default)]
struct PageCache(VecDeque<CachedPage>);
impl PageCache {
    fn remember(
        &mut self,
        snapshot: &FeedSnapshot,
        fetched_at: Option<Instant>,
        artwork_revision: u64,
    ) {
        let (Some(target), Some(fetched_at)) = (&snapshot.target, fetched_at) else {
            return;
        };
        self.0.retain(|entry| &entry.target != target);
        self.0.push_back(CachedPage {
            target: target.clone(),
            page: snapshot.page.clone(),
            fetched_at,
            cover_errors: snapshot.cover_errors,
            artwork_revision,
        });
        while self.0.len() > 1
            && (self.0.len() > CACHE_CAPACITY
                || self
                    .0
                    .iter()
                    .flat_map(|page| &page.page.sections)
                    .flat_map(|section| &section.items)
                    .filter_map(|card| card.artwork.as_ref())
                    .map(|art| art.rgba.len())
                    .sum::<usize>()
                    > CACHE_ARTWORK_BYTES)
        {
            self.0.pop_front();
        }
    }

    fn get(&mut self, target: &FeedTarget) -> Option<CachedPage> {
        let index = self.0.iter().position(|entry| &entry.target == target)?;
        let entry = self.0.remove(index)?;
        self.0.push_back(entry.clone());
        Some(entry)
    }
}

enum Loaded {
    Page(FeedPage),
    Covers,
}
type Work = Pin<Box<dyn Future<Output = Result<Loaded, CatalogFailure>> + Send>>;

fn cover_work(
    provider: Option<Arc<dyn CatalogProvider>>,
    publish: watch::Sender<FeedSnapshot>,
    visible: Vec<String>,
    refresh: bool,
) -> Work {
    Box::pin(async move {
        let provider = provider.ok_or(CatalogFailure::Unavailable)?;
        complete_covers(provider, publish, visible, refresh).await;
        Ok(Loaded::Covers)
    })
}

async fn run(
    mut rx: mpsc::Receiver<Command>,
    publish: watch::Sender<FeedSnapshot>,
    provider: Option<Arc<dyn CatalogProvider>>,
    mut stop: oneshot::Receiver<()>,
    mut visible: watch::Receiver<Vec<String>>,
) {
    // Navigation stores identities only; the bounded cache owns page contents and shared covers.
    let mut history: Vec<(FeedTarget, String)> = Vec::new();
    let mut cache = PageCache::default();
    let mut fetched_at = None;
    let mut work: Work = Box::pin(pending());
    let mut artwork: Work = Box::pin(pending());
    let mut covers = VecDeque::<(String, Arc<cestbon_domain::Thumbnail>)>::new();
    let mut artwork_tick = tokio::time::interval(Duration::from_millis(500));
    let mut rendered_revision = 0;
    let mut artwork_revision = provider
        .as_ref()
        .map_or(0, |provider| provider.artwork_revision());
    loop {
        tokio::select! { biased;
            _ = &mut stop => break,
            _ = artwork_tick.tick() => {
                let revision = provider.as_ref().map_or(0, |provider| provider.artwork_revision());
                if revision != artwork_revision && !publish.borrow().page.sections.is_empty() {
                    artwork_revision = revision;
                    covers.clear();
                    let keys = artwork_keys(&publish.borrow(), &visible.borrow());
                    artwork = cover_work(provider.clone(), publish.clone(), keys, true);
                }
            },
            result = visible.changed() => {
                if result.is_err() { break; }
                if publish.borrow().page.sections.is_empty() { continue; }
                let keys = artwork_keys(&publish.borrow(), &visible.borrow());
                let wanted: HashSet<_> = keys.iter().map(String::as_str).collect();
                publish.send_if_modified(|snapshot| {
                    let mut changed = false;
                    for card in snapshot.page.sections.iter_mut().flat_map(|s| &mut s.items) {
                        let visible = wanted.contains(card.key.as_str());
                        if visible == card.artwork.is_some() { continue; }
                        if visible {
                            let Some(url) = &card.artwork_url else { continue };
                            let Some((_, art)) = covers.iter().find(|(key, _)| key == url) else { continue };
                            card.artwork = Some(art.clone());
                        } else if let Some(art) = card.artwork.take()
                            && let Some(url) = &card.artwork_url
                        {
                            covers.retain(|(key, _)| key != url);
                            covers.push_back((url.clone(), art));
                        }
                        changed = true;
                        if let Some(hit) = &mut card.resource && hit.artwork_url == card.artwork_url { hit.artwork.clone_from(&card.artwork); }
                    }
                    changed
                });
                while covers.iter().map(|(_,art)| art.rgba.len()).sum::<usize>() > CACHE_ARTWORK_BYTES { covers.pop_front(); }
                artwork = cover_work(provider.clone(),publish.clone(),keys, rendered_revision != artwork_revision);
            },
            command = rx.recv() => {
                let Some(command) = command else { break; };
                let mut current = publish.borrow().clone();
                let was_visible = current.initial_covers_ready && match &command {
                    Command::Refresh => true,
                    Command::Open(target, _) | Command::OpenCached(target, _) => current.target.as_ref() == Some(target),
                    _ => false,
                };
                if matches!(&command, Command::Open(target, _) if current.target.as_ref() == Some(target))
                    && current.state == CatalogSearchState::Loading
                {
                    continue;
                }
                work = Box::pin(pending());
                artwork = Box::pin(pending());
                // Save the latest covers on navigation, not a full page clone per scroll.
                cache.remember(&current, fetched_at, rendered_revision);
                let force = matches!(command, Command::Refresh);
                let online = !matches!(command, Command::OpenCached(..));
                match command {
                    Command::Clear => {
                        history.clear();
                        cache.0.clear();
                        covers.clear();
                        fetched_at = None;
                        publish.send_replace(Default::default());
                        if let Some(provider) = &provider { provider.clear_personal_feed_cache().await; }
                        continue;
                    },
                    Command::Back => {
                        current = history.pop().map_or_else(FeedSnapshot::default, |(target, title)| FeedSnapshot {
                            target: Some(target), title, ..Default::default()
                        });
                    },
                    Command::Refresh => {
                        if let Some(provider) = &provider { provider.refresh_artwork(); }
                    },
                    Command::Open(target, title) | Command::OpenCached(target, title) => {
                        if matches!(target, FeedTarget::Page(_)) {
                            if let Some(previous) = &current.target && previous != &target {
                                history.push((previous.clone(), current.title.clone()));
                            }
                        } else { history.clear(); }
                        current = FeedSnapshot { target: Some(target), title, ..Default::default() };
                    }
                }
                current.parent = history.last().map(|(target, _)| target.clone());
                fetched_at = None;
                let Some(target) = current.target.clone() else { publish.send_replace(current); continue; };
                if let Some(cached) = cache.get(&target) {
                    rendered_revision = cached.artwork_revision;
                    current.page = cached.page;
                    current.cover_errors = cached.cover_errors;
                    fetched_at = Some(cached.fetched_at);
                    current.initial_covers_ready = was_visible || first_covers_ready(&current.page);
                    if !online || (!force && cached.fetched_at.elapsed() < CACHE_LIFETIME) {
                        current.state = CatalogSearchState::Ready;
                        current.cover_errors = 0;
                        publish.send_replace(current);
                        artwork = cover_work(provider.clone(), publish.clone(), initial_artwork(&publish.borrow(), &visible.borrow()), cached.artwork_revision != artwork_revision);
                        continue;
                    }
                }
                if current.page.sections.is_empty()
                    && let Some(provider) = &provider
                    && let Ok(page) = provider.cached_feed(target.clone()).await
                {
                    current.page = page;
                    fetched_at = Some(Instant::now() - CACHE_LIFETIME);
                }
                current.initial_covers_ready = was_visible || first_covers_ready(&current.page);
                current.state = if online { CatalogSearchState::Loading } else if current.page.sections.is_empty() { CatalogSearchState::Idle } else { CatalogSearchState::Ready };
                let initial = initial_artwork(&current, &visible.borrow());
                publish.send_replace(current);
                artwork = cover_work(provider.clone(), publish.clone(), initial, false);
                if online {
                    let provider = provider.clone();
                    work = Box::pin(async move {
                        let provider = provider.ok_or(CatalogFailure::Unavailable)?;
                        tokio::time::timeout(SEARCH_TIMEOUT, provider.feed(target)).await
                            .map_err(|_| CatalogFailure::TimedOut)?.map(Loaded::Page)
                    });
                }
            },
            result = &mut artwork => {
                artwork = Box::pin(pending());
                if let Ok(Loaded::Covers) = result {
                    rendered_revision = artwork_revision;
                    publish.send_if_modified(|snapshot| {
                        let ready = first_covers_ready(&snapshot.page)
                            || (snapshot.cover_errors > 0 && !snapshot.page.sections.is_empty());
                        if ready && !snapshot.initial_covers_ready { snapshot.initial_covers_ready = true; true } else { false }
                    });
                }
            },
            result = &mut work => {
                work = Box::pin(pending());
                match result {
                    Ok(Loaded::Page(mut page)) => {
                        if page.personalization_error == Some(CatalogFailure::Unauthorized)
                            && matches!(publish.borrow().target, Some(FeedTarget::Home { personalized: true }))
                        {
                            publish.send_modify(|snapshot| snapshot.state = CatalogSearchState::Failed(CatalogFailure::Unauthorized));
                            continue;
                        }
                        let refresh = publish.borrow().page.sections.iter().flat_map(|section| &section.items).any(|card| card.artwork.is_some());
                        fetched_at = Some(Instant::now());
                        publish.send_modify(|snapshot| {
                            let previous: HashMap<_, _> = snapshot.page.sections.iter().flat_map(|section| &section.items)
                                .filter_map(|card| Some((card.artwork_url.as_deref()?, card.artwork.clone()?)))
                                .collect();
                            for card in page.sections.iter_mut().flat_map(|section| &mut section.items) {
                                if card.artwork.is_none() && let Some(url) = &card.artwork_url {
                                    card.artwork = previous.get(url.as_str()).cloned();
                                }
                                if let Some(hit) = &mut card.resource && hit.artwork_url == card.artwork_url { hit.artwork.clone_from(&card.artwork); }
                            }
                            snapshot.initial_covers_ready |= first_covers_ready(&page);
                            snapshot.page = page;
                            snapshot.state = CatalogSearchState::Ready;
                            snapshot.cover_errors = 0;
                        });
                        cache.remember(&publish.borrow(), fetched_at, rendered_revision);
                        artwork = cover_work(provider.clone(), publish.clone(), initial_artwork(&publish.borrow(), &visible.borrow()), refresh);
                    },
                    Ok(Loaded::Covers) => {},
                    Err(error) => publish.send_modify(|page| page.state = CatalogSearchState::Failed(error)),
                }
            }
        }
    }
}

const FIRST_SCREEN: usize = 4;
fn first_covers_ready(page: &FeedPage) -> bool {
    !page.sections.is_empty()
        && page.sections[0]
            .items
            .iter()
            .take(FIRST_SCREEN)
            .all(|card| card.artwork_url.is_none() || card.artwork.is_some())
}
fn artwork_keys(snapshot: &FeedSnapshot, visible: &[String]) -> Vec<String> {
    if snapshot.initial_covers_ready {
        visible.to_vec()
    } else {
        initial_artwork(snapshot, visible)
    }
}

fn initial_artwork(snapshot: &FeedSnapshot, visible: &[String]) -> Vec<String> {
    let mut keys = visible.to_vec();
    if matches!(snapshot.target, Some(FeedTarget::Home { .. }))
        && (!snapshot.initial_covers_ready
            || !snapshot
                .page
                .sections
                .iter()
                .flat_map(|section| &section.items)
                .any(|card| visible.contains(&card.key)))
    {
        for (index, section) in snapshot.page.sections.iter().take(2).enumerate() {
            for card in section.items.iter().take(if index == 0 { 5 } else { 6 }) {
                if card.artwork_url.is_some() && !keys.contains(&card.key) {
                    keys.push(card.key.clone());
                }
            }
        }
    }
    keys
}

async fn complete_covers(
    provider: Arc<dyn CatalogProvider>,
    publish: watch::Sender<FeedSnapshot>,
    visible: Vec<String>,
    refresh: bool,
) {
    let mut slots = Vec::new();
    let mut pending_first = [false; FIRST_SCREEN];
    let wanted: HashSet<_> = visible.iter().map(String::as_str).collect();
    let mut urls: HashMap<String, Vec<usize>> = HashMap::new();
    for (section, shelf) in publish.borrow().page.sections.iter().enumerate() {
        for (item, card) in shelf.items.iter().enumerate() {
            if (refresh || card.artwork.is_none())
                && wanted.contains(card.key.as_str())
                && let Some(url) = &card.artwork_url
            {
                if section == 0 && item < FIRST_SCREEN && card.artwork.is_none() {
                    pending_first[item] = true;
                }
                urls.entry(url.clone()).or_default().push(slots.len());
                slots.push((section, item));
            }
        }
    }
    let mut urls: Vec<_> = urls.into_iter().collect();
    urls.sort_unstable_by_key(|(_, indices)| indices[0]);
    load_thumbnails(provider, urls, |indices, result| {
        publish.send_if_modified(|snapshot| {
            let mut changed = false;
            for &index in &indices {
                let (section, item) = slots[index];
                if section == 0 && item < FIRST_SCREEN {
                    pending_first[item] = false;
                }
            }
            if !snapshot.initial_covers_ready
                && matches!(snapshot.target, Some(FeedTarget::Home { .. }))
                && !pending_first.contains(&true)
            {
                snapshot.initial_covers_ready = true;
                changed = true;
            }
            match result {
                Ok(ref cover) => {
                    for index in indices {
                        let (section, item) = slots[index];
                        let card = &mut snapshot.page.sections[section].items[item];
                        if card.artwork.as_ref() != Some(cover) {
                            card.artwork = Some(cover.clone());
                            if let Some(hit) = &mut card.resource
                                && hit.artwork_url == card.artwork_url
                            {
                                hit.artwork = Some(cover.clone());
                            }
                            changed = true;
                        }
                    }
                    snapshot.initial_covers_ready |= first_covers_ready(&snapshot.page);
                }
                Err(_) => {
                    snapshot.cover_errors += 1;
                    changed = true;
                }
            }
            changed
        });
    })
    .await;
}

#[cfg(test)]
mod tests;
