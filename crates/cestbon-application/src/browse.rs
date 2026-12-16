//! Metadata-only local browsing. Source, search order and queue order are independent.
use super::*;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortOrder {
    #[default]
    Title,
    Artist,
    Album,
    Duration,
}

// 歌曲表按拼音与拉丁字母混排，数字串按数值比较，数字开头的条目排在字母之后。
fn filing_key(value: &str) -> String {
    use pinyin::ToPinyin;
    let text = value
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let text = ["the ", "an ", "a "]
        .into_iter()
        .find_map(|article| text.strip_prefix(article))
        .unwrap_or(&text);
    let mut key = String::with_capacity(text.len());
    if text.starts_with(|c: char| c.is_numeric()) {
        key.push('~');
    }
    for ch in text.chars() {
        if let Some(py) = ch.to_pinyin() {
            key.push_str(py.plain());
        } else {
            key.push(ch);
        }
    }
    key
}

/// 简体中文资料库按拼音排汉字姓名，再排拉丁字母和数字开头的艺人。
#[derive(Eq, PartialEq)]
pub struct ArtistSortKey(u8, String);
impl Ord for ArtistSortKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .cmp(&other.0)
            .then_with(|| natord::compare(&self.1, &other.1))
            .then_with(|| self.1.cmp(&other.1))
    }
}
impl PartialOrd for ArtistSortKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
pub fn artist_sort_key(value: &str) -> ArtistSortKey {
    use pinyin::ToPinyin;
    let group = match value.chars().find(|c| c.is_alphanumeric()) {
        Some(c) if c.to_pinyin().is_some() => 0,
        Some(c) if c.is_alphabetic() => 1,
        _ => 2,
    };
    ArtistSortKey(group, filing_key(value))
}

fn matches_query(track: &Track, query: &str) -> bool {
    [Some(track.title()), track.artist(), track.album()]
        .into_iter()
        .flatten()
        .any(|value| value.to_lowercase().contains(query))
}

/// 搜索完整资料库，不继承歌曲页的艺人、专辑或排序条件。
pub(super) fn search_library(tracks: &[Track], query: &str) -> Vec<Track> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<_> = tracks
        .iter()
        .filter(|track| matches_query(track, &query))
        .cloned()
        .collect();
    hits.sort_by_cached_key(|track| track.title().to_lowercase());
    hits
}

