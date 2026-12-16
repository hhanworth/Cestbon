//! Apple Music 网页目录查询、详情和公开封面。

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod artwork_cache;
mod browse;
mod collection;
mod details;
mod feed;
mod feed_cache;
mod motion;
mod search;
pub use details::{AlbumPage, ArtistPage};
pub use feed::{personal_recommendations, recently_played};

use std::fmt;
use std::time::{Duration, SystemTime};

use cestbon_domain::{CatalogFailure, Track, TrackId};
use cestbon_token::{BundleSource, Clock, SystemClock, TokenError, WebPlayerTokenManager};
use reqwest::header::RETRY_AFTER;
use reqwest::header::{ORIGIN, REFERER};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use url::Url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const WEB_PLAYER_API: &str = "https://amp-api.music.apple.com/";

/// 使用网页目录凭据访问 Apple Music，并共享刷新与 HTTP 连接池。
pub struct WebCatalogClient<S, C = SystemClock> {
    client: Client,
    tokens: WebPlayerTokenManager<S, C>,
    storefront: String,
    endpoint: Url,
    artwork_cache: std::sync::Arc<artwork_cache::ArtworkCache>,
    feed_cache: feed_cache::FeedCache,
    portrait_videos: std::sync::Arc<motion::PortraitVideos>,
}

impl<S, C> Clone for WebCatalogClient<S, C> {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            tokens: self.tokens.clone(),
            storefront: self.storefront.clone(),
            endpoint: self.endpoint.clone(),
            artwork_cache: self.artwork_cache.clone(),
            feed_cache: self.feed_cache.clone(),
            portrait_videos: self.portrait_videos.clone(),
        }
    }
}

impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Creates a web-player Catalog client for one storefront.
    pub fn new(
        tokens: WebPlayerTokenManager<S, C>,
        storefront: impl Into<String>,
    ) -> Result<Self, CatalogError> {
        Self::with_endpoint(tokens, storefront.into(), WEB_PLAYER_API)
    }

    fn with_endpoint(
        tokens: WebPlayerTokenManager<S, C>,
        storefront: String,
        endpoint: &str,
    ) -> Result<Self, CatalogError> {
        let endpoint = Url::parse(endpoint)
            .map_err(|_| CatalogError::InvalidConfiguration("API endpoint is invalid"))?;
        Ok(Self {
            client: http_client()?,
            tokens,
            storefront: validate_storefront(storefront)?,
            endpoint,
            artwork_cache: std::sync::Arc::new(artwork_cache::ArtworkCache::default()),
            feed_cache: Default::default(),
            portrait_videos: Default::default(),
        })
    }

    /// Public pages and personal metadata use separate lifecycle-owned files.
    pub fn with_feed_cache(
        mut self,
        public: Option<std::path::PathBuf>,
        personal: Option<std::path::PathBuf>,
    ) -> Self {
        self.feed_cache = feed_cache::FeedCache::new(public, personal);
        self
    }
    /// Reads the last complete page for this storefront without a network request.
    pub async fn cached_feed(
        &self,
        target: cestbon_domain::FeedTarget,
    ) -> Option<cestbon_domain::FeedPage> {
        self.feed_cache.load(&self.storefront, &target).await
    }
    /// Clears cached personal recommendations when the account changes.
    pub async fn clear_personal_feed_cache(&self) {
        self.portrait_videos.clear();
        self.feed_cache.clear_personal().await;
    }
    /// One read-only GET with web origin headers; the Token Manager retries a 401 once.
    async fn web_get(&self, url: Url) -> Result<reqwest::Response, CatalogError> {
        let client = self.client.clone();
        self.tokens
            .request(|token| {
                let client = client.clone();
                let url = url.clone();
                async move {
                    let response = client
                        .get(url)
                        .bearer_auth(token.expose_secret())
                        .header(ORIGIN, "https://music.apple.com")
                        .header(REFERER, "https://music.apple.com/")
                        .send()
                        .await
                        .map_err(|error| {
                            if error.is_timeout() {
                                TokenError::RefreshTimedOut
                            } else {
                                TokenError::Transport
                            }
                        })?;
                    let status = response.status();
                    if !status.is_success() {
                        return Err(
                            http_status_error(status, response.headers().get(RETRY_AFTER))
                                .into_token_error(),
                        );
                    }
                    Ok(response)
                }
            })
            .await
            .map_err(CatalogError::Token)
    }

    async fn public_get(&self, raw: &str) -> Result<reqwest::Response, CatalogError> {
        let mut url = Url::parse(raw).map_err(|_| CatalogError::InvalidResponse)?;
        let origin = url.origin();
        for _ in 0..5 {
            let response = self
                .client
                .get(url.clone())
                .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
                .send()
                .await
                .map_err(CatalogError::transport)?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(CatalogError::InvalidResponse)?;
                url = url
                    .join(location)
                    .map_err(|_| CatalogError::InvalidResponse)?;
                if url.origin() != origin {
                    return Err(CatalogError::InvalidResponse);
                }
                continue;
            }
            if !response.status().is_success() {
                return Err(http_status_error(
                    response.status(),
                    response.headers().get(RETRY_AFTER),
                ));
            }
            return Ok(response);
        }
        Err(CatalogError::InvalidResponse)
    }

    /// Clears the shared catalog credential cache; account credentials are unaffected.
    pub async fn clear_cache(&self) -> Result<(), CatalogError> {
        self.tokens.clear_cache().await.map_err(CatalogError::Token)
    }
    /// Searches web-player Catalog songs and maps them to Cestbon tracks.
    pub async fn search_songs(&self, term: &str, limit: u32) -> Result<Vec<Track>, CatalogError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let mut url = search_url(self.endpoint.as_str(), &self.storefront, term, limit)?;
        url.query_pairs_mut().append_pair("l", "en-US");
        let response = self.web_get(url).await?;
        Ok(decode_songs(response)
            .await?
            .into_iter()
            .filter_map(map_song)
            .collect())
    }
}

