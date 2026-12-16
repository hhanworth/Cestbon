use super::*;

// 广播分组同时含订阅版、访客版和旧版，不能把不同标签的栏目拼在一起。
pub(super) fn programs(data: &Value, storefront: &str) -> Result<FeedPage, CatalogError> {
    let tab = array_at(data, "/data/0/relationships/tabs/data")
        .iter()
        .find(|t| t["attributes"]["token"] == "subscriber")
        .ok_or(CatalogError::InvalidResponse)?;
    let mut sections = Vec::new();
    for shelf in array_at(tab, "/relationships/children/data") {
        let id = text_at(shelf, "/id");
        let attributes = &shelf["attributes"];
        let layout = match text_at(attributes, "/editorialElementKind") {
            "316" => FeedLayout::Hero,
            "385" => FeedLayout::Shelf,
            "326" if attributes["displayStyle"] == "expanded" => FeedLayout::Tracks,
            "326" => FeedLayout::Shelf,
            _ => continue,
        };
        let mut items = Vec::new();
        for item in array_at(shelf, "/relationships/children/data") {
            let attr = &item["attributes"];
            let title = text_at(attr, "/designTag");
            if let Some(station) = item.pointer("/relationships/contents/data/0") {
                if let Some(mut card) = program(station, id, layout) {
                    card.heading = text_at(attr, "/designBadge").into();
                    if !title.is_empty() {
                        card.title = title.into();
                    }
                    card.artwork_url =
                        render_artwork(&attr["artwork"], layout).or(card.artwork_url);
                    items.push(card);
                }
            } else if let Some(url) = show_url(text_at(attr, "/link/url"), storefront)
                && !title.is_empty()
            {
                items.push(FeedCard {
                    key: format!("{id}/{}", text_at(item, "/id")),
                    title: title.into(),
                    artwork_url: render_artwork(&attr["artwork"], layout),
                    page_url: Some(url.clone()),
                    share_url: Some(url),
                    ..Default::default()
                });
            }
        }
        items.extend(
            array_at(shelf, "/relationships/contents/data")
                .iter()
                .filter_map(|item| program(item, id, layout)),
        );
        if items.is_empty() {
            continue;
        }
        let more_url = shelf
            .pointer("/relationships/room/data/0/href")
            .and_then(Value::as_str)
            .filter(|link| link.starts_with(&format!("/v1/editorial/{storefront}/rooms/")))
            .map(str::to_owned);
        sections.push(FeedSection {
            id: id.into(),
            title: text_at(attributes, "/name").into(),
            layout,
            items,
            more_url,
            ..Default::default()
        });
    }
    if sections.is_empty() {
        return Err(CatalogError::InvalidResponse);
    }
    Ok(FeedPage {
        title: "广播".into(),
        sections,
        ..Default::default()
    })
}

fn program(item: &Value, section: &str, layout: FeedLayout) -> Option<FeedCard> {
    if item["type"] != "stations" || item["attributes"]["mediaKind"] == "video" {
        return None;
    }
    let mut card = catalog_card(item, section, layout)?;
    card.subtitle.clear();
    card.description.clear();
    Some(card)
}

fn show_url(raw: &str, storefront: &str) -> Option<String> {
    let link = Url::parse(raw).ok()?;
    if link.host_str() != Some("itunes.apple.com") || !link.path().ends_with("/viewMultiRoom") {
        return None;
    }
    let (_, id) = link.query_pairs().find(|(key, _)| key == "fcId")?;
    let id = id.parse::<u64>().ok()?;
    Some(format!(
        "https://music.apple.com/{storefront}/multi-room/{id}"
    ))
}
