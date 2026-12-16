//! Public Apple Music page data and the separately authorized recommendation schema.
use super::*;
use cestbon_domain::{
    CatalogKind, FeedCard, FeedLayout, FeedPage, FeedSection, FeedTarget, SearchHit,
};
use serde_json::Value;

fn text_at<'a>(value: &'a Value, path: &str) -> &'a str {
    value.pointer(path).and_then(Value::as_str).unwrap_or("")
}
fn array_at<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    value
        .pointer(path)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
fn page_url(raw: &str) -> Option<String> {
    let url = search::share_url(raw.to_owned())?;
    let parsed = Url::parse(&url).ok()?;
    let parts: Vec<_> = parsed.path_segments()?.collect();
    (parts.len() >= 3
        && matches!(
            parts[1],
            "curator" | "room" | "multi-room" | "grouping" | "genre" | "activity"
        ))
    .then_some(url)
}
fn artwork(value: &Value, layout: FeedLayout) -> Option<String> {
    render_artwork(value.pointer("/artwork/dictionary")?, layout)
}
fn render_artwork(art: &Value, layout: FeedLayout) -> Option<String> {
    let (width, height) = match layout {
        FeedLayout::Hero => (960, 640),
        FeedLayout::Categories => (640, 360),
        FeedLayout::SquareHero => (768, 768),
        FeedLayout::Portrait => (600, 800),
        FeedLayout::Tracks => (160, 160),
        FeedLayout::Shelf | FeedLayout::Release => (512, 512),
    };
    sized_artwork(art, width, height, "sr")
}

pub(super) fn sized_artwork(art: &Value, width: u32, height: u32, crop: &str) -> Option<String> {
    let raw = text_at(art, "/url")
        .replace("{w}", &width.to_string())
        .replace("{h}", &height.to_string())
        .replace("{c}", crop)
        .replace("{f}", "jpg");
    search::cover_url(&raw).map(Into::into)
}

pub(super) fn web_card(item: &Value, layout: FeedLayout) -> Option<FeedCard> {
    let descriptor = item.get("contentDescriptor")?;
    let id = text_at(descriptor, "/identifiers/storeAdamID");
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_else(|| text_at(item, "/titleLinks/0/title"));
    if title.trim().is_empty() || id.is_empty() {
        return None;
    }
    let subtitle = item
        .get("subtitle")
        .and_then(Value::as_str)
        .unwrap_or_else(|| text_at(item, "/subtitleLinks/0/title"));
    let share = search::share_url(text_at(descriptor, "/url").to_owned());
    let image = artwork(item, layout);
    let kind = match text_at(descriptor, "/kind") {
        "album" => Some(CatalogKind::Album),
        "song" => Some(CatalogKind::Song),
        "artist" => Some(CatalogKind::Artist),
        "playlist" => Some(CatalogKind::Playlist),
        "radioStation" => Some(CatalogKind::Station),
        _ => None,
    };
    let page = share.as_deref().and_then(page_url);
    let browse = Url::parse(text_at(descriptor, "/url"))
        .ok()
        .filter(|url| {
            url.host_str() == Some("itunes.apple.com")
                && url.path() == "/WebObjects/MZStore.woa/wa/viewTop"
        })
        .map(|_| cestbon_domain::BrowseTarget::Charts);
    let external_url = Url::parse(text_at(descriptor, "/url"))
        .ok()
        .filter(|url| {
            layout == FeedLayout::Categories
                && url.scheme() == "https"
                && matches!(
                    url.host_str(),
                    Some("music.apple.com" | "itunes.apple.com" | "replay.music.apple.com")
                )
                && page.is_none()
                && browse.is_none()
                && kind.is_none()
        })
        .map(String::from);
    if kind.is_none() && page.is_none() && browse.is_none() && external_url.is_none() {
        return None;
    }
    let resource = kind.map(|kind| SearchHit {
        kind,
        external_id: id.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        top: false,
        track: if kind == CatalogKind::Song {
            TrackId::new(format!("apple-music:song:{id}"))
                .ok()
                .and_then(|id| Track::new(id, title).ok())
                .map(|track| track.with_metadata(Some(subtitle.to_owned()), None, None))
        } else {
            None
        },
        share_url: share.clone(),
        artwork_url: artwork(item, FeedLayout::Shelf),
        artwork: None,
    });
    Some(FeedCard {
        key: text_at(item, "/id").into(),
        title: title.into(),
        subtitle: subtitle.into(),
        heading: text_at(item, "/heading").into(),
        description: text_at(item, "/description").into(),
        resource,
        page_url: page,
        external_url,
        browse,
        share_url: share,
        artwork_url: image,
        artwork: None,
    })
}

