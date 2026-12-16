//! Provider-independent types shared by Cestbon application services.

mod catalog;
mod feed;
mod search_history;
pub use catalog::{
    BrowseFuture, BrowsePage, BrowseTarget, CatalogFailure, CatalogKind, CatalogProvider,
    CatalogSearchFuture, CatalogSongFuture, CollectionPage, CollectionPageFuture, MotionArtwork,
    MotionArtworkFuture, SearchHit, Thumbnail, ThumbnailFuture,
};
pub use feed::{FeedCard, FeedFuture, FeedLayout, FeedPage, FeedSection, FeedTarget};
pub use search_history::{RECENT_SEARCH_LIMIT, RecentSearch, SearchHistoryError, SearchScope};

use std::fmt;
use std::time::Duration;

/// Preferred ceiling for streamed stereo audio; the provider selects an available rendition.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StreamingQuality {
    /// Highest available AAC-LC rendition.
    HighQuality,
    /// ALAC up to 24-bit / 48 kHz, with AAC when no matching lossless rendition exists.
    #[default]
    Lossless,
    /// ALAC up to 24-bit / 192 kHz, retaining lower resolutions when that is all the song offers.
    HiResLossless,
}

/// Queue repeat behavior.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RepeatMode {
    /// Stop advancing when the last item is reached.
    #[default]
    Off,
    /// Wrap from either end to the opposite end.
    All,
    /// Keep the current item when advancing.
    One,
}

/// Identity of one occurrence of a track in a running player's queue.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct QueueEntryId(pub u64);

/// A queue item retains its ID when reordered, even when tracks repeat.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueEntry {
    pub id: QueueEntryId,
    pub track: Track,
}

/// Stable identity of a track inside the Cestbon domain.
#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrackId(String);

impl TrackId {
    /// Creates an identity from a non-empty value.
    pub fn new(value: impl Into<String>) -> Result<Self, TrackIdError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(TrackIdError::Empty);
        }
        Ok(Self(value))
    }

    /// Returns the identity as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Error returned when a track identity cannot be created.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackIdError {
    Empty,
}

impl fmt::Display for TrackIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("track identity must not be empty"),
        }
    }
}

impl std::error::Error for TrackIdError {}

/// Provider-independent track metadata; playback availability belongs to its provider.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    id: TrackId,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration: Option<Duration>,
    /// 来源随歌曲返回的封面，仅用于本次会话的按需显示。
    #[serde(skip)]
    artwork_url: Option<std::sync::Arc<str>>,
}

impl Track {
    /// Creates a track with the required identity and title.
    pub fn new(id: TrackId, title: impl Into<String>) -> Result<Self, TrackError> {
        let title = title.into();
        if title.trim().is_empty() {
            return Err(TrackError::EmptyTitle);
        }
        Ok(Self {
            id,
            title,
            artist: None,
            album: None,
            duration: None,
            artwork_url: None,
        })
    }

    /// Adds optional display metadata to a track.
    pub fn with_metadata(
        mut self,
        artist: Option<String>,
        album: Option<String>,
        duration: Option<Duration>,
    ) -> Self {
        self.artist = artist;
        self.album = album;
        self.duration = duration;
        self
    }

    /// Returns the stable track identity.
    pub fn id(&self) -> &TrackId {
        &self.id
    }

    /// Returns the display title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the optional artist name.
    pub fn artist(&self) -> Option<&str> {
        self.artist.as_deref()
    }

    /// Returns the optional album name.
    pub fn album(&self) -> Option<&str> {
        self.album.as_deref()
    }

    /// Returns the optional duration.
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub fn with_artwork_url(mut self, url: Option<&str>) -> Self {
        self.artwork_url = url.map(Into::into);
        self
    }

    pub fn artwork_url(&self) -> Option<&str> {
        self.artwork_url.as_deref()
    }
}

/// Error returned when a track violates a domain invariant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackError {
    EmptyTitle,
}

impl fmt::Display for TrackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTitle => formatter.write_str("track title must not be empty"),
        }
    }
}

impl std::error::Error for TrackError {}

/// Stable identity of an artist inside the Cestbon domain.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ArtistId(String);

impl ArtistId {
    /// Creates an artist identity from a non-empty value.
    pub fn new(value: impl Into<String>) -> Result<Self, EntityIdError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(EntityIdError::Empty);
        }
        Ok(Self(value))
    }

    /// Returns the identity as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArtistId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable identity of an album inside the Cestbon domain.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AlbumId(String);

impl AlbumId {
    /// Creates an album identity from a non-empty value.
    pub fn new(value: impl Into<String>) -> Result<Self, EntityIdError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(EntityIdError::Empty);
        }
        Ok(Self(value))
    }

    /// Returns the identity as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AlbumId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable identity of a playlist inside the Cestbon domain.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PlaylistId(String);

impl PlaylistId {
    /// Creates a playlist identity from a non-empty value.
    pub fn new(value: impl Into<String>) -> Result<Self, EntityIdError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(EntityIdError::Empty);
        }
        Ok(Self(value))
    }

    /// Returns the identity as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlaylistId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Shared validation error for named domain entities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntityIdError {
    Empty,
}

impl fmt::Display for EntityIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("entity identity must not be empty"),
        }
    }
}

impl std::error::Error for EntityIdError {}

/// Provider-independent artist entity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artist {
    id: ArtistId,
    name: String,
}

