use super::*;
use cestbon_domain::{CatalogKind, SearchHit, Thumbnail};
use image::{ImageReader, Limits};
use std::io::Cursor;

#[derive(Deserialize)]
struct ResultPage {
    results: Sections,
}
#[derive(Deserialize)]
struct Sections {
    top: Option<CatalogCollection<Item>>,
    songs: Option<CatalogCollection<Item>>,
    albums: Option<CatalogCollection<Item>>,
    artists: Option<CatalogCollection<Item>>,
    playlists: Option<CatalogCollection<Item>>,
    stations: Option<CatalogCollection<Item>>,
}
#[derive(Deserialize)]
pub(super) struct Item {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    attributes: Option<Attributes>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attributes {
    name: String,
    artist_name: Option<String>,
    curator_name: Option<String>,
    album_name: Option<String>,
    duration_in_millis: Option<u64>,
    is_live: Option<bool>,
    url: Option<String>,
    artwork: Option<Cover>,
}
#[derive(Deserialize)]
struct Cover {
    url: String,
}
fn https(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then_some(url)
}
pub(super) fn share_url(raw: String) -> Option<String> {
    https(&raw)
        .filter(|u| u.host_str() == Some("music.apple.com"))
        .map(Into::into)
}
pub(super) fn cover_url(raw: &str) -> Option<Url> {
    https(
        &raw.replace("{w}", "512")
            .replace("{h}", "512")
            .replace("{c}", "bb")
            .replace("{f}", "jpg"),
    )
    .filter(|u| u.host_str().is_some_and(|h| h.ends_with(".mzstatic.com")))
}
fn large_cover_url(raw: &str, edge: u32) -> Option<Url> {
    let mut url = cover_url(raw)?;
    let name = url.path_segments()?.next_back()?;
    let (w, rest) = name.split_once('x')?;
    let h: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let (width, height) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    let edge = edge.clamp(512, 1024);
    let ratio = edge as f64 / width.max(height) as f64;
    let name = format!(
        "{}x{}{}",
        (width as f64 * ratio).round() as u32,
        (height as f64 * ratio).round() as u32,
        &rest[h.len()..]
    );
    url.path_segments_mut().ok()?.pop().push(&name);
    Some(url)
}
impl Item {
    pub(super) fn hit(self, top: bool) -> Option<SearchHit> {
        let a = self.attributes?;
        if self.id.is_empty() || a.name.trim().is_empty() {
            return None;
        }
        let track = if self.kind == "songs" {
            Some(
                Track::new(
                    TrackId::new(format!("apple-music:song:{}", self.id)).ok()?,
                    &a.name,
                )
                .ok()?
                .with_metadata(
                    a.artist_name.clone(),
                    a.album_name.clone(),
                    a.duration_in_millis.map(Duration::from_millis),
                ),
            )
        } else {
            None
        };
        let (kind, detail) = match self.kind.as_str() {
            "songs" => (
                CatalogKind::Song,
                [a.artist_name, a.album_name]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            "stations" => (
                CatalogKind::Station,
                if a.is_live == Some(true) {
                    "直播电台"
                } else {
                    "电台"
                }
                .into(),
            ),
            "albums" => (CatalogKind::Album, a.artist_name.unwrap_or_default()),
            "artists" => (CatalogKind::Artist, String::new()),
            "playlists" => (CatalogKind::Playlist, a.curator_name.unwrap_or_default()),
            _ => return None,
        };
        Some(SearchHit {
            kind,
            external_id: self.id,
            track,
            title: a.name,
            subtitle: detail,
            top,
            share_url: a.url.and_then(share_url),
            artwork_url: a
                .artwork
                .and_then(|c| {
                    let raw = if kind == CatalogKind::Song {
                        c.url.replace("{w}", "256").replace("{h}", "256")
                    } else {
                        c.url
                    };
                    cover_url(&raw)
                })
                .map(Into::into),
            artwork: None,
        })
    }
}
impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// 按目录 ID 读取歌曲；不改变搜索或详情页面状态。
    pub async fn song(&self, id: &str) -> Result<Option<SearchHit>, CatalogError> {
        if id.is_empty() || !id.bytes().all(|value| value.is_ascii_digit()) {
            return Err(CatalogError::InvalidConfiguration("invalid song ID"));
        }
        let mut url = self
            .endpoint
            .join(&format!("v1/catalog/{}/songs", self.storefront))
            .map_err(|_| CatalogError::InvalidResponse)?;
        url.query_pairs_mut().append_pair("ids", id);
        let page: CatalogCollection<Item> = decode_json(self.web_get(url).await?).await?;
        Ok(page
            .data
            .into_iter()
            .find(|item| item.id == id && item.kind == "songs")
            .and_then(|item| item.hit(false)))
    }
    /// 用 Apple 提供的店面映射解析换版录音。响应可以包含其他资源，不能按返回次序配对。
    pub async fn equivalent_song(&self, id: &str) -> Result<Option<SearchHit>, CatalogError> {
        if !id.parse::<u64>().is_ok_and(|id| id > 0) || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CatalogError::InvalidConfiguration("invalid song ID"));
        }
        let mut url = self
            .endpoint
            .join(&format!("v1/catalog/{}/songs", self.storefront))
            .map_err(|_| CatalogError::InvalidResponse)?;
        url.query_pairs_mut().append_pair("filter[equivalents]", id);
        let body: serde_json::Value = decode_json(self.web_get(url).await?).await?;
        let Some(links) = body["meta"]["filters"]["equivalents"][id].as_array() else {
            return Ok(None);
        };
        let rows = body["data"]
            .as_array()
            .ok_or(CatalogError::InvalidResponse)?;
        for link in links.iter().filter(|l| l["type"] == "songs") {
            let Some(target) = link["id"].as_str() else {
                continue;
            };
            if let Some(row) = rows.iter().find(|r| {
                r["type"] == "songs"
                    && r["id"] == target
                    && r["attributes"]["playParams"]["id"] == target
            }) {
                let item: Item = serde_json::from_value(row.clone())
                    .map_err(|_| CatalogError::InvalidResponse)?;
                return Ok(item.hit(false));
            }
        }
        Ok(None)
    }
    /// 获取公开封面，不附加目录或账号凭据。
    pub async fn thumbnail(&self, raw: &str) -> Result<Thumbnail, CatalogError> {
        let url = cover_url(raw).ok_or(CatalogError::InvalidResponse)?;
        self.fetch_cover(url).await
    }
    /// Requests a bounded high-resolution rendition while preserving its aspect and crop.
    pub async fn artwork(&self, raw: &str, edge: u32) -> Result<Thumbnail, CatalogError> {
        let url = large_cover_url(raw, edge)
            .or_else(|| cover_url(raw))
            .ok_or(CatalogError::InvalidResponse)?;
        self.fetch_cover(url).await
    }
    async fn fetch_cover(&self, url: Url) -> Result<Thumbnail, CatalogError> {
        super::artwork_cache::fetch(&self.client, &self.artwork_cache, url).await
    }

    /// Changes when a refreshed artwork URL has new pixels.
    pub fn artwork_revision(&self) -> u64 {
        self.artwork_cache.revision()
    }

    /// Revalidates displayed artwork on its next read while retaining cached pixels.
    pub fn refresh_artwork(&self) {
        self.artwork_cache.refresh();
    }
}
/// Apple's ranked `top` results first, then each typed collection in service order.
fn collect_hits(page: ResultPage, limit: u32) -> Vec<SearchHit> {
    let r = page.results;
    let groups: Vec<_> = [r.songs, r.albums, r.artists, r.playlists, r.stations]
        .into_iter()
        .flatten()
        .flat_map(|s| {
            s.data
                .into_iter()
                .take(limit as usize)
                .filter_map(|i| i.hit(false))
        })
        .collect();
    let mut hits = Vec::new();
    for item in r.top.into_iter().flat_map(|s| s.data).take(limit as usize) {
        // A top resource can be an identifier; use its typed collection for display metadata.
        let hit = if item.attributes.is_some() {
            item.hit(true)
        } else {
            groups
                .iter()
                .find(|h| {
                    h.external_id == item.id
                        && matches!(
                            (h.kind, item.kind.as_str()),
                            (CatalogKind::Song, "songs")
                                | (CatalogKind::Album, "albums")
                                | (CatalogKind::Artist, "artists")
                                | (CatalogKind::Playlist, "playlists")
                                | (CatalogKind::Station, "stations")
                        )
                })
                .cloned()
        };
        if let Some(mut row) = hit {
            row.top = true;
            hits.push(row)
        }
    }
    hits.extend(groups);
    hits
}

impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Searches the web-player-compatible host with the shared web JWT; one 401 refresh.
    pub async fn search(&self, term: &str, limit: u32) -> Result<Vec<SearchHit>, CatalogError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 25);
        let mut url = self
            .endpoint
            .join(&format!("v1/catalog/{}/search", self.storefront))
            .map_err(|_| CatalogError::InvalidConfiguration("API endpoint is invalid"))?;
        url.query_pairs_mut()
            .append_pair("term", term)
            .append_pair("types", "songs,albums,artists,playlists,stations")
            .append_pair("with", "topResults")
            .append_pair("limit", &limit.to_string());
        let response = self.web_get(url).await?;
        Ok(collect_hits(decode_json(response).await?, limit))
    }
}
pub(super) fn decode_cover(bytes: Vec<u8>) -> Result<Thumbnail, CatalogError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| CatalogError::InvalidResponse)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| CatalogError::InvalidResponse)?;
    let rgba = if decoded.width() > 1024 || decoded.height() > 1024 {
        decoded.thumbnail(1024, 1024)
    } else {
        decoded
    }
    .into_rgba8();
    Ok(Thumbnail {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_artwork_preserves_crop_and_aspect_and_decodes_hd_pixels() {
        let url = large_cover_url(
            "https://is1-ssl.mzstatic.com/image/thumb/a/480x270sr.jpg",
            1024,
        )
        .unwrap();
        assert!(url.path().ends_with("1024x576sr.jpg"));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(960, 540)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let cover = decode_cover(encoded.into_inner()).unwrap();
        assert_eq!((cover.width, cover.height), (960, 540));
        assert!(large_cover_url("https://is1-ssl.mzstatic.com/0x0.jpg", 1024).is_none());
    }
    #[tokio::test]
    async fn equivalents_follow_the_requested_mapping_and_require_play_parameters() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client =
            crate::test_support::client(&format!("http://{}/", listener.local_addr().unwrap()));
        let server = std::thread::spawn(move || {
            use std::io::Write;
            let (mut stream, _) = listener.accept().unwrap();
            let request = crate::test_support::request_headers(&mut stream);
            assert!(request.starts_with("GET /v1/catalog/cn/songs?filter%5Bequivalents%5D=42 "));
            let body = r#"{"data":[{"id":"33","type":"songs","attributes":{"name":"无播放参数"}},{"id":"44","type":"songs","attributes":{"name":"其他歌曲","playParams":{"id":"44"}}},{"id":"55","type":"songs","attributes":{"name":"等效录音","playParams":{"id":"55"}}}],"meta":{"filters":{"equivalents":{"42":[{"type":"songs","id":"33"},{"type":"songs","id":"55"}]}}}}"#;
            stream
                .write_all(crate::test_support::response(200, body).as_bytes())
                .unwrap();
        });
        let hit = client.equivalent_song("42").await.unwrap().unwrap();
        server.join().unwrap();
        assert_eq!(hit.external_id, "55");
        assert!(client.equivalent_song("invalid").await.is_err());
    }
    #[tokio::test]
    async fn song_lookup_preserves_identity_and_artwork() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client =
            crate::test_support::client(&format!("http://{}/", listener.local_addr().unwrap()));
        let server = std::thread::spawn(move || {
            use std::io::Write;
            let (mut stream, _) = listener.accept().unwrap();
            let request = crate::test_support::request_headers(&mut stream);
            assert!(request.starts_with("GET /v1/catalog/cn/songs?ids=42 "));
            let body = r#"{"data":[{"id":"42","type":"songs","attributes":{"name":"夜航","artwork":{"url":"https://is1-ssl.mzstatic.com/a/{w}x{h}.jpg"}}}]}"#;
            stream
                .write_all(crate::test_support::response(200, body).as_bytes())
                .unwrap();
        });
        let hit = client.song("42").await.unwrap().unwrap();
        server.join().unwrap();
        assert_eq!(hit.track.unwrap().id().as_str(), "apple-music:song:42");
        assert_eq!(
            hit.artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/a/256x256.jpg")
        );
    }
    #[tokio::test]
    async fn maps_web_top_and_collection_order_and_artwork() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let c = crate::test_support::client(&format!("http://{}/", listener.local_addr().unwrap()));
        let t = std::thread::spawn(move || {
            use std::io::Write;
            let (mut s, _) = listener.accept().unwrap();
            let headers = crate::test_support::request_headers(&mut s);
            let target = headers
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            let url = Url::parse("http://localhost")
                .unwrap()
                .join(target)
                .unwrap();
            let q = url
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(q["with"], "topResults");
            assert_eq!(q["types"], "songs,albums,artists,playlists,stations");
            assert_eq!(q["term"], "风 & 雨");
            assert!(headers.to_ascii_lowercase().contains(&format!(
                "authorization: bearer {}\r\n",
                crate::test_support::jwt(crate::test_support::NOW + 900).to_ascii_lowercase()
            )));
            assert!(!headers.to_ascii_lowercase().contains("music-user-token"));
            let body = r#"{"results":{"top":{"data":[{"id":"5","type":"artists"}]},"songs":{"data":[{"id":"9","type":"songs","attributes":{"name":"Nine","artwork":{"url":"https://is1-ssl.mzstatic.com/a/{w}x{h}.jpg"}}},{"id":"1","type":"songs","attributes":{"name":"One"}}]},"albums":{"data":[{"id":"3","type":"albums","attributes":{"name":"Album"}}]},"artists":{"data":[{"id":"5","type":"artists","attributes":{"name":"A"}}]},"playlists":{"data":[{"id":"pl.a","type":"playlists","attributes":{"name":"P"}}]}}}"#;
            s.write_all(crate::test_support::response(200, body).as_bytes())
                .unwrap();
        });
        let hits = c.search(" 风 & 雨 ", 5).await.unwrap();
        t.join().unwrap();
        assert!(hits[0].top);
        assert_eq!(
            hits.iter()
                .map(|h| h.external_id.as_str())
                .collect::<Vec<_>>(),
            ["5", "9", "1", "3", "5", "pl.a"]
        );
        assert_eq!(
            hits[1].artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/a/256x256.jpg")
        );
        assert!(cover_url("https://mzstatic.com.invalid/cover.jpg").is_none());
        assert!(
            decode_cover(
                include_bytes!("../../../apps/cestbon/tests/fixtures/night-notes.png").to_vec()
            )
            .is_ok()
        );
    }
}
