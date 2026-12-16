use crate::{Lyrics, LyricsMetadata, TimedLyricLine, TimedWord, Translation};
use roxmltree::{Document, Node};
use std::{collections::HashMap, fmt, time::Duration};

const TT: &str = "http://www.w3.org/ns/ttml";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
/// An unsupported or malformed TTML document. Never contains source lyrics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TtmlError {
    /// XML could not be parsed or does not contain a TTML body.
    InvalidDocument,
    /// Invalid timing, with the one-based source line number.
    InvalidTime(u32),
}
impl fmt::Display for TtmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDocument => f.write_str("无效的 TTML 歌词文档"),
            Self::InvalidTime(n) => write!(f, "TTML 第 {n} 行时间无效"),
        }
    }
}
impl std::error::Error for TtmlError {}
fn element(n: Node<'_, '_>, name: &str) -> bool {
    n.is_element()
        && n.tag_name().name() == name
        && n.tag_name().namespace().is_none_or(|ns| ns == TT)
}
fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}
fn lang(n: Node<'_, '_>) -> Option<String> {
    n.ancestors()
        .find_map(|a| a.attribute((XML, "lang")))
        .map(str::to_owned)
}
fn clock(value: &str) -> Option<Duration> {
    let s = value.trim();
    if let Some(ms) = s.strip_suffix("ms") {
        return ms.parse().ok().map(Duration::from_millis);
    }
    let mut fields = s.strip_suffix('s').unwrap_or(s).rsplit(':');
    let sec = fields.next()?;
    let (sec, frac) = sec.split_once('.').unwrap_or((sec, ""));
    if sec.is_empty()
        || !sec.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
        || frac.len() > 9
    {
        return None;
    }
    let secs: u64 = sec.parse().ok()?;
    let min = fields.next();
    let hour = fields.next();
    if fields.next().is_some() || min.is_some() && secs >= 60 {
        return None;
    }
    let m: u64 = min.unwrap_or("0").parse().ok()?;
    if hour.is_some() && m >= 60 {
        return None;
    }
    let h: u64 = hour.unwrap_or("0").parse().ok()?;
    let seconds = h
        .checked_mul(3600)?
        .checked_add(m.checked_mul(60)?)?
        .checked_add(secs)?;
    let ns = if frac.is_empty() {
        0
    } else {
        frac.parse::<u32>().ok()? * 10u32.pow(9 - frac.len() as u32)
    };
    Some(Duration::new(seconds, ns))
}
fn time(n: Node<'_, '_>, key: &str) -> Result<Option<Duration>, TtmlError> {
    n.attribute(key)
        .map(|v| {
            clock(v).ok_or_else(|| {
                TtmlError::InvalidTime(n.document().text_pos_at(n.range().start).row)
            })
        })
        .transpose()
}
fn is_translation(n: Node<'_, '_>) -> bool {
    attr(n, "role") == Some("x-translation")
}
fn append_text(out: &mut String, s: &str) {
    for c in s.chars() {
        if matches!(c, '\t' | '\n' | '\r' | ' ') {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
}
fn translation(n: Node<'_, '_>) -> Translation {
    let mut text = String::new();
    for leaf in n.descendants().filter(|c| c.is_text()) {
        append_text(&mut text, leaf.text().unwrap_or_default());
    }
    Translation {
        language: lang(n),
        text: text.trim().to_owned(),
    }
}
#[derive(Default)]
struct Verse {
    text: String,
    words: Vec<TimedWord>,
    translations: Vec<Translation>,
}
impl Verse {
    fn collect(&mut self, n: Node<'_, '_>) -> Result<(), TtmlError> {
        for c in n.children() {
            if c.is_text() {
                append_text(&mut self.text, c.text().unwrap_or_default());
                continue;
            }
            if !c.is_element() {
                continue;
            }
            if is_translation(c) {
                self.translations.push(translation(c));
                continue;
            }
            if element(c, "br") {
                self.text.push('\n');
                continue;
            }
            let offset = self.text.len();
            let previous = self.words.len();
            self.collect(c)?;
            if element(c, "span")
                && let Some(start) = time(c, "begin")?
                && self.words.len() == previous
            {
                let end = time(c, "end")?;
                if end.is_some_and(|e| e < start) {
                    return Err(TtmlError::InvalidTime(
                        c.document().text_pos_at(c.range().start).row,
                    ));
                }
                self.words.push(TimedWord {
                    start,
                    end,
                    range: offset..self.text.len(),
                });
            }
        }
        Ok(())
    }
}
/// Parses Apple's media-clock TTML lyric dialect: text, timed lines, timed
/// spans, and supplied translations linked by line key or inline metadata role.
pub fn parse_ttml(source: &str) -> Result<Lyrics, TtmlError> {
    let doc = Document::parse(source.trim_start_matches('\u{feff}'))
        .map_err(|_| TtmlError::InvalidDocument)?;
    let root = doc.root_element();
    if !element(root, "tt") {
        return Err(TtmlError::InvalidDocument);
    }
    let body = root
        .children()
        .find(|n| element(*n, "body"))
        .ok_or(TtmlError::InvalidDocument)?;
    let mut meta = LyricsMetadata::new().with_source("TTML");
    let mut translations: HashMap<&str, Vec<Translation>> = HashMap::new();
    if let Some(head) = root.children().find(|n| element(*n, "head")) {
        let writers: Vec<_> = head
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "songwriter")
            .filter_map(|n| n.text().map(str::trim))
            .filter(|name| !name.is_empty())
            .collect();
        if !writers.is_empty() {
            meta = meta.with_attribution(writers.join("、"));
        }
        for n in head.descendants().filter(|n| {
            n.is_element()
                && n.tag_name().name() == "text"
                && n.ancestors().any(|a| a.has_tag_name("translation"))
        }) {
            if let Some(id) = n.attribute("for") {
                translations
                    .entry(id.trim_start_matches('#'))
                    .or_default()
                    .push(translation(n));
            }
        }
    }
    let mut lines = Vec::new();
    let mut plain = Vec::new();
    for p in body.descendants().filter(|n| element(*n, "p")) {
        let mut verse = Verse::default();
        verse.collect(p)?;
        let start = time(p, "begin")?.or_else(|| verse.words.iter().map(|w| w.start).min());
        let end = time(p, "end")?;
        if let Some(start) = start {
            if end.is_some_and(|t| t < start) {
                return Err(TtmlError::InvalidTime(doc.text_pos_at(p.range().start).row));
            }
            if let Some(key) = attr(p, "key").or_else(|| p.attribute((XML, "id")))
                && let Some(extra) = translations.remove(key)
            {
                verse.translations.extend(extra);
            }
            lines.push(TimedLyricLine::from_parts(
                start,
                end,
                verse.text,
                verse.words,
                verse.translations,
            ));
        } else {
            plain.push(verse.text);
        }
    }
    // A plain (unsynced) lyrics file is valid; don't pretend mixed timing can
    // be inferred for untimed lines in a synced song.
    let lyrics = if lines.is_empty() {
        Lyrics::from_plain_text(plain.join("\n"))
    } else {
        Lyrics::from_timed_lines(lines)
    };
    if let Some(language) = lang(root) {
        meta = meta.with_language(language);
    }
    Ok(lyrics.with_metadata(meta))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn songwriter_credits_are_metadata_not_seekable_lines() {
        let lyrics = parse_ttml(
            r#"<tt xmlns:i="urn:itunes"><head><metadata><i:songwriters>
            <i:songwriter> 甲 </i:songwriter><i:songwriter>乙</i:songwriter>
            </i:songwriters></metadata></head><body><p begin="3s">夜色</p></body></tt>"#,
        )
        .unwrap();
        assert_eq!(lyrics.metadata().attribution(), Some("甲、乙"));
        assert_eq!(lyrics.as_timed().unwrap().line_count(), 1);
    }

    #[test]
    fn real_boundaries_and_linked_translation_survive_normalization() {
        let xml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:i="urn:itunes" xml:lang="zh"><head><metadata><i:translations><i:translation xml:lang="en"><i:text for="L1">a light</i:text></i:translation></i:translations></metadata></head><body><div><p i:key="L1" begin="00:00:01.0" end="0:03.0">  <span begin="1.250" end="1.75s">灯</span> &amp; <span begin="2000ms" end="2.5s">灯</span> </p></div></body></tt>"#;
        let l = parse_ttml(xml).unwrap();
        let line = &l.as_timed().unwrap().lines()[0];
        assert_eq!(line.text(), "灯 & 灯");
        assert_eq!(line.translations()[0].language.as_deref(), Some("en"));
        assert_eq!(line.translations()[0].text, "a light");
        assert!(line.current_word_at(Duration::from_millis(1750)).is_none());
        let second = line.current_word_at(Duration::from_secs(2)).unwrap();
        assert_eq!(&line.text()[second.range.clone()], "灯");
        assert_ne!(second.range.start, 0);
        assert!(line.current_word_at(Duration::from_secs(3)).is_none());
    }
    #[test]
    fn plain_inline_translation_and_invalid_time() {
        assert!(
            parse_ttml("<tt><body><p>plain</p></body></tt>")
                .unwrap()
                .as_plain_text()
                .is_some()
        );
        let l=parse_ttml(r#"<tt><body><p begin="1"><span>one</span><span role="x-translation">一</span></p></body></tt>"#).unwrap();
        let line = &l.as_timed().unwrap().lines()[0];
        assert_eq!(line.text(), "one");
        assert_eq!(line.translations()[0].text, "一");
        assert!(line.words().is_empty());
        assert!(parse_ttml(r#"<tt><body><p begin="x">bad</p></body></tt>"#).is_err());
    }
}
