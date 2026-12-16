//! 通过原生授权会话读写个人资料库。
mod write;
use crate::native::{LibraryAccess, NativeRuntime};
use cestbon_domain::{PlaylistId, Track, TrackId};
use reqwest::{Client as HttpClient, header::HeaderValue};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use url::Url;
pub(crate) use write::Written;
pub use write::{LibraryWrite, PlaylistSource};

/// 当前账号资料库中的播放列表。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CloudPlaylist {
    pub id: PlaylistId,
    pub name: String,
    pub can_edit: bool,
    /// 服务端提供的封面模板地址。
    pub artwork: Option<String>,
}
/// 资料库中的曲目；catalog_song 标识可交给统一播放器的目录版本。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CloudTrack {
    pub track: Track,
    pub catalog_song: Option<String>,
    pub links: LibraryLinks,
}

/// 保留资料库关系的原始标识，名称翻译和目录换版不改变这些标识。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LibraryLinks {
    pub album: Option<String>,
    pub artist: Option<String>,
}

impl CloudTrack {
    /// 只缺目录关系的资料库歌曲仍能按录音信息查找。占位行和视频不交给音频播放器。
    pub fn can_resolve(&self) -> bool {
        self.catalog_song.is_some()
            || (self
                .track
                .id()
                .as_str()
                .starts_with("apple-music:library-song:")
                && self.track.duration().is_some_and(|d| !d.is_zero())
                && !self.track.title().trim().is_empty())
    }
}

