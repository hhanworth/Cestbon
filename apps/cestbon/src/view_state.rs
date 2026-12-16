use crate::AppWindow;
use cestbon_config::LibraryView;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer};
use std::time::Duration;

fn ordinary_page(page: &str) -> &str {
    match page {
        "home" | "discover" | "radio" | "apple" | "library" | "local-albums" | "local-artists"
        | "recent-added" | "recent" | "saved" | "local-detail" | "lists" => page,
        _ => "home",
    }
}

fn online(page: &str) -> bool {
    matches!(page, "home" | "discover" | "radio" | "apple")
}

fn selected_name(options: ModelRc<SharedString>, index: i32) -> Option<String> {
    (index > 0)
        .then(|| options.row_data(index as usize))
        .flatten()
        .map(|name| name.to_string())
}

// 低两位保存列，第三位保存方向，兼容已有的升序值。
fn sort_code(ui: &AppWindow) -> i32 {
    ui.get_sort_index() + if ui.get_sort_descending() { 4 } else { 0 }
}

pub fn capture(ui: &AppWindow) -> LibraryView {
    let mut page = if ui.get_page_id() == "now" {
        ui.get_now_return_page().to_string()
    } else {
        ui.get_page_id().to_string()
    };
    page = ordinary_page(&page).to_owned();
    if page == "local-detail" && ui.get_local_detail_facet_id().is_empty() {
        page = ordinary_page(ui.get_local_detail_parent().as_str()).to_owned();
    }
    LibraryView {
        scroll_y: (if online(&page) {
            ui.get_online_scroll_y()
        } else {
            ui.get_library_scroll_y()
        })
        .min(0.)
        .round() as i32,
        secondary_scroll_y: ui.get_library_secondary_scroll_y().min(0.).round() as i32,
        page,
        query: ui.get_local_query().to_string(),
        facet_query: ui.get_facet_query().to_string(),
        sort: sort_code(ui),
        artist_filter: selected_name(ui.get_artist_options(), ui.get_artist_index()),
        album_filter: selected_name(ui.get_album_options(), ui.get_album_index()),
        artist_id: ui.get_selected_artist_id().to_string(),
        album_id: ui.get_local_detail_facet_id().to_string(),
        cloud_id: ui.get_cloud_id().to_string(),
    }
}

struct Restore {
    saved: LibraryView,
    revision: i32,
    expected_page: String,
    selection_restored: bool,
    layout_ready: bool,
    settled_seen: bool,
    artist_filter: bool,
    album_filter: bool,
}

impl Restore {
    fn begin(ui: &AppWindow, mut saved: LibraryView) -> Self {
        saved.page = ordinary_page(&saved.page).to_owned();
        if saved.page == "lists" && saved.cloud_id.is_empty() {
            saved.page = "saved".into();
        }
        saved.sort = saved.sort.clamp(0, 7);
        let page = if saved.page == "local-detail" {
            "local-albums"
        } else {
            &saved.page
        };
        ui.set_local_query(saved.query.as_str().into());
        ui.invoke_search(saved.query.as_str().into());
        ui.set_facet_query(saved.facet_query.as_str().into());
        ui.set_sort_index(saved.sort % 4);
        ui.set_sort_descending(saved.sort >= 4);
        ui.invoke_sort_tracks(saved.sort);
        ui.invoke_navigate(page.into());
        Self {
            revision: ui.get_navigation_revision(),
            expected_page: page.into(),
            selection_restored: false,
            layout_ready: false,
            settled_seen: false,
            artist_filter: saved.artist_filter.is_none(),
            album_filter: saved.album_filter.is_none(),
            saved,
        }
    }

