use crate::{AppWindow, CatalogRow, ResultSection};
use cestbon_application::{CatalogSearchState, CatalogService, CatalogSnapshot};
use cestbon_domain::{BrowseTarget, CatalogFailure, CatalogKind, SearchHit};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};
pub(crate) mod feeds;
mod search_history;

/// 已提交结果与正在输入的候选独立保留，建议请求不替换页面动作的数据源。
#[derive(Default)]
struct SearchPresentation {
    submitted_query: String,
    submitted_hits: Vec<SearchHit>,
    pending_submission: bool,
    loading: bool,
    detail_tracks: Vec<cestbon_domain::Track>,
}

fn publish_library_search(
    ui: &AppWindow,
    player: &cestbon_application::ApplicationService,
    query: &str,
) {
    ui.set_library_search_rows(crate::library_ui::update_rows(
        ui.get_library_search_rows(),
        player
            .search_library(query)
            .iter()
            .map(|track| crate::player_ui::row(track.id().to_string(), track))
            .collect(),
    ));
}

pub fn wire(
    ui: &AppWindow,
    service: CatalogService,
    player: cestbon_application::ApplicationService,
) -> Timer {
    ui.set_library_search_rows(ModelRc::new(VecModel::default()));
    let mut history = search_history::HistoryPresentation::wire(ui, &player);
    history.refresh(ui, &player.current_snapshot());
    let presentation = Rc::new(RefCell::new(SearchPresentation::default()));
    wire_collections(ui, &service, &player, presentation.clone());
    let local = player.clone();
    let weak = ui.as_weak();
    ui.on_search_library(move |query| {
        if let Some(ui) = weak.upgrade() {
            publish_library_search(&ui, &local, &query);
        }
    });
    let mut library = player.subscribe();
    let mut library_tracks = library.borrow_and_update().added.clone();
    let mut library_query = ui.get_catalog_query_text();
    publish_library_search(ui, &player, &library_query);
    let mut browse = service.collections.subscribe();
    browse.mark_changed();
    let cmd = service.clone();
    let weak = ui.as_weak();
    let submitted = presentation.clone();
    ui.on_search_catalog(move |q| {
        let query = q.trim().to_owned();
        {
            let mut state = submitted.borrow_mut();
            state.submitted_query.clone_from(&query);
            state.pending_submission = true;
            state.loading = !query.is_empty();
            state.submitted_hits.clear();
        }
        let result = cmd.try_search(q.to_string());
        if let Some(ui) = weak.upgrade() {
            ui.set_catalog_sections(ModelRc::default());
            ui.set_catalog_status(
                if query.is_empty() {
                    ""
                } else {
                    "正在搜索…"
                }
                .into(),
            );
            ui.set_catalog_failed(false);
            match result {
                Ok(()) => ui.set_action_error("".into()),
                Err(e) => {
                    let mut state = submitted.borrow_mut();
                    state.pending_submission = false;
                    state.loading = false;
                    ui.set_catalog_failed(true);
                    ui.set_catalog_status(format!("搜索失败：{e}").into());
                    ui.set_action_error(format!("搜索失败：{e}").into());
                }
            }
        }
    });
    let cmd = service.clone();
    let weak = ui.as_weak();
    let submitted = presentation.clone();
    ui.on_suggest_catalog(move |q| {
        let cancelled_loading = {
            let mut state = submitted.borrow_mut();
            state.pending_submission = false;
            std::mem::take(&mut state.loading)
        };
        let result = cmd.try_search(q.to_string());
        if let Some(ui) = weak.upgrade() {
            if cancelled_loading {
                ui.set_catalog_status("".into());
                ui.set_catalog_failed(false);
            }
            ui.set_catalog_suggestions(ModelRc::default());
            ui.set_catalog_suggestion_status(match result {
                Ok(()) if q.trim().is_empty() => "".into(),
                Ok(()) => "正在搜索…".into(),
                Err(e) => format!("搜索失败：{e}").into(),
            });
        }
    });
    let mut rx = service.subscribe();
    rx.mark_changed();
    let weak = ui.as_weak();
    let timer = Timer::default();
    let mut images = HashMap::new();
    let mut browse_images = HashMap::new();
    let mut last_target = None;
    let mut detail_query = slint::SharedString::default();
    let mut detail_sort = 0;
    let mut last_query = String::new();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if let Some(ui) = weak.upgrade() {
            let snapshot = library.borrow_and_update();
            history.refresh(&ui, &snapshot);
            let current = snapshot.added.clone();
            drop(snapshot);
            let query = ui.get_catalog_query_text();
            if query != library_query || !std::sync::Arc::ptr_eq(&current, &library_tracks) {
                publish_library_search(&ui, &player, &query);
                library_tracks = current;
                library_query = query;
            }
        }
        if let Some(ui) = weak.upgrade()
            && (matches!(browse.has_changed(), Ok(true))
                || detail_query != ui.get_browse_query()
                || detail_sort != ui.get_browse_sort_index())
        {
            let s = browse.borrow_and_update();
            if s.target != last_target {
                browse_images.clear();
                last_target.clone_from(&s.target);
                ui.set_browse_scroll_y(0.);
                ui.set_browse_query("".into());
                ui.set_browse_sort_index(0);
            }
            detail_query = ui.get_browse_query();
            let query = detail_query.trim().to_lowercase();
            detail_sort = ui.get_browse_sort_index();
            let mut visible: Vec<_> = s
                .rows
                .iter()
                .filter(|hit| {
                    query.is_empty()
                        || hit.title.to_lowercase().contains(&query)
                        || hit.subtitle.to_lowercase().contains(&query)
                        || hit.track.as_ref().is_some_and(|track| {
                            track
                                .album()
                                .is_some_and(|name| name.to_lowercase().contains(&query))
                        })
                })
                .collect();
            if detail_sort > 0 {
                visible.sort_by_cached_key(|hit| match detail_sort {
                    2 => hit
                        .track
                        .as_ref()
                        .and_then(|track| track.artist())
                        .unwrap_or(&hit.subtitle)
                        .to_lowercase(),
                    3 => hit
                        .track
                        .as_ref()
                        .and_then(|track| track.album())
                        .unwrap_or("")
                        .to_lowercase(),
                    _ => hit.title.to_lowercase(),
                });
            }
            ui.set_browse_id(match &s.target {
                Some(
                    BrowseTarget::Album(id) | BrowseTarget::Playlist(id) | BrowseTarget::Artist(id),
                ) => id.as_str().into(),
                _ => Default::default(),
            });
            ui.set_browse_playlist(matches!(s.target, Some(BrowseTarget::Playlist(_))));
            ui.set_browse_album(matches!(s.target, Some(BrowseTarget::Album(_))));
            ui.set_browse_share_url(
                s.header
                    .as_ref()
                    .and_then(|card| {
                        card.share_url.as_deref().or_else(|| {
                            card.resource
                                .as_ref()
                                .and_then(|hit| hit.share_url.as_deref())
                        })
                    })
                    .unwrap_or("")
                    .into(),
            );
            ui.set_browse_track_artists(ModelRc::new(VecModel::from(
                visible
                    .iter()
                    .map(|hit| {
                        hit.track
                            .as_ref()
                            .and_then(|t| t.artist())
                            .unwrap_or("")
                            .into()
                    })
                    .collect::<Vec<slint::SharedString>>(),
            )));
            ui.set_browse_track_albums(ModelRc::new(VecModel::from(
                visible
                    .iter()
                    .map(|hit| {
                        hit.track
                            .as_ref()
                            .and_then(|t| t.album())
                            .unwrap_or("")
                            .into()
                    })
                    .collect::<Vec<slint::SharedString>>(),
            )));
            ui.set_browse_related_sections(feeds::page_model(
                &s.related,
                &mut browse_images,
                ui.get_browse_related_sections(),
            ));
            ui.set_browse_metadata(s.metadata.as_str().into());
            ui.set_browse_wide_artist(s.artist_banner_url.is_some());
            ui.set_browse_artist_banner(match (&s.artist_banner_url, &s.artist_banner) {
                (Some(url), Some(image)) => cached_image(url, image, &mut browse_images),
                _ => slint::Image::default(),
            });
            ui.set_browse_editorial(matches!(s.target, Some(BrowseTarget::Editorial(_))));
            ui.set_browse_footer(s.footer.as_str().into());
            ui.set_browse_artist(matches!(s.target, Some(BrowseTarget::Artist(_))));
            ui.set_browse_stations(matches!(s.target, Some(BrowseTarget::Stations(_))));
            ui.set_browse_backdrop(
                s.backdrop
                    .as_deref()
                    .and_then(parse_color)
                    .unwrap_or(slint::Color::from_argb_u8(0, 0, 0, 0)),
            );
            ui.set_browse_title(s.title.as_str().into());
            ui.set_browse_artist_id(
                s.artist_link
                    .as_ref()
                    .map_or("", |(id, _)| id.as_str())
                    .into(),
            );
            ui.set_browse_subtitle(
                s.artist_link
                    .as_ref()
                    .map(|(_, title)| title.as_str())
                    .or_else(|| s.header.as_ref().map(|card| card.subtitle.as_str()))
                    .unwrap_or("")
                    .into(),
            );
            ui.set_browse_description(
                s.header
                    .as_ref()
                    .map_or("", |card| card.description.as_str())
                    .into(),
            );
            ui.set_browse_cover(
                s.header
                    .as_ref()
                    .and_then(|card| card.resource.as_ref())
                    .map_or_else(slint::Image::default, |hit| cover(hit, &mut browse_images)),
            );
            ui.set_browse_durations(ModelRc::new(VecModel::from(
                visible
                    .iter()
                    .map(|hit| {
                        hit.track
                            .as_ref()
                            .and_then(|track| track.duration())
                            .map_or_else(String::new, |duration| {
                                let seconds = duration.as_secs();
                                format!("{}:{:02}", seconds / 60, seconds % 60)
                            })
                            .into()
                    })
                    .collect::<Vec<slint::SharedString>>(),
            )));
            ui.set_browse_loading(s.state == CatalogSearchState::Loading);
            ui.set_browse_failed(matches!(s.state, CatalogSearchState::Failed(_)));
            ui.set_browse_more(s.next_offset.is_some());
            ui.set_browse_status(
                match &s.state {
                    CatalogSearchState::Failed(e) => e.to_string(),
                    CatalogSearchState::Ready => format!("{} 项", s.rows.len()),
                    _ => String::new(),
                }
                .into(),
            );
            if s.target == Some(BrowseTarget::Discovery) {
                presentation.borrow_mut().detail_tracks.clear();
                publish_sections(&ui, sections(&s.rows, &mut browse_images, true), true);
            } else {
                presentation.borrow_mut().detail_tracks =
                    visible.iter().filter_map(|hit| queue_track(hit)).collect();
                ui.set_browse_rows(crate::library_ui::update_rows(
                    ui.get_browse_rows(),
                    visible
                        .iter()
                        .map(|hit| row(hit, cover(hit, &mut browse_images)))
                        .collect(),
                ));
            }
        }
        if !matches!(rx.has_changed(), Ok(true)) {
            return;
        }
        let s = rx.borrow_and_update();
        let Some(ui) = weak.upgrade() else { return };
        if s.query != last_query || s.hits.is_empty() {
            images.clear();
            last_query.clone_from(&s.query);
        }
        if s.query == ui.get_catalog_query_text().trim() {
            ui.set_catalog_suggestion_status(status_text(&s).into());
            ui.set_catalog_suggestions(crate::library_ui::update_rows(
                ui.get_catalog_suggestions(),
                suggestion_hits(&s.hits)
                    .into_iter()
                    .map(|hit| row(hit, cover(hit, &mut images)))
                    .collect(),
            ));
        }
        let mut displayed = presentation.borrow_mut();
        if displayed.pending_submission && displayed.submitted_query == s.query {
            displayed.loading = s.state == CatalogSearchState::Loading;
            displayed.submitted_hits.clone_from(&s.hits);
            ui.set_catalog_status(status_text(&s).into());
            ui.set_catalog_failed(matches!(s.state, CatalogSearchState::Failed(_)));
            publish_sections(&ui, sections(&s.hits, &mut images, false), false);
        }
    });
    timer
}

