use super::*;
use cestbon_domain::{Album, AlbumId, Artist, ArtistId};
use serde::de::DeserializeOwned;

/// Documented album resource and the song records included on its first page.
#[derive(Debug)]
pub struct AlbumPage {
    /// Provider-qualified album, associated with its first related artist if available.
    pub album: Album,
    /// Song metadata only; never playback sources.
    pub tracks: Vec<Track>,
    /// Apple advertised more related tracks than this response contains.
    pub has_more_tracks: bool,
}
/// Artist metadata and the expanded first page of their albums.
#[derive(Debug)]
pub struct ArtistPage {
    /// Provider-qualified artist.
    pub artist: Artist,
    /// Albums in provider order.
    pub albums: Vec<Album>,
    /// Further albums are available from the relationship endpoint.
    pub has_more_albums: bool,
}
#[derive(Deserialize)]
struct Named {
    name: String,
}
#[derive(Deserialize)]
struct Related<T> {
    data: Vec<T>,
    next: Option<String>,
}
#[derive(Deserialize)]
struct Ident {
    id: String,
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Deserialize)]
struct Item<R> {
    #[serde(flatten)]
    ident: Ident,
    attributes: Named,
    relationships: R,
}
#[derive(Deserialize)]
struct AlbumLinks {
    tracks: Related<CatalogSong>,
    artists: Option<Related<Ident>>,
}
#[derive(Deserialize)]
struct ArtistLinks {
    albums: Related<AlbumSummary>,
}
#[derive(Deserialize)]
struct AlbumSummary {
    #[serde(flatten)]
    ident: Ident,
    attributes: Named,
}
#[derive(Deserialize)]
struct Charts {
    results: SongCharts,
}
#[derive(Deserialize)]
struct SongCharts {
    songs: Vec<Chart>,
}
#[derive(Deserialize)]
struct Chart {
    chart: String,
    data: Vec<CatalogSong>,
}
fn album(id: &Ident, name: String, artist: Option<ArtistId>) -> Result<Album, CatalogError> {
    if id.kind != "albums" || id.id.is_empty() {
        return Err(CatalogError::InvalidResponse);
    }
    let id = AlbumId::new(format!("apple-music:album:{}", id.id))
        .map_err(|_| CatalogError::InvalidResponse)?;
    Album::new(id, name)
        .map(|a| a.with_artist(artist))
        .map_err(|_| CatalogError::InvalidResponse)
}
fn artist_id(id: &Ident) -> Result<ArtistId, CatalogError> {
    if id.kind != "artists" || id.id.is_empty() {
        return Err(CatalogError::InvalidResponse);
    }
    ArtistId::new(format!("apple-music:artist:{}", id.id))
        .map_err(|_| CatalogError::InvalidResponse)
}
impl<S: BundleSource, C: Clock> WebCatalogClient<S, C> {
    fn resource_url(&self, kind: &str, id: Option<&str>) -> Result<Url, CatalogError> {
        let mut url = self.endpoint.clone();
        let mut path = url
            .path_segments_mut()
            .map_err(|_| CatalogError::InvalidResponse)?;
        path.pop_if_empty()
            .extend(["v1", "catalog", &self.storefront, kind]);
        if let Some(id) = id {
            if id.is_empty() || id.contains('/') {
                return Err(CatalogError::InvalidConfiguration("invalid catalog ID"));
            }
            path.push(id);
        }
        drop(path);
        Ok(url)
    }
    async fn one<R: DeserializeOwned>(
        &self,
        kind: &str,
        id: &str,
        include: &str,
    ) -> Result<Item<R>, CatalogError> {
        let mut url = self.resource_url(kind, Some(id))?;
        url.query_pairs_mut().append_pair("include", include);
        let page: CatalogCollection<Item<R>> = decode_json(self.web_get(url).await?).await?;
        let mut rows = page.data.into_iter();
        match (rows.next(), rows.next()) {
            (Some(row), None) if row.ident.id == id && row.ident.kind == kind => Ok(row),
            _ => Err(CatalogError::InvalidResponse),
        }
    }
    /// Reads an album through the web-player catalog credential.
    pub async fn album(&self, id: &str) -> Result<AlbumPage, CatalogError> {
        let row = self
            .one::<AlbumLinks>("albums", id, "tracks,artists")
            .await?;
        let artist = row
            .relationships
            .artists
            .as_ref()
            .and_then(|r| r.data.first())
            .map(artist_id)
            .transpose()?;
        Ok(AlbumPage {
            album: album(&row.ident, row.attributes.name, artist)?,
            tracks: row
                .relationships
                .tracks
                .data
                .into_iter()
                .filter_map(map_song)
                .collect(),
            has_more_tracks: row.relationships.tracks.next.is_some(),
        })
    }
    /// Reads an artist through the web-player catalog credential.
    pub async fn artist(&self, id: &str) -> Result<ArtistPage, CatalogError> {
        let row = self.one::<ArtistLinks>("artists", id, "albums").await?;
        let id = artist_id(&row.ident)?;
        Ok(ArtistPage {
            artist: Artist::new(id.clone(), row.attributes.name)
                .map_err(|_| CatalogError::InvalidResponse)?,
            albums: row
                .relationships
                .albums
                .data
                .into_iter()
                .map(|a| album(&a.ident, a.attributes.name, Some(id.clone())))
                .collect::<Result<_, _>>()?,
            has_more_albums: row.relationships.albums.next.is_some(),
        })
    }
    /// Reads the storefront chart through the web-player catalog credential.
    pub async fn top_songs(&self, limit: u32) -> Result<Vec<Track>, CatalogError> {
        let limit = limit.clamp(1, 25);
        let mut url = self.resource_url("charts", None)?;
        url.query_pairs_mut()
            .append_pair("types", "songs")
            .append_pair("chart", "most-played")
            .append_pair("limit", &limit.to_string());
        let page: Charts = decode_json(self.web_get(url).await?).await?;
        Ok(page
            .results
            .songs
            .into_iter()
            .filter(|r| r.chart == "most-played")
            .flat_map(|r| r.data)
            .filter_map(map_song)
            .take(limit as usize)
            .collect())
    }
}
