//! 页面卡片反馈、歌曲行选择与播放的真实输入回归。
use super::{activate, click, find, fixture, key, model, render};
use crate::{AppWindow, CatalogRow};
use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{cell::RefCell, rc::Rc};

fn position(element: &ElementHandle, x: f32, y: f32) -> LogicalPosition {
    let origin = element.absolute_position();
    let size = element.size();
    LogicalPosition::new(origin.x + size.width * x, origin.y + size.height * y)
}

fn move_to(ui: &AppWindow, point: LogicalPosition) {
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: point });
    render(ui);
}

fn press(ui: &AppWindow, point: LogicalPosition, down: bool) {
    ui.window().dispatch_event(if down {
        WindowEvent::PointerPressed {
            position: point,
            button: PointerEventButton::Left,
        }
    } else {
        WindowEvent::PointerReleased {
            position: point,
            button: PointerEventButton::Left,
        }
    });
    render(ui);
}

fn brightness(ui: &AppWindow, point: LogicalPosition) -> u32 {
    let frame = ui.window().take_snapshot().unwrap();
    let pixel = frame.as_slice()[point.y as usize * frame.width() as usize + point.x as usize];
    u32::from(pixel.r) + u32::from(pixel.g) + u32::from(pixel.b)
}

#[test]
fn cards_keep_hitboxes_and_playlist_grid_has_no_hover_tint() {
    let (ui, _, _) = fixture();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_open_facet(move |_, id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_open_cloud(move |id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_browse_open(move |_, id| sink.borrow_mut().push(id.to_string()));
    ui.set_browse_rows(model(
        ui.get_browse_rows()
            .iter()
            .map(|row| CatalogRow {
                kind: "专辑".into(),
                ..row
            })
            .collect(),
    ));
    for (page, label, id) in [
        ("local-albums", "打开专辑：城市来信 · 第 1 辑", "album:0"),
        (
            "saved",
            "打开播放列表：夜色手记 · 1",
            "apple-music:library-playlist:p.0",
        ),
        ("catalog-detail", "查看专辑：城市来信 01", "catalog:0"),
    ] {
        ui.set_page_id(page.into());
        render(&ui);
        let card = find(&ui, label);
        let geometry = (card.absolute_position(), card.size());
        let point = position(&card, 0.5, 0.3);
        move_to(&ui, LogicalPosition::new(900., 10.));
        let idle = brightness(&ui, point);
        move_to(&ui, point);
        let hover = brightness(&ui, point);
        assert_eq!(hover, idle, "{page} 卡片不应在悬停时变暗");
        press(&ui, point, true);
        assert!(brightness(&ui, point) < hover, "{page} 卡片缺少按下反馈");
        assert_eq!((card.absolute_position(), card.size()), geometry);
        assert!(actions.borrow().is_empty(), "按下前不得派发打开动作");
        press(&ui, point, false);
        assert_eq!(actions.borrow().as_slice(), [id]);
        actions.borrow_mut().clear();
        if page == "saved" {
            assert_eq!(ui.get_page_id(), "lists");
            ui.set_page_id(page.into());
            render(&ui);
        }
        move_to(&ui, LogicalPosition::new(900., 10.));
        assert_eq!(brightness(&ui, point), idle, "{page} 移出未恢复");
    }
    ui.hide().unwrap();
}

#[test]
fn song_rows_select_then_activate_by_keyboard_and_keep_child_actions_separate() {
    let (ui, _, _) = fixture();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_detail_play(move |_, id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_browse_open(move |_, id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    ui.set_search_scope(1);
    ui.set_catalog_query_text("夜色".into());
    for (page, label, more_label, id) in [
        (
            "local-detail",
            "选择歌曲：夜色手记 01",
            "歌曲操作：夜色手记 01",
            "local:0",
        ),
        (
            "catalog-detail",
            "选择歌曲：城市来信 01",
            "歌曲操作：城市来信 01",
            "catalog:0",
        ),
        (
            "apple",
            "选择资料库歌曲：夜色手记 01",
            "资料库歌曲操作：夜色手记 01",
            "local:0",
        ),
    ] {
        ui.set_page_id(page.into());
        render(&ui);
        let row = find(&ui, label);
        let more = find(&ui, more_label);
        let point = position(&row, 0.4, 0.5);
        let sample = position(&row, 0.7, 0.15);
        move_to(&ui, LogicalPosition::new(900., 10.));
        assert_eq!(
            more.computed_opacity(),
            if page == "local-detail" { 1. } else { 0. }
        );
        move_to(&ui, point);
        assert_eq!(more.computed_opacity(), 1.);
        let hover = brightness(&ui, sample);
        press(&ui, point, true);
        assert!(brightness(&ui, sample) < hover, "{page} 行缺少按下反馈");
        press(&ui, point, false);
        assert_eq!(row.accessible_item_selected(), Some(true));
        assert!(actions.borrow().is_empty(), "单击只能选择，不能播放");
        key(&ui, Key::Return, true);
        key(&ui, Key::Return, false);
        assert_eq!(actions.borrow().as_slice(), [id]);
        actions.borrow_mut().clear();
        activate(&ui, more_label);
        assert!(actions.borrow().is_empty(), "更多按钮不能触发行播放");
        key(&ui, Key::Escape, true);
        key(&ui, Key::Escape, false);
    }
    ui.hide().unwrap();
}

#[test]
fn loading_catalog_rows_and_disabled_settings_do_not_dispatch_actions() {
    let (ui, _, _) = fixture();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_browse_open(move |_, id| sink.borrow_mut().push(id.to_string()));
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_loading(true);
    render(&ui);
    click(&ui, "选择歌曲：城市来信 01");
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert!(actions.borrow().is_empty());
    ui.set_browse_loading(false);
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(actions.borrow().as_slice(), ["catalog:0"]);
    ui.set_settings_open(true);
    ui.set_settings_tab(0);
    render(&ui);
    let control = find(&ui, "降低透明度，当前渲染器使用不透明表面");
    assert_eq!(control.accessible_enabled(), Some(false));
    assert!(control.computed_opacity() < 1.);
    activate(&ui, "降低透明度，当前渲染器使用不透明表面");
    assert!(!ui.get_reduced_transparency());
    ui.hide().unwrap();
}

#[test]
fn mini_player_overlays_square_artwork_and_keeps_controls_reachable_when_faded() {
    let (ui, surface, _) = fixture();
    ui.set_page_id("now".into());
    ui.set_miniplayer_mode(true);
    ui.set_panel_id("lyrics".into());
    surface.set_size(slint::PhysicalSize::new(380, 600));
    render(&ui);
    let cover = find(&ui, "当前曲目封面");
    assert_eq!(cover.size().width, 380.);
    assert_eq!(cover.size().height, 380.);
    let expand = find(&ui, "展开播放器");
    move_to(&ui, LogicalPosition::new(370., 590.));
    assert_eq!(expand.computed_opacity(), 0.);
    move_to(&ui, LogicalPosition::new(190., 190.));
    assert_eq!(expand.computed_opacity(), 1.);
    let progress = ElementHandle::find_by_element_type_name(&ui, "Rail")
        .find(|element| {
            element
                .accessible_label()
                .is_some_and(|label| label.starts_with("播放进度"))
        })
        .unwrap();
    assert!(progress.absolute_position().y > 250.);
    assert!(progress.absolute_position().y + progress.size().height < 380.);
    click(&ui, "关闭歌词");
    assert_eq!(ui.get_panel_id(), "");
    assert_eq!(ui.window().size(), slint::PhysicalSize::new(380, 380));
    move_to(&ui, LogicalPosition::new(190., 190.));
    click(&ui, "展开播放器");
    assert!(!ui.get_miniplayer_mode());
    ui.hide().unwrap();
}

#[test]
fn collection_playlist_uses_cover_rows_and_keeps_header_actions_stable() {
    let (ui, surface, _) = fixture();
    surface.set_size(slint::PhysicalSize::new(1340, 784));
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_playlist(true);
    ui.set_browse_cover(ui.get_artwork());
    ui.set_browse_subtitle("每周精选".into());
    ui.set_browse_description("发现你可能喜欢的新歌。每周五更新。".into());
    render(&ui);
    let cover = find(&ui, "夜色手记的封面");
    assert_eq!(cover.size(), slint::LogicalSize::new(270., 270.));
    assert_eq!(cover.absolute_position(), LogicalPosition::new(248., 52.));
    let row = find(&ui, "选择歌曲：城市来信 01");
    assert_eq!(row.size().height, 56.);
    assert_eq!(row.absolute_position().y, 392.);
    let more = find(&ui, "歌曲操作：城市来信 01");
    assert_eq!(more.computed_opacity(), 1.);
    let shuffle = find(&ui, "随机播放");
    assert_eq!(shuffle.size(), slint::LogicalSize::new(36., 36.));
    assert_eq!(
        shuffle.absolute_position(),
        LogicalPosition::new(550., 286.)
    );
    let point = position(&shuffle, 0.22, 0.22);
    move_to(&ui, LogicalPosition::new(900., 10.));
    let idle = brightness(&ui, point);
    move_to(&ui, point);
    assert_eq!(brightness(&ui, point), idle);
    let shuffled = Rc::new(RefCell::new(0));
    let sink = shuffled.clone();
    ui.on_browse_shuffle(move || *sink.borrow_mut() += 1);
    press(&ui, point, true);
    assert!(brightness(&ui, point) < idle);
    assert_eq!(*shuffled.borrow(), 0);
    press(&ui, point, false);
    assert_eq!(*shuffled.borrow(), 1);
    let row_point = position(&row, 0.7, 0.2);
    move_to(&ui, row_point);
    press(&ui, row_point, true);
    press(&ui, row_point, false);
    let frame = ui.window().take_snapshot().unwrap();
    let pixel =
        frame.as_slice()[row_point.y as usize * frame.width() as usize + row_point.x as usize];
    assert!(pixel.b > 180 && pixel.r < 20 && pixel.g < 120);
    ui.set_light_theme(false);
    render(&ui);
    ui.hide().unwrap();
}

#[test]
fn duplicate_playlist_rows_play_the_clicked_occurrence() {
    let (ui, _, _) = fixture();
    ui.set_page_id("local-detail".into());
    use slint::Model as _;
    let original = ui.get_local_detail_rows().row_data(0).unwrap();
    let repeated = crate::MusicRow {
        title: "同一首歌的第二次出现".into(),
        ..original.clone()
    };
    ui.set_local_detail_rows(slint::ModelRc::new(slint::VecModel::from(vec![
        original, repeated,
    ])));
    let result = Rc::new(RefCell::new(Vec::new()));
    let sink = result.clone();
    ui.on_detail_play(move |index, id| sink.borrow_mut().push((index, id.to_string())));
    super::click(&ui, "播放：同一首歌的第二次出现");
    assert_eq!(result.borrow().as_slice(), &[(1, "local:0".to_string())]);
}

fn jump_list(ui: &AppWindow, delta_y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(660., 360.),
        delta_x: 0.,
        delta_y,
    });
    render(ui);
}

#[test]
fn long_playlist_releases_distant_rows_and_plays_the_right_occurrence_after_a_jump() {
    let (ui, surface, _) = fixture();
    surface.set_size(slint::PhysicalSize::new(1024, 670));
    ui.set_page_id("local-detail".into());
    ui.set_local_detail_rows(model(
        (0..501)
            .map(|i| crate::MusicRow {
                id: format!("local:{}", i % 10).into(),
                title: format!("长歌单 {i}").into(),
                ..Default::default()
            })
            .collect(),
    ));
    let played = Rc::new(RefCell::new(Vec::new()));
    let sink = played.clone();
    ui.on_detail_play(move |index, id| sink.borrow_mut().push((index, id.to_string())));
    let first = find(&ui, "选择歌曲：长歌单 0");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "选择歌曲：长歌单 500")
            .next()
            .is_none()
    );
    jump_list(&ui, -60000.);
    assert!(!first.is_valid());
    let last = find(&ui, "选择歌曲：长歌单 500");
    assert!(last.absolute_position().y + last.size().height <= 670. - 70.);
    click(&ui, "播放：长歌单 500");
    jump_list(&ui, 60000.);
    assert!(!last.is_valid());
    click(&ui, "播放：长歌单 0");
    assert_eq!(
        &*played.borrow(),
        &[(500, "local:0".to_owned()), (0, "local:0".to_owned())]
    );
}

