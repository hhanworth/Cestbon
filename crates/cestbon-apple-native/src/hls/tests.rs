use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

const MASTER: &str = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS="alac"
audio/lossless.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000,CODECS="mp4a.40.5"
heaac.m3u8
#EXT-X-STREAM-INF:CODECS="mp4a.40.2",BANDWIDTH=3000
audio/index.m3u8
"#;

const MEDIA: &str = r#"#EXTM3U
#EXT-X-MAP:URI="track",BYTERANGE="2@0"
#EXT-X-KEY:METHOD=SAMPLE-AES,KEYFORMAT="com.apple.streamingkeydelivery",URI="skd://fixture/a,b"
#EXTINF:1.0,
#EXT-X-BYTERANGE:3@2
track
#EXT-X-KEY:METHOD=SAMPLE-AES,KEYFORMAT="com.apple.streamingkeydelivery",URI="skd://fixture/c"
#EXT-X-MAP:URI="track",BYTERANGE="2@0"
#EXTINF:1.0,
#EXT-X-BYTERANGE:3
track
#EXT-X-MAP:URI="init2"
#EXT-X-KEY:METHOD=NONE
#EXTINF:1.0,
final
#EXT-X-ENDLIST
"#;

struct Reply<'a> {
    path: &'a str,
    range: Option<&'a str>,
    status: u16,
    headers: &'a str,
    body: Vec<u8>,
}

impl<'a> Reply<'a> {
    fn ok(path: &'a str, body: &str) -> Self {
        Self {
            path,
            range: None,
            status: 200,
            headers: "",
            body: body.as_bytes().to_vec(),
        }
    }
    fn range(start: &'a str, returned: &'a str, body: &'a str) -> Self {
        Self {
            path: "/audio/track",
            range: Some(start),
            status: 206,
            headers: returned,
            body: body.as_bytes().to_vec(),
        }
    }
}

fn server(replies: Vec<Reply<'static>>) -> (Url, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/master", listener.local_addr().unwrap())).unwrap();
    let thread = thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(&stream).lines().map(Result::unwrap);
            assert_eq!(
                request.next().unwrap(),
                format!("GET {} HTTP/1.1", reply.path)
            );
            let range = request.take_while(|s| !s.is_empty()).find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("Range")
                    .then(|| value.trim().to_owned())
            });
            assert_eq!(range.as_deref(), reply.range);
            write!(
                stream,
                "HTTP/1.1 {} Test\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
                reply.status,
                reply.headers,
                reply.body.len()
            )
            .unwrap();
            stream.write_all(&reply.body).unwrap();
        }
    });
    (url, thread)
}

fn local_client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap()
}

#[tokio::test]
async fn sequential_ranges_maps_and_key_rotation() {
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply::ok("/audio/index.m3u8", MEDIA),
        Reply::range("bytes=0-1", "Content-Range: bytes 0-1/8\r\n", "ab"),
        Reply::range("bytes=2-4", "Content-Range: bytes 2-4/8\r\n", "cde"),
        Reply::range("bytes=5-7", "Content-Range: bytes 5-7/8\r\n", "fgh"),
        Reply::ok("/audio/init2", "ij"),
        Reply::ok("/audio/final", "kl"),
    ]);
    let mut vod = HlsVod::open_with(local_client(), master, StreamingQuality::HighQuality)
        .await
        .unwrap();
    assert_eq!(vod.codec(), CODEC_AAC);
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ab"))
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media {
            bytes: b"cde",
            offset: 2,
            content_id: Some("skd://fixture/a,b"),
            ..
        })
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media {
            bytes: b"fgh",
            offset: 5,
            content_id: Some("skd://fixture/c"),
            ..
        })
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ij"))
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media {
            bytes: b"kl",
            offset: 0,
            content_id: None,
            ..
        })
    ));
    assert!(vod.next().await.unwrap().is_none());
    worker.join().unwrap();
}

#[tokio::test]
async fn refused_mismatched_and_truncated_ranges_can_retry_same_part() {
    let whole = Reply {
        status: 200,
        ..Reply::range("bytes=0-1", "", "whole")
    };
    let wrong = Reply::range("bytes=0-1", "Content-Range: bytes 1-2/8\r\n", "bc");
    let short = Reply::range("bytes=0-1", "Content-Range: bytes 0-1/8\r\n", "a");
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply::ok("/audio/index.m3u8", MEDIA),
        whole,
        wrong,
        short,
        Reply::range("bytes=0-1", "Content-Range: bytes 0-1/8\r\n", "ab"),
    ]);
    let mut vod = HlsVod::open_with(local_client(), master, StreamingQuality::HighQuality)
        .await
        .unwrap();
    for _ in 0..3 {
        assert!(matches!(vod.next().await, Err(HlsError::Range)));
    }
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ab"))
    ));
    worker.join().unwrap();
}