pub fn wire_feeds(
    ui: &AppWindow,
    service: &CatalogService,
    player: &cestbon_application::ApplicationService,
    handle: &tokio::runtime::Handle,
) -> Timer {
    let weak = ui.as_weak();
    let executor = handle.clone();
    let stream_player = player.clone();
    ui.global::<crate::PlaybackModes>().on_stream(move |open| {
        let Some(ui) = weak.upgrade() else { return };
        let url = ui.global::<crate::PlaybackModes>().get_stream_url();
        let _ = stream_player.try_dispatch(cestbon_application::LocalCommand::DismissStream);
        if !open || !url.starts_with("https://music.apple.com/") {
            return;
        }
        let weak = ui.as_weak();
        let player = stream_player.clone();
        executor.spawn(async move {
            let Ok(uri) = url.parse() else { return };
            let result = ashpd::desktop::open_uri::OpenFileRequest::default()
                .ask(false)
                .send_uri(&uri)
                .await
                .and_then(|r| r.response());
            if result.is_ok() {
                let _ = player.try_dispatch(cestbon_application::LocalCommand::Pause);
            } else {
                let _ = weak.upgrade_in_event_loop(|ui| {
                    ui.set_action_error("无法打开 Apple Music，请检查默认浏览器。".into())
                });
            }
        });
    });
    let weak = ui.as_weak();
    let artists = service.collections.clone();
    ui.global::<crate::CloudLibrary>()
        .on_show_artist(move |id, name| {
            let Some(ui) = weak.upgrade() else { return };
            if id.is_empty() {
                return;
            }
            if ui.get_page_id() != "catalog-detail" {
                ui.set_catalog_return_page(ui.get_page_id());
            }
            let card = cestbon_domain::FeedCard {
                title: name.into(),
                share_url: Some(format!("https://music.apple.com/artist/{id}")),
                ..Default::default()
            };
            match artists.open_card(BrowseTarget::Artist(id.into()), card) {
                Ok(()) => ui.invoke_navigate("catalog-detail".into()),
                Err(error) => ui.set_action_error(error.to_string().into()),
            }
        });
    let collections = service.clone();
    let executor = handle.clone();
    let target_player = player.clone();
    let weak = ui.as_weak();
    ui.global::<crate::CloudLibrary>()
        .on_play_collection(move |kind, id, action| {
            let Some(ui) = weak.upgrade() else { return };
            if id.starts_with("album:") {
                ui.invoke_open_facet(action, id);
                return;
            }
            let target = match kind.as_str() {
                "专辑" => BrowseTarget::Album(id.into()),
                "播放列表" => BrowseTarget::Playlist(id.into()),
                _ => return,
            };
            let service = collections.clone();
            let player = target_player.clone();
            let weak = ui.as_weak();
            let action = action.to_string();
            executor.spawn(async move {
                let result = service.collection_tracks(target).await;
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let Ok(tracks) = result else {
                        ui.set_action_error("无法读取集合中的歌曲，请稍后重试。".into());
                        return;
                    };
                    let command = match action.as_str() {
                        "play" => {
                            cestbon_application::LocalCommand::PlayTracks { tracks, first: 0 }
                        }
                        "shuffle" => cestbon_application::LocalCommand::PlayShuffled(tracks),
                        _ => cestbon_application::LocalCommand::QueueTracks {
                            tracks,
                            next: action == "next",
                        },
                    };
                    ui.set_action_error(
                        player
                            .try_dispatch(command)
                            .err()
                            .map_or_else(String::new, |e| e.to_string())
                            .into(),
                    );
                });
            });
        });
    let mut feeds = feeds::wire(ui, service, player, handle);
    // 导航已恢复，首屏封面读取可以与窗口初始化并行。
    feeds.update(ui);
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if let Some(ui) = weak.upgrade() {
            feeds.update(&ui);
        }
    });
    timer
}

