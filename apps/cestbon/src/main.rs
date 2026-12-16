mod account_ui;
mod catalog_ui;
mod desktop;
mod glass_gpu;
mod interaction_ui;
mod library_ui;
mod local_import_ui;
mod local_io;
mod motion_artwork;
mod output_ui;
mod player_ui;
mod shell_ui;
mod update;
mod update_ui;
mod view_state;

use std::error::Error;
use std::sync::Arc;

use ashpd::desktop::file_chooser::SelectedFiles;
use cestbon_application::{
    ApplicationRuntime, ApplicationService, ApplicationSnapshot, CatalogRuntime, LocalCommand,
};
use cestbon_config::AppConfig;
use slint::ComponentHandle;
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

slint::include_modules!();
include!(concat!(env!("OUT_DIR"), "/apple_runtime.rs"));

fn main() -> Result<(), Box<dyn Error>> {
    init_logging();

    let args: Vec<_> = std::env::args().skip(1).collect();
    let paths = local_io::parse_paths(&args)?;
    let runtime = Builder::new_multi_thread().enable_all().build()?;
    let (files, file_requests) = local_io::FileOpener::channel();
    let instance = match runtime.block_on(desktop::open_instance(files.clone(), &paths, None))? {
        desktop::Instance::Primary(connection) => connection,
        desktop::Instance::Forwarded => return Ok(()),
    };
    let config = AppConfig::load_default()?;
    let saved_view = config.library_view.clone();
    let database = AppConfig::default_database_path();
    info!("configuration loaded");

    let initial_snapshot = ApplicationSnapshot {
        reduced_motion: config.reduced_motion,
        streaming_quality: config.streaming_quality,
        output: cestbon_application::OutputSnapshot {
            preferred: config.output_device.clone(),
            ..Default::default()
        },
        ..ApplicationSnapshot::default()
    };
    let storefront = config.apple_storefront.as_deref().unwrap_or("cn");
    let account_directory = AppConfig::default_state_directory().map(|p| p.join("apple-account"));
    let native_bundle = AppConfig::default_cache_directory().and_then(|cache| {
        cestbon_bridge::native::RuntimeBundle::new(cache, BUNDLE_REVISION, BUNDLE_FILES)
    });
    let account = cestbon_bridge::account::AccountRuntime::spawn(
        runtime.handle(),
        native_bundle.filter(|_| account_directory.is_some()),
        account_directory,
    );
    let provider = create_catalog_provider(storefront);
    let playback = Arc::new(
        cestbon_bridge::playback::NativePlayback::new(account.service(), storefront)?
            .with_recordings(runtime.handle(), provider.clone()),
    );
    let application = ApplicationRuntime::with_playback_provider(
        runtime.handle(),
        initial_snapshot,
        database.clone(),
        Some(playback),
    );
    let service = application.service();
    let library_storefront = storefront.to_owned();
    let catalog = CatalogRuntime::spawn(runtime.handle(), provider);
    let ui = AppWindow::new()?;
    if let Some(path) = &config.library_path {
        ui.set_library_path(path.to_string_lossy().as_ref().into());
    }
    ui.set_local_library_restored(database.is_none());
    ui.set_light_theme(config.light_theme);
    ui.set_reduced_transparency(config.reduced_transparency);
    ui.set_glass_supported(
        !std::env::var("SLINT_BACKEND")
            .unwrap_or_default()
            .contains("software"),
    );
    glass_gpu::install(&ui);
    ui.set_show_translations(!config.hide_translations);
    let maintenance = catalog.service();
    let cache_ui = ui.as_weak();
    let io_handle = runtime.handle().clone();
    ui.on_clear_catalog_cache(move || {
        let maintenance = maintenance.clone();
        let weak = cache_ui.clone();
        io_handle.spawn(async move {
            let note = match maintenance.clear_cache().await {
                Ok(()) => "已清除目录缓存，本地音乐和账号未改变。".to_owned(),
                Err(e) => format!("未能清除目录缓存：{e}"),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| ui.set_cache_status(note.into()));
        });
    });
    let _catalog_timer = catalog_ui::wire(&ui, catalog.service(), service.clone());
    let _motion_artwork =
        motion_artwork::wire(&ui, catalog.service(), service.clone(), runtime.handle());
    ui.set_reduced_motion(config.reduced_motion);

    wire_navigation(&ui, catalog.service());
    wire_quit(&ui);
    interaction_ui::wire(&ui, &service);
    shell_ui::wire(&ui);
    update_ui::wire(&ui, runtime.handle());
    let _player_timer = player_ui::wire(&ui, service.clone());
    let local_io = local_io::LocalIo::start(
        runtime.handle(),
        config,
        service.clone(),
        ui.as_weak(),
        database,
        file_requests,
    );
    wire_library_chooser(runtime.handle(), &ui, service.clone(), files.clone());
    local_io.wire_preferences(&ui);
    local_import_ui::wire(&ui, runtime.handle(), &local_io);
    let _account_timer = account_ui::wire(
        &ui,
        library_storefront,
        account.service(),
        catalog.service(),
        service.clone(),
        runtime.handle().clone(),
    )?;
    let _library_ui = library_ui::wire(
        &ui,
        account.service(),
        service.clone(),
        catalog.service(),
        runtime.handle(),
    );
    view_state::restore(&ui, saved_view);
    output_ui::wire(&ui, service.clone(), local_io.settings.clone());
    let (mpris_shutdown, mpris_shutdown_signal) = oneshot::channel();
    let desktop = runtime.spawn(desktop::run(
        service.clone(),
        files,
        mpris_shutdown_signal,
        None,
    ));
    let _feed_timer = catalog_ui::wire_feeds(&ui, &catalog.service(), &service, runtime.handle());
    let ui_result = ui.run();
    let view = view_state::capture(&ui);
    if let Err(error) = runtime.block_on(
        local_io
            .settings
            .send(local_io::Preference::LibraryView(view)),
    ) {
        warn!(%error, "无法保存界面恢复状态");
    }
    drop(instance);
    let _ = mpris_shutdown.send(());
    runtime.block_on(desktop)?;
    let catalog_shutdown = runtime.block_on(catalog.shutdown());
    let io_result = runtime.block_on(local_io.shutdown());
    let shutdown_result = runtime.block_on(application.shutdown());
    let account_shutdown = runtime.block_on(account.shutdown());
    io_result?;
    shutdown_result?;
    account_shutdown?;
    catalog_shutdown?;
    if let Err(error) = ui_result {
        return recover_renderer(&args, error);
    }
    Ok(())
}