fn validate_storefront(storefront: String) -> Result<String, CatalogError> {
    let storefront = storefront.trim().to_ascii_lowercase();
    if storefront.len() != 2 || !storefront.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err(CatalogError::InvalidConfiguration("storefront is invalid"));
    }
    Ok(storefront)
}

fn http_client() -> Result<Client, CatalogError> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(CatalogError::transport)
}

fn search_url(base: &str, storefront: &str, term: &str, limit: u32) -> Result<Url, CatalogError> {
    let mut url = Url::parse(base)
        .and_then(|base| base.join(&format!("v1/catalog/{storefront}/search")))
        .map_err(|_| CatalogError::InvalidConfiguration("API endpoint is invalid"))?;
    url.query_pairs_mut()
        .append_pair("term", term)
        .append_pair("types", "songs")
        .append_pair("limit", &limit.clamp(1, 25).to_string());
    Ok(url)
}

async fn decode_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, CatalogError> {
    serde_json::from_slice(&response_bytes(response).await?)
        .map_err(|_| CatalogError::InvalidResponse)
}

async fn response_bytes(mut response: reqwest::Response) -> Result<Vec<u8>, CatalogError> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(CatalogError::ResponseTooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(CatalogError::transport)? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            return Err(CatalogError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
async fn decode_songs(response: reqwest::Response) -> Result<Vec<CatalogSong>, CatalogError> {
    let payload: CatalogSearchResponse = decode_json(response).await?;
    Ok(payload
        .results
        .songs
        .map(|songs| songs.data)
        .unwrap_or_default())
}

fn http_status_error(
    status: StatusCode,
    retry_after: Option<&reqwest::header::HeaderValue>,
) -> CatalogError {
    let retry_after = retry_after
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_retry_after(value, SystemTime::now()));
    CatalogError::HttpStatus {
        status,
        retry_after,
    }
}

fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    value
        .parse::<u64>()
        .map(Duration::from_secs)
        .ok()
        .or_else(|| {
            httpdate::parse_http_date(value)
                .ok()
                .map(|date| date.duration_since(now).unwrap_or_default())
        })
}

/// Errors at an Apple Catalog adapter boundary.
#[derive(Debug)]
pub enum CatalogError {
    /// The caller supplied an invalid storefront or endpoint.
    InvalidConfiguration(&'static str),
    /// The request failed before receiving a response or its body was invalid.
    Transport {
        /// Whether the failure was caused by a request timeout.
        timed_out: bool,
    },
    /// The response could not be decoded as the expected catalog schema.
    InvalidResponse,
    /// The response exceeded its bounded JSON payload budget.
    ResponseTooLarge,
    /// The endpoint returned an unsuccessful status.
    HttpStatus {
        /// HTTP status code, without response body or request headers.
        status: StatusCode,
        /// Optional parsed Retry-After delay.
        retry_after: Option<Duration>,
    },
    /// The shared Web Player token manager failed to provide a credential.
    Token(TokenError),
}

impl CatalogError {
    fn transport(error: reqwest::Error) -> Self {
        Self::Transport {
            timed_out: error.is_timeout(),
        }
    }

