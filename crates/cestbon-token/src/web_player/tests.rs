use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Instant as WallInstant, UNIX_EPOCH};

#[derive(Clone)]
struct Reply {
    path: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    length: Option<usize>,
    delay: Duration,
}

impl Reply {
    fn new(path: &str, content_type: &str, body: impl AsRef<[u8]>) -> Self {
        Self {
            path: path.into(),
            status: 200,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.as_ref().to_vec(),
            length: None,
            delay: Duration::ZERO,
        }
    }
    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
    fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}

fn request_headers(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut data = Vec::new();
    let mut buf = [0; 512];
    while !data.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let read = stream.read(&mut buf).unwrap();
        assert!(read > 0 && data.len() + read <= 32768);
        data.extend_from_slice(&buf[..read]);
    }
    String::from_utf8(data).unwrap()
}

fn serve(replies: Vec<Reply>) -> (Url, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        for reply in replies {
            let start = WallInstant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            start.elapsed() < Duration::from_secs(5),
                            "fixture request was not received"
                        );
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            };
            let request = request_headers(&mut stream);
            assert!(request.starts_with(&format!("GET {} HTTP/1.1\r\n", reply.path)));
            let lower = request.to_ascii_lowercase();
            assert!(!lower.contains("authorization:") && !lower.contains("cookie:"));
            assert!(lower.contains("accept-encoding: gzip, identity"));
            thread::sleep(reply.delay);
            let mut response = format!(
                "HTTP/1.1 {} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n",
                reply.status,
                reply.length.unwrap_or(reply.body.len())
            );
            for (name, value) in reply.headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str("\r\n");
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            if let Err(error) = stream
                .write_all(response.as_bytes())
                .and_then(|_| stream.write_all(&reply.body))
            {
                assert!(matches!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                ));
            }
        }
    });
    (origin, server)
}

