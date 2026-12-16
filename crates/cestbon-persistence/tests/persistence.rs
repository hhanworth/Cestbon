use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cestbon_domain::{Track, TrackId};
use cestbon_persistence::{Database, Error, LocalScanRecord, SCHEMA_VERSION, ScanStatus};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn track(identity: &str, title: &str) -> Track {
    Track::new(TrackId::new(identity).expect("valid track identity"), title).expect("valid track")
}

fn record(path: &str, identity: &str, title: &str, scanned_at: i64) -> LocalScanRecord {
    LocalScanRecord::new(path, ScanStatus::Present, scanned_at)
        .expect("valid scan record")
        .with_file_metadata(1_024, Some(900))
        .with_track(track(identity, title).with_metadata(
            Some("Artist".to_owned()),
            Some("Album".to_owned()),
            Some(Duration::from_secs(180)),
        ))
        .with_track_number(1)
}

fn temp_path(label: &str) -> PathBuf {
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "cestbon-persistence-{label}-{}-{id}.sqlite",
        std::process::id()
    ))
}

fn remove_if_present(path: &Path) {
    let _ = fs::remove_file(path);
}

#[test]
fn initializes_schema_and_foreign_keys() {
    let database = Database::open_in_memory().expect("database initializes");

    assert_eq!(
        database.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert!(
        database
            .foreign_keys_enabled()
            .expect("foreign keys enabled")
    );
    assert!(
        database
            .list_scan_records()
            .expect("empty query")
            .is_empty()
    );
}

#[test]
fn inserts_and_queries_a_local_scan_record() {
    let mut database = Database::open_in_memory().expect("database initializes");
    let original = record("music/../music/song.flac", "local:song", "Song", 123);

    database.save_scan_record(&original).expect("record saves");
    let loaded = database
        .find_scan_record("./music/song.flac")
        .expect("query succeeds")
        .expect("record exists");

    assert_eq!(loaded, original);
    assert_eq!(loaded.track().expect("track exists").title(), "Song");
}

#[test]
fn rejects_duplicate_normalized_paths() {
    let mut database = Database::open_in_memory().expect("database initializes");
    let first = record("music/song.flac", "local:first", "First", 100);
    let duplicate = record("music/./song.flac", "local:second", "Second", 101);

    database
        .save_scan_record(&first)
        .expect("first record saves");
    let error = database
        .save_scan_record(&duplicate)
        .expect_err("duplicate path must fail");

    assert!(matches!(error, Error::DuplicateMediaPath { .. }));
    assert_eq!(
        database.list_scan_records().expect("query succeeds"),
        vec![first]
    );
}

#[test]
fn refreshes_existing_scan_records_without_duplicate_rows() {
    let mut database = Database::open_in_memory().expect("database initializes");
    let first = record("music/song.flac", "local:song", "First", 100);
    let refreshed = record("music/./song.flac", "local:song", "Second", 200);

    database
        .upsert_scan_records(&[first])
        .expect("first record saves");
    database
        .upsert_scan_records(std::slice::from_ref(&refreshed))
        .expect("refresh succeeds");

    assert_eq!(
        database.list_scan_records().expect("query succeeds"),
        vec![refreshed]
    );
}

#[test]
fn marks_previous_records_missing_before_a_successful_rescan() {
    let mut database = Database::open_in_memory().expect("database initializes");
    let first = record("music/song.flac", "local:song", "Song", 100);
    database
        .upsert_scan_records(&[first])
        .expect("record saves");

    assert_eq!(
        database
            .mark_present_records_missing(200)
            .expect("records are marked missing"),
        1
    );
    let records = database.list_scan_records().expect("query succeeds");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status(), ScanStatus::Missing);
    assert!(records[0].track().is_none());
}

#[test]
fn rolls_back_the_entire_batch_after_a_duplicate() {
    let mut database = Database::open_in_memory().expect("database initializes");
    let first = record("music/first.flac", "local:first", "First", 100);
    let duplicate = record("music/first.flac", "local:duplicate", "Duplicate", 101);

    let error = database
        .save_scan_records(&[first, duplicate])
        .expect_err("batch must fail");

    assert!(matches!(error, Error::DuplicateMediaPath { .. }));
    assert!(
        database
            .list_scan_records()
            .expect("query succeeds")
            .is_empty()
    );
}

