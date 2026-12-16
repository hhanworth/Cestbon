//! Deterministic compact-layout control test, with the actual generated window.
use super::AppWindow;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize,
    platform::{
        self, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{cell::RefCell, rc::Rc};
struct Surface(Rc<MinimalSoftwareWindow>, Rc<RefCell<String>>);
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
/// Controls with `label`, top to bottom, as (origin, size) in logical pixels.
fn controls(ui: &AppWindow, label: &str) -> Vec<(LogicalPosition, slint::LogicalSize)> {
    let found = controls_or_none(ui, label);
    assert!(!found.is_empty(), "no control labelled {label}");
    found
}

fn controls_or_none(ui: &AppWindow, label: &str) -> Vec<(LogicalPosition, slint::LogicalSize)> {
    let mut found: Vec<_> = ElementHandle::find_by_accessible_label(ui, label)
        .filter(|e| {
            matches!(
                e.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::Slider)
            )
        })
        .map(|e| (e.absolute_position(), e.size()))
        .filter(|(_, s)| s.width > 0. && s.height > 0.)
        .collect();
    found.sort_by(|a, b| a.0.y.total_cmp(&b.0.y));
    found
}

fn activate_menu(ui: &AppWindow, label: &str) {
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let element = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("没有菜单项：{label}"));
    element.mock_single_click(PointerEventButton::Left);
    platform::update_timers_and_animations();
}

fn center((p, s): (LogicalPosition, slint::LogicalSize)) -> LogicalPosition {
    LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.)
}

#[test]
fn compact_sidebar_keeps_account_action_visible_during_sync() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_signed_in(true);
    ui.set_import_active(true);
    ui.set_import_status("同步歌曲 · 100 / 186".into());
    ui.set_import_progress(100. / 186.);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    platform::update_timers_and_animations();
    assert!(ui.window().take_snapshot().is_ok());
    for removed in ["音乐视频", "iTunes Store", "待播清单", "设置"] {
        assert!(controls_or_none(&ui, removed).is_empty());
    }
    let mut account = cestbon_bridge::account::AccountSnapshot {
        phase: cestbon_bridge::account::Phase::SignedIn,
        display_name: "Jia Lin".into(),
        ..Default::default()
    };
    crate::account_ui::publish_login(&ui, &account);
    ui.window().take_snapshot().unwrap();
    assert_eq!(ui.get_account_initials(), "JL");
    for label in ["主页", "新发现", "广播", "Jia Lin"] {
        let (position, size) = controls(&ui, label)[0];
        assert!(
            position.y >= 0. && position.y + size.height <= 510.,
            "{label} 在窗口之外"
        );
    }
    account.phase = cestbon_bridge::account::Phase::SignedOut;
    crate::account_ui::publish_login(&ui, &account);
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_account_name().is_empty() && ui.get_account_initials().is_empty());
    assert!(!controls(&ui, "登录 Apple Music").is_empty());
}

#[test]
fn compact_progress_control_commits_once_to_the_original_entry() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("queue".into());
    ui.set_page_title("播放队列".into());
    ui.set_can_seek(true);
    ui.set_reduced_motion(true);
    ui.set_current_title("轨道测试".into());
    ui.set_current_id("2".into());
    ui.set_total("3:28".into());
    ui.set_progress(0.4);
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let received = seeks.clone();
    ui.on_seek(move |id, p| received.borrow_mut().push((id.to_string(), p)));
    ui.show().unwrap();
    for scale in [1, 2] {
        let w = ui.window();
        w.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale as f32,
        });
        surface.set_size(PhysicalSize::new(730 * scale, 510 * scale));
        platform::update_timers_and_animations();
        let frame = w.take_snapshot().unwrap();
        assert_eq!((frame.width(), frame.height()), (730 * scale, 510 * scale));
        let (origin, size) = controls(&ui, "播放进度，0:00 / 3:28")[0];
        assert!(size.height >= 22.0, "进度拖动命中区过窄");
        let y = origin.y + size.height / 2.;
        let at = |f: f32| origin.x + size.width * f;
        let press = |x| {
            let position = LogicalPosition::new(x, y);
            w.dispatch_event(WindowEvent::PointerMoved { position });
            w.dispatch_event(WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            });
        };
        let release = |x| {
            let position = LogicalPosition::new(x, y);
            w.dispatch_event(WindowEvent::PointerMoved { position });
            w.dispatch_event(WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            });
        };
        seeks.borrow_mut().clear();
        ui.set_current_id("2".into());
        press(at(0.2));
        w.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(at(0.4), y),
        });
        ui.set_progress(0.9);
        assert!(seeks.borrow().is_empty());
        release(at(0.5));
        assert_eq!(seeks.borrow().len(), 1);
        assert_eq!(seeks.borrow()[0].0, "2");
        let pos = seeks.borrow()[0].1;
        assert!((pos - 0.5).abs() < 0.02);
        press(at(0.2));
        ui.set_current_id("8".into());
        platform::update_timers_and_animations();
        release(at(0.8));
        assert_eq!(
            seeks.borrow().len(),
            1,
            "old drag acted on the replacement track"
        );
        w.dispatch_event(WindowEvent::KeyPressed {
            text: Key::RightArrow.into(),
        });
        w.dispatch_event(WindowEvent::KeyReleased {
            text: Key::RightArrow.into(),
        });
        assert_eq!(seeks.borrow().last().unwrap().0, "8");
    }
    ui.hide().unwrap();
}

