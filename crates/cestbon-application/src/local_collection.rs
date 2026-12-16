use cestbon_domain::{Track, TrackId};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocalCollection {
    Album(String),
    /// 按专辑名和艺人共同选择，保留同名专辑各自的曲目。
    AlbumByArtist {
        name: String,
        artist: String,
    },
    /// 已完成来源归组的专辑，仅打开这一组明确的歌曲身份。
    AlbumTracks {
        name: String,
        tracks: Vec<TrackId>,
    },
    Artist(String),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalDetail {
    pub key: LocalCollection,
    pub name: String,
    pub tracks: Arc<[Track]>,
}
