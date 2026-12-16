//! 艺人分组与最近添加页面的真实窗口输入。
use super::{activate, click, find, fixture, key, model, render};
use crate::{AppWindow, ArtistAlbum, FacetRow, MusicRow, RecentAlbumSection};
use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize,
    platform::{Key, WindowEvent},
};
use std::{cell::RefCell, rc::Rc};

fn albums(count: usize, cover: slint::Image) -> Vec<ArtistAlbum> {
    (0..count)
        .map(|group| ArtistAlbum {
            id: format!("artist-album:{group}").into(),
            title: format!("艺人专辑 {}", group + 1).into(),
            subtitle: "艺人甲".into(),
            cover: cover.clone(),
            tracks: model(
                (0..2)
                    .map(|track| MusicRow {
                        id: format!("artist-song:{group}:{track}").into(),
                        title: format!("艺人歌曲 {}-{}", group + 1, track + 1).into(),
                        duration: "3:28".into(),
                        ..Default::default()
                    })
                    .collect(),
            ),
        })
        .collect()
}

fn select_artist_fixture(ui: &AppWindow, count: usize) {
    let cover = ui.get_artwork();
    ui.set_artist_cards(model(vec![FacetRow {
        id: "artist:0".into(),
        name: "艺人甲".into(),
        cover: cover.clone(),
        ..Default::default()
    }]));
    let weak = ui.as_weak();
    ui.on_select_library_artist(move |id| {
        let ui = weak.upgrade().unwrap();
        ui.set_selected_artist_id(id);
        ui.set_artist_detail_name("艺人甲".into());
        ui.set_artist_song_count(count as i32 * 2);
        ui.set_artist_albums(model(albums(count, cover.clone())));
    });
    ui.set_page_id("local-artists".into());
    ui.set_page_title("艺人".into());
}

#[test]
fn selecting_an_artist_opens_inline_groups_and_song_actions_keep_their_identity() {
    let (ui, _, _) = fixture();
    select_artist_fixture(&ui, 2);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_library_artist_action(move |action, album, track| {
        sink.borrow_mut()
            .push((action.to_string(), album.to_string(), track.to_string()))
    });
    click(&ui, "选择艺人：艺人甲");
    assert_eq!(ui.get_page_id(), "local-artists");
    assert_eq!(ui.get_selected_artist_id(), "artist:0");
    assert!(find(&ui, "艺人专辑 1").size().height > 0.);
    assert!(find(&ui, "选择艺人歌曲：艺人歌曲 1-1").size().height > 0.);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "查看歌曲")
            .next()
            .is_none()
    );
    assert!(actions.borrow().is_empty());
    click(&ui, "选择艺人歌曲：艺人歌曲 1-2");
    assert_eq!(
        find(&ui, "选择艺人歌曲：艺人歌曲 1-2").accessible_item_selected(),
        Some(true)
    );
    assert!(actions.borrow().is_empty(), "选择曲目不得开始播放");
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(
        &*actions.borrow(),
        &[(
            "play".to_owned(),
            "artist-album:0".to_owned(),
            "artist-song:0:1".to_owned()
        )]
    );
    actions.borrow_mut().clear();
    click(&ui, "艺人歌曲操作：艺人歌曲 1-1");
    assert!(actions.borrow().is_empty(), "更多菜单不得派发播放");
    activate(&ui, "下一首播放");
    assert_eq!(
        &*actions.borrow(),
        &[(
            "next".to_owned(),
            "artist-album:0".to_owned(),
            "artist-song:0:0".to_owned()
        )]
    );
    actions.borrow_mut().clear();
    click(&ui, "艺人专辑操作：艺人专辑 1");
    activate(&ui, "最后播放");
    assert_eq!(
        &*actions.borrow(),
        &[(
            "last".to_owned(),
            "artist-album:0".to_owned(),
            String::new()
        )]
    );
    ui.hide().unwrap();
}

