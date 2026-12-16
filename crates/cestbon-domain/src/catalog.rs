//! Provider-independent catalog search, without credentials or playback sources.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::Track;

/// Resource categories returned by the catalog search endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CatalogKind {
    Song,
    Album,
    Artist,
    Playlist,
    Station,
}

/// A read-only catalog view. Offsets are scoped to the exact target/storefront.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum BrowseTarget {
    Album(String),
    Artist(String),
    Playlist(String),
    Charts,
    Discovery,
    Stations(String),
    /// A service-provided artist shelf or radio room with its own cursor.
    Editorial(String),
}
/// One service-ordered relationship page. Items may repeat in playlists.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrowsePage {
    pub items: Vec<SearchHit>,
    pub next_offset: Option<u32>,
}
/// Editorial information and recommendations for one catalog collection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CollectionPage {
    pub related: crate::FeedPage,
    pub artist_link: Option<(String, String)>,
    pub metadata: String,
    pub footer: String,
    pub backdrop: Option<String>,
    pub artist_banner_url: Option<String>,
}
pub type CollectionPageFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CollectionPage, CatalogFailure>> + Send + 'a>>;
pub type BrowseFuture<'a> =
    Pin<Box<dyn Future<Output = Result<BrowsePage, CatalogFailure>> + Send + 'a>>;
/// One ranked hit in the service's top results or one of its typed collections.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SearchHit {
    pub kind: CatalogKind,
    pub external_id: String,
    /// Only songs can be enqueued as a finite track. Never a stream URL.
    pub track: Option<Track>,
    pub title: String,
    pub subtitle: String,
    pub top: bool,
    pub share_url: Option<String>,
    pub artwork_url: Option<String>,
    #[serde(skip)]
    pub artwork: Option<std::sync::Arc<Thumbnail>>,
}
/// A bounded RGBA8 cover thumbnail decoded off the UI thread.
#[derive(Debug, Eq, PartialEq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A cancellable metadata search owned by the application service.
pub type CatalogSearchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<SearchHit>, CatalogFailure>> + Send + 'a>>;
/// A credential-free cover fetch, independent of the metadata request.
pub type ThumbnailFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Thumbnail, CatalogFailure>> + Send + 'a>>;
/// A public, silent artwork rendition, independent of subscription audio playback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MotionArtwork {
    pub url: String,
    /// Complete short clip, when the poster can loop without further network requests.
    pub clip: Option<std::sync::Arc<[u8]>>,
    pub width: u32,
    pub height: u32,
}
pub type MotionArtworkFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<MotionArtwork>, CatalogFailure>> + Send + 'a>>;
pub type CatalogSongFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<SearchHit>, CatalogFailure>> + Send + 'a>>;

/// A metadata-only provider; search results do not establish playback capability.
pub trait CatalogProvider: Send + Sync + 'static {
    fn collection_page(&self, _target: BrowseTarget) -> CollectionPageFuture<'_> {
        Box::pin(async { Ok(CollectionPage::default()) })
    }
    fn motion_artwork(
        &self,
        _kind: CatalogKind,
        _id: String,
        _layout: crate::FeedLayout,
    ) -> MotionArtworkFuture<'_> {
        Box::pin(async { Ok(None) })
    }
    /// Reads saved metadata without authorization or network I/O.
    fn cached_feed(&self, _target: crate::FeedTarget) -> crate::FeedFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    /// Removes saved personal pages when the application releases the account content.
    fn clear_personal_feed_cache(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
    /// Reads a recommendation/editorial page. Dropping the future cancels it.
    fn feed(&self, _target: crate::FeedTarget) -> crate::FeedFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
    /// 按完整目录身份读取歌曲，供恢复队列后的封面加载使用。
    fn song(&self, _id: String) -> CatalogSongFuture<'_> {
        Box::pin(async { Ok(None) })
    }
    /// 由当前店面确认的等效录音，不能用同名搜索结果冒充。
    fn equivalent_song(&self, _id: String) -> CatalogSongFuture<'_> {
        Box::pin(async { Ok(None) })
    }
    /// Searches at most `limit` items. Dropping the future cancels the request.
    fn search(&self, query: String, limit: u32) -> CatalogSearchFuture<'_>;
    /// Discard transient catalog credentials. Providers without a persistent cache have nothing to clear.
    fn clear_cache(&self) -> Pin<Box<dyn Future<Output = Result<(), CatalogFailure>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
    /// Changes when refreshed artwork replaces cached pixels.
    fn artwork_revision(&self) -> u64 {
        0
    }
    /// Revalidates artwork on its next read without discarding usable cached pixels.
    fn refresh_artwork(&self) {}
    /// Read the catalog relationship page at the supplied service offset.
    fn browse(&self, target: BrowseTarget, offset: u32) -> BrowseFuture<'_>;
    /// Returns a thumbnail from a URL supplied by this provider.
    fn thumbnail(&self, url: String) -> ThumbnailFuture<'_>;
    /// Request a larger still for a detail page or the current player.
    fn artwork(&self, url: String, _edge: u32) -> ThumbnailFuture<'_> {
        self.thumbnail(url)
    }
}

/// Public catalog failures with no credentials, raw URLs, or response bodies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogFailure {
    /// No usable provider or network transport is available.
    Unavailable,
    /// The provider rejected the request's credential.
    Unauthorized,
    /// The provider asked the caller to wait before requesting again.
    RateLimited {
        /// The delay advertised by the provider, when supplied.
        retry_after: Option<Duration>,
    },
    /// The remote response could not be mapped to the domain.
    InvalidResponse,
    /// The application-level request deadline elapsed.
    TimedOut,
    /// The query exceeds the supported input size.
    InvalidQuery,
}

impl fmt::Display for CatalogFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("catalog provider is unavailable"),
            Self::Unauthorized => f.write_str("catalog authorization was rejected"),
            Self::RateLimited { .. } => f.write_str("catalog provider is rate limited"),
            Self::InvalidResponse => f.write_str("catalog response is invalid"),
            Self::TimedOut => f.write_str("catalog search timed out"),
            Self::InvalidQuery => f.write_str("catalog query is too long"),
        }
    }
}

impl std::error::Error for CatalogFailure {}
