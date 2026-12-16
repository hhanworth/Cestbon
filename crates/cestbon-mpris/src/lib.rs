//! Standard MPRIS service boundary for Cestbon.
//!
//! The adapter translates a shared playback service into the MPRIS 2 root and player
//! interfaces. It does not own a queue, an audio clock, or any storage. Those concerns remain
//! behind [`PlaybackControl`].

use std::{collections::HashMap, error::Error, fmt, sync::Arc};

use zbus::{
    connection::{Builder, Connection},
    fdo, interface,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

/// A playback command or state error that can be represented at the MPRIS boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaybackError {
    /// The requested operation is not supported by the playback engine.
    NotSupported(String),
    /// The requested operation has invalid arguments.
    InvalidArgument(String),
    /// The playback engine is temporarily unavailable.
    Unavailable(String),
    /// The playback engine rejected the operation for another reason.
    Failed(String),
}

impl PlaybackError {
    /// Creates a not-supported error with a useful D-Bus message.
    pub fn not_supported(message: impl Into<String>) -> Self {
        Self::NotSupported(message.into())
    }

    /// Creates an invalid-argument error with a useful D-Bus message.
    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::InvalidArgument(message.into())
    }

    /// Creates an unavailable-service error with a useful D-Bus message.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    /// Creates a generic playback failure with a useful D-Bus message.
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    fn message(&self) -> &str {
        match self {
            Self::NotSupported(message)
            | Self::InvalidArgument(message)
            | Self::Unavailable(message)
            | Self::Failed(message) => message,
        }
    }
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSupported(_) => formatter.write_str("playback operation is not supported: "),
            Self::InvalidArgument(_) => formatter.write_str("invalid playback argument: "),
            Self::Unavailable(_) => formatter.write_str("playback service is unavailable: "),
            Self::Failed(_) => formatter.write_str("playback operation failed: "),
        }?;
        formatter.write_str(self.message())
    }
}

impl Error for PlaybackError {}

/// The playback lifecycle state exposed by the application playback service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackState {
    /// No track is currently playing.
    Idle,
    /// A track is being prepared.
    Loading,
    /// Audio is currently playing.
    Playing,
    /// Audio is paused.
    Paused,
    /// The playback engine is seeking.
    Seeking,
    /// The current track reached its end.
    Ended,
    /// The playback engine is in an error state.
    Error,
}

impl PlaybackState {
    fn mpris_status(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Idle | Self::Loading | Self::Seeking | Self::Ended | Self::Error => "Stopped",
        }
    }
}

/// MPRIS loop mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LoopStatus {
    /// Do not repeat the queue.
    #[default]
    None,
    /// Repeat the current track.
    Track,
    /// Repeat the playlist or queue.
    Playlist,
}

impl LoopStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Track => "Track",
            Self::Playlist => "Playlist",
        }
    }

    fn parse(value: &str) -> Result<Self, PlaybackError> {
        match value {
            "None" => Ok(Self::None),
            "Track" => Ok(Self::Track),
            "Playlist" => Ok(Self::Playlist),
            _ => Err(PlaybackError::invalid_argument(format!(
                "unknown LoopStatus {value:?}"
            ))),
        }
    }
}

/// Capabilities reported by the playback engine in an MPRIS snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlaybackCapabilities {
    /// Whether the engine has a next track operation.
    pub can_go_next: bool,
    /// Whether the engine has a previous track operation.
    pub can_go_previous: bool,
    /// Whether the engine can start playback.
    pub can_play: bool,
    /// Whether the engine can pause playback.
    pub can_pause: bool,
    /// Whether the engine supports seeking.
    pub can_seek: bool,
    /// Whether the player currently accepts control commands.
    pub can_control: bool,
}

