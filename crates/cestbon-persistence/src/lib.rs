//! SQLite persistence for Cestbon's local music library.
//!
//! The crate owns only storage concerns. It has no UI, audio, provider, or
//! asynchronous-runtime dependency. Database calls are synchronous and may
//! perform blocking disk I/O, so callers should run them outside their UI or
//! real-time audio threads.

#![warn(missing_docs)]

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use cestbon_domain::{Playlist, PlaylistId, PlaylistItem, Track, TrackId};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};

mod listening;
mod search_history;
pub use listening::SavedQueue;

/// The schema version created by this crate.
pub const SCHEMA_VERSION: i64 = 5;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migration (
    version INTEGER PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS media_file (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    file_size_bytes INTEGER,
    modified_at_unix_seconds INTEGER,
    scanned_at_unix_seconds INTEGER NOT NULL,
    scan_status TEXT NOT NULL CHECK (scan_status IN ('present', 'missing', 'unreadable')),
    CHECK (file_size_bytes IS NULL OR file_size_bytes >= 0)
);

CREATE TABLE IF NOT EXISTS track (
    id INTEGER PRIMARY KEY,
    media_file_id INTEGER NOT NULL UNIQUE
        REFERENCES media_file(id) ON DELETE CASCADE,
    identity TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL CHECK (length(trim(title)) > 0),
    artist TEXT,
    album TEXT,
    duration_ms INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    track_number INTEGER CHECK (track_number IS NULL OR track_number > 0)
);

INSERT INTO schema_migration(version) VALUES (1);
"#;

const PLAYLIST_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS playlist (
    id INTEGER PRIMARY KEY,
    identity TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0)
);

CREATE TABLE IF NOT EXISTS playlist_item (
    playlist_id INTEGER NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    track_identity TEXT NOT NULL,
    PRIMARY KEY (playlist_id, position)
);

INSERT OR IGNORE INTO schema_migration(version) VALUES (2);
"#;

const FIND_SCAN_RECORD_SQL: &str = r#"
SELECT
    media_file.path,
    media_file.file_size_bytes,
    media_file.modified_at_unix_seconds,
    media_file.scanned_at_unix_seconds,
    media_file.scan_status,
    track.identity,
    track.title,
    track.artist,
    track.album,
    track.duration_ms,
    track.track_number
FROM media_file
LEFT JOIN track ON track.media_file_id = media_file.id
WHERE media_file.path = ?1
"#;

const LIST_SCAN_RECORDS_SQL: &str = r#"
SELECT
    media_file.path,
    media_file.file_size_bytes,
    media_file.modified_at_unix_seconds,
    media_file.scanned_at_unix_seconds,
    media_file.scan_status,
    track.identity,
    track.title,
    track.artist,
    track.album,
    track.duration_ms,
    track.track_number
FROM media_file
LEFT JOIN track ON track.media_file_id = media_file.id
"#;

/// The result type returned by persistence operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by the SQLite persistence boundary.
#[derive(Debug)]
pub enum Error {
    /// The requested database file does not exist.
    LibraryMissing {
        /// The missing database path.
        path: PathBuf,
    },
    /// SQLite reported a corrupt or non-database file.
    DatabaseCorrupt {
        /// The database path, or `:memory:` for an in-memory database.
        path: PathBuf,
        /// The diagnostic returned by SQLite or the integrity check.
        message: String,
    },
    /// The database uses a schema newer than this crate understands.
    UnsupportedSchemaVersion {
        /// The version read from the database.
        found: i64,
        /// The newest version understood by this crate.
        supported: i64,
    },
    /// A path could not be represented as a usable normalized UTF-8 path.
    InvalidPath {
        /// The path that could not be represented.
        path: PathBuf,
    },
    /// A scan record violates an input or stored-value invariant.
    InvalidRecord {
        /// A concise description of the violated invariant.
        message: String,
    },
    /// A media file path is already present in the database.
    DuplicateMediaPath {
        /// The normalized path that conflicts with an existing record.
        path: PathBuf,
    },
    /// A track identity is already present in the database.
    DuplicateTrackIdentity {
        /// The track identity that conflicts with an existing record.
        identity: String,
    },
    /// An underlying filesystem operation failed.
    Io {
        /// The underlying I/O error.
        source: io::Error,
    },
    /// An underlying SQLite operation failed.
    Sqlite {
        /// The underlying SQLite error.
        source: rusqlite::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryMissing { path } => {
                write!(
                    formatter,
                    "music library database does not exist: {}",
                    path.display()
                )
            }
            Self::DatabaseCorrupt { path, message } => write!(
                formatter,
                "music library database is corrupt at {}: {message}",
                path.display()
            ),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                formatter,
                "database schema version {found} is newer than supported version {supported}"
            ),
            Self::InvalidPath { path } => write!(
                formatter,
                "path cannot be stored as normalized UTF-8: {}",
                path.display()
            ),
            Self::InvalidRecord { message } => {
                write!(formatter, "invalid local scan record: {message}")
            }
            Self::DuplicateMediaPath { path } => {
                write!(
                    formatter,
                    "media file path already exists: {}",
                    path.display()
                )
            }
            Self::DuplicateTrackIdentity { identity } => {
                write!(formatter, "track identity already exists: {identity}")
            }
            Self::Io { source } => write!(formatter, "filesystem error: {source}"),
            Self::Sqlite { source } => write!(formatter, "SQLite error: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source } => Some(source),
            Self::Sqlite { source } => Some(source),
            Self::LibraryMissing { .. }
            | Self::DatabaseCorrupt { .. }
            | Self::UnsupportedSchemaVersion { .. }
            | Self::InvalidPath { .. }
            | Self::InvalidRecord { .. }
            | Self::DuplicateMediaPath { .. }
            | Self::DuplicateTrackIdentity { .. } => None,
        }
    }
}

