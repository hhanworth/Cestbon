//! 搜索页面连接真实应用服务与可控目录 Provider 的离线回归验证。
use super::{click, find, fixture, key, render};
use crate::AppWindow;
use cestbon_application::{
    ApplicationRuntime, ApplicationService, ApplicationSnapshot, CatalogRuntime,
    CatalogSearchState, CatalogService, LocalCommand, SortOrder,
};
use cestbon_domain::{
    BrowseFuture, BrowseTarget, CatalogFailure, CatalogKind, CatalogProvider, CatalogSearchFuture,
    SearchHit, ThumbnailFuture, Track, TrackId,
};
use slint::{ComponentHandle, Model, platform::Key, platform::WindowEvent};
use std::{sync::Arc, time::Duration};
use tokio::{runtime::Builder, runtime::Runtime, sync::mpsc, sync::oneshot};

type SearchReply = oneshot::Sender<Result<Vec<SearchHit>, CatalogFailure>>;
struct SearchProvider(mpsc::Sender<(String, SearchReply)>);

fn runtime() -> Runtime {
    Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

impl CatalogProvider for SearchProvider {
    fn search(&self, query: String, _: u32) -> CatalogSearchFuture<'_> {
        Box::pin(async move {
            let (answer, response) = oneshot::channel();
            self.0.send((query, answer)).await.unwrap();
            response.await.unwrap()
        })
    }

    fn browse(&self, _: BrowseTarget, _: u32) -> BrowseFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }

    fn thumbnail(&self, _: String) -> ThumbnailFuture<'_> {
        Box::pin(async { Err(CatalogFailure::Unavailable) })
    }
}

fn track(id: &str, title: &str, artist: &str, album: &str) -> Track {
    Track::new(TrackId::new(id).unwrap(), title)
        .unwrap()
        .with_metadata(Some(artist.into()), Some(album.into()), None)
}

fn hit(id: &str) -> SearchHit {
    SearchHit {
        kind: CatalogKind::Song,
        external_id: id.into(),
        track: Some(track(&format!("apple-music:song:{id}"), id, "南方", "南册")),
        title: id.into(),
        subtitle: "南方".into(),
        top: true,
        share_url: None,
        artwork_url: None,
        artwork: None,
    }
}

fn type_text(ui: &AppWindow, text: &str) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    render(ui);
}

fn press(ui: &AppWindow, value: Key) {
    key(ui, value, true);
    key(ui, value, false);
    render(ui);
}

fn focus_library_input(ui: &AppWindow) {
    let input = i_slint_backend_testing::ElementHandle::find_by_element_type_name(ui, "TextInput")
        .find(|element| element.accessible_label().as_deref() == Some("搜索资料库"))
        .expect("资料库搜索输入框");
    input.mock_single_click(slint::platform::PointerEventButton::Left);
    render(ui);
}

#[track_caller]
fn wait_ui(ui: &AppWindow, ready: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        render(ui);
        if ready() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "搜索模型未按服务状态更新：query={} scope={} rows={:?} page={}",
            ui.get_catalog_query_text(),
            ui.get_search_scope(),
            rows(ui),
            ui.get_page_id()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn rows(ui: &AppWindow) -> Vec<String> {
    ui.get_library_search_rows()
        .iter()
        .map(|row| row.id.to_string())
        .collect()
}

fn dispatch(runtime: &Runtime, service: &ApplicationService, command: LocalCommand) {
    runtime.block_on(service.dispatch(command)).unwrap();
}

fn request(
    runtime: &Runtime,
    requests: &mut mpsc::Receiver<(String, SearchReply)>,
) -> (String, SearchReply) {
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), requests.recv())
            .await
            .unwrap()
            .unwrap()
    })
}

fn wait_catalog(
    runtime: &Runtime,
    service: &CatalogService,
    query: &str,
    state: CatalogSearchState,
) {
    runtime.block_on(async {
        let mut updates = service.subscribe();
        tokio::time::timeout(
            Duration::from_secs(3),
            updates.wait_for(|s| s.query == query && s.state == state),
        )
        .await
        .unwrap()
        .unwrap();
    });
}

