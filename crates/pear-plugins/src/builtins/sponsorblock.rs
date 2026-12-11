use std::collections::HashSet;

use pear_core::{AppCommand, AppEvent, SponsorCategory, SponsorSegment, TrackId};
use serde::Deserialize;
use tracing::debug;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const SPONSORBLOCK_API_URL: &str = "https://sponsor.ajay.app/api/skipSegments";
const SPONSORBLOCK_CATEGORIES_JSON: &str =
    r#"["music_offtopic","intro","outro","interaction","sponsor","selfpromo"]"#;

pub const SPONSORBLOCK_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "skip_music_offtopic",
        label: "Skip Non-Music Sections",
        description: "Automatically jump past non-music video segments.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "skip_intro_outro",
        label: "Skip Intros and Outros",
        description: "Automatically skip intro and outro segments when marked.",
        kind: SettingKind::Bool { default: true },
    },
];

#[derive(Debug, Deserialize)]
struct RawSponsorSegment {
    category: String,
    segment: [f64; 2],
}

/// Parses SponsorBlock `/api/skipSegments` JSON payload into domain [`SponsorSegment`] entries.
#[must_use]
pub fn parse_sponsorblock_json(json_text: &str) -> Vec<SponsorSegment> {
    let Ok(raw_items) = serde_json::from_str::<Vec<RawSponsorSegment>>(json_text) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let Some(category) = map_category(&item.category) else {
            continue;
        };
        let start_sec = item.segment[0];
        let end_sec = item.segment[1];
        if !start_sec.is_finite() || !end_sec.is_finite() || start_sec < 0.0 || end_sec <= start_sec
        {
            continue;
        }
        out.push(SponsorSegment {
            start_ms: (start_sec * 1000.0).round() as u64,
            end_ms: (end_sec * 1000.0).round() as u64,
            category,
        });
    }
    out.sort_by_key(|seg| seg.start_ms);
    out
}

fn map_category(raw: &str) -> Option<SponsorCategory> {
    match raw {
        "music_offtopic" => Some(SponsorCategory::MusicOfftopic),
        "intro" => Some(SponsorCategory::Intro),
        "outro" => Some(SponsorCategory::Outro),
        "interaction" => Some(SponsorCategory::Interaction),
        "sponsor" => Some(SponsorCategory::Sponsor),
        "selfpromo" => Some(SponsorCategory::SelfPromo),
        _ => None,
    }
}

fn should_skip_category(category: SponsorCategory, settings: &PluginSettings) -> bool {
    match category {
        SponsorCategory::MusicOfftopic => settings.get_bool("skip_music_offtopic", true),
        SponsorCategory::Intro | SponsorCategory::Outro => {
            settings.get_bool("skip_intro_outro", true)
        }
        SponsorCategory::Sponsor
        | SponsorCategory::SelfPromo
        | SponsorCategory::Interaction => true,
    }
}

/// SponsorBlock plugin: fetches skip segments for each track and auto-skips non-music sections.
#[derive(Default)]
pub struct SponsorBlockPlugin {
    active_track_id: Option<TrackId>,
    active_segments: Vec<SponsorSegment>,
    skipped_starts_ms: HashSet<u64>,
}

