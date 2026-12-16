//! 内容页面的布局、选择、菜单与搜索交互验证。
use crate::{AppWindow, CatalogRow, CloudRow, FacetRow, MusicRow, PlaylistRow, ResultSection};
use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, Model, ModelRc, PhysicalSize, SharedString, VecModel,
    platform::{
        self, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{cell::RefCell, path::Path, rc::Rc};

type Clipboard = Rc<RefCell<String>>;
struct Surface(Rc<MinimalSoftwareWindow>, Clipboard);
impl Platform for Surface {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn set_clipboard_text(&self, text: &str, clipboard: platform::Clipboard) {
        if clipboard == platform::Clipboard::DefaultClipboard {
            self.1.replace(text.to_owned());
        }
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}

fn fixture() -> (AppWindow, Rc<MinimalSoftwareWindow>, Clipboard) {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clipboard = Rc::new(RefCell::new(String::new()));
    platform::set_platform(Box::new(Surface(surface.clone(), clipboard.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    crate::shell_ui::wire(&ui);
    let weak = ui.as_weak();
    ui.on_navigate(move |page| {
        if let Some(ui) = weak.upgrade() {
            ui.set_page_id(page);
        }
    });
    ui.set_light_theme(true);
    ui.set_reduced_motion(true);
    ui.set_glass_supported(false);
    ui.set_signed_in(true);
    ui.set_online_content_ready(true);
    ui.set_storage_available(true);
    ui.set_library_summary("30 首歌曲 · 12 张专辑".into());
    let cover = slint::Image::load_from_path(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/night-notes.png"),
    )
    .unwrap();
    ui.set_artwork(cover.clone());
    ui.set_current_id("queue:0".into());
    ui.set_current_title("夜色手记".into());
    ui.set_current_artist("怡宝测试乐队".into());
    ui.set_total("3:28".into());
    let tracks = model(
        (0..30)
            .map(|i| MusicRow {
                id: format!("local:{i}").into(),
                title: format!("夜色手记 {:02}", i + 1).into(),
                detail: "怡宝测试乐队 · 城市来信".into(),
                duration: "3:28".into(),
                artist: "怡宝测试乐队".into(),
                album: "城市来信".into(),
            })
            .collect(),
    );
    ui.set_library_rows(tracks.clone());
    ui.set_library_search_rows(tracks.clone());
    ui.set_recent_rows(tracks.clone());
    ui.set_added_rows(tracks.clone());
    ui.set_local_detail_rows(tracks);
    ui.set_local_detail_title("夜色手记与城市来信".into());
    ui.set_local_detail_artwork(cover.clone());
    ui.set_local_detail_artist("怡宝测试乐队".into());
    let albums = model(
        (0..12)
            .map(|i| FacetRow {
                id: format!("album:{i}").into(),
                name: format!("城市来信 · 第 {} 辑", i + 1).into(),
                artist: "怡宝测试乐队".into(),
                cover: cover.clone(),
            })
            .collect(),
    );
    ui.set_album_cards(albums.clone());
    ui.set_recent_album_cards(albums.clone());
    ui.set_artist_cards(albums);
    ui.set_cloud_playlists(model(
        (0..6)
            .map(|i| PlaylistRow {
                id: format!("apple-music:library-playlist:p.{i}").into(),
                name: format!("夜色手记 · {}", i + 1).into(),
                editable: i % 2 == 0,
                cover: cover.clone(),
            })
            .collect(),
    ));
    let songs: Vec<_> = (0..12)
        .map(|i| CatalogRow {
            id: format!("catalog:{i}").into(),
            title: format!("城市来信 {:02}", i + 1).into(),
            kind: "歌曲".into(),
            detail: "怡宝测试乐队".into(),
            cover: cover.clone(),
            share_url: format!("https://music.apple.com/cn/song/fixture/{i}").into(),
        })
        .collect();
    let albums = songs
        .iter()
        .map(|song| CatalogRow {
            kind: "专辑".into(),
            ..song.clone()
        })
        .collect();
    let artists = songs
        .iter()
        .take(8)
        .map(|song| CatalogRow {
            kind: "艺人".into(),
            ..song.clone()
        })
        .collect();
    ui.set_catalog_sections(model(vec![
        ResultSection {
            name: "最佳结果".into(),
            top: true,
            shelf: false,
            items: model(songs[..8].to_vec()),
        },
        ResultSection {
            name: "艺人".into(),
            top: false,
            shelf: true,
            items: model(artists),
        },
        ResultSection {
            name: "专辑".into(),
            top: false,
            shelf: true,
            items: model(albums),
        },
        ResultSection {
            name: "歌曲".into(),
            top: false,
            shelf: false,
            items: model(songs.clone()),
        },
    ]));
    ui.set_browse_rows(model(songs));
    ui.set_browse_title("夜色手记".into());
    ui.set_cloud_rows(model(
        (0..30)
            .map(|i| CloudRow {
                id: format!("cloud:{i}").into(),
                title: format!("云端曲目 {:02}", i + 1).into(),
                detail: "怡宝测试乐队".into(),
                album: "城市来信".into(),
                duration: "3:28".into(),
                playable: i != 1,
            })
            .collect(),
    ));
    ui.set_cloud_id("cloud:list".into());
    ui.set_cloud_name("夜色手记".into());
    ui.set_cloud_playable(true);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1246, 767));
    render(&ui);
    (ui, surface, clipboard)
}

fn render(ui: &AppWindow) {
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
}
fn find(ui: &AppWindow, label: &str) -> ElementHandle {
    render(ui);
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|element| {
            let size = element.size();
            size.width > 0. && size.height > 0.
        })
        .unwrap_or_else(|| panic!("没有找到控件：{label}"))
}
fn activate(ui: &AppWindow, label: &str) {
    find(ui, label).mock_single_click(PointerEventButton::Left);
    render(ui);
}
fn click(ui: &AppWindow, label: &str) {
    let element = find(ui, label);
    let p = element.absolute_position();
    let s = element.size();
    let position = LogicalPosition::new(p.x + s.width * 0.4, p.y + s.height / 2.);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    render(ui);
}
fn key(ui: &AppWindow, key: Key, pressed: bool) {
    let text = key.into();
    ui.window().dispatch_event(if pressed {
        WindowEvent::KeyPressed { text }
    } else {
        WindowEvent::KeyReleased { text }
    });
    render(ui);
}

#[test]
fn content_pages_render_with_real_components_and_fixture_artwork() {
    let (ui, surface, _) = fixture();
    for page in [
        "home",
        "library",
        "local-albums",
        "local-artists",
        "apple",
        "local-detail",
        "catalog-detail",
        "lists",
        "saved",
        "settings",
    ] {
        ui.set_settings_open(page == "settings");
        ui.set_page_id(if page == "settings" { "home" } else { page }.into());
        render(&ui);
    }
    surface.set_size(PhysicalSize::new(730, 510));
    for page in ["library", "apple", "local-detail", "lists", "settings"] {
        ui.set_settings_open(page == "settings");
        ui.set_page_id(if page == "settings" { "home" } else { page }.into());
        render(&ui);
        assert_eq!(
            ui.window().take_snapshot().unwrap().width(),
            730,
            "页面不得撑宽紧凑窗口"
        );
    }
    ui.hide().unwrap();
}

#[test]
fn library_table_more_buttons_are_visible_and_accented_while_idle() {
    let (ui, surface, _) = fixture();
    ui.set_page_id("library".into());
    for light in [true, false] {
        ui.set_light_theme(light);
        for (width, height) in [(1246, 767), (730, 510)] {
            surface.set_size(PhysicalSize::new(width, height));
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(10., 10.),
            });
            render(&ui);
            assert_eq!(ui.get_table_selected_ids().row_count(), 0);
            for number in 1..=3 {
                let label = format!("更多操作：夜色手记 {number:02}");
                let more = find(&ui, &label);
                assert_eq!(more.computed_opacity(), 1., "{label} 空闲时应可见");
                let origin = more.absolute_position();
                let size = more.size();
                let frame = ui.window().take_snapshot().unwrap();
                let mut accent_pixels = 0;
                for y in origin.y.ceil() as usize..(origin.y + size.height).floor() as usize {
                    for x in origin.x.ceil() as usize..(origin.x + size.width).floor() as usize {
                        let pixel = frame.as_slice()[y * frame.width() as usize + x];
                        if i16::from(pixel.b) - i16::from(pixel.r) > 60
                            && i16::from(pixel.b) - i16::from(pixel.g) > 30
                        {
                            accent_pixels += 1;
                        }
                    }
                }
                assert!(accent_pixels >= 3, "{label} 空闲时应绘制强调色三点");
            }
        }
    }
    ui.hide().unwrap();
}

