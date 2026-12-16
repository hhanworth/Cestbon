//! 最近搜索通过真实 Application/SQLite 与隔离 Slint 输入验证。
use super::{activate, click, find, fixture, key, render};
use crate::AppWindow;
use cestbon_application::{ApplicationRuntime, ApplicationService, CatalogRuntime, LocalCommand};
use cestbon_domain::{RecentSearch, SearchScope, Track, TrackId};
use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, Model, PhysicalSize,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

fn database_path() -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "cestbon-search-ui-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn wait_ui(ui: &AppWindow, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        render(ui);
        if ready() {
            return;
        }
        assert!(Instant::now() < deadline, "最近搜索快照未更新");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn press(ui: &AppWindow, value: Key) {
    key(ui, value, true);
    key(ui, value, false);
}

fn type_query(ui: &AppWindow, text: &str) {
    let label = if ui.get_search_scope() == 1 {
        "搜索资料库"
    } else {
        "搜索 cestbon"
    };
    ElementHandle::find_by_element_type_name(ui, "TextInput")
        .find(|element| element.accessible_label().as_deref() == Some(label))
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    for character in text.chars() {
        let text = character.to_string();
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: text.clone().into(),
        });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    }
    render(ui);
}

fn entries(service: &ApplicationService) -> Vec<RecentSearch> {
    service.current_snapshot().recent_searches.to_vec()
}

#[test]
fn twenty_recent_searches_scroll_within_compact_page_and_last_term_submits_once() {
    let (ui, surface, _) = fixture();
    ui.set_page_id("apple".into());
    ui.set_recent_search_queries(super::model(
        (1..=20)
            .map(|index| format!("历史关键词 {index:02}").into())
            .collect(),
    ));
    surface.set_size(PhysicalSize::new(730, 510));
    let submitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = submitted.clone();
    ui.on_search_catalog(move |query| sink.borrow_mut().push(query.to_string()));
    let remembered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = remembered.clone();
    ui.on_remember_search(move |query, scope| sink.borrow_mut().push((query.to_string(), scope)));
    render(&ui);
    assert_eq!(ui.window().take_snapshot().unwrap().width(), 730);
    assert_eq!(ui.window().take_snapshot().unwrap().height(), 510);
    let viewport = ElementHandle::find_by_element_type_name(&ui, "RecentSearches")
        .next()
        .unwrap();
    let top = viewport.absolute_position().y;
    let bottom = top + viewport.size().height;
    assert!(top >= 0. && bottom <= 510., "最近搜索视口必须保持在页面内");
    let first = find(&ui, "最近搜索：历史关键词 01");
    let first_y = first.absolute_position().y;
    assert_eq!(first.size().height, 70., "历史卡片不应被压缩以塞进视口");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "最近搜索：历史关键词 20")
            .next()
            .is_none(),
        "末条应在滚动前处于视口外"
    );
    let position = LogicalPosition::new(
        viewport.absolute_position().x + viewport.size().width / 2.,
        top + viewport.size().height / 2.,
    );
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -2000.,
    });
    render(&ui);
    assert!(first.absolute_position().y < first_y, "滚轮应移动历史内容");
    let last = find(&ui, "最近搜索：历史关键词 20");
    assert_eq!(last.size().height, 70., "滚动后末条应保持完整卡片高度");
    let last_y = last.absolute_position().y;
    assert!(
        last_y >= top && last_y + last.size().height <= bottom,
        "末条完整命中框必须可滚动到视口内：{last_y}，视口 {top}..{bottom}"
    );
    assert!(
        last_y + last.size().height <= 510. - 74.,
        "末条应位于悬浮播放器上方"
    );
    assert!(last.absolute_position().x + last.size().width <= 730.);
    last.mock_single_click(PointerEventButton::Left);
    render(&ui);
    assert_eq!(ui.get_catalog_query_text(), "历史关键词 20");
    assert_eq!(submitted.borrow().as_slice(), ["历史关键词 20"]);
    assert_eq!(
        remembered.borrow().as_slice(),
        [("历史关键词 20".to_owned(), 0)]
    );
    ui.hide().unwrap();
}

