use super::*;
use LocalCommand as C;

struct WaitingSource;
impl PlaybackProvider for WaitingSource {
    fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
        Box::pin(std::future::pending())
    }
}

fn player() -> Player {
    let mut player = Player::new(ApplicationSnapshot::default());
    player.provider = Some(Arc::new(WaitingSource));
    let tracks = (1..=4)
        .map(|index| {
            Track::new(
                TrackId::new(format!("fixture:{index}")).unwrap(),
                format!("测试歌曲 {index}"),
            )
            .unwrap()
            .with_metadata(None, None, Some(Duration::from_secs(60)))
        })
        .collect();
    let _ = player.apply(C::QueueTracks {
        tracks,
        next: false,
    });
    player.refresh();
    player
}

#[tokio::test]
async fn stations_refill_without_autoplay_preserve_manual_inserts_and_stop_on_source_change() {
    struct Radio;
    impl PlaybackProvider for Radio {
        fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
            Box::pin(std::future::pending())
        }
        fn station(&self, seed: StationSeed) -> StationSource<'_> {
            Box::pin(async move {
                let (station, ids) = match seed {
                    StationSeed::Station(id) => (
                        Station {
                            id,
                            title: "个人电台".into(),
                        },
                        vec![5, 6],
                    ),
                    StationSeed::Continue(current) => {
                        assert_eq!(current.id, "ra.u-1");
                        (current, vec![6, 7, 8])
                    }
                    _ => return Err("不可用".into()),
                };
                let tracks = ids
                    .into_iter()
                    .map(|i| {
                        Track::new(
                            TrackId::new(format!("fixture:{i}")).unwrap(),
                            format!("歌曲 {i}"),
                        )
                        .unwrap()
                    })
                    .collect();
                Ok(StationPage::Tracks(station, tracks))
            })
        }
    }
    let mut p = player();
    p.provider = Some(Arc::new(Radio));
    let source = p.snapshot.queue[2].track.clone();
    p.apply(C::Repeat(RepeatMode::All));
    p.apply(C::PlayStation(StationSeed::Station("ra.u-1".into())));
    p.refresh();
    assert!(p.snapshot.tuning);
    assert_eq!(p.snapshot.queue.len(), 4);
    let result = p.station_task.take().unwrap().await;
    p.station_loaded(result);
    p.refresh();
    assert_eq!(p.snapshot.repeat, RepeatMode::Off);
    assert!(!p.snapshot.autoplay && !p.snapshot.tuning);
    assert_eq!(p.snapshot.station.as_ref().unwrap().title, "个人电台");
    assert_eq!(
        p.snapshot.current.as_ref().unwrap().track.id().as_str(),
        "fixture:5"
    );
    let refill = p.station_task.as_ref().unwrap().id();
    p.apply(C::QueueTracks {
        tracks: vec![source.clone()],
        next: true,
    });
    p.refresh();
    assert_eq!(p.station_task.as_ref().unwrap().id(), refill);
    let result = p.station_task.take().unwrap().await;
    p.station_loaded(result);
    p.refresh();
    assert_eq!(
        p.snapshot
            .queue
            .iter()
            .map(|e| e.track.id().as_str())
            .collect::<Vec<_>>(),
        [
            "fixture:5",
            "fixture:3",
            "fixture:6",
            "fixture:7",
            "fixture:8"
        ]
    );
    assert_eq!(p.saved_queue().unwrap().tracks.len(), 2);
    p.apply(C::PlayStation(StationSeed::Artist("missing".into())));
    let result = p.station_task.take().unwrap().await;
    p.station_loaded(result);
    p.refresh();
    assert_eq!(p.snapshot.queue.len(), 5);
    assert!(p.snapshot.playback_error.is_some());
    p.apply(C::PlayStation(StationSeed::Station("ra.2".into())));
    p.apply(C::PlaySource(source));
    p.refresh();
    assert!(p.station_task.is_none() && p.snapshot.station.is_none() && !p.snapshot.tuning);
    assert_eq!(p.snapshot.queue.len(), 2);
}

