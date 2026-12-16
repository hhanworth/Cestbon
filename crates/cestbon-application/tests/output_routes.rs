//! The outer harness creates its own D-Bus/PipeWire session. Only children it
//! started are stopped. No graphs, devices or defaults in the user's session change.
#[path = "support/packet_provider.rs"]
mod packet_provider;
mod support;
use cestbon_application::{
    ApplicationRuntime, ApplicationService, ApplicationSnapshot, DeviceDiscovery,
    LocalCommand as C, OutputRecovery,
};
use cestbon_domain::{PlaybackState as S, Track, TrackId};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    time::{sleep, timeout},
};
const A: &str = "pipewire:cestbon-null-a";
const B: &str = "pipewire:cestbon-null-b";
struct Processes(Vec<Child>);
impl Drop for Processes {
    fn drop(&mut self) {
        for p in self.0.iter_mut().rev() {
            let _ = p.kill();
            let _ = p.wait();
        }
    }
}
async fn daemons(dir: &Path) -> Processes {
    let mut d = Processes(vec![
        Command::new("pipewire")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ]);
    timeout(Duration::from_secs(4), async {
        while !dir.join("runtime/pipewire-0").exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("private PipeWire socket");
    d.0.push(
        Command::new("wireplumber")
            .args(["-p", "policy"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    d
}
async fn when(
    s: &ApplicationService,
    why: &str,
    p: impl Fn(&ApplicationSnapshot) -> bool,
) -> ApplicationSnapshot {
    let mut rx = s.subscribe();
    timeout(Duration::from_secs(10), rx.wait_for(p))
        .await
        .unwrap_or_else(|_| panic!("{why}: {:?}", s.current_snapshot()))
        .unwrap()
        .clone()
}
async fn linked_to(node: &str) {
    timeout(Duration::from_secs(4), async {
        loop {
            let out = Command::new("pw-link").arg("-l").output().unwrap();
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains(&format!("{node}:playback"))
            {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("explicit sink has a graph link");
}
/// Changes WirePlumber policy only inside the private fixture. Node serials
/// are resolved at runtime; the saved route remains a CPAL ID after restart.
fn default_sink(node: &str) {
    let out = Command::new("pw-dump").output().unwrap();
    assert!(out.status.success());
    let graph: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
    let id = graph
        .iter()
        .find(|n| n["info"]["props"]["node.name"] == node)
        .and_then(|n| n["id"].as_u64())
        .expect("fixture node present");
    assert!(
        Command::new("wpctl")
            .arg("set-default")
            .arg(id.to_string())
            .status()
            .unwrap()
            .success()
    );
}
/// 只读取此测试启动的两个输出节点，记录设备音量与静音状态。
fn fixture_volumes() -> Vec<(String, serde_json::Value)> {
    let output = Command::new("pw-dump").output().unwrap();
    assert!(output.status.success());
    let graph: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    let mut volumes = Vec::new();
    for node in graph {
        let Some(name) = node["info"]["props"]["node.name"].as_str() else {
            continue;
        };
        if !matches!(name, "cestbon-null-a" | "cestbon-null-b") {
            continue;
        }
        let params = node["info"]["params"]["Props"].as_array().unwrap();
        let props = params
            .iter()
            .find(|p| p["channelVolumes"].is_array())
            .unwrap();
        volumes.push((
            name.to_owned(),
            serde_json::json!({
                "volume": props["volume"],
                "channelVolumes": props["channelVolumes"],
                "mute": props["mute"],
                "softVolumes": props["softVolumes"],
                "softMute": props["softMute"],
            }),
        ));
    }
    volumes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(volumes.len(), 2);
    volumes
}
async fn exercise(dir: &Path) {
    let running = daemons(dir).await;
    let provider = std::sync::Arc::new(packet_provider::Fixture::new());
    let rt = ApplicationRuntime::with_playback_provider(
        &Handle::current(),
        ApplicationSnapshot::default(),
        None,
        Some(provider.clone()),
    );
    let svc = rt.service();
    svc.dispatch(C::RefreshOutputs).await.unwrap();
    let list = when(&svc, "enumerate", |s| {
        s.output.discovery == DeviceDiscovery::Ready
    })
    .await;
    assert!(list.output.devices.iter().any(|d| d.id == A));
    assert!(list.output.devices.iter().any(|d| d.id == B));
    svc.dispatch(C::SelectOutput(Some(A.into()))).await.unwrap();
    svc.dispatch(C::Volume(0.25)).await.unwrap();
    let alac =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../cestbon-audio/tests/fixtures/stereo-24.m4a");
    let fixture = Track::new(
        TrackId::new(format!("local:{}", alac.display())).unwrap(),
        "ALAC fixture",
    )
    .unwrap();
    let alac_id = fixture.id().clone();
    svc.dispatch(C::Library {
        tracks: vec![fixture, support::silence(&dir.join("track.wav"), 20)],
        issues: 0,
    })
    .await
    .unwrap();
    svc.dispatch(C::Play).await.unwrap();
    let local = when(&svc, "local ALAC output", |s| {
        s.playback == S::Playing
            && s.current.as_ref().is_some_and(|e| e.track.id() == &alac_id)
            && s.output.active.as_ref().is_some_and(|o| o.device.id == A)
    })
    .await;
    let source = local.source_format.unwrap();
    assert_eq!(source.codec, cestbon_application::PacketCodec::Alac);
    assert_eq!((source.bits_per_sample, source.sample_rate), (24, 48_000));
    let a = when(&svc, "advance from ALAC to WAV on first sink", |s| {
        s.playback == S::Playing
            && s.playback_position_us > 350_000
            && s.current.as_ref().is_some_and(|e| e.track.id() != &alac_id)
    })
    .await;
    linked_to("cestbon-null-a").await;
    let device_volumes = fixture_volumes();
    for volume in [0.0, 0.75, 0.25] {
        svc.dispatch(C::Volume(volume)).await.unwrap();
        when(&svc, "应用音量生效", |s| s.volume == volume).await;
        sleep(Duration::from_millis(80)).await;
        assert_eq!(fixture_volumes(), device_volumes, "应用音量修改了输出设备");
    }
    svc.dispatch(C::Pause).await.unwrap();
    let at = svc.current_snapshot().playback_position_us;
    svc.dispatch(C::SelectOutput(Some(B.into()))).await.unwrap();
    let b = when(&svc, "paused sink switch", |s| {
        s.playback == S::Paused && s.output.active.as_ref().is_some_and(|o| o.device.id == B)
    })
    .await;
    assert_eq!(b.current, a.current);
    assert_eq!(b.playback_position_us, at);
    assert_eq!(b.volume, 0.25);
    svc.dispatch(C::Play).await.unwrap();
    when(&svc, "resumed sink", |s| {
        s.playback_position_us > at + 250_000
    })
    .await;
    linked_to("cestbon-null-b").await;
    drop(running);
    let lost = when(&svc, "detected loss", |s| {
        matches!(s.output.recovery, OutputRecovery::Retrying(_))
    })
    .await;
    let _back = daemons(dir).await;
    let restored = when(&svc, "automatic rebuild", |s| {
        s.playback == S::Playing && s.playback_position_us > lost.playback_position_us + 100_000
    })
    .await;
    assert_eq!(restored.current, a.current);
    assert_eq!(restored.output.active.unwrap().device.id, B);
    assert_eq!(restored.volume, 0.25);
    linked_to("cestbon-null-b").await;
    default_sink("cestbon-null-a");
    svc.dispatch(C::SelectOutput(None)).await.unwrap();
    let default = when(&svc, "following default", |s| {
        s.playback == S::Playing
            && s.output
                .active
                .as_ref()
                .is_some_and(|o| o.device.id == "pipewire:output_default")
    })
    .await;
    linked_to("cestbon-null-a").await;
    default_sink("cestbon-null-b");
    linked_to("cestbon-null-b").await;
    let moved = when(&svc, "system reroute notification", |s| {
        s.output.health.reroutes > 0 && s.playback_position_us > default.playback_position_us
    })
    .await;
    assert_eq!(moved.current, a.current);
    assert_eq!(moved.source_format, a.source_format);
    assert_eq!(moved.output.preferred, None);
    assert_eq!(moved.output.recovery, OutputRecovery::Idle);
    let format = moved.output.active.unwrap();
    println!(
        "fixture output: {} Hz / {} channels; system reroutes={}",
        format.sample_rate, format.channels, moved.output.health.reroutes
    );
    svc.dispatch(C::SelectOutput(Some("pipewire:cestbon-missing".into())))
        .await
        .unwrap();
    when(&svc, "no implicit default or endless retry", |s| {
        s.output.recovery == OutputRecovery::Exhausted
    })
    .await;
    assert!(svc.current_snapshot().output.active.is_none());
    svc.dispatch(C::SelectOutput(None)).await.unwrap();
    when(&svc, "recover via default", |s| s.playback == S::Playing).await;
    drop(_back);
    when(&svc, "second loss", |s| {
        matches!(s.output.recovery, OutputRecovery::Retrying(_))
    })
    .await;
    svc.dispatch(C::Stop).await.unwrap();
    let _server = daemons(dir).await;
    sleep(Duration::from_millis(700)).await;
    let stop = svc.current_snapshot();
    assert_eq!(stop.playback, S::Idle);
    assert_eq!(stop.output.recovery, OutputRecovery::Idle);
    assert!(stop.output.active.is_none());
    // 手动切歌立即暂停旧输出。准备失败保持暂停，返回原曲恢复其时钟。
    svc.dispatch(C::SelectOutput(Some(A.into()))).await.unwrap();
    svc.dispatch(C::Play).await.unwrap();
    let before = when(&svc, "local source before handoff", |s| {
        s.playback == S::Playing && s.playback_position_us > 100_000
    })
    .await;
    svc.dispatch(C::StopProvider("fixture".into()))
        .await
        .unwrap();
    assert_eq!(svc.current_snapshot().current, before.current);
    assert_eq!(svc.current_snapshot().playback, S::Playing);
    let track = |id| Track::new(TrackId::new(id).unwrap(), id).unwrap();
    svc.dispatch(C::PlaySource(track("fixture:refused")))
        .await
        .unwrap();
    when(&svc, "切歌失败保持原输出暂停", |s| {
        s.current == before.current
            && s.playback == S::Paused
            && s.playback_error
                .as_ref()
                .is_some_and(|e| e.contains("access denied"))
    })
    .await;
    svc.dispatch(C::PlaySource(track("fixture:aac")))
        .await
        .unwrap();
    let pending = svc.current_snapshot();
    assert_eq!(pending.playback, S::Loading);
    assert!(pending.preparing.is_some());
    assert!(!pending.can_seek());
    assert!(pending.play_when_ready);
    svc.dispatch(C::Pause).await.unwrap();
    assert!(!svc.current_snapshot().play_when_ready);
    sleep(Duration::from_millis(250)).await;
    assert_eq!(
        svc.current_snapshot().playback_position_us,
        pending.playback_position_us
    );
    svc.dispatch(C::Play).await.unwrap();
    assert_eq!(svc.current_snapshot().playback, S::Loading);
    assert!(svc.current_snapshot().play_when_ready);
    sleep(Duration::from_millis(100)).await;
    assert_eq!(
        svc.current_snapshot().playback_position_us,
        pending.playback_position_us
    );
    assert!(pending.can_previous);
    assert!(!pending.can_next);
    svc.dispatch(C::Select(before.current.as_ref().unwrap().id))
        .await
        .unwrap();
    let returned = svc.current_snapshot();
    assert_eq!(returned.current, before.current);
    assert_eq!(returned.playback, S::Playing);
    when(&svc, "取消切歌后原时钟继续前进", |s| {
        s.current == before.current
            && s.playback_position_us > returned.playback_position_us + 80_000
    })
    .await;
    svc.dispatch(C::PlaySource(track("fixture:aac")))
        .await
        .unwrap();
    svc.dispatch(C::StopProvider("fixture".into()))
        .await
        .unwrap();
    let stopped_prepare = svc.current_snapshot();
    assert_eq!(stopped_prepare.current, before.current);
    assert_eq!(stopped_prepare.playback, S::Paused);
    assert!(stopped_prepare.preparing.is_none());
    sleep(Duration::from_millis(150)).await;
    assert_eq!(
        svc.current_snapshot().playback_position_us,
        stopped_prepare.playback_position_us
    );
    assert_eq!(provider.leases.load(std::sync::atomic::Ordering::SeqCst), 0);
    svc.dispatch(C::PlaySource(track("fixture:aac")))
        .await
        .unwrap();
    let stream = svc.current_snapshot().queue.last().unwrap().id;
    provider.gate.add_permits(1);
    let aac = when(&svc, "encoded AAC via shared CPAL route", |s| {
        s.current.as_ref().is_some_and(|e| e.id == stream)
            && s.playback == S::Playing
            && s.playback_position_us > 160_000
    })
    .await;
    assert_eq!(aac.source_format, None);
    linked_to("cestbon-null-a").await;
    assert_eq!(provider.leases.load(std::sync::atomic::Ordering::SeqCst), 1);
    svc.dispatch(C::StopProvider("fixture".into()))
        .await
        .unwrap();
    assert_eq!(svc.current_snapshot().playback, S::Idle);
    assert_eq!(provider.leases.load(std::sync::atomic::Ordering::SeqCst), 0);
    provider.gate.add_permits(1);
    svc.dispatch(C::Select(stream)).await.unwrap();
    when(&svc, "来源停止后重新打开", |s| {
        s.playback == S::Playing
    })
    .await;
    svc.dispatch(C::Pause).await.unwrap();
    svc.dispatch(C::SeekTo(stream, 1_500_000)).await.unwrap();
    when(&svc, "encoded paused seek", |s| {
        s.playback == S::Paused && s.playback_position_us == 1_500_000
    })
    .await;
    svc.dispatch(C::Play).await.unwrap();
    when(&svc, "encoded EOF after drain", |s| s.playback == S::Ended).await;
    assert_eq!(provider.leases.load(std::sync::atomic::Ordering::SeqCst), 0);
    let live = track("fixture:live").with_metadata(None, None, Some(Duration::from_secs(99)));
    svc.dispatch(C::QueueTracks {
        tracks: vec![live],
        next: true,
    })
    .await
    .unwrap();
    provider.gate.add_permits(1);
    svc.dispatch(C::Next).await.unwrap();
    let playing = when(&svc, "live source reaches shared output", |s| {
        s.live_stream && s.playback == S::Playing && s.playback_position_us > 120_000
    })
    .await;
    assert_eq!(playing.current_track_duration_us, None);
    assert!(!playing.can_seek());
    svc.dispatch(C::Pause).await.unwrap();
    let paused = svc.current_snapshot();
    svc.dispatch(C::SeekBy(1_500_000)).await.unwrap();
    assert_eq!(svc.current_snapshot().playback, S::Paused);
    assert_eq!(
        svc.current_snapshot().playback_position_us,
        paused.playback_position_us
    );
    svc.dispatch(C::Stop).await.unwrap();
    assert_eq!(provider.leases.load(std::sync::atomic::Ordering::SeqCst), 0);
    svc.dispatch(C::PlaySource(track("fixture:pcm")))
        .await
        .unwrap();
    let pcm = when(
        &svc,
        "PCM source quality reaches application snapshot",
        |s| s.playback == S::Playing && s.source_format.is_some(),
    )
    .await;
    let format = pcm.source_format.unwrap();
    assert_eq!(format.codec, cestbon_application::PacketCodec::Alac);
    assert_eq!(format.bits_per_sample, 24);
    assert_eq!(format.sample_rate, 96_000);
    assert_eq!(format.channels, 2);
    assert_eq!(pcm.output.active.as_ref().unwrap().sample_rate, 48_000);
    svc.dispatch(C::Pause).await.unwrap();
    assert_eq!(svc.current_snapshot().source_format, Some(format));
    svc.dispatch(C::Stop).await.unwrap();
    assert_eq!(svc.current_snapshot().source_format, None);
    rt.shutdown().await.unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire/WirePlumber session with two null sinks"]
async fn explicit_routing_and_bounded_recovery() {
    if let Some(root) = std::env::var_os("CESTBON_PRIVATE_ROUTE_FIXTURE") {
        let expected = Path::new(&root).join("runtime");
        assert_eq!(
            std::env::var_os("PIPEWIRE_RUNTIME_DIR").as_deref(),
            Some(expected.as_os_str())
        );
        assert_eq!(
            std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
            Some(expected.as_os_str())
        );
        exercise(Path::new(&root)).await;
        return;
    }
    let dir = std::env::temp_dir().join(format!("cestbon-routes-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = dir.join("runtime");
    fs::create_dir(&run).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let config = dir.join("config/pipewire/pipewire.conf.d");
    fs::create_dir_all(&config).unwrap();
    let nodes=["a","b"].map(|id|format!(r#"{{ "factory": "adapter", "args": {{ "factory.name": "support.null-audio-sink", "node.name": "cestbon-null-{id}", "node.description": "Fixture-{id}", "media.class": "Audio/Sink", "audio.position": "FL,FR" }} }}"#));
    fs::write(
        config.join("90-cestbon-null.conf"),
        format!("context.objects = [ {} ]", nodes.join(",\n")),
    )
    .unwrap();
    let status = Command::new("dbus-run-session")
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "explicit_routing_and_bounded_recovery",
            "--nocapture",
        ])
        .env("CESTBON_PRIVATE_ROUTE_FIXTURE", &dir)
        .env("XDG_RUNTIME_DIR", &run)
        .env("PIPEWIRE_RUNTIME_DIR", &run)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("GIO_USE_VFS", "local")
        .env_remove("PIPEWIRE_REMOTE")
        .env_remove("PIPEWIRE_CONFIG_DIR")
        .env_remove("PIPEWIRE_CONFIG_NAME")
        .status()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(status.success());
}
