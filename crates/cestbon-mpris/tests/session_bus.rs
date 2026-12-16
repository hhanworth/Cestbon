use std::{
    collections::HashMap,
    error::Error,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use cestbon_mpris::{
    MprisAdapter, MprisConfig, PlaybackCapabilities, PlaybackControl, PlaybackError,
    PlaybackSnapshot, PlaybackState, TrackMetadata,
};
use futures_util::StreamExt;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};
use zbus::{
    Proxy,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue},
};

const BUS_NAME: &str = "org.mpris.MediaPlayer2.cestbon_test";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Clone)]
struct FakePlayback {
    state: Arc<Mutex<PlaybackSnapshot>>,
    changes: tokio::sync::watch::Sender<()>,
    fail_commands: bool,
}

impl FakePlayback {
    fn new() -> Self {
        let track = TrackMetadata::new("/org/mpris/MediaPlayer2/track/test")
            .expect("valid track path")
            .with_title("Test track")
            .with_artists(["Cestbon"])
            .with_album("Test album")
            .with_duration_us(120_000_000);
        let snapshot = PlaybackSnapshot {
            state: PlaybackState::Paused,
            track: Some(track),
            position_us: 10_000_000,
            volume: 1.0,
            capabilities: PlaybackCapabilities {
                can_go_next: false,
                can_go_previous: false,
                can_play: true,
                can_pause: true,
                can_seek: true,
                can_control: true,
            },
            ..PlaybackSnapshot::default()
        };
        Self {
            changes: tokio::sync::watch::channel(()).0,
            state: Arc::new(Mutex::new(snapshot)),
            fail_commands: false,
        }
    }

    fn failing() -> Self {
        let mut playback = Self::new();
        playback.fail_commands = true;
        playback
    }

    fn with_state<R>(&self, operation: impl FnOnce(&mut PlaybackSnapshot) -> R) -> R {
        let mut state = self.state.lock().expect("test state lock");
        let value = operation(&mut state);
        self.changes.send_replace(());
        value
    }

    fn command_result(&self) -> Result<(), PlaybackError> {
        if self.fail_commands {
            Err(PlaybackError::unavailable("test playback service"))
        } else {
            Ok(())
        }
    }
}

impl PlaybackControl for FakePlayback {
    type Update = ();
    fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.subscribe()
    }
    fn snapshot(&self) -> Result<PlaybackSnapshot, PlaybackError> {
        Ok(self.state.lock().expect("test state lock").clone())
    }

    fn play(&self) -> Result<(), PlaybackError> {
        self.command_result()?;
        self.with_state(|state| state.state = PlaybackState::Playing);
        Ok(())
    }

    fn pause(&self) -> Result<(), PlaybackError> {
        self.command_result()?;
        self.with_state(|state| state.state = PlaybackState::Paused);
        Ok(())
    }

    fn set_position(
        &self,
        _track_id: &OwnedObjectPath,
        position_us: i64,
    ) -> Result<(), PlaybackError> {
        self.command_result()?;
        self.with_state(|state| {
            state.seek_serial += 1;
            state.position_us = position_us;
        });
        Ok(())
    }

    fn seek(&self, offset_us: i64) -> Result<(), PlaybackError> {
        self.command_result()?;
        self.with_state(|state| {
            state.seek_serial += 1;
            state.position_us = state.position_us.saturating_add(offset_us).max(0);
        });
        Ok(())
    }
}

async fn first_line(child: &mut Child) -> TestResult<String> {
    let stdout = child.stdout.take().ok_or("stdout was not piped")?;
    let mut output = BufReader::new(stdout);
    let mut line = String::new();
    if output.read_line(&mut line).await? == 0 {
        return Err("session bus exited before printing its address".into());
    }
    Ok(line.trim().to_owned())
}

async fn start_session_bus() -> TestResult<(Child, String)> {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let address = first_line(&mut daemon).await?;
    Ok((daemon, address))
}

