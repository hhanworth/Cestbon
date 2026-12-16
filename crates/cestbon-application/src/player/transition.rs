//! 最多提前准备紧邻的一首。节拍估计只在切换前采样，设备回调不做分析或分配。
use super::*;

#[derive(Default)]
pub(super) struct Transition {
    target: Option<QueueEntryId>,
    online_opened_at: Option<tokio::time::Instant>,
    next: Option<AudioPlayer>,
    failed: bool,
    playing: bool,
    envelope: Vec<f32>,
    origin_us: u64,
    start_us: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct Beat {
    period: usize,
    phase: usize,
}

// 每 10 ms 提取一次全波能量；正向突变表示鼓点、人声起音等瞬态。
fn envelope(samples: &[f32], rate: u32, channels: u16) -> Vec<f32> {
    let size = (rate as usize / 100).max(1) * usize::from(channels);
    samples
        .chunks_exact(size)
        .map(|block| (block.iter().map(|x| x * x).sum::<f32>() / size as f32).sqrt())
        .collect()
}
fn beat(levels: &[f32]) -> Option<Beat> {
    if levels.len() < 200 {
        return None;
    }
    let onset: Vec<_> = levels.windows(2).map(|w| (w[1] - w[0]).max(0.)).collect();
    let power = onset.iter().map(|x| x * x).sum::<f32>();
    if power < 0.0001 {
        return None;
    }
    let score = |lag: usize| {
        onset
            .iter()
            .zip(&onset[lag..])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            / power
    };
    let (period, corr) = (30..=90)
        .map(|n| (n, score(n)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if corr < 0.28 {
        return None;
    }
    let phase = (0..period).max_by(|&a, &b| {
        let strength = |i: usize| onset.iter().skip(i).step_by(period).sum::<f32>();
        strength(a).total_cmp(&strength(b))
    })?;
    Some(Beat {
        period,
        phase: (phase + 1) % period,
    })
}

// 只对速度相近的片段做整拍叠加。以落点为锚，速度差越大，重叠拍数越少。
fn align(out: &[f32], incoming: &[f32], end: usize) -> Option<usize> {
    let a = beat(out)?;
    let b = beat(incoming)?;
    let delta = a.period.abs_diff(b.period);
    if delta * 100 > a.period * 8 {
        return None;
    }
    let beats = if delta <= 1 {
        6
    } else if delta <= 2 {
        4
    } else {
        2
    };
    let phase = (a.phase + a.period - b.phase % a.period) % a.period;
    let latest = end.checked_sub(beats * a.period)?;
    Some(latest.checked_sub(phase)? / a.period * a.period + phase)
}

impl Player {
    pub(super) fn cancel_transition(&mut self) {
        if let Some(task) = self.standby.take() {
            task.abort();
        }
        if self.transition.playing
            && let Some(audio) = &self.audio
        {
            audio.clear_fade();
        }
        self.transition = Transition::default();
    }
    pub(super) fn transition_target(&self) -> Option<QueueEntryId> {
        let q = self.playback.queue();
        let current = q.current_index()?;
        let next = q.adjacent(current, true)?;
        (next != current).then(|| q.items()[next].id)
    }
    pub(super) fn check_transition(&mut self) {
        if self.transition.target.is_some() && self.transition.target != self.transition_target() {
            self.cancel_transition();
        }
    }
    // 慢请求立即放宽提前量，网络恢复时逐步缩短。给片头分析和交接各留出余量。
    pub(super) fn observe_open_time(&mut self, elapsed: Duration) {
        let measured = elapsed.as_micros().min(45_000_000) as u64;
        let desired = (measured * 2 + 12_000_000).clamp(15_000_000, 45_000_000);
        self.online_lead_us = desired.max((self.online_lead_us * 2 + desired) / 3);
    }
    pub fn standby_loaded(&mut self, result: Result<Load, tokio::task::JoinError>) {
        self.standby = None;
        match result {
            Ok(Ok(audio)) => {
                if let Some(started) = self.transition.online_opened_at.take() {
                    self.observe_open_time(started.elapsed());
                }
                self.transition.next = Some(audio);
            }
            _ => self.transition.failed = true,
        }
    }
    pub(super) fn transition_tick(&mut self, position: u64) {
        if self
            .transition
            .next
            .as_ref()
            .is_some_and(|next| next.take_error().is_some())
        {
            self.cancel_transition();
            self.transition.failed = true;
        }
        let Some(audio) = &self.audio else { return };
        let Some(end) = audio.duration_us().or_else(|| {
            self.snapshot
                .current_track_duration_us
                .map(|n| n.max(0) as u64)
        }) else {
            return;
        };
        if self.loading.is_some()
            || audio.is_live()
            || self.transition.failed
            || self.transition.playing
            || end.saturating_sub(position) > self.online_lead_us
            || position < 300_000
        {
            return;
        }
        if self.transition.target.is_none() {
            let Some(id) = self.transition_target() else {
                return;
            };
            let q = self.playback.queue();
            let track = &q.items()[q.index_of(id).unwrap()].track;
            if track.id().as_str().starts_with("apple-music:")
                && !q
                    .current()
                    .is_some_and(|t| t.id().as_str().starts_with("apple-music:"))
            {
                return;
            }
            let online = !track.id().as_str().starts_with("local:");
            if !online
                && end.saturating_sub(position)
                    > if self.snapshot.auto_mix {
                        11_000_000
                    } else {
                        2_000_000
                    }
            {
                return;
            }
            let track = track.clone();
            self.transition.online_opened_at = online.then(tokio::time::Instant::now);
            self.prepare_generation = self.prepare_generation.wrapping_add(1);
            let request = PlaybackRequest {
                preload: true,
                entry: id,
                track,
                generation: self.prepare_generation,
                position_us: 0,
                quality: self.snapshot.streaming_quality,
            };
            self.transition.target = Some(id);
            self.standby = Some(tokio::spawn(sources::prepare(
                request,
                self.provider.clone(),
                self.open_slot.clone(),
                self.snapshot.output.preferred.clone(),
                None,
                self.snapshot.auto_mix,
            )));
        }
        if !self.snapshot.auto_mix || end.saturating_sub(position) > 10_000_000 {
            return;
        }
        let format = audio.output_format();
        if self.transition.start_us.is_none() {
            if self.transition.envelope.is_empty() {
                self.transition.origin_us = position;
            }
            let elapsed = (position.saturating_sub(self.transition.origin_us) / 10_000) as usize;
            let levels = &mut self.transition.envelope;
            let samples = audio.analysis_window(format.sample_rate as usize / 8);
            let window = envelope(&samples, format.sample_rate, format.channels);
            levels.truncate(elapsed);
            if elapsed > levels.len() + 4 {
                levels.clear();
                self.transition.origin_us = position;
            }
            levels.extend(window);
            if levels.len() < 300 {
                return;
            }
        }
        let Some(next) = self.transition.next.as_ref() else {
            return;
        };
        if next.output_format() != format
            || next.is_live()
            || [audio, next]
                .iter()
                .any(|a| a.source_format().is_some_and(|f| f.sample_rate > 48000))
        {
            return;
        }
        let q = self.playback.queue();
        let current = q.current().unwrap();
        let target = &q.items()[q.index_of(self.transition.target.unwrap()).unwrap()].track;
        if !q.shuffled()
            && current.album().is_some()
            && current.album() == target.album()
            && current.artist() == target.artist()
        {
            return;
        }
        if self.transition.start_us.is_none() {
            if next.buffered_frames() < format.sample_rate as usize * 3
                && end.saturating_sub(position) > 2_000_000
            {
                return;
            }
            let intro = next.analysis_window(format.sample_rate as usize * 4);
            let incoming = envelope(&intro, format.sample_rate, format.channels);
            let origin = self.transition.origin_us;
            let end_tick = (end.saturating_sub(origin) / 10_000) as usize;
            let start = align(&self.transition.envelope, &incoming, end_tick)
                .map(|n| origin + n as u64 * 10_000);
            // 节拍不适配时只衔接明显的静音段，避免强行叠加两段人声。
            let silence = incoming.iter().take_while(|v| **v < 0.003).count().min(160);
            self.transition.start_us = Some(
                start
                    .or_else(|| {
                        (silence >= 15).then(|| end.saturating_sub(silence as u64 * 10_000))
                    })
                    .unwrap_or(end),
            );
        }
        let start = self.transition.start_us.unwrap();
        if position + 100_000 < start || start >= end || end.saturating_sub(position) < 100_000 {
            return;
        }
        let overlap = end.saturating_sub(start.max(position));
        if let Some(us) = next.duration_us()
            && us <= overlap
        {
            return;
        }
        let delay = start.saturating_sub(position);
        let _ = next.set_volume(self.snapshot.volume as f32);
        next.fade_in(delay, overlap);
        if next.play().is_ok() {
            audio.fade_out(delay, overlap);
            self.transition.playing = true;
        } else {
            self.cancel_transition();
            self.transition.failed = true;
        }
    }
    pub(super) fn transition_pause(&self, paused: bool) {
        if self.transition.playing
            && let Some(next) = &self.transition.next
        {
            let _ = if paused { next.pause() } else { next.play() };
        }
    }
    pub(super) fn transition_volume(&self, gain: f32) {
        if let Some(next) = &self.transition.next {
            let _ = next.set_volume(gain);
        }
    }
    // 手动下一首和自然曲终均可接管已准备的流；尚未完成时继续等待同一个任务。
    pub(super) fn take_standby(&mut self, id: QueueEntryId) -> bool {
        if self.transition.target != Some(id) || self.transition.failed {
            return false;
        }
        let Some(index) = self.playback.queue().index_of(id) else {
            return false;
        };
        let mut pending = self.standby.take();
        let mut state = std::mem::take(&mut self.transition);
        if pending.is_none() && state.next.is_none() {
            return false;
        }
        self.stop();
        self.start_paused = false;
        self.record_start = true;
        self.active_quality = self.snapshot.streaming_quality;
        let _ = self.playback.select(index);
        let Ok(request) = self.playback.start_loading() else {
            return false;
        };
        if let Some(task) = pending.take() {
            self.online_opened_at = state.online_opened_at;
            self.load = Some(task);
            self.loading = Some(Loading::Preloaded(request));
            return true;
        }
        let next = state.next.take().unwrap();
        next.clear_fade();
        let result = next
            .set_volume(self.snapshot.volume as f32)
            .and_then(|_| if state.playing { Ok(()) } else { next.play() });
        if let Err(e) = result {
            self.fail(e);
        } else {
            self.accept_audio(request, next);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preparation_lead_expands_for_slow_network_and_recovers_gradually() {
        let mut p = Player::new(ApplicationSnapshot::default());
        p.observe_open_time(Duration::from_secs(9));
        assert_eq!(p.online_lead_us, 30_000_000);
        p.observe_open_time(Duration::from_secs(26));
        assert_eq!(p.online_lead_us, 45_000_000);
        p.observe_open_time(Duration::from_millis(450));
        assert_eq!(p.online_lead_us, 35_000_000);
        for _ in 0..60 {
            p.observe_open_time(Duration::from_millis(300));
        }
        assert_eq!(p.online_lead_us, 15_000_000);
    }
    #[test]
    fn matching_tempo_aligns_the_first_downbeat_and_rejects_incompatible_tracks() {
        let pulses = |period: usize, phase: usize| {
            (0..400)
                .map(|i| if i % period == phase { 1. } else { 0. })
                .collect::<Vec<_>>()
        };
        let out = pulses(50, 12);
        let incoming = pulses(50, 27);
        let start = align(&out, &incoming, 1000).unwrap();
        assert_eq!((start + 27) % 50, 12);
        assert!((300..350).contains(&(1000 - start)));
        assert!(align(&out, &pulses(39, 4), 1000).is_none());
        assert!(align(&out, &[0.; 400], 1000).is_none());
    }
}