    fn tick(&mut self, ui: &AppWindow) -> bool {
        if ui.get_navigation_revision() != self.revision
            || ui.get_page_id() != self.expected_page
            || ui.get_local_query() != self.saved.query
            || ui.get_facet_query() != self.saved.facet_query
            || sort_code(ui) != self.saved.sort
        {
            return false;
        }
        let settled = ui.get_library_restored() && ui.get_local_library_restored();
        if settled && !self.settled_seen {
            self.settled_seen = true;
            return true;
        }
        if !self.artist_filter
            && let Some((index, name)) = option(
                &ui.get_artist_options(),
                self.saved.artist_filter.as_deref(),
            )
        {
            ui.set_artist_index(index);
            ui.invoke_select_artist(false, name);
            self.artist_filter = true;
        }
        if !self.album_filter
            && let Some((index, name)) =
                option(&ui.get_album_options(), self.saved.album_filter.as_deref())
        {
            ui.set_album_index(index);
            ui.invoke_select_album(false, name);
            self.album_filter = true;
        }
        if settled {
            if !self.artist_filter {
                ui.set_artist_index(0);
                ui.invoke_select_artist(true, "".into());
                self.artist_filter = true;
            }
            if !self.album_filter {
                ui.set_album_index(0);
                ui.invoke_select_album(true, "".into());
                self.album_filter = true;
            }
        }
        if !self.selection_restored {
            match self.saved.page.as_str() {
                "lists" => {
                    if !ui
                        .get_cloud_playlists()
                        .iter()
                        .any(|playlist| playlist.id == self.saved.cloud_id)
                    {
                        if settled {
                            ui.invoke_navigate("saved".into());
                            return false;
                        }
                        return true;
                    }
                    ui.invoke_open_cloud(self.saved.cloud_id.as_str().into());
                }
                "local-detail" if !self.saved.album_id.is_empty() => {
                    if !ui
                        .get_album_cards()
                        .iter()
                        .any(|album| album.id == self.saved.album_id)
                    {
                        if settled {
                            ui.set_local_detail_facet_id("".into());
                            return false;
                        }
                        return true;
                    }
                    ui.invoke_open_facet("album".into(), self.saved.album_id.as_str().into());
                    self.expected_page = "local-detail".into();
                    self.revision = ui.get_navigation_revision();
                }
                "local-artists" if !self.saved.artist_id.is_empty() => {
                    if !ui.get_selected_artist_id().is_empty()
                        && ui.get_selected_artist_id() != self.saved.artist_id
                    {
                        return false;
                    }
                    if self.saved.artist_id != "all-artists"
                        && !ui
                            .get_artist_cards()
                            .iter()
                            .any(|artist| artist.id == self.saved.artist_id)
                    {
                        if settled {
                            ui.set_selected_artist_id("".into());
                            return false;
                        }
                        return true;
                    }
                    ui.invoke_select_library_artist(self.saved.artist_id.as_str().into());
                }
                _ => {}
            }
            self.selection_restored = true;
        }
        if self.expected_page == "lists"
            && settled
            && !ui
                .get_cloud_playlists()
                .iter()
                .any(|playlist| playlist.id == self.saved.cloud_id)
        {
            ui.invoke_navigate("saved".into());
            return false;
        }
        let ready = match self.expected_page.as_str() {
            "lists" => {
                ui.get_cloud_id() == self.saved.cloud_id
                    && (ui.get_cloud_rows().row_count() > 0 || !ui.get_cloud_loading())
            }
            "local-detail" => !ui.get_local_detail_title().is_empty(),
            "local-artists" => {
                ui.get_artist_cards().row_count() > 0
                    && (self.saved.artist_id.is_empty() || !ui.get_artist_detail_name().is_empty())
            }
            "local-albums" | "recent-added" => ui.get_album_cards().row_count() > 0,
            "library" => {
                ui.get_library_rows().row_count() > 0 || ui.get_added_rows().row_count() > 0
            }
            "recent" => ui.get_recent_rows().row_count() > 0,
            "saved" => ui.get_cloud_playlists().row_count() > 0,
            page => {
                ui.get_online_page() == page
                    && ui.get_online_sections().row_count() > 0
                    && (page != "home" || ui.get_online_content_ready())
            }
        };
        if !ready {
            self.layout_ready = false;
            let finished = if self.expected_page == "lists" {
                ui.get_cloud_id() == self.saved.cloud_id && !ui.get_cloud_loading()
            } else if online(&self.expected_page) {
                ui.get_online_page() == self.expected_page.as_str()
                    && ui.get_online_sections().row_count() == 0
                    && !ui.get_online_loading()
                    && !ui.get_online_status().is_empty()
            } else {
                settled
            };
            return !finished;
        }
        if !self.layout_ready {
            self.layout_ready = true;
            return true;
        }
        if self.expected_page == "library" && (!self.artist_filter || !self.album_filter) {
            return true;
        }
        if online(&self.expected_page) {
            ui.set_online_scroll_y(self.saved.scroll_y.min(0) as f32);
        } else {
            ui.set_library_scroll_y(self.saved.scroll_y.min(0) as f32);
            ui.set_library_secondary_scroll_y(self.saved.secondary_scroll_y.min(0) as f32);
        }
        false
    }
}

fn option(options: &ModelRc<SharedString>, name: Option<&str>) -> Option<(i32, SharedString)> {
    let name = name?;
    options
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, option)| option.as_str() == name)
        .map(|(index, option)| (index as i32, option))
}

