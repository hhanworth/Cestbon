#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Provider-independent lyrics data and playback-position synchronization.
//!
//! The crate contains no I/O, provider, UI, or audio code. A caller supplies the
//! current playback position whenever it needs a synchronization result. This
//! makes the same query work after seeking, pausing, buffering, or changing
//! tracks without maintaining a second clock in the lyrics layer.

mod lrc;
mod ttml;
pub use lrc::{LrcError, parse_lrc};
pub use ttml::{TtmlError, parse_ttml};

use std::fmt;
use std::time::Duration;

/// A normalized lyrics document.
///
/// A document is either plain text or a set of timed lines. Constructors
/// normalize line endings and line text. Timed lines are stably sorted by their
/// start time, so lines with the same timestamp retain their input order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lyrics {
    content: LyricsContent,
    metadata: LyricsMetadata,
}

/// Alias for [`Lyrics`] when a caller wants to emphasize the document boundary.
//
// The alias keeps the short domain name available while matching the terminology
// used by the architecture documentation.
pub type LyricsDocument = Lyrics;

#[derive(Clone, Debug, Eq, PartialEq)]
enum LyricsContent {
    PlainText(PlainTextLyrics),
    Timed(TimedLyrics),
}

/// Identifies which kind of content a lyrics document contains.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LyricsFormat {
    /// Text without per-line playback timestamps.
    PlainText,
    /// Lines with a start timestamp and an optional end timestamp.
    TimedLines,
}

/// Optional descriptive information carried with a lyrics document.
///
/// The fields are deliberately provider-neutral. A provider adapter can attach
/// its source name, language, and required attribution without making the
/// synchronization engine depend on that provider.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LyricsMetadata {
    language: Option<String>,
    source: Option<String>,
    attribution: Option<String>,
}

impl LyricsMetadata {
    /// Creates metadata with all optional fields unset.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a language label, clearing it when the supplied value is blank.
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = normalize_optional_metadata(language.into());
        self
    }

    /// Adds a source label, clearing it when the supplied value is blank.
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = normalize_optional_metadata(source.into());
        self
    }

    /// Adds attribution text, clearing it when the supplied value is blank.
    pub fn with_attribution(mut self, attribution: impl Into<String>) -> Self {
        self.attribution = normalize_optional_metadata(attribution.into());
        self
    }

    /// Returns the optional language label.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Returns the optional source label.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// Returns the optional attribution text.
    pub fn attribution(&self) -> Option<&str> {
        self.attribution.as_deref()
    }
}

/// Plain-text lyrics after line-ending and whitespace normalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainTextLyrics {
    text: String,
    lines: Vec<String>,
}

impl PlainTextLyrics {
    /// Creates plain-text lyrics.
    ///
    /// Normalization converts CRLF and CR line endings to LF, removes a leading
    /// UTF-8 byte-order mark, trims each line, and removes empty lines at the
    /// beginning and end. Empty lines between non-empty lines are retained.
    pub fn new(text: impl Into<String>) -> Self {
        let text = normalize_plain_text(&text.into());
        let lines = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').map(str::to_owned).collect()
        };

        Self { text, lines }
    }

    /// Reapplies plain-text normalization and returns the normalized value.
    pub fn normalize(self) -> Self {
        Self::new(self.text)
    }

    /// Returns the complete normalized text, joined with LF line endings.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Returns the normalized text as a string slice.
    pub fn text(&self) -> &str {
        self.as_str()
    }

    /// Returns the normalized lines in display order.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Returns one normalized line by zero-based index.
    pub fn line(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    /// Returns whether the document has no non-whitespace text.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Returns the number of normalized lines.
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
}

/// A source-timed word or syllable. The byte range refers to the line's display
/// text (not the XML or LRC source), so repeated words are not ambiguous.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimedWord {
    /// Inclusive source timestamp.
    pub start: Duration,
    /// Exclusive end, when the source supplies one.
    pub end: Option<Duration>,
    /// UTF-8 byte range within `TimedLyricLine::text()`.
    pub range: std::ops::Range<usize>,
}

/// A translation explicitly associated with this line in the lyrics source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Translation {
    /// Optional language tag supplied by the source.
    pub language: Option<String>,
    /// Display text, distinct from the original timed words.
    pub text: String,
}