#[test]
fn library_and_catalog_artist_actions_have_distinct_playback_and_navigation() {
    let (ui, _, _) = fixture();
    select_artist_fixture(&ui, 2);
    ui.set_artist_catalog_id("101".into());
    ui.set_light_theme(false);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_library_artist_action(move |action, _, _| sink.borrow_mut().push(action.to_string()));
    let cloud = ui.global::<crate::CloudLibrary>();
    let sink = actions.clone();
    cloud.on_favorite(move |kind, id| sink.borrow_mut().push(format!("favorite:{kind}:{id}")));
    let sink = actions.clone();
    cloud.on_show_artist(move |id, _| sink.borrow_mut().push(format!("artist:{id}")));
    let sink = actions.clone();
    cloud.on_play_station(move |kind, id| sink.borrow_mut().push(format!("station:{kind}:{id}")));
    click(&ui, "选择艺人：艺人甲");
    click(&ui, "播放艺人：艺人甲");
    click(&ui, "随机播放艺人：艺人甲");
    click(&ui, "喜爱艺人：艺人甲");
    click(&ui, "艺人操作：艺人甲");
    activate(&ui, "创建电台");
    click(&ui, "艺人操作：艺人甲");
    activate(&ui, "在 Apple Music 中显示");
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_album(true);
    ui.set_browse_subtitle("艺人甲".into());
    ui.set_browse_artist_id("101".into());
    click(&ui, "前往艺人：艺人甲");
    ui.set_browse_artist_id("".into());
    ui.set_browse_id("101".into());
    ui.set_browse_title("艺人甲".into());
    ui.set_browse_playlist(false);
    ui.set_browse_album(false);
    ui.set_browse_artist(true);
    ui.set_browse_share_url("https://music.apple.com/cn/artist/101".into());
    ui.set_browse_related_sections(model(vec![crate::FeedShelf {
        id: "tracks".into(),
        title: "歌曲排行".into(),
        layout: 4,
        items: model(
            (0..3)
                .map(|i| crate::FeedTile {
                    key: format!("top-{i}").into(),
                    title: format!("艺人歌曲 1-{}", i + 1).into(),
                    subtitle: "艺人专辑 1 · 2026年".into(),
                    kind: "歌曲".into(),
                    resource_id: format!("{i}").into(),
                    cover: ui.get_artwork(),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }]));
    ui.set_browse_rows(Default::default());
    ui.set_browse_backdrop(slint::Color::from_rgb_u8(148, 103, 39));
    ui.set_browse_metadata("这里是艺人的音乐故事。".into());
    let sink = actions.clone();
    ui.on_browse_artist_play(move || sink.borrow_mut().push("artist-radio".into()));
    click(&ui, "艺人简介");
    click(&ui, "关闭艺人简介");
    click(&ui, "播放艺人电台");
    click(&ui, "喜爱艺人：艺人甲");
    assert_eq!(
        *actions.borrow(),
        [
            "play",
            "shuffle",
            "favorite:艺人:101",
            "station:艺人:101",
            "artist:101",
            "artist:101",
            "artist-radio",
            "favorite:艺人:101"
        ]
    );
    ui.hide().unwrap();
}

#[test]
fn compact_artist_page_scrolls_the_last_group_above_the_player() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    select_artist_fixture(&ui, 6);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_library_artist_action(move |action, album, track| {
        sink.borrow_mut()
            .push((action.to_string(), album.to_string(), track.to_string()))
    });
    click(&ui, "选择艺人：艺人甲");
    let first_row = find(&ui, "选择艺人歌曲：艺人歌曲 1-1");
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(650., 300.),
        delta_x: 0.,
        delta_y: -5000.,
    });
    render(&ui);
    assert!(!first_row.is_valid(), "远离视口的艺人专辑应卸载");
    let last = find(&ui, "选择艺人歌曲：艺人歌曲 6-2");
    let p = last.absolute_position();
    let s = last.size();
    assert!(
        p.y >= 52. && p.y + s.height <= 510. - 74.,
        "末组曲目应完全位于播放器上方：{p:?} {s:?}"
    );
    assert!(p.x + s.width <= 730.);
    click(&ui, "选择艺人歌曲：艺人歌曲 6-2");
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(
        &*actions.borrow(),
        &[(
            "play".to_owned(),
            "artist-album:5".to_owned(),
            "artist-song:5:1".to_owned()
        )]
    );
    assert_eq!(ui.window().take_snapshot().unwrap().width(), 730);
    ui.hide().unwrap();
}

