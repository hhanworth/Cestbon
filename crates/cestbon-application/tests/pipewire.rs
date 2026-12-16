//! Explicit device integration test. Uses only generated silent PCM.
use cestbon_application::{
    ApplicationRuntime, ApplicationService, ApplicationSnapshot, LocalCommand as C,
};
use cestbon_domain::PlaybackState as S;
mod support;
use std::{fs, time::Duration};
use support::silence;
use tokio::{runtime::Handle, time::timeout};
async fn wait(
    s: &ApplicationService,
    p: impl Fn(&ApplicationSnapshot) -> bool,
) -> ApplicationSnapshot {
    let mut rx = s.subscribe();
    let snap = timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.playback == S::Error || p(s)),
    )
    .await
    .expect("state deadline")
    .unwrap()
    .clone();
    assert_ne!(snap.playback, S::Error, "{:?}", snap.playback_error);
    snap
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running PipeWire sink"]
async fn full_file_clock_paused_seek_and_automatic_advance() {
    let dir = std::env::temp_dir().join(format!("cestbon-clock-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.lrc"), "[00:00]First line\n[00:07]Last line").unwrap();
    let rt = ApplicationRuntime::with_database(
        &Handle::current(),
        ApplicationSnapshot::default(),
        Some(dir.join("library.sqlite")),
    );
    let s = rt.service();
    s.dispatch(C::Library {
        tracks: vec![
            silence(&dir.join("a.wav"), 8),
            silence(&dir.join("b.wav"), 1),
        ],
        issues: 0,
    })
    .await
    .unwrap();
    let queue = s.current_snapshot().queue;
    s.dispatch(C::Visualization(true)).await.unwrap();
    s.dispatch(C::Play).await.unwrap();
    let hidden = wait(&s, |s| s.playback_position_us > 250_000).await;
    assert!(hidden.spectrum.is_empty() && hidden.levels.is_none());
    s.dispatch(C::ObserveVisualization(true)).await.unwrap();
    let playing = wait(&s, |s| s.playback_position_us > 4_250_000).await;
    assert_eq!(playing.levels, Some(Default::default()));
    s.dispatch(C::ReducedMotion(true)).await.unwrap();
    let static_meter = wait(&s, |s| s.levels.is_some() && s.spectrum.is_empty()).await;
    assert!(static_meter.reduced_motion);
    s.dispatch(C::ObserveVisualization(false)).await.unwrap();
    assert!(s.current_snapshot().levels.is_none());
    assert_eq!(playing.lyric_line, Some(0));
    assert!(!playing.spectrum.is_empty());
    assert_eq!(playing.recent.len(), 1);
    s.dispatch(C::Pause).await.unwrap();
    s.dispatch(C::SeekTo(queue[0].id, 7_250_000)).await.unwrap();
    let paused = wait(&s, |s| s.playback == S::Paused).await;
    assert_eq!(paused.lyric_line, Some(1));
    assert_eq!(paused.current_track_duration_us, Some(8_000_000));
    assert_eq!(paused.playback_position_us, 7_250_000);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        s.current_snapshot().playback_position_us,
        paused.playback_position_us
    );
    let id = queue[0].track.id().clone();
    let manual = dir.join("chosen.lrc");
    fs::write(&manual, "[00:00]<00:00>逐<00:01>词\n").unwrap();
    s.dispatch(C::ChooseLyrics(id.clone(), Some(manual)))
        .await
        .unwrap();
    wait(&s, |s| s.lyrics_override && s.lyric_line == Some(0)).await;
    s.dispatch(C::ChooseLyrics(id, None)).await.unwrap();
    wait(&s, |s| !s.lyrics_override && s.lyric_line == Some(1)).await;
    s.dispatch(C::Play).await.unwrap();
    wait(&s, |s| {
        s.current.as_ref().is_some_and(|e| e.id == queue[1].id) && s.playback == S::Playing
    })
    .await;
    let ended = wait(&s, |s| s.playback == S::Ended).await;
    assert!(ended.lyrics.is_none());
    assert_eq!(ended.recent.len(), 2);
    rt.shutdown().await.unwrap();
    fs::remove_dir_all(dir).unwrap();
}