pub fn restore(ui: &AppWindow, saved: LibraryView) {
    resume(ui.as_weak(), Restore::begin(ui, saved));
}

fn resume(weak: slint::Weak<AppWindow>, mut pending: Restore) {
    Timer::single_shot(Duration::from_millis(50), move || {
        let Some(ui) = weak.upgrade() else { return };
        if pending.tick(&ui) {
            resume(weak, pending);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FacetRow, MusicRow};
    use slint::VecModel;

    fn window() -> AppWindow {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let weak = ui.as_weak();
        ui.on_navigate(move |page| {
            let ui = weak.upgrade().unwrap();
            ui.set_navigation_revision(ui.get_navigation_revision() + 1);
            ui.set_page_id(page);
        });
        ui
    }

    #[test]
    fn home_restore_waits_for_the_matching_shelf_and_first_covers_even_on_partial_error() {
        let ui = window();
        let mut restore = Restore::begin(
            &ui,
            LibraryView {
                scroll_y: -305,
                ..Default::default()
            },
        );
        ui.set_online_sections(ModelRc::new(VecModel::from(vec![
            crate::FeedShelf::default(),
        ])));
        ui.set_online_page("radio".into());
        ui.set_online_status("部分封面未能载入，可刷新重试。".into());
        assert!(restore.tick(&ui));
        ui.set_online_page("home".into());
        assert!(restore.tick(&ui));
        assert_eq!(ui.get_online_scroll_y(), 0.);
        ui.set_online_content_ready(true);
        assert!(restore.tick(&ui));
        assert!(!restore.tick(&ui));
        assert_eq!(ui.get_online_scroll_y(), -305.);
    }

    #[test]
    fn library_restore_waits_for_rows_then_restores_query_sort_and_scroll() {
        let ui = window();
        let mut restore = Restore::begin(
            &ui,
            LibraryView {
                page: "library".into(),
                query: "夜".into(),
                sort: 7,
                scroll_y: -440,
                ..Default::default()
            },
        );
        assert_eq!(ui.get_page_id(), "library");
        assert_eq!(ui.get_local_query(), "夜");
        assert_eq!(ui.get_sort_index(), 3);
        assert!(ui.get_sort_descending());
        assert_eq!(capture(&ui).sort, 7);
        assert!(restore.tick(&ui));
        assert_eq!(ui.get_library_scroll_y(), 0.);
        ui.set_library_rows(ModelRc::new(VecModel::from(vec![MusicRow {
            id: "local:one".into(),
            title: "夜曲".into(),
            ..Default::default()
        }])));
        assert!(restore.tick(&ui));
        assert!(!restore.tick(&ui));
        assert_eq!(ui.get_library_scroll_y(), -440.);
        let saved = capture(&ui);
        assert_eq!(saved.page, "library");
        assert_eq!(saved.scroll_y, -440);
        assert_eq!(saved.query, "夜");
    }

    #[test]
    fn delayed_album_restore_uses_stable_id_and_respects_user_navigation() {
        let ui = window();
        let mut restore = Restore::begin(
            &ui,
            LibraryView {
                page: "local-detail".into(),
                album_id: "album:cloud:l.123".into(),
                scroll_y: -260,
                ..Default::default()
            },
        );
        assert!(restore.tick(&ui));
        let weak = ui.as_weak();
        ui.on_open_facet(move |mode, id| {
            assert_eq!(mode, "album");
            let ui = weak.upgrade().unwrap();
            ui.set_local_detail_facet_id(id);
            ui.set_local_detail_title("专辑".into());
            ui.invoke_navigate("local-detail".into());
        });
        ui.set_album_cards(ModelRc::new(VecModel::from(vec![FacetRow {
            id: "album:cloud:l.123".into(),
            name: "专辑".into(),
            ..Default::default()
        }])));
        assert!(restore.tick(&ui));
        assert_eq!(ui.get_page_id(), "local-detail");
        assert!(!restore.tick(&ui));
        assert_eq!(ui.get_library_scroll_y(), -260.);

        let mut cancelled = Restore::begin(
            &ui,
            LibraryView {
                page: "local-detail".into(),
                album_id: "album:missing".into(),
                ..Default::default()
            },
        );
        assert!(cancelled.tick(&ui));
        ui.invoke_navigate("home".into());
        assert!(!cancelled.tick(&ui));
        assert_eq!(ui.get_page_id(), "home");
    }

    #[test]
    fn completed_empty_library_and_deleted_selections_stop_restoring() {
        let ui = window();
        for saved in [
            LibraryView {
                page: "library".into(),
                ..Default::default()
            },
            LibraryView {
                page: "local-detail".into(),
                album_id: "album:deleted".into(),
                ..Default::default()
            },
            LibraryView {
                page: "local-artists".into(),
                artist_id: "artist:deleted".into(),
                ..Default::default()
            },
        ] {
            ui.set_library_restored(false);
            ui.set_local_library_restored(false);
            let mut pending = Restore::begin(&ui, saved);
            for _ in 0..5 {
                assert!(pending.tick(&ui), "启动空快照不能终止恢复");
            }
            ui.set_local_library_restored(true);
            assert!(pending.tick(&ui), "账号缓存未完成时继续等待");
            ui.set_library_restored(true);
            assert!(pending.tick(&ui));
            assert!(!pending.tick(&ui), "完整空资料库或已删除的选择不能永久重试");
        }
        assert_eq!(ui.get_selected_artist_id(), "");
    }

    #[test]
    fn completed_library_discards_missing_filters_and_finishes() {
        let ui = window();
        let mut pending = Restore::begin(
            &ui,
            LibraryView {
                page: "library".into(),
                artist_filter: Some("已删除艺人".into()),
                album_filter: Some("已删除专辑".into()),
                ..Default::default()
            },
        );
        ui.set_library_rows(ModelRc::new(VecModel::from(vec![MusicRow {
            id: "local:remaining".into(),
            title: "保留歌曲".into(),
            ..Default::default()
        }])));
        ui.set_library_restored(true);
        ui.set_local_library_restored(true);
        assert!(pending.tick(&ui));
        assert!(pending.tick(&ui));
        assert!(!pending.tick(&ui));
        assert_eq!(ui.get_artist_index(), 0);
        assert_eq!(ui.get_album_index(), 0);
    }

    #[test]
    fn cloud_playlist_restore_waits_for_cached_detail_then_restores_scroll() {
        let ui = window();
        let id = "apple-music:library-playlist:p.123";
        let mut pending = Restore::begin(
            &ui,
            LibraryView {
                page: "lists".into(),
                cloud_id: id.into(),
                scroll_y: -384,
                ..Default::default()
            },
        );
        assert_eq!(ui.get_page_id(), "lists");
        assert!(pending.tick(&ui));
        ui.set_cloud_playlists(ModelRc::new(VecModel::from(vec![crate::PlaylistRow {
            id: id.into(),
            name: "收藏歌单".into(),
            ..Default::default()
        }])));
        let weak = ui.as_weak();
        ui.on_open_cloud(move |id| {
            let ui = weak.upgrade().unwrap();
            ui.set_cloud_id(id);
            ui.set_cloud_name("收藏歌单".into());
            ui.set_cloud_loading(true);
        });
        assert!(pending.tick(&ui));
        assert_eq!(ui.get_cloud_id(), id);
        assert_eq!(ui.get_library_scroll_y(), 0.);
        ui.set_cloud_rows(ModelRc::new(VecModel::from(vec![crate::CloudRow {
            id: "apple-music:library-song:1".into(),
            title: "缓存歌曲".into(),
            ..Default::default()
        }])));
        assert!(pending.tick(&ui));
        assert!(!pending.tick(&ui));
        assert_eq!(ui.get_library_scroll_y(), -384.);
        let saved = capture(&ui);
        assert_eq!(saved.page, "lists");
        assert_eq!(saved.cloud_id, id);
        assert_eq!(saved.scroll_y, -384);
    }

    #[test]
    fn absent_cloud_selection_returns_to_saved_and_user_navigation_cancels_restore() {
        let ui = window();
        let _empty = Restore::begin(
            &ui,
            LibraryView {
                page: "lists".into(),
                ..Default::default()
            },
        );
        assert_eq!(ui.get_page_id(), "saved");
        let saved = LibraryView {
            page: "lists".into(),
            cloud_id: "apple-music:library-playlist:deleted".into(),
            ..Default::default()
        };
        let mut pending = Restore::begin(&ui, saved.clone());
        assert!(pending.tick(&ui));
        ui.set_library_restored(true);
        ui.set_local_library_restored(true);
        assert!(pending.tick(&ui));
        assert!(!pending.tick(&ui));
        assert_eq!(ui.get_page_id(), "saved");
        let mut cancelled = Restore::begin(&ui, saved);
        ui.invoke_navigate("local-albums".into());
        assert!(!cancelled.tick(&ui));
        assert_eq!(ui.get_page_id(), "local-albums");
    }
}
