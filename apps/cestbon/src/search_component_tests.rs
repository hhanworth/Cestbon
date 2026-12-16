//! 搜索输入、焦点、候选选择和范围切换的真实控件验证，使用隔离软件窗口。
use super::{click, find, fixture, key, model, render};
use crate::{AppWindow, CatalogRow, FacetRow, MusicRow};
use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, Model, PhysicalSize,
    platform::{Key, WindowEvent, software_renderer::MinimalSoftwareWindow},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct SearchEvents {
    suggestions: Vec<String>,
    submissions: Vec<String>,
    library_queries: Vec<String>,
    opened: Vec<(String, String)>,
    library_plays: Vec<String>,
    facets: Vec<(String, String)>,
}

struct SearchWindow {
    ui: AppWindow,
    surface: Rc<MinimalSoftwareWindow>,
    events: Rc<RefCell<SearchEvents>>,
}
impl SearchWindow {
    fn new() -> Self {
        let (ui, surface, _) = fixture();
        ui.set_page_id("apple".into());
        ui.set_artist_cards(model(vec![FacetRow {
            id: "artist:city".into(),
            name: "城市乐团".into(),
            artist: "".into(),
            cover: ui.get_artwork(),
        }]));
        ui.set_album_cards(model(vec![FacetRow {
            id: "album:letters".into(),
            name: "城市来信".into(),
            artist: "城市乐团".into(),
            cover: ui.get_artwork(),
        }]));
        ui.set_library_search_rows(model(vec![
            MusicRow {
                id: "local:city:first".into(),
                title: "城市清晨".into(),
                detail: "城市乐团 · 城市来信".into(),
                artist: "城市乐团".into(),
                album: "城市来信".into(),
                duration: "3:12".into(),
            },
            MusicRow {
                id: "local:city:second".into(),
                title: "城市夜色".into(),
                detail: "城市乐团 · 城市来信".into(),
                artist: "城市乐团".into(),
                album: "城市来信".into(),
                duration: "4:01".into(),
            },
        ]));
        let events = Rc::new(RefCell::new(SearchEvents::default()));
        let sink = events.clone();
        ui.on_suggest_catalog(move |query| sink.borrow_mut().suggestions.push(query.to_string()));
        let sink = events.clone();
        ui.on_search_catalog(move |query| sink.borrow_mut().submissions.push(query.to_string()));
        let sink = events.clone();
        ui.on_search_library(move |query| {
            sink.borrow_mut().library_queries.push(query.to_string())
        });
        let sink = events.clone();
        ui.on_browse_open(move |kind, id| {
            sink.borrow_mut()
                .opened
                .push((kind.to_string(), id.to_string()));
        });
        let sink = events.clone();
        ui.on_play_track(move |id| sink.borrow_mut().library_plays.push(id.to_string()));
        let sink = events.clone();
        ui.on_open_facet(move |kind, id| {
            sink.borrow_mut()
                .facets
                .push((kind.to_string(), id.to_string()));
        });
        render(&ui);
        click(&ui, "搜索 cestbon");
        Self {
            ui,
            surface,
            events,
        }
    }

    fn type_text(&self, text: &str) {
        for character in text.chars() {
            let text = character.to_string();
            self.ui.window().dispatch_event(WindowEvent::KeyPressed {
                text: text.clone().into(),
            });
            self.ui
                .window()
                .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
            render(&self.ui);
        }
    }

    fn press(&self, value: Key) {
        key(&self.ui, value, true);
        key(&self.ui, value, false);
    }

    fn provide_suggestions(&self, count: usize) {
        self.ui.set_catalog_suggestions(model(
            (0..count)
                .map(|index| CatalogRow {
                    id: format!("candidate:{index}").into(),
                    kind: if index == 1 { "艺人" } else { "歌曲" }.into(),
                    title: format!("城市候选 {}", index + 1).into(),
                    detail: "城市乐团".into(),
                    cover: self.ui.get_artwork(),
                    share_url: "".into(),
                })
                .collect(),
        ));
        self.ui.set_catalog_suggestion_status("".into());
        render(&self.ui);
    }

    fn visible(&self, label: &str) -> bool {
        ElementHandle::find_by_accessible_label(&self.ui, label)
            .any(|element| element.computed_opacity() > 0. && element.size().width > 0.)
    }

    fn assert_selected(&self, index: usize) {
        let selected = find(&self.ui, &format!("打开建议：城市候选 {}", index + 1));
        assert_eq!(
            selected.accessible_item_selected(),
            Some(true),
            "上下键应改变实际候选选择状态"
        );
    }
}
impl Drop for SearchWindow {
    fn drop(&mut self) {
        self.ui.hide().unwrap();
    }
}

