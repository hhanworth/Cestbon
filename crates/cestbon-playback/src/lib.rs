//! Provider-independent queue and playback state transitions.
//!
//! This crate deliberately stops before decoding or device output. It owns the
//! deterministic state that audio backends, the UI and platform adapters share.

use std::fmt;

use cestbon_domain::{PlaybackState, QueueEntry, QueueEntryId, Track, TrackId};

pub use cestbon_domain::RepeatMode;

/// A deterministic queue that permits the same track to appear more than once.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Queue {
    items: Vec<QueueEntry>,
    next_id: u64,
    current: Option<usize>,
    repeat: RepeatMode,
    linear: Option<Vec<QueueEntryId>>,
}

/// Queue operation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueError {
    /// An index was outside the queue.
    InvalidIndex,
    /// The queue contains no current item.
    Empty,
}

impl fmt::Display for QueueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIndex => formatter.write_str("queue index is out of range"),
            Self::Empty => formatter.write_str("queue is empty"),
        }
    }
}

impl std::error::Error for QueueError {}

impl Queue {
    /// Creates an empty queue with repeat disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all queued items in order.
    pub fn items(&self) -> &[QueueEntry] {
        &self.items
    }

    /// Returns the number of queued items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns whether no track is queued.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns the current queue index, if one is selected.
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// Returns the current track, if one is selected.
    pub fn current(&self) -> Option<&Track> {
        self.current_entry().map(|entry| &entry.track)
    }

    /// Currently selected occurrence, independent of its position.
    pub fn current_entry(&self) -> Option<&QueueEntry> {
        self.current.and_then(|i| self.items.get(i))
    }

    /// Looks up a live item. Removed and cleared IDs are never reassigned.
    pub fn index_of(&self, id: QueueEntryId) -> Option<usize> {
        self.items.iter().position(|entry| entry.id == id)
    }

    fn entry(&mut self, track: Track) -> QueueEntry {
        self.next_id += 1;
        QueueEntry {
            id: QueueEntryId(self.next_id),
            track,
        }
    }

    /// Moves an occurrence and preserves the identity of the one playing.
    pub fn move_to(&mut self, from: usize, to: usize) -> Result<(), QueueError> {
        if from >= self.len() || to >= self.len() {
            return Err(QueueError::InvalidIndex);
        }
        let playing = self.current_entry().map(|e| e.id);
        let moved = self.items.remove(from);
        self.items.insert(to, moved);
        self.current = playing.and_then(|id| self.index_of(id));
        Ok(())
    }

    /// 随机模式只打乱待播部分；以队列项而非曲目 ID 记录原序，重复曲目也可还原。
    pub fn shuffled(&self) -> bool {
        self.linear.is_some()
    }

    pub fn set_shuffled(&mut self, enabled: bool) {
        self.set_shuffled_before(enabled, self.len());
    }

    /// 自动连播区保持原序，不与手动队列混排。
    pub fn set_shuffled_before(&mut self, enabled: bool, end: usize) {
        if self.shuffled() == enabled {
            return;
        }
        let first = self.current.map_or(0, |i| i + 1);
        let end = end.clamp(first, self.len());
        if enabled {
            self.linear = Some(self.items.iter().map(|e| e.id).collect());
            Self::shuffle(&mut self.items[first..end]);
        } else if let Some(original) = self.linear.take() {
            let order: std::collections::HashMap<_, _> = original
                .into_iter()
                .enumerate()
                .map(|(i, id)| (id, i))
                .collect();
            self.items[first..end]
                .sort_by_key(|item| order.get(&item.id).copied().unwrap_or(usize::MAX));
        }
    }

    /// 新列表随机播放时，点选的曲目先播，原序中在它之前的曲目仍然参加随机。
    pub fn start_shuffled(&mut self, first: usize) -> Result<(), QueueError> {
        if first >= self.items.len() {
            return Err(QueueError::InvalidIndex);
        }
        self.linear = Some(self.items.iter().map(|entry| entry.id).collect());
        self.items.swap(0, first);
        self.current = Some(0);
        self.shuffle_upcoming();
        Ok(())
    }