/// The result of checking a local media file during a library scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanStatus {
    /// The file was found and could be scanned.
    Present,
    /// The previously known file path was not found during this scan.
    Missing,
    /// The file was found but could not be read or parsed.
    Unreadable,
}

impl ScanStatus {
    fn as_storage_value(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
        }
    }

    fn from_storage_value(value: &str) -> Option<Self> {
        match value {
            "present" => Some(Self::Present),
            "missing" => Some(Self::Missing),
            "unreadable" => Some(Self::Unreadable),
            _ => None,
        }
    }
}

/// A local file scan result and the metadata known for that file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalScanRecord {
    path: PathBuf,
    status: ScanStatus,
    file_size_bytes: Option<u64>,
    modified_at_unix_seconds: Option<i64>,
    scanned_at_unix_seconds: i64,
    track: Option<Track>,
    track_number: Option<u32>,
}

impl LocalScanRecord {
    /// Creates a scan record with a normalized path and no track metadata.
    pub fn new(
        path: impl AsRef<Path>,
        status: ScanStatus,
        scanned_at_unix_seconds: i64,
    ) -> Result<Self> {
        Ok(Self {
            path: normalize_path(path.as_ref())?,
            status,
            file_size_bytes: None,
            modified_at_unix_seconds: None,
            scanned_at_unix_seconds,
            track: None,
            track_number: None,
        })
    }

    /// Adds file size and optional modification time metadata to the record.
    pub fn with_file_metadata(
        mut self,
        file_size_bytes: u64,
        modified_at_unix_seconds: Option<i64>,
    ) -> Self {
        self.file_size_bytes = Some(file_size_bytes);
        self.modified_at_unix_seconds = modified_at_unix_seconds;
        self
    }

    /// Adds provider-independent track metadata to the record.
    pub fn with_track(mut self, track: Track) -> Self {
        self.track = Some(track);
        self
    }

    /// Adds the one-based track number when it is available.
    pub fn with_track_number(mut self, track_number: u32) -> Self {
        self.track_number = Some(track_number);
        self
    }

    /// Returns the normalized local file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the result of the most recent scan.
    pub fn status(&self) -> ScanStatus {
        self.status
    }

    /// Returns the file size observed by the scan, if available.
    pub fn file_size_bytes(&self) -> Option<u64> {
        self.file_size_bytes
    }

    /// Returns the file modification time as Unix seconds, if available.
    pub fn modified_at_unix_seconds(&self) -> Option<i64> {
        self.modified_at_unix_seconds
    }

    /// Returns the scan time as Unix seconds.
    pub fn scanned_at_unix_seconds(&self) -> i64 {
        self.scanned_at_unix_seconds
    }

    /// Returns the metadata track, if the scanner extracted one.
    pub fn track(&self) -> Option<&Track> {
        self.track.as_ref()
    }

    /// Returns the one-based track number, if metadata supplied one.
    pub fn track_number(&self) -> Option<u32> {
        self.track_number
    }
}

/// A synchronous SQLite database for the local music library.
///
/// A `Database` owns one SQLite connection. Its methods are intentionally
/// synchronous; the application layer can place calls on a worker task when
/// using an asynchronous runtime.
pub struct Database {
    connection: Connection,
    path: Option<PathBuf>,
}

