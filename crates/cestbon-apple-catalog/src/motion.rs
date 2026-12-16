use super::*;
use cestbon_domain::{CatalogKind, FeedLayout, MotionArtwork};
use serde_json::Value;
use std::{sync::Mutex, time::Instant};

// The home response already includes these URLs. Keep just the last batch for
// each resource kind in memory, including cards without a video.
#[derive(Default)]
pub(super) struct PortraitVideos(Mutex<Vec<Batch>>);
struct Batch {
    kind: CatalogKind,
    fetched: Instant,
    posters: Vec<(String, Option<Url>)>,
}

impl PortraitVideos {
    pub(super) fn update(&self, kind: CatalogKind, items: &[Value]) {
        let posters = items
            .iter()
            .filter_map(|item| {
                Some((
                    item.get("id")?.as_str()?.to_owned(),
                    artwork_video(item, FeedLayout::Portrait),
                ))
            })
            .collect();
        let mut batches = self.0.lock().unwrap();
        batches.retain(|batch| batch.kind != kind);
        batches.push(Batch {
            kind,
            fetched: Instant::now(),
            posters,
        });
    }

    fn get(&self, kind: CatalogKind, id: &str) -> Option<Option<Url>> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|batch| batch.kind == kind && batch.fetched.elapsed() < Duration::from_secs(300))?
            .posters
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, url)| url.clone())
    }

    pub(super) fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

fn video_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            host.ends_with(".itunes.apple.com") || host.ends_with(".mzstatic.com")
        }))
    .then_some(url)
}

fn artwork_video(item: &Value, layout: FeedLayout) -> Option<Url> {
    let video = item.pointer("/attributes/editorialVideo")?;
    let names: &[&str] = match layout {
        FeedLayout::Portrait => &["motionTallVideo3x4", "motionDetailTall"],
        FeedLayout::Hero => &[
            "motionArtistWide16x9",
            "motionArtistFullscreen16x9",
            "motionWideVideo16x9",
            "motionWideVideo21x9",
            "motionSquareVideo1x1",
        ],
        _ => &["motionSquareVideo1x1", "motionDetailSquare"],
    };
    names
        .iter()
        .find_map(|name| video_url(video.get(*name)?.get("video")?.as_str()?))
}

// Select a rendition before opening the decoder: HLS defaults can otherwise decode 4K art.
fn rendition(base: &Url, manifest: &str, edge: u32) -> Option<MotionArtwork> {
    let mut size = None;
    let mut avc = false;
    let mut bandwidth = 0;
    let mut variants = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if let Some(info) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            avc = info.contains("avc1.");
            bandwidth = info
                .split(',')
                .find_map(|part| part.strip_prefix("BANDWIDTH=")?.parse::<u32>().ok())
                .unwrap_or(0);
            size = info.split(',').find_map(|part| {
                let (w, h) = part.strip_prefix("RESOLUTION=")?.split_once('x')?;
                Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
            });
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some((width, height)) = size.take()
            && width > 0
            && height > 0
            && let Ok(url) = base.join(line)
            && video_url(url.as_str()).is_some()
        {
            variants.push((
                MotionArtwork {
                    url: url.into(),
                    clip: None,
                    width,
                    height,
                },
                avc,
                bandwidth,
            ));
        }
    }
    variants.sort_by_key(|(v, avc, bandwidth)| {
        (v.width.max(v.height), *avc, std::cmp::Reverse(*bandwidth))
    });
    variants
        .iter()
        .rev()
        .find(|(v, _, _)| v.width.max(v.height) <= edge)
        .or_else(|| variants.first())
        .map(|(art, _, _)| art.clone())
}

// Some posters use one short MP4 with a byte range for each HLS segment.
// Only the complete, contiguous, unencrypted form can be looped as a single file.
fn poster_file(base: &Url, manifest: &str) -> Option<(Url, usize)> {
    let mut file = None;
    let mut end = 0;
    let mut segment = None;
    for line in manifest.lines().map(str::trim) {
        if let Some(map) = line.strip_prefix("#EXT-X-MAP:URI=\"") {
            let (uri, range) = map.split_once("\",BYTERANGE=\"")?;
            if file.is_some() {
                return None;
            }
            file = Some(uri);
            end = range.strip_suffix("@0\"")?.parse::<usize>().ok()?;
        } else if let Some(range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (length, offset) = range.split_once('@')?;
            if offset.parse::<usize>().ok()? != end {
                return None;
            }
            segment = Some(length.parse::<usize>().ok()?);
        } else if line.starts_with("#EXT-X-KEY") || line.starts_with("#EXT-X-DISCONTINUITY") {
            return None;
        } else if !line.is_empty() && !line.starts_with('#') {
            if Some(line) != file {
                return None;
            }
            end = end.checked_add(segment.take()?)?;
        }
    }
    if end > MAX_RESPONSE_BYTES
        || !manifest.trim_end().ends_with("#EXT-X-ENDLIST")
        || !manifest.contains("#EXTINF:")
    {
        return None;
    }
    Some((video_url(base.join(file?).ok()?.as_str())?, end))
}

impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Fetch motion only for artwork currently on screen; editorial HTML omits these assets.
    pub async fn motion_artwork(
        &self,
        kind: CatalogKind,
        id: &str,
        layout: FeedLayout,
    ) -> Result<Option<MotionArtwork>, CatalogError> {
        self.motion_resource(kind, id, layout, None).await
    }
    /// Reads motion metadata for personal mixes using the active account authorization.
    pub async fn personal_motion_artwork(
        &self,
        id: &str,
        layout: FeedLayout,
        application_token: &str,
        user_token: &str,
    ) -> Result<Option<MotionArtwork>, CatalogError> {
        self.motion_resource(
            CatalogKind::Playlist,
            id,
            layout,
            Some((application_token, user_token)),
        )
        .await
    }
    async fn motion_resource(
        &self,
        kind: CatalogKind,
        id: &str,
        layout: FeedLayout,
        access: Option<(&str, &str)>,
    ) -> Result<Option<MotionArtwork>, CatalogError> {
        if layout == FeedLayout::Portrait
            && let Some(video) = self.portrait_videos.get(kind, id)
        {
            return self.motion_manifest(video, layout).await;
        }
        let resource = match kind {
            CatalogKind::Album => "albums",
            CatalogKind::Playlist => "playlists",
            CatalogKind::Song => "songs",
            CatalogKind::Station => "stations",
            CatalogKind::Artist => "artists",
        };
        if id.is_empty()
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return Err(CatalogError::InvalidResponse);
        }
        let endpoint = self.endpoint.clone();
        let mut url = endpoint
            .join(&format!("v1/catalog/{}/{resource}/{id}", self.storefront))
            .map_err(|_| CatalogError::InvalidResponse)?;
        url.query_pairs_mut()
            .append_pair("extend", "editorialVideo")
            .append_pair("platform", "web");
        if kind == CatalogKind::Song {
            url.query_pairs_mut()
                .append_pair("include", "albums")
                .append_pair("extend[albums]", "editorialVideo");
        }
        let response = match access {
            Some((application_token, user_token)) => {
                self.authorized_get(url, application_token, user_token)
                    .await?
            }
            None => self.web_get(url).await?,
        };
        let value: Value = decode_json(response).await?;
        let Some(item) = value.pointer("/data/0") else {
            return Ok(None);
        };
        let url = artwork_video(item, layout).or_else(|| {
            item.pointer("/relationships/albums/data")?
                .as_array()?
                .iter()
                .find_map(|album| artwork_video(album, layout))
        });
        self.motion_manifest(url, layout).await
    }

    async fn motion_manifest(
        &self,
        url: Option<Url>,
        layout: FeedLayout,
    ) -> Result<Option<MotionArtwork>, CatalogError> {
        let Some(url) = url else { return Ok(None) };
        let response = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(CatalogError::transport)?;
        if !response.status().is_success() {
            return Err(http_status_error(
                response.status(),
                response.headers().get(RETRY_AFTER),
            ));
        }
        let bytes = response_bytes(response).await?;
        let manifest = std::str::from_utf8(&bytes).map_err(|_| CatalogError::InvalidResponse)?;
        let portrait = layout == FeedLayout::Portrait;
        let Some(mut art) = rendition(&url, manifest, if portrait { 560 } else { 768 }) else {
            return Ok(None);
        };
        if portrait {
            if (art.width as f64 / art.height as f64 - 0.75).abs() >= 0.02 {
                return Ok(None);
            }
            // Other HLS layouts and slow transfers stay on the streaming path.
            if let Ok(Some(clip)) =
                tokio::time::timeout(Duration::from_secs(5), self.poster_clip(&art.url)).await
            {
                art.clip = Some(clip.into());
            }
        }
        Ok(Some(art))
    }

    async fn poster_clip(&self, url: &str) -> Option<Vec<u8>> {
        let playlist = self
            .client
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let base = playlist.url().clone();
        let bytes = response_bytes(playlist).await.ok()?;
        let (file, size) = poster_file(&base, std::str::from_utf8(&bytes).ok()?)?;
        let response = self
            .client
            .get(file)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let clip = response_bytes(response).await.ok()?;
        (clip.len() == size).then_some(clip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn home_batch_distinguishes_static_posters_from_unseen_resources() {
        let batch = PortraitVideos::default();
        batch.update(CatalogKind::Playlist, &[
            json!({"id":"a", "attributes":{"editorialVideo":{"motionDetailTall":{"video":"https://mvod.itunes.apple.com/tall.m3u8"}}}}),
            json!({"id":"b", "attributes":{}}),
        ]);
        assert_eq!(
            batch
                .get(CatalogKind::Playlist, "a")
                .flatten()
                .unwrap()
                .path(),
            "/tall.m3u8"
        );
        assert_eq!(batch.get(CatalogKind::Playlist, "b"), Some(None));
        assert_eq!(batch.get(CatalogKind::Album, "a"), None);
        batch.clear();
        assert_eq!(batch.get(CatalogKind::Playlist, "a"), None);
    }

    #[test]
    fn selects_motion_for_the_display_aspect_and_ignores_absent_artwork() {
        let item = json!({"attributes":{"editorialVideo":{
            "motionSquareVideo1x1":{"video":"https://mvod.itunes.apple.com/square.m3u8"},
            "motionTallVideo3x4":{"video":"https://mvod.itunes.apple.com/tall.m3u8"},
            "motionWideVideo21x9":{"video":"https://mvod.itunes.apple.com/wide.m3u8"}
        }}});
        for (layout, expected) in [
            (FeedLayout::Shelf, "square"),
            (FeedLayout::Portrait, "tall"),
            (FeedLayout::Hero, "wide"),
        ] {
            assert!(
                artwork_video(&item, layout)
                    .unwrap()
                    .path()
                    .contains(expected)
            );
        }
        assert!(artwork_video(&json!({"attributes":{}}), FeedLayout::Shelf).is_none());
        let square_only = json!({"attributes":{"editorialVideo":{
            "motionSquareVideo1x1":{"video":"https://mvod.itunes.apple.com/square.m3u8"}
        }}});
        assert!(artwork_video(&square_only, FeedLayout::Portrait).is_none());
    }

    #[test]
    fn short_poster_requires_one_complete_file_and_a_bounded_size() {
        let base = Url::parse("https://mvod.itunes.apple.com/art/video.m3u8").unwrap();
        let playlist = "#EXTM3U\n#EXT-X-MAP:URI=\"poster.mp4\",BYTERANGE=\"879@0\"\n#EXTINF:3.9,\n#EXT-X-BYTERANGE:1300@879\nposter.mp4\n#EXTINF:3.9,\n#EXT-X-BYTERANGE:1200@2179\nposter.mp4\n#EXT-X-ENDLIST\n";
        let (file, size) = poster_file(&base, playlist).unwrap();
        assert_eq!(size, 3379);
        assert_eq!(file.path(), "/art/poster.mp4");
        for invalid in [
            playlist.replace("1200@2179", "5000000@2179"),
            playlist.replace("1200@2179", "1200@3000"),
            playlist.replacen("poster.mp4", "init.mp4", 1),
            playlist.replace("#EXTM3U", "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128"),
            playlist.replace("#EXT-X-ENDLIST", ""),
        ] {
            assert!(poster_file(&base, &invalid).is_none());
        }
    }

    #[test]
    fn chooses_bounded_video_and_resolves_relative_hls_paths() {
        let base = Url::parse("https://mvod.itunes.apple.com/art/master.m3u8").unwrap();
        let selected = rendition(&base, "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=3840x2160\n4k.m3u8\n#EXT-X-STREAM-INF:RESOLUTION=768x432,BANDWIDTH=50\nmedium.m3u8\n#EXT-X-STREAM-INF:RESOLUTION=320x180,BANDWIDTH=20\nsmall.m3u8", 768).unwrap();
        assert_eq!((selected.width, selected.height), (768, 432));
        assert_eq!(
            selected.url,
            "https://mvod.itunes.apple.com/art/medium.m3u8"
        );
        assert!(rendition(&base, "#EXTM3U\n#EXTINF:4\nsegment.ts", 768).is_none());
    }
}
