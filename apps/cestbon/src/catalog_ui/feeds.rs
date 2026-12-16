use super::{ImageCache, cached_image, cover, kind};
use crate::{AppWindow, FeedArt, FeedShelf, FeedTile};
use cestbon_application::{
    ApplicationService, CatalogSearchState, CatalogService, FeedSnapshot, LocalCommand,
};
use cestbon_domain::{FeedLayout, FeedTarget};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) struct Presentation {
    service: CatalogService,
    signed_in: bool,
    private_home: bool,
    images: ImageCache,
    receiver: tokio::sync::watch::Receiver<FeedSnapshot>,
    target: Option<FeedTarget>,
    visible_page: SharedString,
    scroll_positions: Vec<(FeedTarget, f32)>,
    visible_art: Rc<RefCell<VisibleArt>>,
}

#[derive(Default)]
struct VisibleArt {
    seen: HashMap<SharedString, Instant>,
    changed: bool,
}

impl VisibleArt {
    fn mark(&mut self, key: SharedString) {
        self.changed |= self.seen.insert(key, Instant::now()).is_none();
    }

    fn take_changed_keys(&mut self) -> Option<Vec<String>> {
        let count = self.seen.len();
        let now = Instant::now();
        self.seen
            .retain(|_, seen| now.duration_since(*seen) < Duration::from_millis(400));
        if !self.changed && self.seen.len() == count {
            return None;
        }
        self.changed = false;
        let mut keys: Vec<_> = self.seen.keys().map(ToString::to_string).collect();
        keys.sort_unstable();
        Some(keys)
    }
}

fn page_for(target: &FeedTarget) -> &'static str {
    match target {
        FeedTarget::Search => "apple",
        FeedTarget::Home { .. } => "home",
        FeedTarget::Discover => "discover",
        FeedTarget::Radio => "radio",
        FeedTarget::Page(_) => "online-category",
    }
}