    /// Shuffle only upcoming occurrences. The current occurrence and the
    /// already-played prefix retain their positions, including duplicate songs.
    pub fn shuffle_upcoming(&mut self) {
        let first = self.current.map_or(0, |i| i + 1);
        Self::shuffle(&mut self.items[first..]);
    }

    fn shuffle(upcoming: &mut [QueueEntry]) {
        if upcoming.len() > 1 {
            let before = upcoming[0].id;
            fastrand::shuffle(upcoming);
            if upcoming[0].id == before {
                upcoming.swap(0, 1);
            }
        }
    }

    /// 清除当前项之后的待播队列，保留已播放项、当前项身份与循环模式。
    pub fn clear_upcoming(&mut self) {
        let first = self.current.map_or(0, |index| index + 1);
        self.items.truncate(first);
        if let Some(order) = &mut self.linear {
            *order = self.items.iter().map(|e| e.id).collect();
        }
    }

    /// Returns the current repeat mode.
    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat
    }

    /// Sets repeat behavior for subsequent navigation.
    pub fn set_repeat_mode(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    /// Appends a track and selects it when the queue was empty.
    pub fn push(&mut self, track: Track) -> usize {
        let index = self.items.len();
        let entry = self.entry(track);
        if let Some(order) = &mut self.linear {
            order.push(entry.id);
        }
        self.items.push(entry);
        if self.current.is_none() {
            self.current = Some(0);
        }
        index
    }

    /// Inserts a track before `index`.
    pub fn insert(&mut self, index: usize, track: Track) -> Result<(), QueueError> {
        if index > self.items.len() {
            return Err(QueueError::InvalidIndex);
        }
        let entry = self.entry(track);
        if let Some(order) = &mut self.linear {
            let slot = if Some(index) == self.current.map(|i| i + 1) {
                0
            } else if index == self.items.len() {
                order.len()
            } else {
                self.items
                    .get(index.saturating_sub(1))
                    .and_then(|prev| order.iter().position(|id| *id == prev.id))
                    .map_or(0, |i| i + 1)
            };
            order.insert(slot, entry.id);
        }
        self.items.insert(index, entry);
        if let Some(current) = self.current {
            if index <= current {
                self.current = Some(current + 1);
            }
        } else {
            self.current = Some(0);
        }
        Ok(())
    }

    /// Selects an existing queue item.
    pub fn select(&mut self, index: usize) -> Result<&Track, QueueError> {
        if index >= self.items.len() {
            return Err(QueueError::InvalidIndex);
        }
        self.current = Some(index);
        Ok(&self.items[index].track)
    }

    /// Removes an item and keeps the current selection deterministic.
    pub fn remove(&mut self, index: usize) -> Result<Track, QueueError> {
        if index >= self.items.len() {
            return Err(QueueError::InvalidIndex);
        }
        let removed = self.items.remove(index);
        if let Some(order) = &mut self.linear {
            order.retain(|&id| id != removed.id);
        }
        self.current = match self.current {
            None => None,
            Some(_) if self.items.is_empty() => None,
            Some(current) if current > index => Some(current - 1),
            Some(current) if current < index => Some(current),
            Some(current) if current < self.items.len() => Some(current),
            Some(_) => Some(self.items.len() - 1),
        };
        Ok(removed.track)
    }

    /// Refreshes display metadata after a rescan without interrupting playback
    /// or changing occurrence IDs, order, or the selected entry.
    pub fn refresh_tracks(&mut self, lookup: impl Fn(&TrackId) -> Option<Track>) {
        for entry in &mut self.items {
            if let Some(updated) = lookup(entry.track.id()) {
                entry.track = updated;
            }
        }
    }

    /// Removes every item and clears the current selection.
    pub fn clear(&mut self) {
        self.items.clear();
        if let Some(order) = &mut self.linear {
            order.clear();
        }
        self.current = None;
    }

    /// Returns a neighbour without committing the cursor before its source is ready.
    pub fn adjacent(&self, index: usize, forward: bool) -> Option<usize> {
        if index >= self.len() {
            return None;
        }
        if self.repeat == RepeatMode::One {
            return Some(index);
        }
        if forward {
            if index + 1 < self.len() {
                Some(index + 1)
            } else {
                (self.repeat == RepeatMode::All).then_some(0)
            }
        } else if index > 0 {
            Some(index - 1)
        } else {
            (self.repeat == RepeatMode::All).then_some(self.len() - 1)
        }
    }
    /// Advances to the next item according to the repeat mode.
    pub fn advance(&mut self) -> Option<&Track> {
        let next = self.adjacent(self.current?, true)?;
        self.current = Some(next);
        self.items.get(next).map(|e| &e.track)
    }

    /// Moves to the previous item according to the repeat mode.
    pub fn retreat(&mut self) -> Option<&Track> {
        let previous = self.adjacent(self.current?, false)?;
        self.current = Some(previous);
        self.items.get(previous).map(|e| &e.track)
    }
}