fn publish_sections(ui: &AppWindow, mut rows: Vec<ResultSection>, discovery: bool) {
    use slint::Model;
    let model = if discovery {
        ui.get_discovery_sections()
    } else {
        ui.get_catalog_sections()
    };
    for (index, section) in rows.iter_mut().enumerate() {
        if let Some(old) = model.row_data(index)
            && old.name == section.name
            && old.top == section.top
            && old.shelf == section.shelf
        {
            section.items =
                crate::library_ui::update_rows(old.items, section.items.iter().collect());
        }
    }
    let model = crate::library_ui::update_rows(model, rows);
    if discovery {
        ui.set_discovery_sections(model);
    } else {
        ui.set_catalog_sections(model);
    }
}
type ImageCache = HashMap<String, (std::sync::Arc<cestbon_domain::Thumbnail>, slint::Image)>;

fn cached_image(
    url: &str,
    thumbnail: &std::sync::Arc<cestbon_domain::Thumbnail>,
    images: &mut ImageCache,
) -> slint::Image {
    if let Some((pixels, image)) = images.get(url)
        && (std::sync::Arc::ptr_eq(pixels, thumbnail) || pixels == thumbnail)
    {
        return image.clone();
    }
    let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
        &thumbnail.rgba,
        thumbnail.width,
        thumbnail.height,
    ));
    images.insert(url.into(), (thumbnail.clone(), image.clone()));
    image
}