pub(super) fn wire(
    ui: &AppWindow,
    service: &CatalogService,
    player: &ApplicationService,
    handle: &tokio::runtime::Handle,
) -> Presentation {
    let c = service.feeds.clone();
    let weak = ui.as_weak();
    let collections = service.collections.clone();
    ui.on_feed_open_page(move |url, title| {
        if let Some(ui) = weak.upgrade() {
            if url.starts_with("/v1/editorial/") {
                if ui.get_page_id() != "catalog-detail" {
                    ui.set_catalog_return_page(ui.get_page_id());
                }
                match collections.open(
                    cestbon_domain::BrowseTarget::Editorial(url.into()),
                    title.into(),
                ) {
                    Ok(()) => ui.invoke_navigate("catalog-detail".into()),
                    Err(error) => ui.set_action_error(error.to_string().into()),
                }
                return;
            }
            match c.open(FeedTarget::Page(url.into()), title.into()) {
                Ok(()) => ui.invoke_navigate("online-category".into()),
                Err(error) => ui.set_action_error(error.to_string().into()),
            }
        }
    });
    let c = service.feeds.clone();
    let weak = ui.as_weak();
    let executor = handle.clone();
    ui.on_feed_select(move |key| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let page = c.snapshot();
        let Some(card) = page
            .page
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .find(|c| c.key == key.as_str())
        else {
            return;
        };
        if let Some(url) = &card.external_url {
            let url = url.clone();
            let weak = ui.as_weak();
            executor.spawn(async move {
                let result = async {
                    let uri = url.parse().map_err(|_| "链接无效".to_owned())?;
                    ashpd::desktop::open_uri::OpenFileRequest::default()
                        .ask(false)
                        .send_uri(&uri)
                        .await
                        .map_err(|e| e.to_string())?
                        .response()
                        .map_err(|e| e.to_string())
                }
                .await;
                if let Err(error) = result {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_action_error(
                                format!("无法打开 Apple Music 页面：{error}").into(),
                            );
                        }
                    });
                }
            });
        } else if card.browse == Some(cestbon_domain::BrowseTarget::Charts) {
            ui.invoke_browse_charts();
        } else if let Some(url) = &card.page_url {
            ui.invoke_feed_open_page(url.as_str().into(), card.title.as_str().into());
        } else if let Some(hit) = &card.resource {
            ui.invoke_browse_open(kind(hit.kind).into(), hit.external_id.as_str().into());
        }
    });
    let c = service.feeds.clone();
    let p = player.clone();
    let weak = ui.as_weak();
    ui.on_feed_queue(move |key, next| {
        let page = c.snapshot();
        let track = page
            .page
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .find(|c| c.key == key.as_str())
            .and_then(|card| card.resource.as_ref())
            .and_then(super::queue_track);
        if let Some(track) = track {
            let result = p.try_dispatch(LocalCommand::QueueTracks {
                tracks: vec![track],
                next,
            });
            if let Some(ui) = weak.upgrade() {
                ui.set_action_error(result.err().map_or(String::new(), |e| e.to_string()).into());
            }
        }
    });
    let c = service.feeds.clone();
    let weak = ui.as_weak();
    ui.on_feed_refresh(move || {
        if let Err(error) = c.refresh()
            && let Some(ui) = weak.upgrade()
        {
            ui.set_action_error(error.to_string().into());
        }
    });
    let c = service.feeds.clone();
    let weak = ui.as_weak();
    ui.on_feed_back(move || {
        if let Some(ui) = weak.upgrade()
            && let Some(parent) = c.snapshot().parent
        {
            match c.back() {
                Ok(()) => ui.invoke_navigate(page_for(&parent).into()),
                Err(error) => ui.set_action_error(error.to_string().into()),
            }
        }
    });
    let mut receiver = service.feeds.subscribe();
    receiver.mark_changed();
    let visible_art = Rc::new(RefCell::new(VisibleArt::default()));
    let seen = visible_art.clone();
    ui.global::<FeedArt>().on_visible(move |key| {
        seen.borrow_mut().mark(key);
    });
    Presentation {
        service: service.clone(),
        receiver,
        signed_in: ui.get_signed_in(),
        private_home: ui.get_signed_in()
            || ui.get_account_restoring()
            || ui.get_cached_account()
            || !ui.get_library_restored(),
        images: HashMap::new(),
        target: None,
        visible_page: SharedString::new(),
        scroll_positions: Vec::new(),
        visible_art,
    }
}