async fn property(properties: &Proxy<'_>, interface: &str, name: &str) -> zbus::Result<OwnedValue> {
    properties.call("Get", &(interface, name)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serves_mpris_mapping_and_control_on_isolated_session_bus() -> TestResult {
    let (mut daemon, address) = start_session_bus().await?;
    let backend = FakePlayback::new();
    let adapter = MprisAdapter::new(
        MprisConfig::new(BUS_NAME, "Cestbon test", "cestbon"),
        backend.clone(),
    )
    .serve_at_address(&address)
    .await?;

    let client = zbus::connection::Builder::address(address.as_str())?
        .build()
        .await?;
    let dbus = zbus::fdo::DBusProxy::new(&client).await?;
    assert!(
        dbus.list_names()
            .await?
            .iter()
            .any(|name| name.as_str() == BUS_NAME)
    );

    let properties = Proxy::new(
        &client,
        BUS_NAME,
        OBJECT_PATH,
        "org.freedesktop.DBus.Properties",
    )
    .await?;
    let player = Proxy::new(&client, BUS_NAME, OBJECT_PATH, PLAYER).await?;
    assert_eq!(
        String::try_from(property(&properties, ROOT, "Identity").await?)?,
        "Cestbon test"
    );
    assert_eq!(
        String::try_from(property(&properties, ROOT, "DesktopEntry").await?)?,
        "cestbon"
    );

    let metadata =
        HashMap::<String, OwnedValue>::try_from(property(&properties, PLAYER, "Metadata").await?)?;
    let track_id = OwnedObjectPath::try_from(metadata["mpris:trackid"].try_clone()?)?;
    assert_eq!(track_id.as_str(), "/org/mpris/MediaPlayer2/track/test");
    assert_eq!(i64::try_from(&metadata["mpris:length"])?, 120_000_000);
    assert_eq!(<&str>::try_from(&metadata["xesam:title"])?, "Test track");
    assert_eq!(
        Vec::<String>::try_from(metadata["xesam:artist"].try_clone()?)?,
        ["Cestbon"]
    );

    let mut property_changes = properties.receive_signal("PropertiesChanged").await?;
    let mut seeked = player.receive_signal("Seeked").await?;
    let _: () = player.call("Play", &()).await?;
    let signal = property_changes
        .next()
        .await
        .ok_or("missing property signal")?;
    let (interface, changed, _invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) =
        signal.body().deserialize()?;
    assert_eq!(interface, PLAYER);
    assert_eq!(<&str>::try_from(&changed["PlaybackStatus"])?, "Playing");

    backend.with_state(|s| s.volume = 0.5);
    let signal = timeout(Duration::from_secs(2), property_changes.next())
        .await?
        .ok_or("missing external volume signal")?;
    let (_, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) =
        signal.body().deserialize()?;
    assert_eq!(f64::try_from(&changed["Volume"])?, 0.5);
    assert!(i64::try_from(property(&properties, PLAYER, "Position").await?)? > 0);
    let _: () = player
        .call("SetPosition", &(&track_id, 42_000_000_i64))
        .await?;
    let seek = seeked.next().await.ok_or("missing Seeked signal")?;
    assert_eq!(seek.body().deserialize::<i64>()?, 42_000_000);
    assert_eq!(
        i64::try_from(property(&properties, PLAYER, "Position").await?)?,
        42_000_000
    );

    let other = ObjectPath::try_from("/org/mpris/MediaPlayer2/track/other")?;
    let _: () = player
        .call("SetPosition", &(&other, 11_000_000_i64))
        .await?;
    assert_eq!(
        i64::try_from(property(&properties, PLAYER, "Position").await?)?,
        42_000_000
    );

    let error: zbus::Result<()> = player.call("OpenUri", &("file:///unsupported",)).await;
    assert!(error.is_err());

    drop(adapter);
    drop(client);
    daemon.kill().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returns_playback_errors_over_dbus() -> TestResult {
    let (mut daemon, address) = start_session_bus().await?;
    let adapter = MprisAdapter::new(
        MprisConfig::new(BUS_NAME, "Cestbon test", "cestbon"),
        FakePlayback::failing(),
    )
    .serve_at_address(&address)
    .await?;
    let client = zbus::connection::Builder::address(address.as_str())?
        .build()
        .await?;
    let player = Proxy::new(&client, BUS_NAME, OBJECT_PATH, PLAYER).await?;
    let error: zbus::Error = player
        .call::<_, _, ()>("Play", &())
        .await
        .expect_err("Play should fail");
    assert!(error.to_string().contains("test playback service"));
    drop(adapter);
    drop(client);
    daemon.kill().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unavailable_session_bus_is_an_error() -> TestResult {
    let result = timeout(
        Duration::from_secs(3),
        MprisAdapter::new(MprisConfig::default(), FakePlayback::new())
            .serve_at_address("unix:path=/dev/null/cestbon-mpris"),
    )
    .await?;
    assert!(
        result.is_err(),
        "an unavailable Session Bus must be returned as an error"
    );
    Ok(())
}
