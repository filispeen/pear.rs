use std::collections::HashMap;
use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CoreError, CoreResult};
use crate::models::track::{LikeStatus, Track, TrackId};

/// Unique identifier for an entry in the playback queue.
///
/// Distinct from `TrackId` because the same track can appear in the queue
/// multiple times, and virtualized lists and drag-and-drop need a stable key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QueueEntryId(Uuid);

impl QueueEntryId {
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl Default for QueueEntryId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for QueueEntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A single entry in the playback queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueEntry {
    pub entry_id: QueueEntryId,
    pub track: Track,
    pub added_at: Timestamp,
}

impl QueueEntry {
    #[must_use]
    pub fn new(track: Track) -> Self {
        Self {
            entry_id: QueueEntryId::new(),
            track,
            added_at: Timestamp::now(),
        }
    }
}

/// Queue repeat mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    /// Cycles through repeat modes: `Off`, `All`, `One`, then back to `Off`.
    #[must_use]
    pub const fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

/// Playback queue state supporting `RepeatMode` and non-destructive `Shuffle`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackQueue {
    entries: Vec<QueueEntry>,
    current_index: Option<usize>,
    repeat_mode: RepeatMode,
    shuffled: bool,
    /// Original `entry_id` order before enabling `Shuffle` so the queue can be restored accurately.
    original_order: Option<Vec<QueueEntryId>>,
}

impl PlaybackQueue {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn entries(&self) -> &[QueueEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    #[must_use]
    pub fn current_entry(&self) -> Option<&QueueEntry> {
        self.current_index.and_then(|idx| self.entries.get(idx))
    }

    #[must_use]
    pub fn current_track(&self) -> Option<&Track> {
        self.current_entry().map(|entry| &entry.track)
    }

    #[must_use]
    pub const fn repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    pub fn cycle_repeat_mode(&mut self) -> RepeatMode {
        self.repeat_mode = self.repeat_mode.cycle();
        self.repeat_mode
    }

    #[must_use]
    pub const fn is_shuffled(&self) -> bool {
        self.shuffled
    }

    /// Replaces the entire queue with a new track list and sets the current index.
    pub fn replace_with(&mut self, tracks: Vec<Track>, start_index: usize) -> CoreResult<()> {
        if tracks.is_empty() {
            self.clear();
            return Ok(());
        }
        if start_index >= tracks.len() {
            return Err(CoreError::InvalidQueueIndex {
                index: start_index,
                len: tracks.len(),
            });
        }

        self.entries = tracks.into_iter().map(QueueEntry::new).collect();
        self.current_index = Some(start_index);
        self.original_order = None;

        if self.shuffled {
            self.apply_shuffle_with_seed(random_seed());
        }

        Ok(())
    }

    /// Appends a track to the end of the queue.
    pub fn push_back(&mut self, track: Track) -> QueueEntryId {
        let entry = QueueEntry::new(track);
        let id = entry.entry_id;
        self.entries.push(entry);
        if let Some(order) = &mut self.original_order {
            order.push(id);
        }
        if self.current_index.is_none() {
            self.current_index = Some(0);
        }
        id
    }

    /// Inserts a track immediately after the current one ("Play Next").
    pub fn insert_next(&mut self, track: Track) -> QueueEntryId {
        let entry = QueueEntry::new(track);
        let id = entry.entry_id;

        let insert_pos = match self.current_index {
            Some(idx) => (idx + 1).min(self.entries.len()),
            None => 0,
        };

        self.entries.insert(insert_pos, entry);
        if let Some(order) = &mut self.original_order {
            order.push(id);
        }
        if self.current_index.is_none() {
            self.current_index = Some(0);
        }
        id
    }

    /// Removes the entry at `index`, updating `current_index` accordingly.
    pub fn remove_at(&mut self, index: usize) -> CoreResult<QueueEntry> {
        if index >= self.entries.len() {
            return Err(CoreError::InvalidQueueIndex {
                index,
                len: self.entries.len(),
            });
        }

        let removed = self.entries.remove(index);
        if let Some(order) = &mut self.original_order {
            order.retain(|id| *id != removed.entry_id);
        }

        self.current_index = match self.current_index {
            None => None,
            Some(_) if self.entries.is_empty() => None,
            Some(curr) if index < curr => Some(curr - 1),
            Some(curr) if index == curr => Some(curr.min(self.entries.len() - 1)),
            Some(curr) => Some(curr),
        };

        Ok(removed)
    }

    /// Moves an entry from `from` to `to` (for drag-and-drop).
    pub fn move_entry(&mut self, from: usize, to: usize) -> CoreResult<()> {
        let len = self.entries.len();
        if from >= len {
            return Err(CoreError::InvalidQueueIndex { index: from, len });
        }
        if to >= len {
            return Err(CoreError::InvalidQueueIndex { index: to, len });
        }
        if from == to {
            return Ok(());
        }

        let current_id = self.current_entry().map(|entry| entry.entry_id);
        let item = self.entries.remove(from);
        self.entries.insert(to, item);

        if let Some(id) = current_id {
            self.current_index = self.entries.iter().position(|entry| entry.entry_id == id);
        }

        Ok(())
    }

    /// Clears the entire queue.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.current_index = None;
        self.original_order = None;
    }