impl Presentation {
    pub(super) fn update(&mut self, ui: &AppWindow) {
        if let Some(keys) = self.visible_art.borrow_mut().take_changed_keys() {
            self.service.feeds.visible_artwork(keys);
        }
        let signed_in = ui.get_signed_in();
        let private_home = signed_in
            || ui.get_account_restoring()
            || ui.get_cached_account()
            || !ui.get_library_restored();
        let authorized = !self.signed_in && signed_in;
        self.signed_in = signed_in;
        if self.private_home && !private_home {
            self.private_home = false;
            ui.set_online_page("".into());
            ui.set_online_sections(ModelRc::default());
            ui.set_online_content_ready(false);
            self.images.clear();
            self.target = None;
            self.visible_page = SharedString::new();
            self.scroll_positions.clear();
            ui.set_online_scroll_y(0.);
            if let Err(error) = self.service.feeds.clear() {
                ui.set_action_error(error.to_string().into());
            }
            return;
        }
        if self.private_home != private_home {
            self.private_home = private_home;
            self.visible_page = SharedString::new();
        }
        let visible_page = ui.get_page_id();
        let entered = self.visible_page != visible_page || (authorized && visible_page == "home");
        self.visible_page = visible_page;
        let target = match self.visible_page.as_str() {
            "home" => Some(FeedTarget::Home {
                personalized: self.private_home,
            }),
            "apple" => Some(FeedTarget::Search),
            "discover" => Some(FeedTarget::Discover),
            "radio" => Some(FeedTarget::Radio),
            _ => None,
        };
        if let Some(target) = &target
            && entered
        {
            if matches!(target, FeedTarget::Home { .. }) && self.target.as_ref() != Some(target) {
                ui.set_online_content_ready(false);
            }
            let result =
                if matches!(target, FeedTarget::Home { personalized: true }) && !self.signed_in {
                    self.service
                        .feeds
                        .open_cached(target.clone(), ui.get_page_title().into())
                } else {
                    self.service
                        .feeds
                        .open(target.clone(), ui.get_page_title().into())
                };
            if let Err(error) = result {
                ui.set_action_error(error.to_string().into());
            }
        }
        if !matches!(self.receiver.has_changed(), Ok(true)) {
            return;
        }
        let snapshot = self.receiver.borrow_and_update();
        if target.is_some() && snapshot.target != target {
            return;
        }
        ui.set_online_page(snapshot.target.as_ref().map_or("", page_for).into());
        ui.set_online_content_ready(snapshot.initial_covers_ready);
        let target_changed = snapshot.target != self.target;
        if target_changed {
            if let Some(previous) = self.target.take() {
                self.scroll_positions
                    .retain(|(target, _)| target != &previous);
                self.scroll_positions
                    .push((previous, ui.get_online_scroll_y()));
                if self.scroll_positions.len() > 8 {
                    self.scroll_positions.remove(0);
                }
            }
            self.images.clear();
            self.target.clone_from(&snapshot.target);
        } else {
            let urls: HashSet<_> = snapshot
                .page
                .sections
                .iter()
                .flat_map(|s| &s.items)
                .filter_map(|card| card.artwork.as_ref().and(card.artwork_url.as_deref()))
                .collect();
            self.images.retain(|url, _| urls.contains(url.as_str()));
        }
        ui.set_online_sections(page_model(
            &snapshot.page,
            &mut self.images,
            ui.get_online_sections(),
        ));
        if target_changed {
            let position = snapshot
                .target
                .as_ref()
                .and_then(|target| self.scroll_positions.iter().find(|(key, _)| key == target))
                .map_or(0., |(_, y)| *y);
            ui.set_online_scroll_y(position);
        }
        ui.set_online_title(snapshot.title.as_str().into());
        ui.set_online_back_enabled(snapshot.parent.is_some());
        ui.set_online_loading(snapshot.state == CatalogSearchState::Loading);
        ui.set_online_status(match &snapshot.state {
            CatalogSearchState::Failed(_) => "内容未能载入，请检查网络后刷新。".into(),
            CatalogSearchState::Ready if snapshot.page.personalization_error.is_some() => {
                "部分个人推荐未能载入，请刷新重试。".into()
            }
            CatalogSearchState::Ready if snapshot.page.sections.is_empty() => {
                "暂时没有可显示的内容。".into()
            }
            CatalogSearchState::Ready if snapshot.cover_errors > 0 => {
                "部分封面未能载入，可刷新重试。".into()
            }
            _ => "".into(),
        });
    }
}