/// Current track metadata mapped to the MPRIS metadata dictionary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackMetadata {
    /// Stable MPRIS object path for this track.
    pub track_id: OwnedObjectPath,
    /// Display title.
    pub title: Option<String>,
    /// Track artists.
    pub artists: Vec<String>,
    /// Album title.
    pub album: Option<String>,
    /// Album artists.
    pub album_artists: Vec<String>,
    /// Track genres.
    pub genres: Vec<String>,
    /// Track duration in microseconds.
    pub duration_us: Option<i64>,
    /// Track number within the album or playlist.
    pub track_number: Option<i32>,
    /// Disc number within the release.
    pub disc_number: Option<i32>,
    /// Album artwork URI.
    pub art_url: Option<String>,
    /// Track URI.
    pub url: Option<String>,
}

impl TrackMetadata {
    /// Creates metadata for a valid MPRIS object path.
    pub fn new(track_id: impl Into<String>) -> Result<Self, MprisError> {
        let track_id = OwnedObjectPath::try_from(track_id.into())
            .map_err(|error| MprisError::Metadata(error.to_string()))?;
        Ok(Self::from_object_path(track_id))
    }

    /// Creates metadata from an already validated MPRIS object path.
    pub fn from_object_path(track_id: OwnedObjectPath) -> Self {
        Self {
            track_id,
            title: None,
            artists: Vec::new(),
            album: None,
            album_artists: Vec::new(),
            genres: Vec::new(),
            duration_us: None,
            track_number: None,
            disc_number: None,
            art_url: None,
            url: None,
        }
    }

    /// Sets the display title.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the artist list.
    pub fn with_artists<I, S>(mut self, artists: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.artists = artists.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the album title.
    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(album.into());
        self
    }

    /// Sets the album artist list.
    pub fn with_album_artists<I, S>(mut self, artists: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.album_artists = artists.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the genre list.
    pub fn with_genres<I, S>(mut self, genres: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.genres = genres.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the duration in microseconds.
    pub fn with_duration_us(mut self, duration_us: i64) -> Self {
        self.duration_us = Some(duration_us);
        self
    }

    /// Sets the track number.
    pub fn with_track_number(mut self, track_number: i32) -> Self {
        self.track_number = Some(track_number);
        self
    }

    /// Sets the disc number.
    pub fn with_disc_number(mut self, disc_number: i32) -> Self {
        self.disc_number = Some(disc_number);
        self
    }

    /// Sets an artwork URI.
    pub fn with_art_url(mut self, art_url: impl Into<String>) -> Self {
        self.art_url = Some(art_url.into());
        self
    }

    /// Sets a track URI.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Converts this track to the MPRIS `a{sv}` metadata dictionary.
    pub fn to_mpris_metadata(&self) -> Result<HashMap<String, OwnedValue>, MprisError> {
        let mut metadata = HashMap::new();
        metadata.insert(
            "mpris:trackid".to_owned(),
            owned_value(self.track_id.clone().into_inner())?,
        );

        if let Some(duration_us) = self.duration_us {
            if duration_us < 0 {
                return Err(MprisError::Metadata(
                    "track duration must not be negative".to_owned(),
                ));
            }
            metadata.insert("mpris:length".to_owned(), owned_value(duration_us)?);
        }
        if let Some(title) = &self.title {
            metadata.insert("xesam:title".to_owned(), owned_value(title.clone())?);
        }
        if !self.artists.is_empty() {
            metadata.insert(
                "xesam:artist".to_owned(),
                owned_value(self.artists.clone())?,
            );
        }
        if let Some(album) = &self.album {
            metadata.insert("xesam:album".to_owned(), owned_value(album.clone())?);
        }
        if !self.album_artists.is_empty() {
            metadata.insert(
                "xesam:albumArtist".to_owned(),
                owned_value(self.album_artists.clone())?,
            );
        }
        if !self.genres.is_empty() {
            metadata.insert("xesam:genre".to_owned(), owned_value(self.genres.clone())?);
        }
        if let Some(track_number) = self.track_number {
            metadata.insert("xesam:trackNumber".to_owned(), owned_value(track_number)?);
        }
        if let Some(disc_number) = self.disc_number {
            metadata.insert("xesam:discNumber".to_owned(), owned_value(disc_number)?);
        }
        if let Some(art_url) = &self.art_url {
            metadata.insert("mpris:artUrl".to_owned(), owned_value(art_url.clone())?);
        }
        if let Some(url) = &self.url {
            metadata.insert("xesam:url".to_owned(), owned_value(url.clone())?);
        }
        Ok(metadata)
    }
}

fn owned_value<T>(value: T) -> Result<OwnedValue, MprisError>
where
    T: Into<Value<'static>> + zbus::zvariant::DynamicType,
{
    Value::new(value)
        .try_to_owned()
        .map_err(|error| MprisError::Metadata(error.to_string()))
}

/// A complete state snapshot read by the MPRIS adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackSnapshot {
    /// Current playback lifecycle state.
    pub state: PlaybackState,
    /// Current track, if one is loaded.
    pub track: Option<TrackMetadata>,
    /// Current position in microseconds.
    pub position_us: i64,
    /// Advances only when a seek has completed; ordinary clock ticks are not Seeked events.
    pub seek_serial: u64,
    /// Current volume in the inclusive range 0.0..=1.0.
    pub volume: f64,
    /// Current playback rate.
    pub rate: f64,
    /// Minimum supported playback rate.
    pub minimum_rate: f64,
    /// Maximum supported playback rate.
    pub maximum_rate: f64,
    /// Current loop mode.
    pub loop_status: LoopStatus,
    /// Whether shuffle is enabled.
    pub shuffle: bool,
    /// Operations currently supported by the engine.
    pub capabilities: PlaybackCapabilities,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Idle,
            track: None,
            position_us: 0,
            seek_serial: 0,
            volume: 1.0,
            rate: 1.0,
            minimum_rate: 1.0,
            maximum_rate: 1.0,
            loop_status: LoopStatus::None,
            shuffle: false,
            capabilities: PlaybackCapabilities::default(),
        }
    }
}

