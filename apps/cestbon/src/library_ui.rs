//! 统一资料库卡片，封面读取在后台并受固定并发数约束。
use crate::{
    AppWindow, ArtistAlbum, FacetRow, LibraryArt, PlaylistRow, QueueCover, RecentAlbumSection,
};
use cestbon_application::{
    ApplicationService, ApplicationSnapshot, CatalogService, LocalCollection, LocalCommand,
};
use cestbon_bridge::account::{AccountService, AccountSnapshot};
use cestbon_domain::{QueueEntry, SearchHit, Thumbnail, Track, TrackId};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, mpsc},
    task::JoinHandle,
};

#[derive(Clone)]
struct Card {
    id: String,
    name: String,
    artist: String,
    image: Option<String>,
    date_added: Option<String>,
    target: LocalCollection,
    aliases: Vec<String>,
}

const COVER_CACHE_BYTES: usize = 64 * 1024 * 1024;
const VISIBLE_COVER_LIFETIME: Duration = Duration::from_millis(750);

fn retain_visible_covers(
    cache: &mut HashMap<String, slint::Image>,
    wanted: &[String],
    changed: &mut HashSet<String>,
) {
    let mut bytes = 0usize;
    let keep: HashSet<&str> = wanted
        .iter()
        .filter_map(|url| {
            let cover = cache.get(url)?;
            let size = cover.size();
            let cost = size.width as usize * size.height as usize * 4;
            if bytes + cost > COVER_CACHE_BYTES {
                return None;
            }
            bytes += cost;
            Some(url.as_str())
        })
        .collect();
    cache.retain(|url, _| {
        if keep.contains(url.as_str()) {
            true
        } else {
            changed.insert(url.clone());
            false
        }
    });
}

struct ArtistGroup {
    id: String,
    title: String,
    subtitle: String,
    image: Option<String>,
    tracks: Vec<Track>,
}

fn artist_groups(
    name: Option<&str>,
    aliases: &[String],
    albums: &[Card],
    tracks: &[Track],
) -> Vec<ArtistGroup> {
    let selected: HashMap<_, _> = tracks
        .iter()
        .filter(|track| {
            name.is_none_or(|name| {
                track.artist() == Some(name)
                    || aliases
                        .iter()
                        .any(|alias| track.artist() == Some(alias.as_str()))
            })
        })
        .map(|track| (track.id(), track))
        .collect();
    let mut grouped = HashSet::new();
    let mut groups = Vec::new();
    for album in albums {
        let LocalCollection::AlbumTracks { tracks: ids, .. } = &album.target else {
            continue;
        };
        let songs: Vec<_> = ids
            .iter()
            .filter_map(|id| selected.get(id).copied())
            .filter(|track| grouped.insert(track.id().clone()))
            .cloned()
            .collect();
        if !songs.is_empty() {
            groups.push(ArtistGroup {
                id: album.id.clone(),
                title: album.name.clone(),
                subtitle: album.artist.clone(),
                image: album.image.clone(),
                tracks: songs,
            });
        }
    }
    let ungrouped: Vec<_> = tracks
        .iter()
        .filter(|track| selected.contains_key(track.id()) && !grouped.contains(track.id()))
        .cloned()
        .collect();
    if !ungrouped.is_empty() {
        groups.push(ArtistGroup {
            id: "ungrouped".into(),
            title: "其他歌曲".into(),
            subtitle: String::new(),
            image: None,
            tracks: ungrouped,
        });
    }
    groups
}

fn selected_artist<'a>(ui: &AppWindow, artists: &'a [Card]) -> Option<Option<&'a str>> {
    let selected = ui.get_selected_artist_id();
    if selected == "all-artists" {
        Some(None)
    } else {
        artists
            .iter()
            .find(|artist| artist.id == selected.as_str())
            .map(|artist| Some(artist.name.as_str()))
    }
}

fn publish_artist(
    ui: &AppWindow,
    albums: &[Card],
    artists: &[Card],
    tracks: &[Track],
    cache: &HashMap<String, slint::Image>,
) {
    let Some(name) = selected_artist(ui, artists) else {
        ui.set_selected_artist_id("".into());
        ui.set_artist_detail_name("".into());
        ui.set_artist_song_count(0);
        ui.set_artist_albums(ModelRc::default());
        return;
    };
    let aliases = artists
        .iter()
        .find(|card| Some(card.name.as_str()) == name)
        .map_or(&[][..], |card| card.aliases.as_slice());
    let groups = artist_groups(name, aliases, albums, tracks);
    ui.set_artist_song_count(groups.iter().map(|album| album.tracks.len() as i32).sum());
    let old = ui.get_artist_albums();
    let rows = groups
        .into_iter()
        .enumerate()
        .map(|(index, group)| {
            let songs = group
                .tracks
                .iter()
                .map(|track| crate::player_ui::row(track.id().to_string(), track))
                .collect();
            let previous = old
                .row_data(index)
                .filter(|album| album.id == group.id)
                .map(|album| album.tracks)
                .unwrap_or_default();
            ArtistAlbum {
                id: group.id.into(),
                title: group.title.into(),
                subtitle: group.subtitle.into(),
                cover: image(cache, &group.image),
                tracks: update_rows(previous, songs),
            }
        })
        .collect();
    ui.set_artist_detail_name(name.unwrap_or("所有艺人").into());
    ui.set_artist_albums(update_rows(old, rows));
}

/// Gregorian day number relative to 1970-01-01, using the date part of an ISO timestamp.
fn iso_day(value: &str) -> Option<i64> {
    let date = value.get(..10)?;
    if date.as_bytes()[4] != b'-' || date.as_bytes()[7] != b'-' {
        return None;
    }
    let year: i64 = date.get(..4)?.parse().ok()?;
    let month: i64 = date.get(5..7)?.parse().ok()?;
    let day: i64 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    Some(
        era * 146097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year
            - 719468,
    )
}

fn recent_bucket(date: Option<&str>, today: Option<i64>) -> usize {
    let (Some(day), Some(today)) = (date.and_then(iso_day), today) else {
        return 4;
    };
    match today - day {
        ..=-1 => 4,
        0..=30 => 0,
        31..=90 => 1,
        91..=180 => 2,
        _ => 3,
    }
}

fn recent_sections(
    albums: &[Card],
    cache: &HashMap<String, slint::Image>,
) -> Vec<RecentAlbumSection> {
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs() / 86400).ok());
    let mut recent: Vec<_> = albums.iter().collect();
    recent.sort_by(|left, right| right.date_added.cmp(&left.date_added));
    let mut sections: [Vec<FacetRow>; 5] = std::array::from_fn(|_| Vec::new());
    for album in recent {
        sections[recent_bucket(album.date_added.as_deref(), today)].push(FacetRow {
            id: album.id.as_str().into(),
            name: album.name.as_str().into(),
            artist: album.artist.as_str().into(),
            cover: image(cache, &album.image),
        });
    }
    ["最近添加", "最近 3 个月", "最近 6 个月", "更早", "其他"]
        .into_iter()
        .zip(sections)
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| RecentAlbumSection {
            title: title.into(),
            rows: ModelRc::new(VecModel::from(rows)),
        })
        .collect()
}

