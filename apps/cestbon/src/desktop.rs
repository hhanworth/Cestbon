//! Optional MPRIS registration. A lost bus does not own or stop the player.
use crate::local_io::{FileOpener, path_from_uri};
use cestbon_application::{ApplicationService, ApplicationSnapshot, LocalCommand, RepeatMode};
use cestbon_mpris::{
    MprisAdapter, MprisConfig, PlaybackCapabilities, PlaybackControl, PlaybackError,
    PlaybackSnapshot, PlaybackState as MprisPlaybackState, TrackMetadata,
};
use std::{path::PathBuf, time::Duration};
use tokio::sync::oneshot;
use tracing::{info, warn};
pub const AUDIO_MIME_TYPES: &[&str] = &[
    "audio/mpeg",
    "audio/mp4",
    "audio/x-m4a",
    "audio/aac",
    "audio/flac",
    "audio/x-flac",
    "audio/ogg",
    "audio/opus",
    "audio/x-opus+ogg",
    "application/ogg",
    "audio/wav",
    "audio/x-wav",
    "audio/vnd.wave",
    "audio/aiff",
    "audio/x-aiff",
    "audio/webm",
];
const APPLICATION_NAME: &str = "org.cestbon.Cestbon";
const APPLICATION_PATH: &str = "/org/cestbon/Cestbon";

struct OpenFiles {
    files: FileOpener,
}
#[zbus::interface(name = "org.cestbon.Cestbon")]
impl OpenFiles {
    /// 文件路径通过 file URI 传输，接收后进入同一后台导入入口。
    fn open(&self, uris: Vec<String>) -> zbus::fdo::Result<()> {
        let paths = uris
            .iter()
            .map(|uri| path_from_uri(uri))
            .collect::<Result<Vec<_>, _>>()
            .map_err(zbus::fdo::Error::InvalidArgs)?;
        self.files.open(paths).map_err(zbus::fdo::Error::Failed)
    }
}

pub enum Instance {
    Primary(Option<zbus::Connection>),
    Forwarded,
}

/// 先占用应用总线名，后启动 GUI。已运行实例接收文件，第二个进程立即退出。
/// Session Bus 不可用时继续提供本地播放。
pub async fn open_instance(
    files: FileOpener,
    paths: &[PathBuf],
    address: Option<&str>,
) -> Result<Instance, Box<dyn std::error::Error>> {
    let builder = match address {
        Some(address) => zbus::connection::Builder::address(address),
        None => zbus::connection::Builder::session(),
    };
    let connection = match builder {
        Ok(builder) => {
            builder
                .serve_at(
                    APPLICATION_PATH,
                    OpenFiles {
                        files: files.clone(),
                    },
                )?
                .name(APPLICATION_NAME)?
                .allow_name_replacements(false)
                .replace_existing_names(false)
                .build()
                .await
        }
        Err(error) => Err(error),
    };
    match connection {
        Ok(connection) => {
            if !paths.is_empty() {
                files.open(paths.to_vec())?;
            }
            Ok(Instance::Primary(Some(connection)))
        }
        Err(zbus::Error::NameTaken) => {
            let connection = match address {
                Some(address) => zbus::connection::Builder::address(address)?,
                None => zbus::connection::Builder::session()?,
            }
            .build()
            .await?;
            let proxy = zbus::Proxy::new(
                &connection,
                APPLICATION_NAME,
                APPLICATION_PATH,
                APPLICATION_NAME,
            )
            .await?;
            let uris = paths
                .iter()
                .map(|path| {
                    url::Url::from_file_path(path)
                        .map(|uri| uri.to_string())
                        .map_err(|()| "文件路径无法转换为 URI")
                })
                .collect::<Result<Vec<_>, _>>()?;
            proxy.call::<_, _, ()>("Open", &(uris,)).await?;
            Ok(Instance::Forwarded)
        }
        Err(error) => {
            warn!(%error, "应用单实例总线不可用");
            if !paths.is_empty() {
                files.open(paths.to_vec())?;
            }
            Ok(Instance::Primary(None))
        }
    }
}

#[derive(Clone)]
struct ApplicationMprisControl {
    service: ApplicationService,
    files: FileOpener,
}

