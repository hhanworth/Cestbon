use super::*;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

pub(crate) fn fixture(listener: &TcpListener) -> Client {
    let mut client = Client::new(LibraryAccess {
        application_token: "native-app-fixture".into(),
        music_user_token: "authorized-user-fixture".into(),
    })
    .unwrap();
    client.base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    client
}
fn headers(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(bytes.len() < 8192);
    }
    String::from_utf8(bytes).unwrap()
}
fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    write!(stream,"HTTP/1.1 {status} fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}
#[tokio::test]
async fn synchronization_publishes_real_page_counts_and_retains_catalog_mapping() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let receive = || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = headers(&mut stream);
            let target = request.split_whitespace().nth(1).unwrap();
            let target = Url::parse(&format!("http://fixture{target}")).unwrap();
            let query = target
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            if target.path().ends_with("/playlists") {
                assert!(
                    query["fields[library-playlists]"]
                        .split(',')
                        .any(|name| name == "canEdit")
                );
            }
            if target.path().ends_with("/songs") {
                assert_eq!(
                    query.get("include[library-songs]").map(|v| v.as_ref()),
                    Some("catalog,albums,artists")
                );
                assert_eq!(query["fields[songs]"], "name,artwork");
                assert!(
                    query["fields[library-songs]"]
                        .split(',')
                        .any(|key| key == "artwork")
                );
            }
            let request = request.to_lowercase();
            assert!(request.contains("authorization: bearer native-app-fixture\r\n"));
            assert!(request.contains("music-user-token: authorized-user-fixture\r\n"));
            let resource = target
                .path()
                .strip_prefix("/v1/me/library/")
                .unwrap()
                .to_owned();
            let offset = query.get("offset").map(|v| v.to_string());
            (stream, resource, offset)
        };
        let mut initial = [receive(), receive(), receive()];
        initial.sort_by(|a, b| a.1.cmp(&b.1));
        let [mut albums, mut artists, mut songs] = initial;
        assert_eq!(
            (&*albums.1, &*artists.1, &*songs.1),
            ("albums", "artists", "songs")
        );
        respond(
            &mut songs.0,
            200,
            r#"{"data":[{"id":"i.1","type":"library-songs","attributes":{"name":"甲","artistName":"艺人甲","albumName":"专辑甲","durationInMillis":120000},"relationships":{"albums":{"data":[{"id":"l.a1","type":"library-albums"}]},"artists":{"data":[{"id":"r.a1","type":"library-artists"}]},"catalog":{"data":[{"id":"101","type":"songs","attributes":{"artwork":{"url":"https://is1.mzstatic.com/song/{w}x{h}.jpg"}}}]}}}],"next":"/v1/me/library/songs?offset=1","meta":{"total":2}}"#,
        );
        let (mut second, kind, offset) = receive();
        assert_eq!(kind, "songs");
        assert_eq!(offset.as_deref(), Some("1"));
        respond(
            &mut second,
            200,
            r#"{"data":[{"id":"i.2","type":"library-songs","attributes":{"name":"乙","playParams":{"catalogId":"102"}}}],"meta":{"total":2}}"#,
        );
        respond(
            &mut albums.0,
            200,
            r#"{"data":[{"id":"l.a1","type":"library-albums","attributes":{"name":"专辑甲","artistName":"艺人甲"}}]}"#,
        );
        respond(
            &mut artists.0,
            200,
            r#"{"data":[{"id":"r.a1","type":"library-artists","attributes":{"name":"艺人甲"},"relationships":{"catalog":{"data":[{"type":"artists","id":"701"}]}}}]}"#,
        );
        let (mut playlist, kind, _) = receive();
        assert_eq!(kind, "playlists");
        respond(
            &mut playlist,
            200,
            r#"{"data":[{"id":"p.test","type":"library-playlists","attributes":{"name":"测试列表","canEdit":true}}]}"#,
        );
    });
    let mut progress = Vec::new();
    let mut previews = Vec::new();
    let snapshot = tokio::time::timeout(
        Duration::from_secs(3),
        client.synchronize(|update| {
            if let Some(rows) = update.songs {
                previews.push(rows.len());
            }
            if progress.last() != Some(&update.progress) {
                progress.push(update.progress);
            }
            Ok(())
        }),
    )
    .await
    .expect("首批请求应并行发出")
    .unwrap();
    assert_eq!(snapshot.songs[0].links.album.as_deref(), Some("l.a1"));
    assert_eq!(snapshot.songs[0].links.artist.as_deref(), Some("r.a1"));
    server.join().unwrap();
    assert_eq!(previews, [1, 2]);
    assert_eq!(snapshot.songs.len(), 2);
    assert!(snapshot.playlists[0].can_edit);
    assert_eq!(snapshot.artists[0].catalog_id.as_deref(), Some("701"));
    assert_eq!(
        snapshot.songs[0].track.id().as_str(),
        "apple-music:library-song:i.1"
    );
    assert_eq!(snapshot.songs[0].catalog_song.as_deref(), Some("101"));
    assert_eq!(
        snapshot.songs[0].track.artwork_url(),
        Some("https://is1.mzstatic.com/song/{w}x{h}.jpg")
    );
    assert_eq!(snapshot.songs[1].catalog_song.as_deref(), Some("102"));
    assert_eq!(
        (
            snapshot.albums.len(),
            snapshot.artists.len(),
            snapshot.playlists.len()
        ),
        (1, 1, 1)
    );
    let mut kinds = progress.iter().map(|p| p.kind.unwrap()).collect::<Vec<_>>();
    kinds.dedup();
    assert_eq!(
        kinds,
        [Kind::Songs, Kind::Albums, Kind::Artists, Kind::Playlists]
    );
    let songs = progress
        .iter()
        .filter(|p| p.kind == Some(Kind::Songs))
        .map(|p| (p.pages, p.fetched, p.total))
        .collect::<Vec<_>>();
    assert_eq!(songs, [(0, 0, None), (1, 1, Some(2)), (2, 2, Some(2))]);
}