const PAGE_LIMIT: u32 = 100;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_ITEMS: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Songs,
    Albums,
    Artists,
    Playlists,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Songs => "歌曲",
            Self::Albums => "专辑",
            Self::Artists => "艺人",
            Self::Playlists => "播放列表",
        }
    }
    fn resource(self) -> &'static str {
        match self {
            Self::Songs => "songs",
            Self::Albums => "albums",
            Self::Artists => "artists",
            Self::Playlists => "playlists",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub catalog_id: Option<String>,
    pub name: String,
    pub artist: Option<String>,
    pub artwork: Option<String>,
    /// 资料库返回的添加日期。艺人等缺少此属性的集合为空。
    pub date_added: Option<String>,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub songs: Arc<[CloudTrack]>,
    pub albums: Arc<[Collection]>,
    pub artists: Arc<[Collection]>,
    pub playlists: Arc<[CloudPlaylist]>,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Progress {
    pub kind: Option<Kind>,
    pub fetched: usize,
    pub total: Option<usize>,
    pub pages: usize,
}
impl Progress {
    pub fn message(&self) -> String {
        let Some(kind) = self.kind else {
            return "正在连接 Apple Music 资料库…".into();
        };
        match self.total {
            Some(total) => format!(
                "正在同步{}，已读取 {} / {} 项",
                kind.label(),
                self.fetched,
                total
            ),
            None => format!("正在同步{}，已读取 {} 项", kind.label(), self.fetched),
        }
    }
}
#[derive(Clone)]
pub struct Update {
    pub progress: Progress,
    /// 首屏与完整歌曲集合可在其他集合完成前用于播放。仅完整快照写入磁盘。
    pub songs: Option<Arc<[CloudTrack]>>,
}
#[derive(Deserialize)]
struct Page {
    data: Vec<Item>,
    next: Option<String>,
    #[serde(default)]
    meta: Meta,
}
#[derive(Default, Deserialize)]
struct Meta {
    total: Option<usize>,
}
#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    attributes: Option<Attributes>,
    relationships: Option<Relations>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attributes {
    name: String,
    can_edit: Option<bool>,
    artist_name: Option<String>,
    album_name: Option<String>,
    duration_in_millis: Option<u64>,
    play_params: Option<PlayParams>,
    artwork: Option<Artwork>,
    date_added: Option<String>,
}
#[derive(Deserialize)]
struct Artwork {
    url: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayParams {
    catalog_id: Option<String>,
}
#[derive(Deserialize)]
struct Relations {
    catalog: Option<Identifiers>,
    albums: Option<Identifiers>,
    artists: Option<Identifiers>,
}
#[derive(Deserialize)]
struct Identifiers {
    data: Vec<Identifier>,
}
#[derive(Deserialize)]
struct CatalogAttributes {
    artwork: Option<Artwork>,
}
#[derive(Deserialize)]
struct Identifier {
    attributes: Option<CatalogAttributes>,
    id: String,
    #[serde(rename = "type")]
    kind: String,
}

pub struct Client {
    http: HttpClient,
    access: LibraryAccess,
    runtime: Option<NativeRuntime>,
    base: Url,
}
impl Client {
    pub async fn authorized() -> Result<Self, String> {
        let runtime = NativeRuntime::shared().map_err(|e| e.to_string())?;
        let access = runtime.library_access().await.map_err(|e| e.to_string())?;
        let mut client = Self::new(access)?;
        client.runtime = Some(runtime);
        Ok(client)
    }
    pub fn new(access: LibraryAccess) -> Result<Self, String> {
        Ok(Self {
            http: HttpClient::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| "无法建立资料库连接".to_owned())?,
            access,
            runtime: None,
            base: Url::parse("https://api.music.apple.com/")
                .map_err(|_| "资料库地址无效".to_owned())?,
        })
    }
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
        let access = match &self.runtime {
            Some(runtime) => runtime.library_access().await.map_err(|e| e.to_string())?,
            None => self.access.clone(),
        };
        let mut user = HeaderValue::from_str(&access.music_user_token)
            .map_err(|_| "资料库用户凭据无效".to_owned())?;
        user.set_sensitive(true);
        let response = request
            .bearer_auth(&access.application_token)
            .header("Music-User-Token", user)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "资料库请求超时"
                } else {
                    "资料库网络请求失败"
                }
                .to_owned()
            })?;
        if !response.status().is_success() {
            if matches!(response.status().as_u16(), 401 | 403)
                && let Some(runtime) = &self.runtime
            {
                runtime.invalidate_library_access(&access);
            }
            return Err(format!(
                "Apple 资料库返回 HTTP {}",
                response.status().as_u16()
            ));
        }
        Ok(response)
    }
    async fn page(&self, url: Url) -> Result<Page, String> {
        Self::parse_page(self.send(self.http.get(url)).await?).await
    }
    async fn parse_page(mut response: reqwest::Response) -> Result<Page, String> {
        if response
            .content_length()
            .is_some_and(|size| size > MAX_RESPONSE as u64)
        {
            return Err("资料库分页响应过大".into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "资料库响应读取失败".to_owned())?
        {
            if chunk.len() > MAX_RESPONSE.saturating_sub(bytes.len()) {
                return Err("资料库分页响应过大".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "Apple 资料库响应格式无效".into())
    }
    async fn collection(
        &self,
        resource: &str,
        page: impl FnMut(Vec<Item>, Option<usize>, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut initial = self
            .base
            .join(&format!("v1/me/library/{resource}"))
            .map_err(|_| "资料库资源地址无效".to_owned())?;
        {
            let mut params = initial.query_pairs_mut();
            params.append_pair("limit", &PAGE_LIMIT.to_string());
            if resource == "songs" || resource.ends_with("/tracks") {
                params
                    .append_pair("include[library-songs]", "catalog,albums,artists")
                    .append_pair("fields[library-albums]", "name")
                    .append_pair("fields[library-artists]", "name")
                    .append_pair(
                        "fields[songs]",
                        if resource == "songs" {
                            "name,artwork"
                        } else {
                            "name,artistName,albumName,durationInMillis,artwork"
                        },
                    )
                    .append_pair(
                        "fields[library-songs]",
                        "name,artistName,albumName,durationInMillis,playParams,artwork",
                    );
            } else if resource == "playlists" {
                params.append_pair("fields[library-playlists]", "name,artwork,canEdit");
            } else if resource == "artists" {
                params
                    .append_pair("include[library-artists]", "catalog")
                    .append_pair("fields[library-artists]", "name,artwork")
                    .append_pair("fields[artists]", "name");
            } else {
                params.append_pair(
                    &format!("fields[library-{resource}]"),
                    "name,artistName,dateAdded,artwork",
                );
            }
        }
        self.pages(initial, page).await
    }
    async fn pages(
        &self,
        initial: Url,
        mut page: impl FnMut(Vec<Item>, Option<usize>, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut url = initial.clone();
        let mut offset = 0usize;
        let mut fetched = 0;
        loop {
            let body = self.page(url).await?;
            fetched += body.data.len();
            if fetched > MAX_ITEMS {
                return Err("资料库超出当前会话的十万项读取上限".into());
            }
            page(body.data, body.meta.total, body.next.is_none())?;
            let Some(next) = body.next else { return Ok(()) };
            let next = self
                .base
                .join(&next)
                .map_err(|_| "资料库分页地址无效".to_owned())?;
            if next.origin() != initial.origin() || next.path() != initial.path() {
                return Err("资料库分页地址改变了资源".into());
            }
            offset = next
                .query_pairs()
                .find(|(key, _)| key == "offset")
                .and_then(|(_, value)| value.parse::<usize>().ok())
                .filter(|value| *value > offset && *value <= MAX_ITEMS)
                .ok_or_else(|| "资料库分页位置无效".to_owned())?;
            url = initial.clone();
            url.query_pairs_mut()
                .append_pair("offset", &offset.to_string());
        }
    }
    async fn read_kind<T>(
        &self,
        kind: Kind,
        parse: impl Fn(Item) -> Result<T, String>,
        mut emit: impl FnMut(Update) -> Result<(), String>,
    ) -> Result<Arc<[T]>, String> {
        let mut rows = Vec::new();
        let mut progress = Progress {
            kind: Some(kind),
            ..Default::default()
        };
        emit(Update {
            progress: progress.clone(),
            songs: None,
        })?;
        self.collection(kind.resource(), |items, total, _| {
            progress.fetched += items.len();
            progress.pages += 1;
            progress.total = total;
            for item in items {
                rows.push(parse(item)?);
            }
            emit(Update {
                progress: progress.clone(),
                songs: None,
            })
        })
        .await?;
        Ok(rows.into())
    }
    pub async fn synchronize(
        &self,
        mut emit: impl FnMut(Update) -> Result<(), String>,
    ) -> Result<Snapshot, String> {
        // 三条分页链独立推进，歌曲先于其他集合可用，失败时共同取消。
        let mut album_updates = Vec::new();
        let mut artist_updates = Vec::new();
        let mut playlist_updates = Vec::new();
        let (songs, albums, (artists, playlists)) = tokio::try_join!(
            async {
                let mut songs = Vec::new();
                let mut progress = Progress {
                    kind: Some(Kind::Songs),
                    ..Default::default()
                };
                emit(Update {
                    progress: progress.clone(),
                    songs: None,
                })?;
                self.collection("songs", |items, total, last| {
                    for item in items {
                        songs.push(song(item)?);
                    }
                    progress.fetched = songs.len();
                    progress.pages += 1;
                    progress.total = total;
                    emit(Update {
                        progress: progress.clone(),
                        songs: (progress.pages == 1 || last).then(|| Arc::from(songs.as_slice())),
                    })
                })
                .await?;
                let songs: Arc<[CloudTrack]> = songs.into();
                Ok::<_, String>(songs)
            },
            self.read_kind(
                Kind::Albums,
                |item| collection(item, Kind::Albums),
                |u| {
                    album_updates.push(u);
                    Ok(())
                }
            ),
            async {
                let artists = self
                    .read_kind(
                        Kind::Artists,
                        |item| collection(item, Kind::Artists),
                        |u| {
                            artist_updates.push(u);
                            Ok(())
                        },
                    )
                    .await?;
                let playlists = self
                    .read_kind(Kind::Playlists, playlist, |u| {
                        playlist_updates.push(u);
                        Ok(())
                    })
                    .await?;
                Ok::<_, String>((artists, playlists))
            }
        )?;
        for update in album_updates
            .into_iter()
            .chain(artist_updates)
            .chain(playlist_updates)
        {
            emit(update)?;
        }
        Ok(Snapshot {
            songs,
            albums,
            artists,
            playlists,
        })
    }
    pub async fn tracks(&self, playlist: &PlaylistId) -> Result<Vec<CloudTrack>, String> {
        let id = playlist_id(playlist)?;
        let mut songs = Vec::new();
        self.collection(&format!("playlists/{id}/tracks"), |items, _, _| {
            for item in items {
                songs.push(song(item)?);
            }
            Ok(())
        })
        .await?;
        Ok(songs)
    }
}
fn playlist_id(playlist: &PlaylistId) -> Result<&str, String> {
    playlist
        .as_str()
        .strip_prefix("apple-music:library-playlist:")
        .filter(|id| segment(id))
        .ok_or_else(|| "资料库播放列表 ID 无效".to_owned())
}
fn segment(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && id != "."
        && id != ".."
}
fn song(item: Item) -> Result<CloudTrack, String> {
    let prefix = match item.kind.as_str() {
        "library-songs" => "library-song",
        "songs" => "song",
        "library-music-videos" => "library-music-video",
        "music-videos" => "music-video",
        _ => return Err("资料库曲目类型无效".into()),
    };
    if !segment(&item.id) {
        return Err("资料库曲目 ID 无效".into());
    }
    let id = TrackId::new(format!("apple-music:{prefix}:{}", item.id))
        .map_err(|_| "资料库曲目 ID 无效".to_owned())?;
    let Some(attr) = item.attributes else {
        return Ok(CloudTrack {
            track: Track::new(id, "不可用的曲目").map_err(|_| "资料库曲目无效".to_owned())?,
            catalog_song: None,
            links: LibraryLinks::default(),
        });
    };
    let related = |relation: Option<&Identifiers>, kind: &str| {
        let [related] = relation?.data.as_slice() else {
            return None;
        };
        (related.kind == kind && segment(&related.id)).then(|| related.id.clone())
    };
    let links = item
        .relationships
        .as_ref()
        .map(|r| LibraryLinks {
            album: related(r.albums.as_ref(), "library-albums"),
            artist: related(r.artists.as_ref(), "library-artists"),
        })
        .unwrap_or_default();
    let catalog = item
        .relationships
        .and_then(|relations| relations.catalog)
        .and_then(|catalog| catalog.data.into_iter().find(|item| item.kind == "songs"));
    let (catalog, catalog_artwork) = catalog
        .map(|item| (Some(item.id), item.attributes.and_then(|a| a.artwork)))
        .unwrap_or_default();
    let artwork = attr
        .artwork
        .filter(|art| !art.url.is_empty())
        .or(catalog_artwork);
    let catalog_song = match item.kind.as_str() {
        "songs" => Some(item.id),
        "library-songs" => {
            catalog.or_else(|| attr.play_params.and_then(|params| params.catalog_id))
        }
        _ => None,
    }
    .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    let track = Track::new(id, attr.name)
        .map_err(|_| "资料库曲目名称无效".to_owned())?
        .with_metadata(
            attr.artist_name,
            attr.album_name,
            attr.duration_in_millis.map(Duration::from_millis),
        )
        .with_artwork_url(artwork.as_ref().map(|art| art.url.as_str()));
    Ok(CloudTrack {
        track,
        catalog_song,
        links,
    })
}
fn collection(item: Item, kind: Kind) -> Result<Collection, String> {
    if item.kind != format!("library-{}", kind.resource()) || !segment(&item.id) {
        return Err("资料库集合类型无效".into());
    }
    let attr = item
        .attributes
        .ok_or_else(|| "资料库集合缺少元数据".to_owned())?;
    Ok(Collection {
        id: item.id,
        catalog_id: item
            .relationships
            .and_then(|r| r.catalog)
            .and_then(|c| {
                c.data
                    .into_iter()
                    .find(|v| v.kind == kind.resource() && v.id.parse::<u64>().is_ok())
            })
            .map(|v| v.id),
        name: attr.name,
        artist: attr.artist_name,
        artwork: attr.artwork.map(|a| a.url),
        date_added: attr.date_added,
    })
}
fn playlist(item: Item) -> Result<CloudPlaylist, String> {
    if item.kind != "library-playlists" || !segment(&item.id) {
        return Err("资料库播放列表类型无效".into());
    }
    let attr = item
        .attributes
        .ok_or_else(|| "播放列表缺少名称".to_owned())?;
    Ok(CloudPlaylist {
        id: PlaylistId::new(format!("apple-music:library-playlist:{}", item.id))
            .map_err(|_| "播放列表 ID 无效".to_owned())?,
        name: attr.name,
        can_edit: attr.can_edit.unwrap_or(false),
        artwork: attr.artwork.map(|art| art.url),
    })
}

#[cfg(test)]
pub(crate) mod tests;
