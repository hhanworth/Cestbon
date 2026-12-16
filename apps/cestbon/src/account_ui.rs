//! Bind account state and short-lived user input to the application service.
mod library_write;
use crate::{AppWindow, CloudRow};
use cestbon_application::{ApplicationService, CatalogService, LocalCommand};
use cestbon_bridge::account::{
    AccountCommand as C, AccountService, AccountSnapshot, CloudTrack, LibraryState, Phase,
};
use cestbon_bridge::native::auth::{ChallengeAnswer, ChallengeKind};
use cestbon_domain::{PlaylistId, Track, TrackId};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{sync::Arc, time::Duration};

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn cloud_order(ui: &AppWindow, len: usize) -> Vec<usize> {
    let query = ui.get_cloud_query();
    let sort = ui.get_cloud_sort_index();
    if query.is_empty() && sort == 0 {
        return (0..len).collect();
    }
    ui.invoke_cloud_order(ui.get_cloud_rows(), query, sort)
        .iter()
        .map(|i| i as usize)
        .collect()
}

pub fn wire(
    ui: &AppWindow,
    storefront: String,
    account: AccountService,
    catalog: CatalogService,
    player: ApplicationService,
    runtime: tokio::runtime::Handle,
) -> Result<Timer, slint::EventLoopError> {
    library_write::wire(ui, account.clone(), storefront);
    let weak = ui.as_weak();
    let actions = account.clone();
    let send = move |cmd| {
        let result = actions.send(cmd);
        if let Some(ui) = weak.upgrade() {
            match result {
                Ok(()) => ui.set_action_error("".into()),
                Err(e) => ui.set_action_error(e.into()),
            }
        }
    };
    let library_player = player.clone();
    let playback = player.clone();
    let playback_runtime = runtime.clone();
    let account_runtime = runtime.clone();
    let state = account.subscribe();
    let action = send.clone();
    let logout = account.clone();
    let weak = ui.as_weak();
    ui.on_account_action(move || {
        action(match state.borrow().phase {
            Phase::SignedOut | Phase::Expired => C::Login,
            Phase::SignedIn => {
                let player = player.clone();
                let account = logout.clone();
                let weak = weak.clone();
                runtime.spawn(async move {
                    let result = match player
                        .dispatch(LocalCommand::StopProvider("apple-music".into()))
                        .await
                    {
                        Ok(()) => account.send(C::Logout).map_err(str::to_owned),
                        Err(error) => Err(format!("无法停止 Apple Music 播放（{error}）")),
                    };
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_action_error(result.err().unwrap_or_default().into());
                    });
                });
                return;
            }
            Phase::Authenticating | Phase::AwaitingChallenge => C::Cancel,
            Phase::Restoring | Phase::SigningOut => return,
        });
    });
    let action = send.clone();
    let refresh_state = account.subscribe();
    let refresh_artwork = catalog.clone();
    ui.on_refresh_cloud(move || {
        refresh_artwork.refresh_artwork();
        let selected = refresh_state
            .borrow()
            .selected
            .as_ref()
            .map(|list| list.id.clone());
        action(selected.map_or(C::Refresh, C::Open));
    });
    let action = send.clone();
    let refresh_artwork = catalog.clone();
    ui.on_sync_library(move || {
        refresh_artwork.refresh_artwork();
        action(C::Refresh);
    });
    let action = send.clone();
    ui.on_back_cloud(move || action(C::Back));
    let action = send.clone();
    ui.on_open_cloud(move |id| {
        if let Ok(id) = PlaylistId::new(id.to_string()) {
            action(C::Open(id));
        }
    });
    let state = account.subscribe();
    let weak = ui.as_weak();
    let queue = playback.clone();
    ui.on_queue_cloud(move |id, index, expected, next| {
        let state = state.borrow();
        if state.phase != Phase::SignedIn
            || !state
                .selected
                .as_ref()
                .is_some_and(|list| list.id.as_str() == id.as_str())
        {
            return;
        }
        let library = library_versions(&state);
        let tracks = if index == -1 {
            let Some(ui) = weak.upgrade() else { return };
            cloud_order(&ui, state.tracks.len())
                .into_iter()
                .filter_map(|index| state.tracks.get(index))
                .filter_map(|item| playable_track(item, &library, false))
                .collect::<Vec<_>>()
        } else {
            state
                .tracks
                .get(index as usize)
                .filter(|item| item.track.id().as_str() == expected.as_str())
                .and_then(|item| playable_track(item, &library, true))
                .into_iter()
                .collect()
        };
        if !tracks.is_empty()
            && let Some(ui) = weak.upgrade()
        {
            ui.set_action_error(
                queue
                    .try_dispatch(LocalCommand::QueueTracks { tracks, next })
                    .err()
                    .map_or_else(String::new, |e| e.to_string())
                    .into(),
            );
        }
    });
    let state = account.subscribe();
    let weak = ui.as_weak();
    ui.on_play_cloud(move |id, index, expected| {
        let snapshot = state.borrow().clone();
        let Some(selected) = &snapshot.selected else {
            return;
        };
        if snapshot.phase != Phase::SignedIn || selected.id.as_str() != id.as_str() {
            return;
        }
        let position = if index < 0 {
            None
        } else {
            let position = index as usize;
            if snapshot
                .tracks
                .get(position)
                .is_none_or(|item| item.track.id().as_str() != expected.as_str())
            {
                return;
            }
            Some(position)
        };
        let library = library_versions(&snapshot);
        let mut first = position.is_none().then_some(0);
        let mut tracks = Vec::new();
        let Some(ui) = weak.upgrade() else { return };
        for row in cloud_order(&ui, snapshot.tracks.len()) {
            let Some(item) = snapshot.tracks.get(row) else {
                continue;
            };
            if let Some(track) = playable_track(item, &library, position == Some(row)) {
                if position == Some(row) {
                    first = Some(tracks.len());
                }
                tracks.push(track);
            }
        }
        let Some(first) = first.filter(|&first| first < tracks.len()) else {
            if let Some(ui) = weak.upgrade() {
                ui.set_action_error("没有可播放的目录版本".into());
            }
            return;
        };
        let player = playback.clone();
        let weak = weak.clone();
        playback_runtime.spawn(async move {
            let command = if index == -2 {
                LocalCommand::PlayShuffled(tracks)
            } else {
                LocalCommand::PlayTracks { tracks, first }
            };
            let result = player.dispatch(command).await;
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_action_error(
                    result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default()
                        .into(),
                );
            });
        });
    });
    let weak = ui.as_weak();
    let auth = account.clone();
    let submit = move |command: C| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_native_sending() && !matches!(command, C::Cancel) {
            return;
        }
        match auth.send(command) {
            Ok(()) => {
                ui.set_native_feedback("".into());
                ui.set_native_sending(true);
            }
            Err(error) => ui.set_native_feedback(error.into()),
        }
    };
    let send = submit.clone();
    let weak = ui.as_weak();
    ui.on_native_login(move |username, password| {
        let Some(ui) = weak.upgrade() else { return };
        let username = username.into();
        let password = password.into();
        if ui.get_native_challenge_kind() == "credentials" {
            if let Ok(challenge) = ui.get_native_challenge_id().parse() {
                send(C::Answer {
                    challenge,
                    answer: ChallengeAnswer::Credentials { username, password },
                });
            }
        } else if ui.get_native_challenge_kind().is_empty() && ui.get_native_login_ready() {
            send(C::Submit { username, password });
        }
    });
    let send = submit.clone();
    let weak = ui.as_weak();
    ui.on_native_code(move |code| {
        if let Some(ui) = weak.upgrade()
            && let Ok(challenge) = ui.get_native_challenge_id().parse()
        {
            send(C::Answer {
                challenge,
                answer: ChallengeAnswer::VerificationCode(code.into()),
            });
        }
    });
    let send = submit.clone();
    let weak = ui.as_weak();
    ui.on_native_choice(move |index| {
        if let Some(ui) = weak.upgrade()
            && let Ok(challenge) = ui.get_native_challenge_id().parse()
        {
            send(C::Answer {
                challenge,
                answer: ChallengeAnswer::Choice(index as usize),
            });
        }
    });
    ui.on_native_cancel(move || submit(C::Cancel));
    let weak = ui.as_weak();
    ui.on_account_help(move |create| {
        let weak = weak.clone();
        account_runtime.spawn(async move {
            let url = if create {
                "https://account.apple.com/account"
            } else {
                "https://iforgot.apple.com/"
            };
            let uri = url.parse().expect("static Apple account URL");
            let result = ashpd::desktop::open_uri::OpenFileRequest::default()
                .ask(false)
                .send_uri(&uri)
                .await
                .and_then(|request| request.response());
            if result.is_err() {
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_native_feedback(format!("无法打开浏览器，请访问 {url}").into());
                });
            }
        });
    });
    // Authentication should wake the UI immediately. Library page updates below
    // are batched independently, even while a large collection is synchronizing.
    let mut auth = account.subscribe();
    auth.mark_changed();
    let feeds = catalog.feeds.clone();
    let weak = ui.as_weak();
    let _updates = slint::spawn_local(async move {
        let mut previous = AccountSnapshot::default();
        while auth.changed().await.is_ok() {
            let Some(ui) = weak.upgrade() else { break };
            let snapshot = auth.borrow_and_update().clone();
            if previous.login_visible
                && previous.phase != Phase::SignedIn
                && snapshot.phase == Phase::SignedIn
                && (previous.home_cached || previous.library_cached)
            {
                ui.set_online_sections(ModelRc::default());
                ui.set_online_content_ready(false);
                if let Err(error) = feeds.clear() {
                    ui.set_action_error(error.to_string().into());
                }
            }
            if snapshot.phase != previous.phase
                || snapshot.status != previous.status
                || snapshot.login_ready != previous.login_ready
                || snapshot.login_visible != previous.login_visible
                || snapshot.challenge != previous.challenge
                || ui.get_native_sending()
            {
                publish_login(&ui, &snapshot);
            }
            previous = snapshot;
        }
    })?;
    let searches = catalog;
    let mut rx = account.subscribe();
    rx.mark_changed();
    let mut previous = AccountSnapshot::default();
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if !matches!(rx.has_changed(), Ok(true)) {
            return;
        }
        let s = rx.borrow_and_update().clone();
        let Some(ui) = weak.upgrade() else { return };
        if (s.storefront != previous.storefront
            || (s.phase == Phase::SignedIn) != (previous.phase == Phase::SignedIn))
            && ui.get_page_id() == "apple"
            && !ui.get_catalog_query_text().is_empty()
            && let Err(e) = searches.try_search(ui.get_catalog_query_text().to_string())
        {
            ui.set_action_error(format!("无法更新地区搜索：{e}").into());
        }
        ui.set_cached_account(s.library_cached || s.home_cached);
        ui.set_library_restored(
            s.restoration_complete
                && (s.library_cached
                    || (s.phase != Phase::Restoring && s.library != LibraryState::Loading)),
        );
        ui.set_import_active(s.library == LibraryState::Loading);
        ui.set_import_progress(
            s.library_progress
                .total
                .filter(|total| *total > 0)
                .map_or(0., |total| {
                    (s.library_progress.fetched as f32 / total as f32).min(1.)
                }),
        );
        ui.set_import_status(
            match s.library {
                LibraryState::Loading => {
                    let progress = &s.library_progress;
                    match (progress.kind, progress.total) {
                        (Some(kind), Some(total)) => {
                            format!("同步{} · {} / {total}", kind.label(), progress.fetched)
                        }
                        (Some(kind), None) => {
                            format!("同步{} · {}", kind.label(), progress.fetched)
                        }
                        (None, _) => "正在连接资料库…".into(),
                    }
                }
                LibraryState::Ready => String::new(),
                LibraryState::Failed(_) => s.library_error.clone(),
                LibraryState::Idle => String::new(),
            }
            .into(),
        );
        if !Arc::ptr_eq(&s.library_songs, &previous.library_songs) {
            let result = library_player.try_dispatch(LocalCommand::ProviderLibrary {
                prefix: "apple-music:".into(),
                tracks: s
                    .library_songs
                    .iter()
                    .map(|item| item.track.clone())
                    .collect(),
            });
            if let Err(error) = result {
                ui.set_action_error(format!("资料库显示更新失败（{error}）").into());
                rx.mark_changed();
                return;
            }
        }
        if !Arc::ptr_eq(&s.recent_playlists, &previous.recent_playlists)
            || !Arc::ptr_eq(&s.lists, &previous.lists)
        {
            let recent = s
                .recent_playlists
                .iter()
                .filter_map(|id| {
                    let list = s.lists.iter().find(|p| p.id == *id && p.can_edit)?;
                    Some(crate::PlaylistRow {
                        id: id.as_str().into(),
                        name: list.name.as_str().into(),
                        editable: true,
                        ..Default::default()
                    })
                })
                .collect::<Vec<_>>();
            ui.global::<crate::CloudLibrary>()
                .set_recent(ModelRc::new(VecModel::from(recent)));
        }
        ui.set_cloud_library_error(s.library_error.as_str().into());
        ui.set_cloud_loading(if s.selected.is_some() {
            s.selection_pending && s.tracks.is_empty()
        } else {
            s.library == LibraryState::Loading
        });
        if !Arc::ptr_eq(&s.tracks, &previous.tracks)
            || s.selected != previous.selected
            || (s.selected.is_some() && !Arc::ptr_eq(&s.library_songs, &previous.library_songs))
        {
            let library = library_versions(&s);
            ui.set_cloud_id(s.selected.as_ref().map_or("", |p| p.id.as_str()).into());
            ui.set_cloud_name(s.selected.as_ref().map_or("", |p| p.name.as_str()).into());
            ui.set_cloud_editable(s.selected.as_ref().is_some_and(|p| p.can_edit));
            ui.set_cloud_playable(
                s.tracks
                    .iter()
                    .any(|t| t.catalog_song.is_some() || library.contains_key(t.track.id())),
            );
            let rows = s
                .tracks
                .iter()
                .map(|r| CloudRow {
                    id: r.track.id().as_str().into(),
                    title: r.track.title().into(),
                    detail: r.track.artist().unwrap_or("").into(),
                    album: r.track.album().unwrap_or("").into(),
                    duration: r
                        .track
                        .duration()
                        .map(|d| clock(d.as_secs()))
                        .unwrap_or_default()
                        .into(),
                    playable: r.can_resolve() || library.contains_key(r.track.id()),
                })
                .collect::<Vec<_>>();
            ui.set_cloud_rows(ModelRc::new(VecModel::from(rows)));
        }
        previous = s;
    });
    Ok(timer)
}

