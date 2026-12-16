//! 播放器、右侧面板与沉浸模式通过真实窗口输入验证组件接线。

use crate::{AppWindow, MusicRow};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer, VecModel,
    platform::{
        self, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{cell::RefCell, rc::Rc};

struct Surface(Rc<MinimalSoftwareWindow>);

impl Platform for Surface {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

struct PlayerWindow {
    ui: AppWindow,
    surface: Rc<MinimalSoftwareWindow>,
}

impl PlayerWindow {
    fn new() -> Self {
        let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        platform::set_platform(Box::new(Surface(surface.clone()))).unwrap();
        let ui = AppWindow::new().unwrap();
        ui.set_page_id("apple".into());
        ui.set_panel_id("".into());
        ui.set_sidebar_visible(true);
        ui.set_light_theme(true);
        ui.set_reduced_motion(true);
        ui.set_current_id("42".into());
        ui.set_current_title("夜行笔记".into());
        ui.set_current_artist("验证艺人".into());
        ui.set_playing(true);
        ui.set_quality_label("无损".into());
        ui.set_quality_description("16 位/44.1 kHz ALAC".into());
        ui.set_can_seek(true);
        ui.set_can_next(true);
        ui.set_can_previous(true);
        ui.set_volume(0.45);
        ui.set_progress(0.25);
        ui.set_elapsed("0:45".into());
        ui.set_total("3:00".into());
        ui.set_duration_seconds(180);
        ui.set_repeat_label("顺序播放".into());
        ui.global::<crate::PlaybackModes>().set_upcoming_index(2);
        ui.set_queue_rows(ModelRc::new(VecModel::from(
            ["41", "42", "43"]
                .map(|id| MusicRow {
                    id: id.into(),
                    title: "夜行笔记".into(),
                    detail: "验证艺人".into(),
                    duration: "3:00".into(),
                    artist: "验证艺人".into(),
                    album: "夜行笔记".into(),
                })
                .to_vec(),
        )));
        ui.set_lyric_rows(ModelRc::new(VecModel::from(vec![
            "远处的灯光照亮夜晚".into(),
            "故事随着音乐继续".into(),
            "向着新的方向出发".into(),
        ])));
        ui.set_lyric_line(1);
        ui.show().unwrap();
        surface.set_size(PhysicalSize::new(1246, 767));
        let window = Self { ui, surface };
        window.render();
        window
    }

    fn render(&self) -> SharedPixelBuffer<Rgba8Pixel> {
        platform::update_timers_and_animations();
        self.ui.window().take_snapshot().unwrap()
    }

    fn resize(&self, width: u32, height: u32, scale: u32) {
        self.ui
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale as f32,
            });
        self.surface
            .set_size(PhysicalSize::new(width * scale, height * scale));
        let frame = self.render();
        assert_eq!(
            (frame.width(), frame.height()),
            (width * scale, height * scale)
        );
    }

    fn key(&self, key: Key) {
        self.ui
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        self.ui
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        self.render();
    }

    fn click(&self, label: &str) {
        control(&self.ui, label).mock_single_click(PointerEventButton::Left);
        self.render();
    }
}

impl Drop for PlayerWindow {
    fn drop(&mut self) {
        self.ui.hide().unwrap();
    }
}

fn controls(ui: &AppWindow, label: &str) -> Vec<ElementHandle> {
    let mut found: Vec<_> = ElementHandle::find_by_accessible_label(ui, label)
        .filter(|element| {
            matches!(
                element.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::Slider)
            ) && element.size().width > 0.
                && element.size().height > 0.
        })
        .collect();
    found.sort_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y));
    found
}

// 同名入口同时出现在右栏和底部时，优先操作底部播放器。
fn control(ui: &AppWindow, label: &str) -> ElementHandle {
    controls(ui, label)
        .pop()
        .unwrap_or_else(|| panic!("找不到控件：{label}"))
}

fn components(ui: &AppWindow, name: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_element_type_name(ui, name)
        .filter(|element| element.size().width > 0. && element.size().height > 0.)
        .collect()
}

fn only_component(ui: &AppWindow, name: &str) -> ElementHandle {
    let mut found = components(ui, name);
    assert_eq!(found.len(), 1, "组件数量不符：{name}");
    found.pop().unwrap()
}

fn near(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() < 0.6,
        "{label}：实际 {actual}，预期 {expected}"
    );
}

fn assert_fraction(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() < 0.0001,
        "{label}：实际 {actual}，预期 {expected}"
    );
}

fn assert_dock_geometry(ui: &AppWindow, width: f32, height: f32, panel_width: f32) {
    let dock = only_component(ui, "PlayerDock");
    let available = width - 208. - panel_width;
    let dock_width = (available - 60.).clamp(220., 700.);
    near(dock.size().width, dock_width, "胶囊宽度");
    near(dock.size().height, 54., "胶囊高度");
    near(
        dock.absolute_position().x,
        208. + (available - dock_width) / 2.,
        "胶囊水平居中",
    );
    near(dock.absolute_position().y, height - 73., "胶囊底部位置");
}

#[test]
fn dock_preserves_reference_hitboxes_at_both_display_scales() {
    let window = PlayerWindow::new();
    for scale in [1, 2] {
        window.resize(1246, 767, scale);
        assert_dock_geometry(&window.ui, 1246., 767., 0.);
        for (label, extent) in [
            ("打开随机播放", 28.),
            ("上一首", 28.),
            ("暂停", 36.),
            ("下一首", 28.),
            ("切换循环方式：顺序播放", 28.),
            ("当前曲目操作", 36.),
            ("音质信息", 36.),
            ("显示歌词", 36.),
            ("显示待播清单", 36.),
            ("音量 45%", 36.),
        ] {
            let size = control(&window.ui, label).size();
            near(size.width, extent, label);
            near(size.height, extent, label);
        }
    }
}