#[tokio::test]
async fn failed_parallel_page_cancels_its_sibling_without_starting_the_next_pair() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let mut initial = [0; 3].map(|_| {
            let (mut stream, _) = listener.accept().unwrap();
            (headers(&mut stream), stream)
        });
        initial.sort_by(|a, b| a.0.cmp(&b.0));
        let [(_, mut album), (_, _artists), (_, mut song)] = initial;
        respond(&mut album, 503, "");
        let mut byte = [0];
        match song.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("failed pair left an HTTP request running: {result:?}"),
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    let result = tokio::time::timeout(Duration::from_secs(3), client.synchronize(|_| Ok(())))
        .await
        .unwrap();
    assert_eq!(result.err().as_deref(), Some("Apple 资料库返回 HTTP 503"));
    tokio::task::spawn_blocking(move || server.join().unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn playlist_retains_duplicates_unavailable_entries_and_music_video_identity() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(headers(&mut stream).starts_with("GET /v1/me/library/playlists/p.test/tracks?"));
        respond(
            &mut stream,
            200,
            r#"{"data":[{"id":"11","type":"songs","attributes":{"name":"重复"}},{"id":"11","type":"songs","attributes":{"name":"重复"}},{"id":"i.missing","type":"library-songs"},{"id":"v1","type":"library-music-videos","attributes":{"name":"影像","playParams":{"catalogId":"99"}}}]}"#,
        );
    });
    let tracks = client
        .tracks(&PlaylistId::new("apple-music:library-playlist:p.test").unwrap())
        .await
        .unwrap();
    server.join().unwrap();
    assert_eq!(tracks.len(), 4);
    assert_eq!(tracks[0], tracks[1]);
    assert!(tracks[2].catalog_song.is_none());
    assert_eq!(
        tracks[3].track.id().as_str(),
        "apple-music:library-music-video:v1"
    );
    assert!(tracks[3].catalog_song.is_none());
}

#[tokio::test]
async fn pagination_cannot_change_resource_or_repeat_the_offset() {
    for next in [
        "https://other.invalid/v1/me/library/songs?offset=1",
        "/v1/me/library/albums?offset=1",
        "/v1/me/library/songs?offset=0",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = fixture(&listener);
        let body = serde_json::json!({"data":[],"next":next}).to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            headers(&mut stream);
            respond(&mut stream, 200, &body);
        });
        assert!(client.synchronize(|_| Ok(())).await.is_err());
        server.join().unwrap();
    }
}

