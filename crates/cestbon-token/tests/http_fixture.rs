mod support;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use cestbon_token::{BundleSource, Clock, MAX_BUNDLE_BYTES, TokenError, WebPlayerTokenManager};
use reqwest::Client;

use support::{NOW, bundle, claims, header, jwt};

struct FixedClock;
impl Clock for FixedClock {
    fn unix_seconds(&self) -> Result<u64, TokenError> {
        Ok(NOW)
    }
}

struct LocalBundleSource {
    client: Client,
    url: String,
}

impl BundleSource for LocalBundleSource {
    async fn fetch_bundle(&self) -> Result<String, TokenError> {
        let mut response = self
            .client
            .get(&self.url)
            .send()
            .await
            .map_err(|_| TokenError::Transport)?;
        if !response.status().is_success() {
            return Err(TokenError::HttpStatus {
                status: response.status().as_u16(),
                retry_after: None,
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| TokenError::Transport)? {
            if chunk.len() > MAX_BUNDLE_BYTES.saturating_sub(bytes.len()) {
                return Err(TokenError::BundleTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        String::from_utf8(bytes).map_err(|_| TokenError::Transport)
    }
}

struct Exchange {
    path: &'static str,
    bearer: Option<String>,
    status: u16,
    body: String,
}

fn read_headers(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 512];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut buf).unwrap();
        assert_ne!(read, 0, "request ended before its headers");
        bytes.extend_from_slice(&buf[..read]);
        assert!(bytes.len() <= 32 * 1024);
    }
    String::from_utf8(bytes).unwrap()
}

fn serve(exchanges: Vec<Exchange>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let task = thread::spawn(move || {
        for exchange in exchanges {
            let start = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            start.elapsed() < Duration::from_secs(5),
                            "expected HTTP request did not arrive"
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            };
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let headers = read_headers(&mut stream);
            assert!(headers.starts_with(&format!("GET {} HTTP/1.1\r\n", exchange.path)));
            if let Some(token) = exchange.bearer {
                let expected = format!("Bearer {token}");
                assert!(
                    headers
                        .lines()
                        .any(|line| line.split_once(':').is_some_and(|(key, value)| {
                            key.eq_ignore_ascii_case("authorization") && value.trim() == expected
                        })),
                    "fixture request used an unexpected bearer"
                );
            } else {
                assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            }
            let response = format!(
                "HTTP/1.1 {} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                exchange.status,
                exchange.body.len(),
                exchange.body
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    (base, task)
}

#[tokio::test]
async fn loopback_http_refreshes_the_rejected_bearer_and_retries_once() {
    let old = jwt(&header(), &claims(NOW + 800));
    let new = jwt(&header(), &claims(NOW + 900));
    let (base, server) = serve(vec![
        Exchange {
            path: "/bundle",
            bearer: None,
            status: 200,
            body: bundle(NOW + 800),
        },
        Exchange {
            path: "/catalog",
            bearer: Some(old),
            status: 401,
            body: "rejected".into(),
        },
        Exchange {
            path: "/bundle",
            bearer: None,
            status: 200,
            body: bundle(NOW + 900),
        },
        Exchange {
            path: "/catalog",
            bearer: Some(new),
            status: 200,
            body: "synthetic result".into(),
        },
    ]);
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let source = LocalBundleSource {
        client: client.clone(),
        url: format!("{base}/bundle"),
    };
    let manager = WebPlayerTokenManager::with_clock(source, FixedClock);
    let result = manager
        .request(|token| {
            let client = client.clone();
            let url = format!("{base}/catalog");
            async move {
                let response = client
                    .get(url)
                    .bearer_auth(token.expose_secret())
                    .send()
                    .await
                    .map_err(|_| TokenError::Transport)?;
                if !response.status().is_success() {
                    return Err(TokenError::HttpStatus {
                        status: response.status().as_u16(),
                        retry_after: None,
                    });
                }
                response.text().await.map_err(|_| TokenError::Transport)
            }
        })
        .await;
    server.join().unwrap();
    assert_eq!(result.unwrap(), "synthetic result");
}