pub(crate) fn page_model(
    page: &cestbon_domain::FeedPage,
    images: &mut ImageCache,
    old: ModelRc<FeedShelf>,
) -> ModelRc<FeedShelf> {
    let paired = page
        .sections
        .first()
        .is_some_and(|s| s.layout == FeedLayout::Release)
        && page
            .sections
            .get(1)
            .is_some_and(|s| s.layout == FeedLayout::Tracks);
    let mut shelves: Vec<_> = page
        .sections
        .iter()
        .enumerate()
        .map(|(index, section)| {
            let previous = old
                .row_data(index.saturating_sub(usize::from(paired)))
                .filter(|row| row.id == section.id.as_str())
                .map(|row| row.items)
                .unwrap_or_default();
            let items = section
                .items
                .iter()
                .enumerate()
                .map(|(i, card)| {
                    let image = if let (Some(url), Some(art)) = (&card.artwork_url, &card.artwork) {
                        cached_image(url, art, images)
                    } else if let Some(hit) = &card.resource {
                        cover(hit, images)
                    } else {
                        slint::Image::default()
                    };
                    let kind = card.resource.as_ref().map_or("类别", |hit| kind(hit.kind));
                    let id = card
                        .resource
                        .as_ref()
                        .map_or("", |hit| hit.external_id.as_str());
                    let share_url = card.share_url.as_deref().unwrap_or("");
                    // Cover delivery is frequent. Reuse the UI strings for unchanged metadata.
                    if let Some(mut tile) = previous.row_data(i)
                        && tile.key == card.key.as_str()
                        && tile.title == card.title.as_str()
                        && tile.subtitle == card.subtitle.as_str()
                        && tile.heading == card.heading.as_str()
                        && tile.description == card.description.as_str()
                        && tile.kind == kind
                        && tile.resource_id == id
                        && tile.share_url == share_url
                    {
                        tile.cover = image;
                        return tile;
                    }
                    FeedTile {
                        key: card.key.as_str().into(),
                        title: card.title.as_str().into(),
                        subtitle: card.subtitle.as_str().into(),
                        heading: card.heading.as_str().into(),
                        description: card.description.as_str().into(),
                        kind: kind.into(),
                        resource_id: id.into(),
                        share_url: share_url.into(),
                        cover: image,
                    }
                })
                .collect();
            FeedShelf {
                id: section.id.as_str().into(),
                title: section.title.as_str().into(),
                subtitle: section.subtitle.as_str().into(),
                more_url: section.more_url.as_deref().unwrap_or("").into(),
                layout: match section.layout {
                    FeedLayout::Shelf => 0,
                    FeedLayout::Hero => 1,
                    FeedLayout::SquareHero => 5,
                    FeedLayout::Portrait => 2,
                    FeedLayout::Categories => 3,
                    FeedLayout::Tracks => 4,
                    FeedLayout::Release => 6,
                },
                items: crate::library_ui::update_rows(previous, items),
                ..Default::default()
            }
        })
        .collect();
    if paired {
        let release = shelves.remove(0);
        shelves[0].release_title = release.title;
        shelves[0].release = release.items.row_data(0).unwrap_or_default();
    }
    crate::library_ui::update_rows(old, shelves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_domain::{CatalogKind, FeedCard, FeedPage, FeedSection, SearchHit, Thumbnail};
    use slint::Model;
    use std::sync::Arc;

    #[test]
    fn a_stationary_viewport_does_not_republish_the_cover_list() {
        let mut visible = VisibleArt::default();
        visible.mark("b".into());
        visible.mark("a".into());
        assert_eq!(visible.take_changed_keys().unwrap(), ["a", "b"]);
        visible.mark("a".into());
        assert!(visible.take_changed_keys().is_none());
        *visible.seen.get_mut(&SharedString::from("b")).unwrap() -= Duration::from_secs(1);
        assert_eq!(visible.take_changed_keys().unwrap(), ["a"]);
    }

    #[test]
    fn portrait_card_displays_its_poster_without_changing_the_resource_cover() {
        i_slint_backend_testing::init_no_event_loop();
        let square = Arc::new(Thumbnail {
            width: 2,
            height: 2,
            rgba: vec![10; 16],
        });
        let poster = Arc::new(Thumbnail {
            width: 3,
            height: 4,
            rgba: vec![255; 48],
        });
        let page = FeedPage {
            sections: vec![FeedSection {
                layout: FeedLayout::Portrait,
                items: vec![FeedCard {
                    artwork_url: Some("poster".into()),
                    artwork: Some(poster),
                    resource: Some(SearchHit {
                        kind: CatalogKind::Playlist,
                        external_id: "mix".into(),
                        title: "推荐".into(),
                        subtitle: String::new(),
                        track: None,
                        top: false,
                        share_url: None,
                        artwork_url: Some("square".into()),
                        artwork: Some(square.clone()),
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let model = page_model(&page, &mut ImageCache::new(), ModelRc::default());
        let tile = model.row_data(0).unwrap().items.row_data(0).unwrap();
        assert_eq!((tile.cover.size().width, tile.cover.size().height), (3, 4));
        assert!(Arc::ptr_eq(
            page.sections[0].items[0]
                .resource
                .as_ref()
                .unwrap()
                .artwork
                .as_ref()
                .unwrap(),
            &square
        ));
    }
}