/// One line in a timed lyrics document.
///
/// The active interval starts inclusively at [`Self::start`] and, when an end
/// timestamp is present, ends exclusively at [`Self::end`]. A line without an
/// end timestamp remains eligible until the next line starts; the final such
/// line remains eligible after its start time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimedLyricLine {
    start: Duration,
    end: Option<Duration>,
    text: String,
    words: Vec<TimedWord>,
    translations: Vec<Translation>,
}

impl TimedLyricLine {
    /// Creates an open-ended timed line.
    ///
    /// The line text is normalized by trimming its leading and trailing
    /// whitespace. An empty text value is allowed because a timestamp can mark
    /// an intentional pause or section boundary.
    pub fn new(start: Duration, text: impl Into<String>) -> Self {
        Self {
            start,
            end: None,
            words: Vec::new(),
            translations: Vec::new(),
            text: normalize_line_text(&text.into()),
        }
    }

    /// Creates a line with an explicit end timestamp.
    ///
    /// The end timestamp may equal the start timestamp, in which case the line
    /// has an empty active interval. An end before the start is rejected.
    pub fn between(
        start: Duration,
        end: Duration,
        text: impl Into<String>,
    ) -> Result<Self, LyricsError> {
        Self::new(start, text).with_end(end)
    }

    /// Adds an explicit end timestamp to this line.
    pub fn with_end(mut self, end: Duration) -> Result<Self, LyricsError> {
        if end < self.start {
            return Err(LyricsError::EndBeforeStart {
                start: self.start,
                end,
            });
        }
        self.end = Some(end);
        Ok(self)
    }

    /// Reapplies line-text normalization and returns the normalized line.
    pub fn normalize(self) -> Self {
        // All constructors normalize text before storing byte ranges.
        self
    }

    pub(crate) fn from_parts(
        start: Duration,
        end: Option<Duration>,
        text: String,
        mut words: Vec<TimedWord>,
        translations: Vec<Translation>,
    ) -> Self {
        let leading = text.len() - text.trim_start().len();
        let display = text.trim();
        words.retain_mut(|word| {
            let a = word.range.start.saturating_sub(leading).min(display.len());
            let b = word.range.end.saturating_sub(leading).min(display.len());
            if a >= b {
                return false;
            }
            let fragment = &display[a..b];
            let clean = fragment.trim();
            if clean.is_empty() {
                return false;
            }
            let begin = a + (fragment.len() - fragment.trim_start().len());
            word.range = begin..begin + clean.len();
            true
        });
        words.sort_by_key(|word| word.start);
        Self {
            start,
            end,
            text: display.to_owned(),
            words,
            translations,
        }
    }
    /// Real timed spans in playback order; an empty slice means line timing only.
    pub fn words(&self) -> &[TimedWord] {
        &self.words
    }
    /// Returns a source-backed highlight, or None during gaps or outside the line.
    pub fn current_word_at(&self, position: Duration) -> Option<&TimedWord> {
        if position < self.start || self.end.is_some_and(|end| position >= end) {
            return None;
        }
        let i = self.words.partition_point(|word| word.start <= position);
        self.words[..i]
            .iter()
            .rev()
            .find(|word| word.end.is_none_or(|end| position < end))
    }
    /// Returns translations in source order, without guessing an association.
    pub fn translations(&self) -> &[Translation] {
        &self.translations
    }

    /// Returns the inclusive start timestamp.
    pub fn start(&self) -> Duration {
        self.start
    }

    /// Returns the optional exclusive end timestamp.
    pub fn end(&self) -> Option<Duration> {
        self.end
    }

    /// Returns the normalized display text.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// Timed lyrics with lines sorted by their start timestamp.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimedLyrics {
    lines: Vec<TimedLyricLine>,
}

impl TimedLyrics {
    /// Creates timed lyrics and stably sorts lines by start timestamp.
    ///
    /// Equal timestamps preserve the order supplied by the caller. When a
    /// position falls on an equal-timestamp group, the last line in that group
    /// is the current line.
    pub fn new<I>(lines: I) -> Self
    where
        I: IntoIterator<Item = TimedLyricLine>,
    {
        let mut lines: Vec<_> = lines.into_iter().map(TimedLyricLine::normalize).collect();
        lines.sort_by_key(|line| line.start);
        Self { lines }
    }