fn queue_track(hit: &SearchHit) -> Option<cestbon_domain::Track> {
    Some(
        hit.track
            .clone()?
            .with_artwork_url(hit.artwork_url.as_deref()),
    )
}

fn cover(hit: &SearchHit, images: &mut ImageCache) -> slint::Image {
    let (Some(url), Some(thumbnail)) = (&hit.artwork_url, &hit.artwork) else {
        return slint::Image::default();
    };
    cached_image(url, thumbnail, images)
}

fn sections(hits: &[SearchHit], images: &mut ImageCache, discovery: bool) -> Vec<ResultSection> {
    ordered_groups(hits, discovery)
        .into_iter()
        .map(|group| {
            let first = group[0];
            let name = if discovery {
                match first.kind {
                    CatalogKind::Album => "热门专辑",
                    CatalogKind::Playlist => "热门歌单",
                    _ => "热门歌曲",
                }
            } else if first.top {
                "最佳结果"
            } else {
                kind(first.kind)
            };
            let top = !discovery && first.top;
            ResultSection {
                name: name.into(),
                top,
                shelf: !top && first.kind != CatalogKind::Song,
                items: ModelRc::new(VecModel::from(
                    group
                        .iter()
                        .map(|hit| row(hit, cover(hit, images)))
                        .collect::<Vec<_>>(),
                )),
            }
        })
        .collect()
}