#[test]
fn library_table_more_selects_its_row_without_playing_or_enqueuing() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_enqueue(move |id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_enqueue_next(move |id| sink.borrow_mut().push(id.to_string()));
    let sink = actions.clone();
    ui.on_show_track_details(move |id| sink.borrow_mut().push(id.to_string()));
    for (number, id) in [(1, "local:0"), (3, "local:2")] {
        click(&ui, &format!("更多操作：夜色手记 {number:02}"));
        assert_eq!(
            ui.get_table_selected_ids()
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>(),
            [id]
        );
        let row = find(
            &ui,
            &format!("夜色手记 {number:02}，怡宝测试乐队 · 城市来信"),
        );
        assert_eq!(row.accessible_item_selected(), Some(true));
        assert!(find(&ui, "下一首播放").computed_opacity() > 0.);
        assert!(actions.borrow().is_empty(), "打开更多菜单只能选中歌曲");
        key(&ui, Key::Escape, true);
        key(&ui, Key::Escape, false);
        assert!(actions.borrow().is_empty(), "关闭菜单不能派发歌曲动作");
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "下一首播放")
                .next()
                .is_none()
        );
    }
    ui.hide().unwrap();
}

#[test]
fn library_table_more_menu_anchors_at_row_top_and_dispatches_once_to_its_track() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(("play", id.to_string())));
    let sink = actions.clone();
    ui.on_enqueue_next(move |id| sink.borrow_mut().push(("next", id.to_string())));
    let sink = actions.clone();
    ui.on_enqueue(move |id| sink.borrow_mut().push(("last", id.to_string())));
    let sink = actions.clone();
    ui.on_show_track_details(move |id| sink.borrow_mut().push(("details", id.to_string())));
    let sink = actions.clone();
    ui.on_enqueue_selection(move |_, _| sink.borrow_mut().push(("batch", String::new())));
    for (number, id) in [(2, "local:1"), (4, "local:3")] {
        for (label, action) in [
            ("播放", "play"),
            ("下一首播放", "next"),
            ("最后播放", "last"),
            ("显示歌曲详情", "details"),
        ] {
            let more_label = format!("更多操作：夜色手记 {number:02}");
            let more = find(&ui, &more_label);
            let row = find(
                &ui,
                &format!("夜色手记 {number:02}，怡宝测试乐队 · 城市来信"),
            );
            let anchor = LogicalPosition::new(
                more.absolute_position().x + more.size().width / 2.,
                row.absolute_position().y,
            );
            click(&ui, &more_label);
            assert!(actions.borrow().is_empty(), "打开菜单不能派发歌曲动作");
            if action == "play" {
                // Cupertino 菜单首项位于锚点下方；按窗口坐标命中以验证菜单位置。
                let position = LogicalPosition::new(anchor.x + 80., anchor.y + 15.);
                ui.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerPressed {
                    position,
                    button: PointerEventButton::Left,
                });
                ui.window().dispatch_event(WindowEvent::PointerReleased {
                    position,
                    button: PointerEventButton::Left,
                });
                render(&ui);
            } else {
                activate(&ui, label);
            }
            assert_eq!(actions.borrow().as_slice(), [(action, id.to_owned())]);
            actions.borrow_mut().clear();
            assert!(
                ElementHandle::find_by_accessible_label(&ui, "下一首播放")
                    .next()
                    .is_none(),
                "执行动作后应关闭菜单"
            );
        }
    }
    ui.hide().unwrap();
}