#[test]
fn recent_album_groups_keep_their_titles_and_navigate_by_album_identity() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.set_page_id("recent-added".into());
    ui.set_page_title("最近添加".into());
    ui.set_added_rows(model(Vec::new()));
    ui.set_recent_album_sections(model(
        ["最近添加", "最近 3 个月", "最近 6 个月", "其他"]
            .into_iter()
            .enumerate()
            .map(|(index, title)| RecentAlbumSection {
                title: title.into(),
                rows: model(vec![FacetRow {
                    id: format!("dated:{index}").into(),
                    name: format!("时间专辑 {}", index + 1).into(),
                    artist: "艺人甲".into(),
                    cover: ui.get_artwork(),
                }]),
            })
            .collect(),
    ));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_open_facet(move |kind, id| sink.borrow_mut().push((kind.to_string(), id.to_string())));
    render(&ui);
    let first = find(&ui, "打开专辑：时间专辑 1");
    let title = find(&ui, "时间专辑 1");
    assert!(
        title.absolute_position().y >= first.absolute_position().y + first.size().width,
        "专辑名称应位于方形封面下方"
    );
    assert!(
        ElementHandle::find_by_element_type_name(&ui, "TrackTable")
            .next()
            .is_none(),
        "按专辑分组时不能同时绘制重复的歌曲表格"
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "最近添加").any(|title| title
            .absolute_position()
            .y
            + title.size().height
            <= first.absolute_position().y),
        "分组标题应位于第一张封面上方"
    );
    click(&ui, "打开专辑：时间专辑 1");
    assert_eq!(
        &*opened.borrow(),
        &[("album".to_owned(), "dated:0".to_owned())]
    );
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(600., 300.),
        delta_x: 0.,
        delta_y: -8000.,
    });
    render(&ui);
    let last = find(&ui, "打开专辑：时间专辑 4");
    assert!(find(&ui, "其他").absolute_position().y < last.absolute_position().y);
    assert!(last.absolute_position().y + last.size().height <= 510. - 74.);
    click(&ui, "打开专辑：时间专辑 4");
    assert_eq!(
        opened.borrow().last(),
        Some(&("album".to_owned(), "dated:3".to_owned()))
    );
    ui.hide().unwrap();
}

#[test]
fn recent_albums_rewrap_inside_the_panel_with_the_same_leading_inset() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1248, 820));
    ui.set_page_id("recent-added".into());
    ui.set_recent_album_sections(model(vec![RecentAlbumSection {
        title: "昨天".into(),
        rows: model(
            (0..12)
                .map(|i| FacetRow {
                    id: i.to_string().into(),
                    name: format!("专辑 {i}").into(),
                    cover: ui.get_artwork(),
                    ..Default::default()
                })
                .collect(),
        ),
    }]));
    for (panel, cols) in [("", 5), ("lyrics", 4), ("", 5)] {
        ui.set_panel_id(panel.into());
        let first = find(&ui, "打开专辑：专辑 0");
        let last = find(&ui, &format!("打开专辑：专辑 {}", cols - 1));
        let below = find(&ui, &format!("打开专辑：专辑 {cols}"));
        assert_eq!(first.absolute_position().x, 242.);
        assert_eq!(first.absolute_position().y, 82.);
        assert_eq!(last.absolute_position().y, first.absolute_position().y);
        assert_eq!(below.absolute_position().x, first.absolute_position().x);
        assert!(below.absolute_position().y > first.absolute_position().y);
        if !panel.is_empty() {
            assert!(last.absolute_position().x + last.size().width <= 1248. - 258. - 51.);
        }
    }
}