#[test]
fn rejects_unplayable_or_unsupported_playlists() {
    assert!(matches!(
        audio_variants(
            &MASTER
                .replace("mp4a.40.2", "mp4a.40.29")
                .replace("alac", "ec-3")
        ),
        Err(HlsError::NoSupportedAudio)
    ));
    assert!(matches!(
        parse_vod(&MEDIA.replace("#EXT-X-ENDLIST", "")),
        Err(HlsError::Playlist)
    ));
    assert!(parse_vod(&MEDIA.replace("3@2", "9000000@2")).is_ok());
    assert!(matches!(
        parse_vod(&MEDIA.replace("3@2", "18446744073709551615@2")),
        Err(HlsError::Range)
    ));
    assert!(matches!(
        parse_vod(&MEDIA.replace("3@2", "3")),
        Err(HlsError::Range)
    ));
    assert!(matches!(
        parse_vod(&MEDIA.replace("com.apple.streamingkeydelivery", "identity")),
        Err(HlsError::Protection)
    ));
}

#[tokio::test]
async fn bounds_non_range_body_and_reports_http_status() {
    let (base, server) = server(vec![
        Reply::ok("/master", "abc"),
        Reply {
            status: 403,
            ..Reply::ok("/master", "fixture")
        },
    ]);
    let mut out = Vec::new();
    assert_eq!(
        fetch(&local_client(), base.clone(), None, &mut out, 2).await,
        Err(HlsError::TooLarge)
    );
    assert_eq!(
        fetch(&local_client(), base, None, &mut out, 2).await,
        Err(HlsError::Http(403))
    );
    server.join().unwrap();
}

#[tokio::test]
async fn seek_downloads_target_fragment_with_its_initialization() {
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply::ok("/audio/index.m3u8", MEDIA),
        Reply::range("bytes=0-1", "Content-Range: bytes 0-1/8\r\n", "ab"),
        Reply::range("bytes=5-7", "Content-Range: bytes 5-7/8\r\n", "fgh"),
        Reply::ok("/audio/init2", "ij"),
        Reply::ok("/audio/final", "kl"),
    ]);
    let mut vod = HlsVod::open_with(local_client(), master, StreamingQuality::HighQuality)
        .await
        .unwrap();
    vod.seek(1_500_000);
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ab"))
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media {
            bytes: b"fgh",
            offset: 5,
            ..
        })
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ij"))
    ));
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media { bytes: b"kl", .. })
    ));
    assert!(vod.next().await.unwrap().is_none());
    worker.join().unwrap();
}

#[tokio::test]
async fn next_fragment_finishes_download_while_current_fragment_is_consumed() {
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply::ok("/audio/index.m3u8", MEDIA),
        Reply::range("bytes=0-1", "Content-Range: bytes 0-1/8\r\n", "ab"),
        Reply::range("bytes=2-4", "Content-Range: bytes 2-4/8\r\n", "cde"),
    ]);
    let mut vod = HlsVod::open_with(local_client(), master, StreamingQuality::HighQuality)
        .await
        .unwrap();
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"ab"))
    ));
    // 未调用第二次 next。服务端仍应收到并完成下一分片请求。
    tokio::time::timeout(Duration::from_secs(2), async {
        while !worker.is_finished() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Media { bytes: b"cde", .. })
    ));
    drop(vod);
    worker.join().unwrap();
}

#[test]
fn seek_at_map_change_retains_new_map_and_decode_preroll() {
    let entries = parse_vod(MEDIA).unwrap();
    let mut vod = HlsVod {
        client: local_client(),
        base: Url::parse("http://localhost/").unwrap(),
        codec: CODEC_ALAC,
        entries,
        cursor: 0,
        first_media: false,
        prefix: None,
        buffer: Arc::default(),
        recent: Arc::default(),
        pending: None,
        prepared_init: None,
    };
    vod.seek(2_500_000);
    assert_eq!(vod.entries.len(), 2);
    assert!(matches!(&vod.entries[0], Entry::Init(resource) if &*resource.uri == "init2"));
    assert!(matches!(
        &vod.entries[1],
        Entry::Media {
            end_us: 3_000_000,
            ..
        }
    ));
}

