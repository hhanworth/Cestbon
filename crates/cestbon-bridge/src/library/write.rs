use super::{Client, CloudPlaylist, PAGE_LIMIT, playlist, playlist_id, segment, song};
use cestbon_domain::{CatalogKind, PlaylistId, TrackId};
use reqwest::StatusCode;
use serde_json::{Value, json};

pub enum PlaylistSource {
    Tracks(Vec<TrackId>),
    LibraryAlbum(String),
    LibraryPlaylist(PlaylistId),
    Catalog {
        storefront: String,
        kind: CatalogKind,
        id: String,
    },
}

pub enum LibraryWrite {
    Favorite {
        kind: CatalogKind,
        id: String,
    },
    Add {
        kind: CatalogKind,
        id: String,
    },
    Create {
        name: String,
        tracks: PlaylistSource,
    },
    Append {
        playlist: PlaylistId,
        tracks: PlaylistSource,
    },
}

pub(crate) enum Written {
    Accepted,
    Favorited,
    Created(CloudPlaylist),
    Appended(PlaylistId),
}

fn track_data(tracks: &[TrackId]) -> Result<Vec<Value>, String> {
    tracks
        .iter()
        .map(|track| {
            let Some((kind, id)) = track.as_str().rsplit_once(':') else {
                return Err("歌曲标识无效".into());
            };
            let resource = match kind {
                "apple-music:song" => "songs",
                "apple-music:library-song" => "library-songs",
                "apple-music:music-video" => "music-videos",
                "apple-music:library-music-video" => "library-music-videos",
                _ => return Err("只能添加 Apple Music 曲目，请移除本地文件后重试".into()),
            };
            if !segment(id) {
                return Err("歌曲标识无效".into());
            }
            Ok(json!({"type": resource, "id": id}))
        })
        .collect()
}

impl Client {
    // 在账号任务内读取整个关系，不能使用当前视图筛选、重排或分页后的歌曲子集。
    async fn playlist_tracks(&self, source: PlaylistSource) -> Result<Vec<TrackId>, String> {
        let path = match source {
            PlaylistSource::Tracks(ids) => return Ok(ids),
            PlaylistSource::LibraryAlbum(id) if segment(&id) => {
                format!("v1/me/library/albums/{id}/tracks")
            }
            PlaylistSource::LibraryPlaylist(id) => {
                format!("v1/me/library/playlists/{}/tracks", playlist_id(&id)?)
            }
            PlaylistSource::Catalog {
                storefront,
                kind,
                id,
            } if segment(&id) && segment(&storefront) => {
                let resource = match kind {
                    CatalogKind::Album => "albums",
                    CatalogKind::Playlist => "playlists",
                    _ => return Err("请选择专辑或播放列表".into()),
                };
                format!("v1/catalog/{storefront}/{resource}/{id}/tracks")
            }
            _ => return Err("集合标识无效".into()),
        };
        let mut url = self.base.join(&path).map_err(|_| "集合地址无效")?;
        url.query_pairs_mut()
            .append_pair("limit", &PAGE_LIMIT.to_string())
            .append_pair("fields[songs]", "name");
        let mut tracks = Vec::new();
        self.pages(url, |items, _, _| {
            for item in items {
                if matches!(item.kind.as_str(), "songs" | "library-songs") {
                    tracks.push(song(item)?.track.id().clone());
                }
            }
            Ok(())
        })
        .await?;
        if tracks.is_empty() {
            return Err("这个集合中没有可以添加的歌曲".into());
        }
        Ok(tracks)
    }

    // POST 不能自动重试：连接中断时，服务端可能已经创建歌单或追加了歌曲。
    pub(crate) async fn write(&self, change: LibraryWrite) -> Result<Written, String> {
        let url = |suffix: &str| {
            self.base
                .join(&format!("v1/me/library{suffix}"))
                .map_err(|_| "资料库资源地址无效".to_owned())
        };
        let favorite = matches!(change, LibraryWrite::Favorite { .. });
        match change {
            LibraryWrite::Add { kind, id } | LibraryWrite::Favorite { kind, id } => {
                let key = match kind {
                    CatalogKind::Artist if favorite => "ids[artists]",
                    CatalogKind::Song => "ids[songs]",
                    CatalogKind::Album => "ids[albums]",
                    CatalogKind::Playlist => "ids[playlists]",
                    _ => return Err("无法添加此类型的目录资源".into()),
                };
                if !segment(&id) {
                    return Err("目录资源 ID 无效".into());
                }
                let endpoint = if favorite {
                    self.base
                        .join("v1/me/favorites")
                        .map_err(|_| "喜爱地址无效")?
                } else {
                    url("")?
                };
                let request = self.http.post(endpoint).query(&[(key, id)]);
                let response = self.send(request).await?;
                if response.status() != StatusCode::ACCEPTED {
                    return Err("Apple Music 未确认添加请求，请刷新资料库查看".into());
                }
                Ok(if favorite {
                    Written::Favorited
                } else {
                    Written::Accepted
                })
            }
            LibraryWrite::Create { name, tracks } => {
                let name = name.trim();
                if name.is_empty() {
                    return Err("请输入播放列表名称".into());
                }
                let tracks = self.playlist_tracks(tracks).await?;
                let mut body = json!({"attributes": {"name": name}});
                if !tracks.is_empty() {
                    body["relationships"] = json!({"tracks": {"data": track_data(&tracks)?}});
                }
                let response = self
                    .send(self.http.post(url("/playlists")?).json(&body))
                    .await?;
                let missing = "无法确认新播放列表，请先刷新资料库查看";
                if response.status() != StatusCode::CREATED {
                    return Err(missing.into());
                }
                let item = Self::parse_page(response)
                    .await
                    .map_err(|_| missing)?
                    .data
                    .into_iter()
                    .next()
                    .ok_or(missing)?;
                playlist(item)
                    .map(Written::Created)
                    .map_err(|_| missing.into())
            }
            LibraryWrite::Append { playlist, tracks } => {
                let id = playlist_id(&playlist)?;
                let tracks = self.playlist_tracks(tracks).await?;
                if tracks.is_empty() {
                    return Err("请先选择歌曲".into());
                }
                let body = json!({"data": track_data(&tracks)?});
                let request = self
                    .http
                    .post(url(&format!("/playlists/{id}/tracks"))?)
                    .json(&body);
                if self.send(request).await?.status() != StatusCode::NO_CONTENT {
                    return Err("无法确认添加结果，请先刷新播放列表查看".into());
                }
                Ok(Written::Appended(playlist))
            }
        }
    }
}