type LibraryVersions<'a> = std::collections::HashMap<&'a TrackId, &'a Track>;

fn library_versions(state: &AccountSnapshot) -> LibraryVersions<'_> {
    state
        .library_songs
        .iter()
        .filter(|item| item.catalog_song.is_some())
        .map(|item| (item.track.id(), &item.track))
        .collect()
}

fn playable_track(
    item: &CloudTrack,
    library: &LibraryVersions<'_>,
    selected: bool,
) -> Option<Track> {
    // 资料库条目可跨歌单切换继续使用已更新的目录映射。歌单独有的歌曲需要携带目录 ID。
    if let Some(track) = library.get(item.track.id()) {
        return Some((*track).clone());
    }
    let Some(catalog) = item.catalog_song.as_ref() else {
        return (selected && item.can_resolve()).then(|| item.track.clone());
    };
    let id = TrackId::new(format!("apple-music:song:{catalog}")).ok()?;
    Some(
        Track::new(id, item.track.title())
            .ok()?
            .with_metadata(
                item.track.artist().map(str::to_owned),
                item.track.album().map(str::to_owned),
                item.track.duration(),
            )
            .with_artwork_url(item.track.artwork_url()),
    )
}

fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let first = words.next().and_then(|word| word.chars().next());
    let last = words.next_back().and_then(|word| word.chars().next());
    first
        .into_iter()
        .chain(last)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect()
}

