use super::*;
use cestbon_domain::{BrowseTarget, CollectionPage, FeedLayout, FeedSection};
use serde_json::Value;

fn collection_url(storefront: &str, target: &BrowseTarget) -> Result<Option<String>, CatalogError> {
    let (kind, id) = match target {
        BrowseTarget::Album(id) => ("album", id),
        BrowseTarget::Artist(id) => ("artist", id),
        BrowseTarget::Playlist(id) => ("playlist", id),
        _ => return Ok(None),
    };
    if id.is_empty()
        || id == "."
        || id == ".."
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        return Err(CatalogError::InvalidConfiguration("invalid catalog ID"));
    }
    Ok(Some(format!(
        "https://music.apple.com/{storefront}/{kind}/{id}"
    )))
}

fn details(mut data: Value, target: &BrowseTarget) -> Result<CollectionPage, CatalogError> {
    let source = data
        .get("sections")
        .and_then(Value::as_array)
        .ok_or(CatalogError::InvalidResponse)?;
    let header = source
        .iter()
        .find(|section| section["itemKind"] == "containerDetailHeaderLockup")
        .and_then(|section| section.pointer("/items/0"));
    let mut metadata = header
        .and_then(|item| item["quaternaryTitle"].as_str())
        .unwrap_or("")
        .to_owned();
    let artist_link = header.and_then(|item| {
        let links = item["subtitleLinks"].as_array()?;
        let [link] = links.as_slice() else {
            return None;
        };
        let descriptor = link.pointer("/segue/destination/contentDescriptor")?;
        let id = descriptor.pointer("/identifiers/storeAdamID")?.as_str()?;
        let title = link["title"].as_str()?;
        (descriptor["kind"] == "artist" && id.parse::<u64>().is_ok())
            .then(|| (id.to_owned(), title.to_owned()))
    });
    if header
        .and_then(|item| item.pointer("/audioBadges/lossless"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        if !metadata.is_empty() {
            metadata.push_str(" · ");
        }
        metadata.push_str("无损");
    }
    let footer = source
        .iter()
        .find(|section| section["itemKind"] == "containerDetailTracklistFooterLockup")
        .and_then(|section| section.pointer("/items/0/description"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let artist = source
        .iter()
        .find(|s| s["itemKind"] == "artistDetailHeader")
        .and_then(|s| s.pointer("/items/0"));
    let banner = artist.and_then(|item| {
        for name in ["motionArtistWide16x9", "motionArtistFullscreen16x9"] {
            if let Some(frame) = item["wideVideoArtwork"]["dictionary"][name].get("previewFrame")
                && let Some(url) = feed::sized_artwork(frame, 1024, 576, "sr")
            {
                return Some((url, frame));
            }
        }
        let wide = item.get("wideArtwork")?;
        let art = wide.get("dictionary")?;
        let crop = wide["cropStyle"].as_str().unwrap_or("sr");
        // 普通圆形头像不能放大为页首横幅。
        if art["width"].as_u64()? <= art["height"].as_u64()? && crop != "vf" {
            return None;
        }
        Some((feed::sized_artwork(art, 1024, 576, crop)?, art))
    });
    let backdrop = banner
        .as_ref()
        .and_then(|(_, art)| art["bgColor"].as_str())
        .or_else(|| {
            artist?
                .pointer("/colorBackdropArtwork/dictionary/bgColor")?
                .as_str()
        })
        .map(str::to_owned);
    let artist_banner_url = banner.map(|(url, _)| url);
    let mut featured = Vec::new();
    if matches!(target, BrowseTarget::Artist(_)) {
        metadata = artist
            .and_then(|a| a["bio"].as_str())
            .unwrap_or_default()
            .to_owned();
        for section in source
            .iter()
            .filter(|section| section["itemKind"] == "artistFeaturedContentAndTracks")
        {
            for item in section["items"].as_array().into_iter().flatten() {
                if let Some(raw) = item.get("featuredContent") {
                    let mut raw = raw.clone();
                    raw["title"] = raw
                        .pointer("/detailText/title")
                        .cloned()
                        .unwrap_or_default();
                    raw["subtitle"] = raw
                        .pointer("/detailText/subtitle")
                        .cloned()
                        .unwrap_or_default();
                    if let Some(mut card) = feed::web_card(&raw, FeedLayout::Release) {
                        card.heading = raw
                            .pointer("/detailText/headline")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .into();
                        featured.push(FeedSection {
                            id: format!("{}:latest", section["id"].as_str().unwrap_or("artist")),
                            title: raw["heading"].as_str().unwrap_or("最新发行").into(),
                            layout: FeedLayout::Release,
                            items: vec![card],
                            ..Default::default()
                        });
                    }
                }
                let items = item["tracks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| feed::web_card(item, FeedLayout::Tracks))
                    .collect::<Vec<_>>();
                if !items.is_empty() {
                    featured.push(FeedSection {
                        id: format!("{}:tracks", section["id"].as_str().unwrap_or("artist")),
                        title: item
                            .pointer("/tracksHeader/titleLink/title")
                            .and_then(Value::as_str)
                            .unwrap_or("歌曲排行")
                            .into(),
                        more_url: feed::section_link(item.pointer("/tracksHeader/titleLink")),
                        layout: FeedLayout::Tracks,
                        items,
                        ..Default::default()
                    });
                }
            }
        }
    }
    if !matches!(target, BrowseTarget::Artist(_)) {
        data["sections"]
            .as_array_mut()
            .unwrap()
            .retain(|section| section["itemKind"] != "trackLockup");
    }
    let mut related = feed::page_from_data(&data)?;
    featured.append(&mut related.sections);
    related.sections = featured;
    Ok(CollectionPage {
        related,
        artist_link,
        metadata,
        footer,
        backdrop,
        artist_banner_url,
    })
}

fn personal_details(value: Value) -> Result<CollectionPage, CatalogError> {
    let item = value
        .pointer("/data/0")
        .ok_or(CatalogError::InvalidResponse)?;
    let mut sections = Vec::new();
    for (view, fallback) in [
        ("featured-artists", "精选艺人"),
        ("more-by-curator", "更多播放列表"),
    ] {
        let Some(data) = item.get("views").and_then(|views| views.get(view)) else {
            continue;
        };
        let items: Vec<_> = data
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(15)
            .filter_map(|item| feed::catalog_card(item, view, FeedLayout::Shelf))
            .collect();
        if items.is_empty() {
            continue;
        }
        sections.push(FeedSection {
            id: view.into(),
            title: data
                .pointer("/attributes/title")
                .and_then(Value::as_str)
                .unwrap_or(fallback)
                .into(),
            items,
            ..Default::default()
        });
    }
    Ok(CollectionPage {
        related: cestbon_domain::FeedPage {
            sections,
            ..Default::default()
        },
        ..Default::default()
    })
}

impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Reads a personal mix's featured artists and curator playlists with the current account authorization.
    pub async fn personal_collection_page(
        &self,
        id: &str,
        application_token: &str,
        user_token: &str,
    ) -> Result<CollectionPage, CatalogError> {
        let mut url = self
            .endpoint
            .join(&format!("v1/catalog/{}/playlists/", self.storefront))
            .map_err(|_| CatalogError::InvalidResponse)?;
        url.path_segments_mut()
            .map_err(|_| CatalogError::InvalidResponse)?
            .pop_if_empty()
            .push(id);
        url.query_pairs_mut()
            .append_pair("views", "featured-artists,more-by-curator")
            .append_pair("limit[view.featured-artists]", "15")
            .append_pair("limit[view.more-by-curator]", "10")
            .append_pair("platform", "web")
            .append_pair("art[url]", "c,f");
        let response = self
            .authorized_get(url, application_token, user_token)
            .await?;
        personal_details(decode_json(response).await?)
    }

    /// Reads a collection's public credits and related artists/albums without account credentials.
    pub async fn collection_page(
        &self,
        target: BrowseTarget,
    ) -> Result<CollectionPage, CatalogError> {
        let Some(url) = collection_url(&self.storefront, &target)? else {
            return Ok(CollectionPage::default());
        };
        let response = self.public_get(&url).await?;
        let bytes = response_bytes(response).await?;
        let html = std::str::from_utf8(&bytes).map_err(|_| CatalogError::InvalidResponse)?;
        details(feed::page_data(html)?, &target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card(kind: &str, id: &str, name: &str) -> Value {
        json!({"title":name,"contentDescriptor":{"kind":kind,"identifiers":{"storeAdamID":id},"url":format!("https://music.apple.com/cn/{kind}/{id}")}})
    }
    #[test]
    fn album_related_content_keeps_credits_and_excludes_its_track_list() {
        let data = json!({"sections":[
            {"itemKind":"containerDetailHeaderLockup","items":[{"quaternaryTitle":"国语流行 · 2026年","audioBadges":{"lossless":true},"subtitleLinks":[{"title":"艺人甲","segue":{"destination":{"contentDescriptor":{"kind":"artist","identifiers":{"storeAdamID":"778"}}}}}]}]},
            {"itemKind":"trackLockup","items":[card("song","song1","歌曲")]},
            {"itemKind":"containerDetailTracklistFooterLockup","items":[{"description":"2026年12月11日\n1首歌曲、4分钟\n℗ 测试唱片"}]},
            {"id":"more","itemKind":"squareLockup","header":{"item":{"titleLink":{"title":"更多作品"}}},"items":[card("album","album2","专辑")]},
            {"id":"artists","itemKind":"circularLockup","items":[card("artist","artist3","艺人")]}
        ]});
        let result = details(data, &BrowseTarget::Album("album1".into())).unwrap();
        assert_eq!(result.metadata, "国语流行 · 2026年 · 无损");
        assert_eq!(result.artist_link, Some(("778".into(), "艺人甲".into())));
        assert!(result.footer.contains("4分钟"));
        assert_eq!(result.related.sections.len(), 2);
        assert_eq!(
            result.related.sections[0].items[0]
                .resource
                .as_ref()
                .unwrap()
                .external_id,
            "album2"
        );
        assert_eq!(
            result.related.sections[1].items[0]
                .resource
                .as_ref()
                .unwrap()
                .kind,
            cestbon_domain::CatalogKind::Artist
        );
    }
    #[test]
    fn personal_mix_views_keep_featured_artists_and_omit_empty_curator_shelves() {
        let result = personal_details(json!({"data":[{"id":"pl.pm-test","views":{
            "featured-artists":{"attributes":{"title":"精选艺人"},"data":[
                {"id":"artist1","type":"artists","attributes":{"name":"艺人甲","artwork":{"url":"https://is1-ssl.mzstatic.com/artist/{w}x{h}.jpg"}}}
            ]},
            "more-by-curator":{"attributes":{},"data":[]}
        }}]})).unwrap();
        assert_eq!(result.related.sections.len(), 1);
        let section = &result.related.sections[0];
        assert_eq!(section.title, "精选艺人");
        assert_eq!(section.items.len(), 1);
        assert_eq!(
            section.items[0].resource.as_ref().unwrap().kind,
            cestbon_domain::CatalogKind::Artist
        );
        assert_eq!(
            section.items[0].artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/artist/512x512.jpg")
        );
    }

    #[test]
    fn artist_featured_release_and_top_songs_precede_album_shelves() {
        let mut release = card("album", "album1", "unused");
        release["detailText"] =
            json!({"title":"最新专辑","subtitle":"2首歌曲","headline":"2026年12月8日"});
        release["heading"] = json!("最新发行");
        let data = json!({"sections":[
            {"itemKind":"artistDetailHeader","items":[{"colorBackdropArtwork":{"dictionary":{"bgColor":"aaaaaa"}},"wideVideoArtwork":{"dictionary":{"motionArtistWide16x9":{"previewFrame":{"bgColor":"001122","url":"https://is1-ssl.mzstatic.com/artist/{w}x{h}{c}.{f}"}}}}}]},
            {"id":"featured","itemKind":"artistFeaturedContentAndTracks","items":[{"featuredContent":release,"tracksHeader":{"titleLink":{"title":"歌曲排行","url":"/v1/editorial/cn/canvas-shelves-collection/artists_11_default.marker.TopSongs?l=zh-Hans-CN"}},"tracks":[card("song","song2","排行歌曲")]}]},
            {"id":"albums","itemKind":"squareLockup","items":[card("album","album3","专辑")]}]});
        let result = details(data, &BrowseTarget::Artist("artist".into())).unwrap();
        assert_eq!(result.related.sections.len(), 3);
        assert_eq!(
            result.artist_banner_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/artist/1024x576sr.jpg")
        );
        assert_eq!(result.backdrop.as_deref(), Some("001122"));
        assert_eq!(result.related.sections[0].layout, FeedLayout::Release);
        assert_eq!(result.related.sections[0].items[0].heading, "2026年12月8日");
        assert!(
            result.related.sections[1]
                .more_url
                .as_deref()
                .unwrap()
                .contains(".TopSongs")
        );
        assert_eq!(result.related.sections[1].layout, FeedLayout::Tracks);
        assert_eq!(result.related.sections[0].items[0].title, "最新专辑");
        assert_eq!(result.related.sections[2].items[0].title, "专辑");
    }
}
