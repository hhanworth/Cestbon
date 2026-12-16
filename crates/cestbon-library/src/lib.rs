//! Local music library discovery for Cestbon.
//!
//! The local provider discovers audio, reads optional metadata and sidecar lyrics,
//! and maps files to domain tracks. It neither persists results nor opens audio devices.
//!
//! The current domain boundary provides a required title and identity plus
//! optional artist, album, and duration metadata. The scanner uses the
//! filename stem as the title, scopes the identity as `local:<path>`, and
//! uses tagged metadata when available.

mod artwork;
pub use artwork::{Artwork, read_artwork, read_artwork_thumbnail};
mod sidecar;
pub use sidecar::{read_local_lyrics, read_sidecar};

use cestbon_domain::{Track, TrackId};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{collections::HashMap, error::Error, time::SystemTime};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::Accessor;

/// Common audio filename extensions recognized by the local library scanner.
pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &[
    "aac", "aif", "aiff", "alac", "flac", "m4a", "m4b", "mp3", "oga", "ogg", "opus", "wav", "webm",
];

/// A local audio file discovered during a scan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredFile {
    path: PathBuf,
    track: Track,
    track_number: Option<u32>,
}

impl DiscoveredFile {
    fn new(path: PathBuf) -> Result<Self, ScanIssueKind> {
        let title = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.trim().is_empty())
            .ok_or_else(|| ScanIssueKind::InvalidTrackTitle {
                message: "audio file has no usable filename stem".to_owned(),
            })?;

        let track_id = TrackId::new(format!("local:{}", path.display())).map_err(|error| {
            ScanIssueKind::InvalidTrackIdentity {
                message: error.to_string(),
            }
        })?;
        let track =
            Track::new(track_id, title).map_err(|error| ScanIssueKind::InvalidTrackTitle {
                message: error.to_string(),
            })?;

        Ok(Self {
            path,
            track,
            track_number: None,
        })
    }

    /// Returns the path found by the scanner.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the domain track associated with the discovered path.
    pub fn track(&self) -> &Track {
        &self.track
    }

    /// Returns the optional one-based track number read from metadata.
    pub fn track_number(&self) -> Option<u32> {
        self.track_number
    }

    /// Splits this result into its path and domain track.
    pub fn into_parts(self) -> (PathBuf, Track) {
        (self.path, self.track)
    }
}

/// A non-fatal problem encountered while scanning a valid library root.
#[derive(Debug)]
pub struct ScanIssue {
    path: PathBuf,
    kind: ScanIssueKind,
}

impl ScanIssue {
    fn new(path: PathBuf, kind: ScanIssueKind) -> Self {
        Self { path, kind }
    }

    /// Returns the path whose entry or directory could not be processed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the non-fatal reason for this issue.
    pub fn kind(&self) -> &ScanIssueKind {
        &self.kind
    }
}

impl fmt::Display for ScanIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.kind)
    }
}

impl Error for ScanIssue {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.kind.source()
    }
}

/// The reason a scan could not process one path and continue normally.
#[derive(Debug)]
pub enum ScanIssueKind {
    /// Reading a directory failed; entries already discovered elsewhere are retained.
    ReadDirectory { source: io::Error },
    /// Inspecting an entry's file type failed.
    ReadEntryType { source: io::Error },
    /// A discovered audio path could not be represented as a domain track.
    InvalidTrackTitle { message: String },
    /// A discovered audio path could not be assigned a domain identity.
    InvalidTrackIdentity { message: String },
    /// 所选路径不是受支持的普通音频文件。
    InvalidFile { message: String },
    /// Audio metadata could not be decoded.
    Metadata { message: String },
}

impl fmt::Display for ScanIssueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadDirectory { source } => {
                write!(formatter, "could not read directory: {source}")
            }
            Self::ReadEntryType { source } => {
                write!(formatter, "could not inspect entry: {source}")
            }
            Self::InvalidTrackTitle { message } => {
                write!(formatter, "invalid track title: {message}")
            }
            Self::InvalidTrackIdentity { message } => {
                write!(formatter, "invalid track identity: {message}")
            }
            Self::InvalidFile { message } => formatter.write_str(message),
            Self::Metadata { message } => {
                write!(formatter, "metadata could not be read: {message}")
            }
        }
    }
}