    fn into_token_error(self) -> TokenError {
        match self {
            Self::HttpStatus {
                status,
                retry_after,
            } => TokenError::HttpStatus {
                status: status.as_u16(),
                retry_after,
            },
            Self::Transport { timed_out: true } => TokenError::RefreshTimedOut,
            Self::Transport { timed_out: false } => TokenError::Transport,
            Self::InvalidConfiguration(_) | Self::InvalidResponse | Self::ResponseTooLarge => {
                TokenError::Transport
            }
            Self::Token(error) => error,
        }
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration(message) => {
                write!(formatter, "invalid Apple Catalog configuration: {message}")
            }
            Self::Transport { timed_out: true } => {
                formatter.write_str("Apple Catalog request timed out")
            }
            Self::Transport { timed_out: false } => {
                formatter.write_str("Apple Catalog transport or response decoding failed")
            }
            Self::InvalidResponse => formatter.write_str("Apple Catalog response is invalid"),
            Self::ResponseTooLarge => {
                formatter.write_str("Apple Catalog response exceeds the byte limit")
            }
            Self::HttpStatus { status, .. } => {
                write!(formatter, "Apple Catalog returned HTTP {status}")
            }
            Self::Token(error) => write!(formatter, "web-player token request failed: {error}"),
        }
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport { .. } => None,
            Self::Token(error) => Some(error),
            Self::InvalidConfiguration(_)
            | Self::HttpStatus { .. }
            | Self::InvalidResponse
            | Self::ResponseTooLarge => None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CatalogSearchResponse {
    results: CatalogResults,
}
#[derive(Debug, Deserialize)]
struct CatalogResults {
    songs: Option<CatalogCollection<CatalogSong>>,
}
#[derive(Debug, Deserialize)]
struct CatalogCollection<T> {
    data: Vec<T>,
}
#[derive(Debug, Deserialize)]
struct CatalogSong {
    id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    attributes: Option<CatalogSongAttributes>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogSongAttributes {
    name: Option<String>,
    artist_name: Option<String>,
    album_name: Option<String>,
    duration_in_millis: Option<u64>,
}

fn map_song(song: CatalogSong) -> Option<Track> {
    if song.id.trim().is_empty() || song.kind.as_deref().is_some_and(|kind| kind != "songs") {
        return None;
    }
    let attributes = song.attributes?;
    let title = attributes.name?.trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let id = TrackId::new(format!("apple-music:song:{}", song.id)).ok()?;
    let duration = attributes.duration_in_millis.map(Duration::from_millis);
    Some(Track::new(id, title).ok()?.with_metadata(
        attributes.artist_name,
        attributes.album_name,
        duration,
    ))
}

impl From<CatalogError> for CatalogFailure {
    fn from(error: CatalogError) -> Self {
        match error {
            CatalogError::InvalidResponse | CatalogError::ResponseTooLarge => {
                CatalogFailure::InvalidResponse
            }
            CatalogError::Transport { timed_out: true } => CatalogFailure::TimedOut,
            CatalogError::Token(TokenError::RefreshTimedOut) => CatalogFailure::TimedOut,
            CatalogError::HttpStatus {
                status,
                retry_after,
            } => match status.as_u16() {
                401 | 403 => CatalogFailure::Unauthorized,
                429 => CatalogFailure::RateLimited { retry_after },
                _ => CatalogFailure::Unavailable,
            },
            CatalogError::Token(TokenError::HttpStatus {
                status,
                retry_after,
            }) => match status {
                401 | 403 => CatalogFailure::Unauthorized,
                429 => CatalogFailure::RateLimited { retry_after },
                _ => CatalogFailure::Unavailable,
            },
            _ => CatalogFailure::Unavailable,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::Duration;
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    pub(crate) const NOW: u64 = 1_700_000_000;

    #[derive(Clone)]
    pub(crate) struct FixedClock;
    impl Clock for FixedClock {
        fn unix_seconds(&self) -> Result<u64, TokenError> {
            Ok(NOW)
        }
    }

    #[derive(Clone)]
    pub(crate) struct Bundles(pub(crate) Arc<Mutex<VecDeque<String>>>);
    impl BundleSource for Bundles {
        async fn fetch_bundle(&self) -> Result<String, TokenError> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(TokenError::Transport)
        }
    }

    pub(crate) fn jwt(exp: u64) -> String {
        let head =
            serde_json::to_vec(&serde_json::json!({"alg":"ES256","typ":"JWT","kid":"WebPlayKid"}))
                .unwrap();
        let body = serde_json::to_vec(&serde_json::json!({"iss":"AMPWebPlay","exp":exp})).unwrap();
        format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(head),
            URL_SAFE_NO_PAD.encode(body),
            URL_SAFE_NO_PAD.encode([0u8; 64])
        )
    }