#[tokio::test]
async fn clearing_upcoming_keeps_the_current_load_and_played_entries() {
    let mut player = player();
    player.playback.select(1).unwrap();
    let _ = player.apply(C::Repeat(RepeatMode::All));
    let _ = player.apply(C::Play);
    player.refresh();
    let before = player.snapshot.clone();
    let current_load = player.load.as_ref().unwrap().abort_handle();
    let _ = player.apply(C::ClearUpcoming);
    player.refresh();
    assert_eq!(player.snapshot.queue.as_ref(), &before.queue[..2]);
    assert_eq!(player.snapshot.current, before.current);
    assert_eq!(player.snapshot.playback, PlaybackState::Loading);
    assert_eq!(player.snapshot.repeat, RepeatMode::All);
    assert_eq!(player.snapshot.upcoming_count(), 0);
    assert_eq!(
        player.snapshot.playback_position_us,
        before.playback_position_us
    );
    assert!(player.load.is_some());
    assert!(!current_load.is_finished());
}

#[tokio::test]
async fn clearing_upcoming_cancels_only_a_removed_handoff() {
    let mut player = player();
    let target = player.playback.queue().items()[3].clone();
    player.prepare(target.clone(), Loading::Handoff(target.id), 0);
    player.refresh();
    let current = player.snapshot.current.clone();
    let obsolete = player.load.as_ref().unwrap().abort_handle();
    let _ = player.apply(C::ClearUpcoming);
    player.refresh();
    assert_eq!(player.snapshot.current, current);
    assert!(player.snapshot.preparing.is_none());
    assert!(player.load.is_none());
    tokio::task::yield_now().await;
    assert!(obsolete.is_finished());

    let mut player = self::player();
    player.playback.select(2).unwrap();
    let previous = player.playback.queue().items()[0].clone();
    player.prepare(previous.clone(), Loading::Handoff(previous.id), 0);
    player.refresh();
    let _ = player.apply(C::ClearUpcoming);
    player.refresh();
    assert_eq!(player.snapshot.preparing, Some(previous));
    assert!(player.load.is_some());
}

#[tokio::test]
async fn batch_enqueue_keeps_selection_order_and_duplicate_occurrences() {
    let mut player = player();
    let original = player.snapshot.queue.clone();
    let ids = vec![
        original[2].track.id().clone(),
        original[1].track.id().clone(),
    ];
    let _ = player.apply(C::EnqueueSelection {
        tracks: ids.clone(),
        next: true,
    });
    player.refresh();
    assert_eq!(player.snapshot.current.as_ref().unwrap().id, original[0].id);
    assert_eq!(player.snapshot.queue[1].track.id(), &ids[0]);
    assert_eq!(player.snapshot.queue[2].track.id(), &ids[1]);
    assert_ne!(player.snapshot.queue[1].id, original[2].id);
    assert_eq!(&player.snapshot.queue[3..], &original[1..]);

    let _ = player.apply(C::EnqueueSelection {
        tracks: ids.clone(),
        next: false,
    });
    player.refresh();
    assert_eq!(player.snapshot.queue[6].track.id(), &ids[0]);
    assert_eq!(player.snapshot.queue[7].track.id(), &ids[1]);
    assert_eq!(player.snapshot.playback, PlaybackState::Idle);
}

#[tokio::test]
async fn batch_enqueue_rejects_the_entire_selection_when_one_track_is_missing() {
    let mut player = player();
    let original = player.snapshot.queue.clone();
    let _ = player.apply(C::EnqueueSelection {
        tracks: vec![
            original[0].track.id().clone(),
            TrackId::new("fixture:missing").unwrap(),
        ],
        next: true,
    });
    player.refresh();
    assert_eq!(player.snapshot.queue, original);
    assert_eq!(
        player.snapshot.playback_error.as_deref(),
        Some("歌曲信息已不可用，请重新选择")
    );
    let _ = player.apply(C::EnqueueSelection {
        tracks: vec![],
        next: false,
    });
    player.refresh();
    assert_eq!(player.snapshot.queue, original);
    assert_eq!(
        player.snapshot.playback_error.as_deref(),
        Some("请先选择歌曲")
    );
}