pub(super) fn page_data(html: &str) -> Result<Value, CatalogError> {
    // This is data emitted by the official website; no JavaScript is evaluated.
    let data = html
        .split_once("<script type=\"application/json\" id=\"serialized-server-data\">")
        .and_then(|(_, tail)| tail.split_once("</script>"))
        .map(|(json, _)| json)
        .ok_or(CatalogError::InvalidResponse)?;
    let value: Value = serde_json::from_str(data).map_err(|_| CatalogError::InvalidResponse)?;
    value
        .pointer("/data/0/data")
        .cloned()
        .ok_or(CatalogError::InvalidResponse)
}

pub(super) fn section_link(link: Option<&Value>) -> Option<String> {
    let link = link?;
    let url = link["url"]
        .as_str()
        .or_else(|| link.pointer("/segue/destination/intent/href")?.as_str())?;
    if url.starts_with("/v1/editorial/") && url.contains("/canvas-shelves-collection/artists_") {
        Some(url.to_owned())
    } else {
        page_url(url)
    }
}

fn web_page(html: &str) -> Result<FeedPage, CatalogError> {
    page_from_data(&page_data(html)?)
}

pub(super) fn page_from_data(page: &Value) -> Result<FeedPage, CatalogError> {
    let source = page
        .get("sections")
        .and_then(Value::as_array)
        .ok_or(CatalogError::InvalidResponse)?;
    let mut sections = Vec::new();
    for section in source.iter().take(32) {
        let layout = match text_at(section, "/itemKind") {
            "brickLockup" => FeedLayout::Categories,
            "flowcaseLockup" => FeedLayout::Hero,
            "squareLockup" | "circularLockup" | "adaptiveHorizontalSquareLockup" => {
                FeedLayout::Shelf
            }
            "trackLockup" | "horizontalLockup" => FeedLayout::Tracks,
            _ => continue,
        };
        let mut items: Vec<_> = array_at(section, "/items")
            .iter()
            .take(if layout == FeedLayout::Categories {
                128
            } else {
                24
            })
            .filter_map(|item| web_card(item.get("squareLockup").unwrap_or(item), layout))
            .collect();
        if layout == FeedLayout::Categories {
            arrange_categories(&mut items);
        }
        if items.is_empty() {
            continue;
        }
        sections.push(FeedSection {
            id: text_at(section, "/id").into(),
            title: text_at(section, "/header/item/titleLink/title").into(),
            subtitle: text_at(section, "/header/item/subtitle").into(),
            more_url: section_link(section.pointer("/header/item/titleLink")),
            layout,
            items,
        });
    }
    Ok(FeedPage {
        title: text_at(page, "/header/item/title").into(),
        sections,
        ..Default::default()
    })
}

fn arrange_categories(items: &mut Vec<FeedCard>) {
    // The native CN search page places editorial entry points before the genre collection.
    let leading = [
        "1019399540",
        "1479949880",
        "1019398918",
        "1019400042",
        "1019399551",
        "989061415",
        "1897013951",
    ];
    let cn = items
        .iter()
        .any(|c| c.page_url.as_ref().is_some_and(|url| url.contains("/cn/")));
    if !cn {
        return;
    }
    items.sort_by_key(|card| {
        leading
            .iter()
            .position(|id| card.page_url.as_ref().is_some_and(|url| url.ends_with(id)))
            .unwrap_or(leading.len())
    });
    for card in items.iter_mut() {
        if card
            .page_url
            .as_ref()
            .is_some_and(|url| url.ends_with("1558257257"))
        {
            card.title = "睡眠".into();
        }
    }
    items.insert(
        0,
        FeedCard {
            key: "apple-music-replay".into(),
            title: "年度音乐回忆".into(),
            external_url: Some("https://replay.music.apple.com/".into()),
            ..Default::default()
        },
    );
}