#[test]
fn cloud_list_plays_the_selected_occurrence_but_not_unavailable_entries() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("lists".into());
    ui.set_signed_in(true);
    ui.set_cloud_id("apple-music:library-playlist:p.test".into());
    ui.set_cloud_name("Cloud".into());
    let rows = [false, true, true].map(|playable| crate::CloudRow {
        id: if playable {
            "apple-music:library-song:i.2"
        } else {
            "apple-music:library-song:i.1"
        }
        .into(),
        title: "Song".into(),
        detail: "Artist".into(),
        playable,
        ..Default::default()
    });
    ui.set_cloud_rows(slint::ModelRc::new(slint::VecModel::from(Vec::from(rows))));
    let plays = Rc::new(RefCell::new(Vec::new()));
    let sink = plays.clone();
    ui.on_play_cloud(move |list, index, id| {
        sink.borrow_mut()
            .push((list.to_string(), index, id.to_string()))
    });
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    let click = |label: &str, nth: usize| {
        platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        let position = center(controls(&ui, label)[nth]);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click("没有可用的目录版本", 0);
    assert!(plays.borrow().is_empty());
    // 两个可播放重复项分别保留自己的列表位置。
    click("播放：Song", 1);
    assert_eq!(
        plays.borrow().as_slice(),
        [(
            "apple-music:library-playlist:p.test".to_owned(),
            2,
            "apple-music:library-song:i.2".to_owned()
        )]
    );
    ui.hide().unwrap();
}

#[test]
fn catalog_sharing_copies_only_the_selected_result() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clipboard = Rc::new(RefCell::new(String::new()));
    platform::set_platform(Box::new(Surface(surface.clone(), clipboard.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    assert_eq!(ui.get_page_id(), "apple");
    assert_eq!(ui.get_page_title(), "搜索");
    ui.set_catalog_query_text("Night Notes".into());
    let url = "https://music.apple.com/cn/album/fixture/10?i=42";
    let items = slint::ModelRc::new(slint::VecModel::from(vec![crate::CatalogRow {
        id: "42".into(),
        title: "Night Notes".into(),
        detail: "Fixture Artist".into(),
        kind: "歌曲".into(),
        share_url: url.into(),
        ..Default::default()
    }]));
    ui.set_catalog_sections(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::ResultSection {
            items,
            name: "最佳结果".into(),
            top: true,
            shelf: false,
        },
    ])));
    let logins = Rc::new(RefCell::new(0));
    let seen = logins.clone();
    ui.on_account_action(move || *seen.borrow_mut() += 1);
    let plays = Rc::new(RefCell::new(Vec::new()));
    let played = plays.clone();
    ui.on_browse_open(move |kind, id| {
        played.borrow_mut().push((kind.to_string(), id.to_string()));
    });
    let selections = Rc::new(RefCell::new(Vec::new()));
    let intents = selections.clone();
    ui.on_enqueue_hit(move |id, next| {
        intents.borrow_mut().push((id.to_string(), next));
    });
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    let click = |label: &str| {
        platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        let Some(&target) = controls_or_none(&ui, label).first() else {
            return;
        };
        let position = center(target);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click("登录 Apple Music"); // account action is visible on the initial search page
    assert_eq!(*logins.borrow(), 1);
    ui.set_connecting(true);
    ui.set_account_restoring(true);
    ui.window().take_snapshot().unwrap();
    assert_eq!(controls(&ui, "正在恢复会话…").len(), 1);
    assert!(controls_or_none(&ui, "取消登录").is_empty());
    click("正在恢复会话…");
    assert_eq!(*logins.borrow(), 1);
    ui.set_account_restoring(false);
    ui.set_connecting(false);
    click("播放：Night Notes");
    assert_eq!(
        plays.borrow().as_slice(),
        [("歌曲".to_owned(), "42".to_owned())]
    );
    click("更多操作：Night Notes");
    activate_menu(&ui, "最后播放");
    click("更多操作：Night Notes");
    activate_menu(&ui, "下一首播放");
    assert_eq!(*logins.borrow(), 1);
    assert_eq!(
        selections.borrow().as_slice(),
        [("42".to_owned(), false), ("42".to_owned(), true)]
    );
    click("更多操作：Night Notes");
    activate_menu(&ui, "分享链接…");
    assert!(clipboard.borrow().is_empty());
    click("复制链接"); // copy from the revealed read-only field
    assert_eq!(clipboard.borrow().as_str(), url);
    assert!(ui.get_current_id().is_empty());
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_rows(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::CatalogRow {
            id: "43".into(),
            title: "详情曲目".into(),
            kind: "歌曲".into(),
            ..Default::default()
        },
    ])));
    click("播放：详情曲目");
    assert_eq!(
        plays.borrow().last(),
        Some(&("歌曲".to_owned(), "43".to_owned()))
    );
    ui.set_page_id("apple".into());
    clipboard.borrow_mut().clear();
    ui.set_catalog_sections(Default::default());
    assert!(controls_or_none(&ui, "复制链接").is_empty());
    click("复制链接");
    assert!(clipboard.borrow().is_empty());
    ui.hide().unwrap();
}