#[test]
fn library_search_crosses_pages_without_inheriting_or_replacing_song_filters() {
    let (ui, _, _) = fixture();
    let runtime = runtime();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let service = application.service();
    let north = track("local:north-morning", "北方清晨", "北方", "北册");
    let south = track(
        "apple-music:library:south-night",
        "南方夜色",
        "南方",
        "南册",
    );
    dispatch(
        &runtime,
        &service,
        LocalCommand::Library {
            tracks: vec![
                north.clone(),
                track("local:north-night", "北方夜色", "北方", "北册"),
            ],
            issues: 0,
        },
    );
    dispatch(
        &runtime,
        &service,
        LocalCommand::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![south.clone()],
        },
    );
    let catalog = CatalogRuntime::spawn(runtime.handle(), None);
    let _player_timer = crate::player_ui::wire(&ui, service.clone());
    let _catalog_timer = crate::catalog_ui::wire(&ui, catalog.service(), service.clone());
    crate::wire_navigation(&ui, catalog.service());
    ui.invoke_navigate("library".into());
    ui.set_artist_index(1);
    ui.invoke_select_artist(false, "北方".into());
    ui.set_album_index(1);
    ui.invoke_select_album(false, "北册".into());
    click(&ui, "在歌曲中查找");
    type_text(&ui, "清晨");
    dispatch(&runtime, &service, LocalCommand::Sort(SortOrder::Title));
    wait_ui(&ui, || ui.get_library_rows().row_count() == 1);
    let before = service.current_snapshot();
    assert_eq!(&*before.tracks, std::slice::from_ref(&north));

    ui.invoke_navigate("apple".into());
    click(&ui, "搜索范围：资料库");
    focus_library_input(&ui);
    type_text(&ui, "南方");
    assert_eq!(ui.get_catalog_query_text(), "南方");
    wait_ui(&ui, || rows(&ui) == [south.id().as_str()]);
    find(&ui, "打开建议：南方夜色");
    press(&ui, Key::Escape);
    find(&ui, "选择资料库歌曲：南方夜色");
    let after = service.current_snapshot();
    assert_eq!(after.tracks, before.tracks, "搜索不得写入歌曲页过滤");
    assert_eq!(after.queue, before.queue, "搜索不得改写播放队列");
    assert_eq!(ui.get_local_query(), "清晨");
    assert_eq!(ui.get_artist_index(), 1);
    assert_eq!(ui.get_album_index(), 1);

    ui.invoke_navigate("library".into());
    render(&ui);
    assert_eq!(
        ui.get_library_rows().row_data(0).unwrap().id,
        north.id().as_str()
    );
    click(&ui, "在歌曲中查找");
    type_text(&ui, "曲");
    dispatch(&runtime, &service, LocalCommand::Sort(SortOrder::Title));
    wait_ui(&ui, || ui.get_library_rows().row_count() == 0);
    ui.invoke_navigate("apple".into());
    render(&ui);
    assert_eq!(ui.get_catalog_query_text(), "南方");
    assert_eq!(rows(&ui), [south.id().as_str()]);
    find(&ui, "选择资料库歌曲：南方夜色");
    ui.hide().unwrap();
    runtime.block_on(catalog.shutdown()).unwrap();
    runtime.block_on(application.shutdown()).unwrap();
}

#[test]
fn library_search_refreshes_from_source_updates_without_retyping() {
    let (ui, _, _) = fixture();
    let runtime = runtime();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let service = application.service();
    let catalog = CatalogRuntime::spawn(runtime.handle(), None);
    let _timer = crate::catalog_ui::wire(&ui, catalog.service(), service.clone());
    ui.set_page_id("apple".into());
    click(&ui, "搜索范围：资料库");
    focus_library_input(&ui);
    type_text(&ui, "南方");
    assert_eq!(ui.get_catalog_query_text(), "南方");
    assert!(rows(&ui).is_empty());
    let song = track("apple-music:library:south", "南方来信", "南方", "南册");
    dispatch(
        &runtime,
        &service,
        LocalCommand::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: vec![song.clone()],
        },
    );
    wait_ui(&ui, || rows(&ui) == [song.id().as_str()]);
    find(&ui, "打开建议：南方来信");
    dispatch(
        &runtime,
        &service,
        LocalCommand::ProviderLibrary {
            prefix: "apple-music:".into(),
            tracks: Vec::new(),
        },
    );
    wait_ui(&ui, || rows(&ui).is_empty());
    assert_eq!(ui.get_catalog_query_text(), "南方");
    ui.hide().unwrap();
    runtime.block_on(catalog.shutdown()).unwrap();
    runtime.block_on(application.shutdown()).unwrap();
}

