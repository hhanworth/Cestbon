//! 本地交互的 Slint 命令适配；业务查询与状态判断由 Application 提供。

use crate::AppWindow;
use cestbon_application::{ApplicationService, ApplicationSnapshot, LocalCommand};
use cestbon_domain::{QueueEntryId, TrackId};
use slint::{ComponentHandle, Model};

fn dispatch(ui: &AppWindow, service: &ApplicationService, command: LocalCommand) {
    match service.try_dispatch(command) {
        Ok(()) => ui.set_action_error("".into()),
        Err(error) => ui.set_action_error(error.to_string().into()),
    }
}

pub fn wire(ui: &AppWindow, service: &ApplicationService) {
    macro_rules! action {
        ($callback:ident, $command:expr) => {{
            let weak = ui.as_weak();
            let service = service.clone();
            ui.$callback(move || {
                if let Some(ui) = weak.upgrade() {
                    dispatch(&ui, &service, $command);
                }
            });
        }};
    }
    action!(on_clear_upcoming, LocalCommand::ClearUpcoming);
    action!(on_clear_history, LocalCommand::ClearHistory);
    action!(on_play_pause, LocalCommand::PlayPause);

    let weak = ui.as_weak();
    let player = service.clone();
    ui.on_seek_lyric(move |entry, line| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        match (entry.parse::<u64>(), usize::try_from(line)) {
            (Ok(entry), Ok(line)) => {
                dispatch(
                    &ui,
                    &player,
                    LocalCommand::SeekLyric(QueueEntryId(entry), line),
                );
            }
            _ => ui.set_action_error("歌词定位目标无效，请重新选择".into()),
        }
    });

    let weak = ui.as_weak();
    let player = service.clone();
    ui.on_enqueue_selection(move |selection, next| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let tracks = selection
            .iter()
            .map(|id| TrackId::new(id.as_str()))
            .collect::<Result<Vec<_>, _>>();
        match tracks {
            Ok(tracks) => dispatch(
                &ui,
                &player,
                LocalCommand::EnqueueSelection { tracks, next },
            ),
            Err(_) => ui.set_action_error("所选歌曲身份无效，请重新选择".into()),
        }
    });

    let weak = ui.as_weak();
    let player = service.clone();
    ui.on_seek_relative(move |seconds| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !seconds.is_finite() {
            ui.set_action_error("定位步长无效".into());
        } else if !player.current_snapshot().can_seek() {
            ui.set_action_error("当前歌曲暂时无法定位".into());
        } else {
            dispatch(
                &ui,
                &player,
                LocalCommand::SeekBy((f64::from(seconds) * 1_000_000.).round() as i64),
            );
        }
    });

    let weak = ui.as_weak();
    let player = service.clone();
    ui.on_show_track_details(move |id| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let snapshot = player.current_snapshot();
        let result = if let Ok(entry) = id.parse::<u64>() {
            snapshot
                .queue_entry_details(QueueEntryId(entry))
                .map_err(|error| error.to_string())
        } else {
            TrackId::new(id.as_str())
                .map_err(|_| "歌曲身份无效".to_owned())
                .and_then(|id| {
                    snapshot
                        .track_details(&id)
                        .map_err(|error| error.to_string())
                })
        };
        match result {
            Ok(detail) => {
                let track = &detail.track;
                ui.set_track_detail_title(track.title().into());
                ui.set_track_detail_artist(track.artist().unwrap_or("未知艺人").into());
                ui.set_track_detail_album(track.album().unwrap_or("未知专辑").into());
                ui.set_track_detail_duration(
                    track
                        .duration()
                        .map(|duration| {
                            let seconds = duration.as_secs();
                            format!("{}:{:02}", seconds / 60, seconds % 60)
                        })
                        .unwrap_or_else(|| "未知时长".into())
                        .into(),
                );
                ui.set_track_detail_source(detail.source.into());
                ui.set_track_detail_identity(track.id().as_str().into());
                ui.set_track_detail_open(true);
                ui.set_action_error("".into());
            }
            Err(message) => ui.set_action_error(message.into()),
        }
    });
}

pub fn publish(ui: &AppWindow, snapshot: &ApplicationSnapshot) {
    ui.set_lyrics_seekable(snapshot.lyrics_seekable());
    ui.set_can_clear_upcoming(snapshot.upcoming_count() > 0);
    ui.set_can_clear_history(snapshot.storage_available && !snapshot.recent.is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_application::ApplicationRuntime;
    use cestbon_domain::Track;
    use slint::{ModelRc, SharedString, VecModel};
    use std::time::Duration;

    #[test]
    fn selection_queue_and_details_callbacks_use_application_data() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let application =
            ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
        let service = application.service();
        let tracks = ["第一首", "第二首", "第三首"].map(|title| {
            Track::new(TrackId::new(format!("fixture:{title}")).unwrap(), title)
                .unwrap()
                .with_metadata(
                    Some("示例艺人".into()),
                    Some("示例专辑".into()),
                    Some(Duration::from_secs(125)),
                )
        });
        runtime
            .block_on(service.dispatch(LocalCommand::QueueTracks {
                tracks: tracks.to_vec(),
                next: false,
            }))
            .unwrap();
        wire(&ui, &service);
        let ids = [2, 1]
            .map(|index| SharedString::from(tracks[index].id().as_str()))
            .to_vec();
        ui.invoke_enqueue_selection(ModelRc::new(VecModel::from(ids)), true);
        runtime.block_on(async {
            let mut changes = service.subscribe();
            tokio::time::timeout(
                Duration::from_secs(2),
                changes.wait_for(|snapshot| snapshot.queue.len() == 5),
            )
            .await
            .unwrap()
            .unwrap();
        });
        let snapshot = service.current_snapshot();
        assert_eq!(snapshot.queue[1].track.id(), tracks[2].id());
        assert_eq!(snapshot.queue[2].track.id(), tracks[1].id());
        publish(&ui, &snapshot);
        assert!(ui.get_can_clear_upcoming());
        ui.invoke_show_track_details(tracks[2].id().as_str().into());
        assert!(ui.get_track_detail_open());
        assert_eq!(ui.get_track_detail_title(), "第三首");
        assert_eq!(ui.get_track_detail_artist(), "示例艺人");
        assert_eq!(ui.get_track_detail_duration(), "2:05");
        ui.set_track_detail_open(false);
        ui.invoke_show_track_details(snapshot.queue[2].id.0.to_string().into());
        assert!(ui.get_track_detail_open());
        assert_eq!(ui.get_track_detail_title(), "第二首");
        ui.set_track_detail_open(false);
        ui.invoke_show_track_details("fixture:已移除".into());
        assert!(!ui.get_track_detail_open());
        assert!(!ui.get_action_error().is_empty());
        ui.invoke_clear_upcoming();
        runtime.block_on(async {
            let mut changes = service.subscribe();
            tokio::time::timeout(
                Duration::from_secs(2),
                changes.wait_for(|snapshot| snapshot.queue.len() == 1),
            )
            .await
            .unwrap()
            .unwrap();
        });
        publish(&ui, &service.current_snapshot());
        assert!(!ui.get_can_clear_upcoming());
        runtime.block_on(application.shutdown()).unwrap();
        ui.invoke_clear_upcoming();
        assert!(!ui.get_action_error().is_empty());
    }
}
