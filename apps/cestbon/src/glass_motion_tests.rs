//! 用可推进时钟验证真实播放器弹层的生命周期、焦点和命中框。

use crate::AppWindow;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize,
    platform::{
        self, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{cell::Cell, rc::Rc, time::Duration};

struct MotionPlatform {
    surface: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for MotionPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.surface.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

struct MotionWindow {
    ui: AppWindow,
    clock: Rc<Cell<Duration>>,
}

#[test]
fn mini_panel_exit_preserves_cover_size_until_window_contracts() {
    let window = MotionWindow::new(false);
    window.ui.set_artwork(
        slint::Image::load_from_path(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/night-notes.png"),
        )
        .unwrap(),
    );
    crate::shell_ui::wire(&window.ui);
    window.ui.set_page_id("now".into());
    window.ui.set_miniplayer_mode(true);
    window.ui.set_panel_id("lyrics".into());
    window.frame();
    window.advance(60);
    assert_eq!(window.ui.window().size(), PhysicalSize::new(380, 600));
    let cover = || {
        ElementHandle::find_by_accessible_label(&window.ui, "当前曲目封面")
            .next()
            .unwrap()
            .size()
    };
    assert_eq!(cover().width, 380.);
    window.ui.set_panel_id("".into());
    window.frame();
    window.advance(90);
    assert_eq!(cover().width, 380.);
    assert_eq!(window.ui.window().size(), PhysicalSize::new(380, 600));
    window.advance(100);
    assert_eq!(cover().width, 380.);
    assert_eq!(window.ui.window().size(), PhysicalSize::new(380, 380));
    window.ui.set_can_next(true);
    window.frame();
    for label in ["打开随机播放", "切换循环方式：顺序播放"] {
        let button = window.control(label);
        window.click(label);
        window.ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Space.into(),
        });
        window.ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Space.into(),
        });
        window
            .ui
            .window()
            .dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(-10., -10.),
            });
        window.advance(230);
        assert_eq!(button.computed_opacity(), 1.);
    }
}

impl MotionWindow {
    fn new(reduced: bool) -> Self {
        let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        platform::set_platform(Box::new(MotionPlatform {
            surface: surface.clone(),
            clock: clock.clone(),
        }))
        .unwrap();
        let ui = AppWindow::new().unwrap();
        ui.set_page_id("apple".into());
        ui.set_panel_id("".into());
        ui.set_reduced_motion(reduced);
        ui.set_current_id("motion-fixture".into());
        ui.set_current_title("动效验证曲目".into());
        ui.set_volume(0.45);
        ui.set_can_seek(true);
        ui.show().unwrap();
        surface.set_size(PhysicalSize::new(1246, 767));
        let window = Self { ui, clock };
        window.frame();
        window
    }

    fn frame(&self) {
        platform::update_timers_and_animations();
        self.ui.window().take_snapshot().unwrap();
    }

    fn advance(&self, milliseconds: u64) {
        self.clock
            .set(self.clock.get() + Duration::from_millis(milliseconds));
        self.frame();
    }

    fn find(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.ui, label).find(|element| {
            matches!(
                element.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::Slider)
            )
        })
    }

    fn control(&self, label: &str) -> ElementHandle {
        self.find(label)
            .unwrap_or_else(|| panic!("找不到控件：{label}"))
    }

    fn pointer(&self, position: LogicalPosition, down: bool) {
        let event = if down {
            WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            }
        } else {
            WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            }
        };
        self.ui.window().dispatch_event(event);
        self.frame();
    }

    fn click(&self, label: &str) {
        let element = self.control(label);
        let origin = element.absolute_position();
        let size = element.size();
        let center = LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.);
        self.pointer(center, true);
        self.pointer(center, false);
    }

    fn escape(&self) {
        self.ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        self.ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        self.frame();
    }

    fn open_volume(&self) {
        self.click("音量 45%");
        self.advance(1);
        self.advance(200);
    }
}

impl Drop for MotionWindow {
    fn drop(&mut self) {
        self.ui.hide().unwrap();
    }
}