    /// Jumps to a specific index in the queue.
    pub fn jump_to(&mut self, index: usize) -> CoreResult<&QueueEntry> {
        if index >= self.entries.len() {
            return Err(CoreError::InvalidQueueIndex {
                index,
                len: self.entries.len(),
            });
        }
        self.current_index = Some(index);
        self.entries
            .get(index)
            .ok_or(CoreError::InvalidQueueIndex {
                index,
                len: self.entries.len(),
            })
    }

    /// Returns the next track without mutating state (for pre-buffering and crossfade).
    #[must_use]
    pub fn peek_next(&self) -> Option<&QueueEntry> {
        let idx = self.next_index(false)?;
        self.entries.get(idx)
    }

    /// Advances the pointer to the next track.
    ///
    /// When `manual == false` (natural track end) and `RepeatMode::One` is active,
    /// returns the current track to repeat it.
    pub fn advance_next(&mut self, manual: bool) -> Option<&QueueEntry> {
        let next_idx = self.next_index(manual)?;
        self.current_index = Some(next_idx);
        self.entries.get(next_idx)
    }

    /// Moves the pointer to the previous track.
    pub fn step_previous(&mut self) -> Option<&QueueEntry> {
        if self.entries.is_empty() {
            return None;
        }
        let prev_idx = match self.current_index {
            Some(curr) if curr > 0 => curr - 1,
            Some(0) if self.repeat_mode == RepeatMode::All => self.entries.len() - 1,
            Some(_) => return None,
            None => 0,
        };
        self.current_index = Some(prev_idx);
        self.entries.get(prev_idx)
    }

    /// Enables or disables shuffle without interrupting the current track.
    pub fn set_shuffled(&mut self, enabled: bool) {
        if self.shuffled == enabled {
            return;
        }
        self.shuffled = enabled;

        if enabled {
            self.apply_shuffle_with_seed(random_seed());
        } else {
            self.restore_original_order();
        }
    }

    /// Toggles `Shuffle` state.
    pub fn toggle_shuffle(&mut self) -> bool {
        let next = !self.shuffled;
        self.set_shuffled(next);
        next
    }

    /// Updates `like_status` for all queue entries matching `track_id`.
    ///
    /// Returns `true` if at least one entry changed its rating.
    pub fn set_track_like_status(&mut self, track_id: &TrackId, status: LikeStatus) -> bool {
        let mut updated = false;
        for entry in &mut self.entries {
            if entry.track.id == *track_id && entry.track.like_status != status {
                entry.track.like_status = status;
                updated = true;
            }
        }
        updated
    }

    /// Hydrates `like_status` for every entry in the queue from a rating lookup map.
    pub fn hydrate_ratings(&mut self, ratings: &HashMap<TrackId, LikeStatus>) {
        for entry in &mut self.entries {
            entry.track.like_status = ratings
                .get(&entry.track.id)
                .copied()
                .unwrap_or(LikeStatus::Indifferent);
        }
    }

    fn next_index(&self, manual: bool) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        match self.current_index {
            None => Some(0),
            Some(curr) => {
                if !manual && self.repeat_mode == RepeatMode::One {
                    return Some(curr);
                }
                if curr + 1 < self.entries.len() {
                    Some(curr + 1)
                } else if self.repeat_mode == RepeatMode::All {
                    Some(0)
                } else {
                    None
                }
            }
        }
    }

    fn apply_shuffle_with_seed(&mut self, seed: u64) {
        if self.entries.len() <= 1 {
            self.original_order = Some(self.entries.iter().map(|e| e.entry_id).collect());
            return;
        }

        if self.original_order.is_none() {
            self.original_order = Some(self.entries.iter().map(|e| e.entry_id).collect());
        }

        // Move the current track to position 0 and shuffle the rest.
        let start = if let Some(curr) = self.current_index {
            if curr < self.entries.len() {
                self.entries.swap(0, curr);
                self.current_index = Some(0);
                1
            } else {
                0
            }
        } else {
            0
        };

        let mut rng = XorShift64::new(seed);
        let tail = &mut self.entries[start..];
        for i in (1..tail.len()).rev() {
            let j = (rng.next_u64() as usize) % (i + 1);
            tail.swap(i, j);
        }
    }

    fn restore_original_order(&mut self) {
        let Some(order) = self.original_order.take() else {
            return;
        };
        let current_id = self.current_entry().map(|entry| entry.entry_id);

        let mut by_id: HashMap<QueueEntryId, QueueEntry> = self
            .entries
            .drain(..)
            .map(|entry| (entry.entry_id, entry))
            .collect();

        let mut restored = Vec::with_capacity(by_id.len());
        for id in order {
            if let Some(entry) = by_id.remove(&id) {
                restored.push(entry);
            }
        }
        // Append any entries not recorded in `original_order` at the end.
        restored.extend(by_id.into_values());
        self.entries = restored;

        if let Some(id) = current_id {
            self.current_index = self.entries.iter().position(|entry| entry.entry_id == id);
        }
    }
}

