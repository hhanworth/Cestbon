//! 主页首次请求、失败与数据到达时保持同一页面。
use super::{find, fixture, key, model, render};
use crate::{FeedShelf, FeedTile};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, platform::Key};
use std::{cell::RefCell, rc::Rc};

#[test]
fn home_waits_for_recommendations_without_showing_a_local_landing_page() {
    let (ui, _, _) = fixture();
    ui.set_page_id("home".into());
    ui.set_online_page("home".into());
    ui.set_page_title("主页".into());
    ui.set_online_content_ready(false);
    ui.set_online_loading(true);
    ui.set_online_status("正在加载推荐…".into());
    render(&ui);
    let feed = ElementHandle::find_by_element_type_name(&ui, "OnlineFeed")
        .next()
        .unwrap();
    let position = feed.absolute_position();
    let blank = || {
        let pixels = ui.window().take_snapshot().unwrap();
        let width = pixels.width() as usize;
        let background = pixels.as_slice()[width * 64 + 950];
        for y in 48..610 {
            let row = &pixels.as_slice()[y * width + 222..y * width + 1230];
            assert!(
                row.iter().all(|pixel| *pixel == background),
                "未就绪的主页第 {y} 行出现了标题、提示或占位块"
            );
        }
    };
    blank();
    for label in [
        "正在加载推荐…",
        "正在载入…",
        "正在刷新",
        "你的音乐，从这里开始",
        "打开音乐文件",
        "浏览资料库",
        "资料库专辑",
    ] {
        assert!(
            ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .is_none(),
            "不应显示启动占位内容：{label}"
        );
    }
    ui.set_online_loading(false);
    ui.set_online_status("无法连接音乐目录，请重试。".into());
    let refreshed = Rc::new(RefCell::new(0));
    let sink = refreshed.clone();
    ui.on_feed_refresh(move || *sink.borrow_mut() += 1);
    key(&ui, Key::F5, true);
    key(&ui, Key::F5, false);
    assert_eq!(*refreshed.borrow(), 1);
    ui.set_online_sections(model(vec![FeedShelf {
        id: "recommendations".into(),
        title: "为你推荐".into(),
        items: model(vec![FeedTile {
            key: "album:one".into(),
            title: "新专辑".into(),
            kind: "专辑".into(),
            cover: ui.get_artwork(),
            ..Default::default()
        }]),
        ..Default::default()
    }]));
    ui.set_online_status("".into());
    render(&ui);
    blank();
    ui.set_online_page("radio".into());
    ui.set_online_content_ready(true);
    render(&ui);
    blank();
    ui.set_online_page("home".into());
    render(&ui);
    assert_eq!(feed.absolute_position(), position);
    assert!(find(&ui, "打开推荐：新专辑").size().height > 0.);
    let first = find(&ui, "打开推荐：新专辑").absolute_position();
    ui.set_online_loading(true);
    ui.set_online_status("正在载入…".into());
    render(&ui);
    assert_eq!(find(&ui, "打开推荐：新专辑").absolute_position(), first);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "正在载入…")
            .next()
            .is_none()
    );
    ui.hide().unwrap();
}
