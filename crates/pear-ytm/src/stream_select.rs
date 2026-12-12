use pear_audio::{ResolvedStreamUrl, SabrStreamParams};
use serde::{Deserialize, Serialize};

use crate::error::{YtmError, YtmResult};

/// Preferred audio stream quality when choosing among available YouTube Music formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioQuality {
    /// Data saver (~48 to 64 kbps).
    Low,
    /// Balanced quality (~128 kbps).
    Normal,
    /// High quality (~160 kbps Opus or ~128 to 192 kbps AAC).
    #[default]
    High,
    /// Highest available bitrate (preferring Opus).
    Best,
}

impl AudioQuality {
    /// Target upper bitrate in bps (`None` means unlimited, picking the maximum).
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

/// Client-agnostic description of a candidate audio stream for selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCandidate {
    pub url: String,
    pub mime_type: String,
    pub codec: String,
    pub bitrate_bps: u32,
    pub content_length: Option<u64>,
    pub drm: bool,
    pub sabr: Option<SabrStreamParams>,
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
        !self.drm && (!self.url.trim().is_empty() || self.sabr.is_some()) && (self.is_opus() || self.is_aac())
    }
}

/// Selected ready-to-play YouTube Music audio stream for `pear-audio`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAudioStream {
    pub url: String,
    pub mime_type: String,
    pub codec: String,
    pub bitrate_bps: u32,
    pub content_length: Option<u64>,
    pub is_opus: bool,
    #[serde(default)]
    pub sabr: Option<Box<SabrStreamParams>>,
}

impl ResolvedAudioStream {
    /// Converts the result into `pear_audio::ResolvedStreamUrl` for `HttpRangeStream` or `SabrAudioStream`.
    #[must_use]
    pub fn into_audio_resolved(self) -> ResolvedStreamUrl {
        if let Some(sabr) = self.sabr {
            ResolvedStreamUrl::new_sabr(*sabr, self.content_length, Some(self.mime_type))
        } else {
            ResolvedStreamUrl {
                url: self.url,
                content_length: self.content_length,
                mime_type: Some(self.mime_type),
                sabr: None,
            }
        }
    }
}

/// Selects the best DRM-free audio stream (Opus/AAC) for the requested quality.
///
/// Prefers pure Opus (best quality per bit and 100% pure-Rust `symphonia-opus`),
/// with AAC (`audio/mp4`) as fallback. Picks the highest bitrate within the `AudioQuality` cap;
/// if all streams exceed the cap, picks the closest one below or nearest to it.
pub fn select_best_audio_stream(
    candidates: &[StreamCandidate],
    quality: AudioQuality,
) -> YtmResult<ResolvedAudioStream> {
    let supported: Vec<&StreamCandidate> = candidates.iter().filter(|c| c.is_supported()).collect();
    let pool: Vec<&StreamCandidate> = if supported.is_empty() {
        candidates
            .iter()
            .filter(|c| !c.drm && (!c.url.trim().is_empty() || c.sabr.is_some()))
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
            .max_by_key(|c| (effective_best_bitrate(c), codec_priority(c), c.bitrate_bps))
            .ok_or(YtmError::NoAudioStream)?,
    };

    Ok(ResolvedAudioStream {
        url: chosen.url.clone(),
        mime_type: chosen.mime_type.clone(),
        codec: chosen.codec.clone(),
        bitrate_bps: chosen.bitrate_bps,
        content_length: chosen.content_length,
        is_opus: chosen.is_opus(),
        sabr: chosen.sabr.clone().map(Box::new),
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

fn effective_best_bitrate(candidate: &StreamCandidate) -> u64 {
    let bps = u64::from(candidate.bitrate_bps);
    if candidate.is_opus() {
        bps.saturating_mul(5) / 4
    } else {
        bps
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
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/aac-128".to_owned(),
                mime_type: "audio/mp4".to_owned(),
                codec: "mp4a.40.2".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_500_000),
                drm: false,
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/opus-128".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_400_000),
                drm: false,
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/opus-160".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 160_000,
                content_length: Some(3_200_000),
                drm: false,
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/drm-256".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 256_000,
                content_length: Some(5_000_000),
                drm: true,
                sabr: None,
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
            sabr: None,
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

    #[test]
    fn selects_sabr_only_opus_candidate_and_converts_to_sabr_resolved_url() -> YtmResult<()> {
        let sabr_params = SabrStreamParams {
            abr_url: "https://rr1.googlevideo.com/videoplayback?sabr=1".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 1_700_000_000,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let candidates = vec![
            StreamCandidate {
                url: String::new(),
                mime_type: "audio/mp4".to_owned(),
                codec: "mp4a.40.2".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_500_000),
                drm: false,
                sabr: Some(SabrStreamParams {
                    itag: 140,
                    ..sabr_params.clone()
                }),
            },
            StreamCandidate {
                url: String::new(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 160_000,
                content_length: Some(3_200_000),
                drm: false,
                sabr: Some(sabr_params.clone()),
            },
        ];

        let chosen = select_best_audio_stream(&candidates, AudioQuality::High)?;
        assert!(chosen.is_opus);
        assert_eq!(chosen.sabr.as_deref(), Some(&sabr_params));
        let resolved = chosen.into_audio_resolved();
        assert_eq!(resolved.url, sabr_params.abr_url);
        assert_eq!(resolved.sabr.as_deref(), Some(&sabr_params));
        assert_eq!(resolved.mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(resolved.content_length, Some(3_200_000));
        Ok(())
    }

    #[test]
    fn best_quality_prefers_high_bitrate_aac_over_low_bitrate_opus() -> YtmResult<()> {
        let candidates = vec![
            StreamCandidate {
                url: "https://cdn/opus-50".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 50_000,
                content_length: Some(1_000_000),
                drm: false,
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/aac-256".to_owned(),
                mime_type: "audio/mp4".to_owned(),
                codec: "mp4a.40.2".to_owned(),
                bitrate_bps: 256_000,
                content_length: Some(5_000_000),
                drm: false,
                sabr: None,
            },
        ];

        let best = select_best_audio_stream(&candidates, AudioQuality::Best)?;
        assert_eq!(best.url, "https://cdn/aac-256");
        assert!(!best.is_opus);

        let comparable = vec![
            StreamCandidate {
                url: "https://cdn/aac-131".to_owned(),
                mime_type: "audio/mp4".to_owned(),
                codec: "mp4a.40.2".to_owned(),
                bitrate_bps: 131_000,
                content_length: Some(2_600_000),
                drm: false,
                sabr: None,
            },
            StreamCandidate {
                url: "https://cdn/opus-128".to_owned(),
                mime_type: "audio/webm".to_owned(),
                codec: "opus".to_owned(),
                bitrate_bps: 128_000,
                content_length: Some(2_500_000),
                drm: false,
                sabr: None,
            },
        ];
        let best_comparable = select_best_audio_stream(&comparable, AudioQuality::Best)?;
        assert_eq!(best_comparable.url, "https://cdn/opus-128");
        assert!(best_comparable.is_opus);
        Ok(())
    }
}
