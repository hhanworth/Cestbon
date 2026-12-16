use super::*;

#[tokio::test]
async fn selecting_another_track_drops_the_waiting_sidecar_and_cover_request() {
    let dir = std::env::temp_dir().join(format!("cestbon-extras-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let tracks = ["old", "current"].map(|name| {
        std::fs::write(dir.join(format!("{name}.lrc")), format!("[00:00.00]{name}")).unwrap();
        Track::new(
            TrackId::new(format!(
                "local:{}",
                dir.join(format!("{name}.wav")).display()
            ))
            .unwrap(),
            name,
        )
        .unwrap()
    });
    let mut p = Player::new(ApplicationSnapshot::default());
    let permit = p.extras_slot.clone().acquire_owned().await.unwrap();
    let _ = p.apply(LocalCommand::Library {
        tracks: tracks.to_vec(),
        issues: 0,
    });
    p.refresh();
    let old = p.extras_task.as_ref().unwrap().abort_handle();
    let _ = p.apply(LocalCommand::Remove(
        p.snapshot.current.as_ref().unwrap().id,
    ));
    p.refresh();
    assert!(p.snapshot.lyrics.is_none() && p.snapshot.artwork.is_none());
    drop(permit);
    let result = p.extras_task.take().unwrap().await;
    p.extras_loaded(result);
    p.refresh();
    assert!(old.is_finished());
    assert_eq!(
        p.snapshot
            .lyrics
            .as_ref()
            .unwrap()
            .current_line_text_at(Duration::ZERO),
        Some("current")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

struct ProviderLyrics;
impl PlaybackProvider for ProviderLyrics {
    fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
        Box::pin(async { Err(AudioError::Source("此测试只读取歌词".into())) })
    }
    fn lyrics(&self, track: TrackId) -> LyricsSource<'_> {
        Box::pin(async move {
            match track.as_str() {
                "apple-music:song:1" => std::future::pending().await,
                "apple-music:song:2" => Ok(Some(
                    cestbon_lyrics::parse_ttml(
                        r#"<tt><body><p begin="1s" end="2s">测试歌词</p></body></tt>"#,
                    )
                    .unwrap(),
                )),
                _ => Err("来源拒绝了歌词请求".into()),
            }
        })
    }
}

#[tokio::test]
async fn provider_lyrics_follow_current_track_and_cancel_the_previous_request() {
    let mut player = Player::new(ApplicationSnapshot::default());
    player.provider = Some(Arc::new(ProviderLyrics));
    for (id, title) in [
        ("apple-music:song:1", "上一首"),
        ("apple-music:song:2", "当前歌曲"),
    ] {
        player
            .playback
            .queue_mut()
            .push(Track::new(TrackId::new(id).unwrap(), title).unwrap());
    }
    player.refresh();
    let previous = player.extras_task.as_ref().unwrap().abort_handle();
    player.playback.select(1).unwrap();
    player.refresh();
    let result = player.extras_task.take().unwrap().await;
    player.extras_loaded(result);
    player.snapshot.playback_position_us = 1_500_000;
    player.refresh();
    assert!(previous.is_finished());
    assert_eq!(player.snapshot.lyric_line, Some(0));
    assert_eq!(
        player
            .snapshot
            .lyrics
            .as_ref()
            .unwrap()
            .current_line_text_at(Duration::from_millis(1500)),
        Some("测试歌词")
    );
    assert!(player.snapshot.lyrics_error.is_none());
}

#[tokio::test]
async fn provider_lyrics_failure_is_visible_without_a_playback_failure() {
    let mut player = Player::new(ApplicationSnapshot::default());
    player.provider = Some(Arc::new(ProviderLyrics));
    player
        .playback
        .queue_mut()
        .push(Track::new(TrackId::new("apple-music:song:3").unwrap(), "失败来源").unwrap());
    player.refresh();
    let result = player.extras_task.take().unwrap().await;
    player.extras_loaded(result);
    assert_eq!(
        player.snapshot.lyrics_error.as_deref(),
        Some("来源拒绝了歌词请求")
    );
    assert!(player.snapshot.playback_error.is_none());
    assert!(player.snapshot.lyrics.is_none());
}