#[test]
fn idle_dock_removes_track_actions_and_restores_them_when_a_track_arrives() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    for light in [true, false] {
        ui.set_light_theme(light);
        ui.set_current_id("".into());
        ui.set_playing(false);
        ui.set_can_seek(false);
        ui.set_can_next(false);
        ui.set_can_previous(false);
        window.render();
        assert_dock_geometry(ui, 1246., 767., 0.);
        for label in ["当前曲目操作", "音质信息", "播放进度，0:45 / 3:00"] {
            assert!(
                controls(ui, label).is_empty(),
                "空播放条残留曲目操作：{label}"
            );
        }
        assert_eq!(control(ui, "播放").accessible_enabled(), Some(false));
        assert_eq!(control(ui, "音量 45%").accessible_enabled(), Some(true));
        assert_eq!(control(ui, "显示待播清单").accessible_enabled(), Some(true));
        ui.set_current_id("42".into());
        ui.set_can_seek(true);
        window.render();
        assert_eq!(control(ui, "播放").accessible_enabled(), Some(true));
        assert_eq!(controls(ui, "播放进度，0:45 / 3:00").len(), 1);
        assert_eq!(controls(ui, "当前曲目操作").len(), 1);
    }
}

#[test]
fn side_panels_replace_each_other_and_resize_the_player_area() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    assert!(components(ui, "SidePanel").is_empty());

    window.click("显示歌词");
    assert_eq!(ui.get_panel_id(), "lyrics");
    let panel = only_component(ui, "SidePanel");
    near(panel.size().width, 258., "歌词侧栏宽度");
    near(panel.absolute_position().x, 988., "歌词侧栏右对齐");
    assert_eq!(controls(ui, "当前行：故事随着音乐继续").len(), 1);
    assert!(controls(ui, "当前曲目：夜行笔记，验证艺人").is_empty());
    assert_dock_geometry(ui, 1246., 767., 258.);

    window.click("显示待播清单");
    assert_eq!(ui.get_panel_id(), "queue");
    assert_eq!(components(ui, "SidePanel").len(), 1);
    assert!(controls(ui, "当前行：故事随着音乐继续").is_empty());
    assert!(controls(ui, "当前曲目：夜行笔记，验证艺人").is_empty());
    assert_eq!(controls(ui, "播放：夜行笔记，验证艺人").len(), 1);
    ui.set_current_track_id("fixture:current".into());
    ui.set_recent_rows(ModelRc::new(VecModel::from(vec![MusicRow {
        id: "fixture:current".into(),
        title: "夜行笔记".into(),
        detail: "验证艺人".into(),
        ..Default::default()
    }])));
    window.render();
    window.click("查看播放历史");
    assert_eq!(controls(ui, "当前曲目：夜行笔记，验证艺人").len(), 1);
    window.click("返回待播曲目");

    window.resize(1000, 700, 1);
    assert_dock_geometry(ui, 1000., 700., 258.);
    window.click("关闭侧栏");
    assert_eq!(ui.get_panel_id(), "");
    assert!(components(ui, "SidePanel").is_empty());
    assert_dock_geometry(ui, 1000., 700., 0.);

    window.click("显示歌词");
    window.click("关闭歌词");
    assert_eq!(ui.get_panel_id(), "");
    assert!(components(ui, "SidePanel").is_empty());
}

#[test]
fn queue_places_automatic_tracks_below_their_own_header_on_both_surfaces() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let modes = ui.global::<crate::PlaybackModes>();
    ui.set_panel_id("queue".into());
    modes.set_autoplay(true);
    modes.set_recommendation_index(2);
    for (page, scale) in [("home", 1), ("now", 2)] {
        ui.set_page_id(page.into());
        window.resize(1340, 784, scale);
        let first = control(ui, "播放：夜行笔记，验证艺人");
        let header = only_component(ui, "QueueHeading");
        near(
            first.absolute_position().y,
            header.absolute_position().y + header.size().height + 1.,
            "连播首行紧随独立标题",
        );
        near(
            control(ui, "自动播放").size().height,
            if page == "now" { 36. } else { 30. },
            "连播按钮高度",
        );
        assert!(controls(ui, "清空待播曲目").is_empty());
        modes.set_upcoming_index(1);
        window.render();
        let rows = controls(ui, "播放：夜行笔记，验证艺人");
        assert_eq!(rows.len(), 2);
        near(
            rows[1].absolute_position().y - rows[0].absolute_position().y,
            48. + 24. + 56.,
            "推荐之间留出标题和两行文案",
        );
        modes.set_upcoming_index(2);
    }
}