fn artist_command(
    action: &str,
    album_id: &str,
    track_id: &str,
    albums: &ModelRc<ArtistAlbum>,
    available: &[Track],
) -> Option<LocalCommand> {
    let ids: Vec<_> = albums
        .iter()
        .filter(|album| album_id.is_empty() || album.id == album_id)
        .flat_map(|album| {
            album
                .tracks
                .iter()
                .map(|track| track.id.to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    let mut tracks: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            available
                .iter()
                .find(|track| track.id().as_str() == id)
                .cloned()
        })
        .collect();
    if tracks.is_empty() {
        return None;
    }
    if action == "shuffle" {
        Some(LocalCommand::PlayShuffled(tracks))
    } else if action == "play" {
        let first = if track_id.is_empty() {
            0
        } else {
            tracks
                .iter()
                .position(|track| track.id().as_str() == track_id)?
        };
        Some(LocalCommand::PlayTracks { tracks, first })
    } else if matches!(action, "next" | "last") {
        if !track_id.is_empty() {
            tracks.retain(|track| track.id().as_str() == track_id);
        }
        (!tracks.is_empty()).then_some(LocalCommand::QueueTracks {
            tracks,
            next: action == "next",
        })
    } else {
        None
    }
}
struct Cover {
    id: u64,
    url: String,
    pixels: Result<Thumbnail, String>,
}

// 视口变化只淘汰不再需要的请求，保留交集。唯一编号防止快速滚回时接收旧结果。
#[derive(Default)]
struct CoverJobs {
    next: u64,
    tasks: HashMap<String, (u64, JoinHandle<()>)>,
}
impl CoverJobs {
    fn retain(&mut self, wanted: &[String]) {
        self.tasks.retain(|url, (_, task)| {
            if wanted.contains(url) {
                true
            } else {
                task.abort();
                false
            }
        });
    }
    fn finish(&mut self, result: &Cover) -> bool {
        if self
            .tasks
            .get(&result.url)
            .is_some_and(|(id, _)| *id == result.id)
        {
            self.tasks.remove(&result.url);
            true
        } else {
            false
        }
    }
}
impl Drop for CoverJobs {
    fn drop(&mut self) {
        self.retain(&[]);
    }
}

pub struct LibraryUi {
    _timer: Timer,
    playing_task: Rc<RefCell<Option<JoinHandle<()>>>>,
}
impl Drop for LibraryUi {
    fn drop(&mut self) {
        if let Some(task) = self.playing_task.borrow_mut().take() {
            task.abort();
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum AlbumGroup {
    Library(String),
    Metadata(String, String),
}

fn cloud_album<'a>(
    track: &Track,
    account: &'a AccountSnapshot,
) -> Option<&'a cestbon_bridge::library::Collection> {
    if let Some(id) = account
        .library_songs
        .iter()
        .chain(account.tracks.iter())
        .find(|s| s.track.id() == track.id())
        .and_then(|s| s.links.album.as_ref())
        && let Some(album) = account.library_albums.iter().find(|a| &a.id == id)
    {
        return Some(album);
    }
    let candidates: Vec<_> = account
        .library_albums
        .iter()
        .filter(|album| Some(album.name.as_str()) == track.album())
        .collect();
    matching_album(track, &candidates)
}

fn matching_album<'a>(
    track: &Track,
    candidates: &[&'a cestbon_bridge::library::Collection],
) -> Option<&'a cestbon_bridge::library::Collection> {
    let artist = track.artist().unwrap_or("");
    if let [album] = candidates
        && (track.id().as_str().starts_with("apple-music:")
            || album.artist.as_deref().unwrap_or("") == artist)
    {
        return Some(album);
    }
    let mut exact = candidates
        .iter()
        .copied()
        .filter(|album| album.artist.as_deref().unwrap_or("") == artist);
    let album = exact.next()?;
    exact.next().is_none().then_some(album)
}

// 同一张唱片可能有多个资料库 ID。按标题和专辑艺人归并，保留稳定的入口和最近加入日期。
fn cards(tracks: &[Track], account: &AccountSnapshot) -> (Vec<Card>, Vec<Card>) {
    let mut albums = BTreeMap::new();
    let mut artists = BTreeMap::new();
    let mut by_name = HashMap::<&str, Vec<_>>::new();
    let relations: HashMap<_, _> = account
        .library_songs
        .iter()
        .map(|s| (s.track.id(), &s.links))
        .collect();
    let mut by_id = HashMap::new();
    let mut duplicates = BTreeMap::<_, Vec<_>>::new();
    for album in account
        .library_albums
        .iter()
        .filter(|a| !a.name.trim().is_empty())
    {
        duplicates
            .entry((
                album.name.trim(),
                album.artist.as_deref().unwrap_or("").trim(),
            ))
            .or_default()
            .push(album);
    }
    for ((name, artist), copies) in duplicates {
        let album = *copies.iter().min_by_key(|a| &a.id).unwrap();
        for copy in &copies {
            by_id.insert(copy.id.as_str(), album);
        }
        by_name.entry(name).or_default().push(album);
        let mut covers = copies.iter().filter_map(|a| a.artwork.as_ref());
        let image = covers
            .next()
            .filter(|first| covers.all(|other| other == *first))
            .cloned();
        albums.insert(
            AlbumGroup::Library(album.id.clone()),
            Card {
                id: format!("album:cloud:{}", album.id),
                name: name.into(),
                artist: artist.into(),
                image,
                date_added: copies
                    .iter()
                    .filter_map(|a| a.date_added.as_ref())
                    .max()
                    .cloned(),
                target: LocalCollection::AlbumTracks {
                    name: name.into(),
                    tracks: Vec::new(),
                },
                aliases: Vec::new(),
            },
        );
    }
    for track in tracks {
        let art = track.artwork_url().map(str::to_owned).or_else(|| {
            track
                .id()
                .as_str()
                .starts_with("local:")
                .then(|| track.id().to_string())
        });
        let linked_album = relations
            .get(track.id())
            .and_then(|links| links.album.as_deref())
            .and_then(|id| by_id.get(id).copied());
        if let Some(name) = track
            .album()
            .filter(|name| !name.trim().is_empty())
            .or_else(|| linked_album.map(|a| a.name.as_str()))
        {
            let artist = track.artist().unwrap_or("");
            let group = match linked_album.or_else(|| {
                by_name
                    .get(name.trim())
                    .and_then(|rows| matching_album(track, rows))
            }) {
                Some(album) => AlbumGroup::Library(album.id.clone()),
                None => AlbumGroup::Metadata(name.into(), artist.into()),
            };
            let identity = match &group {
                AlbumGroup::Library(id) => format!("album:cloud:{id}"),
                AlbumGroup::Metadata(name, artist) => {
                    format!("album:local:{}:{name}{artist}", name.len())
                }
            };
            let card = albums.entry(group).or_insert_with(|| Card {
                id: identity,
                name: name.into(),
                artist: artist.into(),
                image: art.clone(),
                date_added: None,
                aliases: Vec::new(),
                target: LocalCollection::AlbumTracks {
                    name: name.into(),
                    tracks: Vec::new(),
                },
            });
            if card.image.is_none() {
                card.image = art.clone();
            }
            if let LocalCollection::AlbumTracks { tracks, .. } = &mut card.target {
                tracks.push(track.id().clone());
            }
        }
        if let Some(name) = track.artist().filter(|name| !name.trim().is_empty()) {
            artists.entry(name.to_owned()).or_insert_with(|| Card {
                id: format!("artist:{name}"),
                name: name.into(),
                artist: String::new(),
                image: art,
                date_added: None,
                aliases: Vec::new(),
                target: LocalCollection::Artist(name.into()),
            });
        }
    }
    // 专辑和艺人接口也会返回已移除、改名或本地化的集合。索引只显示能打开歌曲的卡片。
    albums.retain(|_, card| matches!(&card.target, LocalCollection::AlbumTracks { tracks, .. } if !tracks.is_empty()));
    for album in albums.values() {
        if let Some(card) = artists.get_mut(&album.artist)
            && card.image.is_none()
        {
            card.image.clone_from(&album.image);
        }
    }
    let mut names_by_artist = HashMap::<&str, Vec<&str>>::new();
    for item in account.library_songs.iter() {
        if let (Some(id), Some(name)) = (item.links.artist.as_deref(), item.track.artist()) {
            names_by_artist.entry(id).or_default().push(name);
        }
    }
    for artist in account.library_artists.iter() {
        if let Some(card) = artists.get_mut(&artist.name)
            && artist.artwork.is_some()
        {
            card.image.clone_from(&artist.artwork);
        }
    }
    // 同一目录艺人的中英文别名只展示一次。合作署名可能只关联第一位艺人，不能按该 ID 吞掉组合。
    let mut aliases = HashMap::<&str, Vec<&str>>::new();
    for artist in account.library_artists.iter() {
        if let Some(id) = artist.catalog_id.as_deref().filter(|id| !id.is_empty())
            && !artist.name.contains(['&', '、', ',', '，', '＆'])
            && !artist.name.trim().is_empty()
        {
            let names = aliases.entry(id).or_default();
            names.push(&artist.name);
            if let Some(linked) = names_by_artist.get(artist.id.as_str()) {
                names.extend(
                    linked
                        .iter()
                        .copied()
                        .filter(|name| !name.contains(['&', '、', ',', '，', '＆'])),
                );
            }
        }
    }
    let mut counts = HashMap::new();
    for name in tracks.iter().filter_map(Track::artist) {
        *counts.entry(name).or_insert(0usize) += 1;
    }
    for names in aliases.values_mut().filter(|names| names.len() > 1) {
        names.retain(|name| artists.contains_key(*name));
        if names.len() < 2 {
            continue;
        }
        names.sort_unstable();
        names.dedup();
        let primary = *names
            .iter()
            .max_by_key(|name| counts.get(**name).copied().unwrap_or(0))
            .unwrap();
        for &alias in names.iter().filter(|name| **name != primary) {
            if let Some(other) = artists.remove(alias)
                && let Some(card) = artists.get_mut(primary)
            {
                card.aliases.extend(other.aliases);
                card.aliases.push(other.name);
                if card.image.is_none() {
                    card.image = other.image;
                }
            }
        }
    }
    let mut albums: Vec<_> = albums.into_values().collect();
    albums.sort_by(|left, right| (&left.name, &left.artist).cmp(&(&right.name, &right.artist)));
    let mut artists: Vec<_> = artists.into_values().collect();
    artists.sort_by_cached_key(|card| cestbon_application::artist_sort_key(&card.name));
    (albums, artists)
}

fn image(cache: &HashMap<String, slint::Image>, key: &Option<String>) -> slint::Image {
    key.as_ref()
        .and_then(|key| cache.get(key))
        .cloned()
        .unwrap_or_default()
}

fn same_pixels(image: Option<&slint::Image>, pixels: &Thumbnail) -> bool {
    image.is_some_and(|image| {
        image.size().width == pixels.width
            && image.size().height == pixels.height
            && image
                .to_rgba8()
                .is_some_and(|image| image.as_bytes() == pixels.rgba.as_slice())
    })
}

fn remember_catalog_covers<'a>(
    hits: impl Iterator<Item = &'a SearchHit>,
    urls: &mut HashMap<String, String>,
    cache: &mut HashMap<String, slint::Image>,
    selected: Option<&str>,
) -> bool {
    let mut changed = false;
    for hit in hits {
        if let (Some(track), Some(url)) = (&hit.track, &hit.artwork_url) {
            urls.insert(track.id().to_string(), url.clone());
            if selected == Some(track.id().as_str())
                && let Some(pixels) = &hit.artwork
                && !same_pixels(cache.get(url), pixels)
            {
                cache.insert(
                    url.clone(),
                    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
                        &pixels.rgba,
                        pixels.width,
                        pixels.height,
                    )),
                );
                changed = true;
            }
        }
    }
    changed
}
/// 封面更新只替换对应行的数据，保留滚动容器和模型身份。
pub(super) fn update_rows<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    rows: Vec<T>,
) -> ModelRc<T> {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<T>>() {
        while model.row_count() > rows.len() {
            model.remove(model.row_count() - 1);
        }
        let existing = model.row_count();
        let mut incoming = rows.into_iter();
        for (index, row) in incoming.by_ref().take(existing).enumerate() {
            if model.row_data(index).as_ref() != Some(&row) {
                model.set_row_data(index, row);
            }
        }
        if incoming.len() > 0 {
            model.extend(incoming);
        }
        current
    } else {
        ModelRc::new(VecModel::from(rows))
    }
}