#[tokio::test]
async fn lyric_click_seeks_by_the_actual_timestamp_and_keeps_pause_intent() {
    let mut player = player();
    let _ = player.apply(C::Play);
    let _ = player.apply(C::Pause);
    player.refresh();
    player.snapshot.lyrics = Some(Arc::new(
        cestbon_lyrics::parse_lrc("[00:08.50]第一行\n[00:27.25]第二行").unwrap(),
    ));
    let id = player.snapshot.current.as_ref().unwrap().id;
    let _ = player.apply(C::SeekLyric(id, 1));
    player.refresh();
    assert_eq!(player.snapshot.playback_position_us, 27_250_000);
    assert!(player.start_paused);
    assert_eq!(player.snapshot.lyric_line, Some(1));
    let _ = player.apply(C::SeekLyric(QueueEntryId(id.0 + 1), 0));
    player.refresh();
    assert_eq!(player.snapshot.playback_position_us, 27_250_000);
    assert_eq!(
        player.snapshot.playback_error.as_deref(),
        Some("当前歌曲已切换，请重新选择歌词")
    );
}

#[tokio::test]
async fn clearing_history_without_storage_preserves_the_visible_history() {
    let mut player = player();
    player.history = vec![player.snapshot.queue[0].track.id().clone()].into();
    player.refresh_recent();
    let history = player.snapshot.recent.clone();
    let _ = player.apply(C::ClearHistory);
    player.refresh();
    assert_eq!(player.snapshot.recent, history);
    assert_eq!(player.snapshot.storage_message, "本地存储不可用");
}

#[tokio::test]
async fn clear_history_command_publishes_after_storage_and_preserves_the_queue() {
    let directory =
        std::env::temp_dir().join(format!("cestbon-ui-clear-history-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("library.sqlite");
    let track = Track::new(TrackId::new("fixture:历史歌曲").unwrap(), "历史歌曲").unwrap();
    let mut database = cestbon_persistence::Database::open(&path).unwrap();
    database
        .save_queue(&cestbon_persistence::SavedQueue {
            tracks: vec![track.id().clone(), track.id().clone()],
            selected: Some(1),
            repeat: RepeatMode::All,
            display: vec![track.clone()],
        })
        .unwrap();
    database.remember_track(track.id()).unwrap();
    drop(database);
    let runtime = ApplicationRuntime::with_database(
        &Handle::current(),
        ApplicationSnapshot::default(),
        Some(path.clone()),
    );
    let service = runtime.service();
    let mut changes = service.subscribe();
    tokio::time::timeout(
        Duration::from_secs(2),
        changes.wait_for(|snapshot| snapshot.storage_available),
    )
    .await
    .unwrap()
    .unwrap();
    let before = service.current_snapshot();
    assert_eq!(before.recent.len(), 1);
    service.dispatch(C::ClearHistory).await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        changes.wait_for(|snapshot| snapshot.recent.is_empty()),
    )
    .await
    .unwrap()
    .unwrap();
    let after = service.current_snapshot();
    assert_eq!(after.queue, before.queue);
    assert_eq!(after.current, before.current);
    assert_eq!(after.repeat, before.repeat);
    assert!(!after.storage_message.is_empty());
    runtime.shutdown().await.unwrap();
    let database = cestbon_persistence::Database::open(&path).unwrap();
    assert!(database.recent_tracks().unwrap().is_empty());
    assert_eq!(database.load_queue().unwrap().unwrap().tracks.len(), 2);
    drop(database);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn autoplay_starts_on_the_current_song_even_with_an_existing_queue() {
    struct Similar;
    impl PlaybackProvider for Similar {
        fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
            Box::pin(std::future::pending())
        }
        fn related(&self, seed: TrackId) -> RelatedSource<'_> {
            Box::pin(async move {
                assert_eq!(seed.as_str(), "fixture:1");
                Ok((1..=18)
                    .map(|n| {
                        Track::new(
                            TrackId::new(format!("fixture:{n}")).unwrap(),
                            format!("推荐 {n}"),
                        )
                        .unwrap()
                    })
                    .collect())
            })
        }
    }
    let mut p = player();
    p.provider = Some(Arc::new(Similar));
    p.apply(C::Play);
    p.apply(C::ToggleAutoplay);
    p.refresh();
    assert_eq!(p.snapshot.recommendation_status, "正在查找相似歌曲…");
    let result = p.related.take().unwrap().await;
    let manual = Track::new(TrackId::new("fixture:5").unwrap(), "插入的歌曲").unwrap();
    p.apply(C::QueueTracks {
        tracks: vec![manual.clone()],
        next: true,
    });
    p.related_loaded(result);
    p.refresh();
    assert_eq!(p.snapshot.queue[1].track, manual);
    assert_eq!(p.snapshot.queue.len(), 15);
    assert_eq!(p.snapshot.auto_start, Some(p.snapshot.queue[5].id));
    assert_eq!(p.snapshot.queue[5].track.id().as_str(), "fixture:6");
    assert!(p.snapshot.recommendation_status.is_empty() && p.related.is_none());
    let original = p.snapshot.queue.clone();
    for _ in 0..2 {
        p.apply(C::ShuffleUpcoming);
        p.refresh();
        assert_eq!(&p.snapshot.queue[5..], &original[5..]);
        assert!(p.related.is_none());
    }
    assert_eq!(p.snapshot.queue, original);
    assert_eq!(p.saved_queue().unwrap().tracks.len(), 5);
    p.apply(C::MoveEntry(original[7].id, original[1].id));
    p.refresh();
    assert_eq!(p.snapshot.auto_start, Some(original[5].id));
    assert_eq!(p.snapshot.queue[1], original[7]);
    let saved = p.saved_queue().unwrap();
    assert_eq!(saved.tracks.len(), 6);
    assert_eq!(saved.tracks[1], *original[7].track.id());
    p.apply(C::ToggleAutoplay);
    p.refresh();
    assert_eq!(p.snapshot.queue.len(), 6);
    assert_eq!(&p.snapshot.queue[2..], &original[1..5]);
    assert_eq!(p.snapshot.queue[1], original[7]);
}

