use pear_audio::ResolvedStreamUrl;
use serde::{Deserialize, Serialize};

use crate::error::{YtmError, YtmResult};

/// Бажана якість аудіопотоку при виборі серед доступних форматів YouTube Music.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioQuality {
    /// Економія трафіку (~48–64 кбіт/с).
    Low,
    /// Збалансована якість (~128 кбіт/с).
    Normal,
    /// Висока якість (~160 кбіт/с Opus або ~128–192 кбіт/с AAC).
    #[default]
    High,
    /// Максимально доступний бітрейт (пріоритет Opus).
    Best,
}

impl AudioQuality {
    /// Цільовий верхній бітрейт у біт/с (`None` = без обмеження, беремо максимум).
    #[must_use]
    pub const fn target_max_bitrate(self) -> Option<u32> {
        match self {
            Self::Low => Some(72_000),
            Self::Normal => Some(136_000),
            Self::High => Some(192_000),
            Self::Best => None,
        }
    }
}

/// Незалежний від клієнта опис кандидата аудіопотоку для алгоритму відбору.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCandidate {
    pub url: String,
    pub mime_type: String,
    pub codec: String,
    pub bitrate_bps: u32,
    pub content_length: Option<u64>,
    pub drm: bool,
}

impl StreamCandidate {
    #[must_use]
    pub fn is_opus(&self) -> bool {
        self.codec.to_ascii_lowercase().contains("opus")
            || self.mime_type.to_ascii_lowercase().contains("webm")
    }

    #[must_use]
    pub fn is_aac(&self) -> bool {
        let codec = self.codec.to_ascii_lowercase();
        codec.contains("mp4a")
            || codec.contains("aac")
            || self.mime_type.to_ascii_lowercase().contains("audio/mp4")
    }

    #[must_use]
    pub fn is_supported(&self) -> bool {
        !self.drm && !self.url.trim().is_empty() && (self.is_opus() || self.is_aac())
    }
}

/// Обраний готовий аудіопотік YouTube Music для передачі в `pear-audio`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAudioStream {
    pub url: String,
    pub mime_type: String,
    pub codec: String,
    pub bitrate_bps: u32,
    pub content_length: Option<u64>,
    pub is_opus: bool,
}

impl ResolvedAudioStream {
    /// Конвертує результат у `pear_audio::ResolvedStreamUrl` для `HttpRangeStream`.
    #[must_use]
    pub fn into_audio_resolved(self) -> ResolvedStreamUrl {
        ResolvedStreamUrl {
            url: self.url,
            content_length: self.content_length,
            mime_type: Some(self.mime_type),
        }
    }
}

/// Обирає найкращий аудіопотік без DRM (Opus/AAC) згідно з бажаною якістю.
///
/// Пріоритет: чистий Opus (найкраща якість на біт і 100% pure-Rust `symphonia-opus`),
/// резерв — AAC (`audio/mp4`). У межах ліміту `AudioQuality` обирається найвищий бітрейт;
/// якщо всі потоки вищі за ліміт — найближчий до нього знизу.
pub fn select_best_audio_stream(
    candidates: &[StreamCandidate],
    quality: AudioQuality,
) -> YtmResult<ResolvedAudioStream> {
    let supported: Vec<&StreamCandidate> = candidates.iter().filter(|c| c.is_supported()).collect();
    let pool: Vec<&StreamCandidate> = if supported.is_empty() {
        candidates
            .iter()
            .filter(|c| !c.drm && !c.url.trim().is_empty())
            .collect()
    } else {
        supported
    };

    if pool.is_empty() {
        return Err(YtmError::NoAudioStream);
    }

    let chosen = match quality.target_max_bitrate() {
        Some(cap) => {
            let within_cap = pool
                .iter()
                .copied()
                .filter(|c| c.bitrate_bps <= cap)
                .max_by_key(|c| (c.bitrate_bps, codec_priority(c)));
            match within_cap {
                Some(best) => best,
                None => pool
                    .iter()
                    .copied()
                    .min_by_key(|c| (c.bitrate_bps, std::cmp::Reverse(codec_priority(c))))
                    .ok_or(YtmError::NoAudioStream)?,
            }
        }
        None => pool
            .iter()
            .copied()
            .max_by_key(|c| (codec_priority(c), c.bitrate_bps))
            .ok_or(YtmError::NoAudioStream)?,
    };

    Ok(ResolvedAudioStream {
        url: chosen.url.clone(),
        mime_type: chosen.mime_type.clone(),
        codec: chosen.codec.clone(),
        bitrate_bps: chosen.bitrate_bps,
        content_length: chosen.content_length,
        is_opus: chosen.is_opus(),
    })
}

fn codec_priority(candidate: &StreamCandidate) -> u8 {
    if candidate.is_opus() {
        2
    } else if candidate.is_aac() {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidates() -> Vec<StreamCandidate> {
        vec![
            StreamCandidate {
                url: "https://cdn/opus-50".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 52_000,
                content_length: Some(1_000_000),
                drm: false,
            },
            StreamCandidate {
                url: "https://cdn/aac-128".to_owned(),
                mime_type: "audio/mp4".to_owned(),
                codec: "mp4a.40.2".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_500_000),
                drm: false,
            },
            StreamCandidate {
                url: "https://cdn/opus-128".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_400_000),
                drm: false,
            },
            StreamCandidate {
                url: "https://cdn/opus-160".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 160_000,
                content_length: Some(3_200_000),
                drm: false,
            },
            StreamCandidate {
                url: "https://cdn/drm-256".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 256_000,
                content_length: Some(5_000_000),
                drm: true,
            },
        ]
    }

    #[test]
    fn selects_opus_over_aac_and_respects_quality_tiers() -> YtmResult<()> {
        let candidates = sample_candidates();

        let low = select_best_audio_stream(&candidates, AudioQuality::Low)?;
        assert_eq!(low.url, "https://cdn/opus-50");
        assert!(low.is_opus);

        let normal = select_best_audio_stream(&candidates, AudioQuality::Normal)?;
        assert_eq!(normal.url, "https://cdn/opus-128");

        let high = select_best_audio_stream(&candidates, AudioQuality::High)?;
        assert_eq!(high.url, "https://cdn/opus-160");

        let best = select_best_audio_stream(&candidates, AudioQuality::Best)?;
        assert_eq!(best.url, "https://cdn/opus-160");
        let audio_url = best.into_audio_resolved();
        assert_eq!(audio_url.mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(audio_url.content_length, Some(3_200_000));
        Ok(())
    }

    #[test]
    fn rejects_empty_or_drm_only_candidates() {
        let drm_only = vec![StreamCandidate {
            url: "https://cdn/drm".to_owned(),
            mime_type: "audio/webm".to_owned(),
            codec: "opus".to_owned(),
            bitrate_bps: 160_000,
            content_length: None,
            drm: true,
        }];
        assert!(matches!(
            select_best_audio_stream(&drm_only, AudioQuality::Best),
            Err(YtmError::NoAudioStream)
        ));
        assert!(matches!(
            select_best_audio_stream(&[], AudioQuality::High),
            Err(YtmError::NoAudioStream)
        ));
    }
}
