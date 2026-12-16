//! 本地文件与目录导入、资料库恢复和串行设置写入。
use crate::{AppWindow, publish_ui_error};
use cestbon_application::{ApplicationService, LocalCommand};
use cestbon_config::AppConfig;
use cestbon_domain::{StreamingQuality, Track};
use cestbon_library::{LibraryScanner, ScanCache, ScanIssueKind, ScanReport};
use cestbon_persistence::{Database, LocalScanRecord, ScanStatus};
use slint::ComponentHandle;
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

pub enum Preference {
    LightTheme(bool),
    Transparency(bool),
    Translations(bool),
    Motion(bool),
    Output(Option<String>),
    StreamingQuality(StreamingQuality),
    LibraryPath(PathBuf),
    LibraryView(cestbon_config::LibraryView),
    Quit,
}

/// 文件管理器、MPRIS 和文件选择器共用的有界导入入口。
#[derive(Clone)]
pub struct FileOpener(mpsc::Sender<Vec<PathBuf>>);
impl FileOpener {
    pub fn channel() -> (Self, mpsc::Receiver<Vec<PathBuf>>) {
        let (send, receive) = mpsc::channel(16);
        (Self(send), receive)
    }
    pub fn open(&self, paths: Vec<PathBuf>) -> Result<(), String> {
        self.0.try_send(paths).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => "打开文件请求过多，请稍后重试".into(),
            mpsc::error::TrySendError::Closed(_) => "应用已停止接收文件".into(),
        })
    }
}

/// CLI 的相对路径在发起进程中转为绝对路径，file URI 保留原文件位置。
pub fn parse_paths(arguments: &[String]) -> Result<Vec<PathBuf>, String> {
    let explicit_files = arguments.first().is_some_and(|argument| argument == "--");
    let arguments = if explicit_files {
        &arguments[1..]
    } else {
        arguments
    };
    arguments
        .iter()
        .map(|argument| {
            if !explicit_files && argument.starts_with('-') {
                return Err(format!("未知参数 {argument}"));
            }
            if argument.starts_with("file:") || argument.contains("://") {
                return path_from_uri(argument);
            }
            cestbon_persistence::normalize_path(Path::new(argument))
                .map_err(|error| error.to_string())
        })
        .collect()
}

pub fn path_from_uri(uri: &str) -> Result<PathBuf, String> {
    let path = url::Url::parse(uri)
        .map_err(|error| error.to_string())?
        .to_file_path()
        .map_err(|()| "只能打开本地 file URI".to_owned())?;
    cestbon_persistence::normalize_path(&path).map_err(|error| error.to_string())
}

/// 目录导入只更新资料库；重新扫描使用最近一次成功选择的目录。
pub enum LibraryRequest {
    Directory(PathBuf),
    Rescan,
}

pub struct LocalIo {
    pub settings: mpsc::Sender<Preference>,
    pub library: mpsc::Sender<LibraryRequest>,
    scan_cancelled: Arc<AtomicBool>,
    settings_task: JoinHandle<()>,
    files_task: JoinHandle<()>,
    files_stop: oneshot::Sender<()>,
}
impl LocalIo {
    pub fn start(
        handle: &Handle,
        config: AppConfig,
        service: ApplicationService,
        ui: slint::Weak<AppWindow>,
        database_path: Option<PathBuf>,
        files: mpsc::Receiver<Vec<PathBuf>>,
    ) -> Self {
        Self::start_with_config_path(
            handle,
            config,
            service,
            ui,
            database_path,
            files,
            AppConfig::default_path(),
        )
    }

