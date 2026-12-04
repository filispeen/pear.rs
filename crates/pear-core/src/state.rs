use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::models::{RepeatMode, Track};

/// Поточний життєвий стан відтворення.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Buffering,
    Playing,
    Paused,
    Error,
}

/// Завантажений у кільцевий буфер діапазон аудіопотоку (у мілісекундах).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BufferedRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Категорія сегмента SponsorBlock для відображення на таймлайні та автопропуску.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SponsorCategory {
    MusicOfftopic,
    Intro,
    Outro,
    Interaction,
    Sponsor,
    SelfPromo,
}

/// Окремий сегмент SponsorBlock (у мілісекундах).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SponsorSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub category: SponsorCategory,
}

impl SponsorSegment {
    /// Перевіряє, чи потрапляє позиція `position_ms` усередину сегмента.
    #[must_use]
    pub const fn contains(&self, position_ms: u64) -> bool {
        position_ms >= self.start_ms && position_ms < self.end_ms
    }
}

/// Консистентний знімок стану плеєра для UI, системних медіаконтролів та плагінів.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub status: PlaybackStatus,
    pub current_track: Option<Track>,
    pub position_ms: u64,
    pub duration_ms: u64,
    #[serde(default)]
    pub buffered: Vec<BufferedRange>,
    #[serde(default)]
    pub sponsor_segments: Vec<SponsorSegment>,
    pub volume: f32,
    pub muted: bool,
    pub playback_speed: f32,
    pub repeat_mode: RepeatMode,
    pub shuffled: bool,
    pub queue_len: usize,
    pub queue_index: Option<usize>,
    pub error_message: Option<String>,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            current_track: None,
            position_ms: 0,
            duration_ms: 0,
            buffered: Vec::new(),
            sponsor_segments: Vec::new(),
            volume: 0.8,
            muted: false,
            playback_speed: 1.0,
            repeat_mode: RepeatMode::Off,
            shuffled: false,
            queue_len: 0,
            queue_index: None,
            error_message: None,
        }
    }
}

impl PlayerSnapshot {
    /// Валідує значення гучності в діапазоні `0.0..=1.0`.
    pub fn validate_volume(volume: f32) -> CoreResult<f32> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(CoreError::InvalidVolume(volume));
        }
        Ok(volume)
    }

    /// Валідує швидкість відтворення в діапазоні `0.25..=4.0`.
    pub fn validate_speed(speed: f32) -> CoreResult<f32> {
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err(CoreError::InvalidPlaybackSpeed(speed));
        }
        Ok(speed)
    }

    /// Повертає прогрес відтворення у діапазоні `0.0..=1.0`.
    #[must_use]
    pub fn progress(&self) -> f32 {
        if self.duration_ms == 0 {
            return 0.0;
        }
        ((self.position_ms as f64) / (self.duration_ms as f64)).clamp(0.0, 1.0) as f32
    }

    /// Ефективна гучність із урахуванням стану `muted`.
    #[must_use]
    pub fn effective_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    /// Чи відтворюється аудіо просто зараз.
    #[must_use]
    pub const fn is_playing(&self) -> bool {
        matches!(self.status, PlaybackStatus::Playing)
    }

    /// Чи доступна кнопка переходу до наступного треку.
    #[must_use]
    pub const fn can_go_next(&self) -> bool {
        if self.queue_len == 0 {
            return false;
        }
        match self.queue_index {
            Some(idx) => idx + 1 < self.queue_len || matches!(self.repeat_mode, RepeatMode::All),
            None => true,
        }
    }

    /// Чи доступна кнопка переходу до попереднього треку.
    #[must_use]
    pub const fn can_go_previous(&self) -> bool {
        if self.queue_len == 0 {
            return false;
        }
        match self.queue_index {
            Some(idx) => idx > 0 || matches!(self.repeat_mode, RepeatMode::All),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_handles_zero_and_clamping() {
        let mut snap = PlayerSnapshot::default();
        assert_eq!(snap.progress(), 0.0);

        snap.duration_ms = 200_000;
        snap.position_ms = 50_000;
        assert!((snap.progress() - 0.25).abs() < f32::EPSILON);

        snap.position_ms = 300_000;
        assert!((snap.progress() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn validators_reject_out_of_range_and_nan() {
        assert!(PlayerSnapshot::validate_volume(0.5).is_ok());
        assert!(matches!(
            PlayerSnapshot::validate_volume(-0.1),
            Err(CoreError::InvalidVolume(_))
        ));
        assert!(matches!(
            PlayerSnapshot::validate_volume(f32::NAN),
            Err(CoreError::InvalidVolume(_))
        ));

        assert!(PlayerSnapshot::validate_speed(1.5).is_ok());
        assert!(matches!(
            PlayerSnapshot::validate_speed(0.1),
            Err(CoreError::InvalidPlaybackSpeed(_))
        ));
    }

    #[test]
    fn sponsor_segment_contains_half_open_interval() {
        let seg = SponsorSegment {
            start_ms: 10_000,
            end_ms: 25_000,
            category: SponsorCategory::Intro,
        };
        assert!(!seg.contains(9_999));
        assert!(seg.contains(10_000));
        assert!(seg.contains(24_999));
        assert!(!seg.contains(25_000));
    }
}
