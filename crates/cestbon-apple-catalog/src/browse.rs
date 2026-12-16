use super::{search::Item, *};
use cestbon_domain::{BrowsePage, BrowseTarget};

#[derive(Deserialize)]
struct Page {
    data: Vec<Item>,
    next: Option<String>,
}
#[derive(Deserialize)]
struct StationResult {
    results: StationGroups,
}
#[derive(Deserialize)]
struct StationGroups {
    stations: Option<Page>,
}
#[derive(Deserialize)]
struct ChartsResult {
    results: ChartGroups,
}
#[derive(Deserialize)]
struct ChartGroups {
    #[serde(default)]
    songs: Vec<Chart>,
    #[serde(default)]
    albums: Vec<Chart>,
    #[serde(default)]
    playlists: Vec<Chart>,
}
#[derive(Deserialize)]
struct Chart {
    chart: String,
    #[serde(flatten)]
    page: Page,
}

fn most_played(charts: Vec<Chart>) -> Option<Page> {
    charts
        .into_iter()
        .find(|chart| chart.chart == "most-played")
        .map(|chart| chart.page)
}

fn discovery(result: ChartsResult) -> BrowsePage {
    let groups = result.results;
    BrowsePage {
        items: [groups.albums, groups.playlists, groups.songs]
            .into_iter()
            .filter_map(most_played)
            .flat_map(|page| page.data)
            .filter_map(|item| item.hit(false))
            .collect(),
        next_offset: None,
    }
}
fn offset_for(base: &Url, next: &str, previous: u32) -> Result<u32, CatalogError> {
    let next = base.join(next).map_err(|_| CatalogError::InvalidResponse)?;
    if next.origin() != base.origin() || next.path() != base.path() {
        return Err(CatalogError::InvalidResponse);
    }
    next.query_pairs()
        .find(|(k, _)| k == "offset")
        .and_then(|(_, v)| v.parse().ok())
        .filter(|&n| n > previous)
        .ok_or(CatalogError::InvalidResponse)
}
impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    /// Loads songs of a catalog album/playlist, albums of an artist, a chart,
    /// or a station search. Only same-resource service pagination is accepted.
    pub async fn browse(
        &self,
        target: BrowseTarget,
        offset: u32,
    ) -> Result<BrowsePage, CatalogError> {
        self.browse_page(target, offset, None).await
    }
    /// Personal mixes require the current user's authorization when reading their tracks.
    pub async fn personal_playlist(
        &self,
        id: String,
        offset: u32,
        application_token: &str,
        user_token: &str,
    ) -> Result<BrowsePage, CatalogError> {
        self.browse_page(
            BrowseTarget::Playlist(id),
            offset,
            Some((application_token, user_token)),
        )
        .await
    }
    async fn browse_page(
        &self,
        target: BrowseTarget,
        offset: u32,
        access: Option<(&str, &str)>,
    ) -> Result<BrowsePage, CatalogError> {
        let endpoint = if access.is_some() {
            Url::parse("https://api.music.apple.com/").map_err(|_| CatalogError::InvalidResponse)?
        } else {
            self.endpoint.clone()
        };
        let mut url = endpoint
            .join(&format!("v1/catalog/{}/", self.storefront))
            .map_err(|_| CatalogError::InvalidResponse)?;
        match &target {
            BrowseTarget::Album(id) | BrowseTarget::Artist(id) | BrowseTarget::Playlist(id) => {
                let (kind, relation) = match target {
                    BrowseTarget::Album(_) => ("albums", "tracks"),
                    BrowseTarget::Artist(_) => ("artists", "albums"),
                    _ => ("playlists", "tracks"),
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
                url.path_segments_mut()
                    .map_err(|_| CatalogError::InvalidResponse)?
                    .pop_if_empty()
                    .extend([kind, id, relation]);
            }
            BrowseTarget::Editorial(path) => {
                let path = path.split('?').next().unwrap_or_default();
                let prefix = format!("/v1/editorial/{}/", self.storefront);
                let Some((kind, id)) = path.strip_prefix(&prefix).and_then(|p| p.split_once('/'))
                else {
                    return Err(CatalogError::InvalidResponse);
                };
                if !matches!(kind, "canvas-shelves-collection" | "rooms")
                    || id.is_empty()
                    || !id.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
                {
                    return Err(CatalogError::InvalidResponse);
                }
                url = endpoint
                    .join(&format!("{path}/contents"))
                    .map_err(|_| CatalogError::InvalidResponse)?;
                url.query_pairs_mut().append_pair("platform", "mac");
                if self.storefront == "cn" {
                    url.query_pairs_mut().append_pair("l", "zh-Hans-CN");
                }
            }
            BrowseTarget::Charts | BrowseTarget::Discovery => {
                url = url
                    .join("charts")
                    .map_err(|_| CatalogError::InvalidResponse)?;
                url.query_pairs_mut()
                    .append_pair(
                        "types",
                        if target == BrowseTarget::Discovery {
                            "albums,playlists,songs"
                        } else {
                            "songs"
                        },
                    )
                    .append_pair("chart", "most-played");
            }
            BrowseTarget::Stations(term) => {
                url = url
                    .join("search")
                    .map_err(|_| CatalogError::InvalidResponse)?;
                url.query_pairs_mut()
                    .append_pair("types", "stations")
                    .append_pair("term", term);
            }
        }
        url.query_pairs_mut()
            .append_pair(
                "limit",
                if target == BrowseTarget::Discovery {
                    "8"
                } else {
                    "25"
                },
            )
            .append_pair("offset", &offset.to_string());
        let response = match access {
            Some((application, user)) => {
                self.authorized_get(url.clone(), application, user).await?
            }
            None => self.web_get(url.clone()).await?,
        };
        let page = match target {
            BrowseTarget::Discovery => return Ok(discovery(decode_json(response).await?)),
            BrowseTarget::Charts => {
                most_played(decode_json::<ChartsResult>(response).await?.results.songs)
            }
            BrowseTarget::Stations(_) => {
                decode_json::<StationResult>(response)
                    .await?
                    .results
                    .stations
            }
            _ => Some(decode_json::<Page>(response).await?),
        };
        let Some(page) = page else {
            return Ok(BrowsePage::default());
        };
        let next_offset = page
            .next
            .as_ref()
            .map(|n| offset_for(&url, n, offset))
            .transpose()?;
        Ok(BrowsePage {
            items: page.data.into_iter().filter_map(|r| r.hit(false)).collect(),
            next_offset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_cursor_cannot_switch_resource_or_repeat() {
        let base = Url::parse("https://music.example/v1/catalog/cn/playlists/pl.1/tracks").unwrap();
        assert_eq!(offset_for(&base, "?offset=25", 0).unwrap(), 25);
        for url in [
            "?offset=0",
            "/v1/me/library/songs?offset=1",
            "https://other.example/v1/catalog/cn/playlists/pl.1/tracks?offset=25",
        ] {
            assert!(offset_for(&base, url, 0).is_err());
        }
    }

    #[test]
    fn discovery_keeps_ranked_catalog_shelves_and_playable_song_metadata() {
        let fixture = r#"{"results":{
            "albums":[{"chart":"most-played","data":[{"id":"4","type":"albums","attributes":{"name":"专辑"}}]}],
            "playlists":[{"chart":"most-played","data":[{"id":"pl.5","type":"playlists","attributes":{"name":"歌单"}}]}],
            "songs":[{"chart":"most-played","next":"?offset=8","data":[{"id":"6","type":"songs","attributes":{"name":"歌曲"}}]}]
        }}"#;
        let page = discovery(serde_json::from_str(fixture).unwrap());
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.external_id.as_str())
                .collect::<Vec<_>>(),
            ["4", "pl.5", "6"]
        );
        assert_eq!(
            page.items[2].track.as_ref().unwrap().id().as_str(),
            "apple-music:song:6"
        );
        assert!(page.next_offset.is_none());
    }
}