#[test]
fn table_selection_batches_and_details_keep_track_identity() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    render(&ui);
    let details = Rc::new(RefCell::new(Vec::new()));
    let sink = details.clone();
    ui.on_show_track_details(move |id| sink.borrow_mut().push(id.to_string()));
    let batches = Rc::new(RefCell::new(Vec::new()));
    let sink = batches.clone();
    ui.on_enqueue_selection(move |ids, next| {
        sink.borrow_mut().push((
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            next,
        ))
    });
    click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    assert_eq!(
        ui.get_table_selected_ids().iter().collect::<Vec<_>>(),
        vec![SharedString::from("local:0")]
    );
    key(&ui, Key::Control, true);
    click(&ui, "夜色手记 03，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Control, false);
    assert_eq!(ui.get_table_selected_ids().row_count(), 2);
    key(&ui, Key::Shift, true);
    click(&ui, "夜色手记 05，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Shift, false);
    assert_eq!(
        ui.get_table_selected_ids()
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>(),
        ["local:2", "local:3", "local:4"]
    );
    activate(&ui, "更多操作：夜色手记 04");
    activate(&ui, "所选歌曲下一首播放");
    assert_eq!(
        *batches.borrow(),
        vec![(
            vec![
                "local:2".to_owned(),
                "local:3".to_owned(),
                "local:4".to_owned()
            ],
            true
        )]
    );
    activate(&ui, "更多操作：夜色手记 02");
    activate(&ui, "显示歌曲详情");
    assert_eq!(*details.borrow(), vec!["local:1".to_owned()]);
    ui.hide().unwrap();
}

#[test]
fn table_tab_focus_targets_its_row_and_preserves_selected_neighbors() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    let played = Rc::new(RefCell::new(Vec::new()));
    let sink = played.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    for _ in 0..3 {
        key(&ui, Key::Tab, true);
        key(&ui, Key::Tab, false);
    }
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(played.borrow().as_slice(), ["local:1"]);
    assert_eq!(
        ui.get_table_selected_ids().iter().collect::<Vec<_>>(),
        [SharedString::from("local:1")]
    );

    click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Control, true);
    click(&ui, "夜色手记 02，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Control, false);
    key(&ui, Key::Shift, true);
    for _ in 0..3 {
        key(&ui, Key::Tab, true);
        key(&ui, Key::Tab, false);
    }
    key(&ui, Key::Shift, false);
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(played.borrow().as_slice(), ["local:1", "local:0"]);
    assert_eq!(
        ui.get_table_selected_ids().iter().collect::<Vec<_>>(),
        [SharedString::from("local:0"), SharedString::from("local:1")],
        "返回已选中行的键盘焦点应保留多选"
    );
    ui.hide().unwrap();
}

#[test]
fn replacing_table_rows_clears_stale_keyboard_target_and_range_anchor() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    let played = Rc::new(RefCell::new(Vec::new()));
    let sink = played.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    for _ in 0..4 {
        key(&ui, Key::DownArrow, true);
        key(&ui, Key::DownArrow, false);
    }
    let rows = ui.get_library_rows();
    ui.set_library_rows(model(vec![
        rows.row_data(1).unwrap(),
        rows.row_data(0).unwrap(),
    ]));
    render(&ui);
    assert_eq!(ui.get_table_selected_ids().row_count(), 0);
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert!(played.borrow().is_empty());
    key(&ui, Key::Shift, true);
    key(&ui, Key::DownArrow, true);
    key(&ui, Key::DownArrow, false);
    key(&ui, Key::Shift, false);
    assert_eq!(
        ui.get_table_selected_ids().iter().collect::<Vec<_>>(),
        [SharedString::from("local:1")]
    );
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert_eq!(played.borrow().as_slice(), ["local:1"]);
    ui.hide().unwrap();
}