#[test]
fn reports_missing_and_corrupt_database_files_explicitly() {
    let missing = temp_path("missing");
    remove_if_present(&missing);
    assert!(matches!(
        Database::open_existing(&missing),
        Err(Error::LibraryMissing { .. })
    ));

    let corrupt = temp_path("corrupt");
    remove_if_present(&corrupt);
    fs::write(&corrupt, b"this is not a sqlite database").expect("write corrupt fixture");
    assert!(matches!(
        Database::open(&corrupt),
        Err(Error::DatabaseCorrupt { .. })
    ));
    remove_if_present(&corrupt);
}

#[test]
fn upgrades_schema_version_one_database_with_playlist_tables() {
    let path = temp_path("migration");
    remove_if_present(&path);
    {
        let connection = rusqlite::Connection::open(&path).expect("legacy database");
        connection
            .execute_batch(
                "CREATE TABLE schema_migration (version INTEGER PRIMARY KEY);
                 CREATE TABLE media_file (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                   file_size_bytes INTEGER, modified_at_unix_seconds INTEGER,
                   scanned_at_unix_seconds INTEGER NOT NULL, scan_status TEXT NOT NULL);
                 CREATE TABLE track (id INTEGER PRIMARY KEY, media_file_id INTEGER NOT NULL UNIQUE,
                   identity TEXT NOT NULL UNIQUE, title TEXT NOT NULL, artist TEXT, album TEXT,
                   duration_ms INTEGER, track_number INTEGER);
                 PRAGMA user_version = 1;",
            )
            .expect("legacy schema");
    }
    let database = Database::open(&path).expect("migration succeeds");
    assert_eq!(
        database.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    database
        .find_playlist(&cestbon_domain::PlaylistId::new("playlist:missing").expect("id"))
        .expect("playlist table exists");
    remove_if_present(&path);
}

#[test]
fn saves_and_loads_playlist_order() {
    use cestbon_domain::{Playlist, PlaylistId, TrackId};
    let mut database = Database::open_in_memory().expect("database initializes");
    let mut playlist = Playlist::new(
        PlaylistId::new("playlist:favorites").expect("id"),
        "Favorites",
    )
    .expect("playlist");
    playlist.push(TrackId::new("local:second").expect("track"));
    playlist.push(TrackId::new("local:first").expect("track"));
    database.save_playlist(&playlist).expect("playlist saves");
    let loaded = database
        .find_playlist(playlist.id())
        .expect("query")
        .expect("playlist exists");
    assert_eq!(loaded.items()[0].track_id().as_str(), "local:second");
    assert_eq!(loaded.items()[1].track_id().as_str(), "local:first");
}

#[test]
fn failed_replacement_does_not_mark_the_existing_library_missing() {
    let mut db = Database::open_in_memory().unwrap();
    let original = record("/library/a.wav", "local:a", "A", 1);
    db.replace_scan(std::slice::from_ref(&original), 1).unwrap();
    assert!(
        db.replace_scan(
            &[
                record("/library/b.wav", "local:b", "B", 2),
                record("/library/c.wav", "local:b", "C", 2)
            ],
            2
        )
        .is_err()
    );
    let rows = db.list_scan_records().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status(), ScanStatus::Present);
    assert_eq!(rows[0].track().unwrap().title(), "A");
    db.replace_scan(&[], 3).unwrap();
    assert_eq!(
        db.list_scan_records().unwrap()[0].status(),
        ScanStatus::Missing
    );
}

