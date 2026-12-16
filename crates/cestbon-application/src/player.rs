mod continuation;
mod station;
mod transition;
use super::output::{Checkpoint, DELAYS, Rebuild};
use super::*;
use cestbon_audio::{AudioError, AudioPlayer};
use cestbon_playback::{LoadRequest, PlaybackController, Queue};
use cestbon_visualization::FftAnalyzer;
use tokio::sync::Semaphore;

pub(super) struct Extras {
    lyrics: std::io::Result<Option<cestbon_lyrics::Lyrics>>,
    artwork: std::io::Result<Option<cestbon_library::Artwork>>,
}
type Load = Result<AudioPlayer, AudioError>;
enum Loading {
    Current(LoadRequest),
    Preloaded(LoadRequest),
    Handoff(QueueEntryId),
}
pub(super) struct Player {
    pub snapshot: ApplicationSnapshot,
    playback: PlaybackController,
    browser: browse::Browser,
    history: Arc<[TrackId]>,
    store: Option<mpsc::Sender<store::Write>>,
    seed_queue: bool,
    record_start: bool,
    seek_load: bool,
    seek_session: Option<cestbon_audio::PcmReopen>,
    active_quality: StreamingQuality,
    pub load: Option<JoinHandle<Load>>,
    transition: transition::Transition,
    online_opened_at: Option<tokio::time::Instant>,
    online_lead_us: u64,
    pub standby: Option<JoinHandle<Load>>,
    pub related: Option<JoinHandle<Result<Vec<Track>, String>>>,
    pub station_task: Option<JoinHandle<Result<StationPage, String>>>,
    station_tail: Option<QueueEntryId>,
    related_seed: Option<QueueEntryId>,
    recommended: std::collections::HashSet<QueueEntryId>,
    loading: Option<Loading>,
    prepare_generation: u64,
    pub provider: Option<Arc<dyn PlaybackProvider>>,
    pub discovery: Option<JoinHandle<Result<Vec<OutputDevice>, AudioError>>>,
    rebuild: Option<Rebuild>,
    unconfirmed_attempts: u8,
    open_slot: Arc<Semaphore>,
    start_paused: bool,
    audio: Option<AudioPlayer>,
    analyzer: FftAnalyzer,
    observed: bool,
    last_level: Option<tokio::time::Instant>,
    extras_track: Option<TrackId>,
    lyric_files: std::collections::HashMap<TrackId, PathBuf>,
    extras_slot: Arc<Semaphore>,
    pub extras_task: Option<JoinHandle<Result<Extras, tokio::task::JoinError>>>,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.cancel_transition();
        self.cancel_related();
        self.cancel_tuning();
        if let Some(job) = self.load.take() {
            job.abort();
        }
        if let Some(job) = self.discovery.take() {
            job.abort();
        }
        if let Some(job) = self.extras_task.take() {
            job.abort();
        }
    }
}
impl Player {
    pub fn new(snapshot: ApplicationSnapshot) -> Self {
        let mut snapshot = snapshot;
        snapshot.storage_message = "未启用本地存储".into();
        Self {
            snapshot,
            playback: PlaybackController::new(Queue::new()),
            browser: Default::default(),
            history: Arc::default(),
            store: None,
            seed_queue: true,
            record_start: false,
            seek_load: false,
            seek_session: None,
            active_quality: StreamingQuality::default(),
            load: None,
            transition: Default::default(),
            online_opened_at: None,
            online_lead_us: 30_000_000,
            standby: None,
            related: None,
            station_task: None,
            station_tail: None,
            related_seed: None,
            recommended: Default::default(),
            loading: None,
            prepare_generation: 0,
            provider: None,
            discovery: None,
            rebuild: None,
            unconfirmed_attempts: 0,
            open_slot: Arc::new(Semaphore::new(1)),
            start_paused: false,
            audio: None,
            extras_track: None,
            lyric_files: Default::default(),
            extras_slot: Arc::new(Semaphore::new(1)),
            extras_task: None,
            observed: false,
            last_level: None,
            analyzer: FftAnalyzer::new(1024).expect("power-of-two FFT"),
        }
    }
    pub fn needs_clock(&self) -> bool {
        self.audio.is_some() || self.rebuild.is_some_and(|r| r.due.is_some())
    }
    pub fn devices_ready(
        &mut self,
        result: Result<Result<Vec<OutputDevice>, AudioError>, tokio::task::JoinError>,
    ) {
        self.discovery = None;
        let devices = result
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        match devices {
            Ok(rows) => {
                self.snapshot.output.devices = rows.into();
                self.snapshot.output.discovery = DeviceDiscovery::Ready;
            }
            Err(msg) => {
                self.snapshot.output.devices = Arc::default();
                self.snapshot.output.discovery = DeviceDiscovery::Failed(msg);
            }
        }
    }
    fn stop(&mut self) {
        self.cancel_transition();
        self.seek_session = None;
        self.loading = None;
        if let Some(job) = self.load.take() {
            job.abort();
        }
        self.audio = None;
        self.rebuild = None;
        self.unconfirmed_attempts = 0;
        self.snapshot.output.active = None;
        self.snapshot.source_format = None;
        self.snapshot.output.recovery = OutputRecovery::Idle;
        self.record_start = false;
        self.seek_load = false;
        self.playback.stop();
        self.snapshot.playback_position_us = 0;
        self.snapshot.playback_error = None;
        self.clear_analysis();
    }
    fn stop_provider(&mut self, provider: &str) -> Option<JoinHandle<Load>> {
        self.cancel_related();
        self.cancel_transition();
        let matches = |track: &Track| {
            track
                .id()
                .as_str()
                .split_once(':')
                .is_some_and(|(source, _)| source == provider)
        };
        let current_matches = self.playback.queue().current().is_some_and(matches);
        let pending_matches = match self.loading {
            Some(Loading::Current(_) | Loading::Preloaded(_)) => current_matches,
            Some(Loading::Handoff(id)) => self
                .playback
                .queue()
                .items()
                .iter()
                .find(|entry| entry.id == id)
                .is_some_and(|entry| matches(&entry.track)),
            None => false,
        };
        let cancelled = if pending_matches {
            self.loading = None;
            let task = self.load.take();
            if let Some(task) = &task {
                task.abort();
            }
            task
        } else {
            None
        };
        if current_matches {
            // 当前来源关闭时，其他来源已开始的准备仍可完成并接管输出。
            let loading = self.loading.take();
            let pending = self.load.take();
            self.stop();
            self.loading = loading;
            self.load = pending;
        }
        cancelled
    }
    fn fail(&mut self, error: impl ToString) {
        self.stop();
        self.playback.fail();
        self.snapshot.playback_error = Some(error.to_string());
    }
    fn start(&mut self, offset: i64, paused: bool) {
        self.start_at(offset, paused, None);
    }
    fn start_at(&mut self, offset: i64, paused: bool, reopen: Option<cestbon_audio::PcmReopen>) {
        self.stop();
        self.seek_session = reopen;
        let Some(entry) = self.playback.queue().current_entry().cloned() else {
            self.snapshot.playback_error = Some("队列为空".into());
            return;
        };
        let request = match self.playback.start_loading() {
            Ok(req) => req,
            Err(e) => {
                self.fail(e);
                return;
            }
        };
        self.snapshot.playback_position_us = offset;
        self.start_paused = paused;
        self.record_start = true;
        self.prepare(entry, Loading::Current(request), offset as u64);
    }
    fn prepare(&mut self, entry: QueueEntry, loading: Loading, position_us: u64) {
        self.snapshot.playback_error = None;
        if let Some(old) = self.load.take() {
            old.abort();
        }
        self.prepare_generation = self.prepare_generation.wrapping_add(1);
        self.loading = Some(loading);
        let request = PlaybackRequest {
            preload: false,
            entry: entry.id,
            track: entry.track,
            generation: self.prepare_generation,
            position_us,
            quality: self.snapshot.streaming_quality,
        };
        self.online_opened_at = (position_us == 0
            && !request.track.id().as_str().starts_with("local:")
            && self.seek_session.is_none())
        .then(tokio::time::Instant::now);
        self.active_quality = request.quality;
        self.load = Some(tokio::spawn(sources::prepare(
            request,
            self.provider.clone(),
            self.open_slot.clone(),
            self.snapshot.output.preferred.clone(),
            self.seek_session.clone(),
            false,
        )));
    }
    pub fn loaded(&mut self, result: Result<Load, tokio::task::JoinError>) {
        self.load = None;
        self.seek_session = None;
        let Some(intent) = self.loading.take() else {
            return;
        };
        let result = result
            .map_err(|e| AudioError::Output {
                message: e.to_string(),
            })
            .and_then(|r| r);
        if let Some(started) = self.online_opened_at.take()
            && result.is_ok()
        {
            self.observe_open_time(started.elapsed());
        }
        match intent {
            Loading::Preloaded(_) if result.is_err() => {
                // 尚未完成的静默预取在接管时失败，按前台播放重新准备一次。
                self.start(0, self.start_paused);
            }
            Loading::Current(req) | Loading::Preloaded(req) => {
                if self
                    .playback
                    .current_load_request(req.generation())
                    .as_ref()
                    != Some(&req)
                {
                    return;
                }
                match result.and_then(|audio| {
                    audio.set_volume(self.snapshot.volume as f32)?;
                    if !self.start_paused {
                        audio.play()?;
                    }
                    Ok(audio)
                }) {
                    Ok(audio) => self.accept_audio(req, audio),
                    Err(e) => match self.rebuild.take() {
                        Some(r) if matches!(e, AudioError::OutputUnavailable { .. }) => {
                            self.output_loss(r.point, r.attempted, e)
                        }
                        _ => self.fail(e),
                    },
                }
            }
            Loading::Handoff(id) => {
                let Some(index) = self.playback.queue().index_of(id) else {
                    return;
                };
                let result = (|| -> Result<AudioPlayer, AudioError> {
                    let next = result?;
                    next.set_volume(self.snapshot.volume as f32)?;
                    let old_playing = self.playback.state() == PlaybackState::Playing;
                    if old_playing && let Some(old) = &self.audio {
                        old.pause()?;
                    }
                    if !self.start_paused
                        && let Err(error) = next.play()
                    {
                        if old_playing && let Some(old) = &self.audio {
                            old.play()?;
                        }
                        return Err(error);
                    }
                    Ok(next)
                })();
                match result {
                    Err(error) => {
                        self.release_paused_stream();
                        self.snapshot.playback_error = Some(error.to_string());
                    }
                    Ok(audio) => {
                        self.audio = None;
                        self.snapshot.playback_error = None;
                        self.record_start = true;
                        self.seek_load = false;
                        self.clear_analysis();
                        if self.playback.select(index).is_ok()
                            && let Ok(req) = self.playback.start_loading()
                        {
                            self.accept_audio(req, audio);
                        }
                    }
                }
            }
        }
    }
    fn accept_audio(&mut self, req: LoadRequest, audio: AudioPlayer) {
        if self.playback.finish_loading(&req).is_err() {
            return;
        }
        if self.start_paused {
            let _ = self.playback.pause();
        }
        self.snapshot.output.active = Some(audio.output_format().clone());
        self.snapshot.source_format = audio.source_format();
        self.snapshot.output.health = audio.output_health();
        self.unconfirmed_attempts = self.rebuild.take().map_or(0, |r| r.attempted);
        self.snapshot.output.recovery = OutputRecovery::Idle;
        self.audio = Some(audio);
        self.release_paused_stream();
        if self.seek_load {
            self.snapshot.seek_serial += 1;
        }
        self.seek_load = false;
    }
    // 暂停时保留曲目和进度，不持有订阅流、预取流或用于定位的重开句柄。
    fn release_paused_stream(&mut self) {
        if self.playback.state() != PlaybackState::Paused
            || self.load.is_some()
            || !self
                .playback
                .queue()
                .current()
                .is_some_and(|track| track.id().as_str().starts_with("apple-music:"))
        {
            return;
        }
        self.snapshot.playback_position_us = self.checkpoint().position;
        self.cancel_transition();
        self.audio = None;
        self.seek_session = None;
        self.snapshot.output.active = None;
        self.snapshot.source_format = None;
        self.clear_analysis();
    }
    fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            position: self
                .audio
                .as_ref()
                .map_or(self.snapshot.playback_position_us, |a| {
                    if a.is_live() {
                        0
                    } else {
                        a.position_us() as i64
                    }
                }),
            paused: if self.load.is_some() {
                self.start_paused
            } else {
                self.playback.state() == PlaybackState::Paused
            },
            record: self.record_start,
            seek: self.seek_load,
        }
    }
    fn stream_failure(&mut self, error: AudioError, desired_pause: Option<bool>) {
        if matches!(error, AudioError::OutputUnavailable { .. }) && self.audio.is_some() {
            let mut p = self.checkpoint();
            if let Some(paused) = desired_pause {
                p.paused = paused;
            }
            self.output_loss(p, self.unconfirmed_attempts, error);
        } else {
            self.fail(error);
        }
    }
    fn output_loss(&mut self, point: Checkpoint, attempted: u8, e: AudioError) {
        self.fail(e);
        self.snapshot.playback_position_us = point.position;
        let due = DELAYS
            .get(usize::from(attempted))
            .map(|d| tokio::time::Instant::now() + *d);
        self.snapshot.output.recovery = if due.is_some() {
            OutputRecovery::Retrying(attempted + 1)
        } else {
            OutputRecovery::Exhausted
        };
        self.rebuild = Some(Rebuild {
            point,
            attempted,
            due,
        });
    }
    fn reopen(&mut self, point: Checkpoint, attempted: u8) {
        self.start(point.position, point.paused);
        self.record_start = point.record;
        self.seek_load = point.seek;
        self.rebuild = Some(Rebuild {
            point,
            attempted,
            due: None,
        });
        if attempted != 0 {
            self.snapshot.output.recovery = OutputRecovery::Retrying(attempted);
        }
    }
    fn select_output(&mut self, id: Option<String>) {
        if id == self.snapshot.output.preferred && self.rebuild.is_none() {
            return;
        }
        self.snapshot.output.preferred = id;
        let point = self
            .rebuild
            .map(|r| r.point)
            .or_else(|| (self.audio.is_some() || self.load.is_some()).then(|| self.checkpoint()));
        if let Some(point) = point {
            self.reopen(point, 0);
        }
    }
    fn record_played(&mut self) {
        if std::mem::take(&mut self.record_start)
            && self.store.is_some()
            && let Some(t) = self.playback.queue().current()
        {
            self.write(store::Write::Played(t.id().clone()));
        }
    }
    pub fn extras_loaded(
        &mut self,
        result: Result<Result<Extras, tokio::task::JoinError>, tokio::task::JoinError>,
    ) {
        let result = result.and_then(|r| r);
        self.extras_task = None;
        match result {
            Ok(data) => {
                match data.lyrics {
                    Ok(v) => self.snapshot.lyrics = v.map(Arc::new),
                    Err(e) => self.snapshot.lyrics_error = Some(e.to_string()),
                }
                match data.artwork {
                    Ok(v) => self.snapshot.artwork = v.map(Arc::new),
                    Err(e) => self.snapshot.artwork_error = Some(e.to_string()),
                }
            }
            Err(e) => {
                self.snapshot.lyrics_error = Some(e.to_string());
                self.snapshot.artwork_error = Some(e.to_string());
            }
        }
    }
    fn rows_changed(&mut self) {
        let q = self.playback.queue();
        self.snapshot.queue = q.items().into();
        self.snapshot.shuffled = q.shuffled();
        if !self.recommended.is_empty() {
            self.recommended.retain(|id| q.index_of(*id).is_some());
        }
    }
    fn filter(&mut self) {
        self.snapshot.tracks = self.browser.filtered();
    }
    fn refresh_recent(&mut self) {
        self.snapshot.recent = self
            .history
            .iter()
            .filter_map(|id| self.browser.resolve(id))
            .collect();
    }
    fn open_detail(&mut self, key: LocalCollection) {
        let (name, tracks) = match &key {
            LocalCollection::Album(name) => (
                name.clone(),
                self.browser
                    .library
                    .iter()
                    .filter(|t| t.album() == Some(name))
                    .cloned()
                    .collect(),
            ),
            LocalCollection::AlbumByArtist { name, artist } => (
                name.clone(),
                self.browser
                    .library
                    .iter()
                    .filter(|track| {
                        track.album() == Some(name.as_str())
                            && track.artist().unwrap_or("") == artist.as_str()
                    })
                    .cloned()
                    .collect(),
            ),
            LocalCollection::AlbumTracks { name, tracks } => (
                name.clone(),
                tracks
                    .iter()
                    .filter_map(|id| self.browser.get(id).cloned())
                    .collect(),
            ),
            LocalCollection::Artist(name) => (
                name.clone(),
                self.browser
                    .library
                    .iter()
                    .filter(|t| t.artist() == Some(name))
                    .cloned()
                    .collect(),
            ),
        };
        self.snapshot.local_detail = Some(Arc::new(LocalDetail { key, name, tracks }));
    }
    pub fn stored(&mut self, data: store::Stored) {
        self.snapshot.recent_searches = data.searches;
        self.snapshot.search_history_error = data.search_error;
        self.snapshot.storage_message = data.message;
        if !Arc::ptr_eq(&self.history, &data.history) {
            self.history = data.history;
            self.refresh_recent();
        }
    }
    pub fn connect_store(
        &mut self,
        db: &store::Store,
        saved: Option<cestbon_persistence::SavedQueue>,
    ) {
        self.store = Some(db.commands.clone());
        self.browser.remembered.extend(
            db.updates
                .borrow()
                .display
                .iter()
                .cloned()
                .map(|t| (t.id().clone(), t)),
        );
        self.lyric_files.extend(
            db.updates
                .borrow()
                .lyrics
                .iter()
                .map(|(id, p)| (id.clone(), p.clone())),
        );
        self.snapshot.storage_available = true;
        self.stored(db.updates.borrow().clone());
        if let Some(saved) = saved {
            self.restore(saved);
        }
    }
    fn restore(&mut self, saved: cestbon_persistence::SavedQueue) {
        self.stop();
        self.seed_queue = false;
        self.browser
            .remembered
            .extend(saved.display.into_iter().map(|t| (t.id().clone(), t)));
        let q = self.playback.queue_mut();
        q.clear();
        for id in &saved.tracks {
            if let Some(t) = self.browser.resolve(id) {
                q.push(t);
            }
        }
        if let Some(i) = saved.selected {
            let _ = q.select(i);
        }
        q.set_repeat_mode(saved.repeat);
        self.rows_changed();
    }
    pub fn saved_queue(&self) -> Option<cestbon_persistence::SavedQueue> {
        if self.seed_queue && self.playback.queue().is_empty() {
            return None;
        }
        let q = self.playback.queue();
        // 恢复时连播默认关闭，不能把未播放的临时推荐变成手动点播。
        let saved = &q.items()[..self.manual_end()];
        Some(cestbon_persistence::SavedQueue {
            display: saved.iter().map(|e| e.track.clone()).collect(),
            tracks: saved.iter().map(|e| e.track.id().clone()).collect(),
            selected: q.current_index(),
            repeat: q.repeat_mode(),
        })
    }
    fn write(&mut self, cmd: store::Write) {
        if let Some(tx) = &self.store {
            if let Err(e) = tx.try_send(cmd) {
                self.snapshot.storage_message = format!("未写入音乐库：{e}");
            }
        } else {
            self.snapshot.storage_message = "本地存储不可用".into();
        }
    }
    fn write_search_history(&mut self, command: store::Write) {
        self.snapshot.search_history_error = match &self.store {
            Some(commands) => commands
                .try_send(command)
                .err()
                .map(|error| format!("无法保存最近搜索：{error}")),
            None => Some("本地存储不可用，无法保存最近搜索".into()),
        };
    }
    fn queue_tracks(&mut self, tracks: Vec<Track>, next: bool) {
        self.seed_queue = false;
        let first = if next {
            self.playback.queue().current_index().map_or(0, |i| i + 1)
        } else {
            self.manual_end()
        };
        let queue = self.playback.queue_mut();
        for (i, track) in tracks.into_iter().enumerate() {
            self.browser
                .remembered
                .insert(track.id().clone(), track.clone());
            if let Err(e) = queue.insert(first + i, track) {
                self.snapshot.playback_error = Some(e.to_string());
                break;
            }
        }
        self.rows_changed();
    }
    fn enqueue_selection(&mut self, ids: Vec<TrackId>, next: bool) {
        if ids.is_empty() {
            self.snapshot.playback_error = Some(InteractionError::EmptySelection.to_string());
            return;
        }
        let tracks = ids
            .iter()
            .map(|id| {
                self.browser
                    .get(id)
                    .or_else(|| self.browser.remembered.get(id))
                    .or_else(|| {
                        self.playback
                            .queue()
                            .items()
                            .iter()
                            .find(|entry| entry.track.id() == id)
                            .map(|entry| &entry.track)
                    })
                    .cloned()
            })
            .collect::<Option<Vec<_>>>();
        match tracks {
            Some(tracks) => self.queue_tracks(tracks, next),
            None => {
                self.snapshot.playback_error = Some(InteractionError::TrackUnavailable.to_string());
            }
        }
    }

    fn clear_upcoming(&mut self) {
        self.playback.queue_mut().clear_upcoming();
        if let Some(Loading::Handoff(id)) = self.loading
            && self.playback.queue().index_of(id).is_none()
        {
            self.loading = None;
            if let Some(task) = self.load.take() {
                task.abort();
            }
        }
        self.rows_changed();
    }

    fn select(&mut self, i: usize) {
        let Some(entry) = self.playback.queue().items().get(i).cloned() else {
            return;
        };
        if self.take_standby(entry.id) {
            return;
        }
        self.cancel_transition();
        if !entry.track.id().as_str().starts_with("local:") && self.provider.is_none() {
            if matches!(self.loading, Some(Loading::Handoff(_))) {
                if let Some(task) = self.load.take() {
                    task.abort();
                }
                self.loading = None;
            }
            if let Some(audio) = &self.audio {
                if let Err(error) = audio.pause() {
                    self.fail(error);
                    return;
                }
                let _ = self.playback.pause();
            }
            self.snapshot.playback_error = Some("此来源的播放会话尚未就绪".into());
            return;
        }
        if matches!(self.loading, Some(Loading::Handoff(_)))
            && self
                .playback
                .queue()
                .current_entry()
                .is_some_and(|current| current.id == entry.id)
        {
            self.loading = None;
            if let Some(task) = self.load.take() {
                task.abort();
            }
            self.snapshot.playback_error = None;
            if let Some(audio) = &self.audio {
                match audio.play() {
                    Ok(()) => {
                        let _ = self.playback.resume();
                    }
                    Err(error) => self.fail(error),
                }
            }
            return;
        }
        if let Some(audio) = &self.audio {
            if let Err(error) = audio.pause() {
                self.fail(error);
                return;
            }
            let _ = self.playback.pause();
            self.clear_analysis();
            self.start_paused = false;
            self.prepare(
                entry,
                Loading::Handoff(self.playback.queue().items()[i].id),
                0,
            );
        } else if self.playback.select(i).is_ok() {
            self.start(0, false);
        }
    }
    fn navigation_index(&self, next: bool) -> Option<usize> {
        let q = self.playback.queue();
        let i = match self.loading {
            Some(Loading::Handoff(id)) => q.index_of(id),
            _ => q.current_index(),
        }?;
        if next {
            (i + 1 < q.len())
                .then_some(i + 1)
                .or_else(|| (q.repeat_mode() == RepeatMode::All).then_some(0))
        } else {
            i.checked_sub(1)
                .or_else(|| (q.repeat_mode() == RepeatMode::All).then_some(q.len() - 1))
        }
    }
    fn move_next(&mut self) {
        if let Some(id) = self.transition_target()
            && self.take_standby(id)
        {
            return;
        }
        self.cancel_transition();
        if self.playback.advance().is_some() {
            self.start(0, false);
        } else {
            if let Some(job) = self.load.take() {
                job.abort();
            }
            self.audio = None;
            self.snapshot.output.active = None;
            self.snapshot.source_format = None;
            self.clear_analysis();
        }
    }
    fn seek(&mut self, target: i64) {
        if self.snapshot.can_seek() {
            let end = self.snapshot.current_track_duration_us.unwrap_or(i64::MAX);
            let pending_history = self.record_start;
            let paused = if self.playback.state() == PlaybackState::Loading {
                self.start_paused
            } else {
                self.playback.state() == PlaybackState::Paused
            };
            if self.playback.state() == PlaybackState::Paused && self.audio.is_none() {
                self.snapshot.playback_position_us = target.clamp(0, end);
                self.snapshot.seek_serial += 1;
                return;
            }
            let reopen = if self.active_quality == self.snapshot.streaming_quality {
                self.audio
                    .as_ref()
                    .and_then(AudioPlayer::reopen)
                    .or_else(|| self.seek_session.clone())
            } else {
                None
            };
            self.start_at(target.clamp(0, end), paused, reopen);
            self.record_start = pending_history;
            self.seek_load = true;
        }
    }
    fn replace_library(&mut self, prefix: &str, tracks: Vec<Track>, issues: Option<usize>) {
        let previous = self.browser.library.clone();
        self.browser
            .replace_source(prefix, tracks, &mut self.snapshot);
        let changed = !Arc::ptr_eq(&previous, &self.browser.library);
        if changed
            && let Some(key) = self
                .snapshot
                .local_detail
                .as_ref()
                .map(|detail| detail.key.clone())
        {
            self.open_detail(key);
        }
        self.snapshot.library_count = self.browser.library.len();
        if changed {
            self.filter();
            self.refresh_recent();
        }
        if let Some(issues) = issues {
            self.snapshot.library_scan = LibraryScanState::Ready;
            self.snapshot.scan_error = None;
            self.snapshot.scan_issues = issues;
            if self.seed_queue && self.playback.queue().is_empty() {
                for track in self
                    .browser
                    .library
                    .iter()
                    .filter(|track| track.id().as_str().starts_with("local:"))
                {
                    self.playback.queue_mut().push(track.clone());
                }
            }
            self.seed_queue = false;
        }
        if changed {
            self.playback
                .queue_mut()
                .refresh_tracks(|id| self.browser.get(id).cloned());
            self.rows_changed();
        }
    }

    pub fn apply(&mut self, command: LocalCommand) -> Option<JoinHandle<Load>> {
        use LocalCommand as C;
        match &command {
            C::PlaySource(_)
            | C::PlayTracks { .. }
            | C::PlayShuffled(_)
            | C::PlayLibraryRow(_)
            | C::PlayTrack(_)
            | C::PlayRecent(_)
            | C::Open(_)
            | C::Stop
            | C::StopProvider(_)
            | C::ClearUpcoming
            | C::ToggleAutoplay
            | C::Repeat(RepeatMode::One | RepeatMode::All) => self.leave_station(),
            C::Select(_) | C::Next | C::Previous | C::PlayPause | C::Pause
                if self.snapshot.tuning =>
            {
                self.cancel_tuning()
            }
            _ => {}
        }
        match command {
            C::PlayStation(seed) => self.tune(seed),
            C::DismissStream => self.snapshot.station_stream = None,
            C::Scanning => {
                self.snapshot.library_scan = LibraryScanState::Scanning;
                self.snapshot.scan_error = None;
            }
            C::ScanFailed(e) => {
                self.snapshot.library_scan = LibraryScanState::Failed;
                self.snapshot.scan_error = Some(e);
            }
            C::Library { tracks, issues } => self.replace_library("local:", tracks, Some(issues)),
            C::ProviderLibrary { prefix, tracks } => self.replace_library(&prefix, tracks, None),
            C::ChooseLyrics(id, path) => {
                if id.as_str().starts_with("local:")
                    && self
                        .playback
                        .queue()
                        .current()
                        .is_some_and(|t| t.id() == &id)
                {
                    if self.store.is_some() {
                        self.write(store::Write::LyricsFile(id.clone(), path.clone()));
                    }
                    if let Some(path) = path {
                        self.lyric_files.insert(id, path);
                    } else {
                        self.lyric_files.remove(&id);
                    }
                    self.extras_track = None;
                }
            }
            C::Search(q) => {
                self.browser.query = q;
                self.filter();
            }
            C::Artist(a) => {
                self.browser.artist = a;
                self.filter();
            }
            C::Album(a) => {
                self.browser.album = a;
                self.filter();
            }
            C::Sort(order) | C::SortDescending(order) => {
                self.browser.descending = matches!(command, C::SortDescending(_));
                self.browser.sort = order;
                self.filter();
            }
            C::OpenCollection(key) => self.open_detail(key),
            C::ClearHistory => self.write(store::Write::ClearHistory),
            C::RememberSearch(search) => {
                self.write_search_history(store::Write::RememberSearch(search))
            }
            C::ClearRecentSearches(scope) => {
                self.write_search_history(store::Write::ClearRecentSearches(scope))
            }
            C::PlayRecent(id) => {
                if self.history.contains(&id)
                    && let Some(t) = self.browser.resolve(&id)
                {
                    let i = self
                        .playback
                        .queue()
                        .items()
                        .iter()
                        .position(|e| e.track.id() == &id)
                        .unwrap_or_else(|| self.playback.queue_mut().push(t));
                    self.rows_changed();
                    self.select(i);
                }
            }
            C::Open(path) => {
                let track = path.file_stem().and_then(|s| {
                    Track::new(
                        TrackId::new(format!("local:{}", path.display())).ok()?,
                        s.to_string_lossy(),
                    )
                    .ok()
                });
                if let Some(t) = track {
                    self.playback.queue_mut().clear();
                    self.playback.queue_mut().push(t);
                    self.rows_changed();
                    self.start(0, false);
                } else {
                    self.snapshot.playback_error = Some("文件名无效".into());
                }
            }
            C::ClearUpcoming => {
                self.snapshot.autoplay = false;
                self.cancel_related();
                self.clear_upcoming();
            }
            C::CycleRepeat => {
                let mode = match self.playback.queue().repeat_mode() {
                    RepeatMode::Off => RepeatMode::All,
                    RepeatMode::All => RepeatMode::One,
                    RepeatMode::One => RepeatMode::Off,
                };
                self.apply(C::Repeat(mode));
            }
            C::ToggleAutoplay => {
                self.snapshot.autoplay = !self.snapshot.autoplay;
                if self.snapshot.autoplay {
                    self.playback.queue_mut().set_repeat_mode(RepeatMode::Off);
                } else {
                    self.remove_recommendations();
                }
            }
            C::ToggleAutoMix => {
                self.cancel_transition();
                self.snapshot.auto_mix = !self.snapshot.auto_mix;
            }
            C::PlayLibraryRow(id) => {
                let tracks = self.snapshot.tracks.clone();
                if let Some(first) = tracks.iter().position(|t| t.id() == &id) {
                    self.play_collection(tracks.to_vec(), first, self.playback.queue().shuffled());
                } else {
                    self.apply(C::PlayTrack(id));
                }
            }
            C::PlayShuffled(tracks) => {
                if !tracks.is_empty() {
                    let first = fastrand::usize(..tracks.len());
                    self.play_collection(tracks, first, true);
                }
            }
            C::EnqueueSelection { tracks, next } => self.enqueue_selection(tracks, next),
            C::ShuffleUpcoming => {
                if self.snapshot.station.is_some() {
                    return None;
                }
                let end = self.manual_end();
                let q = self.playback.queue_mut();
                q.set_shuffled_before(!q.shuffled(), end);
                self.rows_changed();
            }
            C::MoveEntry(id, target) => {
                let q = self.playback.queue();
                if let (Some(from), Some(to)) = (q.index_of(id), q.index_of(target)) {
                    self.move_queue_entry(from, to);
                }
            }
            C::EnqueueNext(id) => {
                if let Some(t) = self.browser.resolve(&id) {
                    self.queue_tracks(vec![t], true);
                }
            }
            C::QueueTracks { tracks, next } => self.queue_tracks(tracks, next),
            C::PlayTracks { tracks, first } => self.play_collection(tracks, first, false),
            C::PlaySource(track) => {
                self.seed_queue = false;
                self.cancel_related();
                self.playback.queue_mut().clear_upcoming();
                self.recommended.clear();
                self.browser
                    .remembered
                    .insert(track.id().clone(), track.clone());
                let index = self.playback.queue_mut().push(track);
                self.rows_changed();
                self.select(index);
            }
            C::Enqueue(id) => {
                if let Some(track) = self.browser.get(&id).cloned() {
                    self.queue_tracks(vec![track], false);
                } else {
                    self.snapshot.playback_error = Some("曲目已不在当前音乐库中".into());
                }
            }
            C::PlayTrack(ref id) => {
                let Some(track) = self.browser.get(id) else {
                    self.snapshot.playback_error = Some("曲目已不在当前音乐库中".into());
                    return None;
                };
                if let Some(i) = self
                    .playback
                    .queue()
                    .items()
                    .iter()
                    .position(|e| e.track.id() == id)
                {
                    self.select(i);
                    return None;
                }
                let i = self.playback.queue_mut().push(track.clone());
                self.rows_changed();
                self.select(i);
            }
            C::Select(id) | C::MoveUp(id) | C::MoveDown(id) | C::Remove(id) => {
                let Some(i) = self.playback.queue().index_of(id) else {
                    self.snapshot.playback_error = Some("该队列项已被移除".into());
                    return None;
                };
                match command {
                    C::Select(_) => self.select(i),
                    C::Remove(_) => {
                        if self.playback.queue().current_index() == Some(i) {
                            self.stop();
                        } else if matches!(self.loading, Some(Loading::Handoff(pending)) if pending == id)
                        {
                            self.loading = None;
                            if let Some(task) = self.load.take() {
                                task.abort();
                            }
                        }
                        let _ = self.playback.queue_mut().remove(i);
                        self.rows_changed();
                    }
                    _ => {
                        let to = if matches!(command, C::MoveUp(_)) {
                            i.saturating_sub(1)
                        } else {
                            (i + 1).min(self.playback.queue().len() - 1)
                        };
                        self.move_queue_entry(i, to);
                    }
                }
            }
            C::PlayPause => {
                if self.playback.state() == PlaybackState::Playing
                    || (self.load.is_some() && !self.start_paused)
                {
                    let _ = self.apply(C::Pause);
                } else {
                    let _ = self.apply(C::Play);
                }
            }
            C::RefreshOutputs => {
                if self.discovery.is_none() {
                    self.snapshot.output.discovery = DeviceDiscovery::Loading;
                    self.discovery =
                        Some(tokio::task::spawn_blocking(cestbon_audio::output_devices));
                }
            }
            C::SelectOutput(id) => self.select_output(id),
            C::SetStreamingQuality(quality) => {
                if quality != self.snapshot.streaming_quality {
                    self.cancel_transition();
                    self.snapshot.streaming_quality = quality;
                }
            }
            C::Play if self.load.is_some() => {
                self.start_paused = false;
                if let Some(rebuild) = &mut self.rebuild {
                    rebuild.point.paused = false;
                }
            }
            C::Play if self.rebuild.is_some() => {
                let mut point = self.rebuild.unwrap().point;
                point.paused = false;
                self.reopen(point, 0);
            }
            C::Play => match self.playback.state() {
                PlaybackState::Paused => {
                    if let Some(a) = &self.audio {
                        match a.play() {
                            Ok(()) => {
                                self.transition_pause(false);
                                let _ = self.playback.resume();
                                self.start_paused = false;
                            }
                            Err(e) => self.stream_failure(e, Some(false)),
                        }
                    } else {
                        let record = self.record_start;
                        self.start(self.snapshot.playback_position_us, false);
                        self.record_start = record;
                    }
                }
                PlaybackState::Playing => {}
                PlaybackState::Loading => self.start_paused = false,
                _ => self.start(0, false),
            },
            C::Pause => {
                if let Some(r) = &mut self.rebuild {
                    r.point.paused = true;
                }
                if self.load.is_some() {
                    self.start_paused = true;
                }
                if self.playback.state() == PlaybackState::Playing
                    && let Some(a) = &self.audio
                {
                    match a.pause() {
                        Ok(()) => {
                            self.transition_pause(true);
                            let _ = self.playback.pause();
                        }
                        Err(e) => self.stream_failure(e, Some(true)),
                    }
                }
                self.release_paused_stream();
            }
            C::Stop => self.stop(),
            C::StopProvider(provider) => return self.stop_provider(&provider),
            C::Next | C::Previous => {
                if let Some(i) = self.navigation_index(matches!(command, C::Next)) {
                    self.select(i);
                } else if matches!(command, C::Next)
                    && self.snapshot.station.is_some()
                    && self.station_task.is_none()
                {
                    self.station_tail = None;
                }
            }
            C::Repeat(repeat) => {
                if repeat != RepeatMode::Off && self.snapshot.autoplay {
                    self.snapshot.autoplay = false;
                    self.remove_recommendations();
                }
                self.playback.queue_mut().set_repeat_mode(repeat);
            }
            C::SeekTo(id, t) => {
                if self
                    .playback
                    .queue()
                    .current_entry()
                    .is_some_and(|e| e.id == id)
                {
                    self.seek(t);
                }
            }
            C::SeekLyric(id, line) => match self.snapshot.lyric_seek_target(id, line) {
                Ok(target) => self.seek(target),
                Err(error) => self.snapshot.playback_error = Some(error.to_string()),
            },
            C::SeekBy(d) => {
                let position = self
                    .audio
                    .as_ref()
                    .map_or(self.snapshot.playback_position_us, |audio| {
                        audio.position_us() as i64
                    });
                self.seek(position.saturating_add(d));
            }
            C::Volume(v) => {
                if !(0.0..=1.0).contains(&v) {
                    self.snapshot.playback_error = Some("音量必须在 0 到 1 之间".into());
                } else {
                    self.snapshot.volume = v;
                    self.transition_volume(v as f32);
                    if let Some(a) = &self.audio
                        && let Err(e) = a.set_volume(v as f32)
                    {
                        self.fail(e);
                    }
                }
            }
            C::ObserveVisualization(visible) => {
                self.observed = visible;
                if !visible {
                    self.clear_analysis();
                }
            }
            C::ReducedMotion(reduced) => {
                self.snapshot.reduced_motion = reduced;
                if reduced {
                    self.snapshot.spectrum = Arc::default();
                }
                self.last_level = None;
            }
            C::Visualization(enabled) => {
                self.snapshot.visualization_enabled = enabled;
                if !enabled {
                    self.clear_analysis();
                }
            }
        }
        None
    }
    fn clear_analysis(&mut self) {
        self.snapshot.spectrum = Arc::default();
        self.snapshot.levels = None;
        self.last_level = None;
    }
    /// Returns whether a clock tick produced a publishable change. A paused
    /// stream is still watched for device loss without waking every UI reader.
    pub fn tick(&mut self) -> bool {
        if let Some(r) = self.rebuild
            && r.due.is_some_and(|t| tokio::time::Instant::now() >= t)
        {
            self.reopen(r.point, r.attempted + 1);
            return true;
        }
        let Some(audio) = &self.audio else {
            return false;
        };
        let health = audio.output_health();
        let diagnostic = health != self.snapshot.output.health;
        self.snapshot.output.health = health;
        if let Some(e) = audio.take_error() {
            self.stream_failure(e, None);
            return true;
        }
        if self.playback.state() != PlaybackState::Playing {
            return diagnostic;
        }
        let position = audio.position_us() as i64;
        if self.record_start && audio.has_rendered() {
            self.record_played();
        }
        self.transition_tick(position as u64);
        let Some(audio) = self.audio.as_ref() else {
            return diagnostic;
        };
        if audio.finished() {
            self.snapshot.playback_position_us = position;
            if matches!(self.loading, Some(Loading::Handoff(_))) {
                self.audio = None;
                self.snapshot.output.active = None;
                self.snapshot.source_format = None;
                let _ = self.playback.end();
            } else {
                self.move_next();
            }
            return true;
        }
        if position == self.snapshot.playback_position_us {
            return diagnostic;
        }
        self.unconfirmed_attempts = 0;
        self.snapshot.playback_position_us = position;
        if self.observed && self.snapshot.visualization_enabled {
            let now = tokio::time::Instant::now();
            if !self.snapshot.reduced_motion
                || self
                    .last_level
                    .is_none_or(|at| now.duration_since(at) >= Duration::from_millis(500))
            {
                let pcm = audio.analysis_window(self.analyzer.window_size());
                self.snapshot.levels = SignalLevels::measure(&pcm);
                self.last_level = Some(now);
                if !self.snapshot.reduced_motion && self.snapshot.levels.is_some() {
                    if let Ok(frame) = self
                        .analyzer
                        .analyze_interleaved(&pcm, usize::from(audio.output_format().channels))
                    {
                        self.snapshot.spectrum = frame
                            .magnitudes()
                            .chunks(24)
                            .map(|bin| bin.iter().copied().fold(0.0, f32::max).sqrt())
                            .collect();
                    }
                } else if !self.snapshot.spectrum.is_empty() {
                    self.snapshot.spectrum = Arc::default();
                }
            }
        }
        true
    }
    pub fn refresh(&mut self) {
        self.check_transition();
        if self.snapshot.station.is_some() {
            self.update_station();
        } else if !self.snapshot.tuning {
            self.update_recommendations();
        }
        let q = self.playback.queue();
        if let Some(entry) = q.current_entry() {
            self.recommended.remove(&entry.id);
        }
        self.snapshot.auto_start = q.items().get(self.manual_end()).map(|e| e.id);
        let same_entry =
            self.snapshot.current.as_ref().map(|e| e.id) == q.current_entry().map(|e| e.id);
        self.snapshot.current = q.current_entry().cloned();
        self.snapshot.preparing = match self.loading {
            Some(Loading::Handoff(id)) => q.items().iter().find(|entry| entry.id == id).cloned(),
            _ => None,
        };
        self.snapshot.playback = if self.snapshot.preparing.is_some() {
            PlaybackState::Loading
        } else {
            self.playback.state()
        };
        self.snapshot.preparing_audio = self.load.is_some();
        self.snapshot.play_when_ready = self.snapshot.preparing_audio && !self.start_paused;
        self.snapshot.repeat = q.repeat_mode();
        self.snapshot.can_next = self.navigation_index(true).is_some()
            || (self.snapshot.station.is_some() && self.station_task.is_none());
        self.snapshot.can_previous = self.navigation_index(false).is_some();
        self.snapshot.live_stream = self.audio.as_ref().map_or(
            same_entry && self.snapshot.live_stream,
            AudioPlayer::is_live,
        );
        let duration = if self.snapshot.live_stream {
            None
        } else {
            self.audio
                .as_ref()
                .and_then(AudioPlayer::duration_us)
                .map(|us| us as i64)
                .or_else(|| q.current()?.duration().map(|d| d.as_micros() as i64))
        };
        if self.snapshot.live_stream
            || !same_entry
            || duration.is_some()
            || (self.rebuild.is_none()
                && !matches!(
                    self.playback.state(),
                    PlaybackState::Ended | PlaybackState::Loading
                ))
        {
            self.snapshot.current_track_duration_us = duration;
        }
        if let Some(a) = &self.audio {
            self.snapshot.playback_position_us = a.position_us() as i64;
        }
        let id = q.current().map(Track::id);
        self.snapshot.lyrics_override = id.is_some_and(|id| self.lyric_files.contains_key(id));
        if id != self.extras_track.as_ref() {
            if let Some(job) = self.extras_task.take() {
                job.abort();
            }
            self.snapshot.lyrics = None;
            self.snapshot.artwork = None;
            self.snapshot.artwork_error = None;
            self.snapshot.lyrics_error = None;
            self.extras_track = id.cloned();
            if let Some(path) = id
                .and_then(|id| id.as_str().strip_prefix("local:"))
                .map(PathBuf::from)
            {
                let selected = id.and_then(|t| self.lyric_files.get(t)).cloned();
                let slot = self.extras_slot.clone();
                self.extras_task = Some(tokio::spawn(async move {
                    // A cancelled blocking decoder may still be finishing the previous
                    // image. Hold the permit in that thread, not in its async waiter.
                    let permit = slot
                        .acquire_owned()
                        .await
                        .expect("private media semaphore stays open");
                    tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        Extras {
                            lyrics: cestbon_library::read_local_lyrics(&path, selected.as_deref()),
                            artwork: cestbon_library::read_artwork(&path),
                        }
                    })
                    .await
                }));
            } else if let (Some(track), Some(provider)) = (id.cloned(), self.provider.clone()) {
                self.extras_task = Some(tokio::spawn(async move {
                    let lyrics =
                        tokio::time::timeout(Duration::from_secs(30), provider.lyrics(track))
                            .await
                            .map_err(|_| std::io::Error::other("歌词请求超时"))
                            .and_then(|result| result.map_err(std::io::Error::other));
                    Ok(Extras {
                        lyrics,
                        artwork: Ok(None),
                    })
                }));
            }
        }
        self.snapshot.lyric_line = self.snapshot.lyrics.as_ref().and_then(|doc| {
            doc.current_line_index_at(Duration::from_micros(
                self.snapshot.playback_position_us as u64,
            ))
        });
    }
}

#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod interaction_tests;
#[cfg(test)]
mod media_tests;
