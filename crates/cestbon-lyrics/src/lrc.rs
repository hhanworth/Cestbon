use crate::{Lyrics, TimedLyricLine, TimedWord};
use std::{fmt, time::Duration};

/// An unusable line-timed document. Diagnostics do not include lyric contents.
#[derive(Debug, Eq, PartialEq)]
pub enum LrcError {
    /// No lyric line had a timestamp.
    NoTimedLines,
    /// A numeric timestamp or offset was invalid on this one-based line.
    InvalidTag(usize),
}
impl fmt::Display for LrcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTimedLines => f.write_str("未找到带时间戳的歌词"),
            Self::InvalidTag(n) => write!(f, "第 {n} 行时间标签无效"),
        }
    }
}
impl std::error::Error for LrcError {}

/// Parses UTF-8 LRC line timestamps, repeated tags and the global millisecond
/// offset. A positive offset displays lines earlier. Descriptive tags are ignored.
pub fn parse_lrc(source: &str) -> Result<Lyrics, LrcError> {
    let mut lines = Vec::new();
    let mut offset = 0i64;
    for (i, line) in source.trim_start_matches('\u{feff}').lines().enumerate() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some(tag) = rest.strip_prefix('[') {
            if !tag.starts_with(|c: char| c.is_ascii_digit()) && !times.is_empty() {
                break;
            }
            let Some((tag, after)) = tag.split_once(']') else {
                if tag.starts_with(|c: char| c.is_ascii_digit()) {
                    return Err(LrcError::InvalidTag(i + 1));
                }
                break;
            };
            if tag.starts_with(|c: char| c.is_ascii_digit()) {
                times.push(timestamp(tag).ok_or(LrcError::InvalidTag(i + 1))?);
            } else if let Some(value) = tag.strip_prefix("offset:") {
                offset = value
                    .trim()
                    .parse()
                    .map_err(|_| LrcError::InvalidTag(i + 1))?;
            }
            rest = after.trim_start();
        }
        if !times.is_empty() {
            lines.push((i + 1, times, rest));
        }
    }
    if lines.is_empty() {
        return Err(LrcError::NoTimedLines);
    }
    let shift = |ms: u64| Duration::from_millis(ms.saturating_add_signed(offset.saturating_neg()));
    let mut parsed = Vec::new();
    for (row, times, rest) in lines {
        let (text, marks) = word_marks(rest, row)?;
        for &ms in &times {
            let at = |word: u64| {
                shift(if ms >= times[0] {
                    word.saturating_add(ms - times[0])
                } else {
                    word.saturating_sub(times[0] - ms)
                })
            };
            let words = marks
                .iter()
                .enumerate()
                .map(|(i, &(word, pos))| TimedWord {
                    start: at(word),
                    end: marks.get(i + 1).map(|m| at(m.0)),
                    range: pos..marks.get(i + 1).map_or(text.len(), |m| m.1),
                })
                .collect();
            let end = marks.last().and_then(|&(time, pos)| {
                (pos == text.len() && at(time) >= shift(ms)).then(|| at(time))
            });
            parsed.push(TimedLyricLine::from_parts(
                shift(ms),
                end,
                text.clone(),
                words,
                vec![],
            ));
        }
    }
    Ok(Lyrics::from_timed_lines(parsed))
}
/// Angle-bracket clocks mark the start of the following text. Preserve literal
/// angle brackets elsewhere in the line (including escaped artist notation).
fn word_marks(mut rest: &str, row: usize) -> Result<(String, Vec<(u64, usize)>), LrcError> {
    let mut text = String::new();
    let mut marks = Vec::new();
    while let Some((prefix, tail)) = rest.split_once('<') {
        text.push_str(prefix);
        if let Some((tag, following)) = tail.split_once('>')
            && tag
                .split_once(':')
                .is_some_and(|(m, _)| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()))
        {
            let time = timestamp(tag).ok_or(LrcError::InvalidTag(row))?;
            if marks.last().is_some_and(|&(prev, _)| prev > time) {
                return Err(LrcError::InvalidTag(row));
            }
            marks.push((time, text.len()));
            rest = following;
        } else {
            text.push('<');
            rest = tail;
        }
    }
    text.push_str(rest);
    Ok((text, marks))
}
fn timestamp(tag: &str) -> Option<u64> {
    let (minutes, sec) = tag.split_once(':')?;
    let (sec, frac) = sec.split_once('.').unwrap_or((sec, ""));
    if sec.len() != 2
        || !sec.bytes().chain(frac.bytes()).all(|c| c.is_ascii_digit())
        || frac.len() > 3
    {
        return None;
    }
    let sec: u64 = sec.parse().ok()?;
    if sec >= 60 {
        return None;
    }
    let ms = if frac.is_empty() {
        0
    } else {
        frac.parse::<u64>().ok()? * 10_u64.pow(3 - frac.len() as u32)
    };
    minutes
        .parse::<u64>()
        .ok()?
        .checked_mul(60_000)?
        .checked_add(sec * 1000 + ms)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offsets_repeated_tags_and_literal_brackets() {
        let lyrics =
            parse_lrc("\u{feff}[ar:artist]\r\n[00:01.20][01:02.345][chorus] line\r\n[offset:200]")
                .unwrap();
        let timed = lyrics.as_timed().unwrap();
        assert_eq!(timed.lines().len(), 2);
        assert_eq!(timed.lines()[0].start(), Duration::from_secs(1));
        assert_eq!(timed.lines()[1].start(), Duration::from_millis(62145));
        assert_eq!(timed.lines()[1].text(), "[chorus] line");
    }
    #[test]
    fn rejects_bad_clocks_and_tag_only_files() {
        assert_eq!(parse_lrc("[00:77]bad"), Err(LrcError::InvalidTag(1)));
        assert_eq!(parse_lrc("[ar:artist]"), Err(LrcError::NoTimedLines));
    }
}

#[cfg(test)]
#[test]
fn enhanced_lrc_uses_explicit_word_clocks_for_repeated_lines_and_offsets() {
    let d = parse_lrc("[00:02][00:12]<00:02.00>日<00:02.40>日<00:03>\n[offset:100]").unwrap();
    let line = &d.as_timed().unwrap().lines()[1];
    assert_eq!(line.text(), "日日");
    let w = line.current_word_at(Duration::from_millis(12300)).unwrap();
    assert_eq!(w.range, 3..6);
    assert!(line.current_word_at(Duration::from_millis(12900)).is_none());
}