impl Error for ScanIssueKind {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::ReadDirectory { source } | Self::ReadEntryType { source } => Some(source),
            Self::InvalidTrackTitle { .. }
            | Self::InvalidTrackIdentity { .. }
            | Self::InvalidFile { .. }
            | Self::Metadata { .. } => None,
        }
    }
}

/// The successfully discovered files and non-fatal issues from one scan.
#[derive(Debug, Default)]
pub struct ScanReport {
    files: Vec<DiscoveredFile>,
    issues: Vec<ScanIssue>,
    reused: usize,
}

impl ScanReport {
    /// Number of files whose tag contents did not have to be read on this scan.
    pub fn reused(&self) -> usize {
        self.reused
    }

    /// Returns discovered audio files in lexicographic path order.
    pub fn files(&self) -> &[DiscoveredFile] {
        &self.files
    }

    /// Returns non-fatal scan issues in lexicographic path order.
    pub fn issues(&self) -> &[ScanIssue] {
        &self.issues
    }

    /// Returns whether the scan found no supported audio files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// A failure that prevents a scan from starting at its requested root.
#[derive(Debug)]
pub enum ScanError {
    /// A newer request replaced this scan; no partial report may be published.
    Cancelled { path: PathBuf },
    /// The requested root does not exist.
    RootNotFound { path: PathBuf },
    /// The requested root exists but is not a directory.
    RootNotDirectory { path: PathBuf },
    /// The requested root could not be inspected.
    RootAccess { path: PathBuf, source: io::Error },
    /// Extracted metadata violated a domain invariant.
    Metadata { path: PathBuf, message: String },
}

impl ScanError {
    /// Returns the root path involved in the failed scan.
    pub fn path(&self) -> &Path {
        match self {
            Self::Cancelled { path }
            | Self::RootNotFound { path }
            | Self::RootNotDirectory { path }
            | Self::RootAccess { path, .. }
            | Self::Metadata { path, .. } => path,
        }
    }
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled { .. } => formatter.write_str("scan cancelled"),
            Self::RootNotFound { path } => {
                write!(formatter, "library root does not exist: {}", path.display())
            }
            Self::RootNotDirectory { path } => {
                write!(
                    formatter,
                    "library root is not a directory: {}",
                    path.display()
                )
            }
            Self::RootAccess { path, source } => {
                write!(
                    formatter,
                    "could not inspect library root {}: {source}",
                    path.display()
                )
            }
            Self::Metadata { path, message } => {
                write!(
                    formatter,
                    "could not map metadata for {}: {message}",
                    path.display()
                )
            }
        }
    }
}

impl Error for ScanError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::RootAccess { source, .. } => Some(source),
            Self::Cancelled { .. }
            | Self::RootNotFound { .. }
            | Self::RootNotDirectory { .. }
            | Self::Metadata { .. } => None,
        }
    }
}

/// Successful tag reads from the last completed scan. Only the scanner worker
/// owns this cache. Size and full-resolution mtime determine which files must
/// be reopened with Lofty; failed reads and missing files are not reused.
#[derive(Default)]
pub struct ScanCache(HashMap<PathBuf, (u64, SystemTime, DiscoveredFile)>);
/// Synchronous service that discovers supported local audio files.
#[derive(Clone, Copy, Debug, Default)]
pub struct LibraryScanner;

impl LibraryScanner {
    /// Creates a scanner with the default supported-extension set.
    pub const fn new() -> Self {
        Self
    }

