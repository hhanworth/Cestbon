//! 窗口操作、菜单路由与紧凑尺寸；播放操作复用应用回调。
use crate::AppWindow;
use slint::{ComponentHandle, LogicalSize, Model, ModelRc, SharedString, VecModel};
use std::{cell::Cell, rc::Rc};

pub fn wire(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.global::<crate::CloudLibrary>()
        .on_share_song(move |url| {
            if let Some(ui) = weak.upgrade() {
                ui.set_song_share_url(url);
            }
        });
    ui.on_favorite_playlist(|lists| {
        lists
            .iter()
            .find(|list| {
                !list.editable
                    && matches!(
                        list.name.trim().to_lowercase().as_str(),
                        "喜爱歌曲"
                            | "喜愛歌曲"
                            | "喜爱的歌曲"
                            | "喜愛的歌曲"
                            | "我的喜爱"
                            | "favorite songs"
                            | "favourite songs"
                    )
            })
            .map(|list| list.id)
            .unwrap_or_default()
    });
    ui.on_favorite_rows(|rows, favorites| {
        let ids = favorites
            .iter()
            .map(|song| song.id.to_string())
            .collect::<std::collections::HashSet<_>>();
        ModelRc::new(VecModel::from(
            rows.iter()
                .filter(|row| ids.contains(row.id.as_str()))
                .collect::<Vec<_>>(),
        ))
    });
    ui.on_cloud_order(|rows, query, sort| {
        let query = query.trim().to_lowercase();
        let mut matches: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty()
                    || [&row.title, &row.detail, &row.album]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&query))
            })
            .collect();
        if sort != 0 {
            matches.sort_by_cached_key(|(_, row)| match sort {
                2 => row.detail.to_lowercase(),
                3 => row.album.to_lowercase(),
                _ => row.title.to_lowercase(),
            });
        }
        ModelRc::new(VecModel::from(
            matches
                .into_iter()
                .map(|(i, _)| i as i32)
                .collect::<Vec<_>>(),
        ))
    });
    ui.on_playlist_artwork(|rows, id| {
        rows.iter()
            .find(|row| row.id == id)
            .map(|row| row.cover)
            .unwrap_or_default()
    });
    ui.on_filter_facets(|rows, query| {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return rows;
        }
        let matches = rows
            .iter()
            .filter(|row| {
                row.name.to_lowercase().contains(&query)
                    || row.artist.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        ModelRc::new(VecModel::from(matches))
    });
    ui.global::<crate::CloudLibrary>()
        .on_filter(|rows, query, editable| {
            let query = query.trim().to_lowercase();
            if query.is_empty() && !editable {
                return rows;
            }
            ModelRc::new(VecModel::from(
                rows.iter()
                    .filter(|row| {
                        (!editable || row.editable) && row.name.to_lowercase().contains(&query)
                    })
                    .collect::<Vec<_>>(),
            ))
        });
    ui.global::<crate::CloudLibrary>()
        .on_destinations(|rows, source| {
            ModelRc::new(VecModel::from(
                rows.iter()
                    .filter(|row| row.editable && row.id != source)
                    .collect::<Vec<_>>(),
            ))
        });
    ui.global::<crate::CloudLibrary>().on_details({
        let weak = ui.as_weak();
        move |id, title, artist, album, duration| {
            if let Some(ui) = weak.upgrade() {
                ui.set_track_detail_title(title);
                ui.set_track_detail_artist(artist);
                ui.set_track_detail_album(album);
                ui.set_track_detail_duration(duration);
                ui.set_track_detail_source("Apple Music".into());
                ui.set_track_detail_identity(id);
                ui.set_track_detail_open(true);
            }
        }
    });
    ui.on_selected_music_row(|rows, id| {
        if id.is_empty() {
            return Default::default();
        }
        rows.iter().find(|row| row.id == id).unwrap_or_default()
    });
    ui.on_selection_contains(|ids, id| ids.iter().any(|value| value == id));
    ui.on_selection_toggle(|ids, id| {
        let mut selected: Vec<SharedString> = ids.iter().collect();
        if selected.contains(&id) {
            selected.retain(|value| value != &id);
        } else {
            selected.push(id);
        }
        ModelRc::new(VecModel::from(selected))
    });
    let weak = ui.as_weak();
    ui.on_table_selection_range(move |page, first, last| {
        let Some(ui) = weak.upgrade() else {
            return ModelRc::default();
        };
        let rows = match page.as_str() {
            "queue" => ui.get_queue_rows(),
            "recent" => ui.get_recent_rows(),
            "recent-added" => ui.get_added_rows(),
            _ => ui.get_visible_library_rows(),
        };
        let selected: Vec<SharedString> = rows
            .iter()
            .enumerate()
            .filter(|(index, _)| *index as i32 >= first && *index as i32 <= last)
            .map(|(_, row)| row.id)
            .collect();
        ModelRc::new(VecModel::from(selected))
    });
    let weak = ui.as_weak();
    ui.on_menu_action(move |action| {
        let Some(ui) = weak.upgrade() else { return };
        if let Some(page) = action.strip_prefix("navigate:") {
            ui.invoke_navigate(page.into());
            return;
        }
        match action.as_str() {
            "about" | "shortcuts" => ui.set_dialog_kind(action),
            "quit" => ui.invoke_quit(),
            "choose-file" => ui.invoke_choose_file(),
            "choose-library" => ui.invoke_choose_library(),
            "rescan" => ui.invoke_rescan(),
            "sync-library" => ui.invoke_sync_library(),
            "focus-search" => {
                ui.invoke_navigate("apple".into());
                ui.set_search_focus_request(ui.get_search_focus_request().wrapping_add(1));
            }
            "clear-history" => ui.invoke_clear_history(),
            "clear-upcoming" => ui.invoke_clear_upcoming(),
            "play-current" => ui.invoke_play_current(),
            "pause" => ui.invoke_pause(),
            "stop" => ui.invoke_stop(),
            "next" => ui.invoke_next(),
            "previous" => ui.invoke_previous(),
            "shuffle-upcoming" => ui.invoke_shuffle_upcoming(),
            "cycle-repeat" => ui.invoke_cycle_repeat(),
            "choose-lyrics" => ui.invoke_choose_lyrics(),
            "clear-lyrics" => ui.invoke_clear_lyrics(),
            "account-action" => ui.invoke_account_action(),
            "refresh-cloud" => ui.invoke_refresh_cloud(),
            "volume-up" => ui.invoke_adjust_volume((ui.get_volume() + 0.05).min(1.)),
            "volume-down" => ui.invoke_adjust_volume((ui.get_volume() - 0.05).max(0.)),
            "volume-mute" => ui.invoke_adjust_volume(0.),
            "toggle-lyrics" => toggle_panel(&ui, "lyrics"),
            "toggle-queue" => toggle_panel(&ui, "queue"),
            "toggle-fullscreen" => ui.set_fullscreen_state(!ui.get_fullscreen_state()),
            "minimize" => ui.window().set_minimized(true),
            "mini-player" => {
                ui.invoke_navigate("now".into());
                ui.set_miniplayer_mode(true);
            }
            "toggle-theme" => {
                let enabled = !ui.get_light_theme();
                ui.set_light_theme(enabled);
                ui.invoke_change_theme(enabled);
            }
            "toggle-translations" => {
                let enabled = !ui.get_show_translations();
                ui.set_show_translations(enabled);
                ui.invoke_change_translations(enabled);
            }
            "toggle-reduced-motion" => ui.invoke_toggle_reduced_motion(!ui.get_reduced_motion()),
            "selection-all" => {
                let rows = match ui.get_page_id().as_str() {
                    "library" => ui.get_visible_library_rows(),
                    "queue" => ui.get_queue_rows(),
                    "recent" => ui.get_recent_rows(),
                    "recent-added" => ui.get_added_rows(),
                    _ => return,
                };
                let ids: Vec<SharedString> = rows.iter().map(|row| row.id).collect();
                ui.set_table_selected_ids(ModelRc::new(VecModel::from(ids)));
            }
            "selection-artist" | "selection-album" => {
                let row = ui.get_selected_song();
                if action == "selection-artist"
                    && !row.artist.is_empty()
                    && row.artist != "未知艺人"
                {
                    ui.invoke_local_detail("artist".into(), row.artist);
                } else if action == "selection-album"
                    && !row.album.is_empty()
                    && row.album != "未知专辑"
                {
                    ui.invoke_local_detail("album".into(), row.album);
                }
            }
            "selection-details" => {
                let selected = ui.get_selected_track_id();
                ui.invoke_show_track_details(if selected.is_empty() {
                    ui.get_current_id()
                } else {
                    selected
                });
            }
            "selection-play" => {
                if ui.get_selected_is_queue() {
                    ui.invoke_play_entry(ui.get_selected_track_id());
                } else {
                    ui.invoke_play_track(ui.get_selected_track_id());
                }
            }
            "selection-next" | "selection-enqueue" => {
                let selected = ui.get_table_selected_ids();
                if selected.row_count() > 0 && !ui.get_selected_is_queue() {
                    ui.invoke_enqueue_selection(selected, action == "selection-next");
                }
            }
            _ => ui.set_action_error(format!("当前操作不可用：{action}").into()),
        }
    });
    let full_size = Rc::new(Cell::new(None));
    let weak = ui.as_weak();
    ui.on_compact_mode(move |compact| {
        let Some(ui) = weak.upgrade() else { return };
        if compact {
            full_size.set(Some(ui.window().size()));
            // 等待窗口约束随紧凑模式更新后，再请求合成器调整大小。
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
                if let Some(ui) = weak.upgrade()
                    && ui.get_miniplayer_mode()
                {
                    ui.window().set_size(LogicalSize::new(
                        380.,
                        if ui.get_panel_id().is_empty() {
                            380.
                        } else {
                            600.
                        },
                    ));
                }
            });
        } else if let Some(size) = full_size.take() {
            ui.window().set_size(size);
        }
    });
    let weak = ui.as_weak();
    ui.on_compact_panel(move |shown| {
        let Some(ui) = weak.upgrade() else { return };
        if shown || ui.get_reduced_motion() {
            resize_mini_panel(&ui, shown);
        } else {
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(180), move || {
                if let Some(ui) = weak.upgrade()
                    && ui.get_panel_id().is_empty()
                {
                    resize_mini_panel(&ui, false);
                }
            });
        }
    });
}