#[tokio::test]
async fn transient_failure_retries_the_same_lossless_rendition_only_once() {
    let failure = || Reply {
        status: 503,
        ..Reply::ok("/audio/lossless.m3u8", "unavailable")
    };
    let (master, worker) = server(vec![Reply::ok("/master", MASTER), failure(), failure()]);
    assert!(matches!(
        HlsVod::open_with(local_client(), master, StreamingQuality::HiResLossless).await,
        Err(HlsError::Http(503))
    ));
    worker.join().unwrap();
}

#[tokio::test]
async fn failed_alac_request_does_not_switch_to_aac() {
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply {
            status: 403,
            ..Reply::ok("/audio/lossless.m3u8", "unavailable")
        },
    ]);
    assert!(matches!(
        HlsVod::open_with(local_client(), master, StreamingQuality::Lossless).await,
        Err(HlsError::Http(403))
    ));
    worker.join().unwrap();
}

fn alac_init(bits: u8, rate: u32) -> Vec<u8> {
    fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        [
            &((payload.len() + 8) as u32).to_be_bytes()[..],
            kind,
            payload,
        ]
        .concat()
    }
    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }
    let mut cookie = vec![0; 24];
    cookie[..4].copy_from_slice(&4096u32.to_be_bytes());
    cookie[5] = bits;
    cookie[9] = 2;
    cookie[20..].copy_from_slice(&rate.to_be_bytes());
    let alac = atom(b"alac", &[words(&[0]), cookie].concat());
    let entry = atom(b"alac", &[vec![0; 28], alac].concat());
    let stsd = atom(b"stsd", &[words(&[0, 1]), entry].concat());
    let minf = atom(b"minf", &atom(b"stbl", &stsd));
    let mdhd = atom(b"mdhd", &words(&[0, 0, 0, rate]));
    let hdlr = atom(b"hdlr", &[&[0; 8][..], b"soun"].concat());
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    let tkhd = atom(b"tkhd", &words(&[0, 0, 0, 7]));
    let trak = atom(b"trak", &[tkhd, mdia].concat());
    let mvex = atom(b"mvex", &atom(b"trex", &words(&[0, 7, 1, 4096, 0, 0])));
    atom(b"moov", &[trak, mvex].concat())
}

const CANDIDATE_MEDIA: &str =
    "#EXTM3U\n#EXT-X-MAP:URI=\"init\"\n#EXTINF:1.0,\nmedia\n#EXT-X-ENDLIST\n";

#[tokio::test]
async fn tiers_select_actual_pcm_format_regardless_of_order_and_reuse_selected_init() {
    let candidates = [
        ("/cd", 16, 44100),
        ("/depth", 24, 44100),
        ("/lossless", 24, 48000),
        ("/hires", 24, 192000),
    ];
    for reverse in [false, true] {
        let mut candidates = candidates.to_vec();
        if reverse {
            candidates.reverse();
        }
        let master = format!(
            "#EXTM3U\n#EXT-X-STREAM-INF:CODECS=\"mp4a.40.2\",BANDWIDTH=500000,AVERAGE-BANDWIDTH=128000\n/low-aac\n#EXT-X-STREAM-INF:CODECS=\"mp4a.40.2\",BANDWIDTH=280000,AVERAGE-BANDWIDTH=256000\n/aac\n{}",
            candidates
                .iter()
                .map(|(path, _, _)| format!(
                    "#EXT-X-STREAM-INF:CODECS=\"alac\",BANDWIDTH=1000000\n{path}\n"
                ))
                .collect::<String>()
        );
        for quality in [
            StreamingQuality::HighQuality,
            StreamingQuality::Lossless,
            StreamingQuality::HiResLossless,
        ] {
            let mut replies = vec![Reply::ok("/master", &master)];
            if quality == StreamingQuality::HighQuality {
                replies.push(Reply::ok("/aac", CANDIDATE_MEDIA));
            } else {
                for &(path, bits, rate) in &candidates {
                    replies.push(Reply::ok(path, CANDIDATE_MEDIA));
                    replies.push(Reply {
                        body: alac_init(bits, rate),
                        ..Reply::ok("/init", "")
                    });
                }
                replies.push(Reply::ok("/media", "pcm"));
            }
            let (master, worker) = server(replies);
            let mut selected = HlsVod::open_with(local_client(), master, quality)
                .await
                .unwrap();
            if quality == StreamingQuality::HighQuality {
                assert_eq!(selected.codec(), CODEC_AAC);
                assert_eq!(selected.base.path(), "/aac");
            } else {
                assert_eq!(selected.codec(), CODEC_ALAC);
                let HlsPart::Init(init) = selected.next().await.unwrap().unwrap() else {
                    panic!("missing initialization")
                };
                let track = AudioTrack::parse(init).unwrap();
                let desc = track.common_description().unwrap();
                assert_eq!(desc.bits_per_sample, 24);
                assert_eq!(
                    desc.sample_rate,
                    if quality == StreamingQuality::Lossless {
                        48000
                    } else {
                        192000
                    }
                );
                assert!(matches!(
                    selected.next().await.unwrap(),
                    Some(HlsPart::Media { bytes: b"pcm", .. })
                ));
            }
            worker.join().unwrap();
        }
    }
}

