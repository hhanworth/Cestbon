use super::*;
use std::{io::Write, net::TcpListener, sync::atomic::AtomicUsize};

static NEXT: AtomicUsize = AtomicUsize::new(0);
fn directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cestbon-artwork-cache-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
fn png(red: u8) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([red, 20, 30, 255]),
    ))
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    bytes.into_inner()
}
fn reply(stream: &mut std::net::TcpStream, status: u16, headers: &str, body: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
}
fn http() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(1))
        .build()
        .unwrap()
}
async fn settled(cache: &Arc<ArtworkCache>, url: &Url) {
    let lock = cache.request(url.as_str());
    let _guard = lock.lock().await;
}

#[tokio::test]
async fn shared_requests_and_restart_reuse_disk_without_network() {
    let dir = directory();
    let path = dir.join("artwork.sqlite3");
    let cache = Arc::new(ArtworkCache::new(Some(path.clone())));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/cover", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        crate::test_support::request_headers(&mut stream);
        reply(
            &mut stream,
            200,
            "Cache-Control: max-age=86400\r\nETag: \"one\"\r\n",
            &png(180),
        );
    });
    let client = http();
    let (first, second) = tokio::join!(
        fetch(&client, &cache, url.clone()),
        fetch(&client, &cache, url.clone())
    );
    assert_eq!(first.unwrap(), second.unwrap());
    server.join().unwrap();
    drop(cache);
    let reopened = Arc::new(ArtworkCache::new(Some(path)));
    let cached = fetch(&client, &reopened, url).await.unwrap();
    assert_eq!(&cached.rgba[..4], &[180, 20, 30, 255]);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn stale_pixels_remain_visible_during_conditional_refresh_and_offline() {
    let dir = directory();
    let cache = Arc::new(ArtworkCache::new(Some(dir.join("artwork.sqlite3"))));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/cover", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        for (status, color) in [(200, 90), (304, 90), (200, 190)] {
            let (mut stream, _) = listener.accept().unwrap();
            let headers = crate::test_support::request_headers(&mut stream);
            if status == 304 || color == 190 {
                assert!(
                    headers
                        .to_ascii_lowercase()
                        .contains("if-none-match: \"one\"")
                );
            }
            let body = if status == 304 {
                Vec::new()
            } else {
                png(color)
            };
            reply(
                &mut stream,
                status,
                "Cache-Control: max-age=86400\r\nETag: \"one\"\r\n",
                &body,
            );
        }
    });
    let client = http();
    let first = fetch(&client, &cache, url.clone()).await.unwrap();
    cache.refresh();
    let revision = cache.revision();
    assert_eq!(fetch(&client, &cache, url.clone()).await.unwrap(), first);
    settled(&cache, &url).await;
    assert_eq!(cache.revision(), revision, "304 does not replace pixels");
    cache.refresh();
    let revision = cache.revision();
    assert_eq!(fetch(&client, &cache, url.clone()).await.unwrap(), first);
    settled(&cache, &url).await;
    assert_eq!(cache.revision(), revision + 1);
    let updated = fetch(&client, &cache, url.clone()).await.unwrap();
    assert_eq!(&updated.rgba[..4], &[190, 20, 30, 255]);
    server.join().unwrap();
    cache.refresh();
    assert_eq!(fetch(&client, &cache, url.clone()).await.unwrap(), updated);
    settled(&cache, &url).await;
    assert_eq!(fetch(&client, &cache, url).await.unwrap(), updated);
    drop(cache);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn invalid_refresh_keeps_the_last_valid_image_on_disk() {
    let dir = directory();
    let path = dir.join("artwork.sqlite3");
    let cache = Arc::new(ArtworkCache::new(Some(path.clone())));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/cover", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        crate::test_support::request_headers(&mut stream);
        reply(
            &mut stream,
            200,
            "Cache-Control: max-age=86400\r\n",
            &png(170),
        );
        let (mut stream, _) = listener.accept().unwrap();
        crate::test_support::request_headers(&mut stream);
        reply(&mut stream, 200, "", b"not an image");
    });
    let client = http();
    let first = fetch(&client, &cache, url.clone()).await.unwrap();
    cache.refresh();
    fetch(&client, &cache, url.clone()).await.unwrap();
    settled(&cache, &url).await;
    server.join().unwrap();
    drop(cache);
    let reopened = Arc::new(ArtworkCache::new(Some(path)));
    assert_eq!(fetch(&client, &reopened, url).await.unwrap(), first);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn network_work_is_bounded_and_cancellation_releases_the_waiting_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let (four_sent, four) = tokio::sync::oneshot::channel();
    let (fifth_sent, mut fifth) = tokio::sync::oneshot::channel();
    let server = std::thread::spawn(move || {
        let mut streams = Vec::new();
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            let request = crate::test_support::request_headers(&mut stream);
            streams.push((stream, request));
        }
        four_sent.send(()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let request = crate::test_support::request_headers(&mut stream);
        streams.push((stream, request));
        fifth_sent.send(()).unwrap();
        for (mut stream, request) in streams {
            if !request.starts_with("GET /0 ") {
                reply(
                    &mut stream,
                    200,
                    "Cache-Control: max-age=86400\r\n",
                    &png(100),
                );
            }
        }
    });
    let cache = Arc::new(ArtworkCache::new(None));
    let client = http();
    let mut work = Vec::new();
    for index in 0..4 {
        let cache = cache.clone();
        let client = client.clone();
        let url = Url::parse(&format!("{base}{index}")).unwrap();
        work.push(tokio::spawn(
            async move { fetch(&client, &cache, url).await },
        ));
    }
    four.await.unwrap();
    let last = {
        let cache = cache.clone();
        let url = Url::parse(&format!("{base}4")).unwrap();
        tokio::spawn(async move { fetch(&client, &cache, url).await })
    };
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut fifth)
            .await
            .is_err()
    );
    work.remove(0).abort();
    tokio::time::timeout(std::time::Duration::from_secs(1), fifth)
        .await
        .unwrap()
        .unwrap();
    for request in work {
        request.await.unwrap().unwrap();
    }
    last.await.unwrap().unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn cached_pixels_remain_available_while_revalidation_is_in_flight() {
    let cache = Arc::new(ArtworkCache::new(None));
    let client = http();
    let url = Url::parse("http://127.0.0.1:1/cover").unwrap();
    let cached = Cached {
        pixels: Arc::new(decode_cover(png(190)).unwrap()),
        etag: None,
        modified: None,
        checked_at: now(),
        lifetime: DEFAULT_LIFETIME,
        generation: 0,
        retry_after: 0,
        expired_notified: false,
    };
    cache.store(url.as_str(), cached.clone(), None, true);
    cache.refresh();
    let _request = cache.request(url.as_str()).lock_owned().await;
    let _busy = cache.disk_decoders.acquire_many(4).await.unwrap();
    let image = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        fetch(&client, &cache, url),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(image, cached.thumbnail());
}