fn local_source(origin: Url) -> WebPlayerSource {
    WebPlayerSource {
        page: origin.join("cn/browse").unwrap(),
        origin,
        client: http_client_builder(Duration::from_secs(2))
            .no_proxy()
            .build()
            .unwrap(),
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn discovers_html_attributes_and_ignores_inert_or_external_scripts() {
    let origin = Url::parse(APPLE_ORIGIN).unwrap();
    let page = origin.join("cn/browse").unwrap();
    let html = r#"
        <!-- <script src="comment.js"></script> -->
        <script>const example = "<script src='string.js'>";</script>
        <template><script src="inert.js"></script></template>
        <script type="application/ld+json" src="data.json"></script>
        <script src="https://other.invalid/remote.js"></script>
        <script src="//music.apple.com.attacker.invalid/not.js"></script>
        <base href="/assets/">
        <SCRIPT TYPE=module SRC='main.js?x=1&amp;y=2'></SCRIPT>
        <script src="main.js?x=1&amp;y=2#duplicate"></script>
        <script src=other.js></script>
    "#;
    let urls = discover_scripts(html, &page, &origin).unwrap();
    assert_eq!(
        urls,
        vec![
            origin.join("assets/main.js?x=1&y=2").unwrap(),
            origin.join("assets/other.js").unwrap()
        ]
    );
}

#[test]
fn rejects_foreign_bases_and_counts_only_distinct_trusted_scripts() {
    let origin = Url::parse(APPLE_ORIGIN).unwrap();
    assert_eq!(
        discover_scripts(
            "<base href='https://other.invalid/'><script src=a.js></script>",
            &origin,
            &origin
        )
        .unwrap_err(),
        TokenError::DisallowedOrigin
    );
    assert_eq!(
        discover_scripts(
            "<script src='https://other.invalid/a.js'></script>",
            &origin,
            &origin
        )
        .unwrap_err(),
        TokenError::BundleNotFound
    );
    let html = (0..=MAX_BUNDLES)
        .map(|n| format!("<script src='/{n}.js'></script>"))
        .collect::<String>();
    assert_eq!(
        discover_scripts(&html, &origin, &origin).unwrap_err(),
        TokenError::TooManyBundles
    );
}

#[test]
fn public_constructor_restricts_storefront_and_https_origin() {
    for sf in ["", "../us", "usa", "u1", "us?token=secret"] {
        assert!(matches!(
            WebPlayerSource::new(sf),
            Err(TokenError::InvalidStorefront)
        ));
    }
    let source = WebPlayerSource::new("CN").unwrap();
    assert_eq!(source.page.as_str(), "https://music.apple.com/cn/browse");
    for url in [
        "http://music.apple.com/a.js",
        "https://music.apple.com:444/a.js",
        "https://music.apple.com.evil.invalid/a.js",
        "https://user:password@music.apple.com/a.js",
    ] {
        assert!(!same_origin(&Url::parse(url).unwrap(), &source.origin));
    }
}

#[test]
fn retry_after_accepts_seconds_dates_and_past_dates() {
    let now = UNIX_EPOCH + Duration::from_secs(784111777);
    assert_eq!(
        retry_after(Some(" 12 "), now),
        Some(Duration::from_secs(12))
    );
    assert_eq!(
        retry_after(Some("Sun, 06 Nov 1994 08:49:47 GMT"), now),
        Some(Duration::from_secs(10))
    );
    assert_eq!(
        retry_after(
            Some("Sun, 06 Nov 1994 08:49:37 GMT"),
            now + Duration::from_secs(1)
        ),
        Some(Duration::ZERO)
    );
    assert_eq!(retry_after(Some("invalid"), now), None);
}

#[tokio::test]
async fn follows_trusted_redirects_and_reads_gzip_without_credentials() {
    let html = b"<script type=module src='/assets/main.js'></script><script src='/assets/other.js'></script>";
    let replies = vec![
        Reply::new("/cn/browse", "text/html", b"")
            .status(302)
            .header("Location", "/cn/new"),
        Reply::new("/cn/new", "text/html; charset=utf-8", gzip(html))
            .header("Content-Encoding", "gzip"),
        Reply::new(
            "/assets/main.js",
            "application/javascript",
            gzip(b"const one = 1;"),
        )
        .header("Content-Encoding", "gzip"),
        Reply::new("/assets/other.js", "text/javascript", b"const two = 2;"),
    ];
    let (origin, server) = serve(replies);
    let result = local_source(origin).fetch_bundle().await;
    server.join().unwrap();
    assert_eq!(result.unwrap(), "const one = 1;\nconst two = 2;\n");
}

#[tokio::test]
async fn rejects_a_redirect_before_contacting_the_other_origin() {
    let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
    forbidden.set_nonblocking(true).unwrap();
    let target = format!("http://{}/secret", forbidden.local_addr().unwrap());
    let (origin, server) = serve(vec![
        Reply::new("/cn/browse", "text/html", "")
            .status(302)
            .header("Location", &target),
    ]);
    assert_eq!(
        local_source(origin).fetch_bundle().await.unwrap_err(),
        TokenError::DisallowedOrigin
    );
    server.join().unwrap();
    assert!(forbidden.accept().is_err());
}

#[tokio::test]
async fn redirect_loop_is_bounded() {
    let redirect = Reply::new("/cn/browse", "text/html", "")
        .status(302)
        .header("Location", "/cn/browse");
    let (origin, server) = serve(vec![redirect; MAX_REDIRECTS + 1]);
    assert_eq!(
        local_source(origin).fetch_bundle().await.unwrap_err(),
        TokenError::TooManyRedirects
    );
    server.join().unwrap();
}

#[tokio::test]
async fn errors_never_retain_headers_urls_or_response_body() {
    for status in [401, 403, 429, 503] {
        let marker = "private-response-marker";
        let (origin, server) = serve(vec![
            Reply::new("/cn/browse", "text/html", marker)
                .status(status)
                .header("Retry-After", "12"),
        ]);
        let error = local_source(origin).fetch_bundle().await.unwrap_err();
        assert_eq!(
            error,
            TokenError::HttpStatus {
                status,
                retry_after: Some(Duration::from_secs(12))
            }
        );
        assert!(!format!("{error} {error:?}").contains(marker));
        server.join().unwrap();
    }
}

#[tokio::test]
async fn malformed_pages_and_response_types_fail_explicitly() {
    let cases = [
        (
            Reply::new("/cn/browse", "text/html", "<p>no scripts</p>"),
            TokenError::BundleNotFound,
        ),
        (
            Reply::new("/cn/browse", "application/json", "{}"),
            TokenError::UnexpectedContentType {
                resource: TokenResource::Page,
            },
        ),
        (
            Reply::new("/cn/browse", "text/html", "invalid").header("Content-Encoding", "br"),
            TokenError::InvalidResponseEncoding {
                resource: TokenResource::Page,
            },
        ),
        (
            Reply::new("/cn/browse", "text/html", [255u8]),
            TokenError::InvalidResponseEncoding {
                resource: TokenResource::Page,
            },
        ),
        (
            Reply::new("/cn/browse", "text/html", "invalid gzip")
                .header("Content-Encoding", "gzip"),
            TokenError::InvalidResponseEncoding {
                resource: TokenResource::Page,
            },
        ),
        (
            Reply::new("/cn/browse", "text/html", "").status(302),
            TokenError::InvalidRedirect,
        ),
    ];
    for (reply, expected) in cases {
        let (origin, server) = serve(vec![reply]);
        assert_eq!(
            local_source(origin).fetch_bundle().await.unwrap_err(),
            expected
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn declared_and_decoded_limits_are_enforced() {
    let mut declared = Reply::new("/cn/browse", "text/html", "");
    declared.length = Some(MAX_PAGE_BYTES + 1);
    for reply in [
        declared,
        Reply::new(
            "/cn/browse",
            "text/html",
            gzip(&vec![b'x'; MAX_PAGE_BYTES + 1]),
        )
        .header("Content-Encoding", "gzip"),
    ] {
        let (origin, server) = serve(vec![reply]);
        assert_eq!(
            local_source(origin).fetch_bundle().await.unwrap_err(),
            TokenError::ResponseTooLarge {
                resource: TokenResource::Page
            }
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn truncated_body_and_slow_response_do_not_hang() {
    let mut truncated = Reply::new("/cn/browse", "text/html", "x");
    truncated.length = Some(100);
    let (origin, server) = serve(vec![truncated]);
    assert_eq!(
        local_source(origin).fetch_bundle().await.unwrap_err(),
        TokenError::Transport
    );
    server.join().unwrap();
    let mut slow = Reply::new("/cn/browse", "text/html", "");
    slow.delay = Duration::from_millis(200);
    let (origin, server) = serve(vec![slow]);
    let mut source = local_source(origin);
    source.client = http_client_builder(Duration::from_millis(50))
        .no_proxy()
        .build()
        .unwrap();
    assert_eq!(
        source.fetch_bundle().await.unwrap_err(),
        TokenError::RefreshTimedOut
    );
    server.join().unwrap();
}

#[tokio::test]
async fn javascript_must_have_the_right_type_and_aggregate_budget() {
    let page = Reply::new(
        "/cn/browse",
        "text/html",
        "<script src='/a.js'></script><script src='/b.js'></script>",
    );
    let (origin, server) = serve(vec![
        page.clone(),
        Reply::new("/a.js", "text/html", "not javascript"),
    ]);
    assert_eq!(
        local_source(origin).fetch_bundle().await.unwrap_err(),
        TokenError::UnexpectedContentType {
            resource: TokenResource::Bundle
        }
    );
    server.join().unwrap();
    let first = vec![b'x'; MAX_BUNDLE_BYTES / 2];
    let (origin, server) = serve(vec![
        page,
        Reply::new("/a.js", "text/javascript", gzip(&first)).header("Content-Encoding", "gzip"),
        Reply::new("/b.js", "text/javascript", gzip(&first)).header("Content-Encoding", "gzip"),
    ]);
    assert_eq!(
        local_source(origin).fetch_bundle().await.unwrap_err(),
        TokenError::ResponseTooLarge {
            resource: TokenResource::Bundle
        }
    );
    server.join().unwrap();
}

#[tokio::test]
async fn discovery_source_and_manager_share_one_html_bundle_roundtrip() {
    use crate::{Clock, WebPlayerTokenManager};
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    struct FixedClock;
    impl Clock for FixedClock {
        fn unix_seconds(&self) -> Result<u64, TokenError> {
            Ok(100)
        }
    }
    let raw = format!(
        "{}.{}.{}",
        URL_SAFE_NO_PAD.encode(br#"{"alg":"ES256","typ":"JWT","kid":"WebPlayKid"}"#),
        URL_SAFE_NO_PAD.encode(br#"{"iss":"AMPWebPlay","exp":1000}"#),
        URL_SAFE_NO_PAD.encode([0u8; 64])
    );
    let js = format!("const web = '{raw}';");
    let (origin, server) = serve(vec![
        Reply::new("/cn/browse", "text/html", "<script src='/app.js'></script>"),
        Reply::new("/app.js", "application/javascript", js),
    ]);
    let manager = WebPlayerTokenManager::with_clock(local_source(origin), FixedClock);
    let results = futures_util::future::join_all((0..8).map(|_| manager.web_player_jwt())).await;
    server.join().unwrap();
    for result in results {
        let token = result.unwrap();
        assert_eq!(token.metadata().expires_at, 1000);
        assert!(!format!("{token:?}").contains(&raw));
    }
}
