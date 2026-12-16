use cestbon_lyrics::{Lyrics, LyricsMetadata, parse_lrc, parse_ttml};
use lofty::{config::ParseOptions, file::TaggedFileExt, probe::Probe, tag::ItemKey};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};
const MAX_BYTES: u64 = 1024 * 1024;
fn invalid(e: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}
fn parse_file(path: &Path, file: File) -> io::Result<Lyrics> {
    if !file.metadata()?.is_file() {
        return Err(invalid("歌词不是普通文件"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("歌词超过 1 MiB"));
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid("歌词不是 UTF-8"))?;
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("lrc") => parse_lrc(&text).map_err(invalid),
        Some("ttml") => parse_ttml(&text).map_err(invalid),
        Some("txt") => Ok(Lyrics::from_plain_text(text)),
        _ => Err(invalid("请选择 LRC、TTML 或 TXT 歌词")),
    }
}
/// Chooses a same-stem LRC, TTML or TXT in that order. A malformed preferred
/// file reports its error; it does not silently substitute a different source.
pub fn read_sidecar(track: &Path) -> io::Result<Option<Lyrics>> {
    for ext in ["lrc", "ttml", "txt"] {
        let path = track.with_extension(ext);
        match File::open(&path) {
            Ok(f) => return parse_file(&path, f).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}
/// Read a user selection, a same-stem sidecar, or text lyrics from the media
/// tag. Run on the media worker; no network requests or approximate matching.
pub fn read_local_lyrics(track: &Path, selected: Option<&Path>) -> io::Result<Option<Lyrics>> {
    if let Some(path) = selected {
        return parse_file(path, File::open(path)?).map(Some);
    }
    if let Some(doc) = read_sidecar(track)? {
        return Ok(Some(doc));
    }
    let file = Probe::open(track)
        .map_err(invalid)?
        .options(
            ParseOptions::new()
                .read_cover_art(false)
                .read_properties(false),
        )
        .read()
        .map_err(invalid)?;
    for key in [ItemKey::Lyrics, ItemKey::UnsyncLyrics] {
        if let Some(value) = file
            .tags()
            .iter()
            .find_map(|tag| tag.get_string(key))
            .filter(|v| !v.trim().is_empty())
        {
            if value.len() as u64 > MAX_BYTES {
                return Err(invalid("内嵌歌词超过 1 MiB"));
            }
            let doc = if value.lines().any(|l| {
                l.trim_start()
                    .strip_prefix('[')
                    .is_some_and(|t| t.starts_with(|c: char| c.is_ascii_digit()) && t.contains(':'))
            }) {
                parse_lrc(value).map_err(invalid)?
            } else {
                Lyrics::from_plain_text(value)
            };
            return Ok(Some(
                doc.with_metadata(LyricsMetadata::new().with_source("内嵌歌词")),
            ));
        }
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn same_stem_precedence_and_bounded_errors() {
        let d = std::env::temp_dir().join(format!("cestbon-sidecar-{}", std::process::id()));
        fs::create_dir(&d).unwrap();
        let song = d.join("track.wav");
        assert!(read_sidecar(&song).unwrap().is_none());
        fs::write(song.with_extension("txt"), "verse").unwrap();
        assert!(
            read_sidecar(&song)
                .unwrap()
                .unwrap()
                .as_plain_text()
                .is_some()
        );
        fs::write(song.with_extension("lrc"), "[00:00.1]first").unwrap();
        assert!(read_sidecar(&song).unwrap().unwrap().as_timed().is_some());
        File::create(song.with_extension("lrc"))
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert_eq!(
            read_sidecar(&song).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_dir_all(d).unwrap();
    }
}