impl PlaybackSnapshot {
    /// Returns a stopped snapshot with no current track.
    pub fn stopped() -> Self {
        Self::default()
    }

    fn position_for_mpris(&self) -> Result<i64, PlaybackError> {
        if self.position_us < 0 {
            return Err(PlaybackError::failed(
                "playback position must not be negative",
            ));
        }
        let position = match self.track.as_ref().and_then(|track| track.duration_us) {
            Some(duration) if duration < 0 => {
                return Err(PlaybackError::failed("track duration must not be negative"));
            }
            Some(duration) => self.position_us.min(duration),
            None => self.position_us,
        };
        Ok(position)
    }

    fn validate_scalar_properties(&self) -> Result<(), PlaybackError> {
        if !self.volume.is_finite() || !(0.0..=1.0).contains(&self.volume) {
            return Err(PlaybackError::failed(
                "playback volume must be finite and within 0.0..=1.0",
            ));
        }
        if !self.rate.is_finite() || self.rate <= 0.0 {
            return Err(PlaybackError::failed(
                "playback rate must be finite and positive",
            ));
        }
        if !self.minimum_rate.is_finite()
            || !self.maximum_rate.is_finite()
            || self.minimum_rate <= 0.0
            || self.minimum_rate > self.maximum_rate
            || self.maximum_rate < self.rate
            || self.minimum_rate > self.rate
        {
            return Err(PlaybackError::failed(
                "playback rate limits are inconsistent",
            ));
        }
        Ok(())
    }
}