pub(super) fn publish_login(ui: &AppWindow, s: &AccountSnapshot) {
    ui.set_native_sending(false);
    ui.set_native_feedback("".into());
    ui.set_account_restoring(s.phase == Phase::Restoring);
    ui.set_account_status(s.status.as_str().into());
    ui.set_signed_in(s.phase == Phase::SignedIn);
    let name = if s.phase == Phase::SignedIn {
        s.display_name.trim()
    } else {
        ""
    };
    ui.set_account_name(name.into());
    ui.set_account_initials(initials(name).into());
    ui.set_connecting(matches!(
        s.phase,
        Phase::Restoring | Phase::Authenticating | Phase::AwaitingChallenge | Phase::SigningOut
    ));
    ui.set_native_login_ready(s.login_ready);

    if let Some(challenge) = &s.challenge {
        ui.set_native_challenge_id(challenge.id.to_string().into());
        ui.set_native_challenge_kind(
            match challenge.kind {
                ChallengeKind::VerificationCode => "code",
                ChallengeKind::Credentials => "credentials",
                ChallengeKind::Dialog => "dialog",
            }
            .into(),
        );
        ui.set_native_challenge_title(challenge.title.as_str().into());
        ui.set_native_challenge_message(challenge.message.as_str().into());
        ui.set_native_choices(ModelRc::new(VecModel::from(
            challenge
                .choices
                .iter()
                .map(|s| slint::SharedString::from(s.as_str()))
                .collect::<Vec<_>>(),
        )));
    } else {
        ui.set_native_challenge_kind("".into());
        ui.set_native_challenge_id("".into());
        ui.set_native_challenge_title("".into());
        ui.set_native_challenge_message("".into());
        ui.set_native_choices(Default::default());
    }
    ui.set_native_login_visible(s.login_visible);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_uses_repaired_library_identity_even_after_leaving_the_playlist() {
        let track = Track::new(
            TrackId::new("apple-music:library-song:i.1").unwrap(),
            "曲目",
        )
        .unwrap()
        .with_metadata(
            Some("歌手".into()),
            Some("专辑".into()),
            Some(Duration::from_secs(42)),
        );
        let playlist = CloudTrack {
            track: track.clone(),
            catalog_song: Some("10".into()),
            links: Default::default(),
        };
        let repaired = CloudTrack {
            track: track.clone().with_artwork_url(Some("cover")),
            catalog_song: Some("20".into()),
            links: Default::default(),
        };
        let state = AccountSnapshot {
            library_songs: vec![repaired.clone()].into(),
            ..Default::default()
        };
        let versions = library_versions(&state);
        assert_eq!(
            playable_track(&playlist, &versions, false),
            Some(repaired.track)
        );
        let missing = CloudTrack {
            catalog_song: None,
            ..playlist
        };
        assert_eq!(
            playable_track(&missing, &Default::default(), true),
            Some(track)
        );
        assert!(playable_track(&missing, &Default::default(), false).is_none());
    }
}