#[test]
fn dock_rail_dwell_crossfades_metadata_without_seeking_or_resizing() {
    let window = MotionWindow::new(false);
    let ui = &window.ui;
    ui.set_total("3:00".into());
    ui.set_duration_seconds(180);
    ui.set_progress(0.25);
    ui.on_seek(|_, _| panic!("悬停不能触发定位"));
    window.frame();
    let times = ElementHandle::find_by_element_type_name(ui, "PlaybackTimes")
        .next()
        .unwrap();
    let cover = window.control("打开正在播放：动效验证曲目");
    let rail = window.control("播放进度，0:00 / 3:00");
    let origin = rail.absolute_position();
    let position = LogicalPosition::new(origin.x + 90., origin.y + 6.);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    window.frame();
    window.advance(230);
    assert_eq!(times.computed_opacity(), 0.);
    window.advance(80);
    window.advance(50);
    assert!((0.01..0.99).contains(&times.computed_opacity()));
    window.advance(80);
    assert_eq!(times.computed_opacity(), 1.);
    assert_eq!(cover.computed_opacity(), 0.);
    assert_eq!(rail.absolute_position(), origin);
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(origin.x + 40., origin.y - 16.),
    });
    window.advance(200);
    assert_eq!(times.computed_opacity(), 1., "时间标签与轨道共用悬停区");
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(600., 300.),
    });
    window.frame();
    window.advance(180);
    assert_eq!(times.computed_opacity(), 0.);
    assert_eq!(cover.computed_opacity(), 1.);
}

#[test]
fn dock_credits_keep_the_links_open_when_the_pointer_moves_into_the_menu() {
    let window = MotionWindow::new(false);
    let ui = &window.ui;
    ui.set_current_track_id("local:/night.flac".into());
    ui.set_current_artist("夜行乐队".into());
    ui.set_current_album("城市来信".into());
    let opened = Rc::new(Cell::new(false));
    let received = opened.clone();
    ui.on_local_detail(move |kind, name| {
        assert_eq!(kind, "artist");
        assert_eq!(name, "夜行乐队");
        received.set(true);
    });
    window.frame();
    let hover = |label| {
        let p = window.control(label).absolute_position();
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(p.x + 10., p.y + 10.),
        });
        window.frame();
    };
    hover("查看专辑与艺人");
    window.advance(430);
    window.advance(1);
    window.advance(200);
    hover("前往艺人");
    window.advance(400);
    assert!(!opened.get());
    assert_eq!(window.control("前往艺人").computed_opacity(), 1.);
    window.click("前往艺人");
    assert!(opened.get());
}

#[test]
fn inline_volume_stays_open_over_children_and_during_drag_then_closes_after_leaving() {
    let window = MotionWindow::new(false);
    let move_to = |point| {
        window
            .ui
            .window()
            .dispatch_event(WindowEvent::PointerMoved { position: point });
        window.frame();
    };
    let center = |label| {
        let item = window.control(label);
        let origin = item.absolute_position();
        let size = item.size();
        LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.)
    };
    move_to(center("音量 45%"));
    window.advance(220);
    assert!(window.find("音量").is_none(), "快速掠过不应展开滑杆");
    window.advance(100);
    window.advance(80);
    assert!((0.01..0.99).contains(&window.control("音量").computed_opacity()));
    window.advance(3000);
    assert!(
        window.find("音量").is_some(),
        "鼠标停留在音量按钮时应保持展开"
    );
    let rail = center("音量");
    move_to(rail);
    window.advance(3000);
    assert!(
        window.find("音量").is_some(),
        "鼠标停留在音量条时应保持展开"
    );
    window.pointer(rail, true);
    let outside = LogicalPosition::new(850., 500.);
    move_to(outside);
    window.advance(3000);
    assert!(window.find("音量").is_some(), "拖动移出音量区不得打断手势");
    window.pointer(outside, false);
    window.advance(180);
    window.advance(320);
    assert!(window.find("音量").is_none(), "结束拖动并离开后应收起");
}

#[test]
fn popup_opens_progressively_without_moving_the_slider_hitbox() {
    let window = MotionWindow::new(false);
    window.ui.set_page_id("now".into());
    window.ui.set_miniplayer_mode(true);
    window.frame();
    window.click("音量 45%");
    let slider = window.control("音量");
    let position = slider.absolute_position();
    let size = slider.size();
    assert_eq!(slider.computed_opacity(), 0.);
    window.advance(1);
    window.advance(80);
    let opacity = slider.computed_opacity();
    assert!(
        opacity > 0. && opacity < 1.,
        "打开过程缺少中间帧：{opacity}"
    );
    assert_eq!(slider.absolute_position(), position);
    assert_eq!(slider.size(), size);
    window.advance(100);
    assert_eq!(slider.computed_opacity(), 1.);
}

