use super::*;
use LocalCommand as C;
fn track(id: &str, title: &str, artist: &str) -> Track {
    Track::new(TrackId::new(format!("local:{id}")).unwrap(), title)
        .unwrap()
        .with_metadata(Some(artist.into()), None, None)
}
#[tokio::test]
async fn repeated_queue_occurrences_stay_distinct_from_filtered_library() {
    let rt = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let svc = rt.service();
    let a = track("first", "Song", "North");
    let b = track("second", "Song", "South");
    svc.dispatch(C::Library {
        tracks: vec![a.clone(), b.clone()],
        issues: 0,
    })
    .await
    .unwrap();
    svc.dispatch(C::Search("south".into())).await.unwrap();
    assert_eq!(&*svc.current_snapshot().tracks, std::slice::from_ref(&b));
    svc.dispatch(C::Enqueue(b.id().clone())).await.unwrap();
    let s = svc.current_snapshot();
    assert_eq!(s.queue.len(), 3);
    let [first, middle, last] = [s.queue[0].id, s.queue[1].id, s.queue[2].id];
    assert_ne!(middle, last);
    svc.dispatch(C::MoveUp(last)).await.unwrap();
    assert_eq!(svc.current_snapshot().queue[1].id, last);
    assert_eq!(svc.current_snapshot().current.unwrap().id, first);
    svc.dispatch(C::Remove(middle)).await.unwrap();
    svc.dispatch(C::Remove(middle)).await.unwrap();
    assert_eq!(svc.current_snapshot().queue[1].id, last);
    assert!(svc.current_snapshot().playback_error.is_some());
    svc.dispatch(C::PlayTrack(b.id().clone())).await.unwrap();
    assert_eq!(svc.current_snapshot().current.unwrap().id, last);
    svc.dispatch(C::Library {
        tracks: vec![a],
        issues: 1,
    })
    .await
    .unwrap();
    assert_eq!(svc.current_snapshot().current.unwrap().id, last);
    assert!(svc.current_snapshot().tracks.is_empty());
    svc.dispatch(C::Remove(last)).await.unwrap();
    assert_eq!(svc.current_snapshot().playback, PlaybackState::Idle);
    assert_eq!(svc.current_snapshot().current.unwrap().id, first);
    rt.shutdown().await.unwrap();
    assert_eq!(svc.try_dispatch(C::Play), Err(ApplicationError::Closed));
}
#[tokio::test]
async fn missing_file_is_observable_and_local_queue_is_recoverable() {
    let rt = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let svc = rt.service();
    let mut state = svc.subscribe();
    svc.dispatch(C::Open(PathBuf::from("/nonexistent/cestbon-fixture.wav")))
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        state.wait_for(|s| s.playback == PlaybackState::Error),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(svc.current_snapshot().playback_error.is_some());
    assert!(!svc.current_snapshot().can_seek());
    svc.dispatch(C::Stop).await.unwrap();
    assert!(svc.current_snapshot().playback_error.is_none());
    assert_eq!(svc.current_snapshot().queue.len(), 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn browse_facets_and_order_leave_the_playing_queue_intact() {
    let rt = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let s = rt.service();
    let a =
        track("alpha", "Zoo", "West").with_metadata(Some("West".into()), Some("Mix".into()), None);
    let b =
        track("beta", "Air", "East").with_metadata(Some("East".into()), Some("Mix".into()), None);
    s.dispatch(C::Library {
        tracks: vec![a.clone(), b.clone()],
        issues: 0,
    })
    .await
    .unwrap();
    assert_eq!(s.current_snapshot().tracks[0], b);
    s.dispatch(C::Artist(Some("West".into()))).await.unwrap();
    s.dispatch(C::Album(Some("Mix".into()))).await.unwrap();
    s.dispatch(C::Search("west".into())).await.unwrap();
    assert_eq!(&*s.current_snapshot().tracks, &[a]);
    assert_eq!(s.current_snapshot().queue.len(), 2);
    rt.shutdown().await.unwrap();
}
#[tokio::test]
async fn selected_duplicate_survives_restart_without_autoplay() {
    let path = std::env::temp_dir().join(format!("cestbon-durable-{}.sqlite", std::process::id()));
    let open = || {
        ApplicationRuntime::with_database(
            &Handle::current(),
            ApplicationSnapshot::default(),
            Some(path.clone()),
        )
    };
    let rt = open();
    let s = rt.service();
    let t = track("/missing/demo.wav", "Demo", "Artist");
    s.dispatch(C::Library {
        tracks: vec![t.clone()],
        issues: 0,
    })
    .await
    .unwrap();
    s.dispatch(C::Enqueue(t.id().clone())).await.unwrap();
    let second = s.current_snapshot().queue[1].id;
    s.dispatch(C::Select(second)).await.unwrap();
    s.dispatch(C::Stop).await.unwrap();
    s.dispatch(C::Repeat(RepeatMode::All)).await.unwrap();
    assert_eq!(s.current_snapshot().queue.len(), 2);
    rt.shutdown().await.unwrap();
    let rt = open();
    let s = rt.service();
    s.dispatch(C::Search(String::new())).await.unwrap();
    let snap = s.current_snapshot();
    assert_eq!(snap.current.as_ref().unwrap().id, snap.queue[1].id);
    assert_eq!(snap.playback, PlaybackState::Idle);
    assert_eq!(snap.repeat, RepeatMode::All);
    for e in snap.queue.iter() {
        s.dispatch(C::Remove(e.id)).await.unwrap();
    }
    rt.shutdown().await.unwrap();
    let db = cestbon_persistence::Database::open_existing(&path).unwrap();
    assert!(db.playlists().unwrap().is_empty());
    assert!(db.load_queue().unwrap().unwrap().tracks.is_empty());
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn mixed_queue_preserves_occurrences_offline() {
    use cestbon_domain::Track;
    let path = std::env::temp_dir().join(format!("cestbon-mixed-{}.sqlite", std::process::id()));
    let open = || {
        ApplicationRuntime::with_database(
            &Handle::current(),
            Default::default(),
            Some(path.clone()),
        )
    };
    let rt = open();
    let svc = rt.service();
    let a = track("/local-a.wav", "Local", "Test");
    let b = Track::new(TrackId::new("apple-music:song:42").unwrap(), "Remote")
        .unwrap()
        .with_metadata(
            Some("Artist".into()),
            Some("Album".into()),
            Some(Duration::from_secs(90)),
        );
    svc.dispatch(C::Library {
        tracks: vec![a.clone()],
        issues: 0,
    })
    .await
    .unwrap();
    svc.dispatch(C::QueueTracks {
        tracks: vec![b.clone(), b.clone()],
        next: true,
    })
    .await
    .unwrap();
    let q = svc.current_snapshot().queue;
    assert_eq!(q.len(), 3);
    assert_ne!(q[1].id, q[2].id);
    svc.dispatch(C::Select(q[1].id)).await.unwrap();
    assert_eq!(svc.current_snapshot().current.unwrap().id, q[0].id);
    svc.dispatch(C::MoveEntry(q[2].id, q[1].id)).await.unwrap();
    assert_eq!(svc.current_snapshot().queue[1].id, q[2].id);
    rt.shutdown().await.unwrap();
    let rt = open();
    let svc = rt.service();
    svc.dispatch(C::Search(String::new())).await.unwrap();
    let snap = svc.current_snapshot();
    assert_eq!(
        snap.queue.iter().map(|e| &e.track).collect::<Vec<_>>(),
        [&a, &b, &b]
    );
    assert_eq!(snap.playback, PlaybackState::Idle);
    rt.shutdown().await.unwrap();
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn library_updates_preserve_other_sources_in_both_directions() {
    let runtime = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = runtime.service();
    let local = track("first", "Local", "Artist");
    let cloud = Track::new(TrackId::new("apple-music:song:1").unwrap(), "Cloud").unwrap();
    service
        .dispatch(C::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![cloud.clone()],
        })
        .await
        .unwrap();
    assert!(service.current_snapshot().queue.is_empty());
    service
        .dispatch(C::Library {
            tracks: vec![local.clone()],
            issues: 0,
        })
        .await
        .unwrap();
    assert_eq!(service.current_snapshot().library_count, 2);
    assert_eq!(service.current_snapshot().queue.len(), 1);
    service.dispatch(C::Search("Cloud".into())).await.unwrap();
    service
        .dispatch(C::Library {
            tracks: vec![local.clone()],
            issues: 0,
        })
        .await
        .unwrap();
    assert_eq!(
        &*service.current_snapshot().tracks,
        std::slice::from_ref(&cloud)
    );
    service.dispatch(C::Search(String::new())).await.unwrap();
    service
        .dispatch(C::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![cloud.clone(), cloud],
        })
        .await
        .unwrap();
    assert_eq!(service.current_snapshot().library_count, 2);
    assert_eq!(service.current_snapshot().added[0], local);
    service
        .dispatch(C::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(&*service.current_snapshot().tracks, &[local]);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn recently_added_keeps_import_order_while_search_and_sort_change() {
    let runtime = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = runtime.service();
    let newest = track("new", "Zoo", "Second");
    let older = track("old", "Alpha", "First");
    let added = vec![newest.clone(), older.clone()];
    service
        .dispatch(C::Library {
            tracks: added.clone(),
            issues: 0,
        })
        .await
        .unwrap();
    assert_eq!(&*service.current_snapshot().added, &added);
    assert_eq!(&*service.current_snapshot().tracks, &[older, newest]);
    service.dispatch(C::Search("Alpha".into())).await.unwrap();
    service.dispatch(C::Sort(SortOrder::Artist)).await.unwrap();
    assert_eq!(service.current_snapshot().tracks.len(), 1);
    assert_eq!(&*service.current_snapshot().added, &added);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn same_album_name_uses_the_selected_artist() {
    let runtime = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = runtime.service();
    let first = track("album-a.wav", "曲目甲", "艺人甲").with_metadata(
        Some("艺人甲".into()),
        Some("同名专辑".into()),
        None,
    );
    let second = track("album-b.wav", "曲目乙", "艺人乙").with_metadata(
        Some("艺人乙".into()),
        Some("同名专辑".into()),
        None,
    );
    service
        .dispatch(C::Library {
            tracks: vec![first, second.clone()],
            issues: 0,
        })
        .await
        .unwrap();
    service
        .dispatch(C::OpenCollection(LocalCollection::AlbumByArtist {
            name: "同名专辑".into(),
            artist: "艺人乙".into(),
        }))
        .await
        .unwrap();
    let snapshot = service.current_snapshot();
    assert_eq!(snapshot.local_detail.unwrap().tracks.as_ref(), &[second]);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_album_tracks_open_multiple_performers_without_same_named_local_tracks() {
    let runtime = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
    let service = runtime.service();
    let local = track("local-album.wav", "本地曲目", "本地歌手").with_metadata(
        Some("本地歌手".into()),
        Some("合辑".into()),
        None,
    );
    let cloud = ["歌手甲", "歌手乙"]
        .iter()
        .enumerate()
        .map(|(index, artist)| {
            Track::new(
                TrackId::new(format!("apple-music:library-song:{index}")).unwrap(),
                "云端曲目",
            )
            .unwrap()
            .with_metadata(Some((*artist).into()), Some("合辑".into()), None)
        })
        .collect::<Vec<_>>();
    service
        .dispatch(C::Library {
            tracks: vec![local],
            issues: 0,
        })
        .await
        .unwrap();
    service
        .dispatch(C::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: cloud.clone(),
        })
        .await
        .unwrap();
    service
        .dispatch(C::OpenCollection(LocalCollection::AlbumTracks {
            name: "合辑".into(),
            tracks: cloud.iter().map(|track| track.id().clone()).collect(),
        }))
        .await
        .unwrap();
    let snapshot = service.current_snapshot();
    assert_eq!(
        snapshot.local_detail.unwrap().tracks.as_ref(),
        cloud.as_slice()
    );
    runtime.shutdown().await.unwrap();
}
