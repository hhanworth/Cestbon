mod lyrics;

use crate::{AppWindow, MusicRow};
use cestbon_application::{
    ApplicationService, ApplicationSnapshot, LibraryScanState, LocalCommand as C, RepeatMode,
    SortOrder,
};
use cestbon_domain::{PlaybackState, QueueEntryId, Track, TrackId};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{sync::Arc, time::Duration};

fn clock(us: i64) -> String {
    let sec = us.max(0) / 1_000_000;
    format!("{}:{:02}", sec / 60, sec % 60)
}
fn playing_lossless(snapshot: &ApplicationSnapshot) -> Option<cestbon_application::SourceFormat> {
    use cestbon_application::PacketCodec;
    let source = snapshot.source_format?;
    (snapshot.playback == PlaybackState::Playing
        && snapshot.current.is_some()
        && snapshot.preparing.is_none()
        && !snapshot.preparing_audio
        && matches!(
            source.codec,
            PacketCodec::Alac | PacketCodec::Flac | PacketCodec::Pcm
        )
        && source.bits_per_sample > 0
        && source.sample_rate > 0)
        .then_some(source)
}

fn quality_info(source: cestbon_application::SourceFormat) -> (&'static str, String) {
    use cestbon_application::PacketCodec;
    let codec = match source.codec {
        PacketCodec::Alac => "ALAC",
        PacketCodec::Flac => "FLAC",
        PacketCodec::Pcm => "PCM",
        PacketCodec::Aac => "AAC",
    };
    let label = if source.sample_rate > 48_000 {
        "高解析度无损"
    } else {
        "无损"
    };
    let khz = f64::from(source.sample_rate) / 1000.;
    (
        label,
        format!("{} 位/{khz} kHz {codec}", source.bits_per_sample),
    )
}

pub(crate) fn row(id: String, t: &Track) -> MusicRow {
    MusicRow {
        id: id.into(),
        title: t.title().into(),
        artist: t.artist().unwrap_or("未知艺人").into(),
        album: t.album().unwrap_or("未知专辑").into(),
        detail: format!(
            "{}  ·  {}",
            t.artist().unwrap_or("未知艺人"),
            t.album().unwrap_or("未知专辑")
        )
        .into(),
        duration: t
            .duration()
            .map(|d| clock(d.as_micros() as i64))
            .unwrap_or_else(|| "—".into())
            .into(),
    }
}
fn model<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(values))
}