// 来源曲目用完整身份匹配资料库封面，避免同名专辑串图。
fn playing_album_url(state: &ApplicationSnapshot, albums: &[Card]) -> Option<String> {
    let entry = state.preparing.as_ref().or(state.current.as_ref())?;
    albums
        .iter()
        .find(|album| {
            matches!(&album.target,
                LocalCollection::AlbumTracks { tracks, .. } if tracks.contains(entry.track.id())
            )
        })?
        .image
        .clone()
}

fn catalog_cover_id(track: &TrackId, account: &AccountSnapshot) -> Option<TrackId> {
    if track.as_str().starts_with("apple-music:song:") {
        return Some(track.clone());
    }
    if !track.as_str().starts_with("apple-music:library-song:") {
        return None;
    }
    let id = account
        .library_songs
        .iter()
        .chain(account.tracks.iter())
        .find(|song| song.track.id() == track)?
        .catalog_song
        .as_deref()?;
    TrackId::new(format!("apple-music:song:{id}")).ok()
}

fn cloud_artwork_url(track: &Track, account: &AccountSnapshot) -> Option<String> {
    let catalog_id = track.id().as_str().strip_prefix("apple-music:song:");
    let cloud = account
        .library_songs
        .iter()
        .chain(account.tracks.iter())
        .find(|song| {
            song.track.id() == track.id()
                || catalog_id.is_some_and(|id| song.catalog_song.as_deref() == Some(id))
        })?;
    cloud
        .track
        .artwork_url()
        .map(str::to_owned)
        .or_else(|| cloud_album(&cloud.track, account)?.artwork.clone())
}

// 只解析可见的队列项。重复曲目共享封面，排序和移除仍按队列项身份区分。
fn queue_cover_urls(
    keys: &[String],
    queue: &[QueueEntry],
    recent: &[Track],
    albums: &[Card],
    catalog: &HashMap<String, String>,
) -> BTreeMap<String, String> {
    let visible: HashSet<_> = keys
        .iter()
        .filter_map(|key| key.strip_prefix("queue:"))
        .collect();
    if visible.is_empty() {
        return BTreeMap::new();
    }
    let entries: HashSet<u64> = visible.iter().filter_map(|id| id.parse().ok()).collect();
    let mut tracks = HashMap::<_, Vec<_>>::new();
    let mut urls = BTreeMap::new();
    let queued = queue
        .iter()
        .filter(|e| entries.contains(&e.id.0))
        .map(|e| (e.id.0.to_string(), &e.track));
    let history = recent
        .iter()
        .filter(|t| visible.contains(t.id().as_str()))
        .map(|t| (t.id().to_string(), t));
    for (key, track) in queued.chain(history) {
        if let Some(url) = track
            .artwork_url()
            .or_else(|| catalog.get(track.id().as_str()).map(String::as_str))
        {
            urls.insert(key, url.to_owned());
        } else {
            tracks.entry(track.id()).or_default().push(key);
        }
    }
    if tracks.is_empty() {
        return urls;
    }
    for card in albums {
        let (Some(url), LocalCollection::AlbumTracks { tracks: ids, .. }) =
            (&card.image, &card.target)
        else {
            continue;
        };
        for id in ids {
            if let Some(entries) = tracks.remove(id) {
                for entry in entries {
                    urls.insert(entry, url.clone());
                }
            }
        }
        if tracks.is_empty() {
            break;
        }
    }
    urls
}

fn publish_detail_artwork(ui: &AppWindow) {
    let selected = ui.get_local_detail_facet_id();
    if selected.is_empty() {
        return;
    }
    let albums = ui.get_album_cards();
    let artists = ui.get_artist_cards();
    if let Some(card) = albums
        .iter()
        .chain(artists.iter())
        .find(|card| card.id == selected)
    {
        ui.set_local_detail_artwork(card.cover);
        ui.set_local_detail_artist(card.artist);
    }
}

// 资料库结构变化时建立一次反向索引。封面到达或离屏时只更新对应行，
// 不重排最近添加、不重组艺人的歌曲，也不替换已有模型。
#[derive(Default)]
struct CoverRows {
    urls: HashMap<String, String>,
    facets: HashMap<String, Vec<(ModelRc<FacetRow>, usize)>>,
    playlists: HashMap<String, Vec<usize>>,
    artist_albums: HashMap<String, Vec<usize>>,
}
impl CoverRows {
    fn new(albums: &[Card], artists: &[Card], account: &AccountSnapshot) -> Self {
        let mut out = Self::default();
        for card in albums.iter().chain(artists) {
            if let Some(url) = &card.image {
                out.urls.insert(card.id.clone(), url.clone());
            }
        }
        for (i, playlist) in account.lists.iter().enumerate() {
            if let Some(url) = &playlist.artwork {
                out.urls
                    .insert(format!("playlist:{}", playlist.id), url.clone());
                out.playlists.entry(url.clone()).or_default().push(i);
            }
        }
        out
    }
    fn index(&mut self, ui: &AppWindow) {
        self.facets.clear();
        let rows = [
            ui.get_album_cards(),
            ui.get_artist_cards(),
            ui.get_recent_album_cards(),
        ];
        for model in rows
            .into_iter()
            .chain(ui.get_recent_album_sections().iter().map(|s| s.rows))
        {
            for (i, row) in model.iter().enumerate() {
                if let Some(url) = self.urls.get(row.id.as_str()) {
                    self.facets
                        .entry(url.clone())
                        .or_default()
                        .push((model.clone(), i));
                }
            }
        }
    }
    fn index_artist(&mut self, ui: &AppWindow) {
        self.artist_albums.clear();
        for (i, row) in ui.get_artist_albums().iter().enumerate() {
            if let Some(url) = self.urls.get(row.id.as_str()) {
                self.artist_albums.entry(url.clone()).or_default().push(i);
            }
        }
    }
    fn apply(
        &self,
        ui: &AppWindow,
        changed: &HashSet<String>,
        cache: &HashMap<String, slint::Image>,
    ) {
        let playlists = ui.get_cloud_playlists();
        let groups = ui.get_artist_albums();
        let selected = ui.get_local_detail_facet_id();
        for url in changed {
            let cover = cache.get(url).cloned().unwrap_or_default();
            for (rows, i) in self.facets.get(url).into_iter().flatten() {
                if let Some(mut row) = rows.row_data(*i)
                    && row.cover != cover
                {
                    row.cover = cover.clone();
                    rows.set_row_data(*i, row);
                }
            }
            for &i in self.playlists.get(url).into_iter().flatten() {
                if let Some(mut row) = playlists.row_data(i)
                    && row.cover != cover
                {
                    row.cover = cover.clone();
                    playlists.set_row_data(i, row);
                }
            }
            for &i in self.artist_albums.get(url).into_iter().flatten() {
                if let Some(mut row) = groups.row_data(i)
                    && row.cover != cover
                {
                    row.cover = cover.clone();
                    groups.set_row_data(i, row);
                }
            }
            if self.urls.get(selected.as_str()) == Some(url) {
                ui.set_local_detail_artwork(cover);
            }
        }
    }
}

fn publish(
    ui: &AppWindow,
    albums: &[Card],
    artists: &[Card],
    account: &AccountSnapshot,
    cache: &HashMap<String, slint::Image>,
) {
    let row = |card: &Card| FacetRow {
        id: card.id.as_str().into(),
        name: card.name.as_str().into(),
        artist: card.artist.as_str().into(),
        cover: image(cache, &card.image),
    };
    ui.set_album_cards(update_rows(
        ui.get_album_cards(),
        albums.iter().map(row).collect(),
    ));
    ui.set_artist_cards(update_rows(
        ui.get_artist_cards(),
        artists.iter().map(row).collect(),
    ));
    let mut recent: Vec<_> = albums
        .iter()
        .filter(|album| {
            album
                .date_added
                .as_deref()
                .is_some_and(|date| !date.is_empty())
        })
        .collect();
    recent.sort_by(|left, right| right.date_added.cmp(&left.date_added));
    let recent = recent.into_iter().map(row).collect();
    ui.set_recent_album_cards(update_rows(ui.get_recent_album_cards(), recent));
    let previous = ui.get_recent_album_sections();
    let sections = recent_sections(albums, cache)
        .into_iter()
        .map(|mut section| {
            if let Some(old) = previous.iter().find(|old| old.title == section.title) {
                section.rows = update_rows(old.rows, section.rows.iter().collect());
            }
            section
        })
        .collect();
    ui.set_recent_album_sections(update_rows(previous, sections));
    let playlists = account
        .lists
        .iter()
        .map(|playlist| PlaylistRow {
            id: playlist.id.as_str().into(),
            name: playlist.name.as_str().into(),
            editable: playlist.can_edit,
            cover: image(cache, &playlist.artwork),
        })
        .collect();
    ui.set_cloud_playlists(update_rows(ui.get_cloud_playlists(), playlists));
    publish_detail_artwork(ui);
}

