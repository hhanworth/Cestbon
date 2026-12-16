use super::*;
use cestbon_domain::{PlaybackState, QueueEntry};
use cestbon_lyrics::Lyrics;
use std::{sync::Arc, time::Duration};

fn snapshot() -> ApplicationSnapshot {
    let track = Track::new(TrackId::new("local:/音乐/示例.flac").unwrap(), "示例歌曲")
        .unwrap()
        .with_metadata(
            Some("示例艺人".into()),
            Some("示例专辑".into()),
            Some(Duration::from_secs(120)),
        );
    ApplicationSnapshot {
        playback: PlaybackState::Paused,
        current: Some(QueueEntry {
            id: QueueEntryId(7),
            track: track.clone(),
        }),
        added: vec![track].into(),
        current_track_duration_us: Some(120_000_000),
        lyrics: Some(Arc::new(
            cestbon_lyrics::parse_lrc("[offset:250]\n[00:10.00]第一行\n[00:22.50]第二行").unwrap(),
        )),
        ..Default::default()
    }
}

#[test]
fn lyric_target_uses_the_parsed_clock_and_checks_the_queue_occurrence() {
    let mut snapshot = snapshot();
    assert!(snapshot.lyrics_seekable());
    assert_eq!(
        snapshot.lyric_seek_target(QueueEntryId(7), 1),
        Ok(22_250_000)
    );
    assert_eq!(
        snapshot.lyric_seek_target(QueueEntryId(8), 1),
        Err(InteractionError::CurrentTrackChanged)
    );
    assert_eq!(
        snapshot.lyric_seek_target(QueueEntryId(7), 9),
        Err(InteractionError::LyricLineUnavailable)
    );
    snapshot.live_stream = true;
    assert!(!snapshot.lyrics_seekable());
    assert_eq!(
        snapshot.lyric_seek_target(QueueEntryId(7), 1),
        Err(InteractionError::SeekUnavailable)
    );
}

#[test]
fn plain_lyrics_and_handoffs_do_not_offer_line_seeking() {
    let mut snapshot = snapshot();
    snapshot.preparing = snapshot.current.clone();
    assert!(!snapshot.lyrics_seekable());
    snapshot.preparing = None;
    snapshot.lyrics = Some(Arc::new(Lyrics::from_plain_text("没有时间的歌词")));
    assert!(!snapshot.lyrics_seekable());
    assert_eq!(
        snapshot.lyric_seek_target(QueueEntryId(7), 0),
        Err(InteractionError::UntimedLyrics)
    );
}

#[test]
fn details_survive_filtering_and_reject_unknown_tracks() {
    let snapshot = snapshot();
    assert!(snapshot.tracks.is_empty());
    let detail = snapshot
        .track_details(snapshot.current.as_ref().unwrap().track.id())
        .unwrap();
    assert_eq!(detail.source, "本地文件");
    assert_eq!(detail.track.artist(), Some("示例艺人"));
    assert_eq!(detail.track.album(), Some("示例专辑"));
    assert_eq!(detail.track.duration(), Some(Duration::from_secs(120)));
    assert_eq!(
        snapshot.track_details(&TrackId::new("local:/音乐/不存在.flac").unwrap()),
        Err(InteractionError::TrackUnavailable)
    );
}

#[test]
fn queued_provider_metadata_is_available_without_a_library_entry() {
    let track = Track::new(TrackId::new("apple-music:song:123").unwrap(), "目录歌曲").unwrap();
    let snapshot = ApplicationSnapshot {
        queue: vec![QueueEntry {
            id: QueueEntryId(1),
            track: track.clone(),
        }]
        .into(),
        ..Default::default()
    };
    let details = snapshot.track_details(track.id()).unwrap();
    assert_eq!(details.track, track);
    assert_eq!(details.source, "Apple Music");
    assert_eq!(
        snapshot.queue_entry_details(QueueEntryId(1)).unwrap(),
        details
    );
    assert_eq!(
        snapshot.queue_entry_details(QueueEntryId(2)),
        Err(InteractionError::TrackUnavailable)
    );
    assert_eq!(snapshot.upcoming_count(), 1);
}