// Optional shelves and full-height posters must not hold up a usable home page.
const SUPPLEMENT_TIMEOUT: Duration = Duration::from_secs(5);
const RECENT_ID: &str = "recently-played";

fn is_recent(section: &FeedSection) -> bool {
    section.id == RECENT_ID
        || section.title.trim() == "最近播放"
        || section.title.trim().eq_ignore_ascii_case("Recently Played")
}

/// The recommendation service can include a longer history than /recent/played.
pub(super) fn normalize_recent(page: &mut FeedPage) {
    let Some(index) = page
        .sections
        .iter()
        .enumerate()
        .filter(|(_, section)| is_recent(section))
        .max_by_key(|(_, section)| (section.items.len(), section.id != RECENT_ID))
        .map(|(index, _)| index)
    else {
        return;
    };
    let mut recent = page.sections.remove(index);
    page.sections.retain(|section| !is_recent(section));
    if !recent.items.is_empty() {
        recent.id = RECENT_ID.into();
        page.sections
            .insert(usize::from(!page.sections.is_empty()), recent);
    }
}

fn needs_portrait(card: &FeedCard) -> bool {
    card.resource
        .as_ref()
        .is_some_and(|hit| card.artwork_url.is_none() || card.artwork_url == hit.artwork_url)
}

fn merge_personal(
    page: &mut FeedPage,
    recent: Result<FeedSection, CatalogFailure>,
    previous: Option<&FeedPage>,
) {
    let recent = match recent {
        Ok(section) => Some(section),
        Err(error) => {
            if page.personalization_error != Some(CatalogFailure::Unauthorized) {
                page.personalization_error = Some(error);
            }
            previous
                .and_then(|old| old.sections.iter().find(|section| section.id == RECENT_ID))
                .cloned()
        }
    };
    if let Some(section) = recent.filter(|section| !section.items.is_empty()) {
        page.sections
            .insert(usize::from(!page.sections.is_empty()), section);
    }
    let Some(previous) = previous else {
        return;
    };
    for card in page
        .sections
        .iter_mut()
        .filter(|section| section.layout == FeedLayout::Portrait)
        .flat_map(|section| &mut section.items)
    {
        let Some(hit) = &card.resource else {
            continue;
        };
        if let Some(old) = previous
            .sections
            .iter()
            .filter(|section| section.layout == FeedLayout::Portrait)
            .flat_map(|section| &section.items)
            .find(|candidate| {
                candidate
                    .resource
                    .as_ref()
                    .is_some_and(|old| old.kind == hit.kind && old.external_id == hit.external_id)
            })
        {
            if needs_portrait(card) && !needs_portrait(old) {
                card.artwork_url.clone_from(&old.artwork_url);
            }
            if card.subtitle != "专属推荐"
                && old.subtitle == "专属推荐"
                && !old.description.is_empty()
            {
                card.subtitle.clone_from(&old.subtitle);
                card.description.clone_from(&old.description);
            }
        }
    }
}

impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Reads personal recommendations with credentials supplied by the authorized native session.
    /// Credentials are used only for these requests and never stored by the catalog client.
    pub async fn personalized(
        &self,
        application_token: &str,
        user_token: &str,
    ) -> Result<FeedPage, CatalogError> {
        let started = std::time::Instant::now();
        let value = self
            .personal_get("recommendations", application_token, user_token)
            .await?;
        tracing::debug!(target: "cestbon::home", recommendations_ms = started.elapsed().as_millis() as u64);
        let mut page = personal_recommendations(value)?;
        let has_station = page
            .sections
            .iter()
            .filter(|s| !is_recent(s))
            .flat_map(|s| &s.items)
            .any(|card| {
                card.resource.as_ref().is_some_and(|hit| {
                    hit.kind == CatalogKind::Station && hit.external_id.starts_with("ra.u-")
                })
            });
        let included = page
            .sections
            .iter()
            .position(|section| section.id == RECENT_ID)
            .map(|index| page.sections.remove(index));
        let supplements_started = std::time::Instant::now();
        let recent = async {
            if let Some(section) = included {
                return Ok(section);
            }
            let result = tokio::time::timeout(
                SUPPLEMENT_TIMEOUT,
                self.personal_get(
                    "recent/played?limit=10&types=albums,playlists,stations",
                    application_token,
                    user_token,
                ),
            )
            .await;
            tracing::debug!(target: "cestbon::home", recent_ms = supplements_started.elapsed().as_millis() as u64);
            match result {
                Ok(result) => result
                    .and_then(recently_played)
                    .map_err(CatalogFailure::from),
                Err(_) => Err(CatalogFailure::TimedOut),
            }
        };
        let posters = async {
            let result = tokio::time::timeout(
                SUPPLEMENT_TIMEOUT,
                self.portrait_artwork(&mut page, application_token, user_token),
            )
            .await;
            tracing::debug!(target: "cestbon::home", posters_ms = supplements_started.elapsed().as_millis() as u64);
            result
        };
        let personal_station = async {
            if has_station {
                return None;
            }
            let url = self
                .endpoint
                .join(&format!(
                    "v1/catalog/{}/stations?filter[identity]=personal",
                    self.storefront
                ))
                .ok()?;
            let response = self
                .authorized_get(url, application_token, user_token)
                .await
                .ok()?;
            let body: Value = decode_json(response).await.ok()?;
            catalog_card(
                body.pointer("/data/0")?,
                "personal-station",
                FeedLayout::Shelf,
            )
        };
        let (posters, recent, station) = tokio::join!(
            posters,
            recent,
            tokio::time::timeout(SUPPLEMENT_TIMEOUT, personal_station)
        );
        page.personalization_error = match posters {
            Ok(result) => result.err().map(CatalogFailure::from),
            Err(_) => Some(CatalogFailure::TimedOut),
        };
        let home = FeedTarget::Home { personalized: true };
        let previous = if recent.is_err()
            || page.personalization_error.is_some()
            || page
                .sections
                .iter()
                .filter(|section| section.layout == FeedLayout::Portrait)
                .flat_map(|section| &section.items)
                .any(needs_portrait)
        {
            self.feed_cache.load(&self.storefront, &home).await
        } else {
            None
        };
        merge_personal(&mut page, recent, previous.as_ref());
        if let Ok(Some(card)) = station {
            insert_personal_station(&mut page, card);
        }
        if page.sections.is_empty() {
            return Err(CatalogError::InvalidResponse);
        }
        self.feed_cache.save(&self.storefront, &home, &page).await;
        Ok(page)
    }
    async fn portrait_artwork(
        &self,
        page: &mut FeedPage,
        application_token: &str,
        user_token: &str,
    ) -> Result<(), CatalogError> {
        for (kind, resource) in [
            (CatalogKind::Playlist, "playlists"),
            (CatalogKind::Album, "albums"),
            (CatalogKind::Station, "stations"),
        ] {
            let mut ids: Vec<_> = page
                .sections
                .iter()
                .filter(|section| section.layout == FeedLayout::Portrait)
                .flat_map(|section| &section.items)
                .filter_map(|card| card.resource.as_ref())
                .filter(|hit| hit.kind == kind)
                .map(|hit| hit.external_id.as_str())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.is_empty() {
                continue;
            }
            let mut url = self
                .endpoint
                .join(&format!("v1/catalog/{}/{resource}", self.storefront))
                .map_err(|_| CatalogError::InvalidResponse)?;
            url.query_pairs_mut()
                .append_pair("ids", &ids.join(","))
                .append_pair("extend", "editorialArtwork,editorialVideo")
                .append_pair("platform", "web")
                .append_pair("art[url]", "c,f");
            if kind == CatalogKind::Playlist {
                url.query_pairs_mut()
                    .append_pair("views", "featured-artists")
                    .append_pair("limit[view.featured-artists]", "10")
                    .append_pair("fields[artists]", "name");
            }
            let value: Value = decode_json(
                self.authorized_get(url, application_token, user_token)
                    .await?,
            )
            .await?;
            self.portrait_videos.update(kind, array_at(&value, "/data"));
            for card in page
                .sections
                .iter_mut()
                .filter(|section| section.layout == FeedLayout::Portrait)
                .flat_map(|section| &mut section.items)
            {
                let Some(hit) = &card.resource else {
                    continue;
                };
                if hit.kind != kind {
                    continue;
                }
                if let Some(item) = array_at(&value, "/data")
                    .iter()
                    .find(|item| text_at(item, "/id") == hit.external_id)
                {
                    apply_portrait(card, item);
                }
            }
        }
        Ok(())
    }

    async fn personal_get(
        &self,
        path: &str,
        application_token: &str,
        user_token: &str,
    ) -> Result<Value, CatalogError> {
        let url = Url::parse(&format!("https://api.music.apple.com/v1/me/{path}"))
            .map_err(|_| CatalogError::InvalidResponse)?;
        decode_json(
            self.authorized_get(url, application_token, user_token)
                .await?,
        )
        .await
    }
    pub(super) async fn authorized_get(
        &self,
        url: Url,
        application_token: &str,
        user_token: &str,
    ) -> Result<reqwest::Response, CatalogError> {
        let mut user = reqwest::header::HeaderValue::from_str(user_token)
            .map_err(|_| CatalogError::InvalidConfiguration("invalid user authorization"))?;
        user.set_sensitive(true);
        let response = self
            .client
            .get(url)
            .bearer_auth(application_token)
            .header("Music-User-Token", user)
            .header(ORIGIN, "https://music.apple.com")
            .header(REFERER, "https://music.apple.com/")
            .send()
            .await
            .map_err(CatalogError::transport)?;
        if !response.status().is_success() {
            return Err(http_status_error(
                response.status(),
                response.headers().get(RETRY_AFTER),
            ));
        }
        Ok(response)
    }
    async fn radio_programs(&self) -> Result<FeedPage, CatalogError> {
        let mut url = self
            .endpoint
            .join(&format!(
                "v1/editorial/{}/groupings/170841",
                self.storefront
            ))
            .map_err(|_| CatalogError::InvalidResponse)?;
        url.query_pairs_mut()
            .append_pair("platform", "mac")
            .append_pair("art[url]", "c,f");
        if self.storefront == "cn" {
            url.query_pairs_mut().append_pair("l", "zh-Hans-CN");
        }
        radio::programs(
            &decode_json(self.web_get(url).await?).await?,
            &self.storefront,
        )
    }
    /// Reads public editorial page data without account credentials or a browser runtime.
    pub async fn editorial(&self, target: FeedTarget) -> Result<FeedPage, CatalogError> {
        let url = match &target {
            FeedTarget::Page(raw) => {
                page_url(raw).ok_or(CatalogError::InvalidConfiguration("invalid editorial page"))?
            }
            _ => format!(
                "https://music.apple.com/{}/{}",
                self.storefront,
                match target {
                    FeedTarget::Search => "search",
                    FeedTarget::Radio => "radio",
                    _ => "new",
                }
            ),
        };
        let page = if target == FeedTarget::Radio {
            let live = async {
                let url = self
                    .endpoint
                    .join(&format!(
                        "v1/catalog/{}/stations?filter[featured]=apple-music-live-radio",
                        self.storefront
                    ))
                    .ok()?;
                let body: Value = decode_json(self.web_get(url).await.ok()?).await.ok()?;
                Some(
                    array_at(&body, "/data")
                        .iter()
                        .filter(|v| v["attributes"]["mediaKind"] != "video")
                        .filter_map(|v| catalog_card(v, "live-radio", FeedLayout::Shelf))
                        .collect::<Vec<_>>(),
                )
            };
            let (programs, live) = tokio::join!(
                tokio::time::timeout(SUPPLEMENT_TIMEOUT, self.radio_programs()),
                tokio::time::timeout(SUPPLEMENT_TIMEOUT, live)
            );
            let mut page = match programs {
                Ok(Ok(page)) => page,
                _ => self.editorial_url(url, true).await?,
            };
            let index =
                usize::from(page.sections.first().is_some_and(|s| {
                    matches!(s.layout, FeedLayout::Hero | FeedLayout::SquareHero)
                }));
            if let Ok(Some(mut items)) = live {
                items.retain(|item| {
                    !page.sections.iter().flat_map(|s| &s.items).any(|c| {
                        c.resource.as_ref().map(|r| &r.external_id)
                            == item.resource.as_ref().map(|r| &r.external_id)
                    })
                });
                if !items.is_empty() {
                    page.sections.insert(
                        index,
                        FeedSection {
                            id: "live-radio".into(),
                            title: "正在直播".into(),
                            items,
                            ..Default::default()
                        },
                    );
                }
            }
            page
        } else {
            self.editorial_url(url, false).await?
        };
        self.feed_cache.save(&self.storefront, &target, &page).await;
        Ok(page)
    }
    async fn editorial_url(&self, url: String, radio: bool) -> Result<FeedPage, CatalogError> {
        let response = self.public_get(&url).await?;
        let bytes = response_bytes(response).await?;
        let html = std::str::from_utf8(&bytes).map_err(|_| CatalogError::InvalidResponse)?;
        let mut page = web_page(html)?;
        if radio {
            for section in &mut page.sections {
                if section.layout == FeedLayout::Hero
                    && section.items.iter().all(|card| card.heading.is_empty())
                {
                    section.layout = FeedLayout::SquareHero;
                    for card in &mut section.items {
                        if let Some(url) = &mut card.artwork_url {
                            *url = url.replace("960x640sr.jpg", "768x768sr.jpg");
                        }
                        if let Some(resource) = &mut card.resource {
                            resource.artwork_url.clone_from(&card.artwork_url);
                        }
                    }
                }
            }
        }
        Ok(page)
    }
}

