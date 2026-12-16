//! Serialized SQLite work outside the player command loop.
use super::*;
use cestbon_persistence::{Database, SavedQueue};

pub(super) enum Write {
    LyricsFile(TrackId, Option<PathBuf>),
    Played(TrackId),
    /// 清空持久历史，成功后发布空历史与完成消息。
    ClearHistory,
    RememberSearch(RecentSearch),
    ClearRecentSearches(SearchScope),
    Close(Option<SavedQueue>),
}
#[derive(Clone, Default)]
pub(super) struct Stored {
    pub history: Arc<[TrackId]>,
    pub searches: Arc<[RecentSearch]>,
    pub search_error: Option<String>,
    pub message: String,
    pub display: Arc<[Track]>,
    pub lyrics: Arc<std::collections::HashMap<TrackId, PathBuf>>,
}
pub(super) struct Store {
    pub commands: mpsc::Sender<Write>,
    pub updates: watch::Receiver<Stored>,
    worker: JoinHandle<Result<(), String>>,
}
impl Store {
    pub async fn open(path: PathBuf) -> Result<(Self, Option<SavedQueue>), String> {
        let (mut db, base, queue) =
            tokio::task::spawn_blocking(move || -> cestbon_persistence::Result<_> {
                let db = Database::open(path)?;
                let mut queue = db.load_queue()?;
                let display = match &mut queue {
                    Some(q) => std::mem::take(&mut q.display),
                    None => db.saved_tracks()?,
                };
                let base = Stored {
                    display: display.into(),
                    history: db.recent_tracks()?.into(),
                    searches: db.recent_searches()?.into(),
                    search_error: None,
                    message: String::new(),
                    lyrics: Arc::new(db.lyric_files()?),
                };
                Ok((db, base, queue))
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let (commands, mut rx) = mpsc::channel(16);
        let (publish, updates) = watch::channel(base.clone());
        let worker = tokio::task::spawn_blocking(move || {
            let mut data = base;
            while let Some(command) = rx.blocking_recv() {
                let result = match command {
                    Write::LyricsFile(id, Some(path)) => db.set_lyric_file(&id, &path),
                    Write::LyricsFile(id, None) => db.clear_lyric_file(&id),
                    Write::Played(id) => db
                        .remember_track(&id)
                        .and_then(|()| db.recent_tracks())
                        .map(|ids| data.history = ids.into()),
                    Write::ClearHistory => db.clear_recent_tracks().map(|()| {
                        data.history = Arc::from([]);
                        data.message = "已清空播放历史".into();
                    }),
                    Write::RememberSearch(search) => {
                        data.publish_searches(
                            db.remember_search(&search)
                                .and_then(|()| db.recent_searches()),
                        );
                        Ok(())
                    }
                    Write::ClearRecentSearches(scope) => {
                        data.publish_searches(
                            db.clear_recent_searches(scope)
                                .and_then(|()| db.recent_searches()),
                        );
                        Ok(())
                    }
                    Write::Close(queue) => {
                        return queue
                            .map_or(Ok(()), |q| db.save_queue(&q))
                            .map_err(|e| e.to_string());
                    }
                };
                if let Err(e) = result {
                    data.message = format!("无法写入音乐库：{e}");
                }
                publish.send_replace(data.clone());
            }
            Ok(())
        });
        Ok((
            Self {
                commands,
                updates,
                worker,
            },
            queue,
        ))
    }
    pub async fn close(self, queue: Option<SavedQueue>) -> Result<(), ApplicationError> {
        self.commands
            .send(Write::Close(queue))
            .await
            .map_err(|_| ApplicationError::Closed)?;
        self.worker
            .await
            .map_err(|_| ApplicationError::TaskFailed)?
            .map_err(ApplicationError::Storage)
    }
}

impl Stored {
    fn publish_searches(&mut self, result: cestbon_persistence::Result<Vec<RecentSearch>>) {
        match result {
            Ok(searches) => {
                self.searches = searches.into();
                self.search_error = None;
            }
            Err(error) => self.search_error = Some(format!("无法保存最近搜索：{error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_domain::{Playlist, PlaylistId};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_path(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "cestbon-store-{label}-{}-{id}.sqlite",
            std::process::id()
        ))
    }

    async fn write_and_wait(store: &mut Store, command: Write) -> Stored {
        store.commands.send(command).await.expect("发送存储命令");
        tokio::time::timeout(Duration::from_secs(5), store.updates.changed())
            .await
            .expect("存储命令应及时发布结果")
            .expect("存储更新通道保持可用");
        store.updates.borrow_and_update().clone()
    }

    #[tokio::test]
    async fn clear_history_publishes_persists_and_accepts_new_playback() {
        let path = temp_path("clear-history");
        let track = Track::new(
            TrackId::new("local:history").expect("曲目标识有效"),
            "保留曲目",
        )
        .expect("曲目有效");
        let mut playlist = Playlist::new(
            PlaylistId::new("playlist:history").expect("歌单标识有效"),
            "保留歌单",
        )
        .expect("歌单有效");
        playlist.push(track.id().clone());
        let lyric_path = PathBuf::from("/music/history.lrc");
        {
            let mut database = Database::open(&path).expect("数据库创建成功");
            database
                .save_playlist_snapshot(&playlist, std::slice::from_ref(&track), true)
                .expect("保存歌单及展示元数据");
            database
                .set_lyric_file(track.id(), &lyric_path)
                .expect("保存手动歌词路径");
        }
        let (mut store, _) = Store::open(path.clone()).await.expect("打开存储任务");
        let played = write_and_wait(&mut store, Write::Played(track.id().clone())).await;
        assert_eq!(&*played.history, std::slice::from_ref(track.id()));

        let cleared = write_and_wait(&mut store, Write::ClearHistory).await;
        assert!(cleared.history.is_empty());
        assert_eq!(cleared.message, "已清空播放历史");
        assert_eq!(cleared.display, played.display);
        assert_eq!(cleared.lyrics, played.lyrics);
        store.close(None).await.expect("关闭存储任务");

        let (mut store, _) = Store::open(path.clone()).await.expect("重新打开存储任务");
        assert!(store.updates.borrow().history.is_empty());
        let played = write_and_wait(&mut store, Write::Played(track.id().clone())).await;
        assert_eq!(&*played.history, std::slice::from_ref(track.id()));
        let new_id = TrackId::new("local:new").expect("新曲标识有效");
        let played = write_and_wait(&mut store, Write::Played(new_id.clone())).await;
        assert_eq!(&*played.history, &[new_id.clone(), track.id().clone()]);
        store.close(None).await.expect("关闭存储任务");

        let database = Database::open_existing(&path).expect("读取持久化结果");
        assert_eq!(
            database.recent_tracks().expect("读取新播放历史"),
            vec![new_id, track.id().clone()]
        );
        assert_eq!(database.playlists().unwrap(), [playlist]);
        drop(database);
        fs::remove_file(path).expect("移除测试数据库");
    }

    #[tokio::test]
    async fn clear_history_failure_preserves_history_and_allows_retry() {
        let path = temp_path("clear-history-failure");
        let id = TrackId::new("local:history").expect("曲目标识有效");
        {
            let mut database = Database::open(&path).expect("数据库创建成功");
            database.remember_track(&id).expect("保存原历史");
        }
        let (mut store, _) = Store::open(path.clone()).await.expect("打开存储任务");
        assert_eq!(&*store.updates.borrow().history, std::slice::from_ref(&id));
        // 用同名目录阻止 SQLite 创建回滚日志，令真实数据库写入失败。
        let journal_path = path.with_extension("sqlite-journal");
        fs::create_dir(&journal_path).expect("设置日志写入失败条件");
        let failed = write_and_wait(&mut store, Write::ClearHistory).await;
        fs::remove_dir(journal_path).expect("恢复日志写入路径");
        assert_eq!(&*failed.history, std::slice::from_ref(&id));
        assert!(
            failed.message.starts_with("无法写入音乐库："),
            "应发布可见存储错误：{}",
            failed.message
        );
        {
            let database = Database::open_existing(&path).expect("重新读取数据库");
            assert_eq!(database.recent_tracks().expect("失败后保留原历史"), [id]);
        }

        let cleared = write_and_wait(&mut store, Write::ClearHistory).await;
        assert!(cleared.history.is_empty());
        assert_eq!(cleared.message, "已清空播放历史");
        store.close(None).await.expect("关闭存储任务");
        fs::remove_file(path).expect("移除测试数据库");
    }
}