#[test]
fn library_search_more_selects_the_menu_target_without_playing() {
    let (ui, _, _) = fixture();
    ui.set_page_id("apple".into());
    ui.set_search_scope(1);
    ui.set_catalog_query_text("夜色".into());
    let played = Rc::new(RefCell::new(Vec::new()));
    let sink = played.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    click(&ui, "选择资料库歌曲：夜色手记 01");
    click(&ui, "资料库歌曲操作：夜色手记 02");
    assert_eq!(
        find(&ui, "选择资料库歌曲：夜色手记 01").accessible_item_selected(),
        Some(false)
    );
    assert_eq!(
        find(&ui, "选择资料库歌曲：夜色手记 02").accessible_item_selected(),
        Some(true)
    );
    assert!(played.borrow().is_empty());
    activate(&ui, "播放");
    assert_eq!(played.borrow().as_slice(), ["local:1"]);
    ui.hide().unwrap();
}

#[test]
fn search_scope_focus_and_sharing_dispatch_once() {
    let (ui, _, clipboard) = fixture();
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("城市".into());
    ui.set_search_focus_request(1);
    render(&ui);
    let queries = Rc::new(RefCell::new(Vec::new()));
    let sink = queries.clone();
    ui.on_search_library(move |query| sink.borrow_mut().push(query.to_string()));
    let plays = Rc::new(RefCell::new(Vec::new()));
    let sink = plays.clone();
    ui.on_play_track(move |id| sink.borrow_mut().push(id.to_string()));
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: "来信".into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: "来信".into(),
    });
    render(&ui);
    assert!(ui.get_catalog_query_text().contains("来信"));
    activate(&ui, "搜索范围：资料库");
    assert_eq!(
        queries.borrow().as_slice(),
        [ui.get_catalog_query_text().as_str()]
    );
    activate(&ui, "播放：夜色手记 01");
    assert_eq!(plays.borrow().as_slice(), ["local:0"]);
    activate(&ui, "搜索范围：cestbon");
    activate(&ui, "更多操作：城市来信 01");
    activate(&ui, "分享链接…");
    assert!(clipboard.borrow().is_empty());
    activate(&ui, "复制链接");
    assert_eq!(
        clipboard.borrow().as_str(),
        "https://music.apple.com/cn/song/fixture/0"
    );
    ui.hide().unwrap();
}

#[test]
fn discovery_sharing_copies_the_selected_result_and_closes_on_navigation() {
    let (ui, _, clipboard) = fixture();
    ui.set_online_page("discover".into());
    ui.set_online_sections(model(vec![crate::FeedShelf {
        id: "editorial".into(),
        title: "编辑精选".into(),
        layout: 4,
        items: model(
            ui.get_catalog_sections()
                .row_data(0)
                .unwrap()
                .items
                .iter()
                .map(|row| crate::FeedTile {
                    key: row.id,
                    title: row.title,
                    subtitle: row.detail,
                    kind: row.kind,
                    cover: row.cover,
                    share_url: row.share_url,
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }]));
    ui.set_page_id("discover".into());
    click(&ui, "更多操作：城市来信 02");
    activate(&ui, "分享链接…");
    assert!(clipboard.borrow().is_empty());
    click(&ui, "复制链接");
    assert_eq!(
        clipboard.borrow().as_str(),
        "https://music.apple.com/cn/song/fixture/1"
    );
    click(&ui, "关闭分享");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "复制链接")
            .next()
            .is_none()
    );
    click(&ui, "更多操作：城市来信 01");
    activate(&ui, "分享链接…");
    ui.set_page_id("home".into());
    render(&ui);
    ui.set_page_id("discover".into());
    render(&ui);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "复制链接")
            .next()
            .is_none()
    );
    ui.hide().unwrap();
}

#[test]
fn settings_keyboard_stays_inside_the_dialog_and_escape_restores_shell_shortcuts() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    ui.set_panel_id("lyrics".into());
    ui.set_settings_open(true);
    render(&ui);
    key(&ui, Key::Shift, true);
    key(&ui, Key::Tab, true);
    key(&ui, Key::Tab, false);
    key(&ui, Key::Shift, false);
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert!(!ui.get_settings_open(), "反向 Tab 应落在固定底栏的完成按钮");
    ui.set_settings_open(true);
    render(&ui);
    click(&ui, "完成");
    ui.set_settings_open(true);
    render(&ui);
    key(&ui, Key::Shift, true);
    key(&ui, Key::Tab, true);
    key(&ui, Key::Tab, false);
    key(&ui, Key::Shift, false);
    key(&ui, Key::Tab, true);
    key(&ui, Key::Tab, false);
    key(&ui, Key::Return, true);
    key(&ui, Key::Return, false);
    assert!(!ui.get_settings_open(), "正向 Tab 应返回关闭设置按钮");

    ui.set_settings_open(true);
    render(&ui);
    click(&ui, "播放设置");
    key(&ui, Key::Escape, true);
    key(&ui, Key::Escape, false);
    assert!(!ui.get_settings_open());
    assert_eq!(ui.get_page_id(), "library");
    assert_eq!(ui.get_panel_id(), "lyrics");
    key(&ui, Key::Escape, true);
    key(&ui, Key::Escape, false);
    assert!(ui.get_panel_id().is_empty(), "关闭后应恢复主窗键盘操作");
    ui.hide().unwrap();
}

