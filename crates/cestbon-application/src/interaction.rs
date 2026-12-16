//! 播放交互的只读查询与可观察错误。

use crate::ApplicationSnapshot;
use cestbon_domain::{QueueEntryId, Track, TrackId};
use std::fmt;

/// 歌曲详情只包含已取得的元数据，时长不代表实际输出格式。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackDetails {
    pub track: Track,
    pub source: String,
}

/// 当前快照无法完成的交互。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InteractionError {
    TrackUnavailable,
    EmptySelection,
    CurrentTrackChanged,
    SeekUnavailable,
    UntimedLyrics,
    LyricLineUnavailable,
}

impl fmt::Display for InteractionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TrackUnavailable => "歌曲信息已不可用，请重新选择",
            Self::EmptySelection => "请先选择歌曲",
            Self::CurrentTrackChanged => "当前歌曲已切换，请重新选择歌词",
            Self::SeekUnavailable => "当前歌曲暂时无法定位",
            Self::UntimedLyrics => "当前歌词没有时间信息",
            Self::LyricLineUnavailable => "该歌词行已不可用",
        })
    }
}

impl std::error::Error for InteractionError {}

impl ApplicationSnapshot {
    /// 当前项之后的队列项数；没有当前项时，整个队列均为待播项。
    pub fn upcoming_count(&self) -> usize {
        let first = self
            .current
            .as_ref()
            .and_then(|current| self.queue.iter().position(|entry| entry.id == current.id))
            .map_or(0, |index| index + 1);
        self.queue.len() - first
    }

    /// 定时歌词与音频共用同一时间轴，纯文本和直播不提供跳转。
    pub fn lyrics_seekable(&self) -> bool {
        self.can_seek()
            && self
                .lyrics
                .as_ref()
                .and_then(|lyrics| lyrics.as_timed())
                .is_some_and(|lyrics| !lyrics.is_empty())
    }

    /// 查询歌词行的真实开始时间，并拒绝切歌前遗留的队列项身份。
    pub fn lyric_seek_target(
        &self,
        entry: QueueEntryId,
        line: usize,
    ) -> Result<i64, InteractionError> {
        if self
            .current
            .as_ref()
            .is_none_or(|current| current.id != entry)
        {
            return Err(InteractionError::CurrentTrackChanged);
        }
        if !self.can_seek() {
            return Err(InteractionError::SeekUnavailable);
        }
        let lyrics = self
            .lyrics
            .as_ref()
            .and_then(|lyrics| lyrics.as_timed())
            .ok_or(InteractionError::UntimedLyrics)?;
        let line = lyrics
            .line(line)
            .ok_or(InteractionError::LyricLineUnavailable)?;
        Ok(line.start().as_micros().min(i64::MAX as u128) as i64)
    }

    /// 按队列项查询详情，供播放条和队列菜单沿用各自的稳定身份。
    pub fn queue_entry_details(&self, id: QueueEntryId) -> Result<TrackDetails, InteractionError> {
        let entry = self
            .queue
            .iter()
            .find(|entry| entry.id == id)
            .ok_or(InteractionError::TrackUnavailable)?;
        self.track_details(entry.track.id())
    }

    /// 从完整资料库、队列或已打开集合查询歌曲，不受搜索筛选影响。
    pub fn track_details(&self, id: &TrackId) -> Result<TrackDetails, InteractionError> {
        let track = self
            .added
            .iter()
            .chain(self.queue.iter().map(|entry| &entry.track))
            .chain(self.current.iter().map(|entry| &entry.track))
            .chain(self.preparing.iter().map(|entry| &entry.track))
            .chain(self.recent.iter())
            .chain(
                self.local_detail
                    .iter()
                    .flat_map(|detail| detail.tracks.iter()),
            )
            .find(|track| track.id() == id)
            .ok_or(InteractionError::TrackUnavailable)?;
        let source = if id.as_str().starts_with("local:") {
            "本地文件".to_owned()
        } else if id.as_str().starts_with("apple-music:") {
            "Apple Music".to_owned()
        } else {
            id.as_str()
                .split_once(':')
                .map_or("其他来源", |(prefix, _)| prefix)
                .to_owned()
        };
        Ok(TrackDetails {
            track: track.clone(),
            source,
        })
    }
}

#[cfg(test)]
mod tests;