    /// Reapplies line normalization and timestamp sorting.
    pub fn normalize(self) -> Self {
        Self::new(self.lines)
    }

    /// Returns the normalized lines in synchronization order.
    pub fn lines(&self) -> &[TimedLyricLine] {
        &self.lines
    }

    /// Returns one normalized line by zero-based index.
    pub fn line(&self, index: usize) -> Option<&TimedLyricLine> {
        self.lines.get(index)
    }

    /// Returns whether there are no timed lines.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Returns the number of timed lines.
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Calculates the current line index at a playback position.
    ///
    /// The position is supplied by the caller and is not stored. This makes the
    /// calculation deterministic after seek, pause, buffering, or track
    /// changes. A position before the first start timestamp returns `None`.
    /// Lines with an explicit end are inactive at or after that end timestamp.
    pub fn current_line_index_at(&self, position: Duration) -> Option<usize> {
        let upper_bound = self.lines.partition_point(|line| line.start <= position);
        let last_started = upper_bound.checked_sub(1)?;
        let line = self.lines.get(last_started)?;

        if line.end.is_some_and(|end| position >= end) {
            None
        } else {
            Some(last_started)
        }
    }

    /// Calculates the current line at a playback position.
    pub fn current_line_at(&self, position: Duration) -> Option<&TimedLyricLine> {
        self.current_line_index_at(position)
            .and_then(|index| self.lines.get(index))
    }

    /// Calculates the current line text at a playback position.
    pub fn current_line_text_at(&self, position: Duration) -> Option<&str> {
        self.current_line_at(position).map(TimedLyricLine::text)
    }
}

/// Error returned when a timed-line invariant is violated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LyricsError {
    /// The supplied end timestamp precedes the line's start timestamp.
    EndBeforeStart {
        /// The line's start timestamp.
        start: Duration,
        /// The invalid end timestamp.
        end: Duration,
    },
}

impl fmt::Display for LyricsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EndBeforeStart { start, end } => write!(
                formatter,
                "lyrics line end timestamp {:?} precedes start timestamp {:?}",
                end, start
            ),
        }
    }
}

impl std::error::Error for LyricsError {}

impl Lyrics {
    /// Creates an empty plain-text lyrics document.
    pub fn empty() -> Self {
        Self::from_plain_text("")
    }

    /// Creates a normalized plain-text lyrics document.
    pub fn from_plain_text(text: impl Into<String>) -> Self {
        Self {
            content: LyricsContent::PlainText(PlainTextLyrics::new(text)),
            metadata: LyricsMetadata::default(),
        }
    }

    /// Creates a normalized timed lyrics document.
    pub fn from_timed_lines<I>(lines: I) -> Self
    where
        I: IntoIterator<Item = TimedLyricLine>,
    {
        Self {
            content: LyricsContent::Timed(TimedLyrics::new(lines)),
            metadata: LyricsMetadata::default(),
        }
    }

    /// Creates a normalized plain-text lyrics document.
    pub fn plain_text(text: impl Into<String>) -> Self {
        Self::from_plain_text(text)
    }

    /// Creates a normalized timed lyrics document.
    pub fn timed<I>(lines: I) -> Self
    where
        I: IntoIterator<Item = TimedLyricLine>,
    {
        Self::from_timed_lines(lines)
    }

    /// Reapplies content normalization and returns the normalized document.
    pub fn normalize(self) -> Self {
        let metadata = self.metadata;
        let content = match self.content {
            LyricsContent::PlainText(lyrics) => LyricsContent::PlainText(lyrics.normalize()),
            LyricsContent::Timed(lyrics) => LyricsContent::Timed(lyrics.normalize()),
        };
        Self { content, metadata }
    }

    /// Attaches optional source, language, or attribution metadata.
    pub fn with_metadata(mut self, metadata: LyricsMetadata) -> Self {
        self.metadata = metadata;
        self
    }

    /// Returns the content format.
    pub fn format(&self) -> LyricsFormat {
        match self.content {
            LyricsContent::PlainText(_) => LyricsFormat::PlainText,
            LyricsContent::Timed(_) => LyricsFormat::TimedLines,
        }
    }