impl Artist {
    /// Creates an artist with a required display name.
    pub fn new(id: ArtistId, name: impl Into<String>) -> Result<Self, EntityNameError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityNameError::Empty);
        }
        Ok(Self { id, name })
    }
    /// Returns the stable identity.
    pub fn id(&self) -> &ArtistId {
        &self.id
    }
    /// Returns the display name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Provider-independent album entity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Album {
    id: AlbumId,
    title: String,
    artist_id: Option<ArtistId>,
}

impl Album {
    /// Creates an album with a required title.
    pub fn new(id: AlbumId, title: impl Into<String>) -> Result<Self, EntityNameError> {
        let title = title.into();
        if title.trim().is_empty() {
            return Err(EntityNameError::Empty);
        }
        Ok(Self {
            id,
            title,
            artist_id: None,
        })
    }
    /// Associates an optional artist.
    pub fn with_artist(mut self, artist_id: Option<ArtistId>) -> Self {
        self.artist_id = artist_id;
        self
    }
    /// Returns the stable identity.
    pub fn id(&self) -> &AlbumId {
        &self.id
    }
    /// Returns the display title.
    pub fn title(&self) -> &str {
        &self.title
    }
    /// Returns the optional artist identity.
    pub fn artist_id(&self) -> Option<&ArtistId> {
        self.artist_id.as_ref()
    }
}

/// An ordered item in a playlist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaylistItem {
    track_id: TrackId,
}

impl PlaylistItem {
    /// Creates an item for a track.
    pub fn new(track_id: TrackId) -> Self {
        Self { track_id }
    }
    /// Returns the referenced track identity.
    pub fn track_id(&self) -> &TrackId {
        &self.track_id
    }
}

/// User-managed ordered playlist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Playlist {
    id: PlaylistId,
    name: String,
    items: Vec<PlaylistItem>,
}

impl Playlist {
    /// Creates an empty playlist with a required name.
    pub fn new(id: PlaylistId, name: impl Into<String>) -> Result<Self, EntityNameError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityNameError::Empty);
        }
        Ok(Self {
            id,
            name,
            items: Vec::new(),
        })
    }

    /// Reconstructs a playlist from persisted ordered items.
    pub fn from_items(
        id: PlaylistId,
        name: impl Into<String>,
        items: Vec<PlaylistItem>,
    ) -> Result<Self, EntityNameError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityNameError::Empty);
        }
        Ok(Self { id, name, items })
    }
    /// Returns the stable identity.
    pub fn id(&self) -> &PlaylistId {
        &self.id
    }
    /// Returns the display name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Returns ordered playlist items.
    pub fn items(&self) -> &[PlaylistItem] {
        &self.items
    }
    /// Appends a track reference and returns its zero-based position.
    pub fn push(&mut self, track_id: TrackId) -> usize {
        let position = self.items.len();
        self.items.push(PlaylistItem::new(track_id));
        position
    }
    /// Removes an item at a zero-based position.
    pub fn remove(&mut self, position: usize) -> Option<PlaylistItem> {
        (position < self.items.len()).then(|| self.items.remove(position))
    }
}

/// Error returned when an artist, album or playlist name is empty.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntityNameError {
    Empty,
}

impl fmt::Display for EntityNameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("entity name must not be empty"),
        }
    }
}

impl std::error::Error for EntityNameError {}

/// Coarse playback lifecycle state used by application and platform adapters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackState {
    Idle,
    Loading,
    Playing,
    Paused,
    Seeking,
    Ended,
    Error,
}

impl PlaybackState {
    /// Returns the stable display label used by the initial shell.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Loading => "加载中",
            Self::Playing => "播放中",
            Self::Paused => "已暂停",
            Self::Seeking => "跳转中",
            Self::Ended => "已结束",
            Self::Error => "错误",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_track_identity_and_title() {
        assert_eq!(TrackId::new("  "), Err(TrackIdError::Empty));

        let id = TrackId::new("local:track-1").expect("valid identity");
        assert_eq!(Track::new(id, "  "), Err(TrackError::EmptyTitle));
    }

    #[test]
    fn keeps_optional_metadata_separate_from_required_fields() {
        let id = TrackId::new("local:track-1").expect("valid identity");
        let track = Track::new(id, "Example")
            .expect("valid track")
            .with_metadata(
                Some("Artist".to_owned()),
                Some("Album".to_owned()),
                Some(Duration::from_secs(180)),
            );

        assert_eq!(track.id().as_str(), "local:track-1");
        assert_eq!(track.title(), "Example");
        assert_eq!(track.artist(), Some("Artist"));
        assert_eq!(track.album(), Some("Album"));
        assert_eq!(track.duration(), Some(Duration::from_secs(180)));
    }

    #[test]
    fn playlist_preserves_order_and_removes_by_position() {
        let playlist_id = PlaylistId::new("playlist:1").expect("valid id");
        let mut playlist = Playlist::new(playlist_id, "Favorites").expect("valid playlist");
        playlist.push(TrackId::new("local:first").expect("valid track"));
        playlist.push(TrackId::new("local:second").expect("valid track"));
        assert_eq!(playlist.items()[0].track_id().as_str(), "local:first");
        assert_eq!(
            playlist.remove(0).expect("item exists").track_id().as_str(),
            "local:first"
        );
        assert_eq!(playlist.items()[0].track_id().as_str(), "local:second");
    }
}
