use super::*;
use crate::library::{Client, Snapshot, Update};

pub(super) enum Event {
    Authorized(Arc<Client>),
    Page(Update),
    Finished(Snapshot),
    Tracks(PlaylistId, Vec<CloudTrack>),
    Failed(String),
}
/// 冷启动先发布歌曲；刷新期间保留已有缓存，避免用部分分页覆盖完整列表。
pub(super) fn apply_update(state: &mut AccountSnapshot, event: Event) -> Option<Arc<Client>> {
    match event {
        Event::Authorized(client) => {
            if state.library == LibraryState::Ready
                && state.status == "已载入本机账号会话，等待在线权限确认。"
            {
                state.status = "Apple Music 已连接。".into();
            }
            return Some(client);
        }
        Event::Page(update) => {
            state.library_progress = update.progress;
            if !state.library_cached
                && let Some(songs) = update.songs
            {
                replace_changed(&mut state.library_songs, songs);
            }
        }
        Event::Finished(snapshot) => {
            state.library = LibraryState::Ready;
            state.library_cached = true;
            state.library_error.clear();
            if state.status == "已载入本机账号会话，等待在线权限确认。" {
                state.status = "Apple Music 已连接。".into();
            }
            replace_changed(&mut state.library_songs, snapshot.songs);
            replace_changed(&mut state.library_albums, snapshot.albums);
            replace_changed(&mut state.library_artists, snapshot.artists);
            replace_changed(&mut state.lists, snapshot.playlists);
        }
        Event::Failed(error) => {
            state.library = LibraryState::Failed("Apple Music 资料库同步失败");
            state.library_error = error;
        }
        Event::Tracks(_, _) => {}
    }
    None
}

pub(super) fn replace_changed<T: PartialEq>(current: &mut Arc<[T]>, next: Arc<[T]>) {
    if *current != next {
        *current = next;
    }
}

