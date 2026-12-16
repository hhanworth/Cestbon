//! 已下架的资料库版本仍可能有 catalogId。只用当前店面的同一录音修正映射，
//! 保留资料库 ID、标题和播放列表关系，避免把现场、翻唱等版本当作原曲。
use crate::account::{AccountCommand, AccountService, CloudTrack, LibraryState, Phase};
use cestbon_domain::{CatalogProvider, SearchHit, Track};
use std::{sync::Arc, time::Duration};

fn key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '，' | '、'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn album(s: &str) -> String {
    let name = key(s);
    name.strip_suffix("(deluxeversion)")
        .or_else(|| name.strip_suffix("(deluxeedition)"))
        .unwrap_or(&name)
        .to_owned()
}

// 目录换版可能更改标点、专辑后缀，或在曲名末尾加上作品说明。
// 放宽任一字段时要求其余字段更严格，避免用另一次现场演出或翻唱替换原曲。
fn rank(source: &Track, candidate: &Track) -> Option<(u8, Duration)> {
    let title = key(source.title());
    let other = key(candidate.title());
    let delta = source.duration()?.abs_diff(candidate.duration()?);
    let same_album = source
        .album()
        .zip(candidate.album())
        .is_some_and(|(a, b)| !a.is_empty() && album(a) == album(b));
    if let Some(artist) = source.artist().filter(|s| !s.trim().is_empty()) {
        if key(artist) != key(candidate.artist()?) {
            return None;
        }
    } else if title != other || delta != Duration::ZERO {
        return None;
    }
    if title == other {
        if same_album && delta <= Duration::from_secs(3) {
            let different_edition = key(source.album()?) != key(candidate.album()?);
            return Some((u8::from(different_edition), delta));
        }
        // 单曲、原专辑和精选集可能指向同一份音频。
        return (delta <= Duration::from_millis(250)).then_some((2, delta));
    }
    let note = other.strip_prefix(&title)?;
    (same_album
        && delta == Duration::ZERO
        && note.starts_with(['(', '（'])
        && note.ends_with([')', '）'])
        && (note.contains("作品") || note.contains("主题曲") || note.contains("插曲")))
    .then_some((3, delta))
}

fn match_recording(
    source: &CloudTrack,
    candidates: Vec<SearchHit>,
    failed: Option<u64>,
) -> Option<CloudTrack> {
    let (_, id, image) = candidates
        .into_iter()
        .filter_map(|hit| {
            let track = hit.track?;
            let id = track
                .id()
                .as_str()
                .strip_prefix("apple-music:song:")?
                .parse::<u64>()
                .ok()?;
            if id == 0 || failed == Some(id) {
                return None;
            }
            Some((rank(&source.track, &track)?, id, hit.artwork_url))
        })
        .min_by_key(|candidate| {
            (
                candidate.0,
                Some(candidate.1)
                    != source
                        .catalog_song
                        .as_deref()
                        .and_then(|id| id.parse().ok()),
            )
        })?;
    let mut result = source.clone();
    result.catalog_song = Some(id.to_string());
    if result.track.artwork_url().is_none() && image.is_some() {
        result.track = result.track.with_artwork_url(image.as_deref());
    }
    (result != *source).then_some(result)
}

pub(super) async fn resolve(
    provider: &dyn CatalogProvider,
    source: &CloudTrack,
    failed: Option<u64>,
) -> Result<Option<CloudTrack>, String> {
    let track = &source.track;
    if !track.id().as_str().starts_with("apple-music:") || track.duration().is_none() {
        return Ok(None);
    }
    let artist = track.artist().unwrap_or_default().trim();
    let title = track.title().trim();
    let query = format!("{title} {artist}");
    let lookup = async {
        // Apple 的等效歌曲关系优先于标题匹配。换版后可能转到精选集，
        // 播放用新 ID，资料库仍保留原专辑、艺人、曲目 ID 和封面。
        let equivalent = if let Some(old) = &source.catalog_song
            && let Ok(Some(hit)) = provider.equivalent_song(old.clone()).await
            && let Ok(id) = hit.external_id.parse::<u64>()
            && id > 0
            && Some(id) != failed
        {
            let mut result = source.clone();
            result.catalog_song = Some(id.to_string());
            let same_album = track
                .album()
                .zip(hit.track.as_ref().and_then(Track::album))
                .is_some_and(|(a, b)| album(a) == album(b));
            if same_album || track.artwork_url().is_some() || failed.is_some() {
                if result.track.artwork_url().is_none() && same_album && hit.artwork_url.is_some() {
                    result.track = result.track.with_artwork_url(hit.artwork_url.as_deref());
                }
                return Ok((result != *source).then_some(result));
            }
            Some(result)
        } else {
            None
        };
        let hits = match provider.search(query.trim().to_owned(), 25).await {
            Ok(hits) => hits,
            Err(_) if equivalent.is_some() => return Ok(equivalent),
            Err(error) => return Err(error.to_string()),
        };
        let matched = match_recording(source, hits, failed);
        if let Some(mut equivalent) = equivalent {
            if let Some(matched) = matched {
                equivalent.track = matched.track;
            }
            return Ok((equivalent != *source).then_some(equivalent));
        }
        if matched.is_some() {
            return Ok(matched);
        }
        if !artist.is_empty() && source.catalog_song.is_none() {
            let hits = provider
                .search(title.to_owned(), 25)
                .await
                .map_err(|error| error.to_string())?;
            return Ok(match_recording(source, hits, failed));
        }
        Ok(None)
    };
    tokio::time::timeout(Duration::from_secs(10), lookup)
        .await
        .map_err(|_| "Apple Music 目录查询超时，请重试。".to_owned())?
}