    pub(crate) fn bundle(exp: u64) -> String {
        format!("const token = '{}';", jwt(exp))
    }

    pub(crate) fn client(endpoint: &str) -> WebCatalogClient<Bundles, FixedClock> {
        let source = Bundles(Arc::new(Mutex::new(VecDeque::from([bundle(NOW + 900)]))));
        let manager = WebPlayerTokenManager::with_clock(source, FixedClock);
        let mut client = WebCatalogClient::with_endpoint(manager, "cn".into(), endpoint).unwrap();
        client.client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        client
    }

    pub(crate) fn request_headers(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 512];
        while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
            let count = stream.read(&mut buffer).unwrap();
            assert!(count > 0 && bytes.len() + count <= 16 * 1024);
            bytes.extend_from_slice(&buffer[..count]);
        }
        String::from_utf8(bytes).unwrap()
    }

    pub(crate) fn response(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use std::collections::VecDeque;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn maps_camel_case_apple_response_fields() {
        let payload: CatalogSearchResponse = serde_json::from_str(
            r#"{"results":{"songs":{"data":[{"id":"42","attributes":{"name":"Song","artistName":"Artist","albumName":"Album","durationInMillis":90000}}]}}}"#,
        ).unwrap();
        let track = map_song(
            payload
                .results
                .songs
                .unwrap()
                .data
                .into_iter()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(track.artist(), Some("Artist"));
        assert_eq!(track.album(), Some("Album"));
        assert_eq!(track.duration(), Some(Duration::from_secs(90)));
    }

    #[test]
    fn storefront_is_validated() {
        assert_eq!(validate_storefront("CN".into()).unwrap(), "cn");
        for value in ["", "cn/path", "abc", "12"] {
            assert!(matches!(
                validate_storefront(value.into()),
                Err(CatalogError::InvalidConfiguration(_))
            ));
        }
    }

    #[tokio::test]
    async fn web_catalog_uses_shared_manager_and_refreshes_once_on_401() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for (expected_token, status, body) in [
                (jwt(NOW + 800), 401, "not authorized"),
                (
                    jwt(NOW + 900),
                    200,
                    r#"{"results":{"songs":{"data":[{"id":"42","attributes":{"name":"Fixture song","artistName":"Fixture artist","albumName":"Fixture album","durationInMillis":90000}}]}}}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let request = request_headers(&mut stream);
                assert!(
                    request.starts_with("GET /v1/catalog/cn/search?")
                        || request.starts_with("GET /v1/catalog/cn/search&")
                );
                let request_line = request.lines().next().unwrap();
                assert!(request_line.contains("term=a+phrase+%26+query"));
                assert!(request_line.contains("types=songs"));
                assert!(request_line.contains("limit=25"));
                assert!(
                    request.contains("Authorization: Bearer ")
                        || request.contains("authorization: Bearer ")
                );
                assert!(request.lines().any(|line| {
                    line.split_once(':').is_some_and(|(key, value)| {
                        key.eq_ignore_ascii_case("authorization")
                            && value.trim() == format!("Bearer {expected_token}")
                    })
                }));
                assert!(request.lines().any(|line| {
                    line.split_once(':').is_some_and(|(key, value)| {
                        key.eq_ignore_ascii_case("origin")
                            && value.trim() == "https://music.apple.com"
                    })
                }));
                assert!(request.lines().any(|line| {
                    line.split_once(':').is_some_and(|(key, value)| {
                        key.eq_ignore_ascii_case("referer")
                            && value.trim() == "https://music.apple.com/"
                    })
                }));
                assert!(!request.to_ascii_lowercase().contains("media-user-token"));
                stream.write_all(response(status, body).as_bytes()).unwrap();
            }
        });
        let source = Bundles(Arc::new(Mutex::new(VecDeque::from([
            bundle(NOW + 800),
            bundle(NOW + 900),
        ]))));
        let manager = WebPlayerTokenManager::with_clock(source.clone(), FixedClock);
        let mut client = WebCatalogClient::with_endpoint(manager, "cn".into(), &endpoint).unwrap();
        client.client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let tracks = client.search_songs("a phrase & query", 99).await.unwrap();
        server.join().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id().as_str(), "apple-music:song:42");
        assert_eq!(tracks[0].title(), "Fixture song");
        assert_eq!(tracks[0].artist(), Some("Fixture artist"));
        assert_eq!(tracks[0].duration(), Some(Duration::from_secs(90)));
        assert!(
            source.0.lock().unwrap().is_empty(),
            "manager fetched two bundles"
        );
    }