#[test]
fn long_queue_reports_the_recommendation_request_before_the_offscreen_section() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let modes = ui.global::<crate::PlaybackModes>();
    ui.set_panel_id("queue".into());
    ui.set_queue_rows(ModelRc::new(VecModel::from(
        (0..2000)
            .map(|i| MusicRow {
                id: i.to_string().into(),
                title: format!("曲目 {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    modes.set_autoplay(true);
    modes.set_recommendation_status("正在查找相似歌曲…".into());
    window.render();
    let first = control(ui, "播放：曲目 2，");
    let status = ElementHandle::find_by_accessible_label(ui, "正在查找相似歌曲…")
        .find(|e| e.absolute_position().y < first.absolute_position().y)
        .unwrap();
    assert!(status.absolute_position().y + status.size().height <= first.absolute_position().y);
    assert!(components(ui, "QueueSong").len() < 40);
}

#[test]
fn queue_wheel_reveals_played_songs_and_keeps_the_upcoming_section_in_the_same_list() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_panel_id("queue".into());
    ui.set_recent_rows(ModelRc::new(VecModel::from(
        (0..30)
            .map(|n| MusicRow {
                id: format!("fixture:{n}").into(),
                title: format!("历史 {n}").into(),
                detail: "音乐人".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_can_clear_history(true);
    window.render();
    let before = control(ui, "播放：夜行笔记，验证艺人")
        .absolute_position()
        .y;
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(1100., 330.),
        delta_x: 0.,
        delta_y: 240.,
    });
    window.render();
    let previous = control(ui, "历史记录：历史 0，音乐人");
    let upcoming = control(ui, "播放：夜行笔记，验证艺人");
    assert!(previous.absolute_position().y > before);
    assert!(upcoming.absolute_position().y > previous.absolute_position().y + 48.);
    assert_eq!(control(ui, "清除播放历史").accessible_enabled(), Some(true));
    window.click("返回待播曲目");
    near(
        control(ui, "播放：夜行笔记，验证艺人")
            .absolute_position()
            .y,
        before,
        "返回下一首",
    );
}

#[test]
fn dock_tracks_both_dividers_and_preserves_transport_at_minimum_width() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_panel_id("lyrics".into());
    for (width, scale, expected) in [(1324, 1, 700.), (980, 2, 454.), (730, 1, 220.)] {
        window.resize(width, 806, scale);
        let dock = only_component(ui, "PlayerDock");
        near(dock.size().width, expected, "侧栏间的播放条宽度");
        let next = control(ui, "下一首");
        let lyrics = control(ui, "关闭歌词");
        assert!(next.absolute_position().x + next.size().width <= lyrics.absolute_position().x);
        if width == 980 {
            near(dock.absolute_position().x, 238., "窄栏左边距");
            near(
                control(ui, "打开正在播放：夜行笔记").absolute_position().x,
                404.,
                "封面位置",
            );
            assert!(controls(ui, "当前曲目操作").is_empty());
        }
    }
    window.resize(1304, 806, 1);
    let position = slint::LogicalPosition::new(208., 450.);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    let position = slint::LogicalPosition::new(362., 450.);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    window.render();
    let dock = only_component(ui, "PlayerDock");
    near(dock.absolute_position().x, 392., "拖宽导航栏后保留左边距");
    near(dock.size().width, 624., "拖宽导航栏后同步缩短播放条");
}

#[test]
fn lyric_activation_requires_timing_and_carries_the_current_queue_entry() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let received = seeks.clone();
    ui.on_seek_lyric(move |entry, line| {
        received.borrow_mut().push((entry.to_string(), line));
    });

    for page in ["apple", "now"] {
        seeks.borrow_mut().clear();
        ui.set_page_id(page.into());
        ui.set_panel_id("lyrics".into());
        ui.set_current_id("42".into());
        ui.set_lyrics_seekable(false);
        window.render();
        let row = control(ui, "当前行：故事随着音乐继续");
        assert_eq!(row.accessible_enabled(), Some(false));
        row.invoke_accessible_default_action();
        assert!(seeks.borrow().is_empty(), "无时间轴歌词提交了定位命令");

        ui.set_lyrics_seekable(true);
        window.render();
        assert_eq!(
            control(ui, "当前行：故事随着音乐继续").accessible_enabled(),
            Some(true)
        );
        window.click("当前行：故事随着音乐继续");
        ui.set_current_id("43".into());
        window.render();
        control(ui, "当前行：故事随着音乐继续").invoke_accessible_default_action();
        assert_eq!(
            seeks.borrow().as_slice(),
            [("42".to_owned(), 1), ("43".to_owned(), 1)],
            "歌词定位没有使用当前队列项身份：{page}"
        );
    }
}

#[test]
fn inline_volume_keeps_keyboard_mute_and_seek_commands_separate() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let changes = Rc::new(RefCell::new(Vec::new()));
    let received = changes.clone();
    let weak = ui.as_weak();
    ui.on_adjust_volume(move |value| {
        received.borrow_mut().push(value);
        weak.upgrade().unwrap().set_volume(value);
    });
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let received = seeks.clone();
    ui.on_seek(move |entry, value| {
        received.borrow_mut().push((entry.to_string(), value));
    });

    window.click("音量 45%");
    assert_eq!(
        control(ui, "音量").accessible_role(),
        Some(AccessibleRole::Slider)
    );
    window.key(Key::End);
    assert_fraction(ui.get_volume(), 1., "键盘设置音量上限");
    window.key(Key::Home);
    assert_fraction(ui.get_volume(), 0., "键盘设置静音");
    window.key(Key::Escape);
    assert!(controls(ui, "音量").is_empty(), "退出键没有收起行内音量");

    ui.set_volume(0.45);
    window.render();
    window.click("音量 45%");
    window.click("音量 45%");
    assert_fraction(ui.get_volume(), 0., "静音按钮");
    window.click("音量 0%");
    assert_fraction(ui.get_volume(), 0.45, "恢复静音前音量");
    assert_eq!(changes.borrow().as_slice(), [1., 0., 0., 0.45]);
    assert!(seeks.borrow().is_empty(), "音量操作错误地提交了播放定位");
}

#[test]
fn dock_and_queue_context_menus_use_the_song_not_the_queue_entry() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    crate::shell_ui::wire(ui);
    ui.set_signed_in(true);
    ui.set_current_track_id("apple-music:song:102".into());
    let cloud = ui.global::<crate::CloudLibrary>();
    cloud.set_queue_tracks(ModelRc::new(VecModel::from(vec![
        "local:test".into(),
        "apple-music:song:102".into(),
        "apple-music:song:103".into(),
    ])));
    let added = Rc::new(RefCell::new(Vec::new()));
    let sink = added.clone();
    cloud.on_add(move |kind, id| sink.borrow_mut().push((kind.to_string(), id.to_string())));
    let plays = Rc::new(RefCell::new(0));
    let counter = plays.clone();
    ui.on_play_entry(move |_| *counter.borrow_mut() += 1);
    let counter = plays.clone();
    ui.on_play_current(move || *counter.borrow_mut() += 1);
    for (panel, label) in [
        ("", "打开正在播放：夜行笔记"),
        ("queue", "播放：夜行笔记，验证艺人"),
    ] {
        ui.set_panel_id(panel.into());
        window.render();
        control(ui, label).mock_single_click(PointerEventButton::Right);
        window.render();
        window.click("添加到资料库");
    }
    assert_eq!(*plays.borrow(), 0);
    assert_eq!(
        *added.borrow(),
        [
            ("歌曲".to_owned(), "apple-music:song:102".to_owned()),
            ("歌曲".to_owned(), "apple-music:song:103".to_owned()),
        ]
    );
}

#[test]
fn queue_actions_target_duplicate_entries_and_gate_clear_upcoming() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_panel_id("queue".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let received = actions.clone();
    ui.on_play_entry(move |entry| {
        received.borrow_mut().push(("播放", entry.to_string()));
    });
    let received = actions.clone();
    ui.on_remove_entry(move |entry| {
        received.borrow_mut().push(("移除", entry.to_string()));
    });
    let clears = Rc::new(RefCell::new(0));
    let received = clears.clone();
    ui.on_clear_upcoming(move || *received.borrow_mut() += 1);
    window.render();

    window.click("播放：夜行笔记，验证艺人");
    window.click("曲目操作：夜行笔记");
    window.key(Key::Return);
    assert_eq!(actions.borrow().len(), 2, "队列菜单没有接收键盘激活");
    window.click("曲目操作：夜行笔记");
    window.click("从队列移除");
    assert_eq!(
        actions.borrow().as_slice(),
        [
            ("播放", "43".to_owned()),
            ("播放", "43".to_owned()),
            ("移除", "43".to_owned()),
        ]
    );

    ui.set_can_clear_upcoming(false);
    window.render();
    let clear = control(ui, "清空待播曲目");
    assert_eq!(clear.accessible_enabled(), Some(false));
    clear.invoke_accessible_default_action();
    assert_eq!(*clears.borrow(), 0);
    ui.set_can_clear_upcoming(true);
    window.render();
    assert_eq!(control(ui, "清空待播曲目").accessible_enabled(), Some(true));
    window.click("清空待播曲目");
    assert_eq!(*clears.borrow(), 1);
}

#[test]
fn immersive_and_mini_views_share_live_progress_without_issuing_seek() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_page_id("now".into());
    ui.set_panel_id("lyrics".into());
    ui.set_miniplayer_mode(false);
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let received = seeks.clone();
    ui.on_seek(move |entry, value| {
        received.borrow_mut().push((entry.to_string(), value));
    });
    window.render();
    assert!(components(ui, "PlayerDock").is_empty());
    assert!(components(ui, "MiniPlayer").is_empty());

    window.click("切换紧凑播放器");
    assert!(ui.get_miniplayer_mode());
    assert_eq!(components(ui, "MiniPlayer").len(), 1);
    assert_eq!(ui.get_panel_id(), "lyrics");
    ui.set_elapsed("2:06".into());
    ui.set_progress(0.7);
    window.render();
    let progress = control(ui, "播放进度，2:06 / 3:00");
    assert_fraction(
        progress.accessible_value().unwrap().parse().unwrap(),
        0.7,
        "紧凑模式播放进度",
    );
    assert!(controls(ui, "播放进度，0:45 / 3:00").is_empty());
    assert!(seeks.borrow().is_empty(), "播放快照更新触发了定位命令");

    window.click("显示待播清单");
    assert_eq!(ui.get_panel_id(), "queue");
    assert!(controls(ui, "当前行：故事随着音乐继续").is_empty());
    window.click("展开播放器");
    assert!(!ui.get_miniplayer_mode());
    assert!(components(ui, "MiniPlayer").is_empty());
    assert_eq!(ui.get_panel_id(), "queue");
    assert_fraction(
        control(ui, "播放进度，2:06 / 3:00")
            .accessible_value()
            .unwrap()
            .parse()
            .unwrap(),
        0.7,
        "展开后播放进度",
    );
    assert!(seeks.borrow().is_empty());
}

fn solid_cover(red: u8, green: u8, blue: u8) -> Image {
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(8, 8);
    pixels
        .make_mut_slice()
        .fill(Rgba8Pixel::new(red, green, blue, 255));
    Image::from_rgba8(pixels)
}

fn backdrop_sample(window: &PlayerWindow) -> Vec<[u8; 4]> {
    let frame = window.render();
    let view = only_component(&window.ui, "NowPlayingView");
    // 左侧空白区避开封面、文字、工具按钮及其阴影。
    let x = (view.absolute_position().x + view.size().width * 0.04) as usize;
    let y = (view.absolute_position().y + view.size().height * 0.45) as usize;
    assert!(x + 8 < frame.width() as usize && y + 8 < frame.height() as usize);
    let mut sample = Vec::with_capacity(64);
    for row in y..y + 8 {
        for column in x..x + 8 {
            let pixel = frame.as_slice()[row * frame.width() as usize + column];
            sample.push([pixel.r, pixel.g, pixel.b, pixel.a]);
        }
    }
    sample
}

#[test]
fn reduced_transparency_removes_cover_detail_from_the_rendered_backdrop() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_page_id("now".into());
    ui.set_panel_id("".into());
    ui.set_cover_tint(slint::Color::from_rgb_u8(69, 39, 53));
    ui.set_reduced_transparency(false);
    ui.set_artwork(solid_cover(240, 40, 40));
    let clear_red = backdrop_sample(&window);
    ui.set_artwork(solid_cover(40, 40, 240));
    let clear_blue = backdrop_sample(&window);
    assert_ne!(clear_red, clear_blue, "透明模式没有显示封面色彩");

    ui.set_reduced_transparency(true);
    let opaque_blue = backdrop_sample(&window);
    ui.set_artwork(solid_cover(240, 40, 40));
    let opaque_red = backdrop_sample(&window);
    assert_eq!(opaque_red, opaque_blue, "降低透明度后仍显示封面背景细节");
    assert!(opaque_red.iter().all(|pixel| pixel[3] == 255));
    assert_ne!(clear_red, opaque_red, "降低透明度没有改变实际渲染");

    ui.set_reduced_transparency(false);
    assert_eq!(
        backdrop_sample(&window),
        clear_red,
        "恢复透明模式后背景未恢复"
    );
    assert_eq!(control(ui, "暂停").accessible_enabled(), Some(true));
}

#[test]
fn dock_cover_is_the_only_track_information_entry_to_immersive_view() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let navigations = Rc::new(RefCell::new(Vec::new()));
    let calls = navigations.clone();
    ui.on_navigate(move |page| calls.borrow_mut().push(page.to_string()));
    let cover = control(ui, "打开正在播放：夜行笔记");
    near(cover.size().width, 34., "封面入口宽度");
    near(cover.size().height, 34., "封面入口高度");
    let position = cover.absolute_position();
    let title = slint::LogicalPosition::new(position.x + 75., position.y + 8.);
    for event in [
        WindowEvent::PointerPressed {
            position: title,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: title,
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    window.render();
    assert!(navigations.borrow().is_empty(), "歌名区域不应进入沉浸页");
    window.click("打开正在播放：夜行笔记");
    assert_eq!(navigations.borrow().as_slice(), ["now"]);
    assert_eq!(ui.get_panel_id(), "lyrics");
}

#[test]
fn inline_volume_drag_commits_before_pointer_release() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let updates = Rc::new(RefCell::new(Vec::new()));
    let received = updates.clone();
    ui.on_adjust_volume(move |value| received.borrow_mut().push(value));
    window.click("音量 45%");
    assert!(controls(ui, "显示歌词").is_empty());
    let slider = control(ui, "音量");
    let p = slider.absolute_position();
    let size = slider.size();
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: slint::LogicalPosition::new(p.x + 6., p.y + size.height / 2.),
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(p.x + size.width - 6., p.y + size.height / 2.),
    });
    window.render();
    assert!(updates.borrow().len() >= 2, "拖动期间必须连续提交音量");
    assert!(updates.borrow().last().unwrap() > &0.9);
}

