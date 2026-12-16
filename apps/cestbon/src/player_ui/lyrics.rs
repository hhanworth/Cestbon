use super::model;
use crate::{AppWindow, LyricCue, LyricRun, LyricTiming};
use cestbon_application::ApplicationSnapshot;
use cestbon_lyrics::{TimedLyricLine, TimedLyrics};
use slint::{ComponentHandle, Model, SharedString};
use std::{sync::Arc, time::Duration};

fn ms(time: Duration) -> f32 {
    time.as_secs_f32() * 1000.
}

// 时间顺序与显示顺序可能不同。按原文的字节区间排版，标点和空格不另造时间戳。
fn runs(line: &TimedLyricLine, next: Option<Duration>) -> Vec<LyricRun> {
    let text = line.text();
    let words = line.words();
    let mut spans: Vec<_> = words.iter().enumerate().collect();
    spans.sort_by_key(|(_, w)| w.range.start);
    let mut result = Vec::new();
    let mut offset = 0;
    for (index, word) in spans {
        let start = ms(word.start);
        let end = word
            .end
            .or_else(|| words.get(index + 1).map(|w| w.start))
            .or(line.end())
            .or(next)
            .map(ms)
            .unwrap_or(start);
        if word.range.start > offset {
            result.push(LyricRun {
                text: text[offset..word.range.start].into(),
                start_ms: start,
                end_ms: start,
            });
        }
        result.push(LyricRun {
            text: text[word.range.clone()].into(),
            start_ms: start,
            end_ms: end,
        });
        offset = word.range.end;
    }
    if !words.is_empty() && offset < text.len() {
        let start = result.last().unwrap().end_ms;
        result.push(LyricRun {
            text: text[offset..].into(),
            start_ms: start,
            end_ms: start,
        });
    }
    result
}

fn cues(lyrics: &TimedLyrics) -> Vec<LyricCue> {
    let mut previous_end = Some(Duration::ZERO);
    lyrics
        .lines()
        .iter()
        .enumerate()
        .map(|(i, line)| {
            // 只有前奏、显式结束时间或 LRC 空行能确定间奏长度。
            let gap = previous_end.map_or(Duration::ZERO, |end| line.start().saturating_sub(end));
            previous_end = if line.text().is_empty() {
                Some(line.start())
            } else {
                line.end()
            };
            LyricCue {
                start_ms: ms(line.start()),
                gap_ms: if gap >= Duration::from_secs(5) && !line.text().is_empty() {
                    ms(gap)
                } else {
                    0.
                },
                runs: model(runs(line, lyrics.line(i + 1).map(TimedLyricLine::start))),
            }
        })
        .collect()
}

