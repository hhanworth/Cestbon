//! Apple catalog and account use cases with optional in-process native support.
pub mod account;
pub mod library;
pub mod playback;
use cestbon_apple_catalog::{AlbumPage, ArtistPage, CatalogError, WebCatalogClient};
/// In-process runtime; loading it does not enable account or playback capabilities.
pub use cestbon_apple_native as native;
use cestbon_domain::{
    CatalogFailure, CatalogProvider, CatalogSearchFuture, ThumbnailFuture, Track,
};
use cestbon_token::{WebPlayerSource, WebPlayerTokenManager};

/// One web-player credential manager is shared by the catalog use cases.
#[derive(Clone)]
pub struct NativeBridge {
    web: WebCatalogClient<WebPlayerSource>,
}
/// 目录查询参数。
pub enum CatalogQuery<'a> {
    Album(&'a str),
    Artist(&'a str),
    TopSongs(u32),
    Search(&'a str, u32),
}
/// 目录查询返回的专辑、艺人或歌曲元数据。
pub enum CatalogPage {
    Album(AlbumPage),
    Artist(ArtistPage),
    Songs(Vec<Track>),
}
/// Describes the configured data path, not an assertion of account entitlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    OptionalNativeRuntime,
    WebPlayerCredential,
    NativeAccountRequired,
    NativeSubscriptionRequired,
}
#[derive(Debug, Eq, PartialEq)]
pub struct Capability {
    pub name: &'static str,
    pub state: Availability,
}
impl NativeBridge {
    /// 配置网页目录客户端，凭据在查询时获取。
    pub fn new(storefront: &str) -> Result<Self, CatalogError> {
        let source = WebPlayerSource::new(storefront).map_err(CatalogError::Token)?;
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".cache"))
            });
        let public_feed = cache
            .as_ref()
            .map(|root| root.join("cestbon/feed-cache.json"));
        let personal_feed = std::env::var_os("XDG_STATE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|root| std::path::PathBuf::from(root).join(".local/state"))
            })
            .map(|root| root.join("cestbon/apple-account/feed-cache.json"));
        let tokens = match cache {
            Some(cache) => WebPlayerTokenManager::with_clock_and_cache(
                source,
                cestbon_token::SystemClock,
                cache.join("cestbon/tokens/web-player.jwt"),
            ),
            None => WebPlayerTokenManager::new(source),
        };
        Ok(Self {
            web: WebCatalogClient::new(tokens, storefront)?
                .with_feed_cache(public_feed, personal_feed),
        })
    }
    /// Offline diagnostics describe prerequisites without loading a user's account.
    pub fn capabilities() -> [Capability; 6] {
        use Availability::*;
        [
            ("catalog.web_search", WebPlayerCredential),
            ("library", NativeAccountRequired),
            ("lyrics", NativeAccountRequired),
            ("authorization", OptionalNativeRuntime),
            ("playback", NativeSubscriptionRequired),
            ("abi_probe", OptionalNativeRuntime),
        ]
        .map(|(name, state)| Capability { name, state })
    }
    /// 使用共享的网页目录凭据查询。
    pub async fn query(&self, query: CatalogQuery<'_>) -> Result<CatalogPage, CatalogError> {
        match query {
            CatalogQuery::Album(id) => self.web.album(id).await.map(CatalogPage::Album),
            CatalogQuery::Artist(id) => self.web.artist(id).await.map(CatalogPage::Artist),
            CatalogQuery::TopSongs(n) => self.web.top_songs(n).await.map(CatalogPage::Songs),
            CatalogQuery::Search(term, n) => {
                self.web.search_songs(term, n).await.map(CatalogPage::Songs)
            }
        }
    }
}
fn personal_result<T>(
    runtime: &native::NativeRuntime,
    access: &native::LibraryAccess,
    result: Result<T, CatalogError>,
) -> Result<T, CatalogFailure> {
    if matches!(&result, Err(CatalogError::HttpStatus { status, .. }) if matches!(status.as_u16(), 401 | 403))
    {
        runtime.invalidate_library_access(access);
    }
    result.map_err(CatalogFailure::from)
}

