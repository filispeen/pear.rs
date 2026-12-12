use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use jiff::Timestamp;
use pear_core::{
    Album, AlbumId, LikeStatus, PlaybackQueue, Playlist, PlaylistId, PlaylistSummary, Track,
    TrackId,
};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use tracing::{debug, info};
use uuid::Uuid;

use crate::error::{StorageError, StorageResult};

/// Current SQLite schema version (`PRAGMA user_version`).
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

/// Track playback history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub track: Track,
    pub played_at: Timestamp,
    pub played_ms: u64,
}

/// Persisted playback queue state for restoring after restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQueueState {
    pub queue: PlaybackQueue,
    pub position_ms: u64,
    pub updated_at: Timestamp,
}

/// Queued scrobble awaiting delivery to Last.fm or ListenBrainz.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingScrobble {
    pub id: i64,
    pub track: Track,
    pub started_at_ms: i64,
    pub attempts: u32,
    pub last_error: Option<String>,
}

/// Thread-safe interface to the local SQLite database (WAL mode).
///
/// All methods are synchronous and must be called from background `tokio::task::spawn_blocking`
/// (never from the GPUI UI thread).
#[derive(Clone)]
pub struct StorageDb {
    conn: Arc<Mutex<Connection>>,
}

impl StorageDb {
    /// Opens or creates the SQLite database file in WAL mode and runs migrations.
    pub fn open(path: impl AsRef<Path>) -> StorageResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        configure_connection(&conn, true)?;
        apply_migrations(&mut conn)?;
        info!(path = %path.display(), schema_version = CURRENT_SCHEMA_VERSION, "opened SQLite storage");
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Opens an isolated in-memory database for tests.
    pub fn open_in_memory() -> StorageResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure_connection(&conn, false)?;
        apply_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the current schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> StorageResult<u32> {
        let conn = self.lock();
        let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        Ok(version)
    }