mod radio;

fn insert_personal_station(page: &mut FeedPage, card: FeedCard) {
    let Some(hit) = card
        .resource
        .as_ref()
        .filter(|hit| hit.kind == CatalogKind::Station)
    else {
        return;
    };
    if page
        .sections
        .iter()
        .filter(|section| !is_recent(section))
        .flat_map(|s| &s.items)
        .any(|c| {
            c.resource
                .as_ref()
                .is_some_and(|r| r.external_id == hit.external_id)
        })
    {
        return;
    }
    if let Some(section) = page.sections.iter_mut().find(|s| {
        !is_recent(s)
            && s.layout == FeedLayout::Shelf
            && !s.items.is_empty()
            && s.items.iter().all(|c| {
                c.resource
                    .as_ref()
                    .is_some_and(|r| r.kind == CatalogKind::Station)
            })
    }) {
        section.items.insert(0, card);
    } else {
        page.sections.insert(
            page.sections.len().min(2),
            FeedSection {
                id: "personal-stations".into(),
                title: "专属电台".into(),
                items: vec![card],
                ..Default::default()
            },
        );
    }
}

fn apply_portrait(card: &mut FeedCard, item: &Value) {
    if let Some(url) = portrait_url(item) {
        card.artwork_url = Some(url);
    }
    if !card.resource.as_ref().is_some_and(|hit| {
        hit.kind == CatalogKind::Playlist && hit.external_id.starts_with("pl.pm-")
    }) {
        return;
    }
    let names: Vec<_> = array_at(item, "/views/featured-artists/data")
        .iter()
        .filter_map(|artist| artist.pointer("/attributes/name")?.as_str())
        .filter(|name| !name.trim().is_empty())
        .take(10)
        .collect();
    if !names.is_empty() {
        card.subtitle = "专属推荐".into();
        card.description = names.join("、");
    }
}