fn options(all: &str, tags: &[String]) -> ModelRc<SharedString> {
    model(
        std::iter::once(all)
            .chain(tags.iter().map(String::as_str))
            .map(SharedString::from)
            .collect(),
    )
}
pub fn wire(ui: &AppWindow, service: ApplicationService) -> Timer {
    wire_detail(ui, &service);
    let weak = ui.as_weak();
    let cmd = service.clone();
    let send = move |intent: C| {
        if let Some(ui) = weak.upgrade() {
            match cmd.try_dispatch(intent) {
                Ok(()) => ui.set_action_error("".into()),
                Err(e) => ui.set_action_error(e.to_string().into()),
            }
        }
    };
    macro_rules! action { ($callback:ident, $($args:ident),* => $command:expr) => {{let send=send.clone(); ui.$callback(move |$($args),*|send($command));}} }
    action!(on_play_current,=>C::Play);
    action!(on_pause,=>C::Pause);
    action!(on_stop,=>C::Stop);
    action!(on_next,=>C::Next);
    action!(on_previous,=>C::Previous);
    action!(on_search,q=>C::Search(q.to_string()));
    action!(on_adjust_volume,v=>C::Volume(v.into()));
    action!(on_select_artist,all,s=>C::Artist((!all).then(||s.to_string())));
    action!(on_select_album,all,s=>C::Album((!all).then(||s.to_string())));
    action!(on_sort_tracks,i=>{
        let order=match i % 4 {1=>SortOrder::Artist,2=>SortOrder::Album,3=>SortOrder::Duration,_=>SortOrder::Title};
        if i>=4 {C::SortDescending(order)} else {C::Sort(order)}
    });
    macro_rules! identified {
        ($callback:ident,$make:expr,$id:ty) => {{
            let send = send.clone();
            ui.$callback(move |s| {
                if let Ok(id) = <$id>::new(s.as_str()) {
                    send($make(id));
                }
            });
        }};
    }
    let weak = ui.as_weak();
    let player = service.clone();
    let play = send.clone();
    ui.on_play_track(move |id| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(id) = TrackId::new(id.as_str()) else {
            return;
        };
        if ui.get_page_id() != "library" || !ui.get_only_favorites() {
            play(C::PlayLibraryRow(id));
            return;
        }
        let visible = ui
            .get_visible_library_rows()
            .iter()
            .map(|row| row.id.to_string())
            .collect::<std::collections::HashSet<_>>();
        let tracks: Vec<_> = player
            .current_snapshot()
            .tracks
            .iter()
            .filter(|t| visible.contains(t.id().as_str()))
            .cloned()
            .collect();
        if let Some(first) = tracks.iter().position(|t| t.id() == &id) {
            play(C::PlayTracks { tracks, first });
        }
    });
    identified!(on_enqueue, C::Enqueue, TrackId);
    identified!(on_enqueue_next, C::EnqueueNext, TrackId);
    action!(on_shuffle_upcoming,=>C::ShuffleUpcoming);
    ui.on_drag_entry(|id| {
        let mut d = slint::DataTransfer::default();
        if let Ok(id) = id.parse() {
            d.set_user_data(std::rc::Rc::new(QueueEntryId(id)));
        }
        d
    });
    ui.on_accept_entry(|d| d.user_data().is_some_and(|v| v.is::<QueueEntryId>()));
    let reorder = send.clone();
    ui.on_drop_entry(move |d, target| {
        if let Some(source) = d
            .user_data()
            .and_then(|x| x.downcast::<QueueEntryId>().ok())
            && let Ok(target) = target.parse()
        {
            reorder(C::MoveEntry(*source, QueueEntryId(target)));
        }
    });
    identified!(on_play_recent, C::PlayRecent, TrackId);
    macro_rules! entry {
        ($callback:ident,$make:expr) => {{
            let send = send.clone();
            ui.$callback(move |s| {
                if let Ok(id) = s.as_str().parse() {
                    send($make(QueueEntryId(id)));
                }
            });
        }};
    }
    entry!(on_play_entry, C::Select);
    entry!(on_remove_entry, C::Remove);
    entry!(on_move_up, C::MoveUp);
    entry!(on_move_down, C::MoveDown);
    let state = service.clone();
    let seek = send.clone();
    ui.on_seek(move |id, fraction| {
        if let (Ok(id), Some(end)) = (
            id.as_str().parse(),
            state.current_snapshot().current_track_duration_us,
        ) {
            seek(C::SeekTo(
                QueueEntryId(id),
                (fraction.clamp(0., 1.) as f64 * end as f64).round() as i64,
            ));
        }
    });
    action!(on_cycle_repeat,=>C::CycleRepeat);
    let history = ui.global::<crate::QueueHistory>();
    let weak = ui.as_weak();
    history.on_play(move |id| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_play_recent(id);
        }
    });
    let weak = ui.as_weak();
    history.on_enqueue_next(move |id| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_enqueue_next(id);
        }
    });
    let weak = ui.as_weak();
    history.on_clear(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_clear_history();
        }
    });
    let modes = ui.global::<crate::PlaybackModes>();
    let weak = ui.as_weak();
    modes.on_details(move |entry| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_show_track_details(entry);
        }
    });
    let weak = ui.as_weak();
    modes.on_explore(move |track, kind, name| {
        let Some(ui) = weak.upgrade() else { return };
        if track.starts_with("apple-music:song:") {
            ui.set_search_scope(0);
            ui.set_catalog_query_text(name.clone());
            ui.invoke_navigate("apple".into());
            ui.invoke_search_catalog(name);
        } else {
            ui.invoke_local_detail(kind, name);
        }
    });
    let station = send.clone();
    ui.global::<crate::CloudLibrary>()
        .on_play_station(move |kind, id| {
            use cestbon_application::StationSeed;
            let seed = match kind.as_str() {
                "电台" => StationSeed::Station(id.into()),
                "艺人" => StationSeed::Artist(id.into()),
                "歌曲" => {
                    let id = if id.starts_with("apple-music:") {
                        id.to_string()
                    } else {
                        format!("apple-music:song:{id}")
                    };
                    let Ok(id) = TrackId::new(id) else { return };
                    StationSeed::Song(id)
                }
                _ => return,
            };
            station(C::PlayStation(seed));
        });
    let toggle = send.clone();
    modes.on_toggle_autoplay(move || toggle(C::ToggleAutoplay));
    let toggle = send.clone();
    modes.on_toggle_auto_mix(move || toggle(C::ToggleAutoMix));
    let repeat = send.clone();
    modes.on_set_repeat(move |i| {
        repeat(C::Repeat(match i {
            1 => RepeatMode::All,
            2 => RepeatMode::One,
            _ => RepeatMode::Off,
        }))
    });
    let weak = ui.as_weak();
    modes.on_drag(move |id| {
        weak.upgrade()
            .map_or_else(Default::default, |ui| ui.invoke_drag_entry(id))
    });
    let weak = ui.as_weak();
    modes.on_accept(move |data| {
        weak.upgrade()
            .is_some_and(|ui| ui.invoke_accept_entry(data))
    });
    let weak = ui.as_weak();
    modes.on_drop(move |data, id| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_drop_entry(data, id);
        }
    });
    let weak = ui.as_weak();
    let mut state = service.subscribe();
    let mut last = state.borrow_and_update().clone();
    apply(ui, &last, &ApplicationSnapshot::default());
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if !state.has_changed().unwrap_or(false) {
            return;
        }
        let next = state.borrow_and_update().clone();
        if let Some(ui) = weak.upgrade() {
            apply(&ui, &next, &last);
        }
        last = next;
    });
    timer
}
fn apply(ui: &AppWindow, s: &ApplicationSnapshot, prev: &ApplicationSnapshot) {
    crate::interaction_ui::publish(ui, s);
    crate::output_ui::publish(ui, &s.output, &prev.output);
    crate::output_ui::publish_quality(ui, s.streaming_quality);
    if !Arc::ptr_eq(&s.artists, &prev.artists) {
        let selected = ui
            .get_artist_options()
            .row_data(ui.get_artist_index().max(0) as usize);
        ui.set_artist_options(options("全部艺人", &s.artists));
        ui.set_artist_index(
            selected
                .and_then(|name| s.artists.iter().position(|artist| artist == name.as_str()))
                .map_or(0, |index| index as i32 + 1),
        );
    }
    if !Arc::ptr_eq(&s.albums, &prev.albums) {
        let selected = ui
            .get_album_options()
            .row_data(ui.get_album_index().max(0) as usize);
        ui.set_album_options(options("全部专辑", &s.albums));
        ui.set_album_index(
            selected
                .and_then(|name| s.albums.iter().position(|album| album == name.as_str()))
                .map_or(0, |index| index as i32 + 1),
        );
    }
    if !Arc::ptr_eq(&s.recent, &prev.recent) {
        ui.set_recent_rows(crate::library_ui::update_rows(
            ui.get_recent_rows(),
            s.recent
                .iter()
                .map(|t| row(t.id().to_string(), t))
                .collect(),
        ));
    }
    if !Arc::ptr_eq(&s.added, &prev.added) {
        ui.set_added_rows(crate::library_ui::update_rows(
            ui.get_added_rows(),
            s.added
                .iter()
                .filter(|track| track.id().as_str().starts_with("local:"))
                .map(|track| row(track.id().to_string(), track))
                .collect(),
        ));
    }
    ui.set_storage_available(s.storage_available);
    if matches!(
        s.library_scan,
        LibraryScanState::Ready | LibraryScanState::Failed
    ) {
        ui.set_local_library_restored(true);
    }
    ui.set_storage_message(s.storage_message.as_str().into());
    if !Arc::ptr_eq(&s.tracks, &prev.tracks) {
        ui.set_library_rows(crate::library_ui::update_rows(
            ui.get_library_rows(),
            s.tracks
                .iter()
                .map(|t| row(t.id().to_string(), t))
                .collect(),
        ));
    }
    if !Arc::ptr_eq(&s.queue, &prev.queue) {
        let cloud = ui.global::<crate::CloudLibrary>();
        let ids: Vec<SharedString> = s
            .queue
            .iter()
            .map(|e| e.track.id().as_str().into())
            .collect();
        cloud.set_queue_supported(
            !ids.is_empty() && ids.iter().all(|id| cloud.invoke_is_track(id.clone())),
        );
        cloud.set_queue_tracks(model(ids));
        ui.set_queue_rows(model(
            s.queue
                .iter()
                .map(|e| row(e.id.0.to_string(), &e.track))
                .collect(),
        ));
    }
    ui.set_library_summary(match s.library_scan {
        LibraryScanState::NotConfigured => "资料库为空".into(),
        LibraryScanState::Scanning => "正在读取音频…".into(),
        LibraryScanState::Failed => s.scan_error.as_deref().unwrap_or("音频导入失败").into(),
        LibraryScanState::Ready if s.scan_issues > 0 => {
            format!("共 {} 首 · {} 项导入提示", s.library_count, s.scan_issues).into()
        }
        LibraryScanState::Ready => format!("共 {} 首歌曲", s.library_count).into(),
    });
    ui.set_current_id(
        s.current
            .as_ref()
            .map(|e| e.id.0.to_string())
            .unwrap_or_default()
            .into(),
    );
    let visible_entry = s.preparing.as_ref().or(s.current.as_ref());
    ui.set_current_track_id(visible_entry.map_or("", |e| e.track.id().as_str()).into());
    ui.set_current_title(
        visible_entry
            .map_or("未选择曲目", |e| e.track.title())
            .into(),
    );
    if !matches!((&s.local_detail,&prev.local_detail),(Some(a),Some(b)) if Arc::ptr_eq(a,b))
        && (s.local_detail.is_some() || prev.local_detail.is_some())
    {
        if let Some(detail) = &s.local_detail {
            use cestbon_application::LocalCollection::*;
            ui.set_local_detail_title(detail.name.as_str().into());
            ui.set_local_detail_parent(
                match detail.key {
                    Artist(_) => "local-artists",
                    Album(_) | AlbumByArtist { .. } | AlbumTracks { .. } => "local-albums",
                }
                .into(),
            );
            ui.set_local_detail_rows(crate::library_ui::update_rows(
                ui.get_local_detail_rows(),
                detail
                    .tracks
                    .iter()
                    .map(|t| row(t.id().as_str().to_owned(), t))
                    .collect(),
            ));
        } else {
            ui.set_local_detail_rows(Default::default());
            if ui.get_page_id() == "local-detail" {
                ui.invoke_navigate("saved".into());
            }
        }
    }
    ui.set_current_artist(
        visible_entry
            .and_then(|e| e.track.artist())
            .unwrap_or("")
            .into(),
    );
    let lossless = playing_lossless(s);
    if lossless != playing_lossless(prev) {
        let (label, description) = lossless.map(quality_info).unwrap_or_default();
        ui.set_quality_label(label.into());
        ui.set_quality_description(description.into());
    }
    ui.set_current_album(
        visible_entry
            .and_then(|entry| entry.track.album())
            .unwrap_or("")
            .into(),
    );
    ui.set_error_summary(s.playback_error.as_deref().unwrap_or("").into());
    ui.set_playback_summary(match s.output.recovery {
        cestbon_application::OutputRecovery::Retrying(n) => format!("正在恢复输出（{n}/3）").into(),
        _ if s.preparing.is_some() => "正在准备歌曲…".into(),
        _ => s.playback.label().into(),
    });
    ui.set_playing(s.playback == PlaybackState::Playing || s.play_when_ready);
    ui.set_preparing_audio(s.preparing_audio);
    let modes = ui.global::<crate::PlaybackModes>();
    modes.set_shuffled(s.shuffled);
    modes.set_autoplay(s.autoplay);
    modes.set_station(
        s.station
            .as_ref()
            .map_or("", |station| station.title.as_str())
            .into(),
    );
    modes.set_tuning(s.tuning);
    modes.set_stream_url(s.station_stream.as_deref().unwrap_or_default().into());
    modes.set_auto_mix(s.auto_mix);
    modes.set_recommendation_status(s.recommendation_status.as_str().into());
    let visible_id = visible_entry.map(|e| e.id);
    if !Arc::ptr_eq(&s.queue, &prev.queue)
        || s.auto_start != prev.auto_start
        || visible_id
            != prev
                .preparing
                .as_ref()
                .or(prev.current.as_ref())
                .map(|e| e.id)
    {
        let index = |id| {
            s.queue
                .iter()
                .position(|item| item.id == id)
                .map(|i| i as i32)
        };
        modes.set_upcoming_index(visible_id.and_then(index).map_or(0, |i| i + 1));
        modes.set_recommendation_index(s.auto_start.and_then(index).unwrap_or(-1));
    }
    ui.set_can_next(s.can_next);
    ui.set_can_previous(s.can_previous);
    ui.set_can_seek(s.can_seek());
    ui.set_elapsed(
        clock(if s.preparing.is_some() {
            0
        } else {
            s.playback_position_us
        })
        .into(),
    );
    let duration_us = match &s.preparing {
        Some(entry) => entry.track.duration().map(|d| d.as_micros() as i64),
        None => s.current_track_duration_us,
    };
    ui.set_total(duration_us.map(clock).unwrap_or_else(|| "—".into()).into());
    ui.set_duration_seconds((duration_us.unwrap_or_default().max(0) / 1_000_000) as i32);
    ui.set_progress(
        s.current_track_duration_us
            .filter(|&d| d > 0 && s.preparing.is_none())
            .map_or(0., |d| {
                (s.playback_position_us as f32 / d as f32).clamp(0., 1.)
            }),
    );
    ui.set_volume(s.volume as f32);
    ui.set_repeat_label(
        match s.repeat {
            RepeatMode::Off => "顺序播放",
            RepeatMode::All => "列表循环",
            RepeatMode::One => "单曲循环",
        }
        .into(),
    );
    ui.set_reduced_motion(s.reduced_motion);
    let cover_changed = s.preparing.is_some() != prev.preparing.is_some()
        || match (&s.artwork, &prev.artwork) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
    if cover_changed {
        if let Some(a) = &s.artwork
            && s.preparing.is_none()
        {
            let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                &a.rgba, a.width, a.height,
            );
            ui.set_artwork(slint::Image::from_rgba8(pixels));
            let [r, g, b] = a.tint;
            ui.set_cover_tint(slint::Color::from_rgb_u8(r, g, b));
        } else {
            ui.set_artwork(slint::Image::default());
            ui.set_cover_tint(slint::Color::from_rgb_u8(69, 39, 53));
        }
    }
    ui.set_cover_status(
        s.artwork_error
            .as_ref()
            .map(|_| "封面未能读取")
            .unwrap_or("")
            .into(),
    );
    lyrics::publish(ui, s, prev);
}