    /// Returns the active SQLite journal mode (for example `"wal"` for file-backed DBs).
    pub fn journal_mode(&self) -> StorageResult<String> {
        let conn = self.lock();
        let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    // Metadata cache

    pub fn upsert_track(&self, track: &Track) -> StorageResult<()> {
        let json = serde_json::to_string(track)?;
        let now_ms = Timestamp::now().as_millisecond();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO tracks_cache (id, json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json, updated_at_ms = excluded.updated_at_ms",
            params![track.id.as_str(), json, now_ms],
        )?;
        Ok(())
    }

    pub fn get_track(&self, id: &TrackId) -> StorageResult<Option<Track>> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT json FROM tracks_cache WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StorageError::from))
            .transpose()
    }

    pub fn upsert_album(&self, album: &Album) -> StorageResult<()> {
        let json = serde_json::to_string(album)?;
        let now_ms = Timestamp::now().as_millisecond();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO albums_cache (id, json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json, updated_at_ms = excluded.updated_at_ms",
            params![album.id.as_str(), json, now_ms],
        )?;
        Ok(())
    }

    pub fn get_album(&self, id: &AlbumId) -> StorageResult<Option<Album>> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT json FROM albums_cache WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StorageError::from))
            .transpose()
    }

    pub fn upsert_playlist_cache(&self, playlist: &Playlist) -> StorageResult<()> {
        let json = serde_json::to_string(playlist)?;
        let now_ms = Timestamp::now().as_millisecond();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO playlists_cache (id, json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json, updated_at_ms = excluded.updated_at_ms",
            params![playlist.id.as_str(), json, now_ms],
        )?;
        Ok(())
    }

    pub fn get_playlist_cache(&self, id: &PlaylistId) -> StorageResult<Option<Playlist>> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT json FROM playlists_cache WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StorageError::from))
            .transpose()
    }

    /// Removes stale metadata cache entries older than `max_age_secs`.
    pub fn prune_metadata_cache(&self, max_age_secs: i64) -> StorageResult<usize> {
        let cutoff_ms = Timestamp::now()
            .as_millisecond()
            .saturating_sub(max_age_secs.max(0).saturating_mul(1_000));
        let conn = self.lock();
        let mut deleted = 0usize;
        deleted += conn.execute(
            "DELETE FROM tracks_cache WHERE updated_at_ms < ?1",
            params![cutoff_ms],
        )?;
        deleted += conn.execute(
            "DELETE FROM albums_cache WHERE updated_at_ms < ?1",
            params![cutoff_ms],
        )?;
        deleted += conn.execute(
            "DELETE FROM playlists_cache WHERE updated_at_ms < ?1",
            params![cutoff_ms],
        )?;
        Ok(deleted)
    }

    // Local playlists

    /// Creates a new local playlist in SQLite.
    pub fn create_local_playlist(
        &self,
        title: &str,
        description: Option<&str>,
    ) -> StorageResult<Playlist> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidData(
                "local playlist title cannot be empty".to_owned(),
            ));
        }
        let id = PlaylistId::new(format!("local:{}", Uuid::new_v4()));
        let now = Timestamp::now();
        let now_ms = now.as_millisecond();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO local_playlists (id, title, description, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.as_str(), trimmed, description, now_ms, now_ms],
        )?;
        Ok(Playlist {
            id,
            title: trimmed.to_owned(),
            author: None,
            description: description.map(str::to_owned),
            thumbnails: Vec::new(),
            track_count: Some(0),
            tracks: Vec::new(),
            is_local: true,
            updated_at: Some(now),
            continuation: None,
        })
    }

    /// Returns all local playlists sorted by last update.
    pub fn list_local_playlists(&self) -> StorageResult<Vec<PlaylistSummary>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT p.id, p.title, COUNT(t.track_id) AS cnt
             FROM local_playlists p
             LEFT JOIN local_playlist_tracks t ON t.playlist_id = p.id
             GROUP BY p.id, p.title, p.updated_at_ms
             ORDER BY p.updated_at_ms DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let title: String = row.get(1)?;
            let cnt: i64 = row.get(2)?;
            Ok(PlaylistSummary {
                id: PlaylistId::new(id),
                title,
                author: None,
                track_count: Some(usize::try_from(cnt).unwrap_or(0)),
                thumbnails: Vec::new(),
                is_local: true,
            })
        })?;
        let mut list = Vec::new();
        for item in rows {
            list.push(item?);
        }
        Ok(list)
    }

    /// Loads a local playlist along with all tracks in saved order.
    pub fn get_local_playlist(&self, id: &PlaylistId) -> StorageResult<Option<Playlist>> {
        let conn = self.lock();
        let meta: Option<(String, Option<String>, i64)> = conn
            .query_row(
                "SELECT title, description, updated_at_ms FROM local_playlists WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((title, description, updated_at_ms)) = meta else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT track_json FROM local_playlist_tracks
             WHERE playlist_id = ?1
             ORDER BY position ASC",
        )?;
        let raw_tracks = stmt.query_map(params![id.as_str()], |row| row.get::<_, String>(0))?;
        let mut tracks = Vec::new();
        for row in raw_tracks {
            let json = row?;
            tracks.push(serde_json::from_str::<Track>(&json)?);
        }

        let thumbnails = tracks
            .first()
            .map(|t| t.thumbnails.clone())
            .unwrap_or_default();
        let updated_at = Timestamp::from_millisecond(updated_at_ms).ok();

        Ok(Some(Playlist {
            id: id.clone(),
            title,
            author: None,
            description,
            thumbnails,
            track_count: Some(tracks.len()),
            tracks,
            is_local: true,
            updated_at,
            continuation: None,
        }))
    }

    /// Renames or updates the description of a local playlist.
    pub fn rename_local_playlist(
        &self,
        id: &PlaylistId,
        title: &str,
        description: Option<&str>,
    ) -> StorageResult<()> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidData(
                "local playlist title cannot be empty".to_owned(),
            ));
        }
        let now_ms = Timestamp::now().as_millisecond();
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE local_playlists SET title = ?1, description = ?2, updated_at_ms = ?3 WHERE id = ?4",
            params![trimmed, description, now_ms, id.as_str()],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound(id.as_str().to_owned()));
        }
        Ok(())
    }

    /// Transactionally moves a track from `from_index` to `to_index` in a local playlist,
    /// preserving contiguous `0..len` positions.
    pub fn move_local_playlist_track(
        &self,
        playlist_id: &PlaylistId,
        from_index: usize,
        to_index: usize,
    ) -> StorageResult<()> {
        let now_ms = Timestamp::now().as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;

        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM local_playlists WHERE id = ?1",
                params![playlist_id.as_str()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Err(StorageError::NotFound(playlist_id.as_str().to_owned()));
        }

        let mut rows: Vec<(String, String, i64)> = {
            let mut stmt = tx.prepare(
                "SELECT track_id, track_json, added_at_ms
                 FROM local_playlist_tracks
                 WHERE playlist_id = ?1
                 ORDER BY position ASC",
            )?;
            let mapped = stmt.query_map(params![playlist_id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            let mut acc = Vec::new();
            for item in mapped {
                acc.push(item?);
            }
            acc
        };

        if from_index >= rows.len() || to_index >= rows.len() {
            return Err(StorageError::InvalidData(format!(
                "playlist track index out of bounds (from={from_index}, to={to_index}, len={})",
                rows.len()
            )));
        }
        if from_index == to_index {
            return Ok(());
        }

        let moved = rows.remove(from_index);
        rows.insert(to_index, moved);

        tx.execute(
            "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.as_str()],
        )?;
        for (idx, (track_id, track_json, added_at_ms)) in rows.into_iter().enumerate() {
            let pos = i64::try_from(idx)
                .map_err(|_| StorageError::InvalidData("playlist index overflow".to_owned()))?;
            tx.execute(
                "INSERT INTO local_playlist_tracks (playlist_id, position, track_id, track_json, added_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![playlist_id.as_str(), pos, track_id, track_json, added_at_ms],
            )?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, playlist_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a local playlist (cascading to all its tracks).
    pub fn delete_local_playlist(&self, id: &PlaylistId) -> StorageResult<bool> {
        let conn = self.lock();
        let changed = conn.execute(
            "DELETE FROM local_playlists WHERE id = ?1",
            params![id.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Appends a track to the end of a local playlist.
    pub fn add_track_to_local_playlist(
        &self,
        playlist_id: &PlaylistId,
        track: &Track,
    ) -> StorageResult<()> {
        let track_json = serde_json::to_string(track)?;
        let now_ms = Timestamp::now().as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM local_playlists WHERE id = ?1",
                params![playlist_id.as_str()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Err(StorageError::NotFound(playlist_id.as_str().to_owned()));
        }

        let next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM local_playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.as_str()],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO local_playlist_tracks (playlist_id, position, track_id, track_json, added_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![playlist_id.as_str(), next_pos, track.id.as_str(), track_json, now_ms],
        )?;
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, playlist_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically creates a local playlist and inserts all initial tracks in one transaction.
    pub fn create_local_playlist_with_tracks(
        &self,
        title: &str,
        description: Option<&str>,
        tracks: &[Track],
    ) -> StorageResult<Playlist> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidData(
                "local playlist title cannot be empty".to_owned(),
            ));
        }
        let id = PlaylistId::new(format!("local:{}", Uuid::new_v4()));
        let now = Timestamp::now();
        let now_ms = now.as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO local_playlists (id, title, description, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.as_str(), trimmed, description, now_ms, now_ms],
        )?;
        for (idx, track) in tracks.iter().enumerate() {
            let pos = i64::try_from(idx)
                .map_err(|_| StorageError::InvalidData("playlist index overflow".to_owned()))?;
            let track_json = serde_json::to_string(track)?;
            tx.execute(
                "INSERT INTO local_playlist_tracks (playlist_id, position, track_id, track_json, added_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id.as_str(), pos, track.id.as_str(), track_json, now_ms],
            )?;
        }
        tx.commit()?;
        let thumbnails = tracks
            .first()
            .map(|t| t.thumbnails.clone())
            .unwrap_or_default();
        Ok(Playlist {
            id,
            title: trimmed.to_owned(),
            author: None,
            description: description.map(str::to_owned),
            thumbnails,
            track_count: Some(tracks.len()),
            tracks: tracks.to_vec(),
            is_local: true,
            updated_at: Some(now),
            continuation: None,
        })
    }

    /// Atomically appends multiple tracks to a local playlist in a single transaction.
    pub fn add_tracks_to_local_playlist(
        &self,
        playlist_id: &PlaylistId,
        tracks: &[Track],
    ) -> StorageResult<()> {
        if tracks.is_empty() {
            return Ok(());
        }
        let now_ms = Timestamp::now().as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM local_playlists WHERE id = ?1",
                params![playlist_id.as_str()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Err(StorageError::NotFound(playlist_id.as_str().to_owned()));
        }
        let start_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM local_playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.as_str()],
            |row| row.get(0),
        )?;
        for (offset, track) in tracks.iter().enumerate() {
            let next_pos = start_pos
                + i64::try_from(offset)
                    .map_err(|_| StorageError::InvalidData("playlist offset overflow".to_owned()))?;
            let track_json = serde_json::to_string(track)?;
            tx.execute(
                "INSERT INTO local_playlist_tracks (playlist_id, position, track_id, track_json, added_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![playlist_id.as_str(), next_pos, track.id.as_str(), track_json, now_ms],
            )?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, playlist_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically removes a track matching `track_id` (preferring `preferred_pos` if it matches)
    /// from a local playlist and compacts indices inside a single transaction.
    pub fn remove_track_from_local_playlist_matching(
        &self,
        playlist_id: &PlaylistId,
        track_id: &TrackId,
        preferred_pos: Option<usize>,
    ) -> StorageResult<()> {
        let now_ms = Timestamp::now().as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM local_playlists WHERE id = ?1",
                params![playlist_id.as_str()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Err(StorageError::NotFound(playlist_id.as_str().to_owned()));
        }
        let target_pos: Option<i64> = if let Some(pref) = preferred_pos
            && let Ok(pref_i64) = i64::try_from(pref)
        {
            tx.query_row(
                "SELECT position FROM local_playlist_tracks
                 WHERE playlist_id = ?1 AND position = ?2 AND track_id = ?3",
                params![playlist_id.as_str(), pref_i64, track_id.as_str()],
                |row| row.get(0),
            )
            .optional()?
        } else {
            None
        };
        let pos_i64 = match target_pos {
            Some(p) => p,
            None => tx
                .query_row(
                    "SELECT position FROM local_playlist_tracks
                     WHERE playlist_id = ?1 AND track_id = ?2
                     ORDER BY position ASC LIMIT 1",
                    params![playlist_id.as_str(), track_id.as_str()],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| StorageError::NotFound(track_id.as_str().to_owned()))?,
        };

        tx.execute(
            "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id.as_str(), pos_i64],
        )?;

        let mut remaining_positions = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT position FROM local_playlist_tracks
                 WHERE playlist_id = ?1 AND position > ?2
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map(params![playlist_id.as_str(), pos_i64], |row| {
                row.get::<_, i64>(0)
            })?;
            for row in rows {
                remaining_positions.push(row?);
            }
        }
        for old_pos in remaining_positions {
            tx.execute(
                "UPDATE local_playlist_tracks SET position = ?1
                 WHERE playlist_id = ?2 AND position = ?3",
                params![old_pos - 1, playlist_id.as_str(), old_pos],
            )?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, playlist_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the track at `position` from a local playlist and compacts indices.
    pub fn remove_track_from_local_playlist(
        &self,
        playlist_id: &PlaylistId,
        position: usize,
    ) -> StorageResult<()> {
        let pos_i64 = i64::try_from(position)
            .map_err(|_| StorageError::InvalidData(format!("position out of bounds: {position}")))?;
        let now_ms = Timestamp::now().as_millisecond();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let removed = tx.execute(
            "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id.as_str(), pos_i64],
        )?;
        if removed == 0 {
            return Err(StorageError::NotFound(format!(
                "{}:{position}",
                playlist_id.as_str()
            )));
        }

        // Compact positions in ascending order (avoiding PRIMARY KEY collisions).
        let mut remaining_positions = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT position FROM local_playlist_tracks
                 WHERE playlist_id = ?1 AND position > ?2
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map(params![playlist_id.as_str(), pos_i64], |r| r.get::<_, i64>(0))?;
            for row in rows {
                remaining_positions.push(row?);
            }
        }
        for old_pos in remaining_positions {
            tx.execute(
                "UPDATE local_playlist_tracks SET position = ?1 WHERE playlist_id = ?2 AND position = ?3",
                params![old_pos - 1, playlist_id.as_str(), old_pos],
            )?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, playlist_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    // Playback history

    /// Records a playback entry in local history.
    pub fn record_history(&self, track: &Track, played_ms: u64) -> StorageResult<i64> {
        let track_json = serde_json::to_string(track)?;
        let now_ms = Timestamp::now().as_millisecond();
        let played_i64 = i64::try_from(played_ms).unwrap_or(i64::MAX);
        let conn = self.lock();
        conn.execute(
            "INSERT INTO play_history (track_id, track_json, played_at_ms, played_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![track.id.as_str(), track_json, now_ms, played_i64],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Returns the latest `limit` history entries (newest first).
    pub fn recent_history(&self, limit: usize) -> StorageResult<Vec<HistoryEntry>> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, track_json, played_at_ms, played_ms
             FROM play_history
             ORDER BY played_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit_i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, json, played_at_ms, played_ms) = row?;
            let track: Track = serde_json::from_str(&json)?;
            let played_at = Timestamp::from_millisecond(played_at_ms).map_err(|err| {
                StorageError::InvalidData(format!("invalid history timestamp: {err}"))
            })?;
            out.push(HistoryEntry {
                id,
                track,
                played_at,
                played_ms: u64::try_from(played_ms).unwrap_or(0),
            });
        }
        Ok(out)
    }

    /// Clears all local playback history.
    pub fn clear_history(&self) -> StorageResult<usize> {
        let conn = self.lock();
        Ok(conn.execute("DELETE FROM play_history", [])?)
    }

    // Queue persistence

    /// Atomically saves the current playback queue and track position.
    pub fn save_queue(&self, queue: &PlaybackQueue, position_ms: u64) -> StorageResult<()> {
        let queue_json = serde_json::to_string(queue)?;
        let pos_i64 = i64::try_from(position_ms).unwrap_or(i64::MAX);
        let now_ms = Timestamp::now().as_millisecond();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO saved_queue (slot, queue_json, position_ms, updated_at_ms)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(slot) DO UPDATE SET
                 queue_json = excluded.queue_json,
                 position_ms = excluded.position_ms,
                 updated_at_ms = excluded.updated_at_ms",
            params![queue_json, pos_i64, now_ms],
        )?;
        Ok(())
    }

    /// Restores the persisted playback queue after restart.
    pub fn load_queue(&self) -> StorageResult<Option<SavedQueueState>> {
        let conn = self.lock();
        let row: Option<(String, i64, i64)> = conn
            .query_row(
                "SELECT queue_json, position_ms, updated_at_ms FROM saved_queue WHERE slot = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((json, pos_ms, updated_at_ms)) = row else {
            return Ok(None);
        };
        let queue: PlaybackQueue = serde_json::from_str(&json)?;
        let updated_at = Timestamp::from_millisecond(updated_at_ms).map_err(|err| {
            StorageError::InvalidData(format!("invalid queue timestamp: {err}"))
        })?;
        Ok(Some(SavedQueueState {
            queue,
            position_ms: u64::try_from(pos_ms).unwrap_or(0),
            updated_at,
        }))
    }

    /// Clears the persisted queue state.
    pub fn clear_saved_queue(&self) -> StorageResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM saved_queue WHERE slot = 1", [])?;
        Ok(())
    }

    // Offline scrobble retry queue

    /// Enqueues a scrobble into SQLite so it survives offline periods and restarts.
    pub fn enqueue_scrobble(&self, track: &Track, started_at_ms: i64) -> StorageResult<i64> {
        let track_json = serde_json::to_string(track)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO scrobble_queue (track_json, started_at_ms) VALUES (?1, ?2)",
            params![track_json, started_at_ms],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Lists up to `limit` pending scrobbles in FIFO order.
    pub fn list_pending_scrobbles(&self, limit: usize) -> StorageResult<Vec<PendingScrobble>> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, track_json, started_at_ms, attempts, last_error
             FROM scrobble_queue
             ORDER BY id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit_i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, track_json, started_at_ms, attempts, last_error) = row?;
            let track: Track = serde_json::from_str(&track_json)?;
            out.push(PendingScrobble {
                id,
                track,
                started_at_ms,
                attempts: u32::try_from(attempts).unwrap_or(0),
                last_error,
            });
        }
        Ok(out)
    }

    /// Increments retry attempts and records the latest error for a deferred scrobble.
    pub fn mark_scrobble_failed(&self, id: i64, error: &str) -> StorageResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE scrobble_queue SET attempts = attempts + 1, last_error = ?1 WHERE id = ?2",
            params![error, id],
        )?;
        Ok(())
    }

    /// Deletes a scrobble from the retry queue after successful submission.
    pub fn delete_pending_scrobble(&self, id: i64) -> StorageResult<bool> {
        let conn = self.lock();
        let affected = conn.execute("DELETE FROM scrobble_queue WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    // Track ratings (Like / Dislike)

    /// Persists a track rating in SQLite, or deletes the row for [`LikeStatus::Indifferent`].
    pub fn set_track_rating(&self, track: &Track, status: LikeStatus) -> StorageResult<()> {
        let conn = self.lock();
        let Some(status_str) = like_status_to_db(status) else {
            conn.execute(
                "DELETE FROM track_ratings WHERE track_id = ?1",
                params![track.id.as_str()],
            )?;
            return Ok(());
        };

        let mut stored_track = track.clone();
        stored_track.like_status = status;
        let track_json = serde_json::to_string(&stored_track)?;
        let now_ms = Timestamp::now().as_millisecond();
        conn.execute(
            "INSERT OR REPLACE INTO track_ratings (track_id, status, track_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![stored_track.id.as_str(), status_str, track_json, now_ms],
        )?;
        Ok(())
    }

    /// Lists all tracks with the given rating, ordered by most recently updated first.
    pub fn list_tracks_by_rating(&self, status: LikeStatus) -> StorageResult<Vec<Track>> {
        let Some(status_str) = like_status_to_db(status) else {
            return Ok(Vec::new());
        };
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT track_json
             FROM track_ratings
             WHERE status = ?1
             ORDER BY updated_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![status_str], |row| row.get::<_, String>(0))?;
        let mut tracks = Vec::new();
        for row in rows {
            let json = row?;
            let mut track: Track = serde_json::from_str(&json)?;
            track.like_status = status;
            tracks.push(track);
        }
        Ok(tracks)
    }

    /// Loads all persisted track ratings into a lookup map for fast in-memory hydration.
    pub fn list_all_track_ratings(&self) -> StorageResult<HashMap<TrackId, LikeStatus>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT track_id, status FROM track_ratings")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut ratings = HashMap::new();
        for row in rows {
            let (track_id, raw_status) = row?;
            if let Some(status) = like_status_from_db(&raw_status) {
                ratings.insert(TrackId::new(track_id), status);
            }
        }
        Ok(ratings)
    }
}