#[test]
fn native_login_gates_credentials_on_runtime_check() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_native_login_ready(true);
    ui.set_native_login_visible(true);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.window().take_snapshot().unwrap();
    assert!(!controls_or_none(&ui, "登录").is_empty());
    assert!(controls_or_none(&ui, "选择组件").is_empty());
    assert!(controls_or_none(&ui, "选择运行库").is_empty());

    ui.set_native_login_ready(false);
    ui.window().take_snapshot().unwrap();
    assert!(controls_or_none(&ui, "登录").is_empty());
    assert!(!controls_or_none(&ui, "关闭").is_empty());
    ui.set_signed_in(true);
    ui.set_native_challenge_kind("dialog".into());
    ui.set_native_choices(slint::ModelRc::new(slint::VecModel::from(vec![
        "确认播放".into(),
    ])));
    ui.window().take_snapshot().unwrap();
    assert!(!controls_or_none(&ui, "确认播放").is_empty());
    assert!(!controls_or_none(&ui, "取消").is_empty());
    assert!(controls_or_none(&ui, "登录").is_empty());
    ui.hide().unwrap();
}

#[test]
fn search_section_heading_stays_above_its_song_rows() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("布局曲目".into());
    ui.set_reduced_motion(true);
    let items = (1..=3)
        .map(|index| crate::CatalogRow {
            id: index.to_string().into(),
            title: format!("布局曲目{index}").into(),
            kind: "歌曲".into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_catalog_sections(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::ResultSection {
            items: slint::ModelRc::new(slint::VecModel::from(items)),
            name: "歌曲".into(),
            top: false,
            shelf: false,
        },
    ])));
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.window().take_snapshot().unwrap();
    let heading = ElementHandle::find_by_element_id(&ui, "SearchResults::section-heading")
        .next()
        .unwrap();
    let first_row = controls(&ui, "播放：布局曲目1")[0];
    assert!(heading.absolute_position().y + heading.size().height <= first_row.0.y);
    assert!(heading.absolute_position().x <= first_row.0.x);
    ui.hide().unwrap();
}

#[test]
fn lyric_gap_keeps_the_current_scroll_position() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("now".into());
    ui.set_panel_id("lyrics".into());
    ui.set_reduced_motion(true);
    ui.set_current_title("歌词滚动测试".into());
    ui.set_lyric_rows(slint::ModelRc::new(slint::VecModel::from(
        (0..36)
            .map(|i| format!("第 {i} 行歌词").into())
            .collect::<Vec<_>>(),
    )));
    ui.set_lyric_line(25);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1000, 700));
    for _ in 0..3 {
        platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
    }
    let current_position = || {
        ElementHandle::find_by_accessible_label(&ui, "当前行：第 25 行歌词")
            .next()
            .or_else(|| ElementHandle::find_by_accessible_label(&ui, "第 25 行歌词").next())
            .unwrap()
            .absolute_position()
            .y
    };
    let before = current_position();
    assert!(before > 0. && before < 650., "歌词没有跟随到目标行");
    ui.set_lyric_line(-1);
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let after = current_position();
    assert!((after - before).abs() < 1., "歌词间隔导致列表跳回顶部");
    ui.set_lyric_line(26);
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let resumed = ElementHandle::find_by_accessible_label(&ui, "当前行：第 26 行歌词")
        .next()
        .unwrap()
        .absolute_position()
        .y;
    assert!(resumed > 0. && resumed < 650.);
    ui.hide().unwrap();
}