fn ordered_groups(hits: &[SearchHit], discovery: bool) -> Vec<Vec<&SearchHit>> {
    let kinds = if discovery {
        [
            CatalogKind::Album,
            CatalogKind::Playlist,
            CatalogKind::Song,
            CatalogKind::Artist,
            CatalogKind::Station,
        ]
    } else {
        [
            CatalogKind::Artist,
            CatalogKind::Album,
            CatalogKind::Song,
            CatalogKind::Playlist,
            CatalogKind::Station,
        ]
    };
    let mut groups = Vec::new();
    if !discovery {
        let top: Vec<_> = hits.iter().filter(|hit| hit.top).take(8).collect();
        if !top.is_empty() {
            groups.push(top);
        }
    }
    for kind in kinds {
        let group: Vec<_> = hits
            .iter()
            .filter(|hit| hit.kind == kind && (!hit.top || discovery))
            .collect();
        if !group.is_empty() {
            groups.push(group);
        }
    }
    groups
}

fn suggestion_hits(hits: &[SearchHit]) -> Vec<&SearchHit> {
    let mut suggestions = Vec::<&SearchHit>::new();
    for hit in hits
        .iter()
        .filter(|hit| hit.top)
        .chain(hits.iter().filter(|hit| !hit.top))
    {
        if !suggestions
            .iter()
            .any(|old| old.kind == hit.kind && old.external_id == hit.external_id)
        {
            suggestions.push(hit);
            if suggestions.len() == 8 {
                break;
            }
        }
    }
    suggestions
}
pub fn kind(k: CatalogKind) -> &'static str {
    match k {
        CatalogKind::Song => "歌曲",
        CatalogKind::Album => "专辑",
        CatalogKind::Artist => "艺人",
        CatalogKind::Playlist => "播放列表",
        CatalogKind::Station => "电台",
    }
}
fn row(hit: &SearchHit, cover: slint::Image) -> CatalogRow {
    CatalogRow {
        id: hit.external_id.as_str().into(),
        title: hit.title.as_str().into(),
        kind: kind(hit.kind).into(),
        detail: hit.subtitle.as_str().into(),
        share_url: hit.share_url.as_deref().unwrap_or("").into(),
        cover,
    }
}
fn status_text(s: &CatalogSnapshot) -> String {
    match &s.state {
        CatalogSearchState::Idle => String::new(),
        CatalogSearchState::Loading => "正在搜索…".into(),
        CatalogSearchState::Ready if s.hits.is_empty() => "没有找到结果".into(),
        CatalogSearchState::Ready if s.cover_errors > 0 => "部分封面未能载入".into(),
        CatalogSearchState::Ready => String::new(),
        CatalogSearchState::Failed(e) => match e {
            CatalogFailure::Unauthorized => "Apple 拒绝了网页目录凭据，请稍后重试。".into(),
            CatalogFailure::RateLimited { retry_after } => format!(
                "请求过于频繁，请在 {} 秒后重试。",
                retry_after.map_or(1, |d| d.as_secs().max(1))
            ),
            CatalogFailure::TimedOut => "搜索超时，请重试。".into(),
            CatalogFailure::InvalidResponse => "Apple Music 响应无效，请稍后重试。".into(),
            CatalogFailure::InvalidQuery => "关键词过长，请缩短关键词。".into(),
            CatalogFailure::Unavailable => "无法连接 Apple Music，请检查网络与地区设置。".into(),
        },
    }
}