fn like_status_to_db(status: LikeStatus) -> Option<&'static str> {
    match status {
        LikeStatus::Like => Some("like"),
        LikeStatus::Dislike => Some("dislike"),
        LikeStatus::Indifferent => None,
    }
}

fn like_status_from_db(raw: &str) -> Option<LikeStatus> {
    match raw {
        "like" => Some(LikeStatus::Like),
        "dislike" => Some(LikeStatus::Dislike),
        _ => None,
    }
}

fn configure_connection(conn: &Connection, enable_wal: bool) -> StorageResult<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    if enable_wal {
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        debug!(journal_mode = %mode, "configured SQLite WAL mode");
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    Ok(())
}

fn apply_migrations(conn: &mut Connection) -> StorageResult<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if current > CURRENT_SCHEMA_VERSION {
        return Err(StorageError::InvalidData(format!(
            "DB version ({current}) is newer than supported ({CURRENT_SCHEMA_VERSION})"
        )));
    }

    if current < 1 {
        debug!("applying SQLite migration v1");
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V1)?;
        tx.pragma_update(None, "user_version", 1u32)?;
        tx.commit()?;
    }
    if current < 2 {
        debug!("applying SQLite migration v2");
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V2)?;
        tx.pragma_update(None, "user_version", 2u32)?;
        tx.commit()?;
    }
    Ok(())
}