impl Database {
    /// Opens or creates a database at `path` and initializes the supported schema.
    ///
    /// Missing parent directories are created. An existing invalid or corrupt
    /// SQLite file is reported as [`Error::DatabaseCorrupt`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        create_parent_directories(&path)?;
        let connection =
            Connection::open(&path).map_err(|error| map_sqlite_error(Some(&path), error))?;
        Self::initialize(connection, Some(path))
    }

    /// Opens an existing database without creating a missing file.
    ///
    /// This is useful for callers that need to distinguish an absent music
    /// library from a first-run database that should be initialized with
    /// [`Database::open`].
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(Error::InvalidRecord {
                    message: format!("database path is not a regular file: {}", path.display()),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Error::LibraryMissing { path });
            }
            Err(source) => return Err(Error::Io { source }),
        }

        let connection =
            Connection::open(&path).map_err(|error| map_sqlite_error(Some(&path), error))?;
        Self::initialize(connection, Some(path))
    }

    /// Opens an in-memory database with the same schema and pragmas as a file database.
    pub fn open_in_memory() -> Result<Self> {
        let connection =
            Connection::open_in_memory().map_err(|error| map_sqlite_error(None, error))?;
        Self::initialize(connection, None)
    }

    /// Returns the schema version after initialization.
    pub fn schema_version(&self) -> Result<i64> {
        self.connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|error| self.map_sqlite(error))
    }

    /// Returns whether SQLite foreign-key enforcement is enabled for this connection.
    pub fn foreign_keys_enabled(&self) -> Result<bool> {
        let value: i64 = self
            .connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(|error| self.map_sqlite(error))?;
        Ok(value == 1)
    }

    /// Inserts one scan record in an atomic transaction.
    pub fn save_scan_record(&mut self, record: &LocalScanRecord) -> Result<()> {
        self.save_scan_records(std::slice::from_ref(record))
            .map(|_| ())
    }

    /// Inserts all scan records in one atomic transaction.
    ///
    /// The method uses strict insert semantics. A duplicate normalized path or
    /// track identity returns an error and rolls back every record in the batch.
    /// The returned count is the number of media-file rows committed.
    pub fn save_scan_records(&mut self, records: &[LocalScanRecord]) -> Result<usize> {
        let records = records
            .iter()
            .map(prepare_record)
            .collect::<Result<Vec<_>>>()?;

        if records.is_empty() {
            return Ok(0);
        }

        let database_path = self.path.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;

        for record in &records {
            let media_file_result = transaction.execute(
                "INSERT INTO media_file (
                    path,
                    file_size_bytes,
                    modified_at_unix_seconds,
                    scanned_at_unix_seconds,
                    scan_status
                ) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    record.path,
                    record.file_size_bytes,
                    record.modified_at_unix_seconds,
                    record.scanned_at_unix_seconds,
                    record.status.as_storage_value(),
                ],
            );

            let media_file_id = match media_file_result {
                Ok(_) => transaction.last_insert_rowid(),
                Err(error) => {
                    return Err(map_insert_error(
                        Some(&record.path),
                        record.track.as_ref().map(|track| track.id().as_str()),
                        error,
                    ));
                }
            };

            if let Some(track) = &record.track
                && let Err(error) = transaction.execute(
                    "INSERT INTO track (
                        media_file_id,
                        identity,
                        title,
                        artist,
                        album,
                        duration_ms,
                        track_number
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        media_file_id,
                        track.id().as_str(),
                        track.title(),
                        track.artist(),
                        track.album(),
                        record.duration_millis,
                        record.track_number,
                    ],
                )
            {
                return Err(map_insert_error(None, Some(track.id().as_str()), error));
            }
        }

        transaction
            .commit()
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        Ok(records.len())
    }

    /// Inserts or refreshes all scan records in one atomic transaction.
    ///
    /// A path already present in the database is refreshed in place. Track
    /// rows retain their identity, unchanged metadata is not rewritten, and
    /// a row is removed when the new scan has no usable track metadata.
    /// Track identities remain globally unique, so a conflicting identity
    /// still aborts the whole transaction.
    pub fn upsert_scan_records(&mut self, records: &[LocalScanRecord]) -> Result<usize> {
        self.write_scan(records, None)
    }
    /// Applies a complete scan in one transaction. A failed refresh retains the
    /// previous library, including records which would have been marked missing.
    pub fn replace_scan(&mut self, records: &[LocalScanRecord], at: i64) -> Result<usize> {
        self.write_scan(records, Some(at))
    }
    fn write_scan(
        &mut self,
        records: &[LocalScanRecord],
        replace_at: Option<i64>,
    ) -> Result<usize> {
        let records = records
            .iter()
            .map(prepare_record)
            .collect::<Result<Vec<_>>>()?;

        if records.is_empty() && replace_at.is_none() {
            return Ok(0);
        }
        let missing = if replace_at.is_some() {
            let present: std::collections::HashSet<_> =
                records.iter().map(|record| record.path.as_str()).collect();
            self.list_scan_records()?
                .into_iter()
                .filter(|record| {
                    record.status == ScanStatus::Present
                        && !present.contains(record.path.to_string_lossy().as_ref())
                })
                .map(|record| record.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let database_path = self.path.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;

        if let Some(at) = replace_at {
            for path in missing {
                transaction.execute(
                    "DELETE FROM track WHERE media_file_id = (SELECT id FROM media_file WHERE path = ?1)",
                    params![path],
                ).map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
                transaction.execute(
                    "UPDATE media_file SET scan_status = 'missing', scanned_at_unix_seconds = ?1 WHERE path = ?2",
                    params![at, path],
                ).map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
            }
        }
        for record in &records {
            let media_file_id = transaction
                .query_row(
                    "SELECT id FROM media_file WHERE path = ?1",
                    params![record.path],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;

            let media_file_id = match media_file_id {
                Some(id) => {
                    transaction
                        .execute(
                            "UPDATE media_file
                             SET file_size_bytes = ?1,
                                 modified_at_unix_seconds = ?2,
                                 scanned_at_unix_seconds = ?3,
                                 scan_status = ?4
                             WHERE id = ?5",
                            params![
                                record.file_size_bytes,
                                record.modified_at_unix_seconds,
                                record.scanned_at_unix_seconds,
                                record.status.as_storage_value(),
                                id,
                            ],
                        )
                        .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
                    id
                }
                None => transaction
                    .execute(
                        "INSERT INTO media_file (
                            path,
                            file_size_bytes,
                            modified_at_unix_seconds,
                            scanned_at_unix_seconds,
                            scan_status
                        ) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            record.path,
                            record.file_size_bytes,
                            record.modified_at_unix_seconds,
                            record.scanned_at_unix_seconds,
                            record.status.as_storage_value(),
                        ],
                    )
                    .map(|_| transaction.last_insert_rowid())
                    .map_err(|error| {
                        map_insert_error(
                            Some(&record.path),
                            record.track.as_ref().map(|track| track.id().as_str()),
                            error,
                        )
                    })?,
            };

            if let Some(track) = &record.track {
                transaction
                    .execute(
                        "INSERT INTO track (
                            media_file_id,
                            identity,
                            title,
                            artist,
                            album,
                            duration_ms,
                            track_number
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                        ON CONFLICT(media_file_id) DO UPDATE SET
                            identity = excluded.identity,
                            title = excluded.title,
                            artist = excluded.artist,
                            album = excluded.album,
                            duration_ms = excluded.duration_ms,
                            track_number = excluded.track_number
                        WHERE track.identity IS NOT excluded.identity
                           OR track.title IS NOT excluded.title
                           OR track.artist IS NOT excluded.artist
                           OR track.album IS NOT excluded.album
                           OR track.duration_ms IS NOT excluded.duration_ms
                           OR track.track_number IS NOT excluded.track_number",
                        params![
                            media_file_id,
                            track.id().as_str(),
                            track.title(),
                            track.artist(),
                            track.album(),
                            record.duration_millis,
                            record.track_number,
                        ],
                    )
                    .map_err(|error| map_insert_error(None, Some(track.id().as_str()), error))?;
            } else {
                transaction
                    .execute(
                        "DELETE FROM track WHERE media_file_id = ?1",
                        params![media_file_id],
                    )
                    .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
            }
        }

        transaction
            .commit()
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        Ok(records.len())
    }

    /// Marks previously present records as missing before a new scan is saved.
    ///
    /// Track metadata is removed for records that are no longer present. The
    /// operation is atomic so a failed scan can leave the previous library
    /// state untouched by simply skipping this call.
    pub fn mark_present_records_missing(&mut self, scanned_at_unix_seconds: i64) -> Result<usize> {
        let database_path = self.path.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        let changed = Self::mark_missing(
            &transaction,
            database_path.as_deref(),
            scanned_at_unix_seconds,
        )?;
        transaction
            .commit()
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        Ok(changed)
    }

    fn mark_missing(
        transaction: &rusqlite::Transaction<'_>,
        path: Option<&Path>,
        scanned_at_unix_seconds: i64,
    ) -> Result<usize> {
        let changed = transaction
            .execute(
                "UPDATE media_file
                 SET scan_status = 'missing', scanned_at_unix_seconds = ?1
                 WHERE scan_status = 'present'",
                params![scanned_at_unix_seconds],
            )
            .map_err(|error| map_sqlite_error(path, error))?;
        transaction
            .execute(
                "DELETE FROM track
                 WHERE media_file_id IN (
                     SELECT id FROM media_file WHERE scan_status = 'missing'
                 )",
                [],
            )
            .map_err(|error| map_sqlite_error(path, error))?;
        Ok(changed)
    }

    /// Finds one scan record by path after applying the same normalization used on insert.
    pub fn find_scan_record(&self, path: impl AsRef<Path>) -> Result<Option<LocalScanRecord>> {
        let path = normalize_path(path.as_ref())?;
        let mut statement = self
            .connection
            .prepare(FIND_SCAN_RECORD_SQL)
            .map_err(|error| self.map_sqlite(error))?;
        let mut rows = statement
            .query(params![path.to_string_lossy().as_ref()])
            .map_err(|error| self.map_sqlite(error))?;

        match rows.next().map_err(|error| self.map_sqlite(error))? {
            Some(row) => decode_scan_record(row, self.path.as_deref()).map(Some),
            None => Ok(None),
        }
    }

    /// Returns all scan records in deterministic normalized-path order.
    pub fn list_scan_records(&self) -> Result<Vec<LocalScanRecord>> {
        self.ordered_scan_records("media_file.path COLLATE BINARY")
    }

    /// 按首次导入顺序倒序读取，刷新已有路径的元数据不会改变顺序。
    pub fn list_imported_records(&self) -> Result<Vec<LocalScanRecord>> {
        self.ordered_scan_records("media_file.id DESC")
    }

    fn ordered_scan_records(&self, order: &str) -> Result<Vec<LocalScanRecord>> {
        let mut statement = self
            .connection
            .prepare(&format!("{LIST_SCAN_RECORDS_SQL} ORDER BY {order}"))
            .map_err(|error| self.map_sqlite(error))?;
        let mut rows = statement
            .query([])
            .map_err(|error| self.map_sqlite(error))?;
        let mut records = Vec::new();

        while let Some(row) = rows.next().map_err(|error| self.map_sqlite(error))? {
            records.push(decode_scan_record(row, self.path.as_deref())?);
        }
        Ok(records)
    }

    /// Saves a playlist and its ordered items in one transaction.
    pub fn save_playlist(&mut self, playlist: &Playlist) -> Result<()> {
        self.write_playlist(playlist, false, None, &[])
    }
    /// Creates a playlist without replacing an existing identity, including
    /// when another instance already saved the same name.
    pub fn create_playlist(&mut self, playlist: &Playlist) -> Result<()> {
        self.write_playlist(playlist, true, None, &[])
    }
    /// Atomically edits a specific playlist revision. Repeated songs are compared
    /// in order so a stale drag or removal cannot target a different occurrence.
    pub fn replace_playlist(
        &mut self,
        expected: &Playlist,
        changed: &Playlist,
        metadata: &[Track],
    ) -> Result<()> {
        if expected.id() != changed.id() {
            return Err(Error::InvalidRecord {
                message: "歌单标识不一致".into(),
            });
        }
        self.write_playlist(changed, false, Some(expected), metadata)
    }
    /// Save the user's playlist and all available track display metadata together.
    pub fn save_playlist_snapshot(
        &mut self,
        playlist: &Playlist,
        metadata: &[Track],
        create: bool,
    ) -> Result<()> {
        self.write_playlist(playlist, create, None, metadata)
    }
    fn write_playlist(
        &mut self,
        playlist: &Playlist,
        create: bool,
        expected: Option<&Playlist>,
        metadata: &[Track],
    ) -> Result<()> {
        let database_path = self.path.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        let err = |e| map_sqlite_error(database_path.as_deref(), e);
        if let Some(expected) = expected {
            let stored: Option<String> = transaction
                .query_row(
                    "SELECT name FROM playlist WHERE identity=?1",
                    [expected.id().as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            let ids=transaction.prepare("SELECT track_identity FROM playlist_item WHERE playlist_id=(SELECT id FROM playlist WHERE identity=?1) ORDER BY position").map_err(err)?.query_map([expected.id().as_str()],|r|r.get::<_,String>(0)).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            if stored.as_deref() != Some(expected.name())
                || !ids
                    .iter()
                    .map(String::as_str)
                    .eq(expected.items().iter().map(|i| i.track_id().as_str()))
            {
                return Err(Error::InvalidRecord {
                    message: "歌单已改变，请刷新后重试".into(),
                });
            }
        }
        if (create || expected.is_some())
            && transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM playlist WHERE name=?1 AND identity<>?2)",
                    params![playlist.name(), playlist.id().as_str()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(err)?
        {
            return Err(Error::InvalidRecord {
                message: "同名歌单已存在".into(),
            });
        }
        let sql = if create {
            "INSERT OR IGNORE INTO playlist(identity,name) VALUES(?1,?2)"
        } else {
            "INSERT INTO playlist(identity,name) VALUES(?1,?2) ON CONFLICT(identity) DO UPDATE SET name=excluded.name"
        };
        let changed = transaction
            .execute(sql, params![playlist.id().as_str(), playlist.name()])
            .map_err(|e| map_sqlite_error(database_path.as_deref(), e))?;
        if changed == 0 {
            return Err(Error::InvalidRecord {
                message: "同名歌单已存在".into(),
            });
        }
        let playlist_id: i64 = transaction
            .query_row(
                "SELECT id FROM playlist WHERE identity = ?1",
                params![playlist.id().as_str()],
                |row| row.get(0),
            )
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        transaction
            .execute(
                "DELETE FROM playlist_item WHERE playlist_id = ?1",
                params![playlist_id],
            )
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        for (position, item) in playlist.items().iter().enumerate() {
            transaction
                .execute(
                    "INSERT INTO playlist_item (playlist_id, position, track_identity)
                     VALUES (?1, ?2, ?3)",
                    params![playlist_id, position as i64, item.track_id().as_str()],
                )
                .map_err(|error| map_sqlite_error(database_path.as_deref(), error))?;
        }
        listening::save_display(&transaction, metadata).map_err(err)?;
        transaction
            .commit()
            .map_err(|error| map_sqlite_error(database_path.as_deref(), error))
    }

    /// Loads a playlist and its persisted item order.
    pub fn find_playlist(&self, id: &PlaylistId) -> Result<Option<Playlist>> {
        let row = self
            .connection
            .query_row(
                "SELECT id, name FROM playlist WHERE identity = ?1",
                params![id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|error| self.map_sqlite(error))?;
        let Some((_database_id, name)) = row else {
            return Ok(None);
        };
        let mut statement = self
            .connection
            .prepare(
                "SELECT track_identity FROM playlist_item
                 WHERE playlist_id = (SELECT id FROM playlist WHERE identity = ?1)
                 ORDER BY position",
            )
            .map_err(|error| self.map_sqlite(error))?;
        let items = statement
            .query_map(params![id.as_str()], |row| row.get::<_, String>(0))
            .map_err(|error| self.map_sqlite(error))?
            .map(|value| {
                value
                    .map_err(|error| self.map_sqlite(error))
                    .and_then(|identity| {
                        TrackId::new(identity)
                            .map(PlaylistItem::new)
                            .map_err(|error| Error::InvalidRecord {
                                message: error.to_string(),
                            })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        Playlist::from_items(id.clone(), name, items)
            .map(Some)
            .map_err(|error| Error::InvalidRecord {
                message: error.to_string(),
            })
    }

    fn initialize(mut connection: Connection, path: Option<PathBuf>) -> Result<Self> {
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| map_sqlite_error(path.as_deref(), error))?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|error| map_sqlite_error(path.as_deref(), error))?;

        let foreign_keys: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(|error| map_sqlite_error(path.as_deref(), error))?;
        if foreign_keys != 1 {
            return Err(Error::InvalidRecord {
                message: "SQLite foreign-key enforcement could not be enabled".to_owned(),
            });
        }

        check_integrity(&connection, path.as_deref())?;

        let err = |e| map_sqlite_error(path.as_deref(), e);
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(err)?;
        if version > SCHEMA_VERSION {
            return Err(Error::UnsupportedSchemaVersion {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        if version == 0 {
            tx.execute_batch(SCHEMA_SQL).map_err(err)?;
        }
        if version < 2 {
            tx.execute_batch(PLAYLIST_SCHEMA_SQL).map_err(err)?;
        }
        if version < 3 {
            tx.execute_batch(listening::SCHEMA).map_err(err)?;
        }
        if version < 4 {
            tx.execute_batch(listening::DISPLAY_SCHEMA).map_err(err)?;
        }
        if version < 5 {
            tx.execute_batch(search_history::SCHEMA).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        verify_schema(&connection, path.as_deref())?;
        Ok(Self { connection, path })
    }

    fn map_sqlite(&self, error: rusqlite::Error) -> Error {
        map_sqlite_error(self.path.as_deref(), error)
    }
}

#[derive(Debug)]
struct PreparedScanRecord {
    path: String,
    status: ScanStatus,
    file_size_bytes: Option<i64>,
    modified_at_unix_seconds: Option<i64>,
    scanned_at_unix_seconds: i64,
    track: Option<Track>,
    track_number: Option<i64>,
    duration_millis: Option<i64>,
}

fn prepare_record(record: &LocalScanRecord) -> Result<PreparedScanRecord> {
    let path = normalize_path(record.path())?;
    let file_size_bytes = record
        .file_size_bytes()
        .map(i64::try_from)
        .transpose()
        .map_err(|_| Error::InvalidRecord {
            message: "file size exceeds SQLite's signed integer range".to_owned(),
        })?;
    let track_number = record
        .track_number()
        .map(i64::try_from)
        .transpose()
        .map_err(|_| Error::InvalidRecord {
            message: "track number exceeds SQLite's signed integer range".to_owned(),
        })?;
    if track_number == Some(0) {
        return Err(Error::InvalidRecord {
            message: "track number must be one-based".to_owned(),
        });
    }

    let duration_millis = record
        .track()
        .and_then(Track::duration)
        .map(|duration| i64::try_from(duration.as_millis()))
        .transpose()
        .map_err(|_| Error::InvalidRecord {
            message: "track duration exceeds SQLite's signed integer range".to_owned(),
        })?;

    Ok(PreparedScanRecord {
        path: path_to_string(&path)?,
        status: record.status(),
        file_size_bytes,
        modified_at_unix_seconds: record.modified_at_unix_seconds(),
        scanned_at_unix_seconds: record.scanned_at_unix_seconds(),
        track: record.track().cloned(),
        track_number,
        duration_millis,
    })
}

fn decode_scan_record(row: &Row<'_>, database_path: Option<&Path>) -> Result<LocalScanRecord> {
    let path: String = row
        .get(0)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let file_size_bytes: Option<i64> = row
        .get(1)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let modified_at_unix_seconds: Option<i64> = row
        .get(2)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let scanned_at_unix_seconds: i64 = row
        .get(3)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let status_value: String = row
        .get(4)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let status =
        ScanStatus::from_storage_value(&status_value).ok_or_else(|| Error::InvalidRecord {
            message: format!("stored scan status is invalid: {status_value}"),
        })?;

    let file_size_bytes = file_size_bytes
        .map(u64::try_from)
        .transpose()
        .map_err(|_| Error::InvalidRecord {
            message: "stored file size is negative".to_owned(),
        })?;

    let identity: Option<String> = row
        .get(5)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let title: Option<String> = row
        .get(6)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let artist: Option<String> = row
        .get(7)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let album: Option<String> = row
        .get(8)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let duration_millis: Option<i64> = row
        .get(9)
        .map_err(|error| map_sqlite_error(database_path, error))?;
    let track_number: Option<i64> = row
        .get(10)
        .map_err(|error| map_sqlite_error(database_path, error))?;

    let track = match (identity, title) {
        (None, None) => None,
        (Some(identity), Some(title)) => {
            let id = TrackId::new(identity).map_err(|error| Error::InvalidRecord {
                message: format!("stored track identity is invalid: {error}"),
            })?;
            let track = Track::new(id, title).map_err(|error| Error::InvalidRecord {
                message: format!("stored track title is invalid: {error}"),
            })?;
            let duration = duration_millis
                .map(u64::try_from)
                .transpose()
                .map_err(|_| Error::InvalidRecord {
                    message: "stored track duration is negative".to_owned(),
                })?
                .map(Duration::from_millis);
            Some(track.with_metadata(artist, album, duration))
        }
        _ => {
            return Err(Error::InvalidRecord {
                message: "stored track row has incomplete identity or title".to_owned(),
            });
        }
    };

    let track_number =
        track_number
            .map(u32::try_from)
            .transpose()
            .map_err(|_| Error::InvalidRecord {
                message: "stored track number is outside the supported range".to_owned(),
            })?;
    if track_number == Some(0) {
        return Err(Error::InvalidRecord {
            message: "stored track number is not one-based".to_owned(),
        });
    }

    Ok(LocalScanRecord {
        path: PathBuf::from(path),
        status,
        file_size_bytes,
        modified_at_unix_seconds,
        scanned_at_unix_seconds,
        track,
        track_number,
    })
}

fn check_integrity(connection: &Connection, path: Option<&Path>) -> Result<()> {
    let result: String = connection
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|error| map_sqlite_error(path, error))?;
    if result != "ok" {
        return Err(Error::DatabaseCorrupt {
            path: database_path(path),
            message: format!("SQLite quick_check returned {result}"),
        });
    }
    Ok(())
}

fn verify_schema(connection: &Connection, path: Option<&Path>) -> Result<()> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table'
               AND name IN ('schema_migration', 'media_file', 'track', 'playlist', 'playlist_item', 'listening_session', 'session_item', 'recent_track', 'saved_track', 'lyric_override', 'recent_search')",
        )
        .map_err(|error| map_sqlite_error(path, error))?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| map_sqlite_error(path, error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| map_sqlite_error(path, error))?;

    if names.len() != 11 {
        return Err(Error::DatabaseCorrupt {
            path: database_path(path),
            message: "required persistence tables are missing".to_owned(),
        });
    }
    Ok(())
}

fn map_insert_error(path: Option<&str>, identity: Option<&str>, error: rusqlite::Error) -> Error {
    if error.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) {
        let message = error.to_string();
        if message.contains("media_file.path")
            && let Some(path) = path
        {
            return Error::DuplicateMediaPath {
                path: PathBuf::from(path),
            };
        }
        if message.contains("track.identity")
            && let Some(identity) = identity
        {
            return Error::DuplicateTrackIdentity {
                identity: identity.to_owned(),
            };
        }
    }
    Error::Sqlite { source: error }
}

fn map_sqlite_error(path: Option<&Path>, error: rusqlite::Error) -> Error {
    let is_corrupt = matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    );
    if is_corrupt {
        return Error::DatabaseCorrupt {
            path: database_path(path),
            message: error.to_string(),
        };
    }
    Error::Sqlite { source: error }
}

fn database_path(path: Option<&Path>) -> PathBuf {
    path.map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(":memory:"))
}

fn create_parent_directories(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|source| Error::Io { source })?;
    }
    Ok(())
}

/// 将本地路径转为资料库使用的绝对路径，消除 `.` 和 `..`，保留文件位置。
/// 文件入口应使用同一规范化结果构造曲目身份，保证重复打开时更新原条目。
pub fn normalize_path(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(Error::InvalidPath {
            path: path.to_path_buf(),
        });
    }

    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| Error::Io { source })?
            .join(path)
    };

    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(value) => normalized.push(value),
        }
    }

    if normalized.as_os_str().is_empty() {
        return Err(Error::InvalidPath {
            path: path.to_path_buf(),
        });
    }
    let _ = path_to_string(&normalized)?;
    Ok(normalized)
}

