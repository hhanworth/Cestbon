//! 临时目录、合成音频和独立数据库验证目录导入，不读取个人曲库。
use super::*;
use cestbon_application::{ApplicationRuntime, ApplicationSnapshot, LibraryScanState};
use cestbon_domain::{PlaybackState, TrackId};
use std::{sync::atomic::AtomicU64, time::Duration};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "cestbon-directory-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn music(&self) -> PathBuf {
        let root = self.0.join("音乐 #1");
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn database(&self) -> PathBuf {
        self.0.join("library.sqlite")
    }

    fn audio(&self, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../crates/cestbon-audio/tests/fixtures/stereo-24.m4a"),
            path,
        )
        .unwrap();
    }

    fn scan(&self, root: &Path, previous: &[Track]) -> Result<DirectoryOutcome, String> {
        scan_directory_and_persist(
            root,
            Some(&self.database()),
            previous,
            &mut ScanCache::default(),
            &AtomicBool::new(false),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn folder_scan_and_rescan_preserve_outside_imports_and_original_files() {
    let fixture = Fixture::new();
    let root = fixture.music();
    let first = root.join("第一首.m4a");
    let nested = root.join("专辑/第二首.m4a");
    let outside = fixture.0.join("音乐 #10/目录外.m4a");
    for path in [&first, &nested, &outside] {
        fixture.audio(path);
    }
    fs::write(root.join("说明.txt"), "不是音频").unwrap();
    let old = import_and_persist(std::slice::from_ref(&outside), Some(&fixture.database()))
        .unwrap()
        .tracks;
    let outcome = fixture.scan(&root, &old).unwrap();
    assert!(outcome.warning.is_none());
    assert_eq!(outcome.issue_count, 0);
    assert_eq!(outcome.library.len(), 3);
    assert_eq!(
        load_library(Some(&fixture.database())).unwrap(),
        outcome.library
    );
    assert_eq!(
        fixture.scan(&root, &outcome.library).unwrap().library,
        outcome.library
    );

    fs::remove_file(&first).unwrap();
    let added = root.join("第三首.m4a");
    fixture.audio(&added);
    let refreshed = fixture.scan(&root, &outcome.library).unwrap();
    assert_eq!(refreshed.library.len(), 3);
    assert_eq!(
        load_library(Some(&fixture.database())).unwrap(),
        refreshed.library
    );
    let db = Database::open(fixture.database()).unwrap();
    assert_eq!(
        db.find_scan_record(&first).unwrap().unwrap().status(),
        ScanStatus::Missing
    );
    assert_eq!(
        db.find_scan_record(&outside).unwrap().unwrap().status(),
        ScanStatus::Present
    );
    assert_eq!(fs::read(&outside).unwrap(), fs::read(&nested).unwrap());
    assert_eq!(fs::read(&added).unwrap(), fs::read(&nested).unwrap());

    fs::remove_file(&nested).unwrap();
    fs::remove_file(&added).unwrap();
    let empty = fixture.scan(&root, &refreshed.library).unwrap();
    assert_eq!(empty.library, old);
    assert_eq!(load_library(Some(&fixture.database())).unwrap(), old);

    fixture.audio(&first);
    fixture.audio(&nested);
    let returned = fixture.scan(&root, &empty.library).unwrap();
    assert_eq!(returned.library, outcome.library);
    assert_eq!(
        load_library(Some(&fixture.database())).unwrap(),
        returned.library
    );
}

#[test]
fn missing_invalid_and_cancelled_folders_leave_stored_library_intact() {
    let fixture = Fixture::new();
    let root = fixture.music();
    let path = root.join("保留.m4a");
    fixture.audio(&path);
    let original = fixture.scan(&root, &[]).unwrap().library;
    assert!(fixture.scan(&fixture.0.join("不存在"), &original).is_err());
    assert!(fixture.scan(&path, &original).is_err());
    let result = scan_directory_and_persist(
        &root,
        Some(&fixture.database()),
        &original,
        &mut ScanCache::default(),
        &AtomicBool::new(true),
    );
    assert!(result.is_err());
    assert_eq!(load_library(Some(&fixture.database())).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn unreadable_subdirectory_does_not_remove_previous_tracks() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let root = fixture.music();
    let nested = root.join("子目录");
    fixture.audio(&nested.join("保留.m4a"));
    let original = fixture.scan(&root, &[]).unwrap().library;
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o000)).unwrap();
    let cannot_read = fs::read_dir(&nested).is_err();
    let result = fixture.scan(&root, &original);
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();
    if cannot_read {
        assert!(result.err().unwrap().contains("目录读取不完整"));
        assert_eq!(load_library(Some(&fixture.database())).unwrap(), original);
    }
}

#[test]
fn tag_and_storage_errors_keep_discovered_tracks_with_visible_warnings() {
    let fixture = Fixture::new();
    let root = fixture.music();
    fs::write(root.join("无标签.wav"), b"invalid audio").unwrap();
    fs::write(fixture.database(), b"invalid database").unwrap();
    let outcome = fixture.scan(&root, &[]).unwrap();
    assert_eq!(outcome.library.len(), 1);
    assert_eq!(outcome.library[0].title(), "无标签");
    assert_eq!(outcome.issue_count, 1);
    let warning = outcome.warning.unwrap();
    assert!(warning.contains("音频资料未保存"));
    assert!(warning.contains("读取标签"));
}

async fn wait_for(
    service: &ApplicationService,
    predicate: impl Fn(&ApplicationSnapshot) -> bool,
) -> ApplicationSnapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        service
            .subscribe()
            .wait_for(predicate)
            .await
            .unwrap()
            .clone()
    })
    .await
    .expect("资料库更新超时")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directory_worker_updates_library_rescans_and_saves_settings_on_shutdown() {
    let fixture = Fixture::new();
    let root = fixture.music();
    let path = root.join("歌曲.m4a");
    fixture.audio(&path);
    let outside = fixture.0.join("目录外.m4a");
    fixture.audio(&outside);
    import_and_persist(std::slice::from_ref(&outside), Some(&fixture.database())).unwrap();
    let application = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = application.service();
    let cloud = Track::new(TrackId::new("apple-music:fixture").unwrap(), "云端样例").unwrap();
    service
        .dispatch(LocalCommand::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![cloud.clone()],
        })
        .await
        .unwrap();
    let (files, requests) = FileOpener::channel();
    let config_path = fixture.0.join("config.toml");
    let io = LocalIo::start_with_config_path(
        &Handle::current(),
        AppConfig {
            output_device: Some("fixture-output".into()),
            ..AppConfig::default()
        },
        service.clone(),
        slint::Weak::default(),
        Some(fixture.database()),
        requests,
        Some(config_path.clone()),
    );
    let initial = wait_for(&service, |s| s.library_count == 2).await;
    let current = initial.current.clone();
    io.settings
        .send(Preference::Transparency(true))
        .await
        .unwrap();
    io.library
        .send(LibraryRequest::Directory(root.clone()))
        .await
        .unwrap();
    let scanned = wait_for(&service, |s| s.library_count == 3).await;
    assert_eq!(scanned.library_scan, LibraryScanState::Ready);
    assert_eq!(scanned.playback, PlaybackState::Idle);
    assert_eq!(scanned.current, current);
    assert_eq!(scanned.queue, initial.queue);
    assert!(scanned.tracks.contains(&cloud));

    fs::remove_file(&path).unwrap();
    io.library.send(LibraryRequest::Rescan).await.unwrap();
    let rescanned = wait_for(&service, |s| s.library_count == 2).await;
    assert_eq!(rescanned.library_scan, LibraryScanState::Ready);
    assert_eq!(rescanned.current, current);
    io.settings
        .send(Preference::StreamingQuality(
            StreamingQuality::HiResLossless,
        ))
        .await
        .unwrap();
    wait_for(&service, |s| {
        s.streaming_quality == StreamingQuality::HiResLossless
    })
    .await;
    io.settings
        .send(Preference::LightTheme(false))
        .await
        .unwrap();
    io.shutdown().await.unwrap();
    drop(files);
    let saved = AppConfig::load_from_path(&config_path).unwrap();
    assert_eq!(saved.library_path, Some(root.clone()));
    assert!(saved.reduced_transparency);
    assert!(!saved.light_theme);
    assert_eq!(saved.output_device.as_deref(), Some("fixture-output"));
    assert_eq!(saved.streaming_quality, StreamingQuality::HiResLossless);

    fixture.audio(&path);
    let (_files, requests) = FileOpener::channel();
    let restarted = LocalIo::start_with_config_path(
        &Handle::current(),
        saved,
        service.clone(),
        slint::Weak::default(),
        Some(fixture.database()),
        requests,
        Some(config_path),
    );
    restarted
        .library
        .send(LibraryRequest::Rescan)
        .await
        .unwrap();
    wait_for(&service, |s| s.library_count == 3).await;
    restarted.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_scan_is_visible_and_keeps_the_last_successful_directory() {
    let fixture = Fixture::new();
    let root = fixture.music();
    fixture.audio(&root.join("保留.m4a"));
    let application = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = application.service();
    let (_files, requests) = FileOpener::channel();
    let config_path = fixture.0.join("config.toml");
    let io = LocalIo::start_with_config_path(
        &Handle::current(),
        AppConfig::default(),
        service.clone(),
        slint::Weak::default(),
        Some(fixture.database()),
        requests,
        Some(config_path.clone()),
    );
    io.library.send(LibraryRequest::Rescan).await.unwrap();
    let missing = wait_for(&service, |s| s.library_scan == LibraryScanState::Failed).await;
    assert!(missing.scan_error.unwrap().contains("先选择音乐目录"));
    io.library
        .send(LibraryRequest::Directory(root.clone()))
        .await
        .unwrap();
    wait_for(&service, |s| {
        s.library_scan == LibraryScanState::Ready && s.library_count == 1
    })
    .await;
    io.library
        .send(LibraryRequest::Directory(fixture.0.join("不存在")))
        .await
        .unwrap();
    let failed = wait_for(&service, |s| s.library_scan == LibraryScanState::Failed).await;
    assert_eq!(failed.library_count, 1);
    assert!(failed.scan_error.unwrap().contains("无法扫描音乐目录"));
    fixture.audio(&root.join("新增.m4a"));
    io.library.send(LibraryRequest::Rescan).await.unwrap();
    wait_for(&service, |s| s.library_count == 2).await;
    io.shutdown().await.unwrap();
    assert_eq!(
        AppConfig::load_from_path(&config_path)
            .unwrap()
            .library_path,
        Some(root)
    );
    application.shutdown().await.unwrap();
}