    #[tokio::test]
    async fn web_playlist_pages_keep_duplicates_order_and_station_types() {
        use cestbon_domain::{BrowseTarget, CatalogKind};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let fixture = thread::spawn(move || {
            for (path, body) in [
                (
                    "/playlists/pl.test/tracks?limit=25&offset=0",
                    r#"{"data":[{"id":"42","type":"songs","attributes":{"name":"重复","durationInMillis":2000}},{"id":"42","type":"songs","attributes":{"name":"重复","durationInMillis":2000}}],"next":"/v1/catalog/cn/playlists/pl.test/tracks?offset=2"}"#,
                ),
                (
                    "/playlists/pl.test/tracks?limit=25&offset=2",
                    r#"{"data":[{"id":"43","type":"songs","attributes":{"name":"终曲"}}]}"#,
                ),
                (
                    "/search?",
                    r#"{"results":{"stations":{"data":[{"id":"ra.test","type":"stations","attributes":{"name":"电台","isLive":true}}]}}}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let headers = request_headers(&mut stream);
                assert!(headers.lines().next().unwrap().contains(path));
                assert!(!headers.to_ascii_lowercase().contains("music-user-token"));
                stream.write_all(response(200, body).as_bytes()).unwrap();
            }
        });
        let manager = WebPlayerTokenManager::with_clock(
            Bundles(Arc::new(Mutex::new(VecDeque::from([bundle(NOW + 900)])))),
            FixedClock,
        );
        let mut client = WebCatalogClient::with_endpoint(manager, "cn".into(), &endpoint).unwrap();
        client.client = Client::builder().no_proxy().build().unwrap();
        let target = BrowseTarget::Playlist("pl.test".into());
        let page = client.browse(target.clone(), 0).await.unwrap();
        assert_eq!(page.items[0], page.items[1]);
        assert_eq!(
            page.items[0].track.as_ref().unwrap().duration(),
            Some(Duration::from_secs(2))
        );
        let last = client
            .browse(target, page.next_offset.unwrap())
            .await
            .unwrap();
        assert_eq!(last.items[0].external_id, "43");
        assert!(last.next_offset.is_none());
        let radio = client
            .browse(BrowseTarget::Stations("Apple Music".into()), 0)
            .await
            .unwrap();
        assert_eq!(radio.items[0].kind, CatalogKind::Station);
        assert!(radio.items[0].track.is_none());
        fixture.join().unwrap();
    }

    #[test]
    fn missing_titles_attributes_and_ids_are_not_tracks() {
        for item in [
            r#"{"id":"1"}"#,
            r#"{"id":"7","type":"music-videos","attributes":{"name":"Video"}}"#,
            r#"{"id":"1","attributes":{"name":" "}}"#,
            r#"{"id":" ","attributes":{"name":"Song"}}"#,
        ] {
            assert!(map_song(serde_json::from_str(item).unwrap()).is_none());
        }
    }

    fn single_response(wire: String) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let start = std::time::Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(start.elapsed() < Duration::from_secs(3));
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fixture listener: {error}"),
                }
            };
            request_headers(&mut stream);
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream.write_all(wire.as_bytes()).unwrap();
        });
        (endpoint, server)
    }

    #[tokio::test]
    async fn provider_reports_rate_limit_and_malformed_responses_without_secrets() {
        for (wire, expected) in [
            (response(403, "private-response-marker"), CatalogFailure::Unauthorized),
            (response(200, "private-response-marker"), CatalogFailure::InvalidResponse),
            ("HTTP/1.1 429 Fixture\r\nRetry-After: 12\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(), CatalogFailure::RateLimited { retry_after: Some(Duration::from_secs(12)) }),
            (format!("HTTP/1.1 200 Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MAX_RESPONSE_BYTES + 1), CatalogFailure::InvalidResponse),
        ] {
            let (endpoint, server) = single_response(wire);
            let bundles = Bundles(Arc::new(Mutex::new(VecDeque::from([bundle(NOW + 900)]))));
            let manager = WebPlayerTokenManager::with_clock(bundles, FixedClock);
            let mut client = WebCatalogClient::with_endpoint(manager, "cn".to_owned(), &endpoint).unwrap();
            client.client = Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(3)).build().unwrap();
            let result = client.search_songs("query", 1).await.map_err(CatalogFailure::from);
            server.join().unwrap();
            let error = result.unwrap_err();
            assert_eq!(error, expected);
            assert!(!format!("{error} {error:?}").contains("private-response-marker"));
        }
    }

    #[tokio::test]
    async fn empty_web_catalog_search_does_not_fetch_a_bundle() {
        let source = Bundles(Arc::new(Mutex::new(VecDeque::new())));
        let manager = WebPlayerTokenManager::with_clock(source.clone(), FixedClock);
        let client = WebCatalogClient::new(manager, "cn").unwrap();
        assert!(client.search_songs("  ", 10).await.unwrap().is_empty());
        assert!(source.0.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn album_artist_and_chart_use_web_credentials() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = test_support::client(&format!("http://{}/", server.local_addr().unwrap()));
        let listener = std::thread::spawn(move || {
            for (route, status, body) in [
                (
                    "albums/10?include=tracks%2Cartists",
                    200,
                    r#"{"data":[{"id":"10","type":"albums","attributes":{"name":"Home"},"relationships":{"artists":{"data":[{"id":"20","type":"artists"}]},"tracks":{"data":[{"id":"31","type":"songs","attributes":{"name":"First"}}],"next":"/more"}}}]}"#,
                ),
                (
                    "artists/20?include=albums",
                    200,
                    r#"{"data":[{"id":"20","type":"artists","attributes":{"name":"River"},"relationships":{"albums":{"data":[{"id":"10","type":"albums","attributes":{"name":"Home"}}]}}}]}"#,
                ),
                (
                    "charts?types=songs&chart=most-played&limit=2",
                    200,
                    r#"{"results":{"songs":[{"chart":"most-played","data":[{"id":"33","attributes":{"name":"Third"}},{"id":"31","attributes":{"name":"First"}}]}]}}"#,
                ),
                ("albums/99?include=tracks%2Cartists", 404, "{}"),
            ] {
                let (mut stream, _) = server.accept().unwrap();
                let headers = request_headers(&mut stream);
                assert!(headers.starts_with(&format!("GET /v1/catalog/cn/{route} HTTP/1.1")));
                let headers = headers.to_ascii_lowercase();
                assert!(headers.contains(&format!(
                    "authorization: bearer {}",
                    jwt(NOW + 900).to_ascii_lowercase()
                )));
                assert!(headers.contains("origin: https://music.apple.com"));
                assert!(!headers.contains("music-user-token"));
                stream.write_all(response(status, body).as_bytes()).unwrap();
            }
        });
        let a = client.album("10").await.unwrap();
        assert_eq!(a.album.title(), "Home");
        assert_eq!(a.tracks[0].title(), "First");
        assert!(a.has_more_tracks);
        let ar = client.artist("20").await.unwrap();
        assert_eq!(ar.artist.name(), "River");
        assert_eq!(a.album.artist_id(), Some(ar.artist.id()));
        assert_eq!(ar.albums[0].id(), a.album.id());
        assert!(!ar.has_more_albums);
        let top = client.top_songs(2).await.unwrap();
        assert_eq!(
            top.iter().map(Track::title).collect::<Vec<_>>(),
            ["Third", "First"]
        );
        assert!(matches!(
            client.album("99").await,
            Err(CatalogError::Token(TokenError::HttpStatus {
                status: 404,
                ..
            }))
        ));
        assert!(matches!(
            client.album("../songs").await,
            Err(CatalogError::InvalidConfiguration(_))
        ));
        listener.join().unwrap();
    }
}
