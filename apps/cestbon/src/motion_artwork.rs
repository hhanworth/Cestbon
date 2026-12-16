//! Visible posters share a bounded set of decoders, each holding only its latest frame.
use crate::{AppWindow, MotionArt};
use cestbon_application::{ApplicationService, CatalogService};
use cestbon_domain::{BrowseTarget, CatalogKind, FeedLayout, MotionArtwork};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{Seek, Write},
    process::Stdio,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{mpsc, watch},
    task::JoinHandle,
};

const SLOTS: usize = 4;
const CLIP_CACHE_BYTES: usize = 12 * 1024 * 1024;
const FRAME_INTERVAL: Duration = Duration::from_millis(40);
const IDLE_INTERVAL: Duration = Duration::from_millis(160);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    kind: CatalogKind,
    id: String,
    layout: FeedLayout,
}
struct Request {
    key: String,
    source: Source,
    seen: Instant,
    display_edge: f32,
}
type Frame = slint::SharedPixelBuffer<slint::Rgba8Pixel>;
struct Session {
    key: String,
    source: Source,
    frames: watch::Receiver<Option<Frame>>,
    task: JoinHandle<()>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) struct ArtworkPlayer {
    _timer: Rc<Timer>,
}

fn kind(value: &str) -> Option<CatalogKind> {
    match value {
        "专辑" => Some(CatalogKind::Album),
        "播放列表" | "歌单" => Some(CatalogKind::Playlist),
        "歌曲" => Some(CatalogKind::Song),
        "艺人" => Some(CatalogKind::Artist),
        "电台" => Some(CatalogKind::Station),
        _ => None,
    }
}
fn layout(value: i32) -> FeedLayout {
    match value {
        1 => FeedLayout::Hero,
        2 => FeedLayout::Portrait,
        5 => FeedLayout::SquareHero,
        _ => FeedLayout::Shelf,
    }
}
fn frame_size(art: &MotionArtwork, display_edge: u32) -> (u32, u32) {
    let edge = art.width.max(art.height).max(1);
    let factor = f64::from(display_edge.min(768)) / f64::from(edge);
    let factor = factor.min(1.);
    (
        (art.width as f64 * factor).round().max(1.) as u32,
        (art.height as f64 * factor).round().max(1.) as u32,
    )
}

fn clip_input(bytes: &[u8]) -> std::io::Result<Stdio> {
    use rustix::fs::{MemfdFlags, memfd_create};
    let mut fd = std::fs::File::from(memfd_create("cestbon-poster", MemfdFlags::CLOEXEC)?);
    fd.write_all(bytes)?;
    fd.rewind()?;
    Ok(fd.into())
}

async fn decode(
    art: MotionArtwork,
    display_edge: u32,
    frames: watch::Sender<Option<Frame>>,
) -> std::io::Result<()> {
    let (width, height) = frame_size(&art, display_edge);
    // A seekable descriptor lets FFmpeg loop the clip without re-requesting CDN ranges.
    let (input, stdin) = match art.clip.as_deref().and_then(|bytes| clip_input(bytes).ok()) {
        Some(stdin) => ("/proc/self/fd/0", stdin),
        None => (art.url.as_str(), Stdio::null()),
    };
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-rw_timeout",
            "10000000",
            "-stream_loop",
            "-1",
            "-re",
            "-i",
        ])
        .arg(input)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!("fps=24,scale={width}:{height}:flags=bilinear"))
        .args([
            "-threads", "1", "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1",
        ])
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("missing artwork frames"))?;
    loop {
        let mut frame = Frame::new(width, height);
        tokio::time::timeout(
            Duration::from_secs(20),
            output.read_exact(frame.make_mut_bytes()),
        )
        .await??;
        if frames.send(Some(frame)).is_err() {
            return Ok(());
        }
    }
}

