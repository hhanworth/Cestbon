use super::*;
use serde_json::json;

fn page(sections: Value) -> String {
    format!(
        "<html><script type=\"application/json\" id=\"serialized-server-data\">{}</script></html>",
        json!({"data":[{"data":{"sections":sections}}]})
    )
}

#[test]
fn public_page_preserves_editorial_order_navigation_and_image_aspect() {
    let html = page(json!([
        {"id":"categories","itemKind":"brickLockup","header":{"item":{"titleLink":{"title":"类别浏览"}}},"items":[
            {"id":"category-a","title":"类别甲","contentDescriptor":{"kind":"appleCurator","identifiers":{"storeAdamID":"101"},"url":"https://music.apple.com/cn/curator/example/101"},"artwork":{"dictionary":{"url":"https://is1-ssl.mzstatic.com/image/thumb/fixture/{w}x{h}{c}.{f}"}}}
        ]},
        {"id":"songs","itemKind":"trackLockup","header":{"item":{"titleLink":{"title":"新歌精选","url":"https://music.apple.com/cn/room/102"}}},"items":[
            {"id":"song-a","title":"歌曲甲","subtitleLinks":[{"title":"艺人甲"}],"contentDescriptor":{"kind":"song","identifiers":{"storeAdamID":"202"}}},
            {"id":"song-b","title":"歌曲乙","contentDescriptor":{"kind":"song","identifiers":{"storeAdamID":"201"}}}
        ]},
        {"id":"video","itemKind":"squareLockup","items":[{"id":"mv","title":"视频","contentDescriptor":{"kind":"musicVideo","identifiers":{"storeAdamID":"99"}}}]}
    ]));
    let result = web_page(&html).unwrap();
    assert_eq!(result.sections.len(), 2);
    assert_eq!(result.sections[0].title, "类别浏览");
    assert_eq!(
        result.sections[0].items[0].external_url.as_deref(),
        Some("https://replay.music.apple.com/")
    );
    let category = &result.sections[0].items[1];
    assert!(category.resource.is_none());
    assert!(category.page_url.as_ref().unwrap().ends_with("/101"));
    assert!(
        category
            .artwork_url
            .as_ref()
            .unwrap()
            .ends_with("640x360sr.jpg")
    );
    let songs = &result.sections[1];
    assert_eq!(songs.layout, FeedLayout::Tracks);
    assert_eq!(
        songs.more_url.as_deref(),
        Some("https://music.apple.com/cn/room/102")
    );
    assert_eq!(
        songs
            .items
            .iter()
            .map(|c| c.title.as_str())
            .collect::<Vec<_>>(),
        ["歌曲甲", "歌曲乙"]
    );
    let track = songs.items[0]
        .resource
        .as_ref()
        .unwrap()
        .track
        .as_ref()
        .unwrap();
    assert_eq!(track.id().as_str(), "apple-music:song:202");
    assert_eq!(track.artist(), Some("艺人甲"));
}

#[test]
fn radio_episodes_and_personal_stations_retain_identity_and_share_links() {
    let mut result=web_page(&page(json!([{"id":"episodes","itemKind":"horizontalLockup","items":[
        {"id":"episode-1","title":"音乐故事","contentDescriptor":{"kind":"radioStation","identifiers":{"storeAdamID":"ra.81"},"url":"https://music.apple.com/cn/station/music/ra.81"}}
    ]}]))).unwrap();
    assert_eq!(result.sections[0].layout, FeedLayout::Tracks);
    assert_eq!(
        result.sections[0].items[0]
            .resource
            .as_ref()
            .unwrap()
            .external_id,
        "ra.81"
    );
    let card=catalog_card(&json!({"id":"ra.u-test","type":"stations","attributes":{"name":"个人电台","url":"https://music.apple.com/cn/station/me/ra.u-test"}}),"station",FeedLayout::Shelf).unwrap();
    insert_personal_station(&mut result, card.clone());
    insert_personal_station(&mut result, card);
    assert_eq!(result.sections.len(), 2);
    assert_eq!(result.sections[1].items.len(), 1);
    assert_eq!(
        result.sections[1].items[0].share_url.as_deref(),
        Some("https://music.apple.com/cn/station/me/ra.u-test")
    );
}

#[test]
fn schema_failure_is_not_an_empty_recommendation_page() {
    assert!(web_page("<html>unavailable</html>").is_err());
    assert!(web_page(&page(json!({}))).is_err());
    assert!(personal_recommendations(json!({"errors":[]})).is_err());
    assert!(web_page(&page(json!([]))).unwrap().sections.is_empty());
}

