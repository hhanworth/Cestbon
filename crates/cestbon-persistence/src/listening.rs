use super::{Database, Error, Result, map_sqlite_error};
use cestbon_domain::{Playlist, PlaylistId, RepeatMode, Track, TrackId};
use rusqlite::{OptionalExtension, params};

pub(super) const SCHEMA:&str = "
CREATE TABLE listening_session(id INTEGER PRIMARY KEY CHECK(id=1), selected INTEGER CHECK(selected>=0), repeat_mode TEXT NOT NULL CHECK(repeat_mode IN ('off','all','one')));
CREATE TABLE session_item(position INTEGER PRIMARY KEY, track_identity TEXT NOT NULL);
CREATE TABLE recent_track(id INTEGER PRIMARY KEY, track_identity TEXT NOT NULL UNIQUE);
INSERT INTO schema_migration(version) VALUES (3); PRAGMA user_version=3;";
pub(super) const DISPLAY_SCHEMA:&str="
CREATE TABLE saved_track(identity TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT, album TEXT, duration_ms INTEGER CHECK(duration_ms>=0));
CREATE TABLE lyric_override(track_identity TEXT PRIMARY KEY, path TEXT NOT NULL);
INSERT INTO schema_migration(version) VALUES(4); PRAGMA user_version=4;";
const SAVE_DISPLAY: &str = "INSERT INTO saved_track(identity,title,artist,album,duration_ms) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(identity) DO UPDATE SET title=excluded.title,artist=excluded.artist,album=excluded.album,duration_ms=excluded.duration_ms";
/// Last queue at normal shutdown. Occurrence IDs are scoped to the running player;
/// the selected position disambiguates repeated tracks across restarts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SavedQueue {
    /// Track IDs in playback order.
    pub tracks: Vec<TrackId>,
    /// Cached display metadata; occurrence order belongs to `tracks`.
    pub display: Vec<Track>,
    /// Selected occurrence, or none for an empty queue.
    pub selected: Option<usize>,
    /// Wrap / repeat policy.
    pub repeat: RepeatMode,
}
fn invalid(e: impl ToString) -> Error {
    Error::InvalidRecord {
        message: e.to_string(),
    }
}
pub(super) fn save_display(
    tx: &rusqlite::Transaction<'_>,
    tracks: &[Track],
) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(SAVE_DISPLAY)?;
    for t in tracks {
        stmt.execute(params![
            t.id().as_str(),
            t.title(),
            t.artist(),
            t.album(),
            t.duration()
                .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        ])?;
    }
    Ok(())
}
impl Database {
    /// User-selected lyrics files are associated with track identities, not queue indices.
    pub fn set_lyric_file(&mut self, id: &TrackId, path: &std::path::Path) -> Result<()> {
        self.connection
            .execute(
                "INSERT OR REPLACE INTO lyric_override VALUES(?1,?2)",
                params![id.as_str(), super::path_to_string(path)?],
            )
            .map_err(|e| self.map_sqlite(e))?;
        Ok(())
    }
    /// Restores automatic lyrics selection for the specified track.
    pub fn clear_lyric_file(&mut self, id: &TrackId) -> Result<()> {
        self.connection
            .execute(
                "DELETE FROM lyric_override WHERE track_identity = ?1",
                [id.as_str()],
            )
            .map_err(|e| self.map_sqlite(e))?;
        Ok(())
    }
    /// Read file selections on the storage worker before opening a queue.
    pub fn lyric_files(&self) -> Result<std::collections::HashMap<TrackId, std::path::PathBuf>> {
        let err = |e| self.map_sqlite(e);
        self.connection
            .prepare("SELECT track_identity,path FROM lyric_override")
            .map_err(err)?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(err)?
            .map(|r| {
                let (id, p) = r.map_err(err)?;
                Ok((TrackId::new(id).map_err(invalid)?, p.into()))
            })
            .collect()
    }
    /// Rehydrate queue, playlist and recent display data without any provider request.
    pub fn saved_tracks(&self) -> Result<Vec<Track>> {
        let err = |e| self.map_sqlite(e);
        self.connection
            .prepare(
                "SELECT identity,title,artist,album,duration_ms FROM saved_track ORDER BY identity",
            )
            .map_err(err)?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })
            .map_err(err)?
            .map(|r| {
                let (id, title, artist, album, ms) = r.map_err(err)?;
                Ok(Track::new(TrackId::new(id).map_err(invalid)?, title)
                    .map_err(invalid)?
                    .with_metadata(
                        artist,
                        album,
                        ms.map(u64::try_from)
                            .transpose()
                            .map_err(invalid)?
                            .map(std::time::Duration::from_millis),
                    ))
            })
            .collect()
    }
    /// Saves all occurrences and the selection atomically, including an explicitly empty queue.
    pub fn save_queue(&mut self, queue: &SavedQueue) -> Result<()> {
        if queue.selected.is_some_and(|i| i >= queue.tracks.len())
            || (queue.selected.is_none() && !queue.tracks.is_empty())
        {
            return Err(invalid("invalid queue selection"));
        }
        let path = self.path.as_deref();
        let err = |e| map_sqlite_error(path, e);
        let tx = self.connection.transaction().map_err(err)?;
        tx.execute(
            "INSERT OR REPLACE INTO listening_session VALUES(1,?1,?2)",
            params![
                queue.selected.map(|i| i as i64),
                match queue.repeat {
                    RepeatMode::Off => "off",
                    RepeatMode::One => "one",
                    RepeatMode::All => "all",
                }
            ],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM session_item", []).map_err(err)?;
        {
            let mut stmt = tx
                .prepare("INSERT INTO session_item VALUES(?1,?2)")
                .map_err(err)?;
            for (i, id) in queue.tracks.iter().enumerate() {
                stmt.execute(params![i as i64, id.as_str()]).map_err(err)?;
            }
        }
        save_display(&tx, &queue.display).map_err(err)?;
        tx.execute("DELETE FROM saved_track WHERE identity NOT IN (SELECT track_identity FROM session_item UNION SELECT track_identity FROM playlist_item UNION SELECT track_identity FROM recent_track)",[]).map_err(err)?;
        tx.commit().map_err(err)
    }
    /// `None` means no saved session, distinct from a saved empty queue.
    pub fn load_queue(&self) -> Result<Option<SavedQueue>> {
        let Some((selected, mode)) = self
            .connection
            .query_row(
                "SELECT selected,repeat_mode FROM listening_session WHERE id=1",
                [],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| self.map_sqlite(e))?
        else {
            return Ok(None);
        };
        let repeat = match mode.as_str() {
            "off" => RepeatMode::Off,
            "one" => RepeatMode::One,
            "all" => RepeatMode::All,
            _ => return Err(invalid("invalid stored repeat mode")),
        };
        Ok(Some(SavedQueue {
            display: self.saved_tracks()?,
            selected: selected.map(usize::try_from).transpose().map_err(invalid)?,
            repeat,
            tracks: self
                .read_track_ids("SELECT track_identity FROM session_item ORDER BY position")?,
        }))
    }
    fn read_track_ids(&self, sql: &str) -> Result<Vec<TrackId>> {
        self.connection
            .prepare(sql)
            .map_err(|e| self.map_sqlite(e))?
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| self.map_sqlite(e))?
            .map(|v| TrackId::new(v.map_err(|e| self.map_sqlite(e))?).map_err(invalid))
            .collect()
    }
    /// Records a successful playback start. Only the 100 most recently played distinct tracks are kept.
    pub fn remember_track(&mut self, id: &TrackId) -> Result<()> {
        let path = self.path.as_deref();
        let err = |e| map_sqlite_error(path, e);
        let tx = self.connection.transaction().map_err(err)?;
        tx.execute(
            "INSERT OR REPLACE INTO recent_track(track_identity) VALUES(?1)",
            [id.as_str()],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM recent_track WHERE id IN (SELECT id FROM recent_track ORDER BY id DESC LIMIT -1 OFFSET 100)",[]).map_err(err)?;
        tx.commit().map_err(err)
    }
    /// 清空最近播放历史，保留曲目元数据、歌单、队列及其他持久数据。
    pub fn clear_recent_tracks(&mut self) -> Result<()> {
        self.connection
            .execute("DELETE FROM recent_track", [])
            .map_err(|e| self.map_sqlite(e))?;
        Ok(())
    }
    /// Most recently played track first.
    pub fn recent_tracks(&self) -> Result<Vec<TrackId>> {
        self.read_track_ids("SELECT track_identity FROM recent_track ORDER BY id DESC")
    }
    /// Returns local playlists and their ordered items; empty playlists are preserved.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut stmt=self.connection.prepare("SELECT p.identity,p.name,i.track_identity FROM playlist p LEFT JOIN playlist_item i ON p.id=i.playlist_id ORDER BY p.id,i.position").map_err(|e|self.map_sqlite(e))?;
        let mut rows = stmt.query([]).map_err(|e| self.map_sqlite(e))?;
        let mut lists = Vec::<Playlist>::new();
        while let Some(r) = rows.next().map_err(|e| self.map_sqlite(e))? {
            let id: String = r.get(0).map_err(|e| self.map_sqlite(e))?;
            if lists.last().is_none_or(|p| p.id().as_str() != id) {
                let name: String = r.get(1).map_err(|e| self.map_sqlite(e))?;
                lists.push(
                    Playlist::new(PlaylistId::new(id).map_err(invalid)?, name).map_err(invalid)?,
                );
            }
            if let Some(id) = r
                .get::<_, Option<String>>(2)
                .map_err(|e| self.map_sqlite(e))?
            {
                lists
                    .last_mut()
                    .expect("playlist for row")
                    .push(TrackId::new(id).map_err(invalid)?);
            }
        }
        Ok(lists)
    }
    /// Deletes one playlist and its items. Does not delete media or mutate the active queue.
    pub fn delete_playlist(&mut self, id: &PlaylistId) -> Result<()> {
        self.connection
            .execute("DELETE FROM playlist WHERE identity=?1", [id.as_str()])
            .map_err(|e| self.map_sqlite(e))?;
        Ok(())
    }
}