#[derive(Default)]
pub(super) struct Browser {
    pub library: Arc<[Track]>,
    index: HashMap<TrackId, usize>,
    pub remembered: HashMap<TrackId, Track>,
    pub query: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub sort: SortOrder,
    pub descending: bool,
}
impl Browser {
    pub fn replace(&mut self, tracks: Vec<Track>, s: &mut ApplicationSnapshot) {
        if self.library.as_ref() == tracks.as_slice() {
            return;
        }
        self.library = tracks.into();
        s.added = self.library.clone();
        self.index = self
            .library
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id().clone(), i))
            .collect();
        s.artists = self
            .library
            .iter()
            .filter_map(Track::artist)
            .filter(|name| !name.trim().is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        Arc::make_mut(&mut s.artists).sort_by_cached_key(|name| artist_sort_key(name));
        s.albums = self
            .library
            .iter()
            .filter_map(Track::album)
            .filter(|name| !name.trim().is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        if self
            .artist
            .as_ref()
            .is_some_and(|artist| !s.artists.contains(artist))
        {
            self.artist = None;
        }
        if self
            .album
            .as_ref()
            .is_some_and(|album| !s.albums.contains(album))
        {
            self.album = None;
        }
    }
    /// 来源刷新只替换自己的曲目，各来源共用筛选和详情索引。
    pub fn replace_source(
        &mut self,
        prefix: &str,
        tracks: Vec<Track>,
        snapshot: &mut ApplicationSnapshot,
    ) {
        let mut updates: HashMap<_, _> = tracks
            .iter()
            .map(|track| (track.id().clone(), track.clone()))
            .collect();
        let mut merged: Vec<_> = tracks
            .into_iter()
            .filter(|track| !self.index.contains_key(track.id()))
            .collect();
        merged.extend(self.library.iter().filter_map(|track| {
            if track.id().as_str().starts_with(prefix) {
                updates.remove(track.id())
            } else {
                Some(track.clone())
            }
        }));
        let mut seen = std::collections::HashSet::new();
        merged.retain(|track| seen.insert(track.id().clone()));
        self.replace(merged, snapshot);
    }

    pub fn get(&self, id: &TrackId) -> Option<&Track> {
        self.index.get(id).map(|i| &self.library[*i])
    }
    /// Standalone files and files no longer in the scanned directory retain the
    /// filename fallback. A missing file is diagnosed by playback, not erased.
    pub fn resolve(&self, id: &TrackId) -> Option<Track> {
        self.get(id)
            .or_else(|| self.remembered.get(id))
            .cloned()
            .or_else(|| {
                let path = Path::new(id.as_str().strip_prefix("local:")?);
                Track::new(id.clone(), path.file_stem()?.to_string_lossy()).ok()
            })
    }
    pub fn filtered(&self) -> Arc<[Track]> {
        let q = self.query.trim().to_lowercase();
        let list = self.library.iter().filter(|t| {
            self.artist.as_deref().is_none_or(|a| Some(a) == t.artist())
                && self.album.as_deref().is_none_or(|a| Some(a) == t.album())
                && (q.is_empty() || matches_query(t, &q))
        });
        let mut rows: Vec<_> = list
            .map(|track| {
                let text = match self.sort {
                    SortOrder::Artist => track.artist(),
                    SortOrder::Album => track.album(),
                    SortOrder::Title | SortOrder::Duration => None,
                };
                (track, text.map(filing_key), filing_key(track.title()))
            })
            .collect();
        rows.sort_by(|(a, ka, ta), (b, kb, tb)| {
            let (missing, order) = if self.sort == SortOrder::Title {
                (std::cmp::Ordering::Equal, natord::compare(ta, tb))
            } else if self.sort == SortOrder::Duration {
                (
                    a.duration().is_none().cmp(&b.duration().is_none()),
                    a.duration().cmp(&b.duration()),
                )
            } else {
                (
                    ka.is_none().cmp(&kb.is_none()),
                    natord::compare(ka.as_deref().unwrap_or(""), kb.as_deref().unwrap_or("")),
                )
            };
            missing
                .then(if self.descending {
                    order.reverse()
                } else {
                    order
                })
                .then_with(|| natord::compare(ta, tb))
        });
        rows.into_iter().map(|(t, _, _)| t.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str) -> Track {
        Track::new(TrackId::new(id).unwrap(), title)
            .unwrap()
            .with_metadata(Some(artist.into()), Some("专辑".into()), None)
    }

    #[test]
    fn artist_index_groups_chinese_by_pinyin_before_latin_and_numeric_names() {
        let mut names = [
            "Band 10",
            "张志宇",
            "The Band 2",
            "10cc",
            "杨千嬅",
            "薛之谦",
            "周杰伦",
            "安安",
            "Ashes Remain",
        ];
        names.sort_by_cached_key(|name| artist_sort_key(name));
        assert_eq!(
            names,
            [
                "安安",
                "薛之谦",
                "杨千嬅",
                "张志宇",
                "周杰伦",
                "Ashes Remain",
                "The Band 2",
                "Band 10",
                "10cc"
            ]
        );
    }

    #[test]
    fn songs_sort_by_pinyin_numbers_and_real_duration_in_both_directions() {
        let mut b = Browser {
            library: [
                ("张", 61),
                ("安", 600),
                ("The Song 10", 50),
                ("Song 2", 0),
                ("101", 120),
            ]
            .map(|(name, sec)| {
                track(name, name, "歌手").with_metadata(
                    None,
                    None,
                    (sec != 0).then(|| Duration::from_secs(sec)),
                )
            })
            .into(),
            ..Default::default()
        };
        let titles = |browser: &Browser| {
            browser
                .filtered()
                .iter()
                .map(|t| t.title().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(&b), ["安", "Song 2", "The Song 10", "张", "101"]);
        b.sort = SortOrder::Duration;
        assert_eq!(titles(&b), ["The Song 10", "张", "101", "安", "Song 2"]);
        b.descending = true;
        assert_eq!(titles(&b), ["安", "101", "张", "The Song 10", "Song 2"]);
    }

    #[test]
    fn repeated_sync_keeps_library_identity_and_existing_filters() {
        let tracks = vec![track("apple-music:library-song:1", "旧名称", "艺人")];
        let mut browser = Browser::default();
        let mut state = ApplicationSnapshot::default();
        browser.replace_source("apple-music:", tracks.clone(), &mut state);
        browser.artist = Some("艺人".into());
        browser.album = Some("专辑".into());
        let original = state.added.clone();
        browser.replace_source("apple-music:", tracks, &mut state);
        assert!(Arc::ptr_eq(&original, &state.added));
        assert_eq!(browser.artist.as_deref(), Some("艺人"));
        assert_eq!(browser.album.as_deref(), Some("专辑"));
        browser.replace_source(
            "apple-music:",
            vec![track("apple-music:library-song:1", "新名称", "艺人")],
            &mut state,
        );
        assert!(!Arc::ptr_eq(&original, &state.added));
        assert_eq!(state.added[0].title(), "新名称");
        assert_eq!(browser.artist.as_deref(), Some("艺人"));
        browser.replace_source("apple-music:", vec![], &mut state);
        assert!(state.added.is_empty());
        assert!(browser.artist.is_none());
        assert!(browser.album.is_none());
    }
}