fn path_to_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::InvalidPath {
            path: path.to_path_buf(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(identity: &str) -> Track {
        Track::new(TrackId::new(identity).expect("valid track id"), "Example").expect("valid track")
    }

    #[test]
    fn normalizes_relative_paths_without_resolving_filesystem_links() {
        let normalized =
            normalize_path(Path::new("./music/../song.flac")).expect("normalized path");
        assert!(normalized.is_absolute());
        assert!(normalized.ends_with("song.flac"));
    }

    #[test]
    fn initializes_schema_and_enables_foreign_keys() {
        let database = Database::open_in_memory().expect("database initializes");
        assert_eq!(
            database.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        assert!(database.foreign_keys_enabled().expect("foreign keys"));

        let tables: Vec<String> = database
            .connection
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' ORDER BY name",
            )
            .expect("prepare table query")
            .query_map([], |row| row.get(0))
            .expect("query tables")
            .collect::<std::result::Result<_, _>>()
            .expect("read tables");
        assert_eq!(
            tables,
            vec![
                "listening_session",
                "lyric_override",
                "media_file",
                "playlist",
                "playlist_item",
                "recent_search",
                "recent_track",
                "saved_track",
                "schema_migration",
                "session_item",
                "track"
            ]
        );
    }

    #[test]
    fn inserts_a_record_with_optional_track_metadata() {
        let mut database = Database::open_in_memory().expect("database initializes");
        let record = LocalScanRecord::new("music/song.flac", ScanStatus::Present, 100)
            .expect("valid record")
            .with_file_metadata(42, Some(90))
            .with_track(track("local:song").with_metadata(
                Some("Artist".to_owned()),
                Some("Album".to_owned()),
                Some(Duration::from_secs(3)),
            ))
            .with_track_number(1);

        database.save_scan_record(&record).expect("record saves");
        let loaded = database
            .find_scan_record(record.path())
            .expect("query succeeds")
            .expect("record exists");
        assert_eq!(loaded, record);
    }
}