/// A token identifying one asynchronous load request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoadRequest {
    generation: u64,
    track_id: TrackId,
}

impl LoadRequest {
    /// Returns the monotonic request generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the track selected when this request was created.
    pub fn track_id(&self) -> &TrackId {
        &self.track_id
    }
}

/// Failure from the playback state machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaybackError {
    /// A command is not valid from the current lifecycle state.
    InvalidTransition {
        from: PlaybackState,
        command: &'static str,
    },
    /// No current track is available for loading.
    EmptyQueue,
    /// A backend completed a request superseded by a later selection.
    StaleLoad { generation: u64 },
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTransition { from, command } => {
                write!(formatter, "cannot {command} while playback is {from:?}")
            }
            Self::EmptyQueue => formatter.write_str("cannot play without a current track"),
            Self::StaleLoad { generation } => {
                write!(formatter, "load request generation {generation} is stale")
            }
        }
    }
}

impl std::error::Error for PlaybackError {}

/// Owns queue selection and validates playback lifecycle transitions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaybackController {
    queue: Queue,
    state: PlaybackState,
    generation: u64,
    seeking_from: Option<PlaybackState>,
}

impl PlaybackController {
    /// Creates an idle controller around a queue.
    pub fn new(queue: Queue) -> Self {
        Self {
            queue,
            state: PlaybackState::Idle,
            generation: 0,
            seeking_from: None,
        }
    }

    /// Returns the queue.
    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    /// Returns mutable queue access for user-driven queue edits.
    pub fn queue_mut(&mut self) -> &mut Queue {
        &mut self.queue
    }

    /// Returns the current lifecycle state.
    pub fn state(&self) -> PlaybackState {
        self.state
    }

    /// Returns the active load request when its generation is current.
    pub fn current_load_request(&self, generation: u64) -> Option<LoadRequest> {
        if self.state != PlaybackState::Loading || self.generation != generation {
            return None;
        }
        self.queue.current().map(|track| LoadRequest {
            generation,
            track_id: track.id().clone(),
        })
    }

