//! 切页保留搜索输入与窗口外查询状态。
use super::*;
use slint::Model;

#[test]
fn navigation_preserves_search_and_library_titles() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let runtime = Builder::new_multi_thread().enable_all().build().unwrap();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let catalog = CatalogRuntime::spawn(runtime.handle(), None);
    let service = catalog.service();
    service.try_search("花海".into()).unwrap();
    runtime.block_on(async {
        let mut state = service.subscribe();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state.wait_for(|snapshot| snapshot.query == "花海"),
        )
        .await
        .unwrap()
        .unwrap();
    });
    wire_navigation(&ui, service.clone());
    ui.set_page_id("apple".into());
    ui.set_catalog_query_text("花海".into());
    ui.set_table_selected_ids(slint::ModelRc::new(slint::VecModel::from(vec![
        "local:上一页".into(),
    ])));
    for (page, title) in [
        ("local-albums", "专辑"),
        ("local-artists", "艺人"),
        ("saved", "所有播放列表"),
        ("recent-added", "最近添加"),
        ("apple", "搜索"),
    ] {
        ui.invoke_navigate(page.into());
        assert_eq!(ui.get_page_title(), title);
        assert_eq!(ui.get_table_selected_ids().row_count(), 0);
        assert!(ui.get_selected_track_id().is_empty());
        assert_eq!(ui.get_catalog_query_text(), "花海");
    }
    runtime.block_on(async {
        tokio::task::yield_now().await;
    });
    assert_eq!(service.snapshot().query, "花海");
    ui.invoke_navigate("library".into());
    ui.set_library_scroll_y(-352.);
    ui.set_table_selected_ids(slint::ModelRc::new(slint::VecModel::from(vec![
        "local:夜行笔记".into(),
    ])));
    ui.invoke_navigate("now".into());
    assert_eq!(ui.get_now_return_page(), "library");
    ui.invoke_navigate(ui.get_now_return_page());
    assert_eq!(ui.get_library_scroll_y(), -352.);
    assert_eq!(ui.get_selected_track_id(), "local:夜行笔记");
    ui.invoke_navigate("home".into());
    assert_eq!(ui.get_library_scroll_y(), 0.);
    assert!(ui.get_selected_track_id().is_empty());
    runtime.block_on(catalog.shutdown()).unwrap();
    runtime.block_on(application.shutdown()).unwrap();
}