#[test]
fn typing_after_submission_cancels_page_loading_and_preserves_completed_results() {
    let (ui, _, _) = fixture();
    let runtime = runtime();
    let application = ApplicationRuntime::spawn(runtime.handle(), ApplicationSnapshot::default());
    let (send, mut requests) = mpsc::channel(8);
    let catalog = CatalogRuntime::spawn(runtime.handle(), Some(Arc::new(SearchProvider(send))));
    let service = catalog.service();
    let _timer = crate::catalog_ui::wire(&ui, service.clone(), application.service());
    ui.set_page_id("apple".into());
    click(&ui, "搜索 cestbon");
    type_text(&ui, "南");
    let (query, suggestion) = request(&runtime, &mut requests);
    assert_eq!(query, "南");
    press(&ui, Key::Return);
    let (query, cancelled) = request(&runtime, &mut requests);
    assert_eq!(query, "南");
    assert!(suggestion.is_closed());
    assert_eq!(service.snapshot().state, CatalogSearchState::Loading);
    assert_eq!(ui.get_catalog_status(), "正在搜索…");

    type_text(&ui, "方");
    assert!(
        ui.get_catalog_status().is_empty(),
        "替换请求必须结束提交页的等待状态"
    );
    assert!(!ui.get_catalog_failed());
    let (query, answer) = request(&runtime, &mut requests);
    assert_eq!(query, "南方");
    assert!(cancelled.is_closed(), "真实目录服务必须取消原请求");
    answer.send(Ok(vec![hit("南方结果")])).unwrap();
    wait_catalog(&runtime, &service, "南方", CatalogSearchState::Ready);
    wait_ui(&ui, || ui.get_catalog_suggestions().row_count() == 1);
    assert_eq!(
        ui.get_catalog_suggestions().row_data(0).unwrap().id,
        "南方结果"
    );
    assert!(ui.get_catalog_status().is_empty());
    assert_eq!(ui.get_catalog_sections().row_count(), 0);
    find(&ui, "打开建议：南方结果");

    press(&ui, Key::Return);
    let (query, answer) = request(&runtime, &mut requests);
    assert_eq!(query, "南方");
    answer.send(Ok(vec![hit("南方结果")])).unwrap();
    wait_catalog(&runtime, &service, "南方", CatalogSearchState::Ready);
    // Loading 也可能带有缓存的候选结果，等提交页呈现 Ready 后再继续输入。
    wait_ui(&ui, || {
        ui.get_catalog_sections().row_count() == 1 && ui.get_catalog_status().is_empty()
    });
    let completed_status = ui.get_catalog_status();
    type_text(&ui, "夜");
    let (query, answer) = request(&runtime, &mut requests);
    assert_eq!(query, "南方夜");
    answer.send(Err(CatalogFailure::Unavailable)).unwrap();
    wait_catalog(
        &runtime,
        &service,
        "南方夜",
        CatalogSearchState::Failed(CatalogFailure::Unavailable),
    );
    wait_ui(&ui, || ui.get_catalog_suggestion_status() != "正在搜索…");
    assert_eq!(ui.get_catalog_status(), completed_status);
    assert!(!ui.get_catalog_failed(), "候选失败不能覆盖已提交结果的状态");
    assert_eq!(
        ui.get_catalog_sections()
            .row_data(0)
            .unwrap()
            .items
            .row_data(0)
            .unwrap()
            .id,
        "南方结果"
    );
    assert!(!ui.get_catalog_suggestion_status().is_empty());
    assert_eq!(ui.get_catalog_suggestions().row_count(), 0);
    ui.hide().unwrap();
    runtime.block_on(catalog.shutdown()).unwrap();
    runtime.block_on(application.shutdown()).unwrap();
}