#[test]
fn lossless_popover_stays_inside_its_surface_and_closes_when_the_source_changes() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_quality_label("高解析度无损".into());
    ui.set_quality_description("24 位/192 kHz ALAC".into());
    window.click("音质信息");
    let surface = only_component(ui, "MotionSurface");
    let button = control(ui, "音频质量设置…");
    let dx = button.absolute_position().x - surface.absolute_position().x;
    near(
        dx,
        (surface.size().width - button.size().width) / 2.,
        "音质按钮水平居中",
    );
    let inset = surface.absolute_position().y + surface.size().height
        - button.absolute_position().y
        - button.size().height;
    assert!(inset >= 12., "设置按钮超出弹层或贴底：{inset}");
    ui.set_quality_label("".into());
    ui.set_quality_description("".into());
    window.render();
    assert!(controls(ui, "音频质量设置…").is_empty());
    assert!(controls(ui, "音质信息").is_empty());
    assert!(!controls(ui, "当前曲目操作").is_empty());
}

#[test]
fn pinned_output_can_return_to_system_routing_without_selecting_a_sink() {
    use cestbon_application::{OutputDevice, OutputSnapshot};
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let pinned = OutputSnapshot {
        preferred: Some("pipewire:built-in".into()),
        devices: vec![OutputDevice {
            id: "pipewire:built-in".into(),
            name: "扬声器".into(),
        }]
        .into(),
        ..Default::default()
    };
    let selected = Rc::new(RefCell::new(Vec::new()));
    let sink = selected.clone();
    ui.global::<crate::AudioOutput>()
        .on_select_device(move |id| sink.borrow_mut().push(id.to_string()));
    crate::output_ui::publish(ui, &pinned, &OutputSnapshot::default());
    ui.set_settings_tab(1);
    ui.set_settings_open(true);
    window.render();
    window.click("跟随系统");
    assert_eq!(&*selected.borrow(), &[""]);
    crate::output_ui::publish(
        ui,
        &OutputSnapshot {
            preferred: None,
            ..pinned.clone()
        },
        &pinned,
    );
    window.render();
    assert!(controls(ui, "跟随系统").is_empty());
    assert_eq!(
        ElementHandle::find_by_accessible_label(ui, "播放输出设备")
            .next()
            .unwrap()
            .accessible_value()
            .unwrap(),
        "跟随系统默认设备"
    );
}