impl PlaybackControl for ApplicationMprisControl {
    type Update = ApplicationSnapshot;
    fn subscribe(&self) -> tokio::sync::watch::Receiver<ApplicationSnapshot> {
        self.service.subscribe()
    }
    fn play_pause(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::PlayPause)
            .map_err(map_application_error)
    }
    fn snapshot(&self) -> Result<PlaybackSnapshot, PlaybackError> {
        let snapshot = self.service.current_snapshot();
        let state = match snapshot.playback {
            cestbon_domain::PlaybackState::Playing => MprisPlaybackState::Playing,
            cestbon_domain::PlaybackState::Paused => MprisPlaybackState::Paused,
            cestbon_domain::PlaybackState::Loading => MprisPlaybackState::Loading,
            cestbon_domain::PlaybackState::Seeking => MprisPlaybackState::Seeking,
            cestbon_domain::PlaybackState::Ended => MprisPlaybackState::Ended,
            cestbon_domain::PlaybackState::Error => MprisPlaybackState::Error,
            cestbon_domain::PlaybackState::Idle => MprisPlaybackState::Idle,
        };
        let track = snapshot.current.as_ref().and_then(|entry| {
            let mut meta =
                TrackMetadata::new(format!("/org/mpris/MediaPlayer2/track/{}", entry.id.0))
                    .ok()?
                    .with_title(entry.track.title());
            if let Some(artist) = entry.track.artist() {
                meta = meta.with_artists([artist]);
            }
            if let Some(album) = entry.track.album() {
                meta = meta.with_album(album);
            }
            if let Some(duration) = snapshot.current_track_duration_us {
                meta = meta.with_duration_us(duration);
            }
            Some(meta)
        });
        Ok(PlaybackSnapshot {
            state,
            track,
            capabilities: PlaybackCapabilities {
                can_play: snapshot.current.is_some(),
                can_pause: snapshot.play_when_ready
                    || matches!(snapshot.playback, cestbon_domain::PlaybackState::Playing),
                can_go_next: snapshot.can_next,
                can_go_previous: snapshot.can_previous,
                can_control: true,
                can_seek: snapshot.can_seek(),
            },
            loop_status: match snapshot.repeat {
                RepeatMode::Off => cestbon_mpris::LoopStatus::None,
                RepeatMode::One => cestbon_mpris::LoopStatus::Track,
                RepeatMode::All => cestbon_mpris::LoopStatus::Playlist,
            },
            volume: snapshot.volume,
            position_us: snapshot.playback_position_us,
            seek_serial: snapshot.seek_serial,
            ..PlaybackSnapshot::default()
        })
    }

    fn play(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Play)
            .map_err(map_application_error)
    }

    fn pause(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Pause)
            .map_err(map_application_error)
    }

    fn stop(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Stop)
            .map_err(map_application_error)
    }

    fn next(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Next)
            .map_err(map_application_error)
    }

    fn previous(&self) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Previous)
            .map_err(map_application_error)
    }

    fn seek(&self, offset_us: i64) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::SeekBy(offset_us))
            .map_err(map_application_error)
    }

    fn set_position(
        &self,
        track_id: &zbus::zvariant::OwnedObjectPath,
        position_us: i64,
    ) -> Result<(), PlaybackError> {
        let Some(id) = track_id
            .as_str()
            .strip_prefix("/org/mpris/MediaPlayer2/track/")
            .and_then(|s| s.parse().ok())
        else {
            return Ok(());
        };
        self.service
            .try_dispatch(LocalCommand::SeekTo(
                cestbon_domain::QueueEntryId(id),
                position_us,
            ))
            .map_err(map_application_error)
    }

    fn set_loop_status(&self, status: cestbon_mpris::LoopStatus) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Repeat(match status {
                cestbon_mpris::LoopStatus::None => RepeatMode::Off,
                cestbon_mpris::LoopStatus::Track => RepeatMode::One,
                cestbon_mpris::LoopStatus::Playlist => RepeatMode::All,
            }))
            .map_err(map_application_error)
    }
    fn open_uri(&self, uri: &str) -> Result<(), PlaybackError> {
        let path = path_from_uri(uri).map_err(PlaybackError::failed)?;
        self.files.open(vec![path]).map_err(PlaybackError::failed)
    }

    fn set_volume(&self, volume: f64) -> Result<(), PlaybackError> {
        self.service
            .try_dispatch(LocalCommand::Volume(volume))
            .map_err(map_application_error)
    }
}

fn map_application_error(error: cestbon_application::ApplicationError) -> PlaybackError {
    match error {
        cestbon_application::ApplicationError::Closed => {
            PlaybackError::unavailable("application service is closed")
        }
        cestbon_application::ApplicationError::Busy => {
            PlaybackError::unavailable("application command queue is full")
        }
        cestbon_application::ApplicationError::Storage(e) => PlaybackError::failed(e),
        cestbon_application::ApplicationError::TaskFailed => {
            PlaybackError::failed("application service task failed")
        }
    }
}