#[tokio::test]
async fn autoplay_keeps_the_pending_request_through_seek_and_the_last_song_handoff() {
    let mut p = player();
    p.apply(C::Play);
    p.apply(C::ToggleAutoplay);
    p.refresh();
    let request = p.related.as_ref().unwrap().id();
    p.apply(C::SeekBy(2_000_000));
    p.refresh();
    assert_eq!(p.related.as_ref().unwrap().id(), request);
    let _ = p.related.take().unwrap().await;
    let more = [5, 6, 7]
        .map(|i| Track::new(TrackId::new(format!("fixture:{i}")).unwrap(), "推荐").unwrap());
    p.related_loaded(Ok(Ok(more.to_vec())));
    p.refresh();
    assert!(p.related.is_none());
    p.apply(C::Select(p.snapshot.queue[5].id));
    p.refresh();
    assert_eq!(p.related_seed, Some(p.snapshot.queue[6].id));
    let refill = p.related.as_ref().unwrap().id();
    p.apply(C::Next);
    p.refresh();
    assert_eq!(p.related.as_ref().unwrap().id(), refill);
    let result = p.related.take().unwrap().await;
    p.related_loaded(result);
    p.refresh();
    assert_eq!(p.snapshot.recommendation_status, "暂无更多相似歌曲");
    assert!(p.related.is_none());
}

#[tokio::test]
async fn home_song_switch_invalidates_the_old_seed_and_disabled_autoplay_ignores_late_results() {
    let mut p = player();
    let tracks = p.snapshot.queue.clone();
    p.apply(C::PlaySource(tracks[2].track.clone()));
    p.apply(C::ToggleAutoplay);
    p.refresh();
    assert_eq!(p.related_seed, p.snapshot.current.as_ref().map(|e| e.id));
    assert!(p.related.is_some());
    let old = p.related_seed;
    p.apply(C::PlaySource(tracks[1].track.clone()));
    p.refresh();
    assert_ne!(p.related_seed, old);
    assert_eq!(p.related_seed, p.snapshot.current.as_ref().map(|e| e.id));
    assert_eq!(p.snapshot.upcoming_count(), 0);
    p.apply(C::ToggleAutoplay);
    p.related_loaded(Ok(Ok(vec![tracks[3].track.clone()])));
    p.refresh();
    assert!(p.snapshot.recommendation_status.is_empty() && p.related.is_none());
    assert_eq!(p.snapshot.upcoming_count(), 0);
}