#[test]
fn escape_and_outside_click_retain_the_popup_until_exit_finishes() {
    let window = MotionWindow::new(false);
    window.ui.set_page_id("now".into());
    window.ui.set_miniplayer_mode(true);
    window.frame();
    for outside in [false, true] {
        let entry = if outside { "外点" } else { "Escape" };
        window.open_volume();
        if outside {
            let position = LogicalPosition::new(8., 8.);
            window.pointer(position, true);
            window.pointer(position, false);
        } else {
            window.escape();
        }
        assert!(
            window.find("音量").is_some(),
            "{entry}关闭请求不能提前卸载弹层"
        );
        window.advance(90);
        let opacity = window.control("音量").computed_opacity();
        assert!(
            opacity > 0. && opacity < 1.,
            "{entry}收起过程缺少中间帧：{opacity}"
        );
        window.advance(100);
        assert!(
            window.find("音量").is_none(),
            "{entry}退出完成后必须卸载弹层"
        );
    }
}

#[test]
fn reduced_motion_closes_immediately_including_an_exit_already_running() {
    let window = MotionWindow::new(true);
    window.ui.set_page_id("now".into());
    window.ui.set_miniplayer_mode(true);
    window.frame();
    window.click("音量 45%");
    assert_eq!(window.control("音量").computed_opacity(), 1.);
    window.escape();
    assert!(
        window.find("音量").is_none(),
        "减少动态效果不能等待关闭计时器"
    );

    window.ui.set_reduced_motion(false);
    window.open_volume();
    window.escape();
    window.advance(40);
    assert!(window.find("音量").is_some());
    window.ui.set_reduced_motion(true);
    window.frame();
    assert!(window.find("音量").is_none(), "进行中的收起也必须立即完成");
}

#[test]
fn quality_popup_escape_uses_exit_animation_and_returns_focus_to_its_button() {
    check_quality_popup_keyboard_close(false);
}

#[test]
fn quality_popup_escape_with_reduced_motion_closes_immediately_and_restores_focus() {
    check_quality_popup_keyboard_close(true);
}

fn check_quality_popup_keyboard_close(reduced: bool) {
    let window = MotionWindow::new(reduced);
    window.ui.set_quality_label("无损".into());
    window
        .ui
        .set_quality_description("16 位/44.1 kHz ALAC".into());
    window.ui.set_panel_id("lyrics".into());
    window.frame();
    window.advance(1);
    window.advance(200);
    window.click("音质信息");
    window.advance(1);
    window.advance(200);
    assert_eq!(window.control("音频质量设置…").computed_opacity(), 1.);
    window.escape();
    assert_eq!(
        window.ui.get_panel_id(),
        "lyrics",
        "音质浮层必须接住 Escape，不能关闭下面的歌词侧栏"
    );
    if !reduced {
        assert!(window.find("音频质量设置…").is_some());
        window.advance(90);
        let opacity = window.control("音频质量设置…").computed_opacity();
        assert!(opacity > 0. && opacity < 1., "音质浮层应有退出中间帧");
        window.advance(100);
    }
    assert!(window.find("音频质量设置…").is_none());
    assert!(!window.ui.get_settings_open());

    window.ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    window.ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    window.frame();
    window.advance(1);
    window.advance(200);
    assert_eq!(
        window.control("音频质量设置…").computed_opacity(),
        1.,
        "退出后回车应从恢复焦点的音质按钮重新打开浮层"
    );
    assert!(!window.ui.get_settings_open());
    window.escape();
    window.advance(190);
    assert!(window.find("音频质量设置…").is_none());
    assert_eq!(window.ui.get_panel_id(), "lyrics");
}

#[test]
fn menu_action_runs_once_after_the_exit_animation() {
    let window = MotionWindow::new(false);
    let stops = Rc::new(Cell::new(0));
    let count = stops.clone();
    window.ui.on_stop(move || count.set(count.get() + 1));
    window.click("当前曲目操作");
    window.advance(1);
    window.advance(200);
    window.click("停止播放");
    assert_eq!(stops.get(), 0, "动作不能提前销毁弹层宿主");
    window.advance(190);
    assert_eq!(stops.get(), 1);
    window.advance(300);
    assert_eq!(stops.get(), 1, "关闭计时器只能提交一次动作");
}