pub async fn run(
    service: ApplicationService,
    files: FileOpener,
    mut shutdown: oneshot::Receiver<()>,
    address: Option<String>,
) {
    let control = ApplicationMprisControl { service, files };
    let mut failures = 0;
    loop {
        let adapter = MprisAdapter::new(
            MprisConfig::new("org.mpris.MediaPlayer2.cestbon", "Cestbon", "cestbon")
                .with_supported_uri_schemes(["file"])
                .with_supported_mime_types(AUDIO_MIME_TYPES.iter().copied()),
            control.clone(),
        );
        let connect = async {
            match &address {
                Some(addr) => adapter.serve_at_address(addr).await,
                None => adapter.serve_session().await,
            }
        };
        let result = tokio::select! {_=&mut shutdown=>return, result=connect=>result};
        match result {
            Ok(mut running) => {
                failures = 0;
                info!(bus_name = running.bus_name(), "MPRIS registered");
                tokio::select! {
                    _=&mut shutdown=>{if let Err(e)=running.shutdown().await{warn!(%e,"MPRIS shutdown failed");}return;},
                    result=running.disconnected()=>{if let Err(e)=result{warn!(%e,"MPRIS publisher disconnected");}}
                }
            }
            Err(e) => {
                failures += 1;
                warn!(%e,failures,"MPRIS registration unavailable");
                if failures >= 4 {
                    return;
                }
            }
        }
        let delay = Duration::from_millis(match failures {
            0 | 1 => 250,
            2 => 1000,
            _ => 4000,
        });
        tokio::select! {_=&mut shutdown=>return,_=tokio::time::sleep(delay)=>{}}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_application::ApplicationRuntime;
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
    };
    use tokio::{
        runtime::Handle,
        time::{sleep, timeout},
    };
    struct Bus(Child);
    impl Bus {
        fn start(address: &str) -> Self {
            let mut child = Command::new("dbus-daemon")
                .args([
                    "--session",
                    "--nofork",
                    "--nopidfile",
                    "--print-address=1",
                    &format!("--address={address}"),
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut ready = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut ready)
                .unwrap();
            assert!(ready.starts_with(address));
            Self(child)
        }
    }
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    async fn reported_volume(addr: &str) -> f64 {
        let client = zbus::connection::Builder::address(addr)
            .unwrap()
            .build()
            .await
            .unwrap();
        let bus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
        timeout(Duration::from_secs(7), async {
            while !bus
                .name_has_owner("org.mpris.MediaPlayer2.cestbon".try_into().unwrap())
                .await
                .unwrap()
            {
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("MPRIS name registered on private bus");
        zbus::Proxy::new(
            &client,
            "org.mpris.MediaPlayer2.cestbon",
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await
        .unwrap()
        .get_property("Volume")
        .await
        .unwrap()
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn secondary_instance_forwards_all_files_and_activation() {
        let dir = std::env::temp_dir().join(format!("cestbon-open-bus-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let address = format!("unix:path={}/bus", dir.display());
        let bus = Bus::start(&address);
        let (files, mut requests) = FileOpener::channel();
        let owner = open_instance(files.clone(), &[], Some(&address))
            .await
            .unwrap();
        assert!(matches!(owner, Instance::Primary(Some(_))));
        let paths = vec![dir.join("花 海 #1.wav"), dir.join("第二首.flac")];
        let (secondary, mut secondary_requests) = FileOpener::channel();
        assert!(matches!(
            open_instance(secondary.clone(), &paths, Some(&address))
                .await
                .unwrap(),
            Instance::Forwarded
        ));
        assert_eq!(requests.recv().await.unwrap(), paths);
        assert!(secondary_requests.try_recv().is_err());
        assert!(matches!(
            open_instance(secondary, &[], Some(&address)).await.unwrap(),
            Instance::Forwarded
        ));
        assert!(requests.recv().await.unwrap().is_empty());
        let runtime = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
        let control = ApplicationMprisControl {
            service: runtime.service(),
            files,
        };
        let uri = url::Url::from_file_path(&paths[0]).unwrap();
        control.open_uri(uri.as_str()).unwrap();
        assert_eq!(requests.recv().await.unwrap(), vec![paths[0].clone()]);
        assert!(control.open_uri("https://example.com/audio.mp3").is_err());
        runtime.shutdown().await.unwrap();
        drop(owner);
        drop(bus);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn registration_returns_after_private_bus_restart_with_current_state() {
        let dir = std::env::temp_dir().join(format!("cestbon-reconnect-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let addr = format!("unix:path={}/bus", dir.display());
        let bus = Bus::start(&addr);
        let rt = ApplicationRuntime::spawn(&Handle::current(), ApplicationSnapshot::default());
        let svc = rt.service();
        let (stop, rx) = oneshot::channel();
        let (files, _requests) = FileOpener::channel();
        let listener = tokio::spawn(run(svc.clone(), files, rx, Some(addr.clone())));
        assert_eq!(reported_volume(&addr).await, 1.0);
        drop(bus);
        svc.dispatch(LocalCommand::Volume(0.25)).await.unwrap();
        let bus = Bus::start(&addr);
        assert_eq!(reported_volume(&addr).await, 0.25);
        stop.send(()).unwrap();
        timeout(Duration::from_secs(2), listener)
            .await
            .unwrap()
            .unwrap();
        rt.shutdown().await.unwrap();
        drop(bus);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