fn recover_renderer(args: &[String], error: slint::PlatformError) -> Result<(), Box<dyn Error>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let backend = std::env::var("SLINT_BACKEND").unwrap_or_default();
        let reason = error.to_string();
        if matches!(backend.as_str(), "" | "winit")
            && (reason.contains("OpenGL") || reason.contains("FemtoVG Renderer"))
        {
            // Slint 的平台实例只能初始化一次。重新执行当前程序可选择软件渲染。
            warn!(%reason, "图形渲染初始化失败，切换到软件渲染");
            let failure = std::process::Command::new(std::env::current_exe()?)
                .args(args)
                .env("SLINT_BACKEND", "winit-software")
                .exec();
            return Err(failure.into());
        }
    }
    let _ = args;
    Err(error.into())
}

fn create_catalog_provider(storefront: &str) -> Option<Arc<dyn cestbon_domain::CatalogProvider>> {
    match cestbon_bridge::NativeBridge::new(storefront) {
        Ok(bridge) => Some(Arc::new(bridge)),
        Err(error) => {
            warn!(%error, "Apple catalog client could not be configured");
            None
        }
    }
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}

fn wire_navigation(ui: &AppWindow, catalog: cestbon_application::CatalogService) {
    let weak_ui = ui.as_weak();
    // 专辑网格、艺人正文和艺人名单共用窗口的滚动属性。进入详情前保留父页的两个视口。
    let index_scroll = std::cell::Cell::new((0., 0.));
    ui.on_navigate(move |page| {
        let title = match page.as_str() {
            "home" => "主页",
            "discover" => "新发现",
            "queue" => "待播清单",
            "local-albums" => "专辑",
            "local-artists" => "艺人",
            "local-detail" => "收藏详情",
            "lists" => "播放列表",
            "saved" => "所有播放列表",
            "recent-added" => "最近添加",
            "recent" => "最近播放",
            "settings" => "设置",
            "now" => "正在播放",
            "apple" => "搜索",
            "catalog-detail" => "目录详情",
            "online-category" => "类别浏览",
            "radio" => "广播",
            _ => "歌曲",
        };
        if let Some(ui) = weak_ui.upgrade() {
            ui.set_navigation_revision(ui.get_navigation_revision().wrapping_add(1));
            if page == "settings" {
                ui.set_settings_open(true);
                return;
            }
            let previous = if ui.get_page_id() == "now" {
                ui.get_now_return_page()
            } else {
                ui.get_page_id()
            };
            let changing_page = page != "now" && previous != page;
            if changing_page
                && previous == "catalog-detail"
                && let Err(e) = catalog.collections.clear()
            {
                ui.set_action_error(e.to_string().into());
            }
            if page == "now" && ui.get_page_id() != "now" {
                ui.set_now_return_page(ui.get_page_id());
            }
            if page != "now" {
                ui.set_miniplayer_mode(false);
            }
            if changing_page {
                let details = matches!(page.as_str(), "local-detail" | "catalog-detail");
                if details
                    && matches!(
                        previous.as_str(),
                        "local-albums" | "local-artists" | "recent-added"
                    )
                {
                    ui.set_index_return_page(previous);
                    index_scroll.set((
                        ui.get_library_scroll_y(),
                        ui.get_library_secondary_scroll_y(),
                    ));
                }
                let (primary, secondary) = if page == ui.get_index_return_page() {
                    index_scroll.get()
                } else {
                    (0., 0.)
                };
                if !details {
                    ui.set_index_return_page(Default::default());
                }
                ui.set_library_scroll_y(primary);
                ui.set_library_secondary_scroll_y(secondary);
                ui.set_table_selected_ids(slint::ModelRc::default());
            }
            ui.set_page_title(title.into());
            ui.set_page_id(page.clone());
        }
    });
}