#[test]
fn settings_sign_in_releases_the_overlay_for_the_account_dialog() {
    let (ui, _, _) = fixture();
    ui.set_signed_in(false);
    let logins = Rc::new(RefCell::new(0));
    let sink = logins.clone();
    let weak = ui.as_weak();
    ui.on_account_action(move || {
        *sink.borrow_mut() += 1;
        weak.unwrap().set_native_login_visible(true);
    });
    ui.set_settings_open(true);
    render(&ui);
    click(&ui, "登录");
    assert_eq!(*logins.borrow(), 1);
    assert!(!ui.get_settings_open());
    assert!(ui.get_native_login_visible());
    ui.hide().unwrap();
}

#[test]
fn settings_keep_navigation_and_done_visible_while_content_scrolls() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.set_settings_open(true);
    render(&ui);
    let tab_position = find(&ui, "播放设置").absolute_position();
    let done_position = find(&ui, "完成").absolute_position();
    assert!(done_position.y < 470.);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(520., 350.),
        delta_x: 0.,
        delta_y: -500.,
    });
    render(&ui);
    assert_eq!(find(&ui, "播放设置").absolute_position(), tab_position);
    assert_eq!(find(&ui, "完成").absolute_position(), done_position);
    click(&ui, "播放设置");
    let quality = find(&ui, "流播放音频质量");
    assert!(quality.absolute_position().y > 140. && quality.absolute_position().y < 390.);
    click(&ui, "文件设置");
    let choose = find(&ui, "选择音乐目录…");
    assert!(choose.absolute_position().y > 140. && choose.absolute_position().y < 390.);
    click(&ui, "完成");
    assert!(!ui.get_settings_open());
    ui.hide().unwrap();
}

#[test]
fn settings_and_playlist_menu_apply_only_explicit_actions() {
    let (ui, _, _) = fixture();
    ui.set_glass_supported(true);
    ui.set_settings_open(true);
    render(&ui);
    let opacity = Rc::new(RefCell::new(Vec::new()));
    let sink = opacity.clone();
    ui.on_change_transparency(move |value| sink.borrow_mut().push(value));
    activate(&ui, "降低透明度，使用不透明表面");
    assert!(ui.get_reduced_transparency());
    assert_eq!(opacity.borrow().as_slice(), [true]);
    ui.set_settings_tab(1);
    ui.set_settings_open(false);
    ui.set_page_id("saved".into());
    render(&ui);
    let cloud = ui.global::<crate::CloudLibrary>();
    let appended = Rc::new(RefCell::new(Vec::new()));
    let sink = appended.clone();
    cloud.on_append(move |id, rows| {
        sink.borrow_mut()
            .push((id.to_string(), rows.iter().collect::<Vec<_>>()));
    });
    cloud.on_songs(|_| {
        model(vec![crate::SongChoice {
            id: "apple-music:library-song:i.100".into(),
            title: "孤岛".into(),
            artist: "林".into(),
        }])
    });
    activate(&ui, "歌单操作：夜色手记 · 1");
    activate(&ui, "添加歌曲…");
    activate(&ui, "选择歌曲：孤岛");
    assert!(appended.borrow().is_empty());
    activate(&ui, "添加 1 首");
    assert_eq!(
        *appended.borrow(),
        [(
            "apple-music:library-playlist:p.0".to_owned(),
            vec![SharedString::from("apple-music:library-song:i.100")]
        )]
    );
    ui.hide().unwrap();
}

#[test]
fn song_table_scrolls_last_row_above_the_floating_player() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    render(&ui);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(700., 400.),
        delta_x: 0.,
        delta_y: -5000.,
    });
    render(&ui);
    let last = find(&ui, "播放：夜色手记 30");
    let p = last.absolute_position();
    let s = last.size();
    assert!(
        p.y >= 0. && p.y + s.height <= 767. - 74.,
        "末行被悬浮播放条遮挡：{p:?} {s:?}"
    );
    ui.hide().unwrap();
}

#[test]
fn library_toolbar_and_song_density_match_reference_geometry() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    render(&ui);
    let toolbar = ElementHandle::find_by_element_type_name(&ui, "LibraryToolbar")
        .next()
        .unwrap();
    assert_eq!(toolbar.absolute_position(), LogicalPosition::new(208., 0.));
    assert_eq!(toolbar.size().height, 52.);
    let first = find(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    let second = find(&ui, "夜色手记 02，怡宝测试乐队 · 城市来信");
    assert_eq!(first.absolute_position().y, 74.);
    assert_eq!(
        second.absolute_position().y - first.absolute_position().y,
        22.
    );
    ui.set_page_id("local-albums".into());
    render(&ui);
    let toolbar = ElementHandle::find_by_element_type_name(&ui, "LibraryToolbar")
        .next()
        .unwrap();
    assert_eq!(toolbar.absolute_position(), LogicalPosition::new(208., 0.));
    let card = find(&ui, "打开专辑：城市来信 · 第 1 辑");
    assert_eq!(card.absolute_position(), LogicalPosition::new(242., 82.));
    ui.set_facet_query("第 2 辑".into());
    render(&ui);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "打开专辑：城市来信 · 第 1 辑")
            .next()
            .is_none()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "打开专辑：城市来信 · 第 2 辑")
            .next()
            .is_some()
    );
    ui.hide().unwrap();
}

