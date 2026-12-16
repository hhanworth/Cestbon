//! 用私有 Session Bus 验证可执行文件的路径参数与单实例转发。
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};
use tokio::sync::mpsc;

struct Bus(Child);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Receiver(mpsc::Sender<Vec<String>>);
#[zbus::interface(name = "org.cestbon.Cestbon")]
impl Receiver {
    fn open(&self, uris: Vec<String>) -> zbus::fdo::Result<()> {
        self.0
            .try_send(uris)
            .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
    }
}

fn launch(root: &Path, address: &str, arguments: &[String]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cestbon"))
        .args(arguments)
        .current_dir(root)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn executable_forwards_multiple_paths_before_starting_a_window() {
    let root = std::env::temp_dir().join(format!("cestbon-launch-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let address = format!("unix:path={}/bus", root.display());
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
    assert!(ready.starts_with(&address));
    let bus = Bus(child);
    let (send, mut receive) = mpsc::channel(16);
    let connection = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .serve_at("/org/cestbon/Cestbon", Receiver(send))
        .unwrap()
        .name("org.cestbon.Cestbon")
        .unwrap()
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await
        .unwrap();
    let first = root.join("第一首 #1.wav");
    let second = root.join("第二首.flac");
    let second_uri = url::Url::from_file_path(&second).unwrap();
    let output = launch(
        &root,
        &address,
        &["第一首 #1.wav".into(), second_uri.to_string()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let paths: Vec<_> = receive
        .recv()
        .await
        .unwrap()
        .iter()
        .map(|uri| url::Url::parse(uri).unwrap().to_file_path().unwrap())
        .collect();
    assert_eq!(paths, vec![first, second]);
    let output = launch(&root, &address, &["--".into(), "-歌曲.wav".into()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        url::Url::parse(&receive.recv().await.unwrap()[0])
            .unwrap()
            .to_file_path()
            .unwrap(),
        root.join("-歌曲.wav")
    );
    assert!(launch(&root, &address, &[]).status.success());
    assert!(receive.recv().await.unwrap().is_empty());
    assert!(
        !launch(&root, &address, &["https://example.com/audio.mp3".into()])
            .status
            .success()
    );
    assert!(receive.try_recv().is_err());
    drop(connection);
    drop(bus);
    std::fs::remove_dir_all(root).unwrap();
}