pub(crate) fn wire(
    ui: &AppWindow,
    catalog: CatalogService,
    application: ApplicationService,
    runtime: &tokio::runtime::Handle,
) -> ArtworkPlayer {
    let requests = Rc::new(RefCell::new(Vec::<Request>::new()));
    let pending = requests.clone();
    ui.global::<MotionArt>()
        .on_request(move |key, resource_kind, id, shape, display_edge| {
            let Some(kind) = kind(&resource_kind) else {
                return;
            };
            let mut pending = pending.borrow_mut();
            if let Some(request) = pending.iter_mut().find(|r| r.key == key.as_str()) {
                request.seen = Instant::now();
                request.display_edge = display_edge;
            } else {
                pending.push(Request {
                    key: key.into(),
                    source: Source {
                        kind,
                        id: id.into(),
                        layout: layout(shape),
                    },
                    seen: Instant::now(),
                    display_edge,
                });
            }
        });
    let keys = Rc::new(VecModel::from(vec![slint::SharedString::default(); SLOTS]));
    let frames = Rc::new(VecModel::from(vec![slint::Image::default(); SLOTS]));
    ui.global::<MotionArt>()
        .set_keys(ModelRc::from(keys.clone()));
    ui.global::<MotionArt>()
        .set_frames(ModelRc::from(frames.clone()));
    let mut sessions: [Option<Session>; SLOTS] = std::array::from_fn(|_| None);
    let mut cache = VecDeque::<(Source, Option<MotionArtwork>, Instant)>::new();
    let (metadata_tx, mut metadata_rx) = mpsc::channel(4);
    let weak = ui.as_weak();
    let runtime = runtime.clone();
    let mut player = application.subscribe();
    let mut browse = catalog.collections.subscribe();
    player.mark_changed();
    browse.mark_changed();
    let mut last_page = ui.get_page_id();
    let mut signed_in = ui.get_signed_in();
    let mut scroll_y = ui.get_online_scroll_y();
    let mut last_scroll = None;
    let timer = Rc::new(Timer::default());
    let timer_handle = Rc::downgrade(&timer);
    timer.start(TimerMode::Repeated, FRAME_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else { return };
        let art = ui.global::<MotionArt>();
        let scale = ui.window().scale_factor();
        let size = ui.window().size().to_logical(scale);
        art.set_viewport_width(size.width);
        art.set_viewport_height(size.height);
        let enabled = !ui.get_reduced_motion()
            && !ui.get_settings_open()
            && !ui.get_native_login_visible()
            && !ui.get_miniplayer_mode()
            && ui.window().is_visible()
            && !ui.window().is_minimized()
            && ui
                .window()
                .with_winit_window(|window| window.has_focus())
                .unwrap_or(true);
        art.set_enabled(enabled);
        if player.has_changed().unwrap_or(false) {
            let snapshot = player.borrow_and_update();
            let id = snapshot
                .preparing
                .as_ref()
                .or(snapshot.current.as_ref())
                .and_then(|entry| entry.track.id().as_str().strip_prefix("apple-music:song:"))
                .unwrap_or("");
            art.set_playing_id(id.into());
        }
        if browse.has_changed().unwrap_or(false) {
            let snapshot = browse.borrow_and_update();
            let (kind, id) = match snapshot.target.as_ref() {
                Some(BrowseTarget::Album(id)) => ("专辑", id.as_str()),
                Some(BrowseTarget::Playlist(id)) => ("播放列表", id.as_str()),
                _ => ("", ""),
            };
            art.set_detail_kind(kind.into());
            art.set_detail_id(id.into());
        }
        while let Ok((source, result, lifetime)) = metadata_rx.try_recv() {
            cache.retain(|(key, _, _)| key != &source);
            cache.push_back((source, result, Instant::now() + lifetime));
            while cache.len() > 64
                || cache
                    .iter()
                    .filter_map(|(_, art, _)| art.as_ref()?.clip.as_ref())
                    .map(|clip| clip.len())
                    .sum::<usize>()
                    > CLIP_CACHE_BYTES
            {
                cache.pop_front();
            }
        }
        let now = Instant::now();
        cache.retain(|(_, _, expires)| *expires > now);
        let mut requests = requests.borrow_mut();
        let account_changed = signed_in != ui.get_signed_in();
        if account_changed {
            signed_in = ui.get_signed_in();
            cache.clear();
        }
        if !enabled || account_changed || last_page != ui.get_page_id() {
            requests.clear();
            last_page = ui.get_page_id();
        }
        requests.retain(|r| now.duration_since(r.seen) < Duration::from_millis(400));
        // Keep loaded posters moving while scrolling, but defer new streams until settling.
        if scroll_y != ui.get_online_scroll_y() {
            scroll_y = ui.get_online_scroll_y();
            last_scroll = Some(now);
        }
        let scrolling =
            last_scroll.is_some_and(|at| now.duration_since(at) < Duration::from_millis(120));
        for (index, slot) in sessions.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|s| {
                s.task.is_finished()
                    || !requests
                        .iter()
                        .any(|r| r.key == s.key && r.source == s.source)
            }) {
                *slot = None;
                keys.set_row_data(index, Default::default());
                frames.set_row_data(index, Default::default());
            }
        }
        for request in requests.iter().filter(|_| !scrolling) {
            if last_scroll.is_some_and(|at| request.seen < at) {
                continue;
            }
            if sessions.iter().flatten().any(|s| s.key == request.key) {
                continue;
            }
            let cached = cache
                .iter()
                .find(|(source, _, _)| source == &request.source)
                .map(|(_, art, _)| art.clone());
            if cached == Some(None) {
                continue;
            }
            let Some(index) = sessions.iter().position(Option::is_none) else {
                break;
            };
            let source = request.source.clone();
            let task_source = source.clone();
            let mut display_edge = (request.display_edge * scale).ceil() as u32;
            if source.layout == FeedLayout::Portrait {
                display_edge = display_edge.min(560);
            }
            let (tx, rx) = watch::channel(None);
            let catalog = catalog.clone();
            let metadata = metadata_tx.clone();
            let task = runtime.spawn(async move {
                let result = match cached {
                    Some(art) => Ok(art),
                    None => {
                        catalog
                            .motion_artwork(
                                task_source.kind,
                                task_source.id.clone(),
                                task_source.layout,
                            )
                            .await
                    }
                };
                let lifetime = Duration::from_secs(if result.is_ok() { 300 } else { 30 });
                let video = result.ok().flatten();
                let _ = metadata
                    .send((task_source.clone(), video.clone(), lifetime))
                    .await;
                if let Some(video) = video
                    && decode(video, display_edge, tx).await.is_err()
                {
                    tracing::debug!("动态封面不可用，显示静态封面");
                    let _ = metadata
                        .send((task_source, None, Duration::from_secs(30)))
                        .await;
                }
            });
            sessions[index] = Some(Session {
                key: request.key.clone(),
                source,
                frames: rx,
                task,
            });
        }
        for (index, slot) in sessions.iter_mut().enumerate() {
            let Some(session) = slot else { continue };
            if session.frames.has_changed().unwrap_or(false) {
                let frame = session.frames.borrow_and_update().clone();
                if let Some(frame) = frame {
                    frames.set_row_data(index, slint::Image::from_rgba8(frame));
                    if keys
                        .row_data(index)
                        .is_none_or(|key| key != session.key.as_str())
                    {
                        keys.set_row_data(index, session.key.as_str().into());
                    }
                }
            }
        }
        // Only live decoders need frame-rate polling.
        let interval = if scrolling && enabled {
            FRAME_INTERVAL * 2
        } else if sessions.iter().any(Option::is_some) {
            FRAME_INTERVAL
        } else {
            IDLE_INTERVAL
        };
        if let Some(timer) = timer_handle.upgrade()
            && timer.interval() != interval
        {
            timer.set_interval(interval);
        }
    });
    ArtworkPlayer { _timer: timer }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    #[ignore = "requires Apple Music network access and ffmpeg"]
    async fn public_motion_artwork_delivers_changing_video_frames() {
        use cestbon_domain::CatalogProvider;
        let provider = cestbon_bridge::NativeBridge::new("cn").unwrap();
        for (kind, id, shape) in [
            (
                CatalogKind::Playlist,
                "pl.2116f242f1b4424486cc60274bd50776",
                FeedLayout::SquareHero,
            ),
            (CatalogKind::Artist, "19433132", FeedLayout::Hero),
        ] {
            let art = provider
                .motion_artwork(kind, id.into(), shape)
                .await
                .unwrap()
                .expect("public page has animated artwork");
            if kind == CatalogKind::Artist {
                assert!(art.width > art.height);
            }
            let (tx, mut rx) = watch::channel(None);
            let task = tokio::spawn(decode(art, 768, tx));
            tokio::time::timeout(Duration::from_secs(30), rx.changed())
                .await
                .unwrap()
                .unwrap();
            let first = rx.borrow_and_update().clone().unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            rx.changed().await.unwrap();
            let next = rx.borrow_and_update().clone().unwrap();
            assert_ne!(first.as_bytes(), next.as_bytes());
            assert!(next.width() <= 768 && next.height() <= 768);
            task.abort();
            let _ = task.await;
        }
    }

    #[test]
    fn limits_visible_decoders_and_cancels_them_when_motion_is_disabled() {
        use cestbon_application::{ApplicationRuntime, CatalogRuntime};
        use cestbon_domain::{CatalogFailure, CatalogProvider};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Active(Arc<AtomicUsize>);
        impl Drop for Active {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        struct Provider(Arc<AtomicUsize>);
        impl CatalogProvider for Provider {
            fn motion_artwork(
                &self,
                _: CatalogKind,
                _: String,
                _: FeedLayout,
            ) -> cestbon_domain::MotionArtworkFuture<'_> {
                Box::pin(async {
                    self.0.fetch_add(1, Ordering::SeqCst);
                    let _active = Active(self.0.clone());
                    std::future::pending().await
                })
            }
            fn search(&self, _: String, _: u32) -> cestbon_domain::CatalogSearchFuture<'_> {
                Box::pin(async { Ok(vec![]) })
            }
            fn browse(&self, _: BrowseTarget, _: u32) -> cestbon_domain::BrowseFuture<'_> {
                Box::pin(async { Err(CatalogFailure::Unavailable) })
            }
            fn thumbnail(&self, _: String) -> cestbon_domain::ThumbnailFuture<'_> {
                Box::pin(async { Err(CatalogFailure::Unavailable) })
            }
        }
        i_slint_backend_testing::init_no_event_loop();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let catalog =
            CatalogRuntime::spawn(runtime.handle(), Some(Arc::new(Provider(active.clone()))));
        let application = ApplicationRuntime::spawn(runtime.handle(), Default::default());
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        let player = wire(
            &ui,
            catalog.service(),
            application.service(),
            runtime.handle(),
        );
        i_slint_backend_testing::mock_elapsed_time(FRAME_INTERVAL);
        assert_eq!(player._timer.interval(), IDLE_INTERVAL);
        for i in 0..6 {
            ui.global::<MotionArt>().invoke_request(
                i.to_string().into(),
                "专辑".into(),
                i.to_string().into(),
                0,
                192.,
            );
        }
        i_slint_backend_testing::mock_elapsed_time(IDLE_INTERVAL);
        assert_eq!(player._timer.interval(), FRAME_INTERVAL);
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async {
                while active.load(Ordering::SeqCst) < SLOTS {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        });
        assert_eq!(active.load(Ordering::SeqCst), SLOTS);
        ui.set_reduced_motion(true);
        i_slint_backend_testing::mock_elapsed_time(FRAME_INTERVAL);
        assert_eq!(player._timer.interval(), IDLE_INTERVAL);
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async {
                while active.load(Ordering::SeqCst) != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        });
        assert!(!ui.global::<MotionArt>().get_enabled());
        drop(player);
        ui.hide().unwrap();
        runtime.block_on(catalog.shutdown()).unwrap();
        runtime.block_on(application.shutdown()).unwrap();
    }

    #[test]
    fn frames_keep_aspect_and_do_not_upscale() {
        let art = |width, height| MotionArtwork {
            url: String::new(),
            clip: None,
            width,
            height,
        };
        assert_eq!(frame_size(&art(1920, 1080), 1080), (768, 432));
        assert_eq!(frame_size(&art(600, 800), 768), (576, 768));
        assert_eq!(frame_size(&art(256, 256), 768), (256, 256));
        assert_eq!(frame_size(&art(1080, 1080), 193), (193, 193));
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg"]
    async fn decodes_looping_frames_without_growing_a_queue() {
        let path = std::env::temp_dir().join(format!("cestbon-motion-{}.mp4", std::process::id()));
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x64:rate=24",
                    "-t",
                    "0.25",
                    "-c:v",
                    "mpeg4"
                ])
                .arg(&path)
                .status()
                .await
                .unwrap()
                .success()
        );
        let (tx, mut rx) = watch::channel(None);
        let task = tokio::spawn(decode(
            MotionArtwork {
                url: String::new(),
                clip: Some(std::fs::read(&path).unwrap().into()),
                width: 64,
                height: 64,
            },
            64,
            tx,
        ));
        let first = tokio::time::timeout(Duration::from_secs(8), async {
            rx.changed().await.unwrap();
            rx.borrow_and_update().clone().unwrap()
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(!task.is_finished(), "short artwork must loop");
        // The latest frame after several loops can be at the same phase as the first.
        rx.mark_unchanged();
        let next = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                rx.changed().await.unwrap();
                let frame = rx.borrow_and_update().clone().unwrap();
                if frame.as_bytes() != first.as_bytes() {
                    break frame;
                }
            }
        })
        .await
        .expect("looping artwork stopped advancing");
        assert_eq!(next.as_bytes().len(), 64 * 64 * 4);
        task.abort();
        let _ = task.await;
        std::fs::remove_file(path).unwrap();
    }
}