// 完整快照先交给界面。缺图的目录歌曲逐个补齐，批量写回，旧快照不能覆盖新同步结果。
pub(super) async fn fill_missing(account: AccountService, provider: Arc<dyn CatalogProvider>) {
    let mut state = account.subscribe();
    let mut previous = Arc::default();
    loop {
        let songs = {
            let snapshot = state.borrow_and_update();
            (snapshot.phase == Phase::SignedIn
                && snapshot.library == LibraryState::Ready
                && !Arc::ptr_eq(&previous, &snapshot.library_songs))
            .then(|| snapshot.library_songs.clone())
        };
        if let Some(songs) = songs {
            previous = songs.clone();
            let mut refreshed = songs.clone();
            for (i, item) in songs.iter().enumerate() {
                if !item.can_resolve()
                    || (item.track.artwork_url().is_some() && item.catalog_song.is_some())
                {
                    continue;
                }
                if !Arc::ptr_eq(&state.borrow().library_songs, &songs)
                    || state.borrow().phase != Phase::SignedIn
                {
                    break;
                }
                if let Ok(Some(updated)) = resolve(provider.as_ref(), item, None).await {
                    Arc::make_mut(&mut refreshed)[i] = updated;
                }
            }
            if !Arc::ptr_eq(&songs, &refreshed) {
                previous = refreshed.clone();
                let _ = account.send(AccountCommand::RepairSongs {
                    original: songs,
                    refreshed,
                });
            }
        }
        if state.changed().await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_domain::TrackId;
    fn song(id: &str, title: &str, artist: &str, album: &str, ms: u64) -> Track {
        Track::new(TrackId::new(id).unwrap(), title)
            .unwrap()
            .with_metadata(
                Some(artist.into()),
                Some(album.into()),
                Some(Duration::from_millis(ms)),
            )
    }
    #[test]
    fn matching_rejects_different_artists_editions_and_recordings() {
        let original = song("a", "泡沫", "邓紫棋", "Xposed (Deluxe Version)", 258867);
        for (title, artist, album, time) in [
            ("泡沫 (Live)", "邓紫棋", "Xposed", 258867),
            ("泡沫", "邓紫棋", "Xposed", 230000),
            ("泡沫", "翻唱", "Xposed", 258867),
            ("泡沫", "邓紫棋", "精选", 261867),
        ] {
            assert!(rank(&original, &song("b", title, artist, album, time)).is_none());
        }
        assert!(rank(&original, &song("b", "泡沫", "邓紫棋", "Xposed", 259000)).is_some());
        assert_eq!(key("斑马，斑马"), key("斑马, 斑马"));
    }
    #[tokio::test]
    #[ignore = "访问 Apple Music 国区公开曲目目录"]
    async fn storefront_replacements_have_artwork_and_preserve_identity() {
        let bridge = crate::NativeBridge::new("cn").unwrap();
        for (name, artist, album, ms, old) in [
            ("斑马,斑马", "宋冬野", "安和桥北", 253067, "1808446702"),
            (
                "鲸鱼电台",
                "房东的猫",
                "鲸鱼电台 - Single",
                251538,
                "1636249578",
            ),
            ("黎明之前", "贰佰", "嘿,抬头!", 269073, "1808908577"),
            ("玫瑰", "贰佰", "嘿,抬头!", 257091, "1808908676"),
            (
                "泡沫",
                "邓紫棋",
                "Xposed (Deluxe Version)",
                258867,
                "544934807",
            ),
        ] {
            let original = CloudTrack {
                track: song("apple-music:library-song:test", name, artist, album, ms),
                catalog_song: Some(old.into()),
                links: Default::default(),
            };
            let updated = resolve(&bridge, &original, None)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{name}"));
            assert_eq!(updated.track.id(), original.track.id());
            assert_ne!(updated.catalog_song, original.catalog_song);
            let pixels = bridge
                .artwork(updated.track.artwork_url().unwrap().into(), 512)
                .await
                .unwrap();
            assert!(pixels.width > 0 && pixels.height > 0);
            assert_eq!(
                pixels.rgba.len(),
                (pixels.width * pixels.height * 4) as usize
            );
        }
    }
}
