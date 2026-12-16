use super::*;

struct WaitingSource;
impl PlaybackProvider for WaitingSource {
    fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
        Box::pin(std::future::pending())
    }
}

fn player() -> Player {
    let mut player = Player::new(ApplicationSnapshot::default());
    player.provider = Some(Arc::new(WaitingSource));
    let tracks = (1..=3)
        .map(|index| {
            Track::new(
                TrackId::new(format!("fixture:{index}")).unwrap(),
                "测试曲目",
            )
            .unwrap()
            .with_metadata(None, None, Some(Duration::from_secs(60)))
        })
        .collect();
    let _ = player.apply(LocalCommand::QueueTracks {
        tracks,
        next: false,
    });
    player.refresh();
    player
}

#[tokio::test]
async fn loading_accepts_repeated_seek_and_keeps_pause_intent() {
    let mut player = player();
    let id = player.snapshot.current.as_ref().unwrap().id;
    let _ = player.apply(LocalCommand::Play);
    player.refresh();
    assert!(player.snapshot.can_seek());
    let _ = player.apply(LocalCommand::Pause);
    let _ = player.apply(LocalCommand::SeekTo(id, 15_000_000));
    player.refresh();
    let obsolete = player.load.as_ref().unwrap().abort_handle();
    assert_eq!(player.snapshot.playback_position_us, 15_000_000);
    assert!(player.start_paused);
    assert!(player.snapshot.can_seek());
    let _ = player.apply(LocalCommand::SeekBy(7_000_000));
    player.refresh();
    assert_eq!(player.snapshot.playback_position_us, 22_000_000);
    assert!(player.start_paused);
    tokio::task::yield_now().await;
    assert!(obsolete.is_finished());
    let _ = player.apply(LocalCommand::SeekTo(QueueEntryId(id.0 + 1), 40_000_000));
    assert_eq!(player.snapshot.playback_position_us, 22_000_000);
    player.snapshot.live_stream = true;
    let _ = player.apply(LocalCommand::SeekTo(id, 50_000_000));
    assert_eq!(player.snapshot.playback_position_us, 22_000_000);
}

#[tokio::test]
async fn manual_navigation_leaves_single_repeat_but_natural_advance_repeats() {
    let mut player = player();
    let _ = player.apply(LocalCommand::Repeat(RepeatMode::One));
    player.refresh();
    assert!(!player.snapshot.can_previous);
    assert!(player.snapshot.can_next);
    let _ = player.apply(LocalCommand::Next);
    player.refresh();
    assert_eq!(player.playback.queue().current_index(), Some(1));
    assert!(player.snapshot.can_previous && player.snapshot.can_next);
    let _ = player.apply(LocalCommand::Next);
    player.refresh();
    assert_eq!(player.playback.queue().current_index(), Some(2));
    assert!(!player.snapshot.can_next);
    let _ = player.apply(LocalCommand::Previous);
    player.refresh();
    assert_eq!(player.playback.queue().current_index(), Some(1));
    player.playback.advance();
    assert_eq!(player.playback.queue().current_index(), Some(1));
}

#[tokio::test]
async fn pending_navigation_updates_buttons_and_removal_cancels_preparation() {
    let mut player = player();
    let target = player.playback.queue().items()[2].clone();
    player.snapshot.playback_error = Some("上一首准备失败".into());
    player.prepare(target.clone(), Loading::Handoff(target.id), 0);
    player.refresh();
    assert!(player.snapshot.playback_error.is_none());
    assert!(!player.snapshot.can_next);
    assert!(player.snapshot.can_previous);
    let obsolete = player.load.as_ref().unwrap().abort_handle();
    let _ = player.apply(LocalCommand::Remove(target.id));
    player.refresh();
    assert!(player.loading.is_none());
    assert!(player.load.is_none());
    assert!(player.snapshot.can_next);
    assert!(!player.snapshot.can_previous);
    tokio::task::yield_now().await;
    assert!(obsolete.is_finished());
}

#[tokio::test]
async fn streaming_quality_is_captured_by_each_new_preparation_without_restarting_pending_audio() {
    struct CapturingSource(mpsc::UnboundedSender<PlaybackRequest>);
    impl PlaybackProvider for CapturingSource {
        fn open(&self, request: PlaybackRequest) -> OpenSource<'_> {
            self.0.send(request).unwrap();
            Box::pin(std::future::pending())
        }
    }
    let (send, mut requests) = mpsc::unbounded_channel();
    let mut player = player();
    player.provider = Some(Arc::new(CapturingSource(send)));
    let _ = player.apply(LocalCommand::Play);
    player.refresh();
    let initial = tokio::time::timeout(Duration::from_secs(2), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(initial.quality, StreamingQuality::Lossless);
    let pending_generation = player.prepare_generation;
    let _ = player.apply(LocalCommand::SetStreamingQuality(
        StreamingQuality::HiResLossless,
    ));
    assert_eq!(player.prepare_generation, pending_generation);
    assert!(requests.try_recv().is_err());
    let _ = player.apply(LocalCommand::SeekTo(initial.entry, 12_000_000));
    player.refresh();
    let sought = tokio::time::timeout(Duration::from_secs(2), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sought.quality, StreamingQuality::HiResLossless);
    assert_eq!(sought.position_us, 12_000_000);
    assert_eq!(sought.entry, initial.entry);
    let _ = player.apply(LocalCommand::SetStreamingQuality(
        StreamingQuality::HighQuality,
    ));
    let _ = player.apply(LocalCommand::Next);
    let next = tokio::time::timeout(Duration::from_secs(2), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.quality, StreamingQuality::HighQuality);
    assert_ne!(next.entry, initial.entry);
}

#[tokio::test]
async fn paused_subscription_keeps_position_without_opening_another_stream() {
    let mut p = player();
    p.playback.queue_mut().clear();
    p.playback.queue_mut().push(
        Track::new(TrackId::new("apple-music:song:123").unwrap(), "歌曲")
            .unwrap()
            .with_metadata(None, None, Some(Duration::from_secs(120))),
    );
    let req = p.playback.start_loading().unwrap();
    p.playback.finish_loading(&req).unwrap();
    p.playback.pause().unwrap();
    p.snapshot.playback_position_us = 32_000_000;
    p.seek_session = Some(Arc::new(|_| panic!("不应重用旧会话")));
    p.release_paused_stream();
    p.refresh();
    assert!(p.seek_session.is_none() && p.load.is_none());
    assert_eq!(p.snapshot.playback_position_us, 32_000_000);
    p.apply(LocalCommand::SeekBy(2_000_000));
    assert!(p.load.is_none());
    p.apply(LocalCommand::Play);
    p.refresh();
    assert_eq!(p.snapshot.playback_position_us, 34_000_000);
    assert!(p.load.is_some() && p.snapshot.play_when_ready);
}

#[tokio::test]
async fn failed_pending_preload_gets_one_foreground_attempt_after_handoff() {
    let mut p = player();
    let req = p.playback.start_loading().unwrap();
    p.loading = Some(Loading::Preloaded(req));
    p.loaded(Ok(Err(AudioError::Source("需要确认".into()))));
    assert!(matches!(p.loading, Some(Loading::Current(_))));
    p.load.take().unwrap().abort();
    p.loaded(Ok(Err(AudioError::Source("取消".into()))));
    assert!(p.load.is_none());
    assert_eq!(p.playback.state(), PlaybackState::Error);
}