    /// 按所选顺序读取音频文件，只检查传入路径，同批重复路径只导入一次。
    /// 元数据读取失败时保留文件名标题，并在报告中记录问题。
    pub fn read_files(&self, paths: &[PathBuf]) -> ScanReport {
        let mut report = ScanReport::default();
        let mut seen = std::collections::HashSet::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            let result = (|| {
                let metadata =
                    fs::metadata(path).map_err(|source| ScanIssueKind::ReadEntryType { source })?;
                if !metadata.is_file() || !is_supported_audio_path(path) {
                    return Err(ScanIssueKind::InvalidFile {
                        message: "请选择受支持的音频文件".into(),
                    });
                }
                DiscoveredFile::new(path.clone())
            })();
            let mut file = match result {
                Ok(file) => file,
                Err(kind) => {
                    report.issues.push(ScanIssue::new(path.clone(), kind));
                    continue;
                }
            };
            match read_track_metadata(path) {
                Ok(metadata) => {
                    let title = metadata
                        .title
                        .filter(|title| !title.trim().is_empty())
                        .unwrap_or_else(|| file.track.title().to_owned());
                    match Track::new(file.track.id().clone(), title) {
                        Ok(track) => {
                            file.track = track.with_metadata(
                                metadata.artist,
                                metadata.album,
                                metadata.duration,
                            );
                            file.track_number = metadata.track_number;
                        }
                        Err(error) => report.issues.push(ScanIssue::new(
                            path.clone(),
                            ScanIssueKind::InvalidTrackTitle {
                                message: error.to_string(),
                            },
                        )),
                    }
                }
                Err(error) => report.issues.push(ScanIssue::new(
                    path.clone(),
                    ScanIssueKind::Metadata {
                        message: error.to_string(),
                    },
                )),
            }
            report.files.push(file);
        }
        report
    }

    /// Recursively scans `root` for supported audio files.
    ///
    /// Files are returned as [`DiscoveredFile`] values, with a [`Track`] whose
    /// title is derived from the filename stem and whose [`TrackId`] is scoped
    /// to the local path. A directory that cannot be read is recorded in the
    /// report and does not discard files found elsewhere. The root itself must
    /// exist and be a directory; otherwise this method returns [`ScanError`].
    pub fn scan(&self, root: impl AsRef<Path>) -> Result<ScanReport, ScanError> {
        self.discover(root.as_ref(), &|| false)
    }
    fn discover(
        &self,
        root: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ScanReport, ScanError> {
        let root = root.to_owned();
        let metadata = fs::metadata(&root).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => ScanError::RootNotFound { path: root.clone() },
            _ => ScanError::RootAccess {
                path: root.clone(),
                source,
            },
        })?;

        if !metadata.is_dir() {
            return Err(ScanError::RootNotDirectory { path: root });
        }

        let mut report = ScanReport::default();
        self.scan_directory(&root, &mut report, cancelled);
        if cancelled() {
            return Err(ScanError::Cancelled { path: root });
        }
        report
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        report
            .issues
            .sort_by(|left, right| left.path.cmp(&right.path));
        Ok(report)
    }

    /// Recursively scans supported files and enriches each file with Lofty metadata.
    ///
    /// A metadata failure is recorded in the report while the file remains in
    /// `files()` with its filename-derived title.
    pub fn scan_with_metadata(&self, root: impl AsRef<Path>) -> Result<ScanReport, ScanError> {
        self.scan_cancellable(root.as_ref(), || false)
    }
    /// Checks cancellation between directory entries and metadata reads; a
    /// superseded scan returns an error, never a partially successful report.
    pub fn scan_cancellable(
        &self,
        root: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<ScanReport, ScanError> {
        self.scan_incremental(root, &mut ScanCache::default(), cancelled)
    }
    /// Rescan with a reusable metadata cache. Cancelled scans do not publish
    /// partial cache contents or forget files from the last completed scan.
    pub fn scan_incremental(
        &self,
        root: &Path,
        cache: &mut ScanCache,
        cancelled: impl Fn() -> bool,
    ) -> Result<ScanReport, ScanError> {
        let mut updated = HashMap::new();
        let mut report = self.discover(root, &cancelled)?;
        for file in &mut report.files {
            if cancelled() {
                return Err(ScanError::Cancelled { path: root.into() });
            }
            let stamp = fs::metadata(&file.path)
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)));
            if let Some((bytes, time)) = stamp
                && let Some((len, modified, old)) = cache.0.get(&file.path)
                && (bytes, time) == (*len, *modified)
            {
                *file = old.clone();
                updated.insert(file.path.clone(), (bytes, time, old.clone()));
                report.reused += 1;
                continue;
            }
            match read_track_metadata(&file.path) {
                Ok(metadata) => {
                    let fallback_title = file.track.title().to_owned();
                    let title = metadata
                        .title
                        .filter(|title| !title.trim().is_empty())
                        .unwrap_or(fallback_title);
                    file.track = Track::new(file.track.id().clone(), title)
                        .map_err(|error| ScanError::Metadata {
                            path: file.path.clone(),
                            message: error.to_string(),
                        })?
                        .with_metadata(metadata.artist, metadata.album, metadata.duration);
                    file.track_number = metadata.track_number;
                    if let Some((bytes, time)) = stamp {
                        updated.insert(file.path.clone(), (bytes, time, file.clone()));
                    }
                }
                Err(error) => report.issues.push(ScanIssue::new(
                    file.path.clone(),
                    ScanIssueKind::Metadata {
                        message: error.to_string(),
                    },
                )),
            }
        }
        report
            .issues
            .sort_by(|left, right| left.path.cmp(&right.path));
        if cancelled() {
            return Err(ScanError::Cancelled { path: root.into() });
        }
        cache.0 = updated;
        Ok(report)
    }

    fn scan_directory(
        &self,
        directory: &Path,
        report: &mut ScanReport,
        cancelled: &impl Fn() -> bool,
    ) {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(source) => {
                report.issues.push(ScanIssue::new(
                    directory.to_path_buf(),
                    ScanIssueKind::ReadDirectory { source },
                ));
                return;
            }
        };

        for entry in entries {
            if cancelled() {
                return;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    report.issues.push(ScanIssue::new(
                        directory.to_path_buf(),
                        ScanIssueKind::ReadDirectory { source },
                    ));
                    continue;
                }
            };

            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(source) => {
                    report.issues.push(ScanIssue::new(
                        path,
                        ScanIssueKind::ReadEntryType { source },
                    ));
                    continue;
                }
            };

            if file_type.is_dir() {
                self.scan_directory(&path, report, cancelled);
            } else if file_type.is_file() && is_supported_audio_path(&path) {
                match DiscoveredFile::new(path.clone()) {
                    Ok(file) => report.files.push(file),
                    Err(kind) => report.issues.push(ScanIssue::new(path, kind)),
                }
            }
        }
    }
}