impl SponsorBlockPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PearPlugin for SponsorBlockPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "sponsorblock",
            name: "SponsorBlock",
            category: PluginCategory::Playback,
            description: "Auto-skip non-music segments (intro, outro, interaction, off-topic).",
            default_enabled: true,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        SPONSORBLOCK_SCHEMA
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        if let Some(track_id) = self.active_track_id.clone() {
            ctx.publish_event(AppEvent::SponsorSegmentsLoaded {
                track_id,
                segments: Vec::new(),
            });
        }
        self.active_segments.clear();
        self.skipped_starts_ms.clear();
    }

    fn on_event(&mut self, ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(maybe_track) => {
                self.active_segments.clear();
                self.skipped_starts_ms.clear();
                self.active_track_id = maybe_track.as_ref().map(|t| t.id.clone());

                let Some(track) = maybe_track else {
                    return;
                };
                let Some(handle) = ctx.runtime().cloned() else {
                    return;
                };
                let client = ctx.http_client().clone();
                let ctx_clone = ctx.clone();
                let track_id = track.id.clone();

                handle.spawn(async move {
                    match client
                        .get(SPONSORBLOCK_API_URL)
                        .query(&[
                            ("videoID", track_id.as_str()),
                            ("categories", SPONSORBLOCK_CATEGORIES_JSON),
                        ])
                        .send()
                        .await
                    {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(body) = resp.text().await {
                                let segments = parse_sponsorblock_json(&body);
                                ctx_clone.publish_event(AppEvent::SponsorSegmentsLoaded {
                                    track_id,
                                    segments,
                                });
                            }
                        }
                        Ok(resp) => {
                            debug!(
                                status = %resp.status(),
                                track = track_id.as_str(),
                                "no SponsorBlock segments found"
                            );
                        }
                        Err(err) => {
                            debug!(%err, "SponsorBlock request failed");
                        }
                    }
                });
            }
            AppEvent::SponsorSegmentsLoaded { track_id, segments } => {
                if self.active_track_id.as_ref() == Some(track_id) {
                    self.active_segments = segments.clone();
                    self.skipped_starts_ms.clear();
                }
            }
            AppEvent::PlaybackPositionTick { position_ms, .. } => {
                for seg in &self.active_segments {
                    if seg.contains(*position_ms)
                        && should_skip_category(seg.category, settings)
                        && self.skipped_starts_ms.insert(seg.start_ms)
                    {
                        ctx.send_command(AppCommand::SeekTo {
                            position_ms: seg.end_ms,
                        });
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use pear_core::{EventBus, Track};

    use super::*;

    #[test]
    fn parse_sponsorblock_json_maps_categories_and_ignores_invalid() {
        let payload = r#"[
            {"category": "intro", "segment": [0.0, 12.5]},
            {"category": "music_offtopic", "segment": [180.25, 210.0]},
            {"category": "unknown_cat", "segment": [10.0, 20.0]},
            {"category": "sponsor", "segment": [50.0, 40.0]}
        ]"#;
        let segments = parse_sponsorblock_json(payload);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].category, SponsorCategory::Intro);
        assert_eq!(segments[0].start_ms, 0);
        assert_eq!(segments[0].end_ms, 12_500);
        assert_eq!(segments[1].category, SponsorCategory::MusicOfftopic);
        assert_eq!(segments[1].start_ms, 180_250);
    }

    #[test]
    fn auto_skip_emits_seek_once_per_segment_and_respects_settings() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let mut plugin = SponsorBlockPlugin::new();
        let settings = PluginSettings::from_schema(SPONSORBLOCK_SCHEMA);

        let track = Track::new(TrackId::new("sb_test_1"), "Test Song");
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(track)));
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::SponsorSegmentsLoaded {
                track_id: TrackId::new("sb_test_1"),
                segments: vec![SponsorSegment {
                    start_ms: 10_000,
                    end_ms: 25_000,
                    category: SponsorCategory::MusicOfftopic,
                }],
            },
        );

        // Before segment: no seek.
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::PlaybackPositionTick {
                position_ms: 5_000,
                duration_ms: 120_000,
            },
        );
        assert!(cmd_rx.try_recv().is_err());

        // Inside segment: skips once to 25_000.
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::PlaybackPositionTick {
                position_ms: 12_000,
                duration_ms: 120_000,
            },
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(AppCommand::SeekTo { position_ms: 25_000 })
        ));

        // Second tick in same segment does not re-emit seek.
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::PlaybackPositionTick {
                position_ms: 12_500,
                duration_ms: 120_000,
            },
        );
        assert!(cmd_rx.try_recv().is_err());
    }
}
