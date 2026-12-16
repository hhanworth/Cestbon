use super::{AccountSnapshot, CloudPlaylist, CloudTrack};
use crate::library::{Collection, Snapshot};
use cestbon_domain::{PlaylistId, Track, TrackId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub(super) struct LibraryCache {
    snapshot: Snapshot,
    details: BTreeMap<String, Arc<[CloudTrack]>>,
    created: Vec<(Instant, CloudPlaylist)>,
    recent: Arc<[PlaylistId]>,
    ready: bool,
    dirty: bool,
    synced: Option<u64>,
    stamp_pending: bool,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl LibraryCache {
    pub async fn load(directory: &Path) -> Result<Self, String> {
        let path = directory.join("library-cache.json");
        let bytes = match tokio::fs::read(path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.to_string()),
        };
        let stored: StoredLibrary = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let missing_permissions = stored.playlists.iter().any(|list| list.can_edit.is_none());
        let mut cache = stored.into_cache()?;
        // 旧快照可供离线浏览，但不能凭同步时间跳过首次权限读取。
        if missing_permissions {
            cache.invalidate_sync();
            cache.dirty = true;
            return Ok(cache);
        }
        cache.synced = tokio::fs::read_to_string(directory.join("library-sync.time"))
            .await
            .ok()
            .and_then(|text| text.parse().ok());
        Ok(cache)
    }

    pub fn restore(&self, state: &mut AccountSnapshot) {
        if self.ready {
            state.library_songs = self.snapshot.songs.clone();
            state.library_albums = self.snapshot.albums.clone();
            state.library_artists = self.snapshot.artists.clone();
            state.lists = self.snapshot.playlists.clone();
            state.recent_playlists = self.recent.clone();
            state.library_cached = true;
        }
    }

    // 歌单详情的写入不延长全库新鲜期，手动刷新始终访问网络。
    pub fn fresh(&self) -> bool {
        self.ready
            && self
                .synced
                .is_some_and(|then| now().checked_sub(then).is_some_and(|age| age < 600))
    }

    pub fn update(&mut self, snapshot: Snapshot) -> bool {
        self.synced = Some(now());
        self.stamp_pending = true;
        let changed = !self.ready || self.snapshot != snapshot;
        if changed {
            self.details
                .retain(|id, _| snapshot.playlists.iter().any(|p| p.id.as_str() == id));
            self.snapshot = snapshot;
            self.ready = true;
            self.dirty = true;
        }
        changed
    }

    pub fn repair_songs(&mut self, original: &Arc<[CloudTrack]>, refreshed: &Arc<[CloudTrack]>) {
        if self.ready && self.snapshot.songs == *original {
            self.snapshot.songs = refreshed.clone();
            self.dirty = true;
        }
    }

    pub fn invalidate_sync(&mut self) {
        self.synced = Some(0);
        self.stamp_pending = true;
    }

    pub fn remember_playlist(&mut self, state: &mut AccountSnapshot, id: &PlaylistId) {
        self.recent = std::iter::once(id)
            .chain(self.recent.iter().filter(|old| *old != id))
            .take(3)
            .cloned()
            .collect();
        state.recent_playlists = self.recent.clone();
        self.dirty = true;
    }

    pub fn created(&mut self, state: &mut AccountSnapshot, list: CloudPlaylist) {
        self.created.push((Instant::now(), list.clone()));
        let mut lists = state.lists.to_vec();
        lists.retain(|p| p.id != list.id);
        lists.insert(0, list);
        state.lists = lists.into();
        self.snapshot.playlists = state.lists.clone();
        self.dirty = true;
    }

    // 创建响应先于分页索引生效。旧分页不能把刚收到的播放列表从侧栏移走。
    pub fn reconcile_created(&mut self, snapshot: &mut Snapshot) {
        self.created.retain(|(time, list)| {
            time.elapsed() < Duration::from_secs(60)
                && !snapshot.playlists.iter().any(|p| p.id == list.id)
        });
        if !self.created.is_empty() {
            snapshot.playlists = self
                .created
                .iter()
                .rev()
                .map(|(_, p)| p.clone())
                .chain(snapshot.playlists.iter().cloned())
                .collect();
        }
    }

    pub fn invalidate_tracks(&mut self, id: &PlaylistId) {
        self.dirty |= self.details.remove(id.as_str()).is_some();
    }

    pub fn tracks(&self, id: &PlaylistId) -> Arc<[CloudTrack]> {
        self.details.get(id.as_str()).cloned().unwrap_or_default()
    }

    pub fn update_tracks(&mut self, id: &PlaylistId, tracks: Arc<[CloudTrack]>) -> bool {
        if self.details.get(id.as_str()) == Some(&tracks) {
            return false;
        }
        self.details.insert(id.to_string(), tracks);
        self.dirty = true;
        true
    }

    pub async fn save(&mut self, directory: &Path) -> Result<(), String> {
        if !self.ready {
            return Ok(());
        }
        // 完整同步成功只需写入时间戳。详情更新和离线恢复不会刷新该时间。
        if self.dirty
            || !tokio::fs::try_exists(directory.join("library-cache.json"))
                .await
                .map_err(|e| e.to_string())?
        {
            self.save_snapshot(directory).await?;
        }
        if self.stamp_pending
            && let Some(stamp) = self.synced
        {
            tokio::fs::write(directory.join("library-sync.time"), stamp.to_string())
                .await
                .map_err(|e| e.to_string())?;
            self.stamp_pending = false;
        }
        Ok(())
    }

    async fn save_snapshot(&mut self, directory: &Path) -> Result<(), String> {
        let directory = directory.to_owned();
        let stored = StoredLibrary::from_cache(self);
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let bytes = serde_json::to_vec(&stored).map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            let temporary = directory.join("library-cache.tmp");
            let mut options = std::fs::OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary).map_err(|e| e.to_string())?;
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            std::fs::rename(temporary, directory.join("library-cache.json"))
                .and_then(|_| std::fs::File::open(directory)?.sync_all())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        self.dirty = false;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct StoredLibrary {
    #[serde(default)]
    recent: Vec<String>,
    songs: Vec<CachedTrack>,
    albums: Vec<Collection>,
    artists: Vec<Collection>,
    playlists: Vec<CachedPlaylist>,
    details: BTreeMap<String, Vec<CachedTrack>>,
}

impl StoredLibrary {
    fn from_cache(cache: &LibraryCache) -> Self {
        Self {
            recent: cache.recent.iter().map(ToString::to_string).collect(),
            songs: cache.snapshot.songs.iter().map(CachedTrack::from).collect(),
            albums: cache.snapshot.albums.to_vec(),
            artists: cache.snapshot.artists.to_vec(),
            playlists: cache
                .snapshot
                .playlists
                .iter()
                .map(|playlist| CachedPlaylist {
                    id: playlist.id.to_string(),
                    name: playlist.name.clone(),
                    artwork: playlist.artwork.clone(),
                    can_edit: Some(playlist.can_edit),
                })
                .collect(),
            details: cache
                .details
                .iter()
                .map(|(id, tracks)| (id.clone(), tracks.iter().map(CachedTrack::from).collect()))
                .collect(),
        }
    }

    fn into_cache(self) -> Result<LibraryCache, String> {
        Ok(LibraryCache {
            snapshot: Snapshot {
                songs: decode_tracks(self.songs)?,
                albums: self.albums.into(),
                artists: self.artists.into(),
                playlists: self
                    .playlists
                    .into_iter()
                    .map(|playlist| {
                        Ok(CloudPlaylist {
                            id: PlaylistId::new(playlist.id).map_err(|e| e.to_string())?,
                            name: playlist.name,
                            artwork: playlist.artwork,
                            can_edit: playlist.can_edit.unwrap_or(false),
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?
                    .into(),
            },
            details: self
                .details
                .into_iter()
                .map(|(id, tracks)| decode_tracks(tracks).map(|tracks| (id, tracks)))
                .collect::<Result<_, _>>()?,
            recent: self
                .recent
                .into_iter()
                .filter_map(|id| PlaylistId::new(id).ok())
                .collect(),
            created: Vec::new(),
            ready: true,
            dirty: false,
            synced: None,
            stamp_pending: false,
        })
    }
}

fn decode_tracks(tracks: Vec<CachedTrack>) -> Result<Arc<[CloudTrack]>, String> {
    tracks
        .into_iter()
        .map(|track| {
            Ok(CloudTrack {
                track: Track::new(
                    TrackId::new(track.id).map_err(|e| e.to_string())?,
                    track.title,
                )
                .map_err(|e| e.to_string())?
                .with_metadata(
                    track.artist,
                    track.album,
                    track.duration_ms.map(Duration::from_millis),
                )
                .with_artwork_url(track.artwork.as_deref()),
                catalog_song: track.catalog_song,
                links: track.links,
            })
        })
        .collect::<Result<Vec<_>, String>>()
        .map(Into::into)
}

#[derive(Serialize, Deserialize)]
struct CachedTrack {
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork: Option<String>,
    id: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration_ms: Option<u64>,
    catalog_song: Option<String>,
    #[serde(default)]
    links: crate::library::LibraryLinks,
}

impl From<&CloudTrack> for CachedTrack {
    fn from(track: &CloudTrack) -> Self {
        Self {
            id: track.track.id().to_string(),
            artwork: track.track.artwork_url().map(str::to_owned),
            title: track.track.title().to_owned(),
            artist: track.track.artist().map(str::to_owned),
            album: track.track.album().map(str::to_owned),
            duration_ms: track
                .track
                .duration()
                .map(|duration| duration.as_millis() as u64),
            catalog_song: track.catalog_song.clone(),
            links: track.links.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct CachedPlaylist {
    can_edit: Option<bool>,
    id: String,
    name: String,
    artwork: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{
        LibraryState,
        library_sync::{self, Event},
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    fn directory() -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "cestbon-library-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            songs: vec![CloudTrack {
                track: Track::new(
                    TrackId::new("apple-music:library-song:1").unwrap(),
                    "保留的歌曲",
                )
                .unwrap()
                .with_metadata(
                    Some("艺人".into()),
                    Some("专辑".into()),
                    Some(Duration::from_millis(183_234)),
                ),
                catalog_song: Some("1234".into()),
                links: Default::default(),
            }]
            .into(),
            albums: vec![Collection {
                catalog_id: None,
                id: "album1".into(),
                name: "专辑".into(),
                artist: Some("艺人".into()),
                artwork: Some("https://example.test/album/{w}x{h}.jpg".into()),
                date_added: Some("2026-12-01T00:00:00Z".into()),
            }]
            .into(),
            artists: vec![Collection {
                catalog_id: Some("159260351".into()),
                id: "artist1".into(),
                name: "艺人".into(),
                artist: None,
                artwork: None,
                date_added: None,
            }]
            .into(),
            playlists: vec![CloudPlaylist {
                id: PlaylistId::new("apple-music:library-playlist:p1").unwrap(),
                name: "播放列表".into(),
                can_edit: true,
                artwork: Some("https://example.test/playlist.jpg".into()),
            }]
            .into(),
        }
    }

    #[tokio::test]
    async fn repaired_recordings_survive_restart_without_marking_the_library_fresh() {
        let directory = directory();
        let mut cache = LibraryCache::default();
        let source = snapshot();
        cache.update(source.clone());
        cache.invalidate_sync();
        let mut changed = source.songs.clone();
        let song = &mut Arc::make_mut(&mut changed)[0];
        song.catalog_song = Some("5678".into());
        song.track = song
            .track
            .clone()
            .with_artwork_url(Some("https://example.test/cover.jpg"));
        cache.repair_songs(&source.songs, &changed);
        cache.save(&directory).await.unwrap();
        let result = LibraryCache::load(&directory).await.unwrap();
        assert_eq!(result.snapshot.songs, changed);
        assert!(!result.fresh());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn restart_restores_complete_library_and_playlist_before_network_access() {
        let directory = directory();
        let expected = snapshot();
        let playlist = expected.playlists[0].id.clone();
        let mut cache = LibraryCache::default();
        assert!(cache.update(expected.clone()));
        assert!(cache.update_tracks(&playlist, expected.songs.clone()));
        cache.save(&directory).await.unwrap();
        let mut cache = LibraryCache::load(&directory).await.unwrap();
        assert!(cache.snapshot == expected);
        assert!(cache.fresh());
        let mut state = AccountSnapshot::default();
        cache.restore(&mut state);
        assert!(state.library_cached);
        assert_eq!(state.library_songs, expected.songs);
        assert_eq!(state.library_albums, expected.albums);
        assert_eq!(state.library_artists, expected.artists);
        assert_eq!(state.lists, expected.playlists);
        assert_eq!(cache.tracks(&playlist), expected.songs);
        let songs = state.library_songs.clone();
        library_sync::apply_update(&mut state, Event::Failed("离线".into()));
        assert!(Arc::ptr_eq(&songs, &state.library_songs));
        assert!(state.library_cached);
        let modified = std::fs::metadata(directory.join("library-cache.json"))
            .unwrap()
            .modified()
            .unwrap();
        assert!(!cache.update(expected));
        cache.save(&directory).await.unwrap();
        assert_eq!(
            std::fs::metadata(directory.join("library-cache.json"))
                .unwrap()
                .modified()
                .unwrap(),
            modified
        );
        super::super::release_session(false, Some(&directory))
            .await
            .unwrap();
        assert!(!LibraryCache::load(&directory).await.unwrap().ready);
    }

    #[tokio::test]
    async fn missing_edit_permissions_force_sync_without_hiding_cached_music() {
        let directory = directory();
        let expected = snapshot();
        let mut cache = LibraryCache::default();
        cache.update(expected.clone());
        cache.save(&directory).await.unwrap();
        let path = directory.join("library-cache.json");
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old["playlists"][0]
            .as_object_mut()
            .unwrap()
            .remove("can_edit");
        std::fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut cache = LibraryCache::load(&directory).await.unwrap();
        assert!(!cache.fresh());
        let mut state = AccountSnapshot::default();
        cache.restore(&mut state);
        assert_eq!(state.library_songs, expected.songs);
        assert!(!state.lists[0].can_edit);
        cache.update(expected);
        cache.save(&directory).await.unwrap();
        let restored = LibraryCache::load(&directory).await.unwrap();
        assert!(restored.fresh());
        assert!(restored.snapshot.playlists[0].can_edit);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn edits_survive_an_older_sync_and_drop_only_the_changed_detail() {
        let directory = directory();
        let mut previous = snapshot();
        let original = previous.playlists[0].id.clone();
        let mut cache = LibraryCache::default();
        cache.update(previous.clone());
        cache.update_tracks(&original, previous.songs.clone());
        let mut state = AccountSnapshot::default();
        cache.restore(&mut state);
        let created = CloudPlaylist {
            id: PlaylistId::new("apple-music:library-playlist:p.new").unwrap(),
            name: "夜航".into(),
            can_edit: true,
            artwork: None,
        };
        cache.created(&mut state, created.clone());
        cache.remember_playlist(&mut state, &created.id);
        cache.remember_playlist(&mut state, &original);
        cache.remember_playlist(&mut state, &created.id);
        assert_eq!(state.lists[0], created);
        cache.reconcile_created(&mut previous);
        assert_eq!(previous.playlists, state.lists);
        cache.update(previous.clone());
        cache.update_tracks(&created.id, previous.songs.clone());
        cache.invalidate_tracks(&original);
        cache.invalidate_sync();
        cache.save(&directory).await.unwrap();
        let restored = LibraryCache::load(&directory).await.unwrap();
        assert!(!restored.fresh());
        assert_eq!(restored.snapshot.playlists, state.lists);
        assert_eq!(&*restored.recent, &[created.id.clone(), original.clone()]);
        assert!(restored.tracks(&original).is_empty());
        assert_eq!(restored.tracks(&created.id), previous.songs);
        cache.reconcile_created(&mut previous);
        assert!(cache.created.is_empty());
        assert_eq!(previous.playlists.len(), 2);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn completed_sync_removes_deleted_items_and_keeps_unchanged_collections() {
        let directory = directory();
        let initial = snapshot();
        let playlist = initial.playlists[0].id.clone();
        let mut cache = LibraryCache::default();
        cache.update(initial.clone());
        cache.update_tracks(&playlist, initial.songs.clone());
        cache.save(&directory).await.unwrap();
        let mut state = AccountSnapshot::default();
        cache.restore(&mut state);
        let albums = state.library_albums.clone();
        let artists = state.library_artists.clone();
        let mut refreshed = initial;
        refreshed.songs = Arc::default();
        refreshed.playlists = Arc::default();
        cache.update(refreshed.clone());
        library_sync::apply_update(&mut state, Event::Finished(refreshed));
        assert!(state.library_songs.is_empty());
        assert!(state.lists.is_empty());
        assert!(Arc::ptr_eq(&albums, &state.library_albums));
        assert!(Arc::ptr_eq(&artists, &state.library_artists));
        assert!(state.library == LibraryState::Ready);
        assert!(cache.tracks(&playlist).is_empty());
        cache.save(&directory).await.unwrap();
        let restored = LibraryCache::load(&directory).await.unwrap();
        assert!(restored.snapshot.songs.is_empty());
        assert!(restored.snapshot.playlists.is_empty());
        assert!(!restored.details.contains_key(playlist.as_str()));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn fresh_login_replaces_offline_content_but_leaves_new_native_session_intact() {
        let directory = directory();
        let mut cache = LibraryCache::default();
        cache.update(snapshot());
        cache.save(&directory).await.unwrap();
        std::fs::write(directory.join("feed-cache.json"), b"previous home").unwrap();
        std::fs::write(directory.join("session.fixture"), b"new account").unwrap();
        let mut state = AccountSnapshot {
            home_cached: true,
            ..Default::default()
        };
        cache.restore(&mut state);
        assert!(!state.library_songs.is_empty());
        super::super::clear_offline_files(&directory).await.unwrap();
        state.clear_library();
        assert!(state.library_songs.is_empty() && state.lists.is_empty());
        assert!(!state.home_cached && !state.library_cached);
        assert_eq!(
            std::fs::read(directory.join("session.fixture")).unwrap(),
            b"new account"
        );
        for name in super::super::OFFLINE_FILES {
            assert!(!directory.join(name).exists());
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn expired_session_keeps_library_for_next_start_without_retaining_account_files() {
        use crate::account::{AccountCommand, AccountRuntime, Phase};
        let directory = directory();
        let mut cache = LibraryCache::default();
        let expected = snapshot();
        cache.update(expected.clone());
        cache.save(&directory).await.unwrap();
        std::fs::write(directory.join("restore.enabled"), b"1\n").unwrap();
        std::fs::write(directory.join("session.fixture"), b"account state").unwrap();
        std::fs::create_dir(directory.join("native")).unwrap();
        std::fs::write(directory.join("native/session"), b"account state").unwrap();
        let before = std::fs::metadata(directory.join("library-cache.json"))
            .unwrap()
            .modified()
            .unwrap();
        std::fs::write(directory.join("feed-cache.json"), b"cached home").unwrap();
        super::super::expire_session(false, Some(&directory))
            .await
            .unwrap();
        assert!(!directory.join("restore.enabled").exists());
        assert!(!directory.join("session.fixture").exists());
        assert!(!directory.join("native").exists());
        assert_eq!(
            std::fs::metadata(directory.join("library-cache.json"))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );
        assert!(directory.join("library-sync.time").exists());
        assert_eq!(
            std::fs::read(directory.join("feed-cache.json")).unwrap(),
            b"cached home"
        );
        assert!(directory.join("library-cache.json").exists());

        let runtime = AccountRuntime::spawn(
            &tokio::runtime::Handle::current(),
            None,
            Some(directory.clone()),
        );
        let service = runtime.service();
        let mut state = service.subscribe();
        tokio::time::timeout(
            Duration::from_secs(3),
            state.wait_for(|state| state.restoration_complete),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(state.borrow().phase, Phase::SignedOut);
        assert!(state.borrow().home_cached);
        assert!(state.borrow().library_cached);
        assert_eq!(state.borrow().library_songs, expected.songs);
        service.send(AccountCommand::Logout).unwrap();
        tokio::time::timeout(
            Duration::from_secs(3),
            state.wait_for(|state| state.phase == Phase::SignedOut && !state.library_cached),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!directory.join("library-cache.json").exists());
        assert!(!state.borrow().home_cached);
        assert!(!directory.join("feed-cache.json").exists());
        runtime.shutdown().await.unwrap();
    }
}