/// Returns whether a path has a supported audio filename extension.
pub fn is_supported_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED_AUDIO_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Metadata extracted from a local audio file by Lofty.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackMetadata {
    /// Optional title tag.
    pub title: Option<String>,
    /// Optional artist tag.
    pub artist: Option<String>,
    /// Optional album tag.
    pub album: Option<String>,
    /// Duration reported by the container or codec.
    pub duration: Option<Duration>,
    /// Optional one-based track number.
    pub track_number: Option<u32>,
}

/// Reads common metadata from one supported audio path.
pub fn read_track_metadata(path: &Path) -> Result<TrackMetadata, MetadataError> {
    let tagged_file = lofty::probe::Probe::open(path)
        .and_then(|probe| {
            probe
                .options(lofty::config::ParseOptions::new().read_cover_art(false))
                .read()
        })
        .map_err(|error| MetadataError {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    let tag = tagged_file.primary_tag();
    let properties = tagged_file.properties();
    let duration = (properties.duration() > Duration::ZERO).then_some(properties.duration());
    Ok(TrackMetadata {
        title: tag.and_then(|tag| tag.title().map(|value| value.into_owned())),
        artist: tag.and_then(|tag| tag.artist().map(|value| value.into_owned())),
        album: tag.and_then(|tag| tag.album().map(|value| value.into_owned())),
        duration,
        track_number: tag.and_then(Accessor::track),
    })
}

/// A recoverable metadata parsing error for one local path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetadataError {
    path: PathBuf,
    message: String,
}

impl MetadataError {
    /// Returns the path that could not be parsed.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Display for MetadataError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.message)
    }
}