#[tokio::test]
async fn lossless_uses_lower_available_format_then_aac_without_upsampling() {
    for (bits, rate, expected_codec) in [
        (16, 44100, CODEC_ALAC),
        (24, 96000, CODEC_AAC),
        (32, 48000, CODEC_AAC),
    ] {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:CODECS=\"alac\"\nalac\n#EXT-X-STREAM-INF:CODECS=\"mp4a.40.2\"\naac\n";
        let mut replies = vec![
            Reply::ok("/master", master),
            Reply::ok("/alac", CANDIDATE_MEDIA),
            Reply {
                body: alac_init(bits, rate),
                ..Reply::ok("/init", "")
            },
        ];
        if expected_codec == CODEC_AAC {
            replies.push(Reply::ok("/aac", CANDIDATE_MEDIA));
        }
        let (master, worker) = server(replies);
        let selected = HlsVod::open_with(local_client(), master, StreamingQuality::Lossless)
            .await
            .unwrap();
        assert_eq!(selected.codec(), expected_codec);
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn malformed_alac_and_missing_aac_are_explicit_failures() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:CODECS=\"alac\"\nalac\n";
    let (url, worker) = server(vec![Reply::ok("/master", master)]);
    assert!(matches!(
        HlsVod::open_with(local_client(), url, StreamingQuality::HighQuality).await,
        Err(HlsError::NoSupportedAudio)
    ));
    worker.join().unwrap();
    let (url, worker) = server(vec![
        Reply::ok("/master", master),
        Reply::ok("/alac", CANDIDATE_MEDIA),
        Reply::ok("/init", "not mp4"),
    ]);
    assert!(matches!(
        HlsVod::open_with(local_client(), url, StreamingQuality::HiResLossless).await,
        Err(HlsError::Playlist)
    ));
    worker.join().unwrap();
}

#[tokio::test]
async fn unsupported_alac_is_skipped_and_depth_precedes_sample_rate() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:CODECS=\"alac\"\nunsupported\n#EXT-X-STREAM-INF:CODECS=\"alac\"\nrate\n#EXT-X-STREAM-INF:CODECS=\"alac\"\ndepth\n";
    let mut replies = vec![Reply::ok("/master", master)];
    for (path, bits, rate) in [
        ("/unsupported", 32, 48000),
        ("/rate", 16, 48000),
        ("/depth", 24, 44100),
    ] {
        replies.push(Reply::ok(path, CANDIDATE_MEDIA));
        replies.push(Reply {
            body: alac_init(bits, rate),
            ..Reply::ok("/init", "")
        });
    }
    let (master, worker) = server(replies);
    let selected = HlsVod::open_with(local_client(), master, StreamingQuality::Lossless)
        .await
        .unwrap();
    assert_eq!(selected.codec(), CODEC_ALAC);
    assert_eq!(selected.base.path(), "/depth");
    worker.join().unwrap();
}

