use super::*;
use std::{
    cell::RefCell,
    io::{Read, Write},
    net::TcpListener,
    thread,
};

const NAME: &str = "cestbon-0.1.10-1-x86_64.pkg.tar.zst";
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn release() -> Release {
    serde_json::from_value(serde_json::json!({
        "tag_name": "v0.1.10", "draft": false, "prerelease": false,
        "body": "发行说明", "assets": [
            {"name": "cestbon-0.1.10-linux-x86_64.tar.gz", "state": "uploaded", "size": 3},
            {"name": NAME, "state": "uploaded", "size": 3, "digest": format!("sha256:{HASH}"),
             "browser_download_url": "https://example.com/ignored"}
        ]
    }))
    .unwrap()
}

#[test]
fn selects_only_newer_stable_packages_including_arch_rebuilds() {
    let mut release = release();
    let (asset, version) = release.package("0.1.9").unwrap().unwrap();
    assert_eq!(asset.name, NAME);
    assert_eq!(version, "0.1.10-1");
    assert!(release.package("0.1.10").unwrap().is_none());
    assert!(release.package("0.2.0").unwrap().is_none());
    release.tag_name = "0.1.10".into();
    release.assets[0].name = NAME.replace("-1-", "-12-");
    assert_eq!(release.package("0.1.10").unwrap().unwrap().1, "0.1.10-12");
    release.draft = true;
    assert!(release.package("0.1.0").is_err());
    release.draft = false;
    release.prerelease = true;
    assert!(release.package("0.1.0").is_err());
}

#[test]
fn rejects_unexpected_versions_names_architectures_and_sizes() {
    for tag in ["v0.1.10-rc.1", "../v0.1.10", "v0.2.0", "latest"] {
        let mut r = release();
        r.tag_name = tag.into();
        assert!(r.package("0.1.0").is_err());
    }
    for name in [
        NAME.replace("x86_64", "aarch64"),
        NAME.replace("-1-", "-+1-"),
        format!("{NAME}.sig"),
        format!("../{NAME}"),
        NAME.replace("cestbon", "cestbon-debug"),
    ] {
        let mut r = release();
        r.assets[1].name = name;
        assert!(r.package("0.1.0").is_err());
    }
    for n in [0, MAX_PACKAGE + 1] {
        let mut r = release();
        r.assets[1].size = n;
        assert!(r.package("0.1.0").is_err());
    }
}

#[test]
fn checksum_must_match_the_exact_package() {
    for invalid in [
        format!("{HASH}  wrong"),
        format!("{HASH}  {NAME}\n{HASH}  other"),
        format!("XX  {NAME}"),
    ] {
        assert!(sidecar(invalid.as_bytes(), NAME).is_err());
    }
    assert_eq!(
        sidecar(format!("{HASH}  {NAME}\n").as_bytes(), NAME).unwrap(),
        parse_checksum(HASH).unwrap()
    );
}

// 单次 HTTP 请求，不接触 GitHub，也不允许测试改变生产客户端的更新源。
fn serve(path: String, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        let n = stream.read(&mut request).unwrap();
        assert!(request[..n].starts_with(format!("GET {path} HTTP/").as_bytes()));
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    base
}

fn local_client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[tokio::test]
async fn requires_sha256_and_cross_checks_both_sources() {
    let mut r = release();
    let client = local_client();
    let version = "0.1.10-1".to_owned();
    let update = r
        .update(&client, &r.assets[1], version.clone(), DOWNLOAD)
        .await
        .unwrap();
    assert_eq!(update.url, format!("{DOWNLOAD}/v0.1.10/{NAME}"));
    assert_eq!(update.notes, "发行说明");
    r.assets[1].digest = None;
    assert!(
        r.update(&client, &r.assets[1], version.clone(), DOWNLOAD)
            .await
            .is_err()
    );
    r.assets[0].name = format!("{NAME}.sha256");
    for digest in [None, Some(HASH.to_string()), Some("0".repeat(64))] {
        r.assets[1].digest = digest.as_ref().map(|s| format!("sha256:{s}"));
        let base = serve(
            format!("/v0.1.10/{NAME}.sha256"),
            format!("{HASH}  {NAME}\n").into_bytes(),
        );
        let result = r
            .update(&client, &r.assets[1], version.clone(), &base)
            .await;
        assert_eq!(result.is_ok(), digest.is_none_or(|s| s == HASH));
    }
}

#[tokio::test]
async fn rejects_wrong_bytes_before_pacman() {
    let client = local_client();
    let r = release();
    let update = r
        .update(&client, &r.assets[1], "0.1.10-1".into(), DOWNLOAD)
        .await
        .unwrap();
    for body in ["ab", "abcd", "adc"] {
        let base = serve("/".into(), body.as_bytes().to_vec());
        let response = client.get(base).send().await.unwrap();
        let progress = RefCell::new(Vec::new());
        let message = arch::download(&update, response, |n| progress.borrow_mut().push(n))
            .await
            .unwrap_err();
        if body.len() == 3 {
            assert!(message.contains("SHA-256"));
            assert_eq!(progress.borrow().last(), Some(&3));
        } else {
            assert!(message.contains("大小"));
        }
    }
}

#[tokio::test]
#[ignore = "需要 Arch Linux 与 dist 里的本地发行包，只运行 pacman -Up"]
async fn update_smoke_test_with_local_arch_package() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist");
    let package = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with("-x86_64.pkg.tar.zst")
        })
        .unwrap();
    let filename = package.file_name().into_string().unwrap();
    let version = filename
        .strip_prefix("cestbon-")
        .unwrap()
        .strip_suffix("-x86_64.pkg.tar.zst")
        .unwrap();
    let data = std::fs::read(package.path()).unwrap();
    let checksum = std::fs::read(dir.join(format!("{filename}.sha256"))).unwrap();
    let mut r = release();
    r.tag_name = format!("v{}", version.split_once('-').unwrap().0);
    r.assets[0].name = format!("{filename}.sha256");
    r.assets[1].name = filename.clone();
    r.assets[1].size = data.len() as u64;
    r.assets[1].digest = None;
    let (asset, version) = r.package("0.0.0").unwrap().unwrap();
    let url = serve(format!("/{}/{filename}.sha256", r.tag_name), checksum);
    let client = local_client();
    let update = r.update(&client, asset, version, &url).await.unwrap();
    let url = serve(format!("/{filename}"), data);
    let response = client
        .get(format!("{url}/{filename}"))
        .send()
        .await
        .unwrap();
    let progress = RefCell::new(Vec::new());
    let _verified = arch::download(&update, response, |n| progress.borrow_mut().push(n))
        .await
        .unwrap();
    let progress = progress.into_inner();
    assert!(progress.len() >= 2 && progress.is_sorted());
    assert_eq!(progress.last(), Some(&update.size));
}