fn wire_quit(ui: &AppWindow) {
    let weak = ui.as_weak();
    let installing = move || {
        weak.upgrade()
            .is_some_and(|ui| ui.global::<SoftwareUpdate>().get_phase() == UpdatePhase::Installing)
    };
    let busy = installing.clone();
    ui.window().on_close_requested(move || {
        if busy() {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
    ui.on_quit(move || {
        if installing() {
            return;
        }
        if let Err(error) = slint::quit_event_loop() {
            error!(%error, "could not stop the UI event loop");
        }
    });
}

fn wire_library_chooser(
    handle: &tokio::runtime::Handle,
    ui: &AppWindow,
    service: ApplicationService,
    files: local_io::FileOpener,
) {
    let handle = handle.clone();
    let lyric_handle = handle.clone();
    let lyric_service = service.clone();
    let weak = ui.as_weak();
    ui.on_choose_lyrics(move || {
        let Some(current) = lyric_service.current_snapshot().current else {
            return;
        };
        let service = lyric_service.clone();
        let weak = weak.clone();
        lyric_handle.spawn(async move {
            match choose_portal_path(false, "选择 LRC、TTML 或 TXT 歌词").await {
                Ok(Some(path)) => {
                    if let Err(e) = service
                        .dispatch(LocalCommand::ChooseLyrics(
                            current.track.id().clone(),
                            Some(path),
                        ))
                        .await
                    {
                        publish_ui_error(&weak, e.to_string());
                    }
                }
                Ok(None) => (),
                Err(e) => publish_ui_error(&weak, e.to_string()),
            }
        });
    });
    let lyric_service = service.clone();
    let weak = ui.as_weak();
    ui.on_clear_lyrics(move || {
        if let Some(current) = lyric_service.current_snapshot().current
            && let Err(error) = lyric_service
                .try_dispatch(LocalCommand::ChooseLyrics(current.track.id().clone(), None))
        {
            publish_ui_error(&weak, error.to_string());
        }
    });
    let file_handle = handle;
    let file_ui = ui.as_weak();
    ui.on_choose_file(move || {
        let handle = file_handle.clone();
        let ui = file_ui.clone();
        let files = files.clone();
        handle.spawn(async move {
            match choose_audio_files().await {
                Ok(paths) if !paths.is_empty() => {
                    if let Err(error) = files.open(paths) {
                        publish_ui_error(&ui, error);
                    }
                }
                Ok(_) => {}
                Err(error) => publish_ui_error(&ui, format!("无法打开文件选择器 {error}")),
            }
        });
    });
}

async fn choose_audio_files() -> Result<Vec<std::path::PathBuf>, Box<dyn Error + Send + Sync>> {
    let files = SelectedFiles::open_file()
        .title("打开本地音频")
        .accept_label("打开")
        .multiple(true)
        .send()
        .await?
        .response()?;
    files
        .uris()
        .iter()
        .map(|uri| local_io::path_from_uri(uri.as_str()).map_err(Into::into))
        .collect()
}

async fn choose_portal_path(
    directory: bool,
    title: &str,
) -> Result<Option<std::path::PathBuf>, Box<dyn Error + Send + Sync>> {
    let files = SelectedFiles::open_file()
        .title(title)
        .accept_label("选择")
        .directory(directory)
        .multiple(false)
        .send()
        .await?
        .response()?;
    let Some(uri) = files.uris().first() else {
        return Ok(None);
    };
    let url = url::Url::parse(uri.as_str())?;
    let path = url
        .to_file_path()
        .map_err(|_| format!("不是本地文件目录 URI: {}", uri.as_str()))?;
    if !path.is_absolute() {
        return Err(format!("目录路径不是绝对路径: {}", path.display()).into());
    }
    Ok(Some(path))
}

fn publish_ui_error(ui: &slint::Weak<AppWindow>, message: String) {
    let _ = ui.upgrade_in_event_loop(move |ui| ui.set_action_error(message.into()));
}

#[cfg(test)]
mod window_tests;

#[cfg(test)]
mod navigation_tests;

#[cfg(test)]
mod player_component_tests;

#[cfg(test)]
mod content_component_tests;

#[cfg(test)]
mod glass_motion_tests;