#[test]
fn immersive_and_mini_player_menus_restore_focus_and_dispatch_stop_once() {
    let window = MotionWindow::new(true);
    let stops = Rc::new(Cell::new(0));
    let count = stops.clone();
    window.ui.on_stop(move || count.set(count.get() + 1));
    window.ui.set_page_id("now".into());
    for (mini, label) in [(false, "当前曲目操作"), (true, "播放器操作")] {
        window.ui.set_miniplayer_mode(mini);
        window.frame();
        window.click(label);
        assert!(window.find("停止播放").is_some());
        window.escape();
        assert!(window.find("停止播放").is_none());
        window.ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        window.ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        window.frame();
        window.click("停止播放");
        assert_eq!(stops.get(), if mini { 2 } else { 1 });
        assert!(window.find("停止播放").is_none());
    }
}

#[test]
fn cover_slides_the_player_over_the_library_and_restores_the_queue() {
    let window = MotionWindow::new(false);
    let ui = &window.ui;
    ui.set_page_id("library".into());
    ui.set_now_return_page("library".into());
    ui.set_panel_id("queue".into());
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.upgrade().unwrap().set_page_id(page));
    window.frame();
    window.advance(250);
    let sheet = || ElementHandle::find_by_element_type_name(ui, "NowPlayingView").next();
    window.click("打开正在播放：动效验证曲目");
    window.advance(60);
    assert!((1.0..766.).contains(&sheet().unwrap().absolute_position().y));
    assert_eq!(ui.get_panel_id(), "lyrics");
    window.advance(200);
    assert_eq!(sheet().unwrap().absolute_position().y, 0.);
    assert!(window.find("打开正在播放：动效验证曲目").is_none());
    window.click("返回资料库");
    window.advance(60);
    assert!((1.0..766.).contains(&sheet().unwrap().absolute_position().y));
    window.advance(240);
    assert!(sheet().is_none());
    assert_eq!(ui.get_page_id(), "library");
    assert_eq!(ui.get_panel_id(), "queue");
}

#[test]
fn a_reopened_side_panel_is_not_removed_by_its_previous_exit() {
    let window = MotionWindow::new(false);
    window.ui.set_panel_id("lyrics".into());
    window.frame();
    window.advance(1);
    window.advance(200);
    window.ui.set_panel_id("".into());
    window.frame();
    window.advance(70);
    window.ui.set_panel_id("queue".into());
    window.frame();
    window.advance(1);
    window.advance(250);
    let close = window.control("关闭侧栏");
    assert_eq!(close.computed_opacity(), 1.);
    assert_eq!(window.ui.get_panel_id(), "queue");
}

#[test]
fn returning_home_after_closing_the_immersive_queue_leaves_no_empty_sidebar() {
    let window = MotionWindow::new(false);
    window.ui.set_light_theme(false);
    window.ui.set_page_id("home".into());
    window.ui.set_online_page("home".into());
    window.ui.set_now_return_page("home".into());
    let weak = window.ui.as_weak();
    window.ui.on_navigate(move |page| {
        if let Some(ui) = weak.upgrade() {
            ui.set_page_id(page);
        }
    });
    window.frame();
    window.advance(250);
    let home = || {
        ElementHandle::find_by_element_type_name(&window.ui, "OnlineFeed")
            .next()
            .expect("主页应已挂载")
    };
    let full_width = home().size().width;
    assert!(
        (home().absolute_position().x + full_width - 1246.).abs() < 0.5,
        "未打开侧栏的主页应延伸到窗口右缘"
    );
    let toggle_immersive_queue = |label: &str| {
        // 沉浸页底部按钮与隐藏的面板标题栏使用相同标签。
        let button = ElementHandle::find_by_accessible_label(&window.ui, label)
            .filter(|element| {
                element.accessible_role() == Some(AccessibleRole::Button)
                    && element.computed_opacity() > 0.
                    && element.size().height > 0.
            })
            .max_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
            .unwrap_or_else(|| panic!("找不到沉浸页队列按钮：{label}"));
        let p = button.absolute_position();
        let s = button.size();
        let center = LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
        assert!(center.y > 700. && center.y < 767., "必须命中底部队列按钮");
        window.pointer(center, true);
        window.pointer(center, false);
    };

    for previously_open in [true, false] {
        if previously_open {
            window.click("显示待播清单");
            window.advance(1);
            window.advance(250);
            assert!(
                (full_width - home().size().width).abs() < 0.5
                    && window.ui.get_panel_id() == "queue",
                "侧栏应覆盖主页并保持推荐卡片宽度"
            );
        }
        window.ui.set_page_id("now".into());
        window.frame();
        window.advance(1);
        window.advance(250);
        if !previously_open {
            toggle_immersive_queue("显示待播清单");
            window.advance(1);
            window.advance(200);
        }
        assert_eq!(window.ui.get_panel_id(), "queue");
        toggle_immersive_queue("关闭待播清单");
        assert_eq!(window.ui.get_panel_id(), "");
        window.click("返回资料库");
        window.advance(1);
        window.advance(500);
        assert_eq!(window.ui.get_page_id(), "home");
        assert!(
            ElementHandle::find_by_element_type_name(&window.ui, "SidePanel")
                .next()
                .is_none(),
            "返回主页后不得挂载不可见的空侧栏；进入前已打开：{previously_open}"
        );
        assert!(
            (home().size().width - full_width).abs() < 0.5,
            "返回主页后内容宽度应恢复，不能留下 256px 空白；进入前已打开：{previously_open}"
        );
    }
}