#[path = "search_component_tests.rs"]
mod search_component_tests;

#[path = "search_history_tests.rs"]
mod search_history_tests;
#[path = "search_service_tests.rs"]
mod search_service_tests;

#[path = "home_component_tests.rs"]
mod home_component_tests;

#[path = "artist_component_tests.rs"]
mod artist_component_tests;
#[path = "online_feed_tests.rs"]
mod online_feed_tests;
#[path = "page_feedback_tests.rs"]
mod page_feedback_tests;

#[test]
fn login_keeps_the_account_through_retry_and_routes_keyboard_to_each_challenge() {
    use cestbon_bridge::{
        account::{AccountSnapshot, Phase},
        native::auth::{Challenge, ChallengeKind},
    };
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    let mut account = AccountSnapshot {
        login_visible: true,
        login_ready: true,
        ..Default::default()
    };
    let submissions = Rc::new(RefCell::new(Vec::new()));
    let sink = submissions.clone();
    ui.on_native_login(move |name, pass| {
        sink.borrow_mut().push((name.to_string(), pass.to_string()));
    });
    let codes = Rc::new(RefCell::new(Vec::new()));
    let sink = codes.clone();
    ui.on_native_code(move |code| sink.borrow_mut().push(code.to_string()));
    let decisions = Rc::new(RefCell::new(Vec::new()));
    let sink = decisions.clone();
    ui.on_native_choice(move |index| sink.borrow_mut().push(index));
    let weak = ui.as_weak();
    ui.on_native_cancel(move || weak.unwrap().set_native_login_visible(false));
    let presses = |value: Key| {
        key(&ui, value, true);
        key(&ui, value, false);
    };
    let type_text = |value: &str| {
        for ch in value.chars() {
            let text = SharedString::from(ch.to_string());
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        }
        render(&ui);
    };
    let present = |s: &AccountSnapshot| {
        crate::account_ui::publish_login(&ui, s);
        render(&ui);
    };
    present(&account);
    type_text("test@example.invalid");
    presses(Key::Return);
    type_text("one");
    presses(Key::Return);
    presses(Key::Return);
    assert_eq!(
        *submissions.borrow(),
        [("test@example.invalid".into(), "one".into())]
    );
    account.phase = Phase::Authenticating;
    account.status = "正在登录 Apple Music…".into();
    present(&account);
    account.phase = Phase::AwaitingChallenge;
    account.status.clear();
    account.challenge = Some(Challenge {
        id: 12,
        kind: ChallengeKind::Dialog,
        title: "请检查你输入的 Apple 账户和密码，然后重试。".into(),
        message: String::new(),
        choices: vec!["取消".into(), "重试".into()],
    });
    present(&account);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&ui, "取消")
            .filter(|e| e.size().width > 0.
                && e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button))
            .count(),
        1
    );
    click(&ui, "重试");
    assert_eq!(*decisions.borrow(), [1]);
    account.challenge = Some(Challenge {
        id: 13,
        kind: ChallengeKind::Credentials,
        title: String::new(),
        message: String::new(),
        choices: Vec::new(),
    });
    present(&account);
    presses(Key::Return);
    assert_eq!(submissions.borrow().len(), 1);
    type_text("two");
    presses(Key::Return);
    assert_eq!(
        submissions.borrow()[1],
        ("test@example.invalid".into(), "two".into())
    );
    account.challenge = Some(Challenge {
        id: 14,
        kind: ChallengeKind::VerificationCode,
        title: String::new(),
        message: String::new(),
        choices: Vec::new(),
    });
    ui.set_light_theme(false);
    present(&account);
    type_text("012345");
    presses(Key::Return);
    assert_eq!(*codes.borrow(), ["012345"]);
    account.phase = Phase::SignedOut;
    account.challenge = None;
    account.status = "未能登录 Apple Music。请检查 Apple 账户和密码后重试。".into();
    present(&account);
    presses(Key::Escape);
    assert!(!ui.get_native_login_visible());
    ui.hide().unwrap();
}

#[test]
fn settings_cancel_restores_previews_but_done_preserves_user_choices() {
    let (ui, _, _) = fixture();
    ui.set_show_translations(true);
    ui.set_settings_open(true);
    render(&ui);
    click(&ui, "显示歌词翻译，显示歌词文件提供的翻译");
    assert!(!ui.get_show_translations());
    click(&ui, "关闭设置");
    assert!(ui.get_show_translations());
    ui.set_settings_open(true);
    render(&ui);
    click(&ui, "显示歌词翻译，显示歌词文件提供的翻译");
    click(&ui, "完成");
    assert!(!ui.get_show_translations());
    ui.hide().unwrap();
}

