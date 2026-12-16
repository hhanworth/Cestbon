use super::*;

pub(super) async fn load(
    provider: Arc<dyn CatalogProvider>,
    publish: watch::Sender<CollectionSnapshot>,
    refresh: bool,
) {
    metadata(&provider, &publish).await;
    covers(provider, publish, refresh).await;
}

pub(super) async fn metadata(
    provider: &Arc<dyn CatalogProvider>,
    publish: &watch::Sender<CollectionSnapshot>,
) {
    let (target, complete) = {
        let page = publish.borrow();
        (page.target.clone(), page.related_complete)
    };
    if !complete {
        let Some(target) = target else { return };
        let Ok(Ok(data)) =
            tokio::time::timeout(SEARCH_TIMEOUT, provider.collection_page(target)).await
        else {
            return;
        };
        publish.send_if_modified(|page| {
            page.related_complete = true;
            page.related = data.related;
            page.artist_link = data.artist_link;
            page.metadata = data.metadata;
            page.footer = data.footer;
            page.backdrop = data.backdrop;
            page.artist_banner_url = data.artist_banner_url;
            true
        });
    }
}

pub(super) async fn covers(
    provider: Arc<dyn CatalogProvider>,
    publish: watch::Sender<CollectionSnapshot>,
    refresh: bool,
) {
    let mut urls: Vec<(String, Vec<usize>)> = Vec::new();
    {
        let snapshot = publish.borrow();
        if let Some(url) = &snapshot.artist_banner_url
            && (refresh || snapshot.artist_banner.is_none())
        {
            urls.push((url.clone(), vec![usize::MAX]));
        }
        for (index, card) in snapshot
            .related
            .sections
            .iter()
            .flat_map(|section| &section.items)
            .enumerate()
        {
            if let Some(url) = &card.artwork_url
                && (refresh || card.artwork.is_none())
            {
                if let Some((_, indices)) = urls.iter_mut().find(|(current, _)| current == url) {
                    indices.push(index);
                } else {
                    urls.push((url.clone(), vec![index]));
                }
            }
        }
    }
    load_thumbnails(provider, urls, |indices, result| {
        if let Ok(cover) = result {
            publish.send_if_modified(|page| {
                let mut changed = false;
                if indices.contains(&usize::MAX) && page.artist_banner.as_ref() != Some(&cover) {
                    page.artist_banner = Some(cover.clone());
                    changed = true;
                }
                for (index, card) in page
                    .related
                    .sections
                    .iter_mut()
                    .flat_map(|section| &mut section.items)
                    .enumerate()
                {
                    if indices.contains(&index) && card.artwork.as_ref() != Some(&cover) {
                        card.artwork = Some(cover.clone());
                        if let Some(hit) = &mut card.resource
                            && hit.artwork_url == card.artwork_url
                        {
                            hit.artwork = Some(cover.clone());
                        }
                        changed = true;
                    }
                }
                changed
            });
        }
    })
    .await;
}