fn portrait_url(value: &Value) -> Option<String> {
    [
        "/attributes/editorialArtwork/superHeroTall",
        "/attributes/editorialVideo/motionTallVideo3x4/previewFrame",
        "/attributes/editorialArtwork/staticDetailTall",
        "/attributes/editorialVideo/motionDetailTall/previewFrame",
    ]
    .into_iter()
    .find_map(|path| render_artwork(value.pointer(path)?, FeedLayout::Portrait))
}

pub(super) fn catalog_card(value: &Value, section: &str, layout: FeedLayout) -> Option<FeedCard> {
    let hit = serde_json::from_value::<search::Item>(value.clone())
        .ok()?
        .hit(false)?;
    let artwork_url = if layout == FeedLayout::Portrait {
        portrait_url(value).or_else(|| hit.artwork_url.clone())
    } else {
        hit.artwork_url.clone()
    };
    Some(FeedCard {
        key: format!("{section}/{}", hit.external_id),
        title: hit.title.clone(),
        subtitle: hit.subtitle.clone(),
        description: text_at(value, "/attributes/description/standard").into(),
        artwork_url,
        share_url: hit.share_url.clone(),
        resource: Some(hit),
        ..Default::default()
    })
}

fn recommendation_sections(values: &[Value], sections: &mut Vec<FeedSection>, depth: usize) {
    if depth > 4 {
        return;
    }
    for recommendation in values.iter().take(24) {
        let id = text_at(recommendation, "/id");
        let contents = array_at(recommendation, "/relationships/contents/data");
        let title = text_at(recommendation, "/attributes/title/stringForDisplay");
        let mixes = !contents.is_empty()
            && contents
                .iter()
                .all(|item| text_at(item, "/id").starts_with("pl.pm-"));
        let layout = if id == RECENT_ID
            || title == "最近播放"
            || title.eq_ignore_ascii_case("Recently Played")
        {
            FeedLayout::Shelf
        } else if sections.is_empty() || mixes {
            FeedLayout::Portrait
        } else {
            FeedLayout::Shelf
        };
        let items: Vec<_> = contents
            .iter()
            .take(24)
            .filter_map(|v| catalog_card(v, id, layout))
            .collect();
        if !items.is_empty() && sections.len() < 32 {
            sections.push(FeedSection {
                id: id.into(),
                title: title.into(),
                subtitle: text_at(recommendation, "/attributes/reason/stringForDisplay").into(),
                layout,
                items,
                ..Default::default()
            });
        }
        recommendation_sections(
            array_at(recommendation, "/relationships/recommendations/data"),
            sections,
            depth + 1,
        );
        recommendation_sections(contents, sections, depth + 1);
    }
}

/// Maps the official, authorized `/v1/me/recommendations` response in service order.
pub fn personal_recommendations(value: Value) -> Result<FeedPage, CatalogError> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(CatalogError::InvalidResponse)?;
    let mut sections = Vec::new();
    recommendation_sections(data, &mut sections, 0);
    let mut page = FeedPage {
        title: "主页".into(),
        sections,
        ..Default::default()
    };
    normalize_recent(&mut page);
    Ok(page)
}

/// Maps the official, authorized recently played resource list to a shelf.
pub fn recently_played(value: Value) -> Result<FeedSection, CatalogError> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(CatalogError::InvalidResponse)?;
    Ok(FeedSection {
        id: RECENT_ID.into(),
        title: "最近播放".into(),
        items: data
            .iter()
            .take(20)
            .filter_map(|v| catalog_card(v, "recently-played", FeedLayout::Shelf))
            .collect(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests;