#[test]
fn settings_overlay_closes_without_replacing_the_underlying_page() {
    let window = PlayerWindow::new();
    window.click("音质信息");
    window.click("音频质量设置…");
    assert!(window.ui.get_settings_open());
    assert_eq!(window.ui.get_settings_tab(), 1);
    assert!(
        ElementHandle::find_by_accessible_label(&window.ui, "流播放音频质量")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&window.ui, "显示频谱")
            .next()
            .is_none()
    );
    window.click("关闭设置");
    assert!(!window.ui.get_settings_open());
    assert_eq!(window.ui.get_page_id(), "apple");
}

#[test]
fn streaming_quality_combobox_dispatches_three_preferences_and_restores_selection() {
    use cestbon_application::{ApplicationRuntime, ApplicationSnapshot, StreamingQuality};
    let window = PlayerWindow::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let (preferences, mut changes) = tokio::sync::mpsc::channel(8);
    crate::output_ui::wire(&window.ui, application.service(), preferences);
    crate::output_ui::publish_quality(&window.ui, StreamingQuality::Lossless);
    window.click("音质信息");
    window.click("音频质量设置…");
    let selector = ElementHandle::find_by_accessible_label(&window.ui, "流播放音频质量")
        .next()
        .unwrap();
    assert_eq!(selector.accessible_value().unwrap(), "无损");
    selector.mock_single_click(PointerEventButton::Left);
    window.key(Key::UpArrow);
    assert!(matches!(
        changes.try_recv().unwrap(),
        crate::local_io::Preference::StreamingQuality(StreamingQuality::HighQuality)
    ));
    window.key(Key::DownArrow);
    assert!(matches!(
        changes.try_recv().unwrap(),
        crate::local_io::Preference::StreamingQuality(StreamingQuality::Lossless)
    ));
    window.key(Key::DownArrow);
    assert!(matches!(
        changes.try_recv().unwrap(),
        crate::local_io::Preference::StreamingQuality(StreamingQuality::HiResLossless)
    ));
    window.key(Key::Return);
    window.click("完成");
    crate::output_ui::publish_quality(&window.ui, StreamingQuality::HighQuality);
    window.click("音质信息");
    window.click("音频质量设置…");
    let selector = ElementHandle::find_by_accessible_label(&window.ui, "流播放音频质量")
        .next()
        .unwrap();
    assert_eq!(selector.accessible_value().unwrap(), "高质量");
    assert!(changes.try_recv().is_err(), "发布快照不应再次发送用户选择");
    runtime.block_on(application.shutdown()).unwrap();
}