#[test]
fn settings_only_change_queue_modes_after_confirmation() {
    let (ui, _, _) = fixture();
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    ui.global::<crate::PlaybackModes>()
        .on_toggle_auto_mix(move || sink.borrow_mut().push("mix"));
    let sink = events.clone();
    ui.global::<crate::PlaybackModes>()
        .on_toggle_autoplay(move || sink.borrow_mut().push("autoplay"));
    for close in ["关闭设置", "完成"] {
        ui.set_settings_tab(1);
        ui.set_settings_open(true);
        render(&ui);
        click(&ui, "歌曲过渡");
        click(&ui, "自动播放");
        click(&ui, "通用设置");
        assert!(events.borrow().is_empty());
        click(&ui, close);
    }
    assert_eq!(*events.borrow(), ["mix", "autoplay"]);
    ui.hide().unwrap();
}

#[test]
fn login_long_prompts_keep_cancel_visible_and_original_choice_order() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.set_native_challenge_kind("dialog".into());
    ui.set_native_challenge_title("请确认 Apple Music 播放请求".into());
    ui.set_native_challenge_message("请确认此设备上的音乐播放。".repeat(30).into());
    ui.set_native_choices(model(vec![
        "取消".into(),
        "稍后确认".into(),
        "允许在此设备上继续播放音乐".into(),
    ]));
    ui.set_native_login_visible(true);
    let choices = Rc::new(RefCell::new(Vec::new()));
    let sink = choices.clone();
    ui.on_native_choice(move |index| sink.borrow_mut().push(index));
    let cancel = find(&ui, "取消").absolute_position();
    assert!(cancel.y < 480.);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(330., 280.),
        delta_x: 0.,
        delta_y: -1000.,
    });
    render(&ui);
    assert_eq!(find(&ui, "取消").absolute_position(), cancel);
    click(&ui, "允许在此设备上继续播放音乐");
    assert_eq!(*choices.borrow(), [2]);
    ui.hide().unwrap();
}

#[test]
fn catalog_actions_send_the_song_or_create_a_cloud_playlist_with_it() {
    let (ui, _, _) = fixture();
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("城市".into());
    let cloud = ui.global::<crate::CloudLibrary>();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let sink = requests.clone();
    cloud.on_add(move |kind, id| sink.borrow_mut().push((kind.to_string(), id.to_string())));
    activate(&ui, "更多操作：城市来信 01");
    activate(&ui, "添加到资料库");
    assert_eq!(
        *requests.borrow(),
        [("歌曲".to_owned(), "catalog:0".to_owned())]
    );

    activate(&ui, "更多操作：城市来信 01");
    activate(&ui, "添加到播放列表");
    assert!(cloud.get_dialog().is_empty());
    find(&ui, "添加到：夜色手记 · 1");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "添加到：夜色手记 · 2")
            .next()
            .is_none()
    );
    let created = Rc::new(RefCell::new(Vec::new()));
    let sink = created.clone();
    cloud.on_create(move |name, ids| {
        sink.borrow_mut()
            .push((name, ids.iter().collect::<Vec<_>>()))
    });
    activate(&ui, "新建播放列表");
    click(&ui, "播放列表名称");
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: "夜航".into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: "夜航".into(),
    });
    activate(&ui, "创建");
    assert_eq!(
        *created.borrow(),
        [(
            SharedString::from("夜航"),
            vec![SharedString::from("apple-music:song:catalog:0")]
        )]
    );
    ui.hide().unwrap();
}

fn right_click(ui: &AppWindow, label: &str) {
    let item = find(ui, label);
    let p = item.absolute_position();
    let size = item.size();
    let position = LogicalPosition::new(p.x + size.width * 0.34, p.y + size.height * 0.4);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    let button = PointerEventButton::Right;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    render(ui);
}

#[test]
fn cloud_playlist_search_and_sort_keep_the_source_occurrence() {
    let (ui, surface, _) = fixture();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.set_page_id("lists".into());
    ui.set_cloud_id("apple-music:library-playlist:p.0".into());
    ui.set_cloud_editable(true);
    ui.set_cloud_rows(model(
        [("B", "blue"), ("C", "orange"), ("A", "blue"), ("B", "blue")]
            .into_iter()
            .map(|(title, artist)| CloudRow {
                id: format!("apple-music:library-song:i.{title}").into(),
                title: title.into(),
                detail: artist.into(),
                playable: true,
                ..Default::default()
            })
            .collect(),
    ));
    let plays = Rc::new(RefCell::new(Vec::new()));
    let sink = plays.clone();
    ui.on_play_cloud(move |_, index, id| sink.borrow_mut().push((index, id.to_string())));
    render(&ui);
    ui.set_cloud_query("BLUE".into());
    ui.set_cloud_sort_index(1);
    render(&ui);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "播放：C")
            .next()
            .is_none()
    );
    let order = ui.invoke_cloud_order(ui.get_cloud_rows(), ui.get_cloud_query(), 1);
    assert_eq!(order.iter().collect::<Vec<_>>(), [2, 0, 3]);
    let repeated = ElementHandle::find_by_accessible_label(&ui, "播放：B")
        .last()
        .unwrap();
    repeated.mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *plays.borrow(),
        [(3, "apple-music:library-song:i.B".into())]
    );
    ui.hide().unwrap();
}