#[test]
fn typing_requests_suggestions_without_submitting_or_stealing_focus() {
    let window = SearchWindow::new();
    let committed = window.ui.get_catalog_sections();
    window.type_text("城");
    window.provide_suggestions(3);
    assert!(window.visible("打开建议：城市候选 1"));
    assert_eq!(find(&window.ui, "搜索 cestbon").absolute_position().y, 8.);
    assert_eq!(
        find(&window.ui, "搜索范围：cestbon").absolute_position().y,
        12.
    );
    window.type_text("市");
    assert_eq!(
        window.ui.get_catalog_query_text(),
        "城市",
        "候选出现后文字仍应进入原输入框"
    );
    let events = window.events.borrow();
    assert_eq!(events.suggestions, ["城", "城市"]);
    assert!(
        events.submissions.is_empty(),
        "输入不能直接提交完整结果页面"
    );
    assert!(events.opened.is_empty());
    let current = window.ui.get_catalog_sections();
    assert_eq!(current.row_count(), committed.row_count());
    assert_eq!(
        current.row_data(0).unwrap().items.row_data(0).unwrap().id,
        "catalog:0"
    );
}

#[test]
fn search_toolbar_keeps_reference_inset_and_separates_controls_with_a_side_panel() {
    let window = SearchWindow::new();
    for (width, height, panel) in [
        (1340, 784, ""),
        (1246, 767, ""),
        (730, 510, ""),
        (730, 510, "lyrics"),
    ] {
        window.ui.set_panel_id(panel.into());
        window.surface.set_size(PhysicalSize::new(width, height));
        render(&window.ui);
        let field = ElementHandle::find_by_element_type_name(&window.ui, "CatalogSearchInput")
            .next()
            .unwrap();
        let scope = find(&window.ui, "搜索范围：cestbon");
        let library = find(&window.ui, "搜索范围：资料库");
        assert_eq!(field.absolute_position().y, 8.);
        assert_eq!(field.size().height, 36.);
        assert!(field.size().width >= 120.);
        if width >= 1246 && panel.is_empty() {
            assert_eq!(field.size().width, 440.);
            assert!(scope.size().width > library.size().width);
            assert!(
                (library.absolute_position().x
                    - scope.absolute_position().x
                    - scope.size().width
                    - 4.)
                    .abs()
                    < 0.5
            );
        }
        let right = width as f32 - if panel.is_empty() { 0. } else { 256. };
        assert!(library.absolute_position().x + library.size().width <= right - 8.);
        assert!(field.absolute_position().x + field.size().width <= right - 8.);
        if panel.is_empty() {
            assert_eq!(scope.absolute_position().y, 12.);
            assert!(
                field.absolute_position().x + field.size().width + 8.
                    <= scope.absolute_position().x
            );
        } else {
            assert!(
                scope.absolute_position().y
                    >= field.absolute_position().y + field.size().height + 4.
            );
        }
    }
}

#[test]
fn arrow_keys_and_return_open_the_selected_identity_once() {
    let window = SearchWindow::new();
    window.type_text("城");
    window.provide_suggestions(3);
    window.press(Key::DownArrow);
    window.assert_selected(0);
    window.press(Key::DownArrow);
    window.assert_selected(1);
    window.press(Key::UpArrow);
    window.assert_selected(0);
    window.press(Key::DownArrow);
    window.press(Key::Return);
    assert_eq!(
        window.events.borrow().opened,
        [("艺人".into(), "candidate:1".into())]
    );
    assert!(window.events.borrow().submissions.is_empty());
    assert!(!window.visible("打开建议：城市候选 2"));
}

#[test]
fn escape_dismisses_without_action_and_return_without_selection_submits() {
    let window = SearchWindow::new();
    window.type_text("城");
    window.provide_suggestions(3);
    window.press(Key::DownArrow);
    window.press(Key::Escape);
    assert!(!window.visible("打开建议：城市候选 1"));
    assert!(window.events.borrow().opened.is_empty());
    assert!(window.events.borrow().submissions.is_empty());
    assert_eq!(window.ui.get_catalog_query_text(), "城");
    window.type_text("市");
    assert_eq!(
        window.ui.get_catalog_query_text(),
        "城市",
        "Escape 不应移走输入焦点"
    );
    window.provide_suggestions(2);
    window.press(Key::Return);
    assert_eq!(window.events.borrow().submissions, ["城市"]);
    assert!(window.events.borrow().opened.is_empty());
    assert!(!window.visible("打开建议：城市候选 1"));
}

#[test]
fn pointer_selection_opens_one_candidate_and_closes_the_overlay() {
    let window = SearchWindow::new();
    window.type_text("城");
    window.provide_suggestions(3);
    click(&window.ui, "打开建议：城市候选 3");
    assert_eq!(
        window.events.borrow().opened,
        [("歌曲".into(), "candidate:2".into())]
    );
    assert!(window.events.borrow().submissions.is_empty());
    assert!(!window.visible("打开建议：城市候选 3"));
}