pub(super) struct LibraryJob {
    pub generation: u64,
    task: Option<JoinHandle<()>>,
}
impl LibraryJob {
    pub fn new() -> Self {
        Self {
            generation: 0,
            task: None,
        }
    }
    pub fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
    pub fn authorize(&mut self, send: mpsc::Sender<(u64, Event)>) {
        self.cancel();
        let generation = self.generation;
        self.task = Some(tokio::spawn(async move {
            let event = match Client::authorized().await {
                Ok(client) => Event::Authorized(Arc::new(client)),
                Err(error) => Event::Failed(error),
            };
            let _ = send.send((generation, event)).await;
        }));
    }
    pub fn synchronize(&mut self, client: Option<Arc<Client>>, send: mpsc::Sender<(u64, Event)>) {
        self.cancel();
        let generation = self.generation;
        self.task = Some(tokio::spawn(async move {
            let result = async {
                let client = match client {
                    Some(client) => client,
                    None => Arc::new(Client::authorized().await?),
                };
                send.send((generation, Event::Authorized(client.clone())))
                    .await
                    .map_err(|_| "资料库服务已关闭".to_owned())?;
                let snapshot = client
                    .synchronize(
                        |update| match send.try_send((generation, Event::Page(update))) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                Err("资料库服务已关闭".to_owned())
                            }
                        },
                    )
                    .await?;
                Ok::<_, String>(snapshot)
            }
            .await;
            let event = match result {
                Ok(snapshot) => Event::Finished(snapshot),
                Err(error) => Event::Failed(error),
            };
            let _ = send.send((generation, event)).await;
        }));
    }
    pub fn tracks(
        &mut self,
        client: Arc<Client>,
        playlist: PlaylistId,
        send: mpsc::Sender<(u64, Event)>,
    ) {
        self.cancel();
        let generation = self.generation;
        self.task = Some(tokio::spawn(async move {
            let result = client.tracks(&playlist).await;
            let event = match result {
                Ok(tracks) => Event::Tracks(playlist, tracks),
                Err(error) => Event::Failed(error),
            };
            let _ = send.send((generation, event)).await;
        }));
    }
}
impl Drop for LibraryJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };

    #[test]
    fn refresh_progress_and_failure_keep_existing_catalog_mappings_until_completion() {
        use cestbon_domain::{Track, TrackId};
        let track = |id: &str, catalog: &str| CloudTrack {
            track: Track::new(TrackId::new(id).unwrap(), "资料库歌曲").unwrap(),
            catalog_song: Some(catalog.into()),
            links: Default::default(),
        };
        let original = track("apple-music:library-song:first", "101");
        let replacement = track("apple-music:library-song:second", "102");
        let original_rows: Arc<[CloudTrack]> = vec![original.clone()].into();
        let mut state = AccountSnapshot {
            phase: Phase::SignedIn,
            library: LibraryState::Loading,
            library_songs: original_rows.clone(),
            library_cached: true,
            ..Default::default()
        };
        let progress = crate::library::Progress {
            kind: Some(crate::library::Kind::Songs),
            fetched: 1,
            total: Some(2),
            pages: 1,
        };
        apply_update(
            &mut state,
            Event::Page(Update {
                progress: progress.clone(),
                songs: Some(vec![replacement.clone()].into()),
            }),
        );
        assert_eq!(state.library_progress, progress);
        assert!(state.library == LibraryState::Loading);
        assert!(Arc::ptr_eq(&state.library_songs, &original_rows));
        assert_eq!(state.library_songs[0].catalog_song.as_deref(), Some("101"));
        apply_update(&mut state, Event::Failed("第二页网络失败".into()));
        assert!(Arc::ptr_eq(&state.library_songs, &original_rows));
        assert_eq!(state.library_error, "第二页网络失败");
        apply_update(
            &mut state,
            Event::Finished(Snapshot {
                songs: vec![replacement.clone()].into(),
                ..Default::default()
            }),
        );
        assert!(state.library == LibraryState::Ready);
        assert_eq!(state.library_songs.as_ref(), &[replacement]);
    }

    #[tokio::test]
    async fn cancel_invalidates_queued_updates_and_aborts_the_waiting_http_page() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Arc::new(crate::library::tests::fixture(&listener));
        let (accepted, waiting) = oneshot::channel();
        let (release, release_wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            let _ = accepted.send(());
            release_wait.recv_timeout(Duration::from_secs(3)).unwrap();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{{\"data\":[]}}"
            );
        });
        let (send, mut receive) = mpsc::channel(8);
        let mut job = LibraryJob::new();
        job.synchronize(Some(client), send.clone());
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap();
        let old_generation = job.generation;
        let task = job.task.as_ref().unwrap().abort_handle();
        job.cancel();
        assert_ne!(job.generation, old_generation);
        release.send(()).unwrap();
        server.join().unwrap();
        tokio::task::yield_now().await;
        assert!(task.is_finished());
        let mut queued = 0;
        while let Ok((generation, event)) = receive.try_recv() {
            assert_eq!(generation, old_generation);
            assert!(!matches!(event, Event::Finished(_)));
            queued += 1;
        }
        assert_eq!(queued, 2);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), receive.recv())
                .await
                .is_err()
        );
    }

    #[test]
    fn first_page_only_replaces_songs_on_a_cold_start() {
        let mut state = AccountSnapshot::default();
        let track = CloudTrack {
            track: cestbon_domain::Track::new(
                cestbon_domain::TrackId::new("apple-music:library-song:test").unwrap(),
                "测试",
            )
            .unwrap(),
            catalog_song: Some("102".into()),
            links: Default::default(),
        };
        let songs: Arc<[_]> = vec![track].into();
        apply_update(
            &mut state,
            Event::Page(crate::library::Update {
                progress: Default::default(),
                songs: Some(songs.clone()),
            }),
        );
        assert_eq!(state.library_songs, songs);
        assert!(!state.library_cached);
    }

    #[tokio::test]
    async fn page_failure_reports_the_current_generation_without_publishing_completion() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Arc::new(crate::library::tests::fixture(&listener));
        let server = std::thread::spawn(move || {
            // 并发请求在错误被消费之前保持连接，避免 RST 抢在 403 前面到达。
            let mut streams = [0; 3].map(|_| {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                stream
            });
            let stream = &mut streams[0];
            write!(
                stream,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            streams
        });
        let (send, mut receive) = mpsc::channel(8);
        let mut job = LibraryJob::new();
        job.synchronize(Some(client), send);
        loop {
            let (generation, event) = tokio::time::timeout(Duration::from_secs(3), receive.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(generation, job.generation);
            match event {
                Event::Failed(reason) => {
                    assert_eq!(reason, "Apple 资料库返回 HTTP 403");
                    break;
                }
                Event::Finished(_) => panic!("拒绝响应不得完成同步"),
                _ => {}
            }
        }
        server.join().unwrap();
    }
}