#[test]
fn right_click_album_opens_a_cascade_and_preserves_the_original_resource() {
    let (ui, _, _) = fixture();
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("城市".into());
    ui.set_light_theme(false);
    ui.set_catalog_sections(model(vec![ui.get_catalog_sections().row_data(2).unwrap()]));
    let cloud = ui.global::<crate::CloudLibrary>();
    let copies = Rc::new(RefCell::new(Vec::new()));
    let sink = copies.clone();
    cloud.on_append_collection(move |kind, id, target| {
        sink.borrow_mut()
            .push((kind.to_string(), id.to_string(), target.to_string()))
    });
    right_click(&ui, "查看专辑：城市来信 01");
    let branch = find(&ui, "添加到播放列表");
    let pos = branch.absolute_position();
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(pos.x + 50., pos.y + 10.),
    });
    render(&ui);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(230));
    render(&ui);
    assert!(copies.borrow().is_empty());
    activate(&ui, "添加到：夜色手记 · 3");
    assert_eq!(
        *copies.borrow(),
        [(
            "专辑".into(),
            "catalog:0".into(),
            "apple-music:library-playlist:p.2".into()
        )]
    );
    assert!(cloud.get_dialog().is_empty());
    ui.hide().unwrap();
}

#[test]
fn right_click_cloud_song_adds_from_the_real_selection_without_playback() {
    let (ui, _, _) = fixture();
    ui.set_page_id("library".into());
    for (i, id) in [
        "apple-music:library-song:i.1",
        "apple-music:library-song:i.2",
    ]
    .iter()
    .enumerate()
    {
        let mut row = ui.get_library_rows().row_data(i).unwrap();
        row.id = (*id).into();
        ui.get_library_rows().set_row_data(i, row);
    }
    let cloud = ui.global::<crate::CloudLibrary>();
    let added = Rc::new(RefCell::new(Vec::new()));
    let sink = added.clone();
    cloud.on_append(move |list, ids| {
        sink.borrow_mut().push((
            list.to_string(),
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        ))
    });
    cloud.set_recent(model(vec![ui.get_cloud_playlists().row_data(2).unwrap()]));
    click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Shift, true);
    click(&ui, "夜色手记 02，怡宝测试乐队 · 城市来信");
    key(&ui, Key::Shift, false);
    right_click(&ui, "夜色手记 01，怡宝测试乐队 · 城市来信");
    activate(&ui, "添加到播放列表");
    assert_eq!(ui.get_table_selected_ids().row_count(), 2);
    activate(&ui, "添加到：夜色手记 · 1");
    assert_eq!(
        *added.borrow(),
        [(
            "apple-music:library-playlist:p.0".into(),
            vec![
                "apple-music:library-song:i.1".into(),
                "apple-music:library-song:i.2".into()
            ]
        )]
    );
    ui.hide().unwrap();
}

#[test]
fn software_update_keeps_download_and_install_as_separate_actions() {
    use crate::{SoftwareUpdate, UpdateAction as Action, UpdatePhase as Phase};
    let (ui, surface, _) = fixture();
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    crate::update_ui::bind(&ui, tx);
    let panel = ui.global::<SoftwareUpdate>();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.set_settings_tab(3);
    ui.set_settings_open(true);
    click(&ui, "检查更新…");
    assert!(panel.get_visible());
    assert_eq!(rx.try_recv(), Ok(Action::Check));
    panel.invoke_action(Action::Check);
    panel.invoke_action(Action::Install);
    assert!(rx.try_recv().is_err());
    panel.set_target_version("0.2.0-1".into());
    panel.set_size("75.5 MiB".into());
    panel.set_notes("改善播放体验。\n新增软件更新。\n".repeat(16).into());
    panel.set_phase(Phase::Available);
    panel.set_message("下载 Arch Linux x86_64 安装包，校验通过后再确认安装。".into());
    let button = find(&ui, "下载更新");
    assert!(button.absolute_position().y + button.size().height <= 510.);
    click(&ui, "下载更新");
    assert_eq!(rx.try_recv(), Ok(Action::Download));
    panel.set_progress(0.5);
    panel.set_message("37.8 MiB / 75.5 MiB    50%".into());
    find(&ui, "更新下载进度");
    click(&ui, "后台下载");
    assert!(!panel.get_visible());
    click(&ui, "查看更新…");
    assert!(rx.try_recv().is_err());
    click(&ui, "取消下载");
    assert_eq!(rx.try_recv(), Ok(Action::Cancel));
    panel.set_phase(Phase::Verifying);
    panel.invoke_action(Action::Install);
    assert!(rx.try_recv().is_err());
    panel.set_phase(Phase::Ready);
    click(&ui, "授权并安装");
    assert_eq!(rx.try_recv(), Ok(Action::Install));
    panel.invoke_action(Action::Install);
    key(&ui, Key::Escape, true);
    assert!(panel.get_visible());
    assert!(rx.try_recv().is_err());
    panel.set_phase(Phase::Installed);
    render(&ui);
    key(&ui, Key::Escape, false);
    key(&ui, Key::Escape, true);
    assert!(!panel.get_visible());
    assert!(ui.get_settings_open());
    ui.hide().unwrap();
}