#[test]
fn scopes_render_distinct_groups_and_keep_library_facet_identity() {
    let window = SearchWindow::new();
    window.type_text("城市");
    window.press(Key::Escape);
    let catalog_artist = find(&window.ui, "查看艺人：城市来信 01");
    let catalog_album = find(&window.ui, "查看专辑：城市来信 01");
    assert!(catalog_artist.absolute_position().y < catalog_album.absolute_position().y);
    click(&window.ui, "搜索范围：资料库");
    assert_eq!(window.ui.get_search_scope(), 1);
    assert_eq!(window.events.borrow().library_queries, ["城市"]);
    assert!(!window.visible("查看艺人：城市来信 01"));
    let artist = find(&window.ui, "查看资料库艺人：城市乐团");
    let album = find(&window.ui, "查看资料库专辑：城市来信");
    let song = find(&window.ui, "选择资料库歌曲：城市清晨");
    assert!(artist.absolute_position().y < album.absolute_position().y);
    assert!(album.absolute_position().y < song.absolute_position().y);
    click(&window.ui, "查看资料库艺人：城市乐团");
    click(&window.ui, "查看资料库专辑：城市来信");
    assert_eq!(
        window.events.borrow().facets,
        [
            ("artist".into(), "artist:city".into()),
            ("album".into(), "album:letters".into()),
        ]
    );
    click(&window.ui, "搜索范围：cestbon");
    assert_eq!(window.ui.get_search_scope(), 0);
    assert_eq!(window.events.borrow().submissions, ["城市"]);
    assert!(!window.visible("查看资料库艺人：城市乐团"));
    assert!(window.visible("查看艺人：城市来信 01"));
}

#[test]
fn library_suggestion_return_dispatches_local_playback_only() {
    let window = SearchWindow::new();
    click(&window.ui, "搜索范围：资料库");
    window.type_text("城市");
    assert!(window.visible("打开建议：城市清晨"));
    window.press(Key::DownArrow);
    window.press(Key::Return);
    assert_eq!(window.events.borrow().library_plays, ["local:city:first"]);
    assert!(window.events.borrow().opened.is_empty());
    assert!(window.events.borrow().suggestions.is_empty());
    assert!(window.events.borrow().submissions.is_empty());
    assert!(!window.visible("打开建议：城市清晨"));
}

#[test]
fn clear_search_closes_candidates_and_allows_immediate_typing() {
    let window = SearchWindow::new();
    window.type_text("城市");
    window.provide_suggestions(3);
    click(&window.ui, "清除搜索");
    assert!(window.ui.get_catalog_query_text().is_empty());
    assert!(!window.visible("打开建议：城市候选 1"));
    assert_eq!(window.events.borrow().submissions, [""]);
    assert_eq!(
        window
            .events
            .borrow()
            .suggestions
            .last()
            .map(String::as_str),
        Some("")
    );
    window.type_text("夜");
    assert_eq!(
        window.ui.get_catalog_query_text(),
        "夜",
        "清除按钮应将焦点还给输入框"
    );
    assert_eq!(
        window
            .events
            .borrow()
            .suggestions
            .last()
            .map(String::as_str),
        Some("夜")
    );
}

#[test]
fn compact_suggestions_keep_the_last_keyboard_selection_inside_the_viewport() {
    let window = SearchWindow::new();
    window.surface.set_size(PhysicalSize::new(730, 510));
    render(&window.ui);
    click(&window.ui, "搜索 cestbon");
    window.type_text("城");
    window.provide_suggestions(8);
    for _ in 0..8 {
        window.press(Key::DownArrow);
    }
    window.assert_selected(7);
    let selected = find(&window.ui, "打开建议：城市候选 8");
    let viewport = ElementHandle::find_by_element_type_name(&window.ui, "SearchSuggestions")
        .find(|element| element.computed_opacity() > 0.)
        .expect("建议浮层应显示");
    let selected_top = selected.absolute_position().y;
    let selected_bottom = selected_top + selected.size().height;
    let viewport_top = viewport.absolute_position().y;
    let viewport_bottom = viewport_top + viewport.size().height;
    assert!(
        selected_top >= viewport_top && selected_bottom <= viewport_bottom + 0.5,
        "末条候选的命中框必须完整可见：候选 {selected_top}..{selected_bottom}，视口 {viewport_top}..{viewport_bottom}"
    );
    window.press(Key::Return);
    assert_eq!(
        window.events.borrow().opened,
        [("歌曲".into(), "candidate:7".into())]
    );
}