    /// Starts a load for the current item and invalidates earlier loads.
    pub fn start_loading(&mut self) -> Result<LoadRequest, PlaybackError> {
        let track_id = self
            .queue
            .current()
            .map(|track| track.id().clone())
            .ok_or(PlaybackError::EmptyQueue)?;
        if !matches!(
            self.state,
            PlaybackState::Idle
                | PlaybackState::Paused
                | PlaybackState::Ended
                | PlaybackState::Error
        ) {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "load",
            });
        }
        self.generation = self.generation.wrapping_add(1);
        self.state = PlaybackState::Loading;
        Ok(LoadRequest {
            generation: self.generation,
            track_id,
        })
    }

    /// Completes a load if it still belongs to the current request and track.
    pub fn finish_loading(&mut self, request: &LoadRequest) -> Result<(), PlaybackError> {
        self.validate_request(request)?;
        self.state = PlaybackState::Playing;
        Ok(())
    }

    /// Reports a load failure if it still belongs to the current request.
    pub fn fail_loading(&mut self, request: &LoadRequest) -> Result<(), PlaybackError> {
        self.validate_request(request)?;
        self.state = PlaybackState::Error;
        Ok(())
    }

    /// Pauses active playback.
    pub fn pause(&mut self) -> Result<(), PlaybackError> {
        if self.state != PlaybackState::Playing {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "pause",
            });
        }
        self.state = PlaybackState::Paused;
        Ok(())
    }

    /// Resumes paused playback without requiring a reload.
    pub fn resume(&mut self) -> Result<(), PlaybackError> {
        if self.state != PlaybackState::Paused {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "resume",
            });
        }
        self.state = PlaybackState::Playing;
        Ok(())
    }

    /// Starts a seek from active or paused playback.
    pub fn begin_seek(&mut self) -> Result<(), PlaybackError> {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "seek",
            });
        }
        self.seeking_from = Some(self.state);
        self.state = PlaybackState::Seeking;
        Ok(())
    }

    /// Completes a seek and restores its prior playing/paused state.
    pub fn finish_seek(&mut self) -> Result<(), PlaybackError> {
        if self.state != PlaybackState::Seeking {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "finish seek",
            });
        }
        self.state = self.seeking_from.take().unwrap_or(PlaybackState::Playing);
        Ok(())
    }

    /// Marks the current track as ended.
    pub fn end(&mut self) -> Result<(), PlaybackError> {
        if self.state != PlaybackState::Playing {
            return Err(PlaybackError::InvalidTransition {
                from: self.state,
                command: "end",
            });
        }
        self.state = PlaybackState::Ended;
        Ok(())
    }

    /// Selects another track and invalidates any in-flight load.
    pub fn select(&mut self, index: usize) -> Result<(), QueueError> {
        self.queue.select(index)?;
        self.generation = self.generation.wrapping_add(1);
        self.state = PlaybackState::Idle;
        self.seeking_from = None;
        Ok(())
    }

    /// Advances the queue and returns the new current track.
    pub fn advance(&mut self) -> Option<&Track> {
        let Some(track) = self.queue.advance() else {
            self.generation = self.generation.wrapping_add(1);
            self.state = PlaybackState::Ended;
            self.seeking_from = None;
            return None;
        };
        self.generation = self.generation.wrapping_add(1);
        self.state = PlaybackState::Idle;
        self.seeking_from = None;
        Some(track)
    }

    /// Moves the queue backward and returns the new current track.
    pub fn retreat(&mut self) -> Option<&Track> {
        let Some(track) = self.queue.retreat() else {
            self.generation = self.generation.wrapping_add(1);
            self.state = PlaybackState::Idle;
            self.seeking_from = None;
            return None;
        };
        self.generation = self.generation.wrapping_add(1);
        self.state = PlaybackState::Idle;
        self.seeking_from = None;
        Some(track)
    }

    /// Invalidates outstanding loads after a decoder or output failure.
    pub fn fail(&mut self) {
        self.stop();
        self.state = PlaybackState::Error;
    }

    /// Stops playback and returns to idle without changing the queue.
    pub fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.state = PlaybackState::Idle;
        self.seeking_from = None;
    }

    fn validate_request(&self, request: &LoadRequest) -> Result<(), PlaybackError> {
        let current_id = self.queue.current().map(|track| track.id());
        if request.generation != self.generation
            || self.state != PlaybackState::Loading
            || current_id != Some(request.track_id())
        {
            return Err(PlaybackError::StaleLoad {
                generation: request.generation,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn track(id: &str) -> Track {
        Track::new(TrackId::new(id).expect("valid id"), id)
            .expect("valid track")
            .with_metadata(None, None, Some(Duration::from_secs(1)))
    }

    fn queue() -> Queue {
        let mut queue = Queue::new();
        queue.push(track("one"));
        queue.push(track("two"));
        queue.push(track("three"));
        queue
    }

    #[test]
    fn queue_keeps_repeated_tracks_and_adjusts_current_after_removal() {
        let mut queue = Queue::new();
        queue.push(track("one"));
        queue.push(track("one"));
        queue.select(1).expect("second item exists");
        queue.remove(0).expect("first item exists");
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.current().expect("current item").id().as_str(), "one");
    }

    #[test]
    fn clear_upcoming_preserves_played_duplicates_and_never_reuses_ids() {
        let mut queue = queue();
        queue.push(track("two"));
        queue.select(1).unwrap();
        queue.set_repeat_mode(RepeatMode::All);
        let before = queue.items().to_vec();
        queue.clear_upcoming();
        assert_eq!(queue.items(), &before[..2]);
        assert_eq!(queue.current_entry().unwrap().id, before[1].id);
        assert_eq!(queue.repeat_mode(), RepeatMode::All);
        queue.push(track("two"));
        assert!(queue.items()[2].id.0 > before[3].id.0);
        queue.clear();
        queue.clear_upcoming();
        assert!(queue.is_empty());
        assert!(queue.current_entry().is_none());
    }

    #[test]
    fn shuffle_toggle_preserves_the_played_prefix_and_restores_remaining_occurrences() {
        let mut q = Queue::new();
        for id in ["a", "b", "c", "b", "d", "e"] {
            q.push(track(id));
        }
        q.select(1).unwrap();
        let order = q.items().to_vec();
        q.set_shuffled(true);
        assert_eq!(&q.items()[..2], &order[..2]);
        assert_ne!(q.items()[2].id, order[2].id);
        let played = q.items()[2].id;
        q.advance();
        q.insert(3, track("next")).unwrap();
        q.set_shuffled(false);
        assert_eq!(q.current_entry().unwrap().id, played);
        assert_eq!(q.items()[3].track.title(), "next");
        assert_eq!(
            q.items()[4..],
            order[2..]
                .iter()
                .filter(|e| e.id != played)
                .cloned()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn repeat_modes_have_deterministic_boundaries() {
        let mut queue = queue();
        queue.select(2).expect("last item exists");
        assert!(queue.advance().is_none());
        queue.set_repeat_mode(RepeatMode::All);
        assert_eq!(queue.advance().expect("wraps").id().as_str(), "one");
        queue.set_repeat_mode(RepeatMode::One);
        assert_eq!(queue.advance().expect("repeats").id().as_str(), "one");
        queue.set_repeat_mode(RepeatMode::Off);
        assert!(queue.retreat().is_none());
        queue.select(2).expect("last item exists");
        assert_eq!(queue.retreat().expect("moves back").id().as_str(), "two");
    }

    #[test]
    fn controller_rejects_invalid_transitions_and_accepts_normal_playback() {
        let mut controller = PlaybackController::new(queue());
        assert_eq!(
            controller.pause(),
            Err(PlaybackError::InvalidTransition {
                from: PlaybackState::Idle,
                command: "pause",
            })
        );
        let request = controller.start_loading().expect("current track exists");
        controller.finish_loading(&request).expect("load completes");
        controller.pause().expect("playing pauses");
        controller.resume().expect("paused resumes");
        controller.begin_seek().expect("playing seeks");
        controller.finish_seek().expect("seek completes");
        controller.end().expect("playing ends");
        assert_eq!(controller.state(), PlaybackState::Ended);
    }

    #[test]
    fn stale_load_cannot_replace_a_quickly_selected_track() {
        let mut controller = PlaybackController::new(queue());
        let old_request = controller.start_loading().expect("load starts");
        controller.select(1).expect("second track exists");
        let new_request = controller.start_loading().expect("new load starts");
        assert_eq!(
            controller.finish_loading(&old_request),
            Err(PlaybackError::StaleLoad {
                generation: old_request.generation()
            })
        );
        controller
            .finish_loading(&new_request)
            .expect("new request completes");
        assert_eq!(controller.state(), PlaybackState::Playing);
        assert_eq!(
            controller.queue().current().expect("current").id().as_str(),
            "two"
        );
    }

    #[test]
    fn empty_queue_cannot_start_loading() {
        let mut controller = PlaybackController::new(Queue::new());
        assert_eq!(controller.start_loading(), Err(PlaybackError::EmptyQueue));
    }
}