    /// Returns the document metadata.
    pub fn metadata(&self) -> &LyricsMetadata {
        &self.metadata
    }

    /// Returns the plain-text content when this is a plain-text document.
    pub fn as_plain_text(&self) -> Option<&PlainTextLyrics> {
        match &self.content {
            LyricsContent::PlainText(lyrics) => Some(lyrics),
            LyricsContent::Timed(_) => None,
        }
    }

    /// Returns the timed content when this is a timed document.
    pub fn as_timed(&self) -> Option<&TimedLyrics> {
        match &self.content {
            LyricsContent::PlainText(_) => None,
            LyricsContent::Timed(lyrics) => Some(lyrics),
        }
    }

    /// Returns whether this document contains no lyric content.
    pub fn is_empty(&self) -> bool {
        match &self.content {
            LyricsContent::PlainText(lyrics) => lyrics.is_empty(),
            LyricsContent::Timed(lyrics) => lyrics.is_empty(),
        }
    }

    /// Returns the current timed line index at a playback position.
    ///
    /// Plain-text documents have no synchronized current line and always return
    /// `None`.
    pub fn current_line_index_at(&self, position: Duration) -> Option<usize> {
        self.as_timed()
            .and_then(|lyrics| lyrics.current_line_index_at(position))
    }

    /// Returns the current timed line at a playback position.
    ///
    /// Plain-text documents have no synchronized current line and always return
    /// `None`.
    pub fn current_line_at(&self, position: Duration) -> Option<&TimedLyricLine> {
        self.as_timed()
            .and_then(|lyrics| lyrics.current_line_at(position))
    }

    /// Returns the current timed line text at a playback position.
    ///
    /// Plain-text documents have no synchronized current line and always return
    /// `None`.
    pub fn current_line_text_at(&self, position: Duration) -> Option<&str> {
        self.current_line_at(position).map(TimedLyricLine::text)
    }
}

fn normalize_plain_text(text: &str) -> String {
    let mut line_endings = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
            }
            line_endings.push('\n');
        } else {
            line_endings.push(character);
        }
    }

    let without_bom = match line_endings.strip_prefix('\u{feff}') {
        Some(text) => text,
        None => &line_endings,
    };
    let lines: Vec<String> = without_bom.split('\n').map(normalize_line_text).collect();
    let first_content = lines.iter().position(|line| !line.is_empty());
    let Some(first_content) = first_content else {
        return String::new();
    };
    let last_content = match lines.iter().rposition(|line| !line.is_empty()) {
        Some(index) => index,
        None => first_content,
    };

    lines[first_content..=last_content].join("\n")
}

fn normalize_line_text(text: &str) -> String {
    text.trim().to_owned()
}