/// Shared playback state and command boundary consumed by the MPRIS service.
///
/// The implementer owns synchronization, the playback clock, queue policy, and actual audio
/// operations. An `Arc<T>` is a convenient implementation when the same service is shared with
/// the rest of the application.
pub trait PlaybackControl: Clone + Send + Sync + 'static {
    /// Source-specific committed state. Notifications coalesce, the player retains the clock.
    type Update: Send + Sync + 'static;
    /// Subscribes to changes originating from any controller, including natural EOF.
    fn subscribe(&self) -> tokio::sync::watch::Receiver<Self::Update>;
    /// Reads a coherent state snapshot for properties and metadata.
    fn snapshot(&self) -> Result<PlaybackSnapshot, PlaybackError>;

    /// Starts playback.
    fn play(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Play"))
    }

    /// Pauses playback.
    fn pause(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Pause"))
    }

    /// Toggles playback.
    fn play_pause(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("PlayPause"))
    }

    /// Stops playback.
    fn stop(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Stop"))
    }

    /// Advances to the next item according to the playback engine's queue policy.
    fn next(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Next"))
    }

    /// Moves to the previous item according to the playback engine's queue policy.
    fn previous(&self) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Previous"))
    }

    /// Seeks relative to the current position in microseconds.
    fn seek(&self, _offset_us: i64) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Seek"))
    }

    /// Sets an absolute position for the current track.
    fn set_position(
        &self,
        _track_id: &OwnedObjectPath,
        _position_us: i64,
    ) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("SetPosition"))
    }

    /// Opens a URI according to the playback engine's provider and queue policy.
    fn open_uri(&self, _uri: &str) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("OpenUri"))
    }

    /// Sets the output volume in the inclusive range 0.0..=1.0.
    fn set_volume(&self, _volume: f64) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Volume"))
    }

    /// Sets the playback rate.
    fn set_rate(&self, _rate: f64) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Rate"))
    }

    /// Sets the loop mode.
    fn set_loop_status(&self, _status: LoopStatus) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("LoopStatus"))
    }

    /// Sets whether shuffle is enabled.
    fn set_shuffle(&self, _shuffle: bool) -> Result<(), PlaybackError> {
        Err(PlaybackError::not_supported("Shuffle"))
    }
}

/// Configuration for the standard MPRIS root interface.
#[derive(Clone, Debug)]
pub struct MprisConfig {
    bus_name: String,
    identity: String,
    desktop_entry: String,
    supported_uri_schemes: Vec<String>,
    supported_mime_types: Vec<String>,
}

impl Default for MprisConfig {
    fn default() -> Self {
        Self {
            bus_name: "org.mpris.MediaPlayer2.cestbon".to_owned(),
            identity: "Cestbon".to_owned(),
            desktop_entry: "cestbon".to_owned(),
            supported_uri_schemes: Vec::new(),
            supported_mime_types: Vec::new(),
        }
    }
}

impl MprisConfig {
    /// Creates a configuration with the required MPRIS name and application identity.
    pub fn new(
        bus_name: impl Into<String>,
        identity: impl Into<String>,
        desktop_entry: impl Into<String>,
    ) -> Self {
        Self {
            bus_name: bus_name.into(),
            identity: identity.into(),
            desktop_entry: desktop_entry.into(),
            ..Self::default()
        }
    }

    /// Replaces the URI schemes advertised by the root interface.
    pub fn with_supported_uri_schemes<I, S>(mut self, schemes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.supported_uri_schemes = schemes.into_iter().map(Into::into).collect();
        self
    }

    /// Replaces the MIME types advertised by the root interface.
    pub fn with_supported_mime_types<I, S>(mut self, mime_types: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.supported_mime_types = mime_types.into_iter().map(Into::into).collect();
        self
    }

    /// Returns the configured well-known bus name.
    pub fn bus_name(&self) -> &str {
        &self.bus_name
    }