const MIGRATION_V1: &str = "
CREATE TABLE IF NOT EXISTS tracks_cache (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS albums_cache (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS playlists_cache (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_playlists (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_playlist_tracks (
    playlist_id TEXT NOT NULL REFERENCES local_playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    track_id TEXT NOT NULL,
    track_json TEXT NOT NULL,
    added_at_ms INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, position)
);

CREATE TABLE IF NOT EXISTS play_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id TEXT NOT NULL,
    track_json TEXT NOT NULL,
    played_at_ms INTEGER NOT NULL,
    played_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_play_history_played_at
    ON play_history(played_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_play_history_track_id
    ON play_history(track_id);

CREATE TABLE IF NOT EXISTS saved_queue (
    slot INTEGER PRIMARY KEY CHECK (slot = 1),
    queue_json TEXT NOT NULL,
    position_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS scrobble_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    track_json TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
";

const MIGRATION_V2: &str = "
CREATE TABLE IF NOT EXISTS track_ratings (
    track_id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    track_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_track_ratings_status_updated
    ON track_ratings(status, updated_at_ms DESC);
";

#[cfg(test)]
mod tests {
    use pear_core::{AlbumType, ArtistRef, RepeatMode};

    use super::*;

    fn sample_track(id: &str, title: &str) -> Track {
        let mut track = Track::new(TrackId::new(id), title);
        track.artists = vec![ArtistRef::new(None, "Test Artist")];
        track.duration_ms = Some(180_000);
        track
    }

    #[test]
    fn file_database_enables_wal_and_runs_migrations() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-db-wal-{}", Uuid::new_v4()));
        let db_path = root.join("pear.db");
        let db = StorageDb::open(&db_path)?;

        assert_eq!(db.schema_version()?, CURRENT_SCHEMA_VERSION);
        assert_eq!(db.journal_mode()?.to_ascii_lowercase(), "wal");

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn transactional_migration_is_idempotent_and_rolls_back_on_abort() -> StorageResult<()> {
        let mut conn = Connection::open_in_memory()?;
        {
            let tx = conn.transaction()?;
            tx.execute_batch(MIGRATION_V1)?;
            tx.pragma_update(None, "user_version", 1u32)?;
            // Drop without commit to verify schema and user_version roll back together.
        }
        let version_after_abort: u32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(version_after_abort, 0);

        apply_migrations(&mut conn)?;
        apply_migrations(&mut conn)?;
        let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(version, CURRENT_SCHEMA_VERSION);

        conn.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION + 1)?;
        assert!(matches!(
            apply_migrations(&mut conn),
            Err(StorageError::InvalidData(_))
        ));
        Ok(())
    }

    #[test]
    fn metadata_cache_roundtrips_tracks_albums_and_playlists() -> StorageResult<()> {
        let db = StorageDb::open_in_memory()?;
        let track = sample_track("vid001", "First Song");
        db.upsert_track(&track)?;
        assert_eq!(db.get_track(&track.id)?, Some(track.clone()));

        let album = Album {
            id: AlbumId::new("MPREb_test"),
            title: "Test Album".to_owned(),
            artists: vec![ArtistRef::new(None, "Test Artist")],
            year: Some(2026),
            album_type: AlbumType::Album,
            description: Some("Desc".to_owned()),
            thumbnails: Vec::new(),
            tracks: vec![track.clone()],
            audio_playlist_id: None,
        };
        db.upsert_album(&album)?;
        assert_eq!(db.get_album(&album.id)?, Some(album));

        let playlist = Playlist {
            id: PlaylistId::new("PL_remote"),
            title: "Remote Mix".to_owned(),
            author: None,
            description: None,
            thumbnails: Vec::new(),
            track_count: Some(1),
            tracks: vec![track],
            is_local: false,
            updated_at: None,
            continuation: None,
        };
        db.upsert_playlist_cache(&playlist)?;
        assert_eq!(db.get_playlist_cache(&playlist.id)?, Some(playlist));
        Ok(())
    }

    #[test]
    fn local_playlists_crud_and_track_reindexing_work() -> StorageResult<()> {
        let db = StorageDb::open_in_memory()?;
        let pl = db.create_local_playlist("Road Trip", Some("Night drive"))?;
        assert!(pl.is_local);

        let t0 = sample_track("t0", "Zero");
        let t1 = sample_track("t1", "One");
        let t2 = sample_track("t2", "Two");
        db.add_track_to_local_playlist(&pl.id, &t0)?;
        db.add_track_to_local_playlist(&pl.id, &t1)?;
        db.add_track_to_local_playlist(&pl.id, &t2)?;

        db.remove_track_from_local_playlist(&pl.id, 1)?;
        db.rename_local_playlist(&pl.id, "Night Drive", None)?;

        let loaded = db.get_local_playlist(&pl.id)?;
        let Some(loaded) = loaded else {
            return Err(StorageError::NotFound("playlist".to_owned()));
        };
        assert_eq!(loaded.title, "Night Drive");
        assert_eq!(loaded.tracks.len(), 2);
        assert_eq!(loaded.tracks[0].id.as_str(), "t0");
        assert_eq!(loaded.tracks[1].id.as_str(), "t2");

        let summaries = db.list_local_playlists()?;
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].track_count, Some(2));

        assert!(db.delete_local_playlist(&pl.id)?);
        assert!(db.get_local_playlist(&pl.id)?.is_none());
        Ok(())
    }

    #[test]
    fn history_and_queue_persistence_roundtrip() -> StorageResult<()> {
        let db = StorageDb::open_in_memory()?;
        let t1 = sample_track("h1", "History One");
        let t2 = sample_track("h2", "History Two");
        db.record_history(&t1, 45_000)?;
        db.record_history(&t2, 90_000)?;

        let recent = db.recent_history(10)?;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].track.id.as_str(), "h2");
        assert_eq!(recent[0].played_ms, 90_000);
        assert_eq!(db.clear_history()?, 2);
        assert!(db.recent_history(10)?.is_empty());

        let mut queue = PlaybackQueue::new();
        queue.replace_with(vec![t1, t2], 1)?;
        queue.set_repeat_mode(RepeatMode::All);
        db.save_queue(&queue, 33_500)?;

        let restored = db.load_queue()?;
        let Some(restored) = restored else {
            return Err(StorageError::NotFound("saved_queue".to_owned()));
        };
        assert_eq!(restored.queue, queue);
        assert_eq!(restored.position_ms, 33_500);

        db.clear_saved_queue()?;
        assert!(db.load_queue()?.is_none());
        Ok(())
    }

    #[test]
    fn scrobble_queue_enqueue_retry_and_delete_roundtrip() -> StorageResult<()> {
        let db = StorageDb::open_in_memory()?;
        let t1 = sample_track("s1", "Scrobble One");
        let id = db.enqueue_scrobble(&t1, 1_700_000_000_000)?;

        db.mark_scrobble_failed(id, "offline")?;
        let pending = db.list_pending_scrobbles(10)?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, id);
        assert_eq!(pending[0].track.id.as_str(), "s1");
        assert_eq!(pending[0].attempts, 1);
        assert_eq!(pending[0].last_error.as_deref(), Some("offline"));

        assert!(db.delete_pending_scrobble(id)?);
        assert!(db.list_pending_scrobbles(10)?.is_empty());
        Ok(())
    }

    #[test]
    fn migration_v1_to_v2_creates_track_ratings_and_roundtrips() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-db-mig-v2-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root)?;
        let db_path = root.join("pear.db");

        // Create a v1 database manually before opening through StorageDb.
        {
            let conn = Connection::open(&db_path)?;
            configure_connection(&conn, true)?;
            conn.execute_batch(MIGRATION_V1)?;
            conn.pragma_update(None, "user_version", 1u32)?;
        }

        let db = StorageDb::open(&db_path)?;
        assert_eq!(db.schema_version()?, 2);

        let t1 = sample_track("rate_1", "Liked Track");
        let t2 = sample_track("rate_2", "Disliked Track");
        db.set_track_rating(&t1, LikeStatus::Like)?;
        db.set_track_rating(&t2, LikeStatus::Dislike)?;

        let liked = db.list_tracks_by_rating(LikeStatus::Like)?;
        assert_eq!(liked.len(), 1);
        assert_eq!(liked[0].id.as_str(), "rate_1");
        assert_eq!(liked[0].like_status, LikeStatus::Like);

        let all = db.list_all_track_ratings()?;
        assert_eq!(all.get(&TrackId::new("rate_1")), Some(&LikeStatus::Like));
        assert_eq!(all.get(&TrackId::new("rate_2")), Some(&LikeStatus::Dislike));

        // Setting to Indifferent deletes the row from track_ratings.
        db.set_track_rating(&t1, LikeStatus::Indifferent)?;
        assert!(db.list_tracks_by_rating(LikeStatus::Like)?.is_empty());
        assert!(db.list_tracks_by_rating(LikeStatus::Indifferent)?.is_empty());
        let after = db.list_all_track_ratings()?;
        assert!(!after.contains_key(&TrackId::new("rate_1")));
        assert_eq!(after.get(&TrackId::new("rate_2")), Some(&LikeStatus::Dislike));

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn move_local_playlist_track_reorders_and_validates_bounds() -> StorageResult<()> {
        let db = StorageDb::open_in_memory()?;
        let pl = db.create_local_playlist("Reorder Test", None)?;
        let t0 = sample_track("t0", "Zero");
        let t1 = sample_track("t1", "One");
        let t2 = sample_track("t2", "Two");
        let t3 = sample_track("t3", "Three");
        for t in [&t0, &t1, &t2, &t3] {
            db.add_track_to_local_playlist(&pl.id, t)?;
        }

        // Move first to last: [t0, t1, t2, t3] -> [t1, t2, t3, t0]
        db.move_local_playlist_track(&pl.id, 0, 3)?;
        let ids = |p: Playlist| -> Vec<String> {
            p.tracks.into_iter().map(|t| t.id.as_str().to_owned()).collect()
        };
        let loaded = db
            .get_local_playlist(&pl.id)?
            .ok_or_else(|| StorageError::NotFound("playlist".to_owned()))?;
        assert_eq!(ids(loaded), vec!["t1", "t2", "t3", "t0"]);

        // Move last to middle (index 1): [t1, t2, t3, t0] -> [t1, t0, t2, t3]
        db.move_local_playlist_track(&pl.id, 3, 1)?;
        let loaded = db
            .get_local_playlist(&pl.id)?
            .ok_or_else(|| StorageError::NotFound("playlist".to_owned()))?;
        assert_eq!(ids(loaded), vec!["t1", "t0", "t2", "t3"]);

        // Move middle to beginning: [t1, t0, t2, t3] -> [t2, t1, t0, t3]
        db.move_local_playlist_track(&pl.id, 2, 0)?;
        let loaded = db
            .get_local_playlist(&pl.id)?
            .ok_or_else(|| StorageError::NotFound("playlist".to_owned()))?;
        assert_eq!(ids(loaded), vec!["t2", "t1", "t0", "t3"]);

        // No-op move succeeds.
        db.move_local_playlist_track(&pl.id, 1, 1)?;

        // Out-of-bounds indices fail cleanly without corrupting positions.
        assert!(matches!(
            db.move_local_playlist_track(&pl.id, 4, 0),
            Err(StorageError::InvalidData(_))
        ));
        assert!(matches!(
            db.move_local_playlist_track(&pl.id, 0, 4),
            Err(StorageError::InvalidData(_))
        ));
        assert!(matches!(
            db.move_local_playlist_track(&PlaylistId::new("local:missing"), 0, 0),
            Err(StorageError::NotFound(_))
        ));

        let loaded = db
            .get_local_playlist(&pl.id)?
            .ok_or_else(|| StorageError::NotFound("playlist".to_owned()))?;
        assert_eq!(ids(loaded), vec!["t2", "t1", "t0", "t3"]);
        Ok(())
    }
}