#[test]
fn complete_scan_updates_only_changed_tracks_and_preserves_row_identity() {
    let path = temp_path("incremental-scan");
    let mut database = Database::open(&path).unwrap();
    let unchanged = record("/library/a.wav", "local:a", "A", 1);
    let changed = record("/library/b.wav", "local:b", "B", 1);
    let removed = record("/library/c.wav", "local:c", "C", 1);
    database
        .replace_scan(&[unchanged, changed, removed], 1)
        .unwrap();
    let observer = rusqlite::Connection::open(&path).unwrap();
    observer
        .execute_batch(
            "CREATE TABLE edits (kind TEXT, identity TEXT);
         CREATE TRIGGER record_track_update AFTER UPDATE ON track BEGIN
             INSERT INTO edits VALUES ('update', NEW.identity);
         END;
         CREATE TRIGGER record_track_insert AFTER INSERT ON track BEGIN
             INSERT INTO edits VALUES ('insert', NEW.identity);
         END;
         CREATE TRIGGER record_track_delete AFTER DELETE ON track BEGIN
             INSERT INTO edits VALUES ('delete', OLD.identity);
         END;",
        )
        .unwrap();
    let original_id: i64 = observer
        .query_row(
            "SELECT id FROM track WHERE identity = 'local:b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    database
        .replace_scan(
            &[
                record("/library/a.wav", "local:a", "A", 2),
                record("/library/b.wav", "local:b", "Updated", 2),
            ],
            2,
        )
        .unwrap();
    let edits = observer
        .prepare("SELECT kind, identity FROM edits ORDER BY kind")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        edits,
        vec![
            ("delete".into(), "local:c".into()),
            ("update".into(), "local:b".into())
        ]
    );
    let updated_id: i64 = observer
        .query_row(
            "SELECT id FROM track WHERE identity = 'local:b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(original_id, updated_id);
    let rows = database.list_scan_records().unwrap();
    assert_eq!(rows[0].scanned_at_unix_seconds(), 2);
    assert_eq!(rows[0].status(), ScanStatus::Present);
    assert_eq!(rows[1].track().unwrap().title(), "Updated");
    assert_eq!(rows[2].status(), ScanStatus::Missing);
    drop(observer);
    drop(database);
    remove_if_present(&path);
}
#[test]
fn v2_playlist_survives_session_migration_and_recents_are_bounded() {
    use cestbon_domain::{Playlist, PlaylistId};
    let path = temp_path("listening");
    let mut db = Database::open(&path).unwrap();
    let p = Playlist::new(PlaylistId::new("playlist:mix").unwrap(), "Mix").unwrap();
    db.save_playlist(&p).unwrap();
    drop(db);
    {
        let v2 = rusqlite::Connection::open(&path).unwrap();
        v2.execute_batch("DROP TABLE recent_search;DROP TABLE saved_track;DROP TABLE lyric_override;DROP TABLE session_item;DROP TABLE listening_session;DROP TABLE recent_track;DELETE FROM schema_migration WHERE version>=3; PRAGMA user_version=2").unwrap();
    }
    let mut db = Database::open(&path).unwrap();
    assert_eq!(db.playlists().unwrap(), [p]);
    assert_eq!(db.load_queue().unwrap(), None);
    for i in 0..102 {
        db.remember_track(&TrackId::new(format!("local:{i}")).unwrap())
            .unwrap();
    }
    db.remember_track(&TrackId::new("local:22").unwrap())
        .unwrap();
    let ids = db.recent_tracks().unwrap();
    assert_eq!(ids.len(), 100);
    assert_eq!(ids[0].as_str(), "local:22");
    assert_eq!(ids[1].as_str(), "local:101");
    drop(db);
    remove_if_present(&path);
}

#[test]
fn imported_order_survives_reopen_and_metadata_refresh() {
    let path = temp_path("import-order");
    let first = record("music/z.wav", "local:z", "First", 100);
    let second = record("music/a.wav", "local:a", "Second", 100);
    let mut database = Database::open(&path).unwrap();
    database
        .upsert_scan_records(&[first.clone(), second.clone()])
        .unwrap();
    assert_eq!(
        database.list_imported_records().unwrap(),
        vec![second.clone(), first.clone()]
    );
    let updated = record("music/z.wav", "local:z", "Updated", 200);
    database
        .upsert_scan_records(std::slice::from_ref(&updated))
        .unwrap();
    drop(database);
    let database = Database::open(&path).unwrap();
    assert_eq!(
        database.list_imported_records().unwrap(),
        vec![second, updated]
    );
    drop(database);
    remove_if_present(&path);
}

#[test]
fn clearing_recent_tracks_survives_reopen_and_preserves_other_data() {
    use cestbon_domain::{Playlist, PlaylistId, RepeatMode};
    use cestbon_persistence::SavedQueue;

    let path = temp_path("clear-history");
    let local = record("music/history.flac", "local:history", "本地曲目", 123);
    let local_track = local.track().expect("本地记录包含曲目").clone();
    let history_track = track("apple:history-only", "历史展示曲目").with_metadata(
        Some("历史艺人".into()),
        Some("历史专辑".into()),
        Some(Duration::from_secs(240)),
    );
    let mut playlist = Playlist::new(
        PlaylistId::new("playlist:history").expect("歌单标识有效"),
        "保留歌单",
    )
    .expect("歌单有效");
    playlist.push(local_track.id().clone());
    playlist.push(local_track.id().clone());
    let queue = SavedQueue {
        tracks: vec![local_track.id().clone(), local_track.id().clone()],
        display: vec![history_track.clone(), local_track.clone()],
        selected: Some(1),
        repeat: RepeatMode::All,
    };
    let lyric_path = Path::new("/music/history.lrc");
    let mut database = Database::open(&path).expect("数据库创建成功");
    database.save_scan_record(&local).expect("保存本地曲目");
    database.save_playlist(&playlist).expect("保存歌单");
    database
        .set_lyric_file(local_track.id(), lyric_path)
        .expect("保存手动歌词路径");
    database
        .remember_track(local_track.id())
        .expect("记录本地播放历史");
    database
        .remember_track(history_track.id())
        .expect("记录其他来源的播放历史");
    database.save_queue(&queue).expect("保存队列及展示元数据");
    assert_eq!(
        database.recent_tracks().expect("读取清空前的历史"),
        vec![history_track.id().clone(), local_track.id().clone()]
    );

    database.clear_recent_tracks().expect("清空播放历史");
    assert!(
        database
            .recent_tracks()
            .expect("读取清空后的历史")
            .is_empty()
    );
    drop(database);

    let database = Database::open_existing(&path).expect("重新打开数据库");
    assert!(database.recent_tracks().expect("重开后读取历史").is_empty());
    assert_eq!(database.list_scan_records().expect("读取本地曲目"), [local]);
    assert_eq!(database.playlists().expect("读取保留的歌单"), [playlist]);
    assert_eq!(
        database.saved_tracks().expect("读取保留的展示元数据"),
        queue.display
    );
    assert_eq!(database.load_queue().expect("读取保留的队列"), Some(queue));
    assert_eq!(
        database.lyric_files().expect("读取手动歌词路径"),
        [(local_track.id().clone(), lyric_path.to_path_buf())].into()
    );
    drop(database);
    remove_if_present(&path);
}

#[test]
fn playback_after_clearing_starts_a_new_persistent_history() {
    let path = temp_path("history-after-clear");
    let first = TrackId::new("local:first").expect("首曲标识有效");
    let second = TrackId::new("local:second").expect("旧曲标识有效");
    let new_track = TrackId::new("local:new").expect("新曲标识有效");
    let mut database = Database::open(&path).expect("数据库创建成功");
    database.remember_track(&first).expect("记录首曲");
    database.remember_track(&second).expect("记录旧曲");
    database.clear_recent_tracks().expect("清空历史");
    database.clear_recent_tracks().expect("空历史可以重复清空");
    database.remember_track(&first).expect("旧曲可重新记入历史");
    database.remember_track(&new_track).expect("新曲可记入历史");
    database.remember_track(&first).expect("再次播放更新排序");
    assert_eq!(
        database.recent_tracks().expect("读取新历史"),
        vec![first.clone(), new_track.clone()]
    );
    drop(database);

    let database = Database::open_existing(&path).expect("重新打开数据库");
    assert_eq!(
        database.recent_tracks().expect("读取持久化的新历史"),
        vec![first, new_track]
    );
    drop(database);
    remove_if_present(&path);
}