impl CatalogProvider for NativeBridge {
    fn clear_personal_feed_cache(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.web.clear_personal_feed_cache().await;
        })
    }
    fn cached_feed(&self, target: cestbon_domain::FeedTarget) -> cestbon_domain::FeedFuture<'_> {
        Box::pin(async move {
            self.web
                .cached_feed(target)
                .await
                .ok_or(CatalogFailure::Unavailable)
        })
    }
    fn collection_page(
        &self,
        target: cestbon_domain::BrowseTarget,
    ) -> cestbon_domain::CollectionPageFuture<'_> {
        Box::pin(async move {
            if let cestbon_domain::BrowseTarget::Playlist(id) = &target
                && id.starts_with("pl.pm-")
            {
                let runtime =
                    native::NativeRuntime::shared().map_err(|_| CatalogFailure::Unavailable)?;
                let access = runtime
                    .library_access()
                    .await
                    .map_err(|_| CatalogFailure::Unauthorized)?;
                let result = self
                    .web
                    .personal_collection_page(
                        id,
                        &access.application_token,
                        &access.music_user_token,
                    )
                    .await;
                return personal_result(&runtime, &access, result);
            }
            self.web
                .collection_page(target)
                .await
                .map_err(CatalogFailure::from)
        })
    }

    fn motion_artwork(
        &self,
        kind: cestbon_domain::CatalogKind,
        id: String,
        layout: cestbon_domain::FeedLayout,
    ) -> cestbon_domain::MotionArtworkFuture<'_> {
        Box::pin(async move {
            if kind == cestbon_domain::CatalogKind::Playlist && id.starts_with("pl.pm-") {
                let runtime =
                    native::NativeRuntime::shared().map_err(|_| CatalogFailure::Unavailable)?;
                let access = runtime
                    .library_access()
                    .await
                    .map_err(|_| CatalogFailure::Unauthorized)?;
                let result = self
                    .web
                    .personal_motion_artwork(
                        &id,
                        layout,
                        &access.application_token,
                        &access.music_user_token,
                    )
                    .await;
                return personal_result(&runtime, &access, result);
            }
            self.web
                .motion_artwork(kind, &id, layout)
                .await
                .map_err(CatalogFailure::from)
        })
    }
    fn feed(&self, target: cestbon_domain::FeedTarget) -> cestbon_domain::FeedFuture<'_> {
        Box::pin(async move {
            if target == (cestbon_domain::FeedTarget::Home { personalized: true }) {
                let personal = async {
                    let started = std::time::Instant::now();
                    let runtime =
                        native::NativeRuntime::shared().map_err(|_| CatalogFailure::Unavailable)?;
                    let access = runtime
                        .library_access()
                        .await
                        .map_err(|_| CatalogFailure::Unauthorized)?;
                    tracing::debug!(target: "cestbon::home", authorization_ms = started.elapsed().as_millis() as u64);
                    let result = self
                        .web
                        .personalized(&access.application_token, &access.music_user_token)
                        .await;
                    if result.as_ref().is_ok_and(|page| {
                        page.personalization_error == Some(CatalogFailure::Unauthorized)
                    }) {
                        runtime.invalidate_library_access(&access);
                    }
                    personal_result(&runtime, &access, result)
                }
                .await;
                return personal.and_then(|page| {
                    if page.sections.is_empty() {
                        Err(CatalogFailure::InvalidResponse)
                    } else {
                        Ok(page)
                    }
                });
            }
            self.web
                .editorial(target)
                .await
                .map_err(CatalogFailure::from)
        })
    }
    fn song(&self, id: String) -> cestbon_domain::CatalogSongFuture<'_> {
        Box::pin(async move { self.web.song(&id).await.map_err(CatalogFailure::from) })
    }
    fn equivalent_song(&self, id: String) -> cestbon_domain::CatalogSongFuture<'_> {
        Box::pin(async move {
            self.web
                .equivalent_song(&id)
                .await
                .map_err(CatalogFailure::from)
        })
    }
    fn clear_cache(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CatalogFailure>> + Send + '_>>
    {
        Box::pin(async { self.web.clear_cache().await.map_err(CatalogFailure::from) })
    }
    fn artwork_revision(&self) -> u64 {
        self.web.artwork_revision()
    }
    fn refresh_artwork(&self) {
        self.web.refresh_artwork();
    }
    fn browse(
        &self,
        target: cestbon_domain::BrowseTarget,
        offset: u32,
    ) -> cestbon_domain::BrowseFuture<'_> {
        Box::pin(async move {
            if let cestbon_domain::BrowseTarget::Playlist(id) = &target
                && id.starts_with("pl.pm-")
            {
                let runtime =
                    native::NativeRuntime::shared().map_err(|_| CatalogFailure::Unavailable)?;
                let access = runtime
                    .library_access()
                    .await
                    .map_err(|_| CatalogFailure::Unauthorized)?;
                let result = self
                    .web
                    .personal_playlist(
                        id.clone(),
                        offset,
                        &access.application_token,
                        &access.music_user_token,
                    )
                    .await;
                return personal_result(&runtime, &access, result);
            }
            self.web
                .browse(target, offset)
                .await
                .map_err(CatalogFailure::from)
        })
    }
    fn thumbnail(&self, url: String) -> ThumbnailFuture<'_> {
        Box::pin(async move { self.web.thumbnail(&url).await.map_err(CatalogFailure::from) })
    }
    fn artwork(&self, url: String, edge: u32) -> ThumbnailFuture<'_> {
        Box::pin(async move {
            self.web
                .artwork(&url, edge)
                .await
                .map_err(CatalogFailure::from)
        })
    }
    fn search(&self, query: String, limit: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async move {
            if query.trim().is_empty() {
                return Ok(vec![]);
            }
            self.web
                .search(&query, limit)
                .await
                .map_err(CatalogFailure::from)
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn catalog_configuration_does_not_enable_playback_or_require_an_account() {
        let bridge = NativeBridge::new("cn").unwrap();
        assert!(bridge.search(" ".into(), 25).await.unwrap().is_empty());
        assert!(NativeBridge::capabilities().contains(&Capability {
            name: "playback",
            state: Availability::NativeSubscriptionRequired
        }));
        assert!(NativeBridge::new("unknown/storefront").is_err());
    }
}