#[tokio::test]
async fn autoplay_filters_the_seed_keeps_manual_rows_and_respects_repeat() {
    struct Picks;
    impl PlaybackProvider for Picks {
        fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
            Box::pin(std::future::pending())
        }
        fn related(&self, seed: TrackId) -> RelatedSource<'_> {
            Box::pin(async move {
                assert_eq!(seed.as_str(), "fixture:4");
                Ok([4, 2, 5, 5, 6]
                    .into_iter()
                    .map(|n| {
                        Track::new(
                            TrackId::new(format!("fixture:{n}")).unwrap(),
                            format!("推荐 {n}"),
                        )
                        .unwrap()
                    })
                    .collect())
            })
        }
    }
    let mut p = player();
    p.provider = Some(Arc::new(Picks));
    p.playback.select(3).unwrap();
    p.apply(C::Play);
    p.apply(C::ToggleAutoplay);
    p.refresh();
    let result = p.related.take().unwrap().await;
    p.related_loaded(result);
    p.refresh();
    assert_eq!(p.snapshot.queue.len(), 6);
    assert_eq!(p.snapshot.auto_start, Some(p.snapshot.queue[4].id));
    assert_eq!(p.snapshot.queue[4].track.id().as_str(), "fixture:5");
    let manual = p.snapshot.queue[0].track.clone();
    p.apply(C::QueueTracks {
        tracks: vec![manual.clone()],
        next: false,
    });
    p.refresh();
    assert_eq!(p.snapshot.queue[4].track, manual);
    for mode in [RepeatMode::All, RepeatMode::One, RepeatMode::Off] {
        p.apply(C::CycleRepeat);
        p.refresh();
        assert_eq!(p.snapshot.repeat, mode);
        assert!(!p.snapshot.autoplay);
        assert_eq!(p.snapshot.queue.len(), 5);
        assert!(p.snapshot.auto_start.is_none());
    }
}

#[tokio::test]
async fn sorted_library_playback_and_shuffle_keep_the_selected_song() {
    let mut p = player();
    let tracks: Vec<_> = p.snapshot.queue.iter().map(|e| e.track.clone()).collect();
    p.apply(C::ProviderLibrary {
        prefix: "fixture:".into(),
        tracks: tracks.clone(),
    });
    p.apply(C::SortDescending(SortOrder::Title));
    p.apply(C::PlayLibraryRow(tracks[2].id().clone()));
    p.refresh();
    assert_eq!(p.snapshot.current.as_ref().unwrap().track, tracks[2]);
    assert_eq!(p.snapshot.queue[0].track, tracks[3]);
    p.apply(C::ShuffleUpcoming);
    p.apply(C::PlayLibraryRow(tracks[1].id().clone()));
    p.refresh();
    assert_eq!(p.snapshot.queue[0].track, tracks[1]);
    assert_eq!(p.snapshot.upcoming_count(), 3);
    p.apply(C::ShuffleUpcoming);
    p.refresh();
    assert_eq!(p.snapshot.queue[1].track, tracks[3]);
    assert_eq!(p.snapshot.queue[2].track, tracks[2]);
    assert_eq!(p.snapshot.queue[3].track, tracks[0]);
}

#[tokio::test]
async fn missing_catalog_versions_do_not_interrupt_a_collection_or_replace_a_playing_queue() {
    struct Partial;
    impl PlaybackProvider for Partial {
        fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
            Box::pin(std::future::pending())
        }
        fn unavailable_tracks(&self, _requested: &TrackId) -> std::collections::HashSet<TrackId> {
            [TrackId::new("fixture:2").unwrap()].into()
        }
    }
    let mut p = player();
    p.provider = Some(Arc::new(Partial));
    let tracks: Vec<_> = p.snapshot.queue.iter().map(|e| e.track.clone()).collect();
    p.apply(C::PlayTracks {
        tracks: tracks.clone(),
        first: 2,
    });
    p.refresh();
    assert_eq!(p.snapshot.queue.len(), 3);
    assert_eq!(p.snapshot.current.as_ref().unwrap().track, tracks[2]);
    let before = p.snapshot.current.clone();
    p.apply(C::PlayTracks { tracks, first: 1 });
    p.refresh();
    assert_eq!(p.snapshot.current, before);
    assert!(
        p.snapshot
            .playback_error
            .as_deref()
            .unwrap()
            .contains("目录版本")
    );
}