#[test]
fn search_history_records_only_explicit_submissions_and_scopes_empty_page_actions() {
    let (ui, _, _) = fixture();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let path = database_path();
    let application =
        ApplicationRuntime::with_database(runtime.handle(), Default::default(), Some(path.clone()));
    let service = application.service();
    let catalog = CatalogRuntime::spawn(runtime.handle(), None);
    let timer = crate::catalog_ui::wire(&ui, catalog.service(), service.clone());
    ui.set_page_id("apple".into());
    wait_ui(&ui, || service.current_snapshot().storage_available);
    type_query(&ui, "Enya");
    click(&ui, "搜索范围：资料库");
    runtime
        .block_on(service.dispatch(LocalCommand::Library {
            tracks: vec![Track::new(TrackId::new("local:enya").unwrap(), "Enya song").unwrap()],
            issues: 0,
        }))
        .unwrap();
    wait_ui(&ui, || ui.get_library_search_rows().row_count() == 1);
    let queue_before_search = service.current_snapshot().queue;
    assert!(
        entries(&service).is_empty(),
        "打字、切换范围和来源刷新不能记录历史"
    );
    press(&ui, Key::Return);
    wait_ui(&ui, || entries(&service).len() == 1);
    assert_eq!(
        entries(&service),
        [RecentSearch::new(SearchScope::Library, "Enya").unwrap()]
    );
    click(&ui, "搜索范围：cestbon");
    // 应用命令回执排在所有已派发的历史命令之后。
    runtime
        .block_on(service.dispatch(LocalCommand::ReducedMotion(true)))
        .unwrap();
    assert_eq!(entries(&service).len(), 1);
    press(&ui, Key::Return);
    wait_ui(&ui, || entries(&service).len() == 2);
    assert_eq!(
        entries(&service)[0],
        RecentSearch::new(SearchScope::Catalog, "Enya").unwrap()
    );
    activate(&ui, "清除搜索");
    wait_ui(&ui, || ui.get_recent_search_queries().row_count() == 1);
    assert!(find(&ui, "最近搜索：Enya").computed_opacity() > 0.);
    activate(&ui, "最近搜索：Enya");
    assert_eq!(ui.get_catalog_query_text(), "Enya");
    wait_ui(&ui, || catalog.service().snapshot().query == "Enya");
    assert_eq!(entries(&service).len(), 2);
    activate(&ui, "清除搜索");
    activate(&ui, "清空最近搜索");
    wait_ui(&ui, || {
        entries(&service).len() == 1 && ui.get_recent_search_queries().row_count() == 0
    });
    assert_eq!(entries(&service)[0].scope(), SearchScope::Library);
    click(&ui, "搜索范围：资料库");
    wait_ui(&ui, || ui.get_recent_search_queries().row_count() == 1);
    activate(&ui, "最近搜索：Enya");
    assert_eq!(ui.get_catalog_query_text(), "Enya");
    assert_eq!(ui.get_library_search_rows().row_count(), 1);
    assert_eq!(service.current_snapshot().queue, queue_before_search);
    activate(&ui, "清除搜索");
    press(&ui, Key::Return);
    runtime
        .block_on(service.dispatch(LocalCommand::ReducedMotion(true)))
        .unwrap();
    assert_eq!(entries(&service).len(), 1, "空词提交不能写入历史");
    timer.stop();
    runtime.block_on(application.shutdown()).unwrap();

    let application =
        ApplicationRuntime::with_database(runtime.handle(), Default::default(), Some(path.clone()));
    let service = application.service();
    let timer = crate::catalog_ui::wire(&ui, catalog.service(), service.clone());
    wait_ui(&ui, || {
        service.current_snapshot().storage_available
            && ui.get_recent_search_queries().row_count() == 1
    });
    assert_eq!(ui.get_recent_search_queries().row_data(0).unwrap(), "Enya");
    activate(&ui, "清空最近搜索");
    wait_ui(&ui, || {
        entries(&service).is_empty() && ui.get_recent_search_queries().row_count() == 0
    });
    timer.stop();
    ui.hide().unwrap();
    runtime.block_on(application.shutdown()).unwrap();
    runtime.block_on(catalog.shutdown()).unwrap();
    let db = cestbon_persistence::Database::open_existing(&path).unwrap();
    assert!(db.recent_searches().unwrap().is_empty());
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn search_history_write_failure_stays_visible_while_library_search_works_and_retry_recovers() {
    let (ui, _, _) = fixture();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let path = database_path();
    let application =
        ApplicationRuntime::with_database(runtime.handle(), Default::default(), Some(path.clone()));
    let service = application.service();
    let catalog = CatalogRuntime::spawn(runtime.handle(), None);
    let timer = crate::catalog_ui::wire(&ui, catalog.service(), service.clone());
    ui.set_page_id("apple".into());
    wait_ui(&ui, || service.current_snapshot().storage_available);
    runtime
        .block_on(service.dispatch(LocalCommand::Library {
            tracks: vec![Track::new(TrackId::new("local:enya").unwrap(), "Enya song").unwrap()],
            issues: 0,
        }))
        .unwrap();
    click(&ui, "搜索范围：资料库");
    type_query(&ui, "Enya");
    press(&ui, Key::Return);
    wait_ui(&ui, || entries(&service).len() == 1);
    activate(&ui, "清除搜索");
    wait_ui(&ui, || ui.get_recent_search_queries().row_count() == 1);

    let journal = path.with_extension("sqlite-journal");
    std::fs::create_dir(&journal).unwrap();
    activate(&ui, "清空最近搜索");
    wait_ui(&ui, || !ui.get_search_history_error().is_empty());
    let error = ui.get_search_history_error();
    assert!(error.contains("无法保存最近搜索"));
    assert!(find(&ui, &error).computed_opacity() > 0.);
    assert_eq!(ui.get_recent_search_queries().row_data(0).unwrap(), "Enya");
    type_query(&ui, "Enya");
    wait_ui(&ui, || ui.get_library_search_rows().row_count() == 1);
    press(&ui, Key::Escape);
    assert_eq!(ui.get_search_history_error(), error);
    assert!(find(&ui, &error).computed_opacity() > 0.);
    assert_eq!(entries(&service).len(), 1);

    std::fs::remove_dir(journal).unwrap();
    activate(&ui, "清除搜索");
    activate(&ui, "清空最近搜索");
    wait_ui(&ui, || {
        ui.get_recent_search_queries().row_count() == 0 && ui.get_search_history_error().is_empty()
    });
    assert!(entries(&service).is_empty());
    assert!(
        ElementHandle::find_by_accessible_label(&ui, &error)
            .next()
            .is_none()
    );
    timer.stop();
    ui.hide().unwrap();
    runtime.block_on(application.shutdown()).unwrap();
    runtime.block_on(catalog.shutdown()).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn selecting_a_suggestion_does_not_record_a_submitted_keyword() {
    let (ui, _, _) = fixture();
    ui.set_page_id("apple".into());
    let remembered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = remembered.clone();
    ui.on_remember_search(move |query, scope| sink.borrow_mut().push((query.to_string(), scope)));
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = opened.clone();
    ui.on_browse_open(move |kind, id| sink.borrow_mut().push((kind.to_string(), id.to_string())));
    type_query(&ui, "Enya");
    ui.set_catalog_suggestions(super::model(vec![crate::CatalogRow {
        id: "artist:enya".into(),
        title: "Enya".into(),
        kind: "艺人".into(),
        ..Default::default()
    }]));
    render(&ui);
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    assert_eq!(
        opened.borrow().as_slice(),
        [("艺人".to_owned(), "artist:enya".to_owned())]
    );
    assert!(remembered.borrow().is_empty());
    press(&ui, Key::Return);
    assert_eq!(remembered.borrow().as_slice(), [("Enya".to_owned(), 0)]);
    ui.hide().unwrap();
}