impl Error for MetadataError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    struct TempDirectory {
        path: PathBuf,
    }

    impl TempDirectory {
        fn new() -> io::Result<Self> {
            let base = std::env::temp_dir();
            let process_id = std::process::id();
            for _ in 0..100 {
                let sequence = NEXT_TEMP_DIRECTORY.fetch_add(1, Ordering::Relaxed);
                let path = base.join(format!("cestbon-library-{process_id}-{sequence}"));
                match fs::create_dir(&path) {
                    Ok(()) => return Ok(Self { path }),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate a unique temporary directory",
            ))
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn create_file(&self, relative_path: &str) -> io::Result<()> {
            let path = self.path.join(relative_path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            File::create(path).map(|_| ())
        }
    }

    impl Drop for TempDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn scans_empty_directory_without_issues() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        let report = LibraryScanner::new()
            .scan(directory.path())
            .map_err(|error| io::Error::other(error.to_string()))?;

        assert!(report.is_empty());
        assert!(report.files().is_empty());
        assert!(report.issues().is_empty());
        Ok(())
    }

    #[test]
    fn recursively_scans_nested_directories_and_maps_domain_tracks() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        directory.create_file("zeta/Second.FLAC")?;
        directory.create_file("alpha/First.mp3")?;
        directory.create_file("root.wav")?;

        let report = LibraryScanner::new()
            .scan(directory.path())
            .map_err(|error| io::Error::other(error.to_string()))?;
        let paths: Vec<PathBuf> = report
            .files()
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect();

        assert_eq!(
            paths,
            vec![
                directory.path().join("alpha/First.mp3"),
                directory.path().join("root.wav"),
                directory.path().join("zeta/Second.FLAC"),
            ]
        );
        assert_eq!(report.files()[0].track().title(), "First");
        assert_eq!(
            report.files()[0].track().id().as_str(),
            format!("local:{}", paths[0].display()).as_str()
        );
        assert!(report.issues().is_empty());
        Ok(())
    }

    #[test]
    fn selected_files_keep_order_and_do_not_scan_siblings() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        directory.create_file("first.wav")?;
        directory.create_file("second.FLAC")?;
        directory.create_file("unselected.mp3")?;
        directory.create_file("notes.txt")?;
        let first = directory.path().join("first.wav");
        let second = directory.path().join("second.FLAC");
        let report = LibraryScanner::new().read_files(&[
            second.clone(),
            first.clone(),
            second.clone(),
            directory.path().join("notes.txt"),
            directory.path().join("missing.wav"),
            directory.path().to_path_buf(),
        ]);
        assert_eq!(
            report
                .files()
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect::<Vec<_>>(),
            vec![second, first]
        );
        assert_eq!(report.issues().len(), 5);
        assert_eq!(report.files()[0].track().title(), "second");
        Ok(())
    }

    #[test]
    fn ignores_non_audio_files_and_uses_case_insensitive_extensions() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        directory.create_file("song.MP3")?;
        directory.create_file("cover.jpg")?;
        directory.create_file("notes.txt")?;
        directory.create_file("no-extension")?;

        let report = LibraryScanner::new()
            .scan(directory.path())
            .map_err(|error| io::Error::other(error.to_string()))?;

        assert_eq!(report.files().len(), 1);
        assert_eq!(report.files()[0].path(), directory.path().join("song.MP3"));
        assert!(report.issues().is_empty());
        Ok(())
    }

    #[test]
    fn reports_missing_root_as_a_recoverable_scan_error() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        let missing_root = directory.path().join("missing");
        let result = LibraryScanner::new().scan(&missing_root);

        assert!(matches!(
            result,
            Err(ScanError::RootNotFound { path }) if path == missing_root
        ));
        Ok(())
    }

    #[test]
    fn records_metadata_error_without_dropping_a_discovered_file() -> io::Result<()> {
        let directory = TempDirectory::new()?;
        directory.create_file("broken.mp3")?;

        let report = LibraryScanner::new()
            .scan_with_metadata(directory.path())
            .map_err(|error| io::Error::other(error.to_string()))?;

        assert_eq!(report.files().len(), 1);
        assert_eq!(report.files()[0].track().title(), "broken");
        assert_eq!(report.issues().len(), 1);
        assert!(matches!(
            report.issues()[0].kind(),
            ScanIssueKind::Metadata { .. }
        ));
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn incremental_rescan_reuses_tags_only_for_an_unchanged_successful_read() {
    let dir = std::env::temp_dir().join(format!("cestbon-tag-cache-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../cestbon-audio/tests/fixtures/stereo-24.m4a");
    let path = dir.join("tagged.m4a");
    fs::copy(&fixture, &path).unwrap();
    let mut cache = ScanCache::default();
    let scan = LibraryScanner::new();
    let first = scan.scan_incremental(&dir, &mut cache, || false).unwrap();
    assert_eq!(first.reused(), 0);
    assert!(first.issues().is_empty());
    assert_eq!(
        scan.scan_incremental(&dir, &mut cache, || false)
            .unwrap()
            .reused(),
        1
    );
    fs::write(&path, b"invalid").unwrap();
    let changed = scan.scan_incremental(&dir, &mut cache, || false).unwrap();
    assert_eq!(changed.reused(), 0);
    assert_eq!(changed.issues().len(), 1);
    fs::remove_file(&path).unwrap();
    assert!(
        scan.scan_incremental(&dir, &mut cache, || false)
            .unwrap()
            .is_empty()
    );
    fs::remove_dir_all(dir).unwrap();
}