#[tokio::test]
async fn rejection_has_no_response_body_and_does_not_continue_to_another_collection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let mut connections = [0; 3].map(|_| {
            let (mut stream, _) = listener.accept().unwrap();
            headers(&mut stream);
            stream
        });
        respond(&mut connections[0], 403, "private-user-value");
        (listener, connections)
    });
    let error = match client.synchronize(|_| Ok(())).await {
        Err(error) => error,
        Ok(_) => panic!("请求应被拒绝"),
    };
    assert_eq!(error, "Apple 资料库返回 HTTP 403");
    assert!(!error.contains("private-user-value"));
    let (listener, _connections) = server.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn post(listener: &TcpListener) -> (TcpStream, Url, serde_json::Value) {
    let (mut stream, _) = listener.accept().unwrap();
    let request = headers(&mut stream);
    assert!(request.starts_with("POST "));
    let path = request.split_whitespace().nth(1).unwrap();
    let url = Url::parse(&format!("http://fixture{path}")).unwrap();
    let request = request.to_lowercase();
    assert!(request.contains("authorization: bearer native-app-fixture\r\n"));
    assert!(request.contains("music-user-token: authorized-user-fixture\r\n"));
    let size = request
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |size| size.parse::<usize>().unwrap());
    let body = if size == 0 {
        serde_json::Value::Null
    } else {
        assert!(request.contains("content-type: application/json\r\n"));
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    };
    (stream, url, body)
}

#[tokio::test]
async fn adds_catalog_resources_with_personal_headers_and_accepts_empty_202() {
    use cestbon_domain::CatalogKind;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        for (key, id) in [
            ("ids[songs]", "42"),
            ("ids[albums]", "101"),
            ("ids[playlists]", "pl.123"),
        ] {
            let (mut stream, url, body) = post(&listener);
            assert_eq!(url.path(), "/v1/me/library");
            assert_eq!(
                url.query_pairs().collect::<Vec<_>>(),
                [(key.into(), id.into())]
            );
            assert!(body.is_null());
            respond(&mut stream, 202, "");
        }
    });
    for (kind, id) in [
        (CatalogKind::Song, "42"),
        (CatalogKind::Album, "101"),
        (CatalogKind::Playlist, "pl.123"),
    ] {
        assert!(matches!(
            client
                .write(LibraryWrite::Add {
                    kind,
                    id: id.into()
                })
                .await,
            Ok(Written::Accepted)
        ));
    }
    server.join().unwrap();
}

#[tokio::test]
async fn creates_empty_and_seeded_playlists_and_appends_ordered_occurrences() {
    use serde_json::json;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let rows = json!([{"id":"42", "type":"songs"},{"id":"i.9", "type":"library-songs"},{"id":"42", "type":"songs"}]);
        for seeded in [false, true] {
            let (mut stream, url, body) = post(&listener);
            assert_eq!(url.path(), "/v1/me/library/playlists");
            let mut expected = json!({"attributes":{"name":"测试列表"}});
            if seeded {
                expected["relationships"] = json!({"tracks":{"data": rows}});
            }
            assert_eq!(body, expected);
            respond(
                &mut stream,
                201,
                r#"{"data":[{"id":"p.test","type":"library-playlists","attributes":{"name":"测试列表","canEdit":true}}]}"#,
            );
        }
        let (mut stream, url, body) = post(&listener);
        assert_eq!(url.path(), "/v1/me/library/playlists/p.test/tracks");
        assert_eq!(body, json!({"data":rows}));
        respond(&mut stream, 204, "");
    });
    let tracks = [
        "apple-music:song:42",
        "apple-music:library-song:i.9",
        "apple-music:song:42",
    ]
    .map(|id| TrackId::new(id).unwrap())
    .to_vec();
    let id = PlaylistId::new("apple-music:library-playlist:p.test").unwrap();
    for seed in [vec![], tracks.clone()] {
        let Written::Created(list) = client
            .write(LibraryWrite::Create {
                name: "  测试列表  ".into(),
                tracks: PlaylistSource::Tracks(seed),
            })
            .await
            .unwrap()
        else {
            panic!("未返回新歌单")
        };
        assert_eq!(list.id, id);
        assert!(list.can_edit);
    }
    assert!(
        matches!(client.write(LibraryWrite::Append {playlist: id.clone(), tracks: PlaylistSource::Tracks(tracks)}).await, Ok(Written::Appended(target)) if target == id)
    );
    server.join().unwrap();
}