#[test]
fn lossless_switch_restores_the_selected_lossless_quality() {
    use cestbon_application::{ApplicationRuntime, ApplicationSnapshot, StreamingQuality};
    let window = PlayerWindow::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let (preferences, mut changes) = tokio::sync::mpsc::channel(8);
    crate::output_ui::wire(&window.ui, application.service(), preferences);
    crate::output_ui::publish_quality(&window.ui, StreamingQuality::HiResLossless);
    window.click("音质信息");
    window.click("音频质量设置…");
    let checkbox = || {
        ElementHandle::find_by_accessible_label(
            &window.ui,
            "启用无损音频，完整保留录音中的声音细节",
        )
        .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox))
        .unwrap()
    };
    checkbox().mock_single_click(PointerEventButton::Left);
    assert!(matches!(
        changes.try_recv().unwrap(),
        crate::local_io::Preference::StreamingQuality(StreamingQuality::HighQuality)
    ));
    crate::output_ui::publish_quality(&window.ui, StreamingQuality::HighQuality);
    window.render();
    checkbox().mock_single_click(PointerEventButton::Left);
    assert!(matches!(
        changes.try_recv().unwrap(),
        crate::local_io::Preference::StreamingQuality(StreamingQuality::HiResLossless)
    ));
    assert!(changes.try_recv().is_err());
    runtime.block_on(application.shutdown()).unwrap();
}

#[test]
fn lyrics_sidebar_waits_without_text_or_file_actions_until_the_track_is_ready() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_lyric_rows(ModelRc::default());
    ui.set_lyric_status("正在准备歌曲…".into());
    ui.set_can_choose_lyrics(true);
    ui.set_panel_id("lyrics".into());
    window.render();
    assert!(controls(ui, "选择歌词文件").is_empty());
    assert!(
        ElementHandle::find_by_accessible_label(ui, "正在加载…")
            .next()
            .is_none()
    );
    ui.set_lyric_status("未找到歌词".into());
    window.render();
    assert!(control(ui, "选择歌词文件").size().width > 0.);
}

#[test]
fn lyrics_follow_actual_wrapped_row_positions_and_respect_manual_scroll() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_lyric_rows(ModelRc::new(VecModel::from(
        (0..40)
            .map(|i| format!("第 {i} 行歌词，沿着夜色继续前行").into())
            .collect::<Vec<_>>(),
    )));
    ui.set_lyrics_seekable(true);
    ui.set_panel_id("lyrics".into());
    ui.set_lyric_line(20);
    window.render();
    window.render();
    let active = control(ui, "当前行：第 20 行歌词，沿着夜色继续前行");
    let y = active.absolute_position().y;
    near(y, 56., "换行歌词的首行应随侧栏顶部定位");
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(1100., 350.),
        delta_x: 0.,
        delta_y: 170.,
    });
    window.render();
    let before = control(ui, "当前行：第 20 行歌词，沿着夜色继续前行")
        .absolute_position()
        .y;
    ui.set_lyric_line(21);
    window.render();
    let after = control(ui, "第 20 行歌词，沿着夜色继续前行")
        .absolute_position()
        .y;
    near(after, before, "手动滚动期间保持浏览位置");
    window.click("恢复歌词自动跟随");
    let active = control(ui, "当前行：第 21 行歌词，沿着夜色继续前行");
    near(
        active.absolute_position().y,
        y,
        "恢复跟随后当前行应回到同一锚点",
    );
    ui.set_lyric_line(39);
    window.render();
    let last = control(ui, "当前行：第 39 行歌词，沿着夜色继续前行");
    near(last.absolute_position().y, y, "尾行也应保留歌词跟随位置");
}

#[test]
fn lyric_hover_changes_only_the_text_and_activates_the_visible_row() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_lyric_rows(ModelRc::new(VecModel::from(
        (0..14)
            .map(|i| format!("旅途第{i}站").into())
            .collect::<Vec<_>>(),
    )));
    ui.set_lyrics_seekable(true);
    ui.set_lyric_line(2);
    ui.set_panel_id("lyrics".into());
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let captured = seeks.clone();
    ui.on_seek_lyric(move |id, line| captured.borrow_mut().push((id.to_string(), line)));
    for page in ["apple", "now"] {
        ui.set_page_id(page.into());
        ui.set_lyric_line(2);
        window.render();
        let anchor = control(ui, "当前行：旅途第2站").absolute_position().y;
        let target = control(ui, "旅途第4站");
        let origin = target.absolute_position();
        let size = target.size();
        let point =
            slint::LogicalPosition::new(origin.x + size.width - 25., origin.y + size.height / 2.);
        let sample = || {
            let frame = window.render();
            let stride = frame.width() as usize;
            let pixels = frame.as_slice();
            let mut contrast = 0;
            for y in origin.y as usize..(origin.y + size.height) as usize {
                let start = y * stride + origin.x as usize;
                for p in &pixels[start + 20..start + 118] {
                    contrast = contrast.max(if page == "now" { p.r } else { 255 - p.r });
                }
            }
            (
                contrast,
                pixels[point.y as usize * stride + point.x as usize],
            )
        };
        let idle = sample();
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position: point });
        let hovered = sample();
        assert!(
            hovered.0 > idle.0 + 30,
            "悬停歌词未提亮：{page} {idle:?} {hovered:?}"
        );
        assert_eq!(hovered.1, idle.1, "悬停不应绘制整行底色");
        assert_eq!(origin, target.absolute_position());
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(30., 300.),
        });
        assert_eq!(sample(), idle);
        assert!(seeks.borrow().is_empty());
        for event in [
            WindowEvent::PointerPressed {
                position: point,
                button: PointerEventButton::Left,
            },
            WindowEvent::PointerReleased {
                position: point,
                button: PointerEventButton::Left,
            },
        ] {
            ui.window().dispatch_event(event);
        }
        window.render();
        assert_eq!(seeks.take(), [("42".to_owned(), 4)]);
        near(
            control(ui, "当前行：旅途第4站").absolute_position().y,
            anchor,
            "点击后立即跟随目标行",
        );
        ui.set_lyric_line(4);
        window.render();
        near(
            target.absolute_position().y,
            anchor,
            "播放快照确认后不应再次滚动",
        );
    }
}

