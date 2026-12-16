//! 独立会话总线模拟 Portal 响应，不连接桌面选择器。
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};
use zbus::{
    Connection,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

struct Bus(Child, String);
impl Bus {
    fn start() -> Self {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self(child, address.trim().into())
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct DirectoryPortal {
    replies: Mutex<VecDeque<(u32, Vec<String>)>>,
}
#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl DirectoryPortal {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }

    async fn open_file(
        &self,
        parent: &str,
        title: &str,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        assert!(parent.is_empty());
        assert_eq!(title, "选择音乐目录");
        assert!(bool::try_from(options.get("directory").unwrap()).unwrap());
        assert!(!bool::try_from(options.get("multiple").unwrap()).unwrap());
        assert_eq!(
            <&str>::try_from(options.get("accept_label").unwrap()).unwrap(),
            "导入目录"
        );
        let token = <&str>::try_from(options.get("handle_token").unwrap()).unwrap();
        let sender = header.sender().unwrap();
        let path = OwnedObjectPath::try_from(format!(
            "/org/freedesktop/portal/desktop/request/{}/{token}",
            sender.as_str().trim_start_matches(':').replace('.', "_"),
        ))
        .unwrap();
        let (status, uris) = self.replies.lock().unwrap().pop_front().unwrap();
        let results = if status == 0 {
            HashMap::from([("uris", Value::new(uris))])
        } else {
            HashMap::new()
        };
        connection
            .emit_signal(
                Some(sender.clone()),
                &path,
                "org.freedesktop.portal.Request",
                "Response",
                &(status, results),
            )
            .await?;
        Ok(path)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directory_request_uses_portal_options_and_decodes_success_cancel_and_failure() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let bus = Bus::start();
        let path = PathBuf::from("/tmp/cestbon-portal-fixture/音乐 #1");
        let uri = url::Url::from_file_path(&path).unwrap().to_string();
        let portal = DirectoryPortal {
            replies: Mutex::new(VecDeque::from([
                (0, vec![uri]),
                (1, vec![]),
                (2, vec![]),
                (0, vec!["https://example.com/music".into()]),
            ])),
        };
        let _server = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name("org.freedesktop.portal.Desktop")
            .unwrap()
            .serve_at("/org/freedesktop/portal/desktop", portal)
            .unwrap()
            .build()
            .await
            .unwrap();
        let client = ashpd::zbus::connection::Builder::address(bus.1.as_str())
            .build()
            .await
            .unwrap();
        let choose = || async {
            let response = directory_request()
                .connection(Some(client.clone()))
                .send()
                .await
                .unwrap()
                .response();
            directory_from_response(response)
        };
        assert_eq!(choose().await.unwrap(), Some(path));
        assert!(choose().await.unwrap().is_none());
        assert!(choose().await.unwrap_err().contains("无法打开目录选择器"));
        assert!(choose().await.unwrap_err().contains("本地 file URI"));
    })
    .await
    .expect("Portal fixture 响应超时");
}
