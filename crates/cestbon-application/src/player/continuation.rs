//! 首批连播从当前点播的歌曲取种，后续从推荐队尾续接。
use super::*;
use std::collections::HashSet;

impl Player {
    pub(super) fn manual_end(&self) -> usize {
        let q = self.playback.queue();
        let first = q.current_index().map_or(0, |i| i + 1);
        q.items()[first..]
            .iter()
            .rposition(|e| !self.recommended.contains(&e.id))
            .map_or(first, |i| first + i + 1)
    }

    pub(super) fn move_queue_entry(&mut self, from: usize, to: usize) {
        let boundary = self.manual_end();
        let to = if from < boundary {
            to.min(boundary - 1)
        } else {
            to
        };
        if from >= boundary && to < boundary {
            // 把推荐拖入手动区后，关闭连播也应保留这首歌。
            self.recommended
                .remove(&self.playback.queue().items()[from].id);
        }
        if let Err(e) = self.playback.queue_mut().move_to(from, to) {
            self.snapshot.playback_error = Some(e.to_string());
        }
        self.rows_changed();
    }

    pub(super) fn cancel_related(&mut self) {
        if let Some(job) = self.related.take() {
            job.abort();
        }
        self.related_seed = None;
        self.snapshot.recommendation_status.clear();
    }

    pub(super) fn remove_recommendations(&mut self) {
        self.cancel_related();
        let end = self.manual_end();
        let q = self.playback.queue_mut();
        for i in (end..q.len()).rev() {
            let _ = q.remove(i);
        }
        self.recommended.clear();
        if let Some(Loading::Handoff(id)) = self.loading
            && q.index_of(id).is_none()
        {
            self.loading = None;
            if let Some(job) = self.load.take() {
                job.abort();
            }
        }
        self.rows_changed();
    }

    fn recommendation_seed(&self) -> Option<&QueueEntry> {
        let q = self.playback.queue();
        let current = match self.loading {
            Some(Loading::Handoff(id)) => q.index_of(id)?,
            _ => q.current_index()?,
        };
        let upcoming = &q.items()[current + 1..];
        if let Some(last) = upcoming.last().filter(|e| self.recommended.contains(&e.id)) {
            // 已有推荐时，剩最后一首再续接。首批不受专辑或手动队列长度影响。
            return (upcoming.len() == 1).then_some(last);
        }
        Some(&q.items()[current])
    }

    pub(super) fn update_recommendations(&mut self) {
        if !self.snapshot.autoplay
            || self.playback.queue().repeat_mode() != RepeatMode::Off
            || !matches!(
                self.playback.state(),
                PlaybackState::Playing
                    | PlaybackState::Paused
                    | PlaybackState::Loading
                    | PlaybackState::Ended
            )
        {
            self.cancel_related();
            return;
        }
        let Some(seed) = self.recommendation_seed() else {
            self.cancel_related();
            return;
        };
        if self.related_seed == Some(seed.id) {
            return;
        }
        let seed = seed.clone();
        self.cancel_related();
        self.related_seed = Some(seed.id);
        let provider = self.provider.clone();
        let library = self.browser.library.clone();
        self.snapshot.recommendation_status = "正在查找相似歌曲…".into();
        self.related = Some(tokio::spawn(async move {
            let candidates = if seed.track.id().as_str().starts_with("local:") {
                let Some(artist) = seed.track.artist() else {
                    return Err("这首本地歌曲缺少艺人信息".into());
                };
                let mut tracks: Vec<_> = library
                    .iter()
                    .filter(|t| t.artist() == Some(artist) && t.id().as_str().starts_with("local:"))
                    .cloned()
                    .collect();
                fastrand::shuffle(&mut tracks);
                tracks
            } else {
                let Some(provider) = provider else {
                    return Err("未连接歌曲来源".into());
                };
                tokio::time::timeout(
                    Duration::from_secs(18),
                    provider.related(seed.track.id().clone()),
                )
                .await
                .map_err(|_| "自动播放推荐超时")??
            };
            Ok(candidates)
        }));
    }

    pub fn related_loaded(
        &mut self,
        result: Result<Result<Vec<Track>, String>, tokio::task::JoinError>,
    ) {
        self.related = None;
        if !self.snapshot.autoplay || self.recommendation_seed().map(|e| e.id) != self.related_seed
        {
            return;
        }
        let mut tracks = match result.unwrap_or_else(|_| Err("自动播放推荐中断".into())) {
            Ok(rows) => rows,
            Err(error) => {
                self.snapshot.recommendation_status = error;
                return;
            }
        };
        // 请求期间插入的手动歌曲也要排除，不能依赖请求发出时的队列。
        let q = self.playback.queue();
        let first = q.current_index().unwrap_or(0);
        let queued: HashSet<_> = q.items()[first..].iter().map(|e| e.track.id()).collect();
        let mut seen = HashSet::new();
        tracks.retain(|t| !queued.contains(t.id()) && seen.insert(t.id().clone()));
        let recent: Vec<_> = q.items()[..first]
            .iter()
            .rev()
            .take(60)
            .map(|e| e.track.id())
            .collect();
        let exclude = if tracks.iter().any(|t| !recent.contains(&t.id())) {
            recent.len()
        } else {
            7.min(recent.len())
        };
        tracks.retain(|t| !recent[..exclude].contains(&t.id()));
        tracks.truncate(10);
        if tracks.is_empty() {
            self.snapshot.recommendation_status = "暂无更多相似歌曲".into();
            return;
        }
        self.snapshot.recommendation_status.clear();
        for track in tracks {
            self.browser
                .remembered
                .insert(track.id().clone(), track.clone());
            let q = self.playback.queue_mut();
            let i = q.push(track);
            self.recommended.insert(q.items()[i].id);
        }
        self.rows_changed();
        if self.playback.state() == PlaybackState::Ended && self.audio.is_none() {
            self.move_next();
        }
    }

    pub(super) fn play_collection(&mut self, tracks: Vec<Track>, first: usize, shuffled: bool) {
        if first >= tracks.len() {
            self.snapshot.playback_error = Some("播放列表没有可播放的歌曲".into());
            return;
        }
        // 仍然展示没有可用目录版本的资料库条目，但不让它们打断整张列表。
        let mut tracks = tracks;
        let mut first = first;
        if let Some(provider) = &self.provider {
            let unavailable = provider.unavailable_tracks(tracks[first].id());
            if unavailable.contains(tracks[first].id()) {
                self.snapshot.playback_error = Some("这首资料库歌曲没有可播放的目录版本".into());
                return;
            }
            if !unavailable.is_empty() {
                first -= tracks[..first]
                    .iter()
                    .filter(|track| unavailable.contains(track.id()))
                    .count();
                tracks.retain(|track| !unavailable.contains(track.id()));
            }
        }
        self.stop();
        self.seed_queue = false;
        let queue = self.playback.queue_mut();
        queue.clear();
        queue.set_shuffled(false);
        self.recommended.clear();
        for track in tracks {
            self.browser
                .remembered
                .insert(track.id().clone(), track.clone());
            queue.push(track);
        }
        let start = if shuffled {
            let _ = queue.start_shuffled(first);
            0
        } else {
            first
        };
        self.rows_changed();
        self.select(start);
    }
}