fn normalize_optional_metadata(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    fn timed_line(start: u64, text: &str) -> TimedLyricLine {
        TimedLyricLine::new(seconds(start), text)
    }

    #[test]
    fn empty_plain_text_and_timed_documents_are_safe() {
        let plain = Lyrics::empty();
        let timed = Lyrics::from_timed_lines(Vec::new());

        assert!(plain.is_empty());
        assert!(timed.is_empty());
        assert_eq!(plain.current_line_index_at(Duration::ZERO), None);
        assert_eq!(timed.current_line_index_at(Duration::ZERO), None);
        assert_eq!(
            plain.as_plain_text().map(PlainTextLyrics::line_count),
            Some(0)
        );
        assert_eq!(timed.as_timed().map(TimedLyrics::line_count), Some(0));
    }

    #[test]
    fn plain_text_normalization_handles_line_endings_and_outer_blank_lines() {
        let lyrics = PlainTextLyrics::new("\u{feff}\r\n  First line  \r\n\r\nSecond line\r\n");

        assert_eq!(lyrics.as_str(), "First line\n\nSecond line");
        assert_eq!(lyrics.lines(), &["First line", "", "Second line"]);
    }

    #[test]
    fn timed_lines_are_sorted_stably_and_text_is_normalized() {
        let lyrics = TimedLyrics::new([
            timed_line(20, "  Later  "),
            timed_line(10, "Earlier"),
            timed_line(10, "Same start"),
        ]);

        assert_eq!(
            lyrics
                .lines()
                .iter()
                .map(TimedLyricLine::text)
                .collect::<Vec<_>>(),
            ["Earlier", "Same start", "Later"]
        );
        assert_eq!(
            lyrics
                .lines()
                .iter()
                .map(TimedLyricLine::start)
                .collect::<Vec<_>>(),
            [seconds(10), seconds(10), seconds(20)]
        );
    }

    #[test]
    fn equal_timestamps_choose_the_last_line_in_input_order() {
        let lyrics = Lyrics::from_timed_lines([timed_line(5, "first"), timed_line(5, "second")]);

        assert_eq!(lyrics.current_line_index_at(seconds(5)), Some(1));
        assert_eq!(lyrics.current_line_text_at(seconds(5)), Some("second"));
    }

    #[test]
    fn positions_before_first_and_after_last_are_recomputed_directly() {
        let lyrics = Lyrics::from_timed_lines([timed_line(10, "ten"), timed_line(20, "twenty")]);

        assert_eq!(lyrics.current_line_text_at(seconds(9)), None);
        assert_eq!(lyrics.current_line_text_at(seconds(10)), Some("ten"));
        assert_eq!(lyrics.current_line_text_at(seconds(20)), Some("twenty"));
        assert_eq!(lyrics.current_line_text_at(seconds(120)), Some("twenty"));
    }

    #[test]
    fn seek_forward_and_backward_use_the_supplied_position() {
        let lyrics = Lyrics::from_timed_lines([
            timed_line(10, "ten"),
            timed_line(20, "twenty"),
            timed_line(30, "thirty"),
        ]);

        assert_eq!(lyrics.current_line_text_at(seconds(25)), Some("twenty"));
        assert_eq!(lyrics.current_line_text_at(seconds(35)), Some("thirty"));
        assert_eq!(lyrics.current_line_text_at(seconds(5)), None);
        assert_eq!(lyrics.current_line_text_at(seconds(15)), Some("ten"));
    }

    #[test]
    fn pause_reuses_the_same_position_without_internal_state() {
        let lyrics = Lyrics::from_timed_lines([timed_line(10, "ten"), timed_line(20, "twenty")]);

        let paused_position = seconds(15);
        assert_eq!(lyrics.current_line_index_at(paused_position), Some(0));
        assert_eq!(lyrics.current_line_index_at(paused_position), Some(0));
    }

    #[test]
    fn explicit_end_timestamp_creates_an_exclusive_boundary() -> Result<(), LyricsError> {
        let line = TimedLyricLine::between(seconds(10), seconds(15), "bounded")?;
        let lyrics = Lyrics::from_timed_lines([line]);

        assert_eq!(lyrics.current_line_text_at(seconds(10)), Some("bounded"));
        assert_eq!(lyrics.current_line_text_at(seconds(14)), Some("bounded"));
        assert_eq!(lyrics.current_line_text_at(seconds(15)), None);
        Ok(())
    }

    #[test]
    fn rejects_an_end_timestamp_before_the_start() {
        assert_eq!(
            TimedLyricLine::between(seconds(10), seconds(9), "invalid"),
            Err(LyricsError::EndBeforeStart {
                start: seconds(10),
                end: seconds(9),
            })
        );
    }

    #[test]
    fn plain_text_has_no_synchronized_current_line() {
        let lyrics = Lyrics::from_plain_text("one\ntwo");

        assert_eq!(lyrics.format(), LyricsFormat::PlainText);
        assert_eq!(lyrics.current_line_at(seconds(1)), None);
        assert_eq!(
            lyrics.as_plain_text().and_then(|text| text.line(1)),
            Some("two")
        );
    }

    #[test]
    fn metadata_is_optional_and_blank_values_are_cleared() {
        let metadata = LyricsMetadata::new()
            .with_language(" zh-Hans ")
            .with_source("local-file")
            .with_attribution("  ");
        let lyrics = Lyrics::from_plain_text("text").with_metadata(metadata);

        assert_eq!(lyrics.metadata().language(), Some("zh-Hans"));
        assert_eq!(lyrics.metadata().source(), Some("local-file"));
        assert_eq!(lyrics.metadata().attribution(), None);
    }
}