#[test]
fn lyric_word_progress_fills_a_wrapped_verse_without_changing_its_layout() {
    use crate::{LyricCue, LyricRun, LyricTiming};
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let timing = ui.global::<LyricTiming>();
    let line = "田田田田田田田田田田田田";
    let runs = (0..12)
        .map(|i| LyricRun {
            text: "田".into(),
            start_ms: i as f32 * 500.,
            end_ms: (i + 1) as f32 * 500.,
        })
        .collect::<Vec<_>>();
    timing.set_cues(ModelRc::new(VecModel::from(vec![LyricCue {
        runs: ModelRc::new(VecModel::from(runs)),
        ..Default::default()
    }])));
    ui.set_lyric_rows(ModelRc::new(VecModel::from(vec![
        line.into(),
        "下一行".into(),
    ])));
    ui.set_lyric_line(0);
    ui.set_lyrics_seekable(true);
    ui.set_panel_id("lyrics".into());
    window.render();
    let current = control(ui, &format!("当前行：{line}"));
    let origin = current.absolute_position();
    near(origin.y, 56., "逐词歌词定位");
    near(current.size().height, 80., "两行歌词高度");
    let next = control(ui, "下一行").absolute_position();
    let ink = |position, line: usize| {
        timing.set_position_ms(position);
        let frame = window.render();
        assert_eq!(control(ui, "下一行").absolute_position(), next);
        let x = origin.x as usize + 20;
        let y = origin.y as usize + 12 + line * 28;
        (y..y + 28)
            .map(|row| {
                let start = row * frame.width() as usize + x;
                frame.as_slice()[start..start + 23]
                    .iter()
                    .filter(|p| p.r < 70)
                    .count()
            })
            .sum::<usize>()
    };
    let before = ink(0., 0);
    let during = ink(250., 0);
    let after = ink(500., 0);
    assert!(
        before < during && during < after,
        "字内填充：{before}、{during}、{after}"
    );
    assert_eq!(ink(500., 1), before);
    assert_eq!(ink(5000., 1), after);
    assert_eq!(ink(250., 0), during, "回退定位应还原逐字进度");
}

#[test]
fn lyric_countdown_reserves_space_above_the_first_line_until_it_starts() {
    use crate::{LyricCue, LyricTiming};
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let timing = ui.global::<LyricTiming>();
    timing.set_cues(ModelRc::new(VecModel::from(vec![LyricCue {
        start_ms: 12000.,
        gap_ms: 12000.,
        ..Default::default()
    }])));
    timing.set_gap_index(0);
    ui.set_lyric_rows(ModelRc::new(VecModel::from(vec!["夜色".into()])));
    ui.set_lyrics_seekable(true);
    ui.set_panel_id("lyrics".into());
    window.render();
    let first = control(ui, "夜色");
    let origin = first.absolute_position();
    near(origin.y, 132., "前奏保留一行圆点的位置");
    let dots = |position| {
        timing.set_position_ms(position);
        let frame = window.render();
        let y = origin.y as usize - 42;
        [24, 45, 66]
            .map(|dx| frame.as_slice()[y * frame.width() as usize + origin.x as usize + dx].r)
    };
    let early = dots(3000.);
    let late = dots(11000.);
    assert!(early[0] < early[1] && early[0] < early[2]);
    assert!(late[1] < early[1] && late[2] < early[2]);
    timing.set_gap_index(-1);
    ui.set_lyric_line(0);
    window.render();
    near(first.absolute_position().y, 56., "首句唱起后移到跟随位置");
}

#[test]
fn queue_modes_and_dock_transport_are_four_independent_actions() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let modes = ui.global::<crate::PlaybackModes>();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    ui.on_shuffle_upcoming(move || output.borrow_mut().push("shuffle"));
    let output = actions.clone();
    ui.on_cycle_repeat(move || output.borrow_mut().push("repeat"));
    let output = actions.clone();
    modes.on_toggle_autoplay(move || output.borrow_mut().push("autoplay"));
    let output = actions.clone();
    modes.on_toggle_auto_mix(move || output.borrow_mut().push("mix"));
    window.render();
    window.click("打开随机播放");
    modes.set_shuffled(true);
    window.render();
    window.click("关闭随机播放");
    window.click("切换循环方式：顺序播放");
    ui.set_panel_id("queue".into());
    window.render();
    window.click("自动播放");
    window.click("自动过渡");
    assert_eq!(
        *actions.borrow(),
        ["shuffle", "shuffle", "repeat", "autoplay", "mix"]
    );
}

#[test]
fn song_headings_reverse_and_change_column_with_a_pointer() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_page_id("library".into());
    ui.set_library_rows(ui.get_queue_rows());
    let orders = Rc::new(RefCell::new(Vec::new()));
    let output = orders.clone();
    ui.on_sort_tracks(move |order| output.borrow_mut().push(order));
    window.render();
    for label in [
        "按时长排序",
        "按时长排序",
        "按标题排序",
        "按标题排序",
        "按艺人排序",
        "按专辑排序",
    ] {
        window.click(label);
    }
    assert_eq!(*orders.borrow(), [3, 7, 0, 4, 1, 2]);
}

#[test]
fn dock_routes_to_a_device_by_id_and_escape_preserves_the_current_output() {
    use crate::AudioOutput;
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let audio = ui.global::<AudioOutput>();
    let selected = Rc::new(RefCell::new(Vec::new()));
    let sink = selected.clone();
    audio.on_select_device(move |id| sink.borrow_mut().push(id.to_string()));
    assert!(controls(ui, "选择声音输出").is_empty());
    audio.set_names(ModelRc::new(VecModel::from(vec![
        "跟随系统默认设备".into(),
        "内置扬声器".into(),
        "桌面音箱".into(),
    ])));
    audio.set_ids(ModelRc::new(VecModel::from(vec![
        "".into(),
        "pw:a".into(),
        "pw:b".into(),
    ])));
    window.render();
    window.click("选择声音输出");
    assert_eq!(
        control(ui, "跟随系统默认设备").accessible_checked(),
        Some(true)
    );
    window.key(Key::Escape);
    assert!(selected.borrow().is_empty());
    window.click("选择声音输出");
    window.click("桌面音箱");
    assert_eq!(&*selected.borrow(), &["pw:b"]);
    assert!(controls(ui, "桌面音箱").is_empty());
}