#[test]
fn grouped_personal_recommendations_and_history_preserve_resource_identity() {
    let value = json!({"data":[{"id":"group","type":"personal-recommendation","relationships":{"recommendations":{"data":[
        {"id":"mixes","type":"personal-recommendation","attributes":{"title":{"stringForDisplay":"为你精选"}},"relationships":{"contents":{"data":[
            {"id":"pl.fixture","type":"playlists","attributes":{"name":"精选歌单","curatorName":"Apple Music"}},
            {"id":"12","type":"albums","attributes":{"name":"专辑甲","artistName":"艺人甲"}}
        ]}}}
    ]}}}]});
    let result = personal_recommendations(value).unwrap();
    assert_eq!(result.sections.len(), 1);
    assert_eq!(result.sections[0].title, "为你精选");
    assert_eq!(result.sections[0].layout, FeedLayout::Portrait);
    assert_eq!(
        result.sections[0].items[0]
            .resource
            .as_ref()
            .unwrap()
            .external_id,
        "pl.fixture"
    );
    let recent = recently_played(json!({"data":[{"id":"23","type":"songs","attributes":{"name":"歌曲甲","durationInMillis":123000}}]})).unwrap();
    assert_eq!(
        recent.items[0]
            .resource
            .as_ref()
            .unwrap()
            .track
            .as_ref()
            .unwrap()
            .duration(),
        Some(Duration::from_secs(123))
    );
}

#[test]
fn recommendation_history_is_reused_with_original_keys_and_larger_legacy_shelf_wins() {
    let songs: Vec<_> = (0..12).map(|i| json!({"id":i.to_string(), "type":"albums", "attributes":{"name":format!("专辑 {i}")}})).collect();
    for title in ["最近播放", "Recently Played"] {
        let mut result = personal_recommendations(json!({"data":[
            {"id":"mixes","attributes":{"title":{"stringForDisplay":"为你精选"}}, "relationships":{"contents":{"data":[{"id":"pl.mix","type":"playlists","attributes":{"name":"精选歌单"}}]}}},
            {"id":"history-albums","attributes":{"title":{"stringForDisplay":title}},"relationships":{"contents":{"data":songs}}}
        ]})).unwrap();
        assert_eq!(result.sections[1].id, RECENT_ID);
        assert_eq!(result.sections[1].items.len(), 12);
        assert_eq!(result.sections[1].items[0].key, "history-albums/0");
        result.sections[1].id = "history-albums".into();
        result
            .sections
            .insert(1, recently_played(json!({"data":songs[..10]})).unwrap());
        normalize_recent(&mut result);
        assert_eq!(result.sections.len(), 2);
        assert_eq!(result.sections[1].id, RECENT_ID);
        assert_eq!(result.sections[1].items.len(), 12);
        assert_eq!(result.sections[1].items[11].key, "history-albums/11");
    }
}

#[test]
fn category_navigation_only_uses_music_page_links() {
    assert!(page_url("https://music.apple.com/cn/room/123").is_some());
    for url in [
        "https://example.org/cn/room/123",
        "https://music.apple.com/cn/album/123",
        "http://music.apple.com/cn/room/123",
    ] {
        assert!(page_url(url).is_none());
    }
}

#[test]
fn category_page_keeps_every_official_entry_and_distinguishes_external_pages() {
    let categories: Vec<_> = (0..70).map(|id| json!({
        "id":format!("category-{id}"),"title":format!("分类{id}"),
        "contentDescriptor":{"kind":"appleCurator","identifiers":{"storeAdamID":id.to_string()},
            "url":format!("https://music.apple.com/cn/curator/example/{id}")}
    })).chain(std::iter::once(json!({
        "id":"videos","title":"音乐视频","contentDescriptor":{"kind":"page","identifiers":{"storeAdamID":"170872"},
            "url":"https://itunes.apple.com/WebObjects/MZStore.woa/wa/viewGrouping?cc=cn&id=170872"}
    }))).collect();
    let result = web_page(&page(
        json!([{"id":"browse","itemKind":"brickLockup","items":categories}]),
    ))
    .unwrap();
    let items = &result.sections[0].items;
    assert_eq!(items.len(), 72);
    assert_eq!(items[0].key, "apple-music-replay");
    assert_eq!(items[70].title, "分类69");
    assert_eq!(items[71].title, "音乐视频");
    assert!(
        items[71]
            .external_url
            .as_ref()
            .unwrap()
            .starts_with("https://itunes.apple.com/")
    );
    assert!(items[71].resource.is_none());
}