#[test]
fn control_highlight_has_intermediate_frames_and_keeps_its_pointer_target() {
    check_control_highlight(false);
}

#[test]
fn reduced_motion_control_highlight_applies_immediately() {
    check_control_highlight(true);
}

fn check_control_highlight(reduced: bool) {
    let window = MotionWindow::new(reduced);
    window.ui.set_light_theme(false);
    window.ui.set_can_next(true);
    window.frame();
    window.advance(250);
    let count = Rc::new(Cell::new(0));
    let received = count.clone();
    window.ui.on_next(move || received.set(received.get() + 1));
    let button = window.control("下一首");
    let bounds = (button.absolute_position(), button.size());
    let center = LogicalPosition::new(
        bounds.0.x + bounds.1.width / 2.,
        bounds.0.y + bounds.1.height / 2.,
    );
    let sample = LogicalPosition::new(center.x, center.y + 9.);
    let brightness = || {
        let frame = window.ui.window().take_snapshot().unwrap();
        let pixel =
            frame.as_slice()[sample.y as usize * frame.width() as usize + sample.x as usize];
        u32::from(pixel.r) + u32::from(pixel.g) + u32::from(pixel.b)
    };
    let idle = brightness();
    window
        .ui
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    window.frame();
    if !reduced {
        window.advance(60);
        let middle = brightness();
        window.advance(80);
        assert_eq!(middle, idle, "播放条划过时不应出现底色");
    }
    let hovered = brightness();
    assert_eq!(hovered, idle, "悬停只改变符号本身");
    window.pointer(center, true);
    assert_eq!(count.get(), 0, "按住不能提前派发");
    if !reduced {
        window.advance(60);
        let middle = brightness();
        window.advance(80);
        assert!(
            middle > hovered && middle < brightness(),
            "按压亮面应有中间帧"
        );
    }
    assert!(brightness() > hovered, "按压应增强局部亮面");
    assert_eq!((button.absolute_position(), button.size()), bounds);
    window.pointer(center, false);
    assert_eq!(count.get(), 1);
    window.advance(200);
    assert_eq!(brightness(), hovered);
    window
        .ui
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(900., 500.),
        });
    window.advance(200);
    assert_eq!(brightness(), idle, "移出后必须恢复原材质");
    assert_eq!((button.absolute_position(), button.size()), bounds);
}