#[test]
fn featured_release_and_chart_share_a_row_then_stack_in_compact_width() {
    let (ui, surface, _) = fixture();
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_title("测试艺人".into());
    ui.set_browse_artist(true);
    ui.set_browse_wide_artist(true);
    ui.set_browse_artist_banner(ui.get_artwork());
    ui.set_browse_id("101".into());
    ui.set_browse_rows(Default::default());
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_browse_related_open(move |key| sink.borrow_mut().push(key.to_string()));
    let sink = opened.clone();
    ui.on_feed_open_page(move |url, _| sink.borrow_mut().push(url.to_string()));
    ui.set_browse_related_sections(model(vec![crate::FeedShelf {
        title: "歌曲排行".into(),
        layout: 4,
        more_url: "/v1/editorial/cn/canvas-shelves-collection/artists_101_default.marker.TopSongs"
            .into(),
        release_title: "最新发行".into(),
        release: crate::FeedTile {
            key: "latest".into(),
            title: "最近的单曲".into(),
            subtitle: "1 首歌曲".into(),
            heading: "2026年12月8日".into(),
            kind: "专辑".into(),
            resource_id: "111".into(),
            cover: ui.get_artwork(),
            ..Default::default()
        },
        items: model(
            (0..9)
                .map(|i| crate::FeedTile {
                    key: format!("song-{i}").into(),
                    title: format!("排行歌曲 {i}").into(),
                    kind: "歌曲".into(),
                    resource_id: format!("{i}").into(),
                    cover: ui.get_artwork(),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }]));
    let release = find(&ui, "打开推荐：最近的单曲");
    let chart = find(&ui, "播放：排行歌曲 0");
    assert!((release.absolute_position().y - chart.absolute_position().y).abs() < 2.);
    assert!(release.absolute_position().x + release.size().width <= chart.absolute_position().x);
    assert!(find(&ui, "播放：排行歌曲 3").absolute_position().x > chart.absolute_position().x);
    assert!(find(&ui, "测试艺人的艺人背景").size().width > 900.);
    click(&ui, "打开推荐：最近的单曲");
    click(&ui, "播放：排行歌曲 0");
    click(&ui, "查看全部：歌曲排行");
    assert_eq!(opened.borrow()[..2], ["latest", "song-0"]);
    assert!(opened.borrow()[2].ends_with(".TopSongs"));
    surface.set_size(PhysicalSize::new(730, 510));
    render(&ui);
    assert!(chart.absolute_position().y >= release.absolute_position().y + release.size().height);
    ui.hide().unwrap();
}

#[test]
fn artist_order_reverses_the_filtered_names_without_changing_identity() {
    let (ui, _, _) = fixture();
    ui.set_page_id("local-artists".into());
    ui.set_artist_cards(model(
        ["安老师", "张老师", "Alice"]
            .iter()
            .map(|name| FacetRow {
                id: (*name).into(),
                name: (*name).into(),
                ..Default::default()
            })
            .collect(),
    ));
    ui.set_facet_query("老师".into());
    ui.set_artist_descending(true);
    let selected = Rc::new(RefCell::new(String::new()));
    let result = selected.clone();
    ui.on_select_library_artist(move |id| *result.borrow_mut() = id.to_string());
    let a = find(&ui, "选择艺人：安老师");
    let z = find(&ui, "选择艺人：张老师");
    assert!(z.absolute_position().y < a.absolute_position().y);
    click(&ui, "选择艺人：张老师");
    assert_eq!(*selected.borrow(), "张老师");
    ui.set_artist_descending(false);
    render(&ui);
    assert!(
        find(&ui, "选择艺人：安老师").absolute_position().y
            < find(&ui, "选择艺人：张老师").absolute_position().y
    );
    ui.hide().unwrap();
}

#[test]
fn library_indices_restore_both_scroll_positions_when_returning_from_detail() {
    let (ui, _, _) = fixture();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let catalog = cestbon_application::CatalogRuntime::spawn(runtime.handle(), None);
    crate::wire_navigation(&ui, catalog.service());
    ui.set_album_cards(model(
        (0..90)
            .map(|n| FacetRow {
                id: format!("a{n}").into(),
                name: format!("专辑{n}").into(),
                ..Default::default()
            })
            .collect(),
    ));
    ui.invoke_navigate("local-albums".into());
    render(&ui);
    ui.set_library_scroll_y(-910.);
    render(&ui);
    ui.invoke_navigate("local-detail".into());
    ui.set_local_detail_title("第 5 排的专辑".into());
    render(&ui);
    assert_eq!(ui.get_library_scroll_y(), 0.);
    click(&ui, "返回资料库");
    render(&ui);
    assert_eq!(ui.get_page_id(), "local-albums");
    assert_eq!(ui.get_library_scroll_y(), -910.);
    select_artist_fixture(&ui, 12);
    ui.set_artist_cards(model(
        (0..80)
            .map(|n| FacetRow {
                id: format!("artist:{n}").into(),
                name: format!("艺人{n}").into(),
                ..Default::default()
            })
            .collect(),
    ));
    ui.invoke_select_library_artist("artist:24".into());
    render(&ui);
    ui.set_library_scroll_y(-550.);
    ui.set_library_secondary_scroll_y(-1020.);
    render(&ui);
    ui.set_catalog_return_page("local-artists".into());
    ui.invoke_navigate("catalog-detail".into());
    render(&ui);
    ui.invoke_navigate(ui.get_catalog_return_page());
    render(&ui);
    assert_eq!(ui.get_library_scroll_y(), -550.);
    assert_eq!(ui.get_library_secondary_scroll_y(), -1020.);
    assert_eq!(ui.get_selected_artist_id(), "artist:24");
    runtime.block_on(catalog.shutdown()).unwrap();
    ui.hide().unwrap();
}