#[tokio::test]
async fn album_addition_reads_all_pages_before_a_single_ordered_write() {
    use cestbon_domain::CatalogKind;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        for (offset, body) in [
            (
                None,
                r#"{"data":[{"type":"songs","id":"22"},{"type":"songs","id":"11"}],"next":"/v1/catalog/jp/albums/123/tracks?offset=2"}"#,
            ),
            (Some("2"), r#"{"data":[{"type":"songs","id":"22"}]}"#),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let request = headers(&mut stream);
            assert!(request.starts_with("GET /v1/catalog/jp/albums/123/tracks?"));
            let url = Url::parse(&format!(
                "http://fixture{}",
                request.split_whitespace().nth(1).unwrap()
            ))
            .unwrap();
            let cursor = url
                .query_pairs()
                .find(|(key, _)| key == "offset")
                .map(|(_, value)| value);
            assert_eq!(cursor.as_deref(), offset);
            respond(&mut stream, 200, body);
        }
        let (mut stream, url, body) = post(&listener);
        assert_eq!(url.path(), "/v1/me/library/playlists/p.test/tracks");
        assert_eq!(
            body,
            serde_json::json!({"data":[{"id":"22","type":"songs"},{"id":"11","type":"songs"},{"id":"22","type":"songs"}]})
        );
        respond(&mut stream, 204, "");
    });
    let change = LibraryWrite::Append {
        playlist: PlaylistId::new("apple-music:library-playlist:p.test").unwrap(),
        tracks: PlaylistSource::Catalog {
            storefront: "jp".into(),
            kind: CatalogKind::Album,
            id: "123".into(),
        },
    };
    assert!(matches!(
        client.write(change).await,
        Ok(Written::Appended(_))
    ));
    server.join().unwrap();
}

#[tokio::test]
async fn a_failed_library_album_page_never_creates_a_partial_playlist() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        assert!(headers(&mut first).starts_with("GET /v1/me/library/albums/l.1/tracks?"));
        respond(
            &mut first,
            200,
            r#"{"data":[{"type":"library-songs","id":"i.2"}],"next":"/v1/me/library/albums/l.1/tracks?offset=1"}"#,
        );
        let (mut second, _) = listener.accept().unwrap();
        assert!(headers(&mut second).starts_with("GET /v1/me/library/albums/l.1/tracks?"));
        respond(&mut second, 503, "");
        listener
    });
    let change = LibraryWrite::Create {
        name: "新歌单".into(),
        tracks: PlaylistSource::LibraryAlbum("l.1".into()),
    };
    assert_eq!(
        client.write(change).await.err().as_deref(),
        Some("Apple 资料库返回 HTTP 503")
    );
    let listener = server.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn favorites_use_the_personal_favorites_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let server = thread::spawn(move || {
        let (mut stream, url, body) = post(&listener);
        assert_eq!(url.path(), "/v1/me/favorites");
        assert_eq!(
            url.query_pairs().next(),
            Some(("ids[songs]".into(), "42".into()))
        );
        assert!(body.is_null());
        respond(&mut stream, 202, "");
    });
    let change = LibraryWrite::Favorite {
        kind: cestbon_domain::CatalogKind::Song,
        id: "42".into(),
    };
    assert!(matches!(client.write(change).await, Ok(Written::Favorited)));
    server.join().unwrap();
}

#[tokio::test]
async fn invalid_edits_never_post_and_rejected_posts_are_not_replayed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = fixture(&listener);
    let track = TrackId::new("apple-music:song:42").unwrap();
    let playlist = PlaylistId::new("apple-music:library-playlist:p.test").unwrap();
    for change in [
        LibraryWrite::Create {
            name: "  ".into(),
            tracks: PlaylistSource::Tracks(vec![]),
        },
        LibraryWrite::Append {
            playlist: playlist.clone(),
            tracks: PlaylistSource::Tracks(vec![]),
        },
        LibraryWrite::Append {
            playlist,
            tracks: PlaylistSource::Tracks(vec![
                track.clone(),
                TrackId::new("local:/music/demo.mp3").unwrap(),
            ]),
        },
        LibraryWrite::Append {
            playlist: PlaylistId::new("apple-music:library-playlist:../test").unwrap(),
            tracks: PlaylistSource::Tracks(vec![track]),
        },
        LibraryWrite::Add {
            kind: cestbon_domain::CatalogKind::Artist,
            id: "1".into(),
        },
    ] {
        assert!(client.write(change).await.is_err());
    }
    let server = thread::spawn(move || {
        let (mut stream, url, _) = post(&listener);
        assert_eq!(url.path(), "/v1/me/library/playlists");
        respond(&mut stream, 403, "private error body");
        listener
    });
    let error = client
        .write(LibraryWrite::Create {
            name: "拒绝".into(),
            tracks: PlaylistSource::Tracks(vec![]),
        })
        .await
        .err()
        .unwrap();
    assert_eq!(error, "Apple 资料库返回 HTTP 403");
    let listener = server.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