fn wire_detail(ui: &AppWindow, local: &ApplicationService) {
    use cestbon_application::LocalCollection;
    let action = |local: ApplicationService, weak: slint::Weak<AppWindow>| {
        move |cmd| {
            let result = local.try_dispatch(cmd);
            if let Some(ui) = weak.upgrade() {
                match &result {
                    Ok(()) => ui.set_action_error("".into()),
                    Err(e) => ui.set_action_error(e.to_string().into()),
                }
            }
            result.is_ok()
        }
    };
    let send = action(local.clone(), ui.as_weak());
    let weak = ui.as_weak();
    ui.on_local_detail(move |kind, name| {
        if kind == "artist"
            && let Some(ui) = weak.upgrade()
            && let Some(artist) = ui
                .get_artist_cards()
                .iter()
                .find(|artist| artist.name == name)
        {
            ui.invoke_navigate("local-artists".into());
            ui.invoke_select_library_artist(artist.id);
            return;
        }
        let key = match kind.as_str() {
            "album" => LocalCollection::Album(name.into()),
            "artist" => LocalCollection::Artist(name.into()),
            _ => return,
        };
        if send(C::OpenCollection(key))
            && let Some(ui) = weak.upgrade()
        {
            ui.set_local_detail_facet_id("".into());
            ui.set_local_detail_artwork(slint::Image::default());
            ui.set_local_detail_artist("".into());
            ui.invoke_navigate("local-detail".into());
        }
    });
    let state = local.clone();
    let send = action(local.clone(), ui.as_weak());
    ui.on_detail_play(move |index, id| {
        let (Ok(first), Some(detail)) = (
            usize::try_from(index),
            state.current_snapshot().local_detail,
        ) else {
            return;
        };
        if detail
            .tracks
            .get(first)
            .is_some_and(|t| t.id().as_str() == id.as_str())
        {
            send(C::PlayTracks {
                tracks: detail.tracks.to_vec(),
                first,
            });
        }
    });
    let state = local.clone();
    let send = action(local.clone(), ui.as_weak());
    ui.on_detail_enqueue(move |id, next| {
        let Some(detail) = state.current_snapshot().local_detail else {
            return;
        };
        let tracks = if id.is_empty() {
            detail.tracks.to_vec()
        } else {
            detail
                .tracks
                .iter()
                .find(|t| t.id().as_str() == id.as_str())
                .cloned()
                .into_iter()
                .collect()
        };
        send(C::QueueTracks { tracks, next });
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoplay_publishes_the_new_home_queue_without_waiting_for_a_transport_command() {
        use cestbon_application::{
            ApplicationRuntime, OpenSource, PlaybackProvider, PlaybackRequest, RelatedSource,
        };
        struct Home;
        impl PlaybackProvider for Home {
            fn open(&self, _: PlaybackRequest) -> OpenSource<'_> {
                Box::pin(std::future::pending())
            }
            fn related(&self, seed: TrackId) -> RelatedSource<'_> {
                Box::pin(async move {
                    assert_eq!(seed.as_str(), "apple-music:song:1");
                    Ok(vec![
                        Track::new(TrackId::new("apple-music:song:2").unwrap(), "相似歌曲")
                            .unwrap(),
                        Track::new(TrackId::new("apple-music:song:3").unwrap(), "后续歌曲")
                            .unwrap(),
                    ])
                })
            }
        }
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let app = ApplicationRuntime::with_playback_provider(
            runtime.handle(),
            ApplicationSnapshot::default(),
            None,
            Some(Arc::new(Home)),
        );
        let service = app.service();
        let _timer = wire(&ui, service.clone());
        ui.set_page_id("home".into());
        ui.set_panel_id("queue".into());
        let track = Track::new(TrackId::new("apple-music:song:1").unwrap(), "主页歌曲").unwrap();
        runtime
            .block_on(service.dispatch(C::PlaySource(track)))
            .unwrap();
        let modes = ui.global::<crate::PlaybackModes>();
        modes.invoke_toggle_autoplay();
        runtime.block_on(async {
            let mut state = service.subscribe();
            tokio::time::timeout(
                Duration::from_secs(2),
                state.wait_for(|s| s.auto_start.is_some()),
            )
            .await
            .unwrap()
            .unwrap();
        });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(110));
        assert!(modes.get_autoplay());
        assert_eq!(ui.get_current_title(), "主页歌曲");
        assert_eq!(modes.get_upcoming_index(), 1);
        assert_eq!(modes.get_recommendation_index(), 1);
        assert_eq!(ui.get_queue_rows().row_data(1).unwrap().title, "相似歌曲");
        assert!(modes.get_recommendation_status().is_empty());
        assert!(ui.get_can_next());
        runtime.block_on(app.shutdown()).unwrap();
    }

    #[test]
    fn lossless_info_tracks_the_playing_source_not_the_preference_or_output() {
        use cestbon_application::{OutputDevice, OutputFormat, PacketCodec, SourceFormat};
        use cestbon_domain::QueueEntry;
        let mut snapshot = ApplicationSnapshot {
            playback: PlaybackState::Playing,
            current: Some(QueueEntry {
                id: QueueEntryId(1),
                track: Track::new(TrackId::new("apple:1").unwrap(), "示例歌曲").unwrap(),
            }),
            ..Default::default()
        };
        assert_eq!(playing_lossless(&snapshot), None);
        let source = SourceFormat {
            codec: PacketCodec::Alac,
            bits_per_sample: 16,
            sample_rate: 44_100,
            channels: 2,
        };
        snapshot.output.active = Some(OutputFormat {
            device: OutputDevice {
                id: "fixture".into(),
                name: "测试输出".into(),
            },
            sample_rate: 48_000,
            channels: 2,
        });
        snapshot.source_format = Some(SourceFormat {
            codec: PacketCodec::Aac,
            ..source
        });
        assert_eq!(playing_lossless(&snapshot), None);
        snapshot.source_format = Some(source);
        assert_eq!(
            playing_lossless(&snapshot).map(quality_info),
            Some(("无损", "16 位/44.1 kHz ALAC".into()))
        );
        assert_eq!(
            quality_info(SourceFormat {
                codec: PacketCodec::Flac,
                bits_per_sample: 24,
                sample_rate: 96_000,
                ..source
            }),
            ("高解析度无损", "24 位/96 kHz FLAC".into())
        );
        snapshot.preparing = snapshot.current.clone();
        assert_eq!(playing_lossless(&snapshot), None);
        snapshot.preparing = None;
        snapshot.preparing_audio = true;
        assert_eq!(playing_lossless(&snapshot), None);
        snapshot.preparing_audio = false;
        for phase in [
            PlaybackState::Paused,
            PlaybackState::Loading,
            PlaybackState::Ended,
            PlaybackState::Idle,
        ] {
            snapshot.playback = phase;
            assert_eq!(playing_lossless(&snapshot), None);
        }
        snapshot.playback = PlaybackState::Playing;
        snapshot.current = None;
        assert_eq!(playing_lossless(&snapshot), None);
    }

    #[test]
    fn formats_real_media_time() {
        assert_eq!(clock(65_999_999), "1:05");
        assert_eq!(clock(-1), "0:00");
    }
}