#[test]
fn portrait_recommendations_use_editorial_poster_while_shelves_keep_the_square_cover() {
    let value = json!({"id":"pl.pm-test","type":"playlists","attributes":{
        "name":"音乐新发现",
        "artwork":{"width":4320,"height":1080,"url":"https://is1-ssl.mzstatic.com/square/{w}x{h}cc.jpg"},
        "editorialArtwork":{"superHeroTall":{"width":1680,"height":2240,"url":"https://is1-ssl.mzstatic.com/poster/{w}x{h}{c}.{f}"}}
    }});
    let portrait = catalog_card(&value, "personal", FeedLayout::Portrait).unwrap();
    assert_eq!(
        portrait.artwork_url.as_deref(),
        Some("https://is1-ssl.mzstatic.com/poster/600x800sr.jpg")
    );
    assert_eq!(
        portrait.resource.unwrap().artwork_url.as_deref(),
        Some("https://is1-ssl.mzstatic.com/square/512x512cc.jpg")
    );
    let shelf = catalog_card(&value, "recent", FeedLayout::Shelf).unwrap();
    assert_eq!(
        shelf.artwork_url.as_deref(),
        Some("https://is1-ssl.mzstatic.com/square/512x512cc.jpg")
    );
}

#[test]
fn public_hero_keeps_a_square_resource_cover_for_its_detail_page() {
    let item = json!({"id":"hero","title":"精选歌单","contentDescriptor":{"kind":"playlist","identifiers":{"storeAdamID":"pl.example"}},"artwork":{"dictionary":{"url":"https://is1-ssl.mzstatic.com/image/thumb/fixture/{w}x{h}{c}.{f}"}}});
    let card = web_card(&item, FeedLayout::Hero).unwrap();
    assert!(card.artwork_url.unwrap().ends_with("960x640sr.jpg"));
    assert!(
        card.resource
            .unwrap()
            .artwork_url
            .unwrap()
            .ends_with("512x512sr.jpg")
    );
}