#[test]
fn search_scope_lens_holds_drags_commits_and_cancels_outside() {
    let window = MotionWindow::new(false);
    window.ui.set_light_theme(true);
    let center = |label| {
        let item = window.control(label);
        let p = item.absolute_position();
        let size = item.size();
        LogicalPosition::new(p.x + size.width / 2., p.y + size.height / 2.)
    };
    let apple = center("搜索范围：cestbon");
    let library = center("搜索范围：资料库");
    let bounds = window.control("搜索范围：cestbon").size();
    let move_to = |position| {
        window
            .ui
            .window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        window.frame();
    };
    let crop = || {
        let frame = window.ui.window().take_snapshot().unwrap();
        (0..58)
            .flat_map(|y| {
                let frame = frame.clone();
                ((apple.x as usize - 60)..(library.x as usize + 60).min(frame.width() as usize))
                    .map(move |x| frame.as_slice()[y * frame.width() as usize + x])
            })
            .collect::<Vec<_>>()
    };
    move_to(apple);
    let idle = crop();
    window.pointer(apple, true);
    window.advance(55);
    let expanding = crop();
    window.advance(200);
    let held = crop();
    assert!(idle != expanding);
    assert!(expanding != held, "持续按压应有展开过程");
    assert_eq!(window.ui.get_search_scope(), 0);
    window.advance(60);
    let lens = ElementHandle::find_by_element_id(&window.ui, "SearchScope::lens")
        .next()
        .unwrap();
    let from_width = lens.size().width;
    move_to(library);
    window.advance(100);
    let during_drag = lens.size().width;
    assert!(held != crop(), "透镜应跟随跨段拖动");
    window.advance(160);
    let target_width = window.control("搜索范围：资料库").size().width + 22.;
    assert!((lens.size().width - target_width).abs() < 0.1);
    assert!(
        during_drag < from_width && during_drag > target_width,
        "拖动到较短分段时应平滑收窄"
    );
    assert_eq!(window.ui.get_search_scope(), 0, "拖动尚未释放不切页");
    let below = LogicalPosition::new(library.x, library.y + 30.);
    move_to(below);
    window.pointer(below, false);
    assert_eq!(
        window.ui.get_search_scope(),
        1,
        "水平拖动后在控件下方 12px 松开仍提交"
    );
    window.advance(100);
    window.advance(300);
    assert_eq!(window.control("搜索范围：cestbon").size(), bounds);
    move_to(apple);
    window.pointer(apple, true);
    move_to(LogicalPosition::new(apple.x, 100.));
    window.pointer(LogicalPosition::new(apple.x, 100.), false);
    window.advance(100);
    window.advance(300);
    assert_eq!(window.ui.get_search_scope(), 1, "拖出外框释放应取消");
    move_to(apple);
    window.pointer(apple, true);
    window.pointer(apple, false);
    assert_eq!(window.ui.get_search_scope(), 0);
    window.advance(1);
    window.advance(40);
    let tapped = crop();
    window.advance(100);
    window.advance(300);
    assert!(tapped != crop(), "直接点击也应有可见释放反馈");
}

#[test]
fn search_scope_press_moves_from_selection_and_long_release_contracts_immediately() {
    let window = MotionWindow::new(false);
    window.advance(300);
    let control_center = |label| {
        let item = window.control(label);
        let p = item.absolute_position();
        let size = item.size();
        LogicalPosition::new(p.x + size.width / 2., p.y + size.height / 2.)
    };
    let catalog = control_center("搜索范围：cestbon");
    let library = control_center("搜索范围：资料库");
    let element = |id| {
        ElementHandle::find_by_element_id(&window.ui, id)
            .next()
            .unwrap_or_else(|| panic!("缺少搜索分段表面：{id}"))
    };
    let original_selection = element("SearchScope::selection").absolute_position();
    window
        .ui
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: library });
    window.pointer(library, true);
    window.advance(35);
    let lens = element("SearchScope::lens");
    let moving_center = lens.absolute_position().x + lens.size().width / 2.;
    assert!(
        moving_center > catalog.x && moving_center < library.x - 1.,
        "按下未选段时透镜应连续移动，不能跳到终点"
    );
    assert_eq!(
        element("SearchScope::selection").absolute_position(),
        original_selection
    );
    assert_eq!(window.ui.get_search_scope(), 0, "按住尚未提交范围切换");
    window.advance(360);
    assert!((lens.size().height - 46.).abs() < 0.1);
    assert!(
        (lens.size().width - window.control("搜索范围：资料库").size().width - 22.).abs() < 0.1
    );
    window.pointer(library, false);
    assert_eq!(window.ui.get_search_scope(), 1);
    window.advance(45);
    assert!(
        lens.size().height < 45. && lens.size().height > 28.,
        "长按释放后应立即开始回落"
    );
    window.advance(300);
    assert!((lens.size().height - 28.).abs() < 0.1);
    assert_eq!(window.control("搜索范围：资料库").size().height, 28.);
}

