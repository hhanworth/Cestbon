use super::*;

impl Player {
    pub(super) fn cancel_tuning(&mut self) {
        if let Some(job) = self.station_task.take() {
            job.abort();
            self.station_tail = None;
        }
        self.snapshot.tuning = false;
        self.snapshot.station_stream = None;
    }

    pub(super) fn leave_station(&mut self) {
        self.cancel_tuning();
        self.station_tail = None;
        if self.snapshot.station.take().is_some() {
            self.remove_recommendations();
        }
    }

    pub(super) fn tune(&mut self, seed: StationSeed) {
        self.cancel_tuning();
        let Some(provider) = self.provider.clone() else {
            self.snapshot.playback_error = Some("请先连接 Apple Music。".into());
            return;
        };
        self.cancel_related();
        self.snapshot.tuning = !matches!(seed, StationSeed::Continue(_));
        self.snapshot.playback_error = None;
        self.station_task = Some(tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(25), provider.station(seed))
                .await
                .map_err(|_| "载入电台超时，请重试。")?
        }));
    }

    pub(super) fn update_station(&mut self) {
        if self.station_task.is_some()
            || self.snapshot.station_stream.is_some()
            || !matches!(
                self.playback.state(),
                PlaybackState::Loading
                    | PlaybackState::Playing
                    | PlaybackState::Paused
                    | PlaybackState::Ended
            )
        {
            return;
        }
        let q = self.playback.queue();
        let Some(tail) = q.items().last().map(|entry| entry.id) else {
            return;
        };
        let cursor = match self.loading {
            Some(Loading::Handoff(id)) => q.index_of(id),
            _ => q.current_index(),
        };
        // 每批通常只有两首。手动插播、暂停及切换到队尾时保留同一份在途请求。
        if self.station_tail != Some(tail)
            && cursor.is_some_and(|i| i + 2 >= q.len())
            && let Some(station) = self.snapshot.station.clone()
        {
            self.tune(StationSeed::Continue(station));
            self.station_tail = Some(tail);
        }
    }

    pub fn station_loaded(
        &mut self,
        result: Result<Result<StationPage, String>, tokio::task::JoinError>,
    ) {
        self.station_task = None;
        let initial = std::mem::take(&mut self.snapshot.tuning);
        let (station, mut rows) = match result.unwrap_or_else(|_| Err("电台请求中断".into()))
        {
            Ok(StationPage::Tracks(station, rows)) if !rows.is_empty() => (station, rows),
            Ok(StationPage::Stream(url)) => {
                self.snapshot.station_stream = Some(url);
                return;
            }
            other => {
                let message = other
                    .err()
                    .unwrap_or_else(|| "电台暂时没有可播放的歌曲".into());
                if initial {
                    self.snapshot.playback_error = Some(message);
                } else {
                    self.snapshot.recommendation_status = message.clone();
                    self.snapshot.playback_error = Some(message);
                }
                return;
            }
        };
        if initial {
            self.snapshot.autoplay = false;
            self.playback.queue_mut().set_repeat_mode(RepeatMode::Off);
            self.play_collection(vec![rows.remove(0)], 0, false);
            self.snapshot.station = Some(station);
            self.station_tail = None;
        } else if self.snapshot.station.as_ref() != Some(&station) {
            return;
        }
        self.snapshot.recommendation_status.clear();
        let q = self.playback.queue_mut();
        let start = q.current_index().unwrap_or_default().saturating_sub(6);
        let mut seen: std::collections::HashSet<_> = q.items()[start..]
            .iter()
            .map(|entry| entry.track.id().clone())
            .collect();
        for track in rows {
            if !seen.insert(track.id().clone()) {
                continue;
            }
            self.browser
                .remembered
                .insert(track.id().clone(), track.clone());
            let index = q.push(track);
            self.recommended.insert(q.items()[index].id);
        }
        self.rows_changed();
        if self.playback.state() == PlaybackState::Ended
            && self.audio.is_none()
            && self.navigation_index(true).is_some()
        {
            self.move_next();
        }
    }
}