#[test]
fn long_album_grid_keeps_card_identity_across_jumps_and_column_changes() {
    let (ui, surface, _) = fixture();
    ui.set_page_id("local-albums".into());
    ui.set_album_cards(model(
        (0..503)
            .map(|i| crate::FacetRow {
                id: format!("album:{i}").into(),
                name: format!("专辑 {i}").into(),
                ..Default::default()
            })
            .collect(),
    ));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_open_facet(move |_, id| sink.borrow_mut().push(id.to_string()));
    let first = find(&ui, "打开专辑：专辑 0");
    jump_list(&ui, -100000.);
    assert!(!first.is_valid());
    click(&ui, "打开专辑：专辑 502");
    surface.set_size(slint::PhysicalSize::new(860, 610));
    render(&ui);
    jump_list(&ui, -100000.);
    click(&ui, "打开专辑：专辑 502");
    jump_list(&ui, 100000.);
    click(&ui, "打开专辑：专辑 0");
    assert_eq!(&*opened.borrow(), &["album:502", "album:502", "album:0"]);
}

#[test]
fn approaching_the_end_requests_one_page_and_keeps_existing_rows_interactive() {
    let (ui, _, _) = fixture();
    let requests = Rc::new(std::cell::Cell::new(0));
    let sink = requests.clone();
    ui.on_browse_more_items(move || sink.set(sink.get() + 1));
    ui.set_browse_editorial(true);
    ui.set_browse_rows(model(
        (0..30)
            .map(|i| CatalogRow {
                id: format!("{i}").into(),
                title: format!("榜单 {i}").into(),
                kind: "歌曲".into(),
                ..Default::default()
            })
            .collect(),
    ));
    ui.set_browse_more(true);
    ui.set_page_id("catalog-detail".into());
    render(&ui);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "载入更多")
            .next()
            .is_none()
    );
    assert_eq!(requests.get(), 0);
    jump_list(&ui, -5000.);
    render(&ui);
    assert_eq!(requests.get(), 1);
    ui.set_browse_loading(true);
    render(&ui);
    assert!(find(&ui, "正在载入下一页").size().height > 0.);
    let position = ui.get_browse_scroll_y();
    ui.set_browse_rows(model(
        (0..55)
            .map(|i| CatalogRow {
                id: format!("{i}").into(),
                title: format!("榜单 {i}").into(),
                kind: "歌曲".into(),
                ..Default::default()
            })
            .collect(),
    ));
    ui.set_browse_loading(false);
    render(&ui);
    assert_eq!(ui.get_browse_scroll_y(), position);
    assert_eq!(requests.get(), 1);
    jump_list(&ui, -5000.);
    render(&ui);
    assert_eq!(requests.get(), 2);
    ui.set_browse_failed(true);
    render(&ui);
    assert_eq!(requests.get(), 2);
    assert!(find(&ui, "重试").size().height > 0.);
    ui.set_browse_more(false);
    ui.set_browse_failed(false);
    render(&ui);
    assert_eq!(requests.get(), 2);
    ui.hide().unwrap();
}