async fn cover(
    catalog: CatalogService,
    url: String,
    slot: tokio::sync::OwnedSemaphorePermit,
) -> Result<Thumbnail, String> {
    if let Some(path) = url.strip_prefix("local:") {
        let path = std::path::PathBuf::from(path);
        tokio::task::spawn_blocking(move || {
            // 即使滚动取消了等待，已启动的阻塞解码仍受相同并发上限约束。
            let _slot = slot;
            let artwork = cestbon_library::read_artwork_thumbnail(&path)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "文件没有封面".to_owned())?;
            Ok(Thumbnail {
                width: artwork.width,
                height: artwork.height,
                rgba: artwork.rgba,
            })
        })
        .await
        .map_err(|error| error.to_string())?
    } else {
        catalog
            .thumbnail(url)
            .await
            .map_err(|error| error.to_string())
    }
}
pub fn wire(
    ui: &AppWindow,
    account: AccountService,
    application: ApplicationService,
    catalog: CatalogService,
    handle: &Handle,
) -> LibraryUi {
    ui.on_artist_tracks(|albums| {
        let ids = albums
            .iter()
            .flat_map(|album| album.tracks.iter().map(|row| row.id).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        if ids.iter().all(|id| {
            id.starts_with("apple-music:library-song:") || id.starts_with("apple-music:song:")
        }) {
            ModelRc::new(VecModel::from(ids))
        } else {
            ModelRc::default()
        }
    });
    let demand = Rc::new(RefCell::new(BTreeMap::<String, Instant>::new()));
    let requested = demand.clone();
    ui.global::<LibraryArt>().on_request(move |key| {
        requested
            .borrow_mut()
            .insert(key.to_string(), Instant::now());
    });
    ui.global::<LibraryArt>().on_queue_cover(|covers, entry| {
        covers
            .iter()
            .find(|row| row.entry_id == entry)
            .map(|row| row.cover)
            .unwrap_or_default()
    });
    let (results, mut covers) = mpsc::channel::<Cover>(8);
    let slots = Arc::new(Semaphore::new(4));
    let mut jobs = CoverJobs::default();
    let mut cover_rows = CoverRows::default();
    let targets = Rc::new(RefCell::new(HashMap::<String, LocalCollection>::new()));
    let artist_targets = targets.clone();
    let weak = ui.as_weak();
    ui.on_select_library_artist(move |id| {
        if (id == "all-artists"
            || matches!(
                artist_targets.borrow().get(id.as_str()),
                Some(LocalCollection::Artist(_))
            ))
            && let Some(ui) = weak.upgrade()
            && ui.get_selected_artist_id() != id
        {
            ui.set_library_scroll_y(0.);
            ui.set_selected_artist_id(id);
        }
    });
    let actions = application.clone();
    let weak = ui.as_weak();
    ui.on_library_artist_action(move |action, album, track| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let current = actions.current_snapshot();
        let Some(command) = artist_command(
            &action,
            &album,
            &track,
            &ui.get_artist_albums(),
            &current.added,
        ) else {
            ui.set_action_error("歌曲信息已更新，请重新选择。".into());
            return;
        };
        ui.set_action_error(
            actions
                .try_dispatch(command)
                .err()
                .map_or_else(String::new, |error| error.to_string())
                .into(),
        );
    });
    let selection = targets.clone();
    let actions = application.clone();
    let weak = ui.as_weak();
    ui.on_open_facet(move |mode, id| {
        let id = if mode == "playing-album" {
            let targets = selection.borrow();
            let Some((album, _)) = targets.iter().find(|(_, target)| {
                matches!(target, LocalCollection::AlbumTracks { tracks, .. }
                    if tracks.iter().any(|track| track.as_str() == id.as_str()))
            }) else {
                if let Some(ui) = weak.upgrade() {
                    ui.set_action_error("资料库中没有这首歌所属的专辑。".into());
                }
                return;
            };
            album.as_str().into()
        } else {
            id
        };
        let Some(target) = selection.borrow().get(id.as_str()).cloned() else {
            return;
        };
        if matches!(mode.as_str(), "play" | "shuffle" | "next" | "last") {
            if let LocalCollection::AlbumTracks { tracks, .. } = target {
                let command = if mode == "play" || mode == "shuffle" {
                    let snapshot = actions.current_snapshot();
                    let ordered = tracks
                        .iter()
                        .filter_map(|id| {
                            snapshot
                                .added
                                .iter()
                                .find(|track| track.id() == id)
                                .cloned()
                        })
                        .collect::<Vec<_>>();
                    if ordered.is_empty() {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_action_error("专辑歌曲尚未载入，请先同步资料库。".into());
                        }
                        return;
                    }
                    if mode == "shuffle" {
                        LocalCommand::PlayShuffled(ordered)
                    } else {
                        LocalCommand::PlayTracks {
                            tracks: ordered,
                            first: 0,
                        }
                    }
                } else {
                    LocalCommand::EnqueueSelection {
                        tracks,
                        next: mode == "next",
                    }
                };
                if let Err(error) = actions.try_dispatch(command)
                    && let Some(ui) = weak.upgrade()
                {
                    ui.set_action_error(error.to_string().into());
                }
            }
            return;
        }
        if let Some(ui) = weak.upgrade() {
            match actions.try_dispatch(LocalCommand::OpenCollection(target)) {
                Ok(()) => {
                    ui.set_local_detail_facet_id(id);
                    ui.set_local_detail_artwork(slint::Image::default());
                    ui.set_local_detail_artist("".into());
                    publish_detail_artwork(&ui);
                    ui.invoke_navigate("local-detail".into());
                }
                Err(error) => ui.set_action_error(error.to_string().into()),
            }
        }
    });
    let mut user = account.subscribe();
    let mut local = application.subscribe();
    user.mark_changed();
    local.mark_changed();
    let mut previous_user = AccountSnapshot::default();
    let mut previous_local = application.current_snapshot();
    let mut initial = true;
    let (mut albums, mut artists) = (Vec::new(), Vec::new());
    let mut cache = HashMap::new();
    let mut attempted = HashSet::new();
    let mut artwork_revision = catalog.artwork_revision();
    let mut catalog_covers = HashMap::<String, String>::new();
    let mut search = catalog.subscribe();
    let mut browse = catalog.collections.subscribe();
    search.mark_changed();
    browse.mark_changed();
    let mut previous_cover_url = None;
    let mut album_url = None;
    let mut cloud_url = None;
    let mut previous_artist_id = ui.get_selected_artist_id();
    let mut previous_keys = Vec::<String>::new();
    let mut wanted_urls = Vec::<String>::new();
    let mut queue_urls = BTreeMap::new();
    let playing_task = Rc::new(RefCell::new(None::<JoinHandle<()>>));
    let pending_cover = playing_task.clone();
    let (playing_tx, mut playing_rx) = mpsc::channel(2);
    let mut requested_track = None;
    let mut requested_catalog_id = None;
    let mut playing_refresh = false;
    let mut playing_cache = HashMap::<String, slint::Image>::new();
    let runtime = handle.clone();
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else { return };
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        ui.global::<LibraryArt>().set_viewport_width(size.width);
        ui.global::<LibraryArt>().set_viewport_height(size.height);
        let mut demand = demand.borrow_mut();
        demand.retain(|_, seen| seen.elapsed() < VISIBLE_COVER_LIFETIME);
        let mut keys: Vec<_> = demand.keys().cloned().collect();
        drop(demand);
        if ui.get_page_id() == "local-detail" && !ui.get_local_detail_facet_id().is_empty() {
            keys.push(ui.get_local_detail_facet_id().to_string());
        }
        if ui.get_page_id() == "lists" && !ui.get_cloud_id().is_empty() {
            keys.push(format!("playlist:{}", ui.get_cloud_id()));
        }
        let visible_changed = keys != previous_keys;
        let revision = catalog.artwork_revision();
        let artwork_changed = revision != artwork_revision;
        artwork_revision = revision;
        let catalog_changed =
            search.has_changed().unwrap_or(false) || browse.has_changed().unwrap_or(false);
        if !initial
            && !visible_changed
            && !catalog_changed
            && !artwork_changed
            && !user.has_changed().unwrap_or(false)
            && !local.has_changed().unwrap_or(false)
            && covers.is_empty()
            && playing_rx.is_empty()
            && !playing_refresh
            && ui.get_selected_artist_id() == previous_artist_id
        {
            return;
        }
        let current_user = user.borrow_and_update().clone();
        let current_local = local.borrow_and_update().clone();
        let queue_changed = !Arc::ptr_eq(&current_local.queue, &previous_local.queue)
            || !Arc::ptr_eq(&current_local.recent, &previous_local.recent);
        let selected = current_local
            .preparing
            .as_ref()
            .or(current_local.current.as_ref());
        let catalog_art_changed = if catalog_changed {
            catalog_covers.retain(|id, _| selected.is_some_and(|e| e.track.id().as_str() == id));
            let search = search.borrow_and_update();
            let collection = browse.borrow_and_update();
            remember_catalog_covers(
                search.hits.iter().chain(collection.rows.iter()),
                &mut catalog_covers,
                &mut cache,
                selected.map(|e| e.track.id().as_str()),
            )
        } else {
            false
        };
        let selected_url = selected.and_then(|entry| {
            entry
                .track
                .artwork_url()
                .map(str::to_owned)
                .or_else(|| catalog_covers.get(entry.track.id().as_str()).cloned())
        });
        let selected_changed = selected_url != previous_cover_url;
        let selected_id = selected.map(|entry| entry.track.id().clone());
        let track_changed = selected_id != requested_track;
        let songs_changed = !Arc::ptr_eq(&current_user.library_songs, &previous_user.library_songs)
            || !Arc::ptr_eq(&current_user.tracks, &previous_user.tracks);
        if track_changed || songs_changed {
            let catalog_id = selected_id
                .as_ref()
                .and_then(|id| catalog_cover_id(id, &current_user));
            if track_changed || requested_catalog_id != catalog_id {
                requested_catalog_id = catalog_id;
                if let Some(task) = pending_cover.borrow_mut().take() {
                    task.abort();
                }
                let recent_track = requested_track.take();
                requested_track = selected_id.clone();
                playing_cache.retain(|key, _| {
                    selected_id.as_ref().is_some_and(|id| id.as_str() == key)
                        || recent_track.as_ref().is_some_and(|id| id.as_str() == key)
                });
                playing_refresh = selected_id
                    .as_ref()
                    .is_some_and(|id| !playing_cache.contains_key(id.as_str()));
            }
        }
        playing_refresh |= artwork_changed && selected_id.is_some();
        if playing_refresh
            && pending_cover
                .borrow()
                .as_ref()
                .is_none_or(|task| task.is_finished())
        {
            playing_refresh = false;
            if let (Some(id), Some(catalog_id)) = (&selected_id, requested_catalog_id.clone()) {
                let id = id.clone();
                let catalog = catalog.clone();
                let tx = playing_tx.clone();
                *pending_cover.borrow_mut() = Some(runtime.spawn(async move {
                    let result = catalog.playing_artwork(&catalog_id).await;
                    let _ = tx.send((id, result)).await;
                }));
            }
        }
        let mut playing_art_changed = false;
        while let Ok((id, result)) = playing_rx.try_recv() {
            if selected_id.as_ref() != Some(&id) {
                continue;
            }
            match result {
                Ok(Some(pixels)) if !same_pixels(playing_cache.get(id.as_str()), &pixels) => {
                    playing_cache.insert(
                        id.to_string(),
                        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
                            &pixels.rgba,
                            pixels.width,
                            pixels.height,
                        )),
                    );
                    playing_art_changed = true;
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "当前歌曲封面无法载入"),
            }
        }
        let changed = initial
            || !Arc::ptr_eq(&current_user.library_albums, &previous_user.library_albums)
            || !Arc::ptr_eq(
                &current_user.library_artists,
                &previous_user.library_artists,
            )
            || !Arc::ptr_eq(&current_user.lists, &previous_user.lists)
            || !Arc::ptr_eq(&current_local.added, &previous_local.added);
        let mut changed_urls = HashSet::new();
        if catalog_art_changed && let Some(url) = &selected_url {
            changed_urls.insert(url.clone());
        }
        if changed {
            initial = false;
            (albums, artists) = cards(&current_local.added, &current_user);
            cover_rows = CoverRows::new(&albums, &artists, &current_user);
            *targets.borrow_mut() = albums
                .iter()
                .chain(artists.iter())
                .map(|card| (card.id.clone(), card.target.clone()))
                .collect();
        }
        let queue_visible = keys
            .iter()
            .any(|key| key.starts_with("queue:") || key.starts_with("cloud-row:"));
        let mut queue_art_changed = false;
        if (queue_visible || !queue_urls.is_empty())
            && (visible_changed
                || changed
                || queue_changed
                || catalog_changed
                || !Arc::ptr_eq(&current_user.tracks, &previous_user.tracks))
        {
            let mut next = queue_cover_urls(
                &keys,
                &current_local.queue,
                &current_local.recent,
                &albums,
                &catalog_covers,
            );
            for key in &keys {
                if let Some(index) = key
                    .strip_prefix("cloud-row:")
                    .and_then(|i| i.parse::<usize>().ok())
                    && let Some(item) = current_user.tracks.get(index)
                    && let Some(url) = item.track.artwork_url()
                {
                    next.insert(key.clone(), url.to_owned());
                }
            }
            queue_art_changed = queue_urls != next;
            queue_urls = next;
        }
        // 曲目封面只在换歌或资料库变更时查找，滚动和其他卡片到图不扫描曲库。
        if changed || track_changed {
            album_url = playing_album_url(&current_local, &albums);
        }
        if changed || songs_changed || track_changed || selected_changed {
            cloud_url = if selected_url.is_none() && album_url.is_none() {
                selected.and_then(|entry| cloud_artwork_url(&entry.track, &current_user))
            } else {
                None
            };
        }
        let playing_urls = [&selected_url, &album_url, &cloud_url];
        let needs_urls = changed
            || selected_changed
            || track_changed
            || songs_changed
            || visible_changed
            || queue_art_changed;
        if needs_urls {
            let mut urls = Vec::new();
            for url in playing_urls.into_iter().flatten() {
                if !urls.contains(url) {
                    urls.push(url.clone());
                }
            }
            for key in &keys {
                let url = if let Some(id) = key.strip_prefix("queue:") {
                    queue_urls.get(id)
                } else if key.starts_with("cloud-row:") {
                    queue_urls.get(key)
                } else {
                    cover_rows.urls.get(key)
                };
                if let Some(url) = url
                    && !urls.contains(url)
                {
                    urls.push(url.clone());
                }
            }
            urls.truncate(COVER_CACHE_BYTES / (512 * 512 * 4));
            wanted_urls = urls;
            previous_keys = keys;
        }
        if needs_urls || artwork_changed {
            attempted.retain(|url| wanted_urls.contains(url));
            // 只有手动刷新才使同一 URL 的旧任务失效，滚动保留交集。
            jobs.retain(if artwork_changed { &[] } else { &wanted_urls });
            for url in &wanted_urls {
                if jobs.tasks.contains_key(url)
                    || (!artwork_changed && (cache.contains_key(url) || attempted.contains(url)))
                {
                    continue;
                }
                jobs.next += 1;
                let id = jobs.next;
                let (slots, results, catalog) = (slots.clone(), results.clone(), catalog.clone());
                let key = url.clone();
                let task = runtime.spawn(async move {
                    let Ok(slot) = slots.acquire_owned().await else {
                        return;
                    };
                    let pixels = cover(catalog, key.clone(), slot).await;
                    let _ = results
                        .send(Cover {
                            id,
                            url: key,
                            pixels,
                        })
                        .await;
                });
                jobs.tasks.insert(url.clone(), (id, task));
            }
        }
        while let Ok(result) = covers.try_recv() {
            if !jobs.finish(&result) {
                continue;
            }
            attempted.insert(result.url.clone());
            if let Ok(pixels) = result.pixels
                && !same_pixels(cache.get(&result.url), &pixels)
            {
                changed_urls.insert(result.url.clone());
                cache.insert(
                    result.url,
                    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
                        &pixels.rgba,
                        pixels.width,
                        pixels.height,
                    )),
                );
            }
        }
        if needs_urls || !changed_urls.is_empty() {
            retain_visible_covers(&mut cache, &wanted_urls, &mut changed_urls);
        }
        if queue_art_changed || queue_urls.values().any(|url| changed_urls.contains(url)) {
            let art = ui.global::<LibraryArt>();
            let rows: Vec<_> = queue_urls
                .iter()
                .filter_map(|(id, url)| {
                    Some(QueueCover {
                        entry_id: id.as_str().into(),
                        cover: cache.get(url)?.clone(),
                    })
                })
                .collect();
            // 纯回调依赖模型本身，替换可见队列的小模型才能让已有行重新取图。
            art.set_queue_covers(ModelRc::new(VecModel::from(rows)));
        }
        if changed {
            publish(&ui, &albums, &artists, &current_user, &cache);
            cover_rows.index(&ui);
        } else if !changed_urls.is_empty() {
            cover_rows.apply(&ui, &changed_urls, &cache);
        }
        if changed
            && ui.get_selected_artist_id() == previous_artist_id
            && !previous_artist_id.is_empty()
            && previous_artist_id != "all-artists"
        {
            let name = ui.get_artist_detail_name();
            ui.set_selected_artist_id(
                artists
                    .iter()
                    .find(|artist| {
                        artist.name == name.as_str()
                            || artist.aliases.iter().any(|alias| alias == name.as_str())
                    })
                    .map_or("", |artist| artist.id.as_str())
                    .into(),
            );
        }
        if changed || ui.get_selected_artist_id() != previous_artist_id {
            publish_artist(&ui, &albums, &artists, &current_local.added, &cache);
            let name = ui.get_artist_detail_name();
            let linked = current_user
                .library_songs
                .iter()
                .find(|s| s.track.artist() == Some(name.as_str()))
                .and_then(|s| s.links.artist.as_ref());
            let id = current_user
                .library_artists
                .iter()
                .find(|a| linked == Some(&a.id) || a.name == name.as_str())
                .and_then(|a| a.catalog_id.as_deref());
            ui.set_artist_catalog_id(id.unwrap_or_default().into());
            cover_rows.index_artist(&ui);
        }
        previous_artist_id = ui.get_selected_artist_id();
        if changed
            || track_changed
            || songs_changed
            || selected_changed
            || playing_art_changed
            || playing_urls
                .into_iter()
                .flatten()
                .any(|url| changed_urls.contains(url))
        {
            let artwork = selected_id
                .as_ref()
                .and_then(|id| playing_cache.get(id.as_str()))
                .or_else(|| selected_url.as_ref().and_then(|url| cache.get(url)))
                .or_else(|| album_url.as_ref().and_then(|url| cache.get(url)))
                .or_else(|| cloud_url.as_ref().and_then(|url| cache.get(url)))
                .cloned()
                .unwrap_or_default();
            if ui.get_library_artwork() != artwork {
                ui.set_library_artwork(artwork);
            }
        }
        previous_cover_url = selected_url;
        previous_user = current_user;
        previous_local = current_local;
    });
    LibraryUi {
        _timer: timer,
        playing_task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_bridge::library::Collection;

    #[test]
    fn duplicate_albums_share_one_card_and_only_unambiguous_artwork() {
        let track = Track::new(
            TrackId::new("apple-music:library-song:i.1").unwrap(),
            "我记得",
        )
        .unwrap()
        .with_metadata(Some("赵雷".into()), Some("署前街少年".into()), None);
        let album = |id: &str, url: &str| Collection {
            id: id.into(),
            catalog_id: None,
            name: "署前街少年".into(),
            artist: Some("赵雷".into()),
            artwork: Some(url.into()),
            date_added: None,
        };
        let mut account = AccountSnapshot {
            library_songs: vec![cestbon_bridge::account::CloudTrack {
                track: track.clone(),
                catalog_song: Some("1722409792".into()),
                links: Default::default(),
            }]
            .into(),
            library_albums: vec![album("1", "cover"), album("2", "cover")].into(),
            ..Default::default()
        };
        assert_eq!(
            catalog_cover_id(track.id(), &account).unwrap().as_str(),
            "apple-music:song:1722409792"
        );
        let queue = [QueueEntry {
            id: cestbon_domain::QueueEntryId(37),
            track: track.clone(),
        }];
        let (albums, _) = cards(std::slice::from_ref(&track), &account);
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, "album:cloud:1");
        let visible = ["queue:37".into()];
        assert_eq!(
            queue_cover_urls(&visible, &queue, &[], &albums, &HashMap::new())["37"],
            "cover"
        );
        account.library_albums = vec![album("1", "one"), album("2", "two")].into();
        let (albums, _) = cards(std::slice::from_ref(&track), &account);
        assert!(queue_cover_urls(&visible, &queue, &[], &albums, &HashMap::new()).is_empty());
        let (albums, _) = cards(&[track.with_artwork_url(Some("track-art"))], &account);
        assert_eq!(
            queue_cover_urls(&visible, &queue, &[], &albums, &HashMap::new())["37"],
            "track-art"
        );
    }

    #[tokio::test]
    #[ignore = "使用公开目录读取赵雷的录音室和现场版曲目封面"]
    async fn zhao_lei_live_cover() {
        let catalog = cestbon_application::CatalogRuntime::spawn(
            &Handle::current(),
            crate::create_catalog_provider("cn"),
        );
        for (index, id) in ["1722409792", "1779898884", "1722413132"]
            .iter()
            .enumerate()
        {
            let track = Track::new(
                TrackId::new(format!("apple-music:library-song:i.{index}")).unwrap(),
                "曲目",
            )
            .unwrap();
            let account = AccountSnapshot {
                library_songs: vec![cestbon_bridge::account::CloudTrack {
                    track: track.clone(),
                    catalog_song: Some((*id).into()),
                    links: Default::default(),
                }]
                .into(),
                ..Default::default()
            };
            let key = catalog_cover_id(track.id(), &account).unwrap();
            let art = catalog
                .service()
                .playing_artwork(&key)
                .await
                .unwrap()
                .unwrap();
            assert!(art.width >= 512 && art.width == art.height);
            println!("目录 {id} 封面 {}×{}", art.width, art.height);
        }
        catalog.shutdown().await.unwrap();
    }

    #[test]
    fn queue_and_history_use_the_recommendation_cover_without_an_open_catalog_page() {
        let url = "https://is1.mzstatic.com/image/{w}x{h}.jpg";
        let track = Track::new(TrackId::new("apple-music:song:33").unwrap(), "山海")
            .unwrap()
            .with_artwork_url(Some(url));
        let queue = [QueueEntry {
            id: cestbon_domain::QueueEntryId(31),
            track: track.clone(),
        }];
        let keys = ["queue:31".into(), "queue:apple-music:song:33".into()];
        let covers = queue_cover_urls(&keys, &queue, &[track], &[], &HashMap::new());
        assert_eq!(covers["31"], url);
        assert_eq!(covers["apple-music:song:33"], url);
    }

    #[test]
    fn queue_covers_follow_visible_entry_ids_across_duplicates_and_reordering() {
        use cestbon_domain::QueueEntryId;
        let track = |id, artist: &str| {
            Track::new(TrackId::new(id).unwrap(), "同名歌曲")
                .unwrap()
                .with_metadata(Some(artist.into()), Some("同名专辑".into()), None)
        };
        let first = track("local:/a.flac", "甲");
        let second = track("local:/b.flac", "乙");
        let (albums, _) = cards(
            &[first.clone(), second.clone()],
            &AccountSnapshot::default(),
        );
        let mut queue = [first.clone(), second, first].map(|track| QueueEntry {
            id: QueueEntryId(0),
            track,
        });
        for (index, entry) in queue.iter_mut().enumerate() {
            entry.id = QueueEntryId(41 + index as u64);
        }
        let visible = ["queue:41".into(), "queue:43".into()];
        let expected = BTreeMap::from([
            ("41".to_owned(), "local:/a.flac".to_owned()),
            ("43".to_owned(), "local:/a.flac".to_owned()),
        ]);
        queue.swap(0, 1);
        assert_eq!(
            queue_cover_urls(&visible, &queue, &[], &albums, &HashMap::new()),
            expected
        );
        let next = queue_cover_urls(&["queue:42".into()], &queue, &[], &albums, &HashMap::new());
        assert_eq!(next.len(), 1);
        assert_eq!(next["42"], "local:/b.flac");
        assert!(queue_cover_urls(&[], &queue, &[], &albums, &HashMap::new()).is_empty());
    }

    #[test]
    fn library_cards_keep_identity_when_albums_and_artists_are_inserted() {
        let make = |id, artist: &str, album: &str| {
            Track::new(TrackId::new(id).unwrap(), "歌曲")
                .unwrap()
                .with_metadata(Some(artist.into()), Some(album.into()), None)
        };
        let original = make("local:/b.flac", "乙", "同名专辑");
        let (before, artists) = cards(std::slice::from_ref(&original), &AccountSnapshot::default());
        let (after, changed_artists) = cards(
            &[make("local:/a.flac", "甲", "同名专辑"), original],
            &AccountSnapshot::default(),
        );
        assert_eq!(
            before[0].id,
            after.iter().find(|album| album.artist == "乙").unwrap().id
        );
        assert_ne!(after[0].id, after[1].id);
        assert_eq!(
            artists[0].id,
            changed_artists
                .iter()
                .find(|artist| artist.name == "乙")
                .unwrap()
                .id
        );
    }

    #[test]
    fn recent_sections_keep_nested_model_identity_during_cover_updates() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let account = AccountSnapshot {
            library_albums: vec![Collection {
                catalog_id: None,
                id: "a".into(),
                name: "专辑".into(),
                artist: None,
                artwork: Some("cover".into()),
                date_added: Some("2026-12-11".into()),
            }]
            .into(),
            ..Default::default()
        };
        let song = Track::new(TrackId::new("apple-music:library-song:1").unwrap(), "歌曲")
            .unwrap()
            .with_metadata(None, Some("专辑".into()), None);
        let (albums, artists) = cards(&[song], &account);
        publish(&ui, &albums, &artists, &account, &HashMap::new());
        let previous = ui.get_recent_album_sections().row_data(0).unwrap().rows;
        let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
            &[255u8; 16],
            2,
            2,
        ));
        let mut index = CoverRows::new(&albums, &artists, &account);
        index.index(&ui);
        let changed = HashSet::from(["cover".into()]);
        index.apply(&ui, &changed, &HashMap::from([("cover".into(), image)]));
        let current = ui.get_recent_album_sections().row_data(0).unwrap().rows;
        assert_eq!(previous, current);
        for rows in [
            previous.clone(),
            ui.get_album_cards(),
            ui.get_recent_album_cards(),
        ] {
            assert_eq!(rows.row_data(0).unwrap().cover.size().width, 2);
        }
        index.apply(&ui, &changed, &HashMap::new());
        assert_eq!(previous.row_data(0).unwrap().cover.size().width, 0);
    }

    #[tokio::test]
    async fn scrolling_preserves_shared_cover_jobs_and_rejects_late_results() {
        let mut jobs = CoverJobs::default();
        let keep = tokio::spawn(std::future::pending::<()>());
        let remove = tokio::spawn(std::future::pending::<()>());
        let retained = keep.abort_handle();
        let cancelled = remove.abort_handle();
        jobs.tasks.insert("middle".into(), (2, keep));
        jobs.tasks.insert("top".into(), (3, remove));
        jobs.retain(&["middle".into(), "bottom".into()]);
        tokio::task::yield_now().await;
        assert!(!retained.is_finished());
        assert!(cancelled.is_finished());
        let stale = Cover {
            id: 1,
            url: "middle".into(),
            pixels: Err(String::new()),
        };
        assert!(!jobs.finish(&stale));
        assert!(jobs.tasks.contains_key("middle"));
    }

    #[test]
    fn library_cover_demands_follow_the_visible_grid_after_scrolling() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.set_page_id("local-albums".into());
        ui.set_reduced_motion(true);
        ui.set_album_cards(ModelRc::new(VecModel::from(
            (0..100)
                .map(|i| FacetRow {
                    id: format!("album:{i}").into(),
                    name: format!("专辑 {i}").into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        )));
        ui.show().unwrap();
        ui.window().set_size(slint::LogicalSize::new(1246., 767.));
        ui.global::<LibraryArt>().set_viewport_width(1246.);
        ui.global::<LibraryArt>().set_viewport_height(767.);
        let requested = Rc::new(RefCell::new(HashSet::<String>::new()));
        let sink = requested.clone();
        ui.global::<LibraryArt>().on_request(move |key| {
            sink.borrow_mut().insert(key.to_string());
        });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
        let first = requested.borrow().clone();
        assert!(
            first.contains("album:0"),
            "visible first cover must have nonzero bounds"
        );
        assert!(
            first.len() < 30,
            "offscreen album covers must not request decoding"
        );
        requested.borrow_mut().clear();
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(800., 400.),
                delta_x: 0.,
                delta_y: -1500.,
            });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
        let after = requested.borrow();
        assert!(!after.is_empty());
        assert!(!after.contains("album:0"));
        assert!(after.iter().any(|id| !first.contains(id)));
        ui.hide().unwrap();
    }

    #[test]
    fn library_cover_loads_on_demand_and_reloads_after_leaving_the_viewport() {
        use cestbon_application::{ApplicationRuntime, CatalogRuntime};
        use cestbon_bridge::account::AccountRuntime;
        i_slint_backend_testing::init_no_event_loop();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let directory =
            std::env::temp_dir().join(format!("cestbon-demand-cover-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("cover.png"),
            include_bytes!("../tests/fixtures/night-notes.png"),
        )
        .unwrap();
        let track = Track::new(
            TrackId::new(format!("local:{}", directory.join("song.wav").display())).unwrap(),
            "夜航",
        )
        .unwrap()
        .with_metadata(Some("艺人".into()), Some("专辑".into()), None);
        let application = ApplicationRuntime::spawn(
            runtime.handle(),
            ApplicationSnapshot {
                added: vec![track].into(),
                ..Default::default()
            },
        );
        let account = AccountRuntime::spawn(runtime.handle(), None, None);
        let catalog = CatalogRuntime::spawn(runtime.handle(), None);
        let ui = AppWindow::new().unwrap();
        ui.set_page_id("settings".into());
        let library = wire(
            &ui,
            account.service(),
            application.service(),
            catalog.service(),
            runtime.handle(),
        );
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
        let cards = ui.get_album_cards();
        let first = cards.row_data(0).unwrap();
        assert_eq!(first.cover.size().width, 0);
        let load_visible = || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                ui.global::<LibraryArt>().invoke_request(first.id.clone());
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
                if cards.row_data(0).unwrap().cover.size().width > 0 {
                    break;
                }
                assert!(Instant::now() < deadline, "visible cover did not load");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(cards.row_data(0).unwrap().cover.size().width <= 512);
        };
        load_visible();
        std::thread::sleep(VISIBLE_COVER_LIFETIME + Duration::from_millis(30));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
        assert_eq!(
            cards.row_data(0).unwrap().cover.size().width,
            0,
            "offscreen model retained pixels"
        );
        load_visible();
        drop(library);
        runtime.block_on(catalog.shutdown()).unwrap();
        runtime.block_on(account.shutdown()).unwrap();
        runtime.block_on(application.shutdown()).unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn catalog_cover_delivery_settles_without_invalidating_the_player_on_idle_ticks() {
        use cestbon_application::{ApplicationRuntime, CatalogRuntime};
        use cestbon_bridge::account::AccountRuntime;
        use cestbon_domain::{
            CatalogFailure, CatalogKind, CatalogProvider, QueueEntry, QueueEntryId,
        };
        use slint::private_unstable_api::re_exports::PropertyTracker;

        struct Provider(SearchHit);
        impl CatalogProvider for Provider {
            fn search(&self, _: String, _: u32) -> cestbon_domain::CatalogSearchFuture<'_> {
                Box::pin(async { Ok(vec![self.0.clone()]) })
            }
            fn browse(
                &self,
                _: cestbon_domain::BrowseTarget,
                _: u32,
            ) -> cestbon_domain::BrowseFuture<'_> {
                Box::pin(async { Err(CatalogFailure::Unavailable) })
            }
            fn thumbnail(&self, _: String) -> cestbon_domain::ThumbnailFuture<'_> {
                Box::pin(async { Err(CatalogFailure::Unavailable) })
            }
        }
        i_slint_backend_testing::init_no_event_loop();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let ui = AppWindow::new().unwrap();
        let track = Track::new(TrackId::new("apple-music:song:42").unwrap(), "夜航").unwrap();
        let application = ApplicationRuntime::spawn(
            runtime.handle(),
            ApplicationSnapshot {
                current: Some(QueueEntry {
                    id: QueueEntryId(1),
                    track: track.clone(),
                }),
                ..Default::default()
            },
        );
        let account = AccountRuntime::spawn(runtime.handle(), None, None);
        let catalog = CatalogRuntime::spawn(
            runtime.handle(),
            Some(Arc::new(Provider(SearchHit {
                kind: CatalogKind::Song,
                external_id: "42".into(),
                track: Some(track),
                title: "夜航".into(),
                subtitle: String::new(),
                top: false,
                share_url: None,
                artwork_url: Some("fixture-cover".into()),
                artwork: Some(Arc::new(Thumbnail {
                    width: 2,
                    height: 2,
                    rgba: vec![255; 16],
                })),
            }))),
        );
        catalog.service().try_search("夜航".into()).unwrap();
        runtime.block_on(async {
            let mut updates = catalog.service().subscribe();
            tokio::time::timeout(
                Duration::from_secs(3),
                updates.wait_for(|s| !s.hits.is_empty()),
            )
            .await
            .unwrap()
            .unwrap();
        });
        let library = wire(
            &ui,
            account.service(),
            application.service(),
            catalog.service(),
            runtime.handle(),
        );
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
        assert_eq!(ui.get_library_artwork().size().width, 2);
        let dependency = Box::pin(PropertyTracker::<false>::default());
        dependency.as_ref().evaluate(|| ui.get_library_artwork());
        for _ in 0..20 {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
            assert!(
                !dependency.is_dirty(),
                "idle cover polling scheduled a repaint"
            );
        }
        drop(library);
        runtime.block_on(catalog.shutdown()).unwrap();
        runtime.block_on(account.shutdown()).unwrap();
        runtime.block_on(application.shutdown()).unwrap();
    }

    #[test]
    fn artist_sections_keep_compilation_identity_and_only_the_selected_artists_songs() {
        let make = |id: &str, artist: &str, album: Option<&str>| {
            Track::new(TrackId::new(id).unwrap(), "同名歌曲")
                .unwrap()
                .with_metadata(Some(artist.into()), album.map(Into::into), None)
        };
        let tracks = vec![
            make("apple-music:library-song:a", "艺人甲", Some("合辑")),
            make("apple-music:library-song:b", "艺人乙", Some("合辑")),
            make("local:/solo.flac", "艺人甲", Some("个人专辑")),
            make("local:/untagged.flac", "艺人甲", None),
        ];
        let account = AccountSnapshot {
            library_albums: vec![Collection {
                catalog_id: None,
                id: "compilation".into(),
                name: "合辑".into(),
                artist: Some("群星".into()),
                artwork: Some("https://example.invalid/cover".into()),
                date_added: None,
            }]
            .into(),
            ..Default::default()
        };
        let (albums, _) = cards(&tracks, &account);
        let groups = artist_groups(Some("艺人甲"), &[], &albums, &tracks);
        assert_eq!(groups.len(), 3);
        let compilation = groups.iter().find(|group| group.title == "合辑").unwrap();
        assert_eq!(compilation.tracks, [tracks[0].clone()]);
        assert_eq!(
            compilation.image.as_deref(),
            Some("https://example.invalid/cover")
        );
        assert_eq!(groups.last().unwrap().title, "其他歌曲");
        assert_eq!(groups.last().unwrap().tracks, [tracks[3].clone()]);
        assert_eq!(
            artist_groups(None, &[], &albums, &tracks)
                .iter()
                .map(|group| group.tracks.len())
                .sum::<usize>(),
            tracks.len()
        );
    }

    #[test]
    fn artist_playback_starts_at_the_selected_song_and_queue_actions_keep_their_scope() {
        let tracks: Vec<_> = (0..3)
            .map(|index| {
                Track::new(
                    TrackId::new(format!("local:{index}")).unwrap(),
                    format!("歌曲{index}"),
                )
                .unwrap()
            })
            .collect();
        let albums = ModelRc::new(VecModel::from(vec![
            ArtistAlbum {
                id: "first".into(),
                tracks: ModelRc::new(VecModel::from(
                    tracks[..2]
                        .iter()
                        .map(|track| crate::player_ui::row(track.id().to_string(), track))
                        .collect::<Vec<_>>(),
                )),
                ..Default::default()
            },
            ArtistAlbum {
                id: "second".into(),
                tracks: ModelRc::new(VecModel::from(vec![crate::player_ui::row(
                    tracks[2].id().to_string(),
                    &tracks[2],
                )])),
                ..Default::default()
            },
        ]));
        match artist_command("play", "first", "local:1", &albums, &tracks).unwrap() {
            LocalCommand::PlayTracks {
                tracks: selected,
                first,
            } => {
                assert_eq!(selected, tracks[..2]);
                assert_eq!(first, 1);
            }
            _ => panic!("应从所选歌曲开始连续播放"),
        }
        match artist_command("next", "first", "local:1", &albums, &tracks).unwrap() {
            LocalCommand::QueueTracks {
                tracks: selected,
                next,
            } => {
                assert_eq!(selected, [tracks[1].clone()]);
                assert!(next);
            }
            _ => panic!("应仅将所选歌曲插播"),
        }
        match artist_command("last", "", "", &albums, &tracks).unwrap() {
            LocalCommand::QueueTracks {
                tracks: selected,
                next,
            } => {
                assert_eq!(selected, tracks);
                assert!(!next);
            }
            _ => panic!("应追加艺人的全部已显示歌曲"),
        }
        assert!(artist_command("play", "first", "local:2", &albums, &tracks).is_none());
    }

    #[test]
    fn recent_dates_use_real_iso_days_and_keep_missing_or_future_dates_separate() {
        assert_eq!(iso_day("1970-01-01"), Some(0));
        assert_eq!(
            iso_day("2024-03-01").unwrap() - iso_day("2024-02-28").unwrap(),
            2
        );
        assert_eq!(iso_day("2025-02-29"), None);
        let today = iso_day("2026-12-09");
        for (date, group) in [
            (Some("2026-12-09T02:03:04Z"), 0),
            (Some("2026-11-01"), 1),
            (Some("2026-08-01"), 2),
            (Some("2026-01-01"), 3),
            (None, 4),
            (Some("invalid"), 4),
            (Some("2027-01-01"), 4),
        ] {
            assert_eq!(recent_bucket(date, today), group, "{date:?}");
        }
    }
    #[test]
    fn playing_artwork_uses_track_identity_and_clears_on_an_unmatched_replacement() {
        use cestbon_domain::{QueueEntry, QueueEntryId};
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let first = Track::new(TrackId::new("apple:one").unwrap(), "同名歌曲").unwrap();
        let other = Track::new(TrackId::new("apple:two").unwrap(), "同名歌曲").unwrap();
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(2, 2);
        pixels
            .make_mut_slice()
            .fill(slint::Rgba8Pixel::new(80, 140, 190, 255));
        let cache = HashMap::from([("封面".to_owned(), slint::Image::from_rgba8(pixels))]);
        let cards = [Card {
            id: "album:one".into(),
            name: "专辑".into(),
            artist: "艺人".into(),
            image: Some("封面".into()),
            date_added: None,
            aliases: Vec::new(),
            target: LocalCollection::AlbumTracks {
                name: "专辑".into(),
                tracks: vec![first.id().clone()],
            },
        }];
        let mut state = ApplicationSnapshot {
            current: Some(QueueEntry {
                id: QueueEntryId(1),
                track: first,
            }),
            ..Default::default()
        };
        ui.set_library_artwork(image(&cache, &playing_album_url(&state, &cards)));
        assert_eq!(ui.get_library_artwork().size().width, 2);
        state.preparing = Some(QueueEntry {
            id: QueueEntryId(2),
            track: other,
        });
        ui.set_library_artwork(image(&cache, &playing_album_url(&state, &cards)));
        assert_eq!(ui.get_library_artwork().size().width, 0);
    }

    #[test]
    fn detail_artwork_follows_the_selected_facet_cache_without_changing_selection() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.set_local_detail_facet_id("album:1".into());
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(2, 2);
        pixels
            .make_mut_slice()
            .fill(slint::Rgba8Pixel::new(80, 140, 190, 255));
        ui.set_album_cards(ModelRc::new(VecModel::from(vec![FacetRow {
            id: "album:1".into(),
            name: "专辑一".into(),
            artist: "艺人甲".into(),
            cover: slint::Image::from_rgba8(pixels),
        }])));
        publish_detail_artwork(&ui);
        assert_eq!(ui.get_local_detail_artwork().size().width, 2);
        assert_eq!(ui.get_local_detail_artist(), "艺人甲");
        ui.set_local_detail_facet_id("album:2".into());
        ui.set_local_detail_artwork(slint::Image::default());
        publish_detail_artwork(&ui);
        assert_eq!(ui.get_local_detail_artwork().size().width, 0);
    }

    #[test]
    fn album_cards_keep_artist_identity_and_real_cloud_artwork() {
        let tracks = ["艺人甲", "艺人乙"]
            .into_iter()
            .enumerate()
            .map(|(index, artist)| {
                Track::new(
                    TrackId::new(format!("local:/fixture{index}.m4a")).unwrap(),
                    "同名曲目",
                )
                .unwrap()
                .with_metadata(Some(artist.into()), Some("同名专辑".into()), None)
            })
            .collect::<Vec<_>>();
        let account = AccountSnapshot {
            library_albums: vec![Collection {
                catalog_id: None,
                id: "album.1".into(),
                name: "同名专辑".into(),
                artist: Some("艺人乙".into()),
                artwork: Some("https://example.invalid/real-cover".into()),
                date_added: Some("2026-12-05".into()),
            }]
            .into(),
            ..Default::default()
        };
        let (albums, _) = cards(&tracks, &account);
        assert_eq!(albums.len(), 2);
        assert!(albums.iter().any(|card| card.artist == "艺人乙"
            && card.image.as_deref() == Some("https://example.invalid/real-cover")));
        for card in &albums {
            let LocalCollection::AlbumTracks {
                name,
                tracks: selected,
            } = &card.target
            else {
                panic!("专辑缺少明确歌曲列表")
            };
            assert_eq!(name, "同名专辑");
            assert_eq!(selected.len(), 1);
            assert_eq!(
                tracks
                    .iter()
                    .find(|track| track.id() == &selected[0])
                    .unwrap()
                    .artist(),
                Some(card.artist.as_str())
            );
        }
        assert_eq!(
            albums
                .iter()
                .find(|card| card.artist == "艺人乙")
                .unwrap()
                .date_added
                .as_deref(),
            Some("2026-12-05")
        );
    }

    #[test]
    fn compilation_uses_one_library_album_and_keeps_other_local_artists_separate() {
        let make = |id: &str, artist: &str, album: &str| {
            Track::new(TrackId::new(id).unwrap(), "测试歌曲")
                .unwrap()
                .with_metadata(Some(artist.into()), Some(album.into()), None)
        };
        let tracks = vec![
            make("apple-music:library-song:one", "歌手甲", "合辑"),
            make("apple-music:library-song:two", "歌手乙", "合辑"),
            make("local:/one.flac", "本地歌手甲", "合辑"),
            make("local:/two.flac", "本地歌手乙", "合辑"),
            make("local:/blank.flac", "  ", " "),
        ];
        let account = AccountSnapshot {
            library_albums: vec![
                Collection {
                    catalog_id: None,
                    id: "album.compilation".into(),
                    name: "合辑".into(),
                    artist: Some("群星".into()),
                    artwork: Some("https://example.invalid/compilation".into()),
                    date_added: None,
                },
                Collection {
                    catalog_id: None,
                    id: "album.blank".into(),
                    name: " ".into(),
                    artist: None,
                    artwork: None,
                    date_added: None,
                },
            ]
            .into(),
            library_artists: vec![Collection {
                catalog_id: None,
                id: "artist.blank".into(),
                name: "  ".into(),
                artist: None,
                artwork: None,
                date_added: None,
            }]
            .into(),
            ..Default::default()
        };
        let (albums, artists) = cards(&tracks, &account);
        assert_eq!(albums.len(), 3);
        let compilation = albums.iter().find(|album| album.artist == "群星").unwrap();
        let LocalCollection::AlbumTracks {
            tracks: selected, ..
        } = &compilation.target
        else {
            panic!("合辑缺少歌曲列表")
        };
        assert_eq!(
            selected,
            &tracks[..2]
                .iter()
                .map(|track| track.id().clone())
                .collect::<Vec<_>>()
        );
        for track in &tracks[2..4] {
            let card = albums
                .iter()
                .find(|album| Some(album.artist.as_str()) == track.artist())
                .unwrap();
            let LocalCollection::AlbumTracks {
                tracks: selected, ..
            } = &card.target
            else {
                panic!("本地专辑缺少歌曲列表")
            };
            assert_eq!(selected, &[track.id().clone()]);
        }
        assert!(albums.iter().all(|album| !album.name.trim().is_empty()));
        assert!(artists.iter().all(|artist| !artist.name.trim().is_empty()));
    }

    #[test]
    fn localized_album_titles_follow_song_relationships_instead_of_creating_empty_copies() {
        let song = Track::new(TrackId::new("apple-music:library-song:1").unwrap(), "歌曲")
            .unwrap()
            .with_metadata(Some("歌手".into()), Some("中文专辑名".into()), None);
        let account = AccountSnapshot {
            library_songs: vec![cestbon_bridge::library::CloudTrack {
                track: song.clone(),
                catalog_song: Some("11".into()),
                links: cestbon_bridge::library::LibraryLinks {
                    album: Some("l.1".into()),
                    artist: None,
                },
            }]
            .into(),
            library_albums: vec![Collection {
                id: "l.1".into(),
                catalog_id: None,
                name: "Translated album".into(),
                artist: Some("歌手".into()),
                artwork: Some("original".into()),
                date_added: None,
            }]
            .into(),
            ..Default::default()
        };
        let (albums, _) = cards(std::slice::from_ref(&song), &account);
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, "album:cloud:l.1");
        assert_eq!(albums[0].image.as_deref(), Some("original"));
        assert_eq!(cloud_album(&song, &account).unwrap().id, "l.1");
    }

    #[test]
    fn orphaned_or_translated_collections_never_create_empty_cards() {
        let record = |name: &str| Collection {
            id: name.into(),
            name: name.into(),
            catalog_id: Some("42".into()),
            artist: None,
            artwork: None,
            date_added: None,
        };
        let account = AccountSnapshot {
            library_artists: vec![record("WeiBird"), record("Various Artists.")].into(),
            library_albums: vec![record("Shangri-La"), record("已删除的专辑")].into(),
            ..Default::default()
        };
        let song = Track::new(TrackId::new("apple-music:library-song:id").unwrap(), "歌曲")
            .unwrap()
            .with_metadata(Some("王力宏".into()), Some("心中的日月".into()), None);
        let (albums, artists) = cards(&[song], &account);
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].name, "心中的日月");
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].name, "王力宏");
    }

    #[test]
    fn artist_aliases_keep_all_recordings_and_distinguish_collaborations() {
        let names = ["赵雷", "Lei Zhao", "赵雷 & 乙"];
        let tracks = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                Track::new(
                    TrackId::new(format!("apple-music:library-song:{i}")).unwrap(),
                    "歌曲",
                )
                .unwrap()
                .with_metadata(Some((*name).into()), Some("专辑".into()), None)
            })
            .collect::<Vec<_>>();
        let account = AccountSnapshot {
            library_artists: names
                .iter()
                .enumerate()
                .map(|(i, name)| Collection {
                    id: i.to_string(),
                    catalog_id: Some("123".into()),
                    name: (*name).into(),
                    artist: None,
                    artwork: None,
                    date_added: None,
                })
                .collect(),
            ..Default::default()
        };
        let (albums, artists) = cards(&tracks, &account);
        assert_eq!(artists.len(), 2);
        let solo = artists.iter().find(|c| !c.aliases.is_empty()).unwrap();
        let groups = artist_groups(Some(&solo.name), &solo.aliases, &albums, &tracks);
        assert_eq!(groups.iter().map(|g| g.tracks.len()).sum::<usize>(), 2);
    }

    #[test]
    fn same_named_library_albums_keep_their_artist_and_collection_identity() {
        let tracks = ["艺人甲", "艺人乙"]
            .iter()
            .enumerate()
            .map(|(index, artist)| {
                Track::new(
                    TrackId::new(format!("apple-music:library-song:{index}")).unwrap(),
                    "曲目",
                )
                .unwrap()
                .with_metadata(
                    Some((*artist).into()),
                    Some("同名专辑".into()),
                    None,
                )
            })
            .collect::<Vec<_>>();
        let account = AccountSnapshot {
            library_albums: ["艺人甲", "艺人乙"]
                .iter()
                .enumerate()
                .map(|(index, artist)| Collection {
                    catalog_id: None,
                    id: format!("album.{index}"),
                    name: "同名专辑".into(),
                    artist: Some((*artist).into()),
                    artwork: None,
                    date_added: None,
                })
                .collect(),
            ..Default::default()
        };
        let (albums, _) = cards(&tracks, &account);
        assert_eq!(albums.len(), 2);
        for card in &albums {
            let LocalCollection::AlbumTracks {
                tracks: selected, ..
            } = &card.target
            else {
                panic!("专辑缺少歌曲列表")
            };
            let track = tracks
                .iter()
                .find(|track| track.artist() == Some(card.artist.as_str()))
                .unwrap();
            assert_eq!(selected, &[track.id().clone()]);
        }
    }
}