#[tokio::test]
async fn media_larger_than_eight_mib_plays_with_bounded_range() {
    let size = 9 * 1024 * 1024;
    let playlist = format!(
        "#EXTM3U\n#EXT-X-MAP:URI=\"track\",BYTERANGE=\"1@0\"\n#EXTINF:10.0,\n#EXT-X-BYTERANGE:{size}@1\ntrack\n#EXT-X-ENDLIST\n"
    );
    let (master, worker) = server(vec![
        Reply::ok("/master", MASTER),
        Reply::ok("/audio/index.m3u8", &playlist),
        Reply::range("bytes=0-0", "Content-Range: bytes 0-0/9437185\r\n", "i"),
        Reply {
            body: vec![0x5a; size],
            ..Reply::range(
                "bytes=1-9437184",
                "Content-Range: bytes 1-9437184/9437185\r\n",
                "",
            )
        },
    ]);
    let mut vod = HlsVod::open_with(local_client(), master, StreamingQuality::HighQuality)
        .await
        .unwrap();
    assert!(matches!(
        vod.next().await.unwrap(),
        Some(HlsPart::Init(b"i"))
    ));
    let Some(HlsPart::Media { bytes, offset, .. }) = vod.next().await.unwrap() else {
        panic!("missing media")
    };
    assert_eq!(bytes.len(), size);
    assert_eq!((bytes[0], bytes[size - 1], offset), (0x5a, 0x5a, 1));
    assert!(vod.next().await.unwrap().is_none());
    worker.join().unwrap();
}

#[tokio::test]
async fn oversize_ranges_fail_before_request_with_separate_init_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    for (length, limit) in [
        (9 * 1024 * 1024, INIT_LIMIT),
        (MEDIA_LIMIT + 1, MEDIA_LIMIT),
    ] {
        let range = ByteRange {
            start: 0,
            end: length as u64 - 1,
        };
        let mut out = Vec::new();
        assert_eq!(
            fetch(&local_client(), base.clone(), Some(range), &mut out, limit).await,
            Err(HlsError::TooLarge)
        );
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        assert!(out.is_empty());
    }
    let entries = parse_vod("#EXTM3U\n#EXT-X-MAP:URI=\"init\",BYTERANGE=\"9437184@0\"\n#EXTINF:1.0,\nmedia\n#EXT-X-ENDLIST\n").unwrap();
    let mut vod = HlsVod {
        client: local_client(),
        base,
        codec: CODEC_AAC,
        entries,
        cursor: 0,
        first_media: false,
        prefix: None,
        buffer: Arc::default(),
        recent: Arc::default(),
        pending: None,
        prepared_init: None,
    };
    assert!(matches!(vod.next().await, Err(HlsError::TooLarge)));
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn recent_parts_match_byte_ranges_and_evict_least_recently_used() {
    let mut recent = RecentParts::default();
    let part = |i| Resource {
        uri: "media.mp4".into(),
        range: Some(ByteRange {
            start: i,
            end: i + 1,
        }),
    };
    for i in 1..=3 {
        recent.insert(part(i), Arc::new(vec![i as u8]));
    }
    let a = recent.get(&part(1)).unwrap();
    recent.insert(part(4), Arc::new(vec![4]));
    assert!(recent.get(&part(2)).is_none());
    assert!(Arc::ptr_eq(&a, &recent.get(&part(1)).unwrap()));
    assert!(recent.get(&part(5)).is_none());
}

#[tokio::test]
async fn first_media_exposes_prefix_before_eof_and_only_caches_complete_ranges() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (resume, wait) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        while !line.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut line).unwrap() > 0);
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 524288\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        stream.write_all(&vec![7; 262144]).unwrap();
        wait.recv_timeout(Duration::from_secs(4)).unwrap();
        stream.write_all(&vec![8; 262144]).unwrap();
    });
    let index = HlsVod {
        client: local_client(),
        base: url,
        codec: CODEC_ALAC,
        entries: vec![Entry::Media {
            resource: Resource {
                uri: "/file".into(),
                range: None,
            },
            end_us: 2_000_000,
            content_id: None,
        }],
        cursor: 0,
        first_media: false,
        prefix: None,
        buffer: Arc::default(),
        recent: Arc::default(),
        pending: None,
        prepared_init: None,
    };
    let mut reader = index.at(0);
    let Some(HlsPart::Media { bytes, total, .. }) =
        tokio::time::timeout(Duration::from_secs(3), reader.next())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!()
    };
    assert_eq!((bytes.len(), total), (262144, 524288));
    assert!(index.recent.lock().unwrap().0.is_empty());
    resume.send(()).unwrap();
    let Some(HlsPart::Media { bytes, total, .. }) = reader.next().await.unwrap() else {
        panic!()
    };
    assert_eq!(bytes.len(), total);
    assert_eq!((bytes[262143], bytes[262144]), (7, 8));
    assert!(reader.next().await.unwrap().is_none());
    server.join().unwrap();
    let mut seek = index.at(600_000);
    let Some(HlsPart::Media { bytes, total, .. }) = seek.next().await.unwrap() else {
        panic!()
    };
    assert_eq!((bytes.len(), total), (524288, 524288));
}
