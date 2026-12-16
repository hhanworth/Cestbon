use crate::{AppWindow, CloudLibrary, SongChoice};
use cestbon_bridge::account::{AccountService, AccountSnapshot, LibraryWrite, PlaylistSource};
use cestbon_domain::{CatalogKind, PlaylistId, TrackId};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

fn catalog_resource(
    state: &AccountSnapshot,
    kind: &str,
    id: &str,
    favorite: bool,
) -> Result<LibraryWrite, String> {
    let kind = match kind {
        "艺人" if favorite => CatalogKind::Artist,
        "歌曲" => CatalogKind::Song,
        "专辑" => CatalogKind::Album,
        "播放列表" => CatalogKind::Playlist,
        _ => return Err("无法添加此类型的目录资源".into()),
    };
    let id = if id.starts_with("apple-music:library-song:") {
        state
            .tracks
            .iter()
            .chain(state.library_songs.iter())
            .find(|item| item.track.id().as_str() == id)
            .and_then(|item| item.catalog_song.as_deref())
            .ok_or("没有可用的目录版本")?
    } else {
        id.strip_prefix("apple-music:song:").unwrap_or(id)
    };
    let id = id.to_owned();
    Ok(if favorite {
        LibraryWrite::Favorite { kind, id }
    } else {
        LibraryWrite::Add { kind, id }
    })
}

fn collection(kind: &str, id: &str, storefront: &str) -> Result<PlaylistSource, String> {
    if let Some(id) = id.strip_prefix("album:cloud:") {
        return Ok(PlaylistSource::LibraryAlbum(id.into()));
    }
    if id.starts_with("apple-music:library-playlist:") {
        return Ok(PlaylistSource::LibraryPlaylist(
            PlaylistId::new(id).map_err(|_| "播放列表标识无效")?,
        ));
    }
    let kind = match kind {
        "专辑" => CatalogKind::Album,
        "播放列表" => CatalogKind::Playlist,
        _ => return Err("请选择专辑或播放列表".into()),
    };
    Ok(PlaylistSource::Catalog {
        storefront: storefront.to_owned(),
        kind,
        id: id.into(),
    })
}

fn tracks(ids: ModelRc<SharedString>) -> Result<PlaylistSource, String> {
    ids.iter()
        .map(|id| TrackId::new(id.as_str()).map_err(|_| "歌曲标识无效".to_owned()))
        .collect::<Result<_, _>>()
        .map(PlaylistSource::Tracks)
}

pub(super) fn wire(ui: &AppWindow, account: AccountService, storefront: String) {
    let cloud = ui.global::<CloudLibrary>();
    let state = account.subscribe();
    cloud.on_song_url(move |track| {
        let snapshot = state.borrow();
        let catalog = track.strip_prefix("apple-music:song:").or_else(|| {
            track
                .starts_with("apple-music:library-song:")
                .then_some(())?;
            snapshot
                .tracks
                .iter()
                .chain(snapshot.library_songs.iter())
                .find(|item| item.track.id().as_str() == track.as_str())?
                .catalog_song
                .as_deref()
        });
        catalog
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            .map(|id| format!("https://music.apple.com/song/{id}").into())
            .unwrap_or_default()
    });
    let state = account.subscribe();
    cloud.on_songs(move |query| {
        let query = query.trim().to_lowercase();
        let rows = state
            .borrow()
            .library_songs
            .iter()
            .filter_map(|item| {
                let t = &item.track;
                let artist = t.artist().unwrap_or("");
                if !query.is_empty()
                    && !t.title().to_lowercase().contains(&query)
                    && !artist.to_lowercase().contains(&query)
                    && !t.album().unwrap_or("").to_lowercase().contains(&query)
                {
                    return None;
                }
                Some(SongChoice {
                    id: t.id().as_str().into(),
                    title: t.title().into(),
                    artist: artist.into(),
                })
            })
            .collect::<Vec<_>>();
        ModelRc::new(VecModel::from(rows))
    });
    let state = account.subscribe();
    let weak = ui.as_weak();
    let submit = move |change: Result<LibraryWrite, String>| {
        let Some(ui) = weak.upgrade() else { return };
        let cloud = ui.global::<CloudLibrary>();
        if !cloud.get_available() {
            return;
        }
        cloud.set_message("".into());
        let change = match change {
            Ok(change) => change,
            Err(error) => {
                cloud.set_error(error.into());
                return;
            }
        };
        cloud.set_busy(true);
        cloud.set_error("".into());
        let account = account.clone();
        let weak = weak.clone();
        if let Err(error) = slint::spawn_local(async move {
            let result = account.write(change).await;
            let Some(ui) = weak.upgrade() else { return };
            let cloud = ui.global::<CloudLibrary>();
            cloud.set_busy(false);
            if !ui.get_signed_in() {
                return;
            }
            match result {
                Ok(message) => {
                    if cloud.get_dialog() == "new" && ui.get_page_id() == "saved" {
                        ui.set_facet_query("".into());
                        ui.set_library_scroll_y(0.);
                    }
                    cloud.invoke_dismiss();
                    cloud.set_message(message.into());
                }
                Err(error) => cloud.set_error(error.into()),
            }
        }) {
            cloud.set_busy(false);
            cloud.set_error(error.to_string().into());
        }
    };
    let send = submit.clone();
    let current = state.clone();
    cloud.on_add(move |kind, id| send(catalog_resource(&current.borrow(), &kind, &id, false)));
    let send = submit.clone();
    cloud.on_favorite(move |kind, id| send(catalog_resource(&state.borrow(), &kind, &id, true)));
    let send = submit.clone();
    let region = storefront.clone();
    cloud.on_append_collection(move |kind, id, list| {
        send(collection(&kind, &id, &region).and_then(|tracks| {
            let playlist = PlaylistId::new(list.as_str()).map_err(|_| "播放列表标识无效")?;
            Ok(LibraryWrite::Append { playlist, tracks })
        }));
    });
    let send = submit.clone();
    let weak = ui.as_weak();
    cloud.on_create(move |name, ids| {
        let Some(ui) = weak.upgrade() else { return };
        let cloud = ui.global::<CloudLibrary>();
        let source = if cloud.get_source_kind().is_empty() {
            tracks(ids)
        } else {
            collection(
                &cloud.get_source_kind(),
                &cloud.get_source_id(),
                &storefront,
            )
        };
        send(source.map(|tracks| LibraryWrite::Create {
            name: name.into(),
            tracks,
        }));
    });
    cloud.on_append(move |id, ids| {
        submit(tracks(ids).and_then(|tracks| {
            let playlist = PlaylistId::new(id.as_str()).map_err(|_| "播放列表标识无效")?;
            Ok(LibraryWrite::Append { playlist, tracks })
        }));
    });
}