#[test]
fn search_page_recreation_retains_query_and_results() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_catalog_query_text("花海".into());
    ui.set_catalog_sections(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::ResultSection {
            name: "歌曲".into(),
            top: false,
            shelf: false,
            items: slint::ModelRc::new(slint::VecModel::from(vec![crate::CatalogRow {
                id: "42".into(),
                title: "花海".into(),
                kind: "歌曲".into(),
                ..Default::default()
            }])),
        },
    ])));
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.window().take_snapshot().unwrap();
    ui.set_page_id("library".into());
    ui.window().take_snapshot().unwrap();
    ui.set_page_id("apple".into());
    ui.window().take_snapshot().unwrap();
    assert_eq!(ui.get_catalog_query_text().as_str(), "花海");
    assert_eq!(controls(&ui, "播放：花海").len(), 1);
    assert!(controls_or_none(&ui, "本地音乐").is_empty());
    for name in ["最近添加", "艺人", "专辑", "歌曲"] {
        assert!(!controls(&ui, name).is_empty());
    }
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(100., 350.),
        delta_x: 0.,
        delta_y: -320.,
    });
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    assert!(!controls(&ui, "所有播放列表").is_empty());
    assert_eq!(ui.get_catalog_query_text().as_str(), "花海");
    ui.hide().unwrap();
}

#[test]
fn pointer_focus_hides_outline_and_keyboard_restores_it() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_current_id("1".into());
    ui.set_can_seek(true);
    ui.set_reduced_motion(true);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.window().take_snapshot().unwrap();
    for label in ["登录 Apple Music", "播放进度，0:00 / —"] {
        let target = ElementHandle::find_by_accessible_label(&ui, label)
            .find(|e| e.size().height > 0.)
            .unwrap();
        let position = center((target.absolute_position(), target.size()));
        let count_outline = |frame: &slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
            let p = target.absolute_position();
            let size = target.size();
            let mut count = 0;
            for y in
                p.y.max(0.) as usize..((p.y + size.height) as usize).min(frame.height() as usize)
            {
                for x in
                    p.x.max(0.) as usize..((p.x + size.width) as usize).min(frame.width() as usize)
                {
                    let pixel = frame.as_slice()[y * frame.width() as usize + x];
                    if pixel.b > 230
                        && pixel.b > pixel.r.saturating_add(45)
                        && pixel.b > pixel.g.saturating_add(30)
                    {
                        count += 1;
                    }
                }
            }
            count
        };
        let w = ui.window();
        w.dispatch_event(WindowEvent::PointerMoved { position });
        w.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        w.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        platform::update_timers_and_animations();
        let pointer = count_outline(&w.take_snapshot().unwrap());
        w.dispatch_event(WindowEvent::KeyPressed {
            text: Key::RightArrow.into(),
        });
        w.dispatch_event(WindowEvent::KeyReleased {
            text: Key::RightArrow.into(),
        });
        platform::update_timers_and_animations();
        let keyboard = count_outline(&w.take_snapshot().unwrap());
        assert!(
            keyboard > pointer + 20,
            "键盘焦点轮廓没有恢复，控件 {label}，鼠标 {pointer}，键盘 {keyboard}"
        );
    }
    ui.hide().unwrap();
}