fn random_seed() -> u64 {
    let raw = Uuid::new_v4().as_u128();
    ((raw >> 64) as u64) ^ (raw as u64)
}

struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        let state = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self { state }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tracks(count: usize) -> Vec<Track> {
        (0..count)
            .map(|i| Track::new(TrackId::new(format!("track_{i}")), format!("Track {i}")))
            .collect()
    }

    #[test]
    fn replace_and_navigate_respects_repeat_modes() -> CoreResult<()> {
        let mut queue = PlaybackQueue::new();
        queue.replace_with(sample_tracks(3), 0)?;

        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("track_0"));
        assert_eq!(queue.peek_next().map(|e| e.track.id.as_str()), Some("track_1"));

        assert_eq!(
            queue.advance_next(false).map(|e| e.track.id.as_str()),
            Some("track_1")
        );
        assert_eq!(
            queue.advance_next(false).map(|e| e.track.id.as_str()),
            Some("track_2")
        );
        assert!(queue.advance_next(false).is_none());

        queue.set_repeat_mode(RepeatMode::All);
        assert_eq!(
            queue.advance_next(false).map(|e| e.track.id.as_str()),
            Some("track_0")
        );
        assert_eq!(
            queue.step_previous().map(|e| e.track.id.as_str()),
            Some("track_2")
        );

        queue.set_repeat_mode(RepeatMode::One);
        assert_eq!(
            queue.advance_next(false).map(|e| e.track.id.as_str()),
            Some("track_2")
        );
        // Pressing Next manually on the last track in RepeatMode::One does not loop.
        assert!(queue.advance_next(true).is_none());

        Ok(())
    }

    #[test]
    fn shuffle_preserves_current_track_and_restores_original_order() -> CoreResult<()> {
        let mut queue = PlaybackQueue::new();
        queue.replace_with(sample_tracks(8), 3)?;

        let original_ids: Vec<String> = queue
            .entries()
            .iter()
            .map(|e| e.track.id.as_str().to_owned())
            .collect();

        queue.set_shuffled(true);
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("track_3"));

        queue.set_shuffled(false);
        let restored_ids: Vec<String> = queue
            .entries()
            .iter()
            .map(|e| e.track.id.as_str().to_owned())
            .collect();

        assert_eq!(restored_ids, original_ids);
        assert_eq!(queue.current_index(), Some(3));
        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("track_3"));

        Ok(())
    }

    #[test]
    fn move_and_remove_keep_current_track_consistent() -> CoreResult<()> {
        let mut queue = PlaybackQueue::new();
        queue.replace_with(sample_tracks(4), 1)?;

        queue.move_entry(1, 3)?;
        assert_eq!(queue.current_index(), Some(3));
        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("track_1"));

        queue.insert_next(Track::new(TrackId::new("next_track"), "Next"));
        assert_eq!(queue.len(), 5);
        assert_eq!(
            queue.peek_next().map(|e| e.track.id.as_str()),
            Some("next_track")
        );

        queue.remove_at(0)?;
        assert_eq!(queue.current_index(), Some(2));
        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("track_1"));

        Ok(())
    }

    #[test]
    fn set_track_like_status_and_hydrate_ratings_update_all_matching_entries() -> CoreResult<()> {
        let mut queue = PlaybackQueue::new();
        let mut tracks = sample_tracks(3);
        tracks.push(Track::new(TrackId::new("track_1"), "Track 1 Duplicate"));
        queue.replace_with(tracks, 0)?;

        assert!(queue.set_track_like_status(&TrackId::new("track_1"), LikeStatus::Like));
        assert!(!queue.set_track_like_status(&TrackId::new("track_1"), LikeStatus::Like));
        assert!(!queue.set_track_like_status(&TrackId::new("missing"), LikeStatus::Dislike));

        assert_eq!(queue.entries()[1].track.like_status, LikeStatus::Like);
        assert_eq!(queue.entries()[3].track.like_status, LikeStatus::Like);

        let mut ratings = HashMap::new();
        ratings.insert(TrackId::new("track_0"), LikeStatus::Dislike);
        ratings.insert(TrackId::new("track_2"), LikeStatus::Like);
        queue.hydrate_ratings(&ratings);

        assert_eq!(queue.entries()[0].track.like_status, LikeStatus::Dislike);
        assert_eq!(queue.entries()[1].track.like_status, LikeStatus::Indifferent);
        assert_eq!(queue.entries()[2].track.like_status, LikeStatus::Like);
        assert_eq!(queue.entries()[3].track.like_status, LikeStatus::Indifferent);

        Ok(())
    }
}