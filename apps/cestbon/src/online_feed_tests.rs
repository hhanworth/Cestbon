use super::{click, find, fixture, model, render};
use crate::{FeedShelf, FeedTile};
use slint::{ComponentHandle, PhysicalSize};
use std::{cell::RefCell, rc::Rc};

fn shelf(layout: i32, count: usize, cover: slint::Image) -> FeedShelf {
    FeedShelf {
        id: "fixture".into(),
        title: "类别浏览".into(),
        layout,
        items: model(
            (0..count)
                .map(|i| FeedTile {
                    key: format!("card:{i}").into(),
                    title: format!("栏目 {}", i + 1).into(),
                    subtitle: "编辑精选".into(),
                    kind: if layout == 3 { "类别" } else { "专辑" }.into(),
                    cover: cover.clone(),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }
}

#[test]
fn radio_sidebar_home_card_and_menu_play_the_selected_station_only() {
    let (ui, _, clipboard) = fixture();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_feed_select(move |key| sink.borrow_mut().push(key.to_string()));
    let sink = opened.clone();
    ui.on_search_stations(move |_| sink.borrow_mut().push("search".into()));
    click(&ui, "广播");
    assert_eq!(ui.get_page_id(), "radio");
    ui.set_online_page("radio".into());
    ui.set_online_sections(model(vec![FeedShelf {
        layout: 4,
        id: "radio-programs".into(),
        title: "新近内容".into(),
        items: model(
            (0..9)
                .map(|i| FeedTile {
                    key: format!("station-{i}").into(),
                    resource_id: format!("ra.{i}").into(),
                    kind: "电台".into(),
                    title: format!("节目 {i}").into(),
                    share_url: format!("https://music.apple.com/cn/station/ra.{i}").into(),
                    cover: ui.get_artwork(),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }]));
    click(&ui, "搜索电台");
    click(&ui, "播放电台：节目 1");
    super::right_click(&ui, "播放电台：节目 0");
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "添加到资料库")
            .next()
            .is_none()
    );
    assert!(find(&ui, "分享电台…").size().height > 0.);
    super::activate(&ui, "分享电台…");
    super::activate(&ui, "拷贝链接");
    assert_eq!(
        clipboard.borrow().as_str(),
        "https://music.apple.com/cn/station/ra.0"
    );
    super::right_click(&ui, "播放电台：节目 0");
    super::activate(&ui, "播放");
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    click(&ui, "播放电台：节目 2");
    assert_eq!(
        opened.borrow().as_slice(),
        ["search", "station-1", "station-0", "station-2"]
    );
    ui.hide().unwrap();
}

#[test]
fn search_categories_match_five_column_reference_and_open_the_selected_category() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1340, 784));
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("".into());
    ui.set_online_page(ui.get_page_id());
    ui.set_online_sections(model(vec![shelf(3, 40, ui.get_artwork())]));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_feed_select(move |key| sink.borrow_mut().push(key.to_string()));
    render(&ui);
    for absent in [
        "最近搜索",
        "提交搜索后，关键词会显示在这里。",
        "刷新类别",
        "排行榜",
    ] {
        assert!(
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, absent)
                .next()
                .is_none(),
            "空搜索页不应显示 {absent}"
        );
    }
    let first = find(&ui, "浏览类别：栏目 1");
    let fifth = find(&ui, "浏览类别：栏目 5");
    let sixth = find(&ui, "浏览类别：栏目 6");
    assert!((first.size().width / first.size().height - 16.0 / 9.0).abs() < 0.02);
    assert!((first.size().width - 196.8).abs() < 0.5);
    assert!((first.absolute_position().x - 242.).abs() < 0.5);
    assert!((first.absolute_position().y - 98.).abs() < 0.5);
    assert_eq!(first.absolute_position().y, fifth.absolute_position().y);
    assert!(sixth.absolute_position().y > first.absolute_position().y + first.size().height);
    ui.set_panel_id("lyrics".into());
    render(&ui);
    assert_eq!(fifth.absolute_position().x, first.absolute_position().x);
    assert!(fifth.absolute_position().y > first.absolute_position().y);
    assert_eq!(first.absolute_position().x, 242.);
    ui.set_panel_id("".into());
    render(&ui);
    assert_eq!(first.absolute_position().y, fifth.absolute_position().y);
    ui.set_online_scroll_y(-90.);
    render(&ui);
    assert!(
        first.absolute_position().y < 12.,
        "分类卡片应能滚到悬浮搜索框下方"
    );
    assert_eq!(find(&ui, "搜索 cestbon").absolute_position().y, 8.);
    ui.set_online_scroll_y(0.);
    render(&ui);
    click(&ui, "浏览类别：栏目 2");
    assert_eq!(&*opened.borrow(), &["card:1"]);
    click(&ui, "搜索范围：资料库");
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "浏览类别：栏目 1")
            .next()
            .is_none()
    );
    assert!(find(&ui, "正在搜索你的资料库").size().height > 0.);
    ui.hide().unwrap();
}

#[test]
fn shelf_navigation_and_refresh_are_real_actions_in_a_compact_window() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(900, 620));
    ui.set_page_id("discover".into());
    ui.set_page_title("新发现".into());
    ui.set_online_page(ui.get_page_id());
    ui.set_online_sections(model(vec![shelf(0, 10, ui.get_artwork())]));
    let refreshed = Rc::new(RefCell::new(0));
    let sink = refreshed.clone();
    ui.on_feed_refresh(move || *sink.borrow_mut() += 1);
    render(&ui);
    let before = find(&ui, "打开推荐：栏目 3").absolute_position().x;
    let arrow = find(&ui, "下一组：类别浏览");
    let card = find(&ui, "打开推荐：栏目 3");
    assert!(arrow.absolute_position().y > card.absolute_position().y);
    assert_eq!(arrow.size(), slint::LogicalSize::new(28., 52.));
    assert!((arrow.absolute_position().x + arrow.size().width - 862.).abs() < 1.);
    assert_eq!(arrow.computed_opacity(), 0.);
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(375., card.absolute_position().y + 45.),
        });
    render(&ui);
    assert_eq!(arrow.computed_opacity(), 1.);
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "更多操作：栏目 1")
            .next()
            .is_none()
    );
    click(&ui, "下一组：类别浏览");
    let after = card.absolute_position().x;
    assert!(
        after < before - 100.,
        "横架翻页前后位置：{before} → {after}"
    );
    click(&ui, "上一组：类别浏览");
    assert_eq!(
        find(&ui, "打开推荐：栏目 1").absolute_position().x,
        find(&ui, "类别浏览").absolute_position().x
    );
    click(&ui, "刷新推荐");
    assert_eq!(*refreshed.borrow(), 1);
    ui.hide().unwrap();
}

#[test]
fn recent_shelf_expands_without_navigation_and_restores_the_following_shelf() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1340, 784));
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    let mut recent = shelf(0, 12, ui.get_artwork());
    recent.id = "recently-played".into();
    recent.title = "最近播放".into();
    let mut next = shelf(0, 1, ui.get_artwork());
    next.title = "其他推荐".into();
    ui.set_online_sections(model(vec![recent, next]));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_feed_select(move |key| sink.borrow_mut().push(key.to_string()));
    render(&ui);
    let initial_y = find(&ui, "其他推荐").absolute_position().y;
    click(&ui, "查看全部：最近播放");
    let first = find(&ui, "打开推荐：栏目 1").absolute_position();
    let sixth = find(&ui, "打开推荐：栏目 6").absolute_position();
    assert!((first.x - sixth.x).abs() < 0.5 && sixth.y > first.y + 200.);
    click(&ui, "打开推荐：栏目 6");
    assert_eq!(&*opened.borrow(), &["card:5"]);
    click(&ui, "收起：最近播放");
    assert_eq!(find(&ui, "其他推荐").absolute_position().y, initial_y);
    assert_eq!(ui.get_page_id(), "home");
    ui.hide().unwrap();
}

#[test]
fn radio_features_are_square_and_album_headers_scroll_with_the_tracks() {
    let (ui, _, _) = fixture();
    ui.set_page_id("radio".into());
    ui.set_online_page(ui.get_page_id());
    ui.set_online_sections(model(vec![shelf(5, 3, ui.get_artwork())]));
    render(&ui);
    let art = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "FeedArtwork")
        .next()
        .unwrap();
    assert!((art.size().width - art.size().height).abs() < 1.);
    ui.set_local_detail_title("长专辑详情".into());
    ui.set_browse_title("长专辑详情".into());
    for page in ["local-detail", "catalog-detail"] {
        ui.set_page_id(page.into());
        render(&ui);
        let title = find(&ui, "长专辑详情");
        let before = title.absolute_position().y;
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(800., 500.),
                delta_x: 0.,
                delta_y: -260.,
            });
        render(&ui);
        assert!(
            title.absolute_position().y < before - 100.,
            "封面和标题应与曲目整体滚动"
        );
    }
    ui.hide().unwrap();
}

#[test]
fn motion_requests_follow_the_visible_shelf_and_stop_when_disabled() {
    use crate::MotionArt;
    use slint::Model;
    use std::time::Duration;
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(900, 620));
    ui.set_page_id("discover".into());
    let mut section = shelf(2, 10, ui.get_artwork());
    section.items = model(
        section
            .items
            .iter()
            .enumerate()
            .map(|(i, mut tile)| {
                tile.resource_id = i.to_string().into();
                tile
            })
            .collect(),
    );
    ui.set_online_page(ui.get_page_id());
    ui.set_online_sections(model(vec![section]));
    let requested = Rc::new(RefCell::new(Vec::new()));
    let sink = requested.clone();
    ui.global::<MotionArt>()
        .on_request(move |_, _, id, _, _| sink.borrow_mut().push(id.to_string()));
    ui.global::<MotionArt>().set_viewport_width(900.);
    ui.global::<MotionArt>().set_viewport_height(620.);
    ui.global::<MotionArt>().set_enabled(true);
    render(&ui);
    let art =
        i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "MotionArtwork")
            .next()
            .unwrap();
    assert!(
        art.size().width > 96. && art.size().height > 96.,
        "artwork dimensions {:?}",
        art.size()
    );
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(180));
    render(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(180));
    assert!(requested.borrow().iter().any(|id| id == "0"));
    assert!(
        !requested.borrow().iter().any(|id| id == "9"),
        "offscreen artwork started decoding"
    );
    click(&ui, "下一组：类别浏览");
    requested.borrow_mut().clear();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(180));
    assert!(!requested.borrow().iter().any(|id| id == "0"));
    assert!(!requested.borrow().is_empty());
    ui.global::<MotionArt>().set_enabled(false);
    render(&ui);
    requested.borrow_mut().clear();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
    assert!(requested.borrow().is_empty());
    ui.hide().unwrap();
}

#[test]
fn wheel_scroll_releases_distant_cards_and_preserves_each_shelfs_page() {
    use slint::{Model, platform::WindowEvent};
    let (ui, _, _) = fixture();
    let rows = (0..24)
        .map(|i| {
            let mut row = shelf(0, 18, ui.get_artwork());
            row.id = format!("shelf:{i}").into();
            row.title = format!("推荐 {i}").into();
            row.items = model(
                row.items
                    .iter()
                    .map(|mut tile| {
                        tile.key = format!("{i}:{}", tile.key).into();
                        tile.title = format!("{i}·{}", tile.title).into();
                        tile
                    })
                    .collect(),
            );
            row
        })
        .collect();
    ui.set_online_sections(model(rows));
    for page in ["home", "discover"] {
        ui.set_page_id(page.into());
        ui.set_online_page(ui.get_page_id());
        render(&ui);
        let first = find(&ui, "打开推荐：0·栏目 1");
        click(&ui, "下一组：推荐 0");
        let next = find(&ui, "打开推荐：0·栏目 5");
        let x = next.absolute_position().x;
        assert!(!first.is_valid(), "横向翻页后应释放远处的卡片");
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(480., 355.),
            delta_x: 0.,
            delta_y: -1800.,
        });
        render(&ui);
        assert!(ui.get_online_scroll_y() < -1500.);
        assert!(!next.is_valid(), "离开视口后应卸载横架中的卡片");
        assert!(find(&ui, "打开推荐：6·栏目 1").size().height > 0.);
        ui.set_online_scroll_y(0.);
        render(&ui);
        assert_eq!(find(&ui, "打开推荐：0·栏目 5").absolute_position().x, x);
        click(&ui, "上一组：推荐 0");
    }
    ui.hide().unwrap();
}

#[test]
fn home_shelves_keep_the_last_tile_reachable_with_the_queue_open() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1340, 784));
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    ui.set_online_sections(model(vec![shelf(0, 9, ui.get_artwork())]));
    let initial = find(&ui, "打开推荐：栏目 1").absolute_position().x;
    let right = find(&ui, "下一组：类别浏览").absolute_position().x;
    ui.set_panel_id("queue".into());
    let arrow = find(&ui, "下一组：类别浏览");
    assert!(right - arrow.absolute_position().x > 240.);
    assert!((find(&ui, "打开推荐：栏目 1").absolute_position().x - initial).abs() < 1.);
    let selected = Rc::new(RefCell::new(String::new()));
    let sink = selected.clone();
    ui.on_feed_select(move |key| *sink.borrow_mut() = key.to_string());
    click(&ui, "下一组：类别浏览");
    click(&ui, "下一组：类别浏览");
    let last = find(&ui, "打开推荐：栏目 9");
    assert!(last.absolute_position().x + last.size().width <= 1340. - 258.);
    click(&ui, "打开推荐：栏目 9");
    assert_eq!(&*selected.borrow(), "card:8");
}

#[test]
fn only_the_scrolled_shelf_continues_under_the_sidebar_and_navigation_owns_the_click() {
    use slint::platform::WindowEvent;
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1340, 784));
    ui.set_glass_supported(true);
    ui.set_page_id("home".into());
    ui.set_online_page(ui.get_page_id());
    ui.set_online_sections(model(vec![shelf(2, 8, ui.get_artwork())]));
    let tile = find(&ui, "打开推荐：栏目 1");
    assert_eq!(tile.absolute_position().x, 242.);
    let viewport = || {
        i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "OnlineFeed")
            .next()
            .unwrap()
            .absolute_position()
            .x
    };
    assert_eq!(viewport(), 0.);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(565., 300.),
        delta_x: -210.,
        delta_y: 0.,
    });
    render(&ui);
    assert!(tile.absolute_position().x < 80.);
    let opened = Rc::new(RefCell::new(false));
    let sink = opened.clone();
    ui.on_feed_select(move |_| *sink.borrow_mut() = true);
    ui.set_reduced_transparency(true);
    render(&ui);
    assert_eq!(viewport(), 208.);
    ui.set_reduced_transparency(false);
    render(&ui);
    assert_eq!(viewport(), 0.);
    click(&ui, "最近添加");
    assert_eq!(ui.get_page_id(), "recent-added");
    assert!(!*opened.borrow());
}

#[test]
fn panel_reflows_posters_features_squares_and_four_song_columns() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1338, 806));
    for (page, layout, closed, open) in [
        ("home", 2, 245., 251.33),
        ("home", 0, 192., 184.5),
        ("discover", 1, 333.33, 385.),
        ("discover", 0, 192., 184.5),
        ("discover", 4, 333.33, 385.),
    ] {
        ui.set_page_id(page.into());
        ui.set_online_page(page.into());
        ui.set_online_sections(model(vec![shelf(layout, 20, ui.get_artwork())]));
        let label = if layout == 4 {
            "播放：栏目 1"
        } else {
            "打开推荐：栏目 1"
        };
        for (panel, width) in [
            ("", closed),
            ("lyrics", open),
            ("queue", open),
            ("", closed),
        ] {
            ui.set_panel_id(panel.into());
            let card = find(&ui, label);
            assert!((card.absolute_position().x - 242.).abs() < 0.6);
            assert!(
                (card.size().width - width).abs() < 0.6,
                "{page} {layout} {panel}: {:?}",
                card.size()
            );
            if layout == 4 {
                let next = find(&ui, "播放：栏目 5");
                assert_eq!(next.absolute_position().y, card.absolute_position().y);
                assert!(next.absolute_position().x > card.absolute_position().x + width);
            }
        }
    }
    ui.set_panel_id("lyrics".into());
    click(&ui, "下一组：类别浏览");
    click(&ui, "下一组：类别浏览");
    let last = find(&ui, "播放：栏目 20");
    assert!(last.absolute_position().x + last.size().width < 1080.);
}

#[test]
fn motion_is_limited_to_visible_posters_even_when_a_recent_card_repeats_the_resource() {
    use crate::MotionArt;
    use slint::Model;
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(1338, 806));
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    let mut posters = shelf(2, 10, ui.get_artwork());
    posters.items = model(
        posters
            .items
            .iter()
            .enumerate()
            .map(|(i, mut tile)| {
                tile.resource_id = i.to_string().into();
                tile.kind = "播放列表".into();
                tile
            })
            .collect(),
    );
    let recent = FeedShelf {
        id: "recently-played".into(),
        title: "最近播放".into(),
        layout: 0,
        ..posters.clone()
    };
    ui.set_online_sections(model(vec![posters, recent]));
    let requested = Rc::new(RefCell::new(Vec::new()));
    let sink = requested.clone();
    let art = ui.global::<MotionArt>();
    let frame = |red| {
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(4, 4);
        pixels
            .make_mut_slice()
            .fill(slint::Rgba8Pixel::new(red, 40, 72, 255));
        slint::Image::from_rgba8(pixels)
    };
    let frames = Rc::new(slint::VecModel::from(
        (0..4).map(|i| frame(i * 50)).collect::<Vec<_>>(),
    ));
    art.set_frames(frames.clone().into());
    let keys = Rc::new(slint::VecModel::from(vec![
        slint::SharedString::default();
        4
    ]));
    art.set_keys(keys.clone().into());
    art.on_request(move |_, _, id, layout, _| {
        assert_eq!(layout, 2, "普通方卡不应申请动态封面");
        sink.borrow_mut().push(id.to_string());
    });
    art.set_enabled(true);
    render(&ui);
    let samples = || {
        let screen = ui.window().take_snapshot().unwrap();
        let pixel = |x: usize, y: usize| screen.as_slice()[y * screen.width() as usize + x].r;
        (
            [
                pixel(350, 256),
                pixel(610, 256),
                pixel(880, 256),
                pixel(1140, 256),
            ],
            pixel(350, 627),
        )
    };
    let still = samples();
    for i in 0..4 {
        keys.set_row_data(i, format!("feed:2:播放列表:{i}").into());
    }
    render(&ui);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(240));
    assert_eq!(samples(), ([0, 50, 100, 150], still.1));
    frames.set_row_data(2, frame(220));
    assert_eq!(samples(), ([0, 50, 220, 150], still.1));
    for (panel, expected) in [
        ("", vec!["0", "1", "2", "3"]),
        ("lyrics", vec!["0", "1", "2"]),
    ] {
        ui.set_panel_id(panel.into());
        render(&ui);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(180));
        render(&ui);
        requested.borrow_mut().clear();
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(180));
        let mut ids = requested.borrow_mut();
        ids.sort();
        ids.dedup();
        assert_eq!(*ids, expected);
    }
    click(&ui, "下一组：类别浏览");
    let start = find(&ui, "打开推荐：栏目 4").absolute_position().x;
    assert!((start - 242.).abs() < 1.);
    ui.set_panel_id("".into());
    render(&ui);
    assert!((find(&ui, "打开推荐：栏目 4").absolute_position().x - start).abs() < 1.);
}