#[test]
fn button_keyboard_press_releases_once_and_cancels_on_focus_loss_or_disable() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_current_id("queue:0".into());
    ui.set_can_next(true);
    ui.set_can_previous(true);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let received = calls.clone();
    ui.on_next(move || received.borrow_mut().push("next"));
    let received = calls.clone();
    ui.on_previous(move || received.borrow_mut().push("previous"));
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1246, 767));
    ui.window().take_snapshot().unwrap();
    let w = ui.window();
    let button = ElementHandle::find_by_accessible_label(&ui, "下一首")
        .find(|e| e.size().height > 0.)
        .unwrap();
    let bounds = (button.absolute_position(), button.size());
    let focus_next = || {
        button.mock_single_click(PointerEventButton::Left);
        calls.borrow_mut().clear();
        w.dispatch_event(WindowEvent::KeyPressed {
            text: Key::RightArrow.into(),
        });
        w.dispatch_event(WindowEvent::KeyReleased {
            text: Key::RightArrow.into(),
        });
    };
    let button_pixels = || {
        let frame = w.take_snapshot().unwrap();
        let (p, s) = bounds;
        (p.y as usize..(p.y + s.height) as usize)
            .flat_map(|y| {
                frame.as_slice()[y * frame.width() as usize + p.x as usize
                    ..y * frame.width() as usize + (p.x + s.width) as usize]
                    .to_vec()
            })
            .collect::<Vec<_>>()
    };
    focus_next();
    let idle = button_pixels();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    assert!(calls.borrow().is_empty(), "空格按下不能提前执行动作");
    assert_ne!(idle, button_pixels(), "键盘按下没有视觉反馈");
    assert_eq!(bounds, (button.absolute_position(), button.size()));
    w.dispatch_event(WindowEvent::KeyPressRepeated {
        text: Key::Space.into(),
    });
    assert!(calls.borrow().is_empty());
    for _ in 0..2 {
        w.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Space.into(),
        });
    }
    assert_eq!(calls.borrow().as_slice(), ["next"]);
    assert_eq!(idle, button_pixels(), "松开后未恢复按钮外观");

    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    assert_eq!(calls.borrow().as_slice(), ["next", "next"]);
    w.dispatch_event(WindowEvent::KeyPressRepeated {
        text: Key::Return.into(),
    });
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    assert_eq!(calls.borrow().as_slice(), ["next", "next"]);

    focus_next();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert!(calls.borrow().is_empty(), "Escape 没有取消按钮按压");

    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    let previous = ElementHandle::find_by_accessible_label(&ui, "上一首")
        .find(|e| e.size().height > 0.)
        .unwrap();
    previous.mock_single_click(PointerEventButton::Left);
    calls.borrow_mut().clear();
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert!(calls.borrow().is_empty(), "失焦的按压不能转交给另一个按钮");

    focus_next();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    ui.set_can_next(false);
    platform::update_timers_and_animations();
    w.take_snapshot().unwrap();
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    button.invoke_accessible_default_action();
    assert!(calls.borrow().is_empty(), "禁用按钮执行了动作");
    ui.set_can_next(true);
    platform::update_timers_and_animations();
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert!(calls.borrow().is_empty(), "重新启用后执行了已取消的按压");
    ui.hide().unwrap();
}

#[test]
fn button_pointer_feedback_keeps_hitbox_and_cancels_outside_release() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_current_id("queue:0".into());
    ui.set_can_next(true);
    let calls = Rc::new(RefCell::new(0));
    let received = calls.clone();
    ui.on_next(move || *received.borrow_mut() += 1);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1246, 767));
    ui.window().take_snapshot().unwrap();
    let button = ElementHandle::find_by_accessible_label(&ui, "下一首")
        .find(|e| e.size().height > 0.)
        .unwrap();
    let bounds = (button.absolute_position(), button.size());
    let position = center(bounds);
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    w.take_snapshot().unwrap();
    assert_eq!(bounds, (button.absolute_position(), button.size()));
    let outside = LogicalPosition::new(position.x, bounds.0.y - 12.);
    w.dispatch_event(WindowEvent::PointerMoved { position: outside });
    w.dispatch_event(WindowEvent::PointerReleased {
        position: outside,
        button: PointerEventButton::Left,
    });
    assert_eq!(*calls.borrow(), 0, "移出后松开仍触发按钮");
    button.mock_single_click(PointerEventButton::Left);
    assert_eq!(*calls.borrow(), 1);
    assert_eq!(bounds, (button.absolute_position(), button.size()));
    ui.hide().unwrap();
}

#[test]
fn cloud_playlist_card_opens_its_real_collection() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("saved".into());
    ui.set_cloud_playlists(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::PlaylistRow {
            id: "apple-music:library-playlist:p.1".into(),
            name: "云端歌单".into(),
            ..Default::default()
        },
    ])));
    let opened = Rc::new(RefCell::new(String::new()));
    let reply = opened.clone();
    ui.on_open_cloud(move |id| *reply.borrow_mut() = id.to_string());
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1000, 700));
    ui.window().take_snapshot().unwrap();
    let position = center(controls(&ui, "打开播放列表：云端歌单")[0]);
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
    assert_eq!(*opened.borrow(), "apple-music:library-playlist:p.1");
    ui.hide().unwrap();
}