#[test]
fn lyric_seek_staggers_rows_and_tracks_repeated_clicks_before_clock_updates() {
    let window = MotionWindow::new(false);
    let ui = &window.ui;
    ui.set_lyrics_seekable(true);
    ui.set_lyric_rows(slint::ModelRc::new(slint::VecModel::from(
        (0..20)
            .map(|i| format!("夜行第{i}站").into())
            .collect::<Vec<_>>(),
    )));
    ui.set_lyric_line(4);
    ui.set_panel_id("lyrics".into());
    let seeks = Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = seeks.clone();
    ui.on_seek_lyric(move |_, i| captured.borrow_mut().push(i));
    window.frame();
    window.advance(1);
    window.advance(800);
    let old = window.control("当前行：夜行第4站");
    let target = window.control("夜行第8站");
    let y = target.absolute_position().y;
    window.click("夜行第8站");
    window.advance(70);
    assert!(old.absolute_position().y < 56.);
    assert_eq!(target.absolute_position().y, y, "后面的行应稍后起步");
    window.advance(190);
    assert!((56.0..y).contains(&target.absolute_position().y));
    window.click("夜行第9站");
    assert_eq!(seeks.borrow().as_slice(), &[8, 9]);
    ui.set_lyric_line(8);
    window.frame();
    assert!(window.find("当前行：夜行第9站").is_some());
    ui.set_lyric_line(9);
    window.frame();
    window.advance(820);
    assert_eq!(
        window.control("当前行：夜行第9站").absolute_position().y,
        56.
    );
}

#[test]
fn lyric_browsing_resumes_six_seconds_after_the_last_scroll() {
    let window = MotionWindow::new(true);
    let ui = &window.ui;
    ui.set_lyric_rows(slint::ModelRc::new(slint::VecModel::from(
        (0..24)
            .map(|i| format!("海边第{i}行").into())
            .collect::<Vec<_>>(),
    )));
    ui.set_lyrics_seekable(true);
    ui.set_lyric_line(8);
    ui.set_panel_id("lyrics".into());
    window.frame();
    let scroll = || {
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(1100., 350.),
            delta_x: 0.,
            delta_y: 120.,
        });
        window.frame();
    };
    scroll();
    window.advance(4200);
    scroll();
    window.advance(2500);
    ui.set_lyric_line(9);
    window.frame();
    assert!(window.control("当前行：海边第9行").absolute_position().y > 150.);
    window.advance(3600);
    assert!(window.find("恢复歌词自动跟随").is_none());
    assert_eq!(
        window.control("当前行：海边第9行").absolute_position().y,
        56.
    );
}

#[test]
fn panel_and_player_travel_together_and_poster_columns_change_mid_slide() {
    use crate::{FeedShelf, FeedTile};
    use slint::{ModelRc, VecModel};
    let window = MotionWindow::new(false);
    let ui = &window.ui;
    ui.window().set_size(PhysicalSize::new(1338, 806));
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    ui.set_online_content_ready(true);
    ui.set_online_sections(ModelRc::new(VecModel::from(vec![FeedShelf {
        layout: 2,
        items: ModelRc::new(VecModel::from(vec![FeedTile {
            title: "海报".into(),
            ..Default::default()
        }])),
        ..Default::default()
    }])));
    window.frame();
    window.advance(300);
    let poster = window.control("打开推荐：海报");
    let width = poster.size().width;
    let x = window.control("显示歌词").absolute_position().x;
    ui.set_panel_id("lyrics".into());
    window.frame();
    window.advance(72);
    let delta = x - window.control("关闭歌词").absolute_position().x;
    assert!(delta > 3. && delta < 70., "侧栏起步位移为 {delta}");
    assert!(poster.size().width < width);
    window.advance(172);
    assert!(poster.size().width > width);
    assert!((x - window.control("关闭歌词").absolute_position().x - 129.).abs() < 1.);
    ui.set_panel_id("".into());
    window.frame();
    window.advance(100);
    assert!(
        ElementHandle::find_by_element_type_name(ui, "SidePanel")
            .next()
            .is_some()
    );
    window.advance(120);
    assert!(
        ElementHandle::find_by_element_type_name(ui, "SidePanel")
            .next()
            .is_none()
    );
    assert_eq!(width, poster.size().width);
}