pub(super) fn publish(ui: &AppWindow, s: &ApplicationSnapshot, prev: &ApplicationSnapshot) {
    let timing = ui.global::<LyricTiming>();
    let doc = s.lyrics.as_deref().filter(|_| s.preparing.is_none());
    let timed = doc.and_then(|d| d.as_timed());
    let doc_changed = s.preparing.is_some() != prev.preparing.is_some()
        || match (&s.lyrics, &prev.lyrics) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
    if doc_changed {
        let mut rows = Vec::new();
        let mut translations = Vec::new();
        if let Some(lyrics) = timed {
            for line in lyrics.lines() {
                rows.push(SharedString::from(line.text()));
                translations.push(
                    line.translations()
                        .iter()
                        .map(|tr| tr.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ")
                        .into(),
                );
            }
        } else if let Some(plain) = doc.and_then(|d| d.as_plain_text()) {
            rows.extend(plain.lines().iter().map(|l| l.as_str().into()));
        }
        timing.set_cues(model(timed.map(cues).unwrap_or_default()));
        timing.set_credits(
            doc.and_then(|d| d.metadata().attribution())
                .unwrap_or_default()
                .into(),
        );
        ui.set_lyric_translations(model(translations));
        ui.set_lyric_rows(model(rows));
    }

    let position = Duration::from_micros(s.playback_position_us.max(0) as u64);
    let visible_line = |i: usize| {
        let line = timed?.line(i)?;
        (!line.text().is_empty()).then_some((i, line))
    };
    let mut focus = s.lyric_line.and_then(visible_line);
    let mut gap = -1;
    if let Some(t) = timed
        && focus.is_none()
    {
        let i = t.lines().partition_point(|l| l.start() <= position);
        if let Some(cue) = timing.get_cues().row_data(i) {
            if cue.gap_ms > 0. && ms(position) >= cue.start_ms - cue.gap_ms {
                gap = i as i32;
            } else if cue.gap_ms == 0. {
                // 普通换气间隙维持上一句的完成态，不在两句之间闪回模糊态。
                focus = i.checked_sub(1).and_then(visible_line);
            }
        }
    }
    timing.set_gap_index(gap);
    let step = s.playback_position_us - prev.playback_position_us;
    timing.set_continuous(
        s.playback == cestbon_domain::PlaybackState::Playing
            && !doc_changed
            && (1..=250_000).contains(&step),
    );
    timing.set_position_ms(ms(position));
    ui.set_lyric_line(focus.map_or(-1, |(i, _)| i as i32));
    ui.set_can_choose_lyrics(
        s.current
            .as_ref()
            .is_some_and(|entry| entry.track.id().as_str().starts_with("local:")),
    );
    ui.set_lyrics_override(s.lyrics_override);
    ui.set_lyric_status(if s.preparing.is_some() {
        "正在准备歌曲…".into()
    } else if let Some(e) = &s.lyrics_error {
        format!("歌词读取失败：{e}").into()
    } else if focus.is_some_and(|(_, line)| !line.words().is_empty()) {
        "逐词歌词".into()
    } else if timed.is_some() {
        "同步歌词".into()
    } else if doc.is_some() {
        "纯文本歌词".into()
    } else {
        "未找到歌词".into()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_lyrics::{parse_lrc, parse_ttml};

    #[test]
    fn lyric_runs_use_source_ranges_even_when_text_repeats_or_timing_is_out_of_order() {
        let lyrics = parse_ttml(r#"<tt><body><p begin="1s" end="4s">（<span begin="3s" end="4s">回</span> &amp; <span begin="1s" end="2s">回</span>）</p></body></tt>"#).unwrap();
        let line = lyrics.as_timed().unwrap().line(0).unwrap();
        let segments = runs(line, None);
        assert_eq!(
            segments.iter().map(|w| w.text.as_str()).collect::<String>(),
            line.text()
        );
        assert_eq!((segments[1].start_ms, segments[1].end_ms), (3000., 4000.));
        assert_eq!((segments[3].start_ms, segments[3].end_ms), (1000., 2000.));
    }

    #[test]
    fn lyric_countdown_only_uses_known_silent_intervals_and_preserves_seek_indices() {
        let lyrics = parse_lrc("[00:12.00]第一句\n[00:21.00]第二句\n[00:24.00]\n[00:36.00]<00:36.00>夜<00:37.00>色\n[00:39.00]末句").unwrap();
        let rows = cues(lyrics.as_timed().unwrap());
        assert_eq!(
            rows.iter().map(|row| row.gap_ms).collect::<Vec<_>>(),
            [12000., 0., 0., 12000., 0.]
        );
        assert_eq!(rows[3].runs.row_data(1).unwrap().end_ms, 39000.);
        let lyrics = parse_ttml(r#"<tt><body><p begin="0s" end="3s">起</p><p begin="4s" end="6s">承</p><p begin="14s">转</p></body></tt>"#).unwrap();
        let rows = cues(lyrics.as_timed().unwrap());
        assert_eq!(rows[1].gap_ms, 0.);
        assert_eq!(rows[2].gap_ms, 8000.);
    }

    #[test]
    fn lyric_focus_holds_across_short_pauses_but_yields_to_the_interlude() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let lyrics = parse_ttml(
            r#"<tt><body><p begin="1s" end="3s">起</p><p begin="4s" end="6s">承</p>
                <p begin="14s" end="17s">转</p></body></tt>"#,
        )
        .unwrap();
        let mut prev = ApplicationSnapshot::default();
        let mut snapshot = ApplicationSnapshot {
            lyrics: Some(Arc::new(lyrics)),
            ..Default::default()
        };
        for (second, focus, gap) in [
            (0, -1, -1),
            (3, 0, -1),
            (9, -1, 2),
            (18, -1, -1),
            (3, 0, -1),
        ] {
            snapshot.playback_position_us = second * 1_000_000;
            publish(&ui, &snapshot, &prev);
            assert_eq!(ui.get_lyric_line(), focus);
            assert_eq!(ui.global::<LyricTiming>().get_gap_index(), gap);
            prev = snapshot.clone();
        }
    }
}