#[test]
fn partial_personal_home_keeps_missing_recent_and_only_matching_portrait_artwork() {
    let item =
        |id: &str| {
            catalog_card(&json!({"id":id,"type":"playlists","attributes":{
        "name":"歌单", "artwork":{"url":"https://is1-ssl.mzstatic.com/square/{w}x{h}cc.jpg"}
    }}), "mixes", FeedLayout::Portrait).unwrap()
        };
    let home = || FeedPage {
        sections: vec![FeedSection {
            layout: FeedLayout::Portrait,
            items: vec![item("pl.a"), item("pl.b"), item("pl.c")],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut previous = home();
    previous.sections[0].items[0].artwork_url = Some("poster-a".into());
    previous.sections[0].items[0].subtitle = "专属推荐".into();
    previous.sections[0].items[0].description = "艺人甲、艺人乙".into();
    previous.sections[0].items[1].artwork_url = Some("poster-b".into());
    previous.sections.push(FeedSection {
        id: "recently-played".into(),
        items: vec![item("pl.recent")],
        ..Default::default()
    });
    let mut updated = home();
    updated.sections[0].items.reverse();
    updated.personalization_error = Some(CatalogFailure::TimedOut);
    updated.sections[0].items[1].artwork_url = Some("new-poster-b".into());
    merge_personal(&mut updated, Err(CatalogFailure::TimedOut), Some(&previous));
    assert_eq!(updated.sections[0].items[2].subtitle, "专属推荐");
    assert_eq!(updated.sections[0].items[2].description, "艺人甲、艺人乙");
    assert_eq!(
        updated.sections[0].items[2].artwork_url.as_deref(),
        Some("poster-a")
    );
    assert_eq!(
        updated.sections[0].items[1].artwork_url.as_deref(),
        Some("new-poster-b")
    );
    assert_eq!(
        updated.sections[0].items[0].artwork_url,
        item("pl.c").artwork_url
    );
    assert_eq!(updated.sections[1], previous.sections[1]);
    let mut without_history = home();
    merge_personal(
        &mut without_history,
        Ok(FeedSection::default()),
        Some(&previous),
    );
    assert_eq!(
        without_history.sections.len(),
        1,
        "a successful empty history clears previous history"
    );
    let mut fresh = home();
    fresh.personalization_error = Some(CatalogFailure::TimedOut);
    let new_history = FeedSection {
        id: "recently-played".into(),
        items: vec![item("pl.new")],
        ..Default::default()
    };
    merge_personal(&mut fresh, Ok(new_history.clone()), Some(&previous));
    assert_eq!(fresh.sections[1], new_history);
    assert_eq!(
        fresh.sections[0].items[0].artwork_url.as_deref(),
        Some("poster-a")
    );
    let mut rejected = home();
    rejected.personalization_error = Some(CatalogFailure::Unauthorized);
    merge_personal(&mut rejected, Err(CatalogFailure::TimedOut), None);
    assert_eq!(
        rejected.personalization_error,
        Some(CatalogFailure::Unauthorized)
    );
}

#[test]
fn personal_poster_caption_uses_featured_artists_without_changing_playlist_credits() {
    let playlist = json!({"id":"pl.pm-test","type":"playlists","attributes":{
        "name":"音乐新发现", "curatorName":"资料库用户", "description":{"standard":"每周更新"}
    }, "views":{"featured-artists":{"data":[{"attributes":{"name":"甲"}},{"attributes":{"name":"乙"}}]}}});
    let mut card = catalog_card(&playlist, "personal", FeedLayout::Portrait).unwrap();
    let original = card.resource.clone();
    apply_portrait(&mut card, &playlist);
    assert_eq!(card.subtitle, "专属推荐");
    assert_eq!(card.description, "甲、乙");
    assert_eq!(card.resource, original);
}

#[test]
fn personal_mixes_keep_portraits_below_the_first_section_and_history_stays_square() {
    let item = json!({"id":"pl.pm-mix","type":"playlists","attributes":{"name":"音乐新发现"}});
    let sections = ["精选推荐", "最近播放", "专属推荐歌单"].map(|title| {
        json!({
            "id":title, "attributes":{"title":{"stringForDisplay":title}},
            "relationships":{"contents":{"data":[item]}}
        })
    });
    let page = personal_recommendations(json!({"data":sections})).unwrap();
    assert_eq!(page.sections[0].layout, FeedLayout::Portrait);
    assert_eq!(page.sections[1].layout, FeedLayout::Shelf);
    assert_eq!(page.sections[2].layout, FeedLayout::Portrait);
}

#[test]
fn radio_prefers_subscriber_programs_and_keeps_editorial_art_separate_from_the_station() {
    let station = json!({"id":"ra.21","type":"stations","attributes":{"name":"节目甲","artwork":{"url":"https://is1-ssl.mzstatic.com/cover/{w}x{h}{c}.{f}"}}});
    let programs = json!({"data":[{"relationships":{"tabs":{"data":[
        {"attributes":{"token":"nonsubscriber"}},
        {"attributes":{"token":"subscriber"},"relationships":{"children":{"data":[
          {"id":"hero","attributes":{"editorialElementKind":"316"},"relationships":{"children":{"data":[
           {"attributes":{"designTag":"节目访谈","designBadge":"推荐单集","artwork":{"url":"https://is1-ssl.mzstatic.com/hero/{w}x{h}{c}.{f}"}},"relationships":{"contents":{"data":[station]}}}
          ]}}},
          {"id":"new","attributes":{"name":"新近内容","displayStyle":"expanded","editorialElementKind":"326"},"relationships":{"contents":{"data":[station,{"type":"music-videos"}]},"room":{"data":[{"href":"/v1/editorial/cn/rooms/123"}]}}},
          {"id":"show","attributes":{"name":"艺人主持节目","editorialElementKind":"385"},"relationships":{"children":{"data":[{"id":"host","attributes":{"designTag":"节目乙","link":{"url":"https://itunes.apple.com/WebObjects/MZStore.woa/wa/viewMultiRoom?cc=cn&fcId=234"}}}]}}}
        ]}}}
    ]}}}]});
    let page = radio::programs(&programs, "cn").unwrap();
    assert_eq!(page.sections.len(), 3);
    let hero = &page.sections[0].items[0];
    assert_eq!(hero.heading, "推荐单集");
    assert_eq!(hero.title, "节目访谈");
    assert!(
        hero.artwork_url
            .as_ref()
            .unwrap()
            .ends_with("960x640sr.jpg")
    );
    assert_eq!(hero.resource.as_ref().unwrap().title, "节目甲");
    let recent = &page.sections[1];
    assert_eq!(recent.layout, FeedLayout::Tracks);
    assert_eq!(
        recent.more_url.as_deref(),
        Some("/v1/editorial/cn/rooms/123")
    );
    assert_eq!(recent.items.len(), 1);
    assert_ne!(hero.key, recent.items[0].key);
    assert_eq!(
        page.sections[2].items[0].page_url.as_deref(),
        Some("https://music.apple.com/cn/multi-room/234")
    );
}