#[test]
fn artwork_row_update_keeps_the_scrolled_album_grid() {
    use slint::Model;
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("local-albums".into());
    ui.set_reduced_motion(true);
    ui.set_album_cards(slint::ModelRc::new(slint::VecModel::from(
        (0..24)
            .map(|index| crate::FacetRow {
                id: index.to_string().into(),
                name: format!("专辑 {index}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1000, 700));
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(600., 350.),
        delta_x: 0.,
        delta_y: -420.,
    });
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let card = || {
        ElementHandle::find_by_accessible_label(&ui, "打开专辑：专辑 8")
            .next()
            .unwrap()
    };
    let before = card().absolute_position();
    let original = ui.get_album_cards();
    let mut rows = original.iter().collect::<Vec<_>>();
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(2, 2);
    pixels
        .make_mut_slice()
        .fill(slint::Rgba8Pixel::new(200, 90, 120, 255));
    rows[8].cover = slint::Image::from_rgba8(pixels);
    ui.set_album_cards(crate::library_ui::update_rows(original.clone(), rows));
    platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
    let after = card().absolute_position();
    assert_eq!(original, ui.get_album_cards());
    assert!((before.y - after.y).abs() < 1., "封面载入导致网格位置改变");
    assert_eq!(
        ui.get_album_cards().row_data(8).unwrap().cover.size().width,
        2
    );
    ui.hide().unwrap();
}

#[test]
fn narrow_cloud_playlist_creation_does_not_require_local_storage() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    ui.set_page_id("catalog-detail".into());
    ui.set_browse_album(true);
    ui.set_browse_id("123".into());
    ui.set_storage_available(false);
    ui.set_signed_in(true);
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(730, 510));
    ui.window().take_snapshot().unwrap();
    let position = center(controls(&ui, "目录操作")[0]);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    activate_menu(&ui, "添加到播放列表");
    activate_menu(&ui, "新建播放列表");
    ui.window().take_snapshot().unwrap();
    assert_eq!(ui.global::<crate::CloudLibrary>().get_source_id(), "123");
    assert_eq!(ui.global::<crate::CloudLibrary>().get_dialog(), "new");
    for label in ["取消", "创建"] {
        let (position, size) = controls(&ui, label)[0];
        assert!(
            position.x >= 0.
                && position.x + size.width <= 730.
                && position.y >= 0.
                && position.y + size.height <= 510.
        );
    }
    ui.set_signed_in(false);
    platform::update_timers_and_animations();
    assert!(ui.global::<crate::CloudLibrary>().get_dialog().is_empty());
    ui.hide().unwrap();
}

#[test]
fn sidebar_search_preserves_reference_frame_and_sampled_hit_points() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Surface(surface.clone(), Default::default()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_reduced_motion(true);
    let navigations = Rc::new(RefCell::new(Vec::new()));
    let sink = navigations.clone();
    ui.on_navigate(move |page| sink.borrow_mut().push(page.to_string()));
    ui.show().unwrap();
    surface.set_size(PhysicalSize::new(1246, 767));
    ui.window().take_snapshot().unwrap();
    for label in ["关闭窗口", "最小化窗口", "切换最大化"] {
        let (position, size) = controls(&ui, label)[0];
        assert!(
            position.y >= 8. && position.y + size.height <= 44.,
            "窗口控制必须位于导航顶端：{label}"
        );
    }
    let (origin, size) = controls(&ui, "搜索")[0];
    assert_eq!(origin, LogicalPosition::new(0., 52.));
    assert_eq!(size, slint::LogicalSize::new(208., 32.));
    assert!(controls_or_none(&ui, "iTunes Store").is_empty());
    for (x, y, hit) in [
        (75., 69., true),
        (19., 69., true),
        (197., 69., true),
        (75., 54., true),
        (75., 83., true),
        (210., 69., false),
    ] {
        let before = navigations.borrow().len();
        let position = LogicalPosition::new(x, y);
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
        assert_eq!(
            navigations.borrow().len(),
            before + usize::from(hit),
            "搜索行采样点 ({x}, {y})"
        );
    }
    assert!(navigations.borrow().iter().all(|page| page == "apple"));
    ui.hide().unwrap();
}