pub(crate) fn parse_color(value: &str) -> Option<slint::Color> {
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 {
        return None;
    }
    let rgb = u32::from_str_radix(value, 16).ok()?;
    Some(slint::Color::from_rgb_u8(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
    ))
}

fn wire_collections(
    ui: &AppWindow,
    catalog: &CatalogService,
    player: &cestbon_application::ApplicationService,
    presentation: Rc<RefCell<SearchPresentation>>,
) {
    let c = catalog.clone();
    let weak = ui.as_weak();
    let charts = catalog.collections.clone();
    let chart_ui = ui.as_weak();
    ui.on_browse_charts(move || {
        if let Some(ui) = chart_ui.upgrade() {
            ui.set_catalog_return_page(ui.get_page_id());
            match charts.open(BrowseTarget::Charts, "地区歌曲榜".into()) {
                Ok(()) => ui.invoke_navigate("catalog-detail".into()),
                Err(e) => ui.set_action_error(e.to_string().into()),
            }
        }
    });
    let playback = player.clone();
    let presented = presentation.clone();
    let detail_ui = ui.as_weak();
    ui.on_browse_play_row(move |index, id| {
        let Some(ui) = detail_ui.upgrade() else {
            return;
        };
        let displayed = presented.borrow();
        let first = index as usize;
        if !displayed.detail_tracks.get(first).is_some_and(|track| {
            track.id().as_str().strip_prefix("apple-music:song:") == Some(id.as_str())
        }) {
            ui.set_action_error("歌曲列表已更新，请重新选择。".into());
            return;
        }
        let result = playback.try_dispatch(cestbon_application::LocalCommand::PlayTracks {
            tracks: displayed.detail_tracks.clone(),
            first,
        });
        ui.set_action_error(
            result
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default()
                .into(),
        );
    });
    let playback = player.clone();
    let presented = presentation.clone();
    ui.on_browse_open(move |category, id| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if category == "电台" {
            ui.global::<crate::CloudLibrary>()
                .invoke_play_station(category, id);
            return;
        }
        let snapshot = c.snapshot();
        let browse = c.collections.subscribe();
        let detail = browse.borrow();
        let online = c.feeds.snapshot();
        let origin = if matches!(ui.get_page_id().as_str(), "catalog-detail" | "discover") {
            &*detail.rows
        } else {
            &*snapshot.hits
        };
        let displayed = presented.borrow();
        let Some(hit) = origin
            .iter()
            .chain(
                detail
                    .related
                    .sections
                    .iter()
                    .flat_map(|section| &section.items)
                    .filter_map(|card| card.resource.as_ref()),
            )
            .chain(displayed.submitted_hits.iter())
            .chain(
                online
                    .page
                    .sections
                    .iter()
                    .flat_map(|s| &s.items)
                    .filter_map(|card| card.resource.as_ref()),
            )
            .find(|h| kind(h.kind) == category.as_str() && h.external_id == id.as_str())
        else {
            return;
        };
        if hit.kind == CatalogKind::Song {
            let Some(track) = queue_track(hit) else {
                ui.set_action_error("这首歌曲缺少播放所需的目录信息。".into());
                return;
            };
            let command = cestbon_application::LocalCommand::PlaySource(track);
            match playback.try_dispatch(command) {
                Ok(()) => ui.set_action_error("".into()),
                Err(error) => ui.set_action_error(error.to_string().into()),
            }
            return;
        }
        let target = match hit.kind {
            CatalogKind::Album => BrowseTarget::Album(id.into()),
            CatalogKind::Artist => BrowseTarget::Artist(id.into()),
            CatalogKind::Playlist => BrowseTarget::Playlist(id.into()),
            _ => return,
        };
        if ui.get_page_id() != "catalog-detail" {
            ui.set_catalog_return_page(ui.get_page_id());
        }
        let card = online
            .page
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .find(|card| {
                card.resource
                    .as_ref()
                    .is_some_and(|r| r.kind == hit.kind && r.external_id == hit.external_id)
            })
            .cloned()
            .unwrap_or_else(|| cestbon_domain::FeedCard {
                title: hit.title.clone(),
                subtitle: hit.subtitle.clone(),
                artwork: hit.artwork.clone(),
                artwork_url: hit.artwork_url.clone(),
                resource: Some(hit.clone()),
                ..Default::default()
            });
        drop(detail);
        match c.collections.open_card(target, card) {
            Ok(()) => ui.invoke_navigate("catalog-detail".into()),
            Err(e) => ui.set_action_error(e.to_string().into()),
        }
    });
    for in_detail in [false, true] {
        let c = catalog.clone();
        let local = player.clone();
        let weak = ui.as_weak();
        let presented = presentation.clone();
        let queue = move |id: slint::SharedString, next: bool| {
            let rows = if in_detail {
                c.collections.subscribe().borrow().rows.clone()
            } else {
                let mut hits = c.snapshot().hits;
                hits.extend(presented.borrow().submitted_hits.iter().cloned());
                hits.into()
            };
            let tracks = if in_detail && id.is_empty() {
                presented.borrow().detail_tracks.clone()
            } else {
                rows.iter()
                    .filter(|h| id.is_empty() || h.external_id == id.as_str())
                    .filter_map(queue_track)
                    .take(if id.is_empty() { usize::MAX } else { 1 })
                    .collect::<Vec<_>>()
            };
            if tracks.is_empty() {
                return;
            }
            let result =
                local.try_dispatch(cestbon_application::LocalCommand::QueueTracks { tracks, next });
            if let Some(ui) = weak.upgrade() {
                match result {
                    Ok(()) => ui.set_action_error("".into()),
                    Err(e) => ui.set_action_error(e.to_string().into()),
                }
            }
        };
        if in_detail {
            ui.on_browse_queue(queue)
        } else {
            ui.on_enqueue_hit(queue)
        }
    }
    let c = catalog.collections.clone();
    let weak = ui.as_weak();
    ui.on_browse_related_open(move |key| {
        let snapshot = c.subscribe().borrow().clone();
        if let Some(card) = snapshot
            .related
            .sections
            .iter()
            .flat_map(|section| &section.items)
            .find(|card| card.key == key.as_str())
            && let Some(ui) = weak.upgrade()
        {
            if let Some(hit) = &card.resource {
                ui.invoke_browse_open(kind(hit.kind).into(), hit.external_id.as_str().into());
            } else if let Some(url) = &card.page_url {
                ui.invoke_feed_open_page(url.as_str().into(), card.title.as_str().into());
            }
        }
    });
    let c = catalog.collections.clone();
    let local = player.clone();
    let weak = ui.as_weak();
    ui.on_browse_related_queue(move |key, next| {
        let snapshot = c.subscribe().borrow().clone();
        if let Some(track) = snapshot
            .related
            .sections
            .iter()
            .flat_map(|section| &section.items)
            .find(|card| card.key == key.as_str())
            .and_then(|card| card.resource.as_ref())
            .and_then(queue_track)
        {
            let result = local.try_dispatch(cestbon_application::LocalCommand::QueueTracks {
                tracks: vec![track],
                next,
            });
            if let Some(ui) = weak.upgrade() {
                ui.set_action_error(
                    result
                        .err()
                        .map_or(String::new(), |error| error.to_string())
                        .into(),
                );
            }
        }
    });
    let c = catalog.collections.clone();
    let weak = ui.as_weak();
    ui.on_browse_artist_play(move || {
        let snapshot = c.subscribe().borrow().clone();
        if let Some(BrowseTarget::Artist(id)) = &snapshot.target
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<crate::CloudLibrary>()
                .invoke_play_station("艺人".into(), id.as_str().into());
        }
    });
    let local = player.clone();
    let weak = ui.as_weak();
    ui.on_browse_shuffle(move || {
        let tracks = presentation.borrow().detail_tracks.clone();
        if tracks.is_empty() {
            return;
        }
        let result = local.try_dispatch(cestbon_application::LocalCommand::PlayShuffled(tracks));
        if let Some(ui) = weak.upgrade() {
            ui.set_action_error(
                result
                    .err()
                    .map_or(String::new(), |error| error.to_string())
                    .into(),
            );
        }
    });
    let c = catalog.collections.clone();
    let weak = ui.as_weak();
    ui.on_browse_back(move || {
        if let Some(ui) = weak.upgrade() {
            let snapshot = c.subscribe();
            let (has_parent, from_discovery) = {
                let page = snapshot.borrow();
                (
                    page.has_parent,
                    page.parent_target == Some(BrowseTarget::Discovery),
                )
            };
            if has_parent {
                if let Err(e) = c.back() {
                    ui.set_action_error(e.to_string().into());
                } else if from_discovery {
                    ui.set_page_id("discover".into());
                    ui.set_page_title("新发现".into());
                }
            } else {
                ui.invoke_navigate(ui.get_catalog_return_page());
            }
        }
    });
    let c = catalog.collections.clone();
    let weak = ui.as_weak();
    ui.on_browse_more_items(move || {
        if let Err(e) = c.more()
            && let Some(ui) = weak.upgrade()
        {
            ui.set_action_error(e.to_string().into());
        }
    });
    let c = catalog.collections.clone();
    let weak = ui.as_weak();
    ui.on_search_stations(move |q| {
        let term = q.trim();
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_page_id() != "catalog-detail" {
            ui.set_catalog_return_page(ui.get_page_id());
        }
        match c.open(
            BrowseTarget::Stations(if term.is_empty() {
                "Apple Music".to_owned()
            } else {
                term.to_owned()
            }),
            "电台目录".into(),
        ) {
            Ok(()) => ui.invoke_navigate("catalog-detail".into()),
            Err(e) => ui.set_action_error(e.to_string().into()),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(kind: CatalogKind, id: &str, top: bool) -> SearchHit {
        SearchHit {
            kind,
            external_id: id.into(),
            title: id.into(),
            subtitle: String::new(),
            track: None,
            top,
            share_url: None,
            artwork_url: None,
            artwork: None,
        }
    }

    #[test]
    fn image_cache_reuses_equal_pixels_and_replaces_changed_pixels_at_the_same_url() {
        i_slint_backend_testing::init_no_event_loop();
        let mut images = ImageCache::new();
        let pixels = std::sync::Arc::new(cestbon_domain::Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![20, 40, 60, 255],
        });
        let first = cached_image("cover", &pixels, &mut images);
        let equal = std::sync::Arc::new(cestbon_domain::Thumbnail {
            width: 1,
            height: 1,
            rgba: pixels.rgba.clone(),
        });
        assert_eq!(cached_image("cover", &equal, &mut images), first);
        let changed = std::sync::Arc::new(cestbon_domain::Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![90, 40, 60, 255],
        });
        let next = cached_image("cover", &changed, &mut images);
        assert_ne!(next, first);
        assert_eq!(next.to_rgba8().unwrap().as_bytes(), changed.rgba.as_slice());
    }

    #[test]
    fn search_sections_follow_reference_order_without_changing_ranking() {
        let hits = vec![
            hit(CatalogKind::Song, "歌曲乙", false),
            hit(CatalogKind::Album, "专辑", false),
            hit(CatalogKind::Song, "歌曲甲", true),
            hit(CatalogKind::Artist, "艺人", false),
            hit(CatalogKind::Song, "歌曲甲", false),
            hit(CatalogKind::Playlist, "歌单", false),
        ];
        let groups = ordered_groups(&hits, false);
        assert_eq!(groups.len(), 5);
        assert!(groups[0][0].top);
        assert_eq!(groups[1][0].kind, CatalogKind::Artist);
        assert_eq!(groups[2][0].kind, CatalogKind::Album);
        assert_eq!(
            groups[3]
                .iter()
                .map(|hit| hit.external_id.as_str())
                .collect::<Vec<_>>(),
            ["歌曲乙", "歌曲甲"]
        );
        assert_eq!(groups[4][0].kind, CatalogKind::Playlist);
    }

    #[test]
    fn suggestions_deduplicate_by_kind_and_id_and_keep_top_first() {
        let hits = vec![
            hit(CatalogKind::Song, "相同编号", false),
            hit(CatalogKind::Song, "相同编号", true),
            hit(CatalogKind::Album, "相同编号", false),
            hit(CatalogKind::Song, "另一首", false),
        ];
        let suggestions = suggestion_hits(&hits);
        assert_eq!(suggestions.len(), 3);
        assert!(suggestions[0].top);
        assert_eq!(suggestions[1].kind, CatalogKind::Album);
        assert_eq!(suggestions[2].external_id, "另一首");
    }

    #[test]
    fn suggestions_are_bounded_and_empty_input_has_no_placeholder_results() {
        assert!(suggestion_hits(&[]).is_empty());
        assert!(ordered_groups(&[], false).is_empty());
        let hits = (0..20)
            .map(|i| hit(CatalogKind::Song, &i.to_string(), false))
            .collect::<Vec<_>>();
        assert_eq!(suggestion_hits(&hits).len(), 8);
    }

    #[test]
    fn discovery_preserves_its_album_playlist_song_order() {
        let hits = vec![
            hit(CatalogKind::Song, "歌曲", false),
            hit(CatalogKind::Playlist, "歌单", false),
            hit(CatalogKind::Album, "专辑", false),
        ];
        let groups = ordered_groups(&hits, true);
        assert_eq!(
            groups.iter().map(|group| group[0].kind).collect::<Vec<_>>(),
            [CatalogKind::Album, CatalogKind::Playlist, CatalogKind::Song]
        );
    }
}