    /// Returns the configured application identity.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    fn validate(&self) -> Result<(), MprisError> {
        if self.bus_name.is_empty() {
            return Err(MprisError::InvalidConfig(
                "MPRIS bus name must not be empty".to_owned(),
            ));
        }
        if self.identity.is_empty() {
            return Err(MprisError::InvalidConfig(
                "MPRIS identity must not be empty".to_owned(),
            ));
        }
        if self.desktop_entry.is_empty() {
            return Err(MprisError::InvalidConfig(
                "MPRIS desktop entry must not be empty".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Errors raised while connecting or registering the MPRIS service.
#[derive(Debug)]
pub enum MprisError {
    /// The adapter configuration cannot be used.
    InvalidConfig(String),
    /// The D-Bus connection or service registration failed.
    Bus(zbus::Error),
    /// Metadata could not be represented as an MPRIS value.
    Metadata(String),
}

impl fmt::Display for MprisError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => {
                write!(formatter, "invalid MPRIS configuration: {message}")
            }
            Self::Bus(error) => write!(formatter, "MPRIS D-Bus error: {error}"),
            Self::Metadata(message) => write!(formatter, "invalid MPRIS metadata: {message}"),
        }
    }
}

impl Error for MprisError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Bus(error) => Some(error),
            Self::InvalidConfig(_) | Self::Metadata(_) => None,
        }
    }
}

/// A configured MPRIS adapter that has not connected to D-Bus yet.
pub struct MprisAdapter<P> {
    config: MprisConfig,
    playback: P,
}

impl<P> MprisAdapter<P>
where
    P: PlaybackControl,
{
    /// Creates an adapter around a cloneable shared playback service.
    pub fn new(config: MprisConfig, playback: P) -> Self {
        Self { config, playback }
    }

    /// Connects to the current user's Session Bus and registers the MPRIS service.
    pub async fn serve_session(self) -> Result<RunningMprisAdapter, MprisError> {
        let builder = Builder::session().map_err(MprisError::Bus)?;
        self.serve_with_builder(builder).await
    }

    /// Connects to a supplied bus address.
    ///
    /// This is useful for isolated Session Bus tests and for callers that already resolved a
    /// Session Bus address. The address is still treated as an optional service boundary: a failed
    /// connection is returned as [`MprisError::Bus`].
    pub async fn serve_at_address(self, address: &str) -> Result<RunningMprisAdapter, MprisError> {
        let builder = Builder::address(address).map_err(MprisError::Bus)?;
        self.serve_with_builder(builder).await
    }

    async fn serve_with_builder(
        self,
        builder: Builder<'_>,
    ) -> Result<RunningMprisAdapter, MprisError> {
        self.config.validate()?;
        let mut updates = self.playback.subscribe();
        let player = Player::new(self.playback);
        let mut before = player.snapshot().map_err(|e| MprisError::Bus(e.into()))?;
        let root = MediaPlayer::new(self.config.clone());
        let builder = builder
            .serve_at(OBJECT_PATH, root)
            .map_err(MprisError::Bus)?
            .serve_at(OBJECT_PATH, player.clone())
            .map_err(MprisError::Bus)?
            .name(self.config.bus_name.as_str())
            .map_err(MprisError::Bus)?;
        let connection = builder.build().await.map_err(MprisError::Bus)?;
        let bus = connection.clone();
        let notifier = tokio::spawn(async move {
            let emitter = SignalEmitter::new(&bus, OBJECT_PATH)?;
            loop {
                tokio::select! {
                    _=bus.closed()=>return Ok(()),
                    update=updates.changed()=>{
                        if update.is_err(){return Ok(());}
                        before=player.emit_state_changes(&before,&emitter).await?;
                    }
                }
            }
        });
        Ok(RunningMprisAdapter {
            notifier,
            connection,
            bus_name: self.config.bus_name,
        })
    }
}

/// A live MPRIS registration. Dropping it drops the D-Bus connection and releases the name.
pub struct RunningMprisAdapter {
    notifier: tokio::task::JoinHandle<zbus::Result<()>>,
    connection: Connection,
    bus_name: String,
}

impl RunningMprisAdapter {
    /// Returns the live zbus connection for diagnostics or signal coordination.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Returns the well-known name claimed by this adapter.
    pub fn bus_name(&self) -> &str {
        &self.bus_name
    }

    /// Waits for transport loss, closure of the playback service, or a signal error.
    pub async fn disconnected(&mut self) -> Result<(), MprisError> {
        (&mut self.notifier)
            .await
            .map_err(|e| MprisError::Bus(zbus::Error::Failure(e.to_string())))?
            .map_err(MprisError::Bus)
    }