#[test]
fn queue_history_wheel_and_pointer_exit_do_not_reenter_viewport_geometry() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    let modes = ui.global::<crate::PlaybackModes>();
    ui.set_panel_id("queue".into());
    ui.set_recent_rows(ModelRc::new(VecModel::from(
        (0..25)
            .map(|i| MusicRow {
                id: format!("history-{i}").into(),
                title: format!("历史 {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    modes.set_station("专属电台".into());
    modes.set_recommendation_index(2);
    let position = slint::LogicalPosition::new(1100., 330.);
    for page in ["home", "now"] {
        ui.set_page_id(page.into());
        window.render();
        let list = ElementHandle::find_by_accessible_label(ui, "待播清单")
            .find(|element| {
                element.accessible_role() == Some(AccessibleRole::List)
                    && element.size().height > 0.
            })
            .expect("待播清单应有独立视口");
        let initial = list.absolute_position().y;
        for delta_y in [240., -1000., 96., -1500.] {
            ui.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::PointerScrolled {
                position,
                delta_x: 0.,
                delta_y,
            });
            ui.window().dispatch_event(WindowEvent::PointerExited);
            window.render();
            near(
                list.absolute_position().y,
                initial,
                "历史记录和电台间切换不改变滚动视口",
            );
            assert_eq!(!controls(ui, "返回待播曲目").is_empty(), delta_y > 0.);
        }
    }
}

#[test]
fn song_options_filter_visible_selection_and_dispatch_column_sort() {
    use slint::Model;
    let window = PlayerWindow::new();
    let ui = &window.ui;
    crate::shell_ui::wire(ui);
    ui.set_page_id("library".into());
    ui.set_library_rows(ui.get_queue_rows());
    ui.set_signed_in(true);
    ui.set_cloud_playlists(ModelRc::new(VecModel::from(vec![crate::PlaylistRow {
        id: "favorites".into(),
        name: "喜爱歌曲".into(),
        ..Default::default()
    }])));
    let weak = ui.as_weak();
    ui.on_open_cloud(move |id| {
        let ui = weak.unwrap();
        assert_eq!(id, "favorites");
        ui.set_cloud_id(id);
        ui.set_cloud_rows(ModelRc::new(VecModel::from(vec![crate::CloudRow {
            id: "43".into(),
            ..Default::default()
        }])));
    });
    window.render();
    window.click("显示与排序选项");
    window.click("仅喜爱");
    assert_eq!(ui.get_visible_library_rows().row_count(), 1);
    assert_eq!(
        ui.invoke_table_selection_range("library".into(), 0, 0)
            .row_data(0)
            .unwrap(),
        "43"
    );
    window.click("显示与排序选项");
    window.click("所有歌曲");
    assert_eq!(ui.get_visible_library_rows().row_count(), 3);
    window.click("显示与排序选项");
    window.click("排序选项");
    window.click("时长");
    assert_eq!(ui.get_sort_index(), 3);
    window.click("显示与排序选项");
    window.click("排序选项");
    window.click("降序");
    assert!(ui.get_sort_descending());
}

#[test]
fn dock_and_upcoming_ellipsis_route_to_the_correct_song() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    crate::shell_ui::wire(ui);
    ui.set_signed_in(true);
    ui.set_current_track_id("apple-music:song:102".into());
    ui.set_current_album("专辑".into());
    ui.set_panel_id("queue".into());
    let cloud = ui.global::<crate::CloudLibrary>();
    cloud.set_queue_tracks(ModelRc::new(VecModel::from(vec![
        "local:test".into(),
        "apple-music:song:102".into(),
        "apple-music:song:103".into(),
    ])));
    let favorites = Rc::new(RefCell::new(Vec::new()));
    let sink = favorites.clone();
    cloud.on_favorite(move |_, id| sink.borrow_mut().push(id.to_string()));
    window.render();
    for label in ["当前曲目操作", "曲目操作：夜行笔记"] {
        window.click(label);
        for item in [
            "添加到播放列表",
            "创建电台",
            "显示简介",
            "前往艺人",
            "前往专辑",
            "拷贝",
        ] {
            let element = control(ui, item);
            assert!(element.absolute_position().y >= 0.);
            assert!(element.absolute_position().y + element.size().height <= 767.);
        }
        window.click("喜爱");
    }
    assert_eq!(
        *favorites.borrow(),
        ["apple-music:song:102", "apple-music:song:103"]
    );
}

#[test]
fn immersive_player_opens_quality_settings_and_uses_the_current_song_menu() {
    let window = PlayerWindow::new();
    let ui = &window.ui;
    ui.set_page_id("now".into());
    ui.set_panel_id("queue".into());
    ui.set_signed_in(true);
    ui.set_current_track_id("apple-music:song:102".into());
    ui.set_current_album("专辑".into());
    let cloud = ui.global::<crate::CloudLibrary>();
    cloud.on_song_url(|_| "https://music.apple.com/cn/song/102".into());
    let favorites = Rc::new(RefCell::new(Vec::new()));
    let sink = favorites.clone();
    cloud.on_favorite(move |_, id| sink.borrow_mut().push(id.to_string()));
    window.resize(916, 798, 1);
    let trigger = control(ui, "音质信息");
    window.click("音质信息");
    let settings = control(ui, "音频质量设置…");
    assert!(settings.absolute_position().y < trigger.absolute_position().y);
    window.click("音频质量设置…");
    assert!(ui.get_settings_open());
    assert_eq!(ui.get_settings_tab(), 1);
    ui.set_settings_open(false);
    window.render();
    window.click("喜爱当前曲目");
    window.click("当前曲目操作");
    for label in [
        "添加到播放列表",
        "创建电台",
        "显示简介",
        "前往专辑",
        "前往艺人",
        "分享",
        "拷贝",
    ] {
        let item = control(ui, label);
        assert!(item.absolute_position().y < control(ui, "当前曲目操作").absolute_position().y);
    }
    window.click("喜爱");
    assert_eq!(*favorites.borrow(), ["apple-music:song:102"; 2]);
    ui.set_current_track_id("local:42".into());
    ui.set_quality_label("".into());
    window.render();
    assert!(controls(ui, "喜爱当前曲目").is_empty());
    assert!(controls(ui, "音质信息").is_empty());
}