    fn start_with_config_path(
        handle: &Handle,
        config: AppConfig,
        service: ApplicationService,
        ui: slint::Weak<AppWindow>,
        database_path: Option<PathBuf>,
        files: mpsc::Receiver<Vec<PathBuf>>,
        config_path: Option<PathBuf>,
    ) -> Self {
        let file_service = service.clone();
        let file_ui = ui.clone();
        let (settings, changes) = mpsc::channel(16);
        let file_settings = settings.clone();
        let (library_requests, mut imports) = mpsc::channel(1);
        let scan_cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = scan_cancelled.clone();
        let mut library_root = config.library_path.clone();
        let mut files = files;
        let (files_stop, mut stopped) = oneshot::channel();
        let files_task = handle.spawn(async move {
            let path = database_path.clone();
            let initial = tokio::task::spawn_blocking(move || load_library(path.as_deref()))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result);
            let mut library = match initial {
                Ok(tracks) => tracks,
                Err(error) => {
                    publish_ui_error(&file_ui, format!("无法恢复本地资料库 {error}"));
                    Vec::new()
                }
            };
            if database_path.is_some()
                && file_service
                    .dispatch(LocalCommand::Library {
                        tracks: library.clone(),
                        issues: 0,
                    })
                    .await
                    .is_err()
            {
                return;
            }
            let mut cache = ScanCache::default();
            loop {
                let paths = tokio::select! {
                    biased;
                    _ = &mut stopped => break,
                    Some(request) = imports.recv() => {
                        let root = match request {
                            LibraryRequest::Directory(root) => Some(root),
                            LibraryRequest::Rescan => library_root.clone(),
                        };
                        let Some(root) = root else {
                            scan_failed(&file_service, &file_ui, "请先选择音乐目录，再重新扫描".into()).await;
                            continue;
                        };
                        publish_ui_error(&file_ui, String::new());
                        if let Err(error) = file_service.dispatch(LocalCommand::Scanning).await {
                            publish_ui_error(&file_ui, format!("无法开始目录扫描：{error}"));
                            break;
                        }
                        let database = database_path.clone();
                        let previous = library.clone();
                        let stop = cancelled.clone();
                        let mut scan_cache = std::mem::take(&mut cache);
                        let result = tokio::task::spawn_blocking(move || {
                            let result = scan_directory_and_persist(
                                &root, database.as_deref(), &previous, &mut scan_cache, &stop,
                            );
                            (scan_cache, result)
                        }).await;
                        let outcome = match result {
                            Ok((updated, result)) => {
                                cache = updated;
                                result
                            }
                            Err(error) => Err(format!("目录扫描任务失败：{error}")),
                        };
                        if cancelled.load(Ordering::Relaxed) {
                            break;
                        }
                        let outcome = match outcome {
                            Ok(outcome) => outcome,
                            Err(error) => {
                                scan_failed(&file_service, &file_ui, error).await;
                                continue;
                            }
                        };
                        library = outcome.library;
                        if let Err(error) = file_service.dispatch(LocalCommand::Library {
                            tracks: library.clone(), issues: outcome.issue_count,
                        }).await {
                            publish_ui_error(&file_ui, format!("无法更新本地资料库：{error}"));
                            break;
                        }
                        library_root = Some(outcome.root.clone());
                        let directory = outcome.root.to_string_lossy().into_owned();
                        let _ = file_ui.upgrade_in_event_loop(move |ui| ui.set_library_path(directory.into()));
                        if file_settings.send(Preference::LibraryPath(outcome.root)).await.is_err() {
                            publish_ui_error(&file_ui, "音乐目录设置未保存：设置任务已停止".into());
                        }
                        if let Some(error) = outcome.warning {
                            publish_ui_error(&file_ui, error);
                        }
                        continue;
                    },
                    Some(paths) = files.recv() => paths,
                    else => break,
                };
                let _ = file_ui.upgrade_in_event_loop(|ui| {
                    ui.window().set_minimized(false);
                    if let Err(error) = ui.show() {
                        ui.set_action_error(error.to_string().into());
                    }
                });
                if paths.is_empty() {
                    continue;
                }
                let database = database_path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    import_and_persist(&paths, database.as_deref())
                })
                .await;
                let outcome = match result {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) => {
                        publish_ui_error(&file_ui, format!("无法导入音频 {error}"));
                        continue;
                    }
                    Err(error) => {
                        publish_ui_error(&file_ui, error.to_string());
                        continue;
                    }
                };
                if let Some(error) = outcome.storage_error {
                    publish_ui_error(&file_ui, format!("音频资料未保存 {error}"));
                } else if outcome.issue_count > 0 {
                    publish_ui_error(
                        &file_ui,
                        format!("{} 个文件无法导入或读取标签", outcome.issue_count),
                    );
                }
                if outcome.tracks.is_empty() {
                    publish_ui_error(&file_ui, "所选文件中没有可导入的音频".into());
                    continue;
                }
                merge_tracks(&mut library, &outcome.tracks);
                if file_service
                    .dispatch(LocalCommand::Library {
                        tracks: library.clone(),
                        issues: outcome.issue_count,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
                if play_imported(&file_service, outcome.tracks).await.is_err() {
                    break;
                }
            }
        });
        let settings_task =
            handle.spawn(save_preferences(config, service, ui, changes, config_path));
        Self {
            settings,
            library: library_requests,
            scan_cancelled,
            settings_task,
            files_task,
            files_stop,
        }
    }
    pub fn wire_preferences(&self, ui: &AppWindow) {
        let send = self.settings.clone();
        let weak = ui.as_weak();
        let submit = move |change| {
            if let Err(e) = send.try_send(change)
                && let Some(ui) = weak.upgrade()
            {
                ui.set_action_error(e.to_string().into());
            }
        };
        let theme = submit.clone();
        ui.on_change_theme(move |on| theme(Preference::LightTheme(on)));
        let transparency = submit.clone();
        ui.on_change_transparency(move |on| transparency(Preference::Transparency(on)));
        let lyrics = submit.clone();
        ui.on_change_translations(move |on| lyrics(Preference::Translations(on)));
        ui.on_toggle_reduced_motion(move |on| submit(Preference::Motion(on)));
    }
    pub async fn shutdown(self) -> Result<(), Box<dyn Error>> {
        self.scan_cancelled.store(true, Ordering::Relaxed);
        let _ = self.files_stop.send(());
        let files_result = self.files_task.await;
        let _ = self.settings.send(Preference::Quit).await;
        self.settings_task.await?;
        files_result?;
        Ok(())
    }
}
async fn save_preferences(
    mut config: AppConfig,
    service: ApplicationService,
    ui: slint::Weak<AppWindow>,
    mut changes: mpsc::Receiver<Preference>,
    config_path: Option<PathBuf>,
) {
    while let Some(change) = changes.recv().await {
        match change {
            Preference::Quit => break,
            Preference::LibraryPath(path) => config.library_path = Some(path),
            Preference::LibraryView(view) => config.library_view = view,
            Preference::Output(id) => {
                config.output_device = id.clone();
                if service
                    .dispatch(LocalCommand::SelectOutput(id))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Preference::StreamingQuality(quality) => {
                config.streaming_quality = quality;
                if service
                    .dispatch(LocalCommand::SetStreamingQuality(quality))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Preference::LightTheme(on) => config.light_theme = on,
            Preference::Transparency(on) => config.reduced_transparency = on,
            Preference::Translations(on) => config.hide_translations = !on,
            Preference::Motion(on) => {
                config.reduced_motion = on;
                if service
                    .dispatch(LocalCommand::ReducedMotion(on))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        let save = config.clone();
        let path = config_path.clone();
        match tokio::task::spawn_blocking(move || match path {
            Some(path) => save.save_to_path(&path),
            None => save.save_default(),
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => publish_ui_error(&ui, format!("设置未保存：{e}")),
            Err(e) => publish_ui_error(&ui, e.to_string()),
        }
    }
}

async fn scan_failed(service: &ApplicationService, ui: &slint::Weak<AppWindow>, message: String) {
    publish_ui_error(ui, message.clone());
    if let Err(error) = service.dispatch(LocalCommand::ScanFailed(message)).await {
        publish_ui_error(ui, format!("无法更新扫描状态：{error}"));
    }
}

fn merge_tracks(library: &mut Vec<Track>, tracks: &[Track]) {
    for track in tracks {
        if let Some(current) = library
            .iter_mut()
            .find(|current| current.id() == track.id())
        {
            *current = track.clone();
        } else {
            library.insert(0, track.clone());
        }
    }
}

struct ImportOutcome {
    storage_error: Option<String>,
    issue_count: usize,
    tracks: Vec<Track>,
}

async fn play_imported(
    service: &ApplicationService,
    tracks: Vec<Track>,
) -> Result<(), cestbon_application::ApplicationError> {
    let mut tracks = tracks.into_iter();
    if let Some(first) = tracks.next() {
        service.dispatch(LocalCommand::PlaySource(first)).await?;
        let remaining: Vec<_> = tracks.collect();
        if !remaining.is_empty() {
            service
                .dispatch(LocalCommand::QueueTracks {
                    tracks: remaining,
                    next: false,
                })
                .await?;
        }
    }
    Ok(())
}

fn load_library(database_path: Option<&Path>) -> Result<Vec<Track>, String> {
    let Some(path) = database_path else {
        return Ok(Vec::new());
    };
    Database::open(path)
        .and_then(|db| db.list_imported_records())
        .map(|records| {
            records
                .into_iter()
                .filter_map(|record| record.track().cloned())
                .collect()
        })
        .map_err(|error| error.to_string())
}

fn import_and_persist(
    paths: &[PathBuf],
    database_path: Option<&Path>,
) -> Result<ImportOutcome, Box<dyn Error + Send + Sync>> {
    let report = LibraryScanner::new().read_files(paths);
    let (records, issue_count) = scan_records(&report)?;
    let storage_error = database_path
        .and_then(|path| {
            Database::open(path)
                .and_then(|mut db| db.upsert_scan_records(&records))
                .err()
        })
        .map(|error| error.to_string());
    Ok(ImportOutcome {
        storage_error,
        issue_count,
        tracks: records
            .iter()
            .filter_map(|record| record.track().cloned())
            .collect(),
    })
}

fn scan_records(
    report: &ScanReport,
) -> Result<(Vec<LocalScanRecord>, usize), Box<dyn Error + Send + Sync>> {
    let now = unix_seconds(SystemTime::now());
    let mut issue_count = report.issues().len();
    let mut records = Vec::with_capacity(report.files().len());
    for discovered in report.files() {
        let metadata = match fs::metadata(discovered.path()) {
            Ok(metadata) => metadata,
            Err(_) => {
                issue_count += 1;
                continue;
            }
        };
        let mut record = LocalScanRecord::new(discovered.path(), ScanStatus::Present, now)?
            .with_file_metadata(metadata.len(), metadata.modified().ok().map(unix_seconds))
            .with_track(discovered.track().clone());
        if let Some(track_number) = discovered.track_number() {
            record = record.with_track_number(track_number);
        }
        records.push(record);
    }
    Ok((records, issue_count))
}

struct DirectoryOutcome {
    root: PathBuf,
    library: Vec<Track>,
    issue_count: usize,
    warning: Option<String>,
}

/// 完整扫描只移除所选目录下已消失的曲目；目录外的定向导入保持原样。
/// 读取目录失败或取消时不提交扫描，也不覆盖既有资料库。
fn scan_directory_and_persist(
    root: &Path,
    database_path: Option<&Path>,
    previous: &[Track],
    cache: &mut ScanCache,
    cancelled: &AtomicBool,
) -> Result<DirectoryOutcome, String> {
    let root = cestbon_persistence::normalize_path(root)
        .map_err(|error| format!("音乐目录无效：{error}"))?;
    let report = LibraryScanner::new()
        .scan_incremental(&root, cache, || cancelled.load(Ordering::Relaxed))
        .map_err(|error| format!("无法扫描音乐目录 {}：{error}", root.display()))?;
    if let Some(issue) = report.issues().iter().find(|issue| {
        matches!(
            issue.kind(),
            ScanIssueKind::ReadDirectory { .. } | ScanIssueKind::ReadEntryType { .. }
        )
    }) {
        return Err(format!("目录读取不完整，已保留原资料库：{issue}"));
    }
    let (mut records, issue_count) =
        scan_records(&report).map_err(|error| format!("无法读取音频资料：{error}"))?;
    let tracks: Vec<_> = records
        .iter()
        .filter_map(|record| record.track().cloned())
        .collect();
    let found: std::collections::HashSet<_> = tracks.iter().map(|track| track.id()).collect();
    let mut library = previous.to_vec();
    let now = unix_seconds(SystemTime::now());
    for track in previous {
        if let Some(path) = track.id().as_str().strip_prefix("local:").map(Path::new)
            && path.starts_with(&root)
            && !found.contains(track.id())
        {
            records.push(
                LocalScanRecord::new(path, ScanStatus::Missing, now)
                    .map_err(|error| error.to_string())?,
            );
        }
    }
    library.retain(|track| {
        let in_directory = track
            .id()
            .as_str()
            .strip_prefix("local:")
            .is_some_and(|path| Path::new(path).starts_with(&root));
        !in_directory || found.contains(track.id())
    });
    merge_tracks(&mut library, &tracks);
    if cancelled.load(Ordering::Relaxed) {
        return Err("目录扫描已取消".into());
    }
    let mut warnings = Vec::new();
    match database_path {
        Some(path) => {
            match Database::open(path).and_then(|mut db| {
                db.upsert_scan_records(&records)?;
                db.list_imported_records()
            }) {
                Ok(stored) => {
                    let order: std::collections::HashMap<_, _> = stored
                        .iter()
                        .enumerate()
                        .filter_map(|(index, record)| {
                            record.track().map(|track| (track.id(), index))
                        })
                        .collect();
                    library.sort_by_key(|track| order.get(track.id()).copied());
                }
                Err(error) => warnings.push(format!("目录已读取，音频资料未保存：{error}")),
            }
        }
        None => warnings.push("目录已读取，音频资料未保存：未配置数据库路径".into()),
    }
    if issue_count > 0 {
        warnings.push(format!("{issue_count} 个文件无法导入或读取标签"));
    }
    Ok(DirectoryOutcome {
        root,
        library,
        issue_count,
        warning: (!warnings.is_empty()).then(|| warnings.join("；")),
    })
}

fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_paths_and_file_uris_share_absolute_original_paths() {
        let relative = "音乐/花 海 #1.wav";
        let path = std::path::absolute(relative).unwrap();
        let uri = url::Url::from_file_path(&path).unwrap();
        assert_eq!(
            parse_paths(&[relative.into(), uri.to_string()]).unwrap(),
            vec![path.clone(), path]
        );
        assert!(path_from_uri("https://example.com/a.mp3").is_err());
        assert!(path_from_uri("file://remote/a.mp3").is_err());
        assert!(parse_paths(&["--unknown".into()]).is_err());
        assert_eq!(
            parse_paths(&["--".into(), "-name.wav".into()]).unwrap(),
            vec![std::path::absolute("-name.wav").unwrap()]
        );
        assert_eq!(
            parse_paths(&["音乐/../song.wav".into()]).unwrap(),
            vec![std::path::absolute("song.wav").unwrap()]
        );
    }

    #[test]
    fn selected_files_persist_without_scanning_or_removing_other_records() {
        let dir = std::env::temp_dir().join(format!("cestbon-import-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/cestbon-audio/tests/fixtures/stereo-24.m4a");
        let first = dir.join("第一首.m4a");
        let second = dir.join("第二首.m4a");
        fs::copy(&fixture, &first).unwrap();
        fs::copy(&fixture, &second).unwrap();
        fs::write(dir.join("未选择.mp3"), b"not audio").unwrap();
        let database = dir.join("library.sqlite");
        let out = import_and_persist(&[first.clone(), first.clone()], Some(&database)).unwrap();
        assert!(out.storage_error.is_none());
        assert_eq!(out.tracks.len(), 1);
        assert_eq!(out.issue_count, 0);
        let out = import_and_persist(std::slice::from_ref(&second), Some(&database)).unwrap();
        assert!(out.storage_error.is_none());
        let records = Database::open(&database)
            .unwrap()
            .list_scan_records()
            .unwrap();
        assert_eq!(records.len(), 2);
        assert!(
            records
                .iter()
                .all(|record| record.status() == ScanStatus::Present)
        );
        assert!(records.iter().any(|record| record.path() == first));
        assert!(records.iter().any(|record| record.path() == second));
        assert_eq!(fs::read(&first).unwrap(), fs::read(&fixture).unwrap());
        let added = load_library(Some(&database)).unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(
            added[0].id().as_str(),
            format!("local:{}", second.display())
        );
        assert_eq!(added[1].id().as_str(), format!("local:{}", first.display()));
        import_and_persist(std::slice::from_ref(&first), Some(&database)).unwrap();
        assert_eq!(load_library(Some(&database)).unwrap(), added);
        fs::remove_file(&first).unwrap();
        assert_eq!(load_library(Some(&database)).unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn storage_failure_retains_opened_tracks() {
        let dir =
            std::env::temp_dir().join(format!("cestbon-import-failure-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("demo.wav");
        fs::write(&path, b"no tags").unwrap();
        let database = dir.join("library.sqlite");
        fs::write(&database, b"broken database").unwrap();
        let outcome = import_and_persist(&[path], Some(&database)).unwrap();
        assert_eq!(outcome.tracks.len(), 1);
        assert!(outcome.storage_error.is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
#[path = "local_import_tests.rs"]
mod playback_tests;

#[cfg(test)]
#[path = "local_directory_tests.rs"]
mod directory_tests;