    /// Explicitly releases the well-known name and closes this adapter's connection.
    pub async fn shutdown(self) -> Result<(), MprisError> {
        self.connection
            .release_name(self.bus_name.as_str())
            .await
            .map(|_| ())
            .map_err(MprisError::Bus)
    }
}

impl Drop for RunningMprisAdapter {
    fn drop(&mut self) {
        self.notifier.abort();
    }
}

#[derive(Clone)]
struct MediaPlayer {
    config: Arc<MprisConfig>,
}

impl MediaPlayer {
    fn new(config: MprisConfig) -> Self {
        Self {
            config: Arc::new(config),
        }
    }
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl MediaPlayer {
    fn raise(&self) {}

    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> String {
        self.config.identity.clone()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        self.config.desktop_entry.clone()
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        self.config.supported_uri_schemes.clone()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        self.config.supported_mime_types.clone()
    }
}

#[derive(Clone)]
struct Player<P> {
    playback: P,
}

impl<P> Player<P>
where
    P: PlaybackControl,
{
    fn new(playback: P) -> Self {
        Self { playback }
    }

    fn snapshot(&self) -> fdo::Result<PlaybackSnapshot> {
        self.playback.snapshot().map_err(to_fdo_error)
    }

    async fn emit_state_changes(
        &self,
        before: &PlaybackSnapshot,
        signals: &SignalEmitter<'_>,
    ) -> fdo::Result<PlaybackSnapshot> {
        let after = self.snapshot()?;
        if before.state.mpris_status() != after.state.mpris_status() {
            self.playback_status_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.track != after.track {
            self.metadata_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.loop_status != after.loop_status {
            self.loop_status_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.shuffle != after.shuffle {
            self.shuffle_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.rate != after.rate {
            self.rate_changed(signals).await.map_err(to_fdo_bus_error)?;
        }
        if before.volume != after.volume {
            self.volume_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.seek_serial != after.seek_serial
            && before.track.as_ref().map(|t| &t.track_id)
                == after.track.as_ref().map(|t| &t.track_id)
        {
            Self::seeked(signals, after.position_for_mpris().map_err(to_fdo_error)?)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.capabilities.can_go_next != after.capabilities.can_go_next {
            self.can_go_next_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.capabilities.can_go_previous != after.capabilities.can_go_previous {
            self.can_go_previous_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.capabilities.can_play != after.capabilities.can_play {
            self.can_play_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.capabilities.can_pause != after.capabilities.can_pause {
            self.can_pause_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        if before.capabilities.can_seek != after.capabilities.can_seek {
            self.can_seek_changed(signals)
                .await
                .map_err(to_fdo_bus_error)?;
        }
        Ok(after)
    }

    fn validate_position_target(
        snapshot: &PlaybackSnapshot,
        track_id: &ObjectPath<'_>,
        position_us: i64,
    ) -> bool {
        let Some(track) = &snapshot.track else {
            return false;
        };
        if track.track_id.as_str() != track_id.as_str() || position_us < 0 {
            return false;
        }
        track
            .duration_us
            .is_none_or(|duration_us| duration_us >= position_us)
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player", spawn = false)]
impl<P> Player<P>
where
    P: PlaybackControl,
{
    fn play(&self) -> fdo::Result<()> {
        self.playback.play().map_err(to_fdo_error)
    }
    fn pause(&self) -> fdo::Result<()> {
        self.playback.pause().map_err(to_fdo_error)
    }
    fn play_pause(&self) -> fdo::Result<()> {
        self.playback.play_pause().map_err(to_fdo_error)
    }
    fn stop(&self) -> fdo::Result<()> {
        self.playback.stop().map_err(to_fdo_error)
    }
    fn next(&self) -> fdo::Result<()> {
        self.playback.next().map_err(to_fdo_error)
    }
    fn previous(&self) -> fdo::Result<()> {
        self.playback.previous().map_err(to_fdo_error)
    }
    fn seek(&self, offset_us: i64) -> fdo::Result<()> {
        self.playback.seek(offset_us).map_err(to_fdo_error)
    }
    fn set_position(&self, track_id: ObjectPath<'_>, position_us: i64) -> fdo::Result<()> {
        if !Self::validate_position_target(&self.snapshot()?, &track_id, position_us) {
            return Ok(());
        }
        self.playback
            .set_position(&track_id.into(), position_us)
            .map_err(to_fdo_error)
    }
    async fn open_uri(&self, uri: &str) -> fdo::Result<()> {
        self.playback.open_uri(uri).map_err(to_fdo_error)
    }

    #[zbus(signal)]
    async fn seeked(signals: &SignalEmitter<'_>, position_us: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> fdo::Result<String> {
        Ok(self.snapshot()?.state.mpris_status().to_owned())
    }

    #[zbus(property)]
    fn loop_status(&self) -> fdo::Result<String> {
        Ok(self.snapshot()?.loop_status.as_str().to_owned())
    }

    #[zbus(property)]
    fn set_loop_status(&self, value: &str) -> fdo::Result<()> {
        let status = LoopStatus::parse(value).map_err(to_fdo_error)?;
        self.playback.set_loop_status(status).map_err(to_fdo_error)
    }

    #[zbus(property)]
    fn rate(&self) -> fdo::Result<f64> {
        let snapshot = self.snapshot()?;
        snapshot
            .validate_scalar_properties()
            .map_err(to_fdo_error)?;
        Ok(snapshot.rate)
    }

    #[zbus(property)]
    fn set_rate(&self, rate: f64) -> fdo::Result<()> {
        if !rate.is_finite() || rate <= 0.0 {
            return Err(fdo::Error::InvalidArgs(
                "Rate must be finite and positive".to_owned(),
            ));
        }
        self.playback.set_rate(rate).map_err(to_fdo_error)
    }

    #[zbus(property)]
    fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.shuffle)
    }

    #[zbus(property)]
    fn set_shuffle(&self, shuffle: bool) -> fdo::Result<()> {
        self.playback.set_shuffle(shuffle).map_err(to_fdo_error)
    }

    #[zbus(property)]
    fn metadata(&self) -> fdo::Result<HashMap<String, OwnedValue>> {
        let snapshot = self.snapshot()?;
        snapshot
            .track
            .as_ref()
            .map_or_else(|| Ok(HashMap::new()), TrackMetadata::to_mpris_metadata)
            .map_err(to_fdo_metadata_error)
    }

    #[zbus(property)]
    fn volume(&self) -> fdo::Result<f64> {
        let snapshot = self.snapshot()?;
        snapshot
            .validate_scalar_properties()
            .map_err(to_fdo_error)?;
        Ok(snapshot.volume)
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(fdo::Error::InvalidArgs(
                "Volume must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        self.playback.set_volume(volume).map_err(to_fdo_error)
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> fdo::Result<i64> {
        let snapshot = self.snapshot()?;
        snapshot.position_for_mpris().map_err(to_fdo_error)
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> fdo::Result<f64> {
        let snapshot = self.snapshot()?;
        snapshot
            .validate_scalar_properties()
            .map_err(to_fdo_error)?;
        Ok(snapshot.minimum_rate)
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> fdo::Result<f64> {
        let snapshot = self.snapshot()?;
        snapshot
            .validate_scalar_properties()
            .map_err(to_fdo_error)?;
        Ok(snapshot.maximum_rate)
    }

    #[zbus(property)]
    fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_go_next)
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_go_previous)
    }

    #[zbus(property)]
    fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_play)
    }

    #[zbus(property)]
    fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_pause)
    }

    #[zbus(property)]
    fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_seek)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> fdo::Result<bool> {
        Ok(self.snapshot()?.capabilities.can_control)
    }
}

fn to_fdo_bus_error(error: zbus::Error) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}

fn to_fdo_metadata_error(error: MprisError) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}

fn to_fdo_error(error: PlaybackError) -> fdo::Error {
    match error {
        PlaybackError::NotSupported(message) => fdo::Error::NotSupported(message),
        PlaybackError::InvalidArgument(message) => fdo::Error::InvalidArgs(message),
        PlaybackError::Unavailable(message) | PlaybackError::Failed(message) => {
            fdo::Error::Failed(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_metadata() -> TrackMetadata {
        TrackMetadata::new("/org/mpris/MediaPlayer2/track/one")
            .expect("valid object path")
            .with_title("Example")
            .with_artists(["Artist One", "Artist Two"])
            .with_album("Album")
            .with_album_artists(["Album Artist"])
            .with_genres(["Electronic"])
            .with_duration_us(180_000_000)
            .with_track_number(3)
            .with_disc_number(1)
            .with_art_url("file:///cover.png")
            .with_url("file:///music/example.flac")
    }

    #[test]
    fn maps_track_metadata_to_typed_mpris_values() {
        let values = sample_metadata()
            .to_mpris_metadata()
            .expect("metadata should map");
        assert_eq!(
            OwnedObjectPath::try_from(values["mpris:trackid"].try_clone().unwrap())
                .unwrap()
                .as_str(),
            "/org/mpris/MediaPlayer2/track/one"
        );
        assert_eq!(i64::try_from(&values["mpris:length"]).unwrap(), 180_000_000);
        assert_eq!(<&str>::try_from(&values["xesam:title"]).unwrap(), "Example");
        assert_eq!(
            Vec::<String>::try_from(values["xesam:artist"].try_clone().unwrap()).unwrap(),
            ["Artist One", "Artist Two"]
        );
        assert_eq!(<&str>::try_from(&values["xesam:album"]).unwrap(), "Album");
        assert_eq!(i32::try_from(&values["xesam:trackNumber"]).unwrap(), 3);
    }

    #[test]
    fn maps_engine_states_to_mpris_playback_status() {
        assert_eq!(PlaybackState::Playing.mpris_status(), "Playing");
        assert_eq!(PlaybackState::Paused.mpris_status(), "Paused");
        assert_eq!(PlaybackState::Loading.mpris_status(), "Stopped");
        assert_eq!(PlaybackState::Ended.mpris_status(), "Stopped");
        assert_eq!(PlaybackState::Error.mpris_status(), "Stopped");
    }

    #[test]
    fn clamps_position_to_duration_for_mpris() {
        let snapshot = PlaybackSnapshot {
            track: Some(
                TrackMetadata::new("/org/mpris/MediaPlayer2/track/one")
                    .unwrap()
                    .with_duration_us(100),
            ),
            position_us: 120,
            ..PlaybackSnapshot::default()
        };
        assert_eq!(snapshot.position_for_mpris().unwrap(), 100);
    }

    #[test]
    fn rejects_invalid_protocol_values() {
        let snapshot = PlaybackSnapshot {
            volume: f64::NAN,
            ..PlaybackSnapshot::default()
        };
        assert!(snapshot.validate_scalar_properties().is_err());
        assert!(LoopStatus::parse("Queue").is_err());
        assert!(TrackMetadata::new("not an object path").is_err());
        assert!(
            sample_metadata()
                .with_duration_us(-1)
                .to_mpris_metadata()
                .is_err()
        );
    }

    #[test]
    fn maps_playback_errors_to_fdo_errors() {
        assert!(matches!(
            to_fdo_error(PlaybackError::not_supported("Play")),
            fdo::Error::NotSupported(_)
        ));
        assert!(matches!(
            to_fdo_error(PlaybackError::invalid_argument("bad position")),
            fdo::Error::InvalidArgs(_)
        ));
        assert!(matches!(
            to_fdo_error(PlaybackError::unavailable("engine stopped")),
            fdo::Error::Failed(_)
        ));
    }
}
