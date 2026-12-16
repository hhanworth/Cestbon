//! 在独立 D-Bus 和 PipeWire 空输出中验证文件打开、播放与持久化。
use super::*;
use cestbon_application::{ApplicationRuntime, ApplicationSnapshot, OutputSnapshot};
use cestbon_domain::PlaybackState;
use std::{
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

struct Processes(Vec<Child>);
impl Drop for Processes {
    fn drop(&mut self) {
        for child in self.0.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn write_silence(path: &Path, seconds: u32) {
    let bytes = 16_000 * seconds;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(8_000u32.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.resize(44 + bytes as usize, 0);
    fs::write(path, wav).unwrap();
}

async fn when(
    service: &ApplicationService,
    predicate: impl Fn(&ApplicationSnapshot) -> bool,
) -> ApplicationSnapshot {
    let mut state = service.subscribe();
    let snapshot = timeout(
        Duration::from_secs(8),
        state.wait_for(|snapshot| snapshot.playback == PlaybackState::Error || predicate(snapshot)),
    )
    .await
    .expect("播放状态更新超时")
    .unwrap()
    .clone();
    assert_ne!(
        snapshot.playback,
        PlaybackState::Error,
        "{:?}",
        snapshot.playback_error
    );
    snapshot
}

// 测量接管时已实际消耗的帧，顺序切歌或只做缓存预热不会通过这个断言。
async fn exercise_mix(root: &Path, initial: ApplicationSnapshot) {
    let mut tracks = Vec::new();
    for (name, phase) in [("pulse1", 0), ("pulse2", 1200)] {
        let path = root.join(format!("{name}.wav"));
        write_silence(&path, 9);
        let mut data = fs::read(&path).unwrap();
        for (i, sample) in data[44..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            if (i + phase) % 4000 < 240 {
                let v: i16 = if i % 18 < 9 { 8000 } else { -8000 };
                sample.copy_from_slice(&v.to_le_bytes());
            }
        }
        fs::write(&path, data).unwrap();
        let id = cestbon_domain::TrackId::new(format!("local:{}", path.display())).unwrap();
        tracks.push(Track::new(id, name).unwrap().with_metadata(
            None,
            None,
            Some(Duration::from_secs(9)),
        ));
    }
    let second = tracks[1].id().clone();
    let runtime = ApplicationRuntime::with_database(&Handle::current(), initial, None);
    let service = runtime.service();
    service.dispatch(LocalCommand::ToggleAutoMix).await.unwrap();
    service
        .dispatch(LocalCommand::PlayTracks { tracks, first: 0 })
        .await
        .unwrap();
    let mut states = service.subscribe();
    let next = timeout(
        Duration::from_secs(14),
        states.wait_for(|s| {
            s.playback == PlaybackState::Error
                || (s.playback == PlaybackState::Playing
                    && s.current.as_ref().is_some_and(|e| e.track.id() == &second))
        }),
    )
    .await
    .expect("过渡超时")
    .unwrap()
    .clone();
    assert_eq!(
        next.playback,
        PlaybackState::Playing,
        "{:?}",
        next.playback_error
    );
    assert!(
        next.playback_position_us > 1_000_000,
        "未发生同步叠加，接管时间 {} us",
        next.playback_position_us
    );
    runtime.shutdown().await.unwrap();
}

async fn exercise(root: &Path) {
    let mut processes = Processes(vec![
        Command::new("pipewire")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ]);
    timeout(Duration::from_secs(4), async {
        while !root.join("runtime/pipewire-0").exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    processes.0.push(
        Command::new("wireplumber")
            .args(["-p", "policy"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let first = root.join("第一首 #1.wav");
    let second = root.join("第二首.wav");
    write_silence(&first, 2);
    write_silence(&second, 1);
    let second_uri = url::Url::from_file_path(&second).unwrap();
    let files =
        parse_paths(&[first.to_string_lossy().into_owned(), second_uri.to_string()]).unwrap();
    let (opener, mut requests) = FileOpener::channel();
    let instance = crate::desktop::open_instance(opener, &files, None)
        .await
        .unwrap();
    assert!(matches!(
        instance,
        crate::desktop::Instance::Primary(Some(_))
    ));
    let database = root.join("library.sqlite");
    let outcome = import_and_persist(&requests.recv().await.unwrap(), Some(&database)).unwrap();
    assert!(outcome.storage_error.is_none());
    assert_eq!(outcome.issue_count, 0);
    let initial = ApplicationSnapshot {
        output: OutputSnapshot {
            preferred: Some("pipewire:cestbon-import".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let application = ApplicationRuntime::with_database(
        &Handle::current(),
        initial.clone(),
        Some(database.clone()),
    );
    let service = application.service();
    service
        .dispatch(LocalCommand::Library {
            tracks: vec![],
            issues: 0,
        })
        .await
        .unwrap();
    service
        .dispatch(LocalCommand::Library {
            tracks: load_library(Some(&database)).unwrap(),
            issues: 0,
        })
        .await
        .unwrap();
    play_imported(&service, outcome.tracks).await.unwrap();
    let playing = when(&service, |state| state.playback_position_us > 250_000).await;
    assert_eq!(playing.queue.len(), 2);
    assert_eq!(playing.library_count, 2);
    assert_eq!(
        playing.current.as_ref().unwrap().track.id().as_str(),
        format!("local:{}", first.display())
    );
    when(&service, |state| {
        state
            .current
            .as_ref()
            .is_some_and(|entry| entry.track.id().as_str() == format!("local:{}", second.display()))
            && state.playback_position_us > 100_000
    })
    .await;
    when(&service, |state| state.playback == PlaybackState::Ended).await;
    application.shutdown().await.unwrap();
    exercise_mix(root, initial.clone()).await;
    let restored =
        ApplicationRuntime::with_database(&Handle::current(), initial, Some(database.clone()));
    let service = restored.service();
    service
        .dispatch(LocalCommand::Library {
            tracks: load_library(Some(&database)).unwrap(),
            issues: 0,
        })
        .await
        .unwrap();
    let snapshot = service.current_snapshot();
    assert_eq!(snapshot.library_count, 2);
    assert_eq!(snapshot.queue.len(), 2);
    assert_eq!(snapshot.playback, PlaybackState::Idle);
    assert_eq!(
        snapshot.current.as_ref().unwrap().track.id().as_str(),
        format!("local:{}", second.display())
    );
    assert!(first.is_file() && second.is_file());
    restored.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "启动独立 D-Bus、PipeWire 和 WirePlumber，验证两个自有静音文件"]
async fn imported_files_play_and_restore() {
    if let Some(root) = std::env::var_os("CESTBON_IMPORT_FIXTURE") {
        let root = Path::new(&root);
        assert_eq!(
            std::env::var_os("PIPEWIRE_RUNTIME_DIR").unwrap(),
            root.join("runtime")
        );
        exercise(root).await;
        return;
    }
    let root = std::env::temp_dir().join(format!("cestbon-import-playback-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let runtime = root.join("runtime");
    fs::create_dir(&runtime).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let config = root.join("config/pipewire/pipewire.conf.d");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("90-cestbon-import.conf"), r#"context.objects = [ { factory = adapter args = { factory.name = support.null-audio-sink node.name = cestbon-import node.description = ImportFixture media.class = Audio/Sink audio.position = [ FL FR ] } } ]"#).unwrap();
    let status = Command::new("dbus-run-session")
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "local_io::playback_tests::imported_files_play_and_restore",
            "--nocapture",
        ])
        .env("CESTBON_IMPORT_FIXTURE", &root)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("PIPEWIRE_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("GIO_USE_VFS", "local")
        .env_remove("PIPEWIRE_REMOTE")
        .env_remove("PIPEWIRE_CONFIG_DIR")
        .env_remove("PIPEWIRE_CONFIG_NAME")
        .status()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(status.success());
}