fn resize_mini_panel(ui: &AppWindow, shown: bool) {
    if ui.get_miniplayer_mode() {
        let width = ui
            .window()
            .size()
            .to_logical(ui.window().scale_factor())
            .width;
        ui.window().set_size(LogicalSize::new(
            width,
            width + if shown { 220. } else { 0. },
        ));
    }
}

fn toggle_panel(ui: &AppWindow, panel: &str) {
    ui.set_panel_id(if ui.get_panel_id() == panel {
        "".into()
    } else {
        panel.into()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MusicRow;
    use std::cell::RefCell;

    #[test]
    fn selection_submenu_opens_the_actual_artist_and_album_and_ignores_removed_rows() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        wire(&ui);
        ui.set_page_id("library".into());
        ui.set_library_rows(ModelRc::new(VecModel::from(vec![MusicRow {
            id: "local:1".into(),
            artist: "测试艺人".into(),
            album: "测试专辑".into(),
            ..Default::default()
        }])));
        ui.set_table_selected_ids(ModelRc::new(VecModel::from(vec!["local:1".into()])));
        let actions = Rc::new(RefCell::new(Vec::new()));
        let sink = actions.clone();
        ui.on_local_detail(move |kind, name| {
            sink.borrow_mut().push((kind.to_string(), name.to_string()))
        });
        ui.invoke_menu_action("selection-artist".into());
        ui.invoke_menu_action("selection-album".into());
        ui.set_library_rows(Default::default());
        ui.invoke_menu_action("selection-album".into());
        assert_eq!(
            actions.borrow().as_slice(),
            &[
                ("artist".into(), "测试艺人".into()),
                ("album".into(), "测试专辑".into())
            ]
        );
    }

    #[test]
    fn menu_selection_uses_visible_order_and_preserves_duplicate_queue_ids() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        wire(&ui);
        let rows = |ids: &[&str]| {
            ModelRc::new(VecModel::from(
                ids.iter()
                    .map(|id| MusicRow {
                        id: (*id).into(),
                        title: "歌曲".into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        ui.set_page_id("library".into());
        ui.set_library_rows(rows(&["local:乙", "local:甲"]));
        let submitted = Rc::new(RefCell::new(Vec::new()));
        let capture = submitted.clone();
        ui.on_enqueue_selection(move |ids, next| {
            capture
                .borrow_mut()
                .push((ids.iter().collect::<Vec<_>>(), next))
        });
        ui.invoke_menu_action("selection-all".into());
        assert_eq!(ui.get_table_selected_ids().row_count(), 2);
        ui.invoke_menu_action("selection-next".into());
        assert_eq!(
            submitted.borrow()[0],
            (vec!["local:乙".into(), "local:甲".into()], true)
        );
        ui.set_page_id("queue".into());
        ui.set_queue_rows(rows(&["11", "13", "14"]));
        ui.invoke_menu_action("selection-all".into());
        assert_eq!(
            ui.get_table_selected_ids().iter().collect::<Vec<_>>(),
            vec!["11", "13", "14"]
        );
        assert!(ui.get_selected_is_queue());
        ui.invoke_menu_action("selection-next".into());
        assert_eq!(
            submitted.borrow().len(),
            1,
            "队列项身份不能当作歌曲身份批量入队"
        );
    }

    #[test]
    fn menu_panels_are_exclusive_and_search_requests_focus() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        wire(&ui);
        let weak = ui.as_weak();
        ui.on_navigate(move |page| weak.unwrap().set_page_id(page));
        ui.invoke_menu_action("toggle-lyrics".into());
        assert_eq!(ui.get_panel_id(), "lyrics");
        ui.invoke_menu_action("toggle-queue".into());
        assert_eq!(ui.get_panel_id(), "queue");
        ui.invoke_menu_action("toggle-queue".into());
        assert!(ui.get_panel_id().is_empty());
        ui.invoke_menu_action("focus-search".into());
        assert_eq!(ui.get_page_id(), "apple");
        assert_eq!(ui.get_search_focus_request(), 1);
        ui.invoke_menu_action("about".into());
        assert_eq!(ui.get_dialog_kind(), "about");
    }
}
