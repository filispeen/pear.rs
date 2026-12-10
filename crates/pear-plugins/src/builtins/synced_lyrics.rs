use std::sync::{Arc, Mutex};

use pear_core::{AppEvent, TrackId};
use serde::Deserialize;
use tracing::debug;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const LRCLIB_API_URL: &str = "https://lrclib.net/api/get";

pub const LYRICS_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "auto_scroll",
        label: "Auto-Scroll Lyrics",
        description: "Keep the active lyric line centered during playback.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "provider",
        label: "Primary Provider",
        description: "Preferred lyrics source before falling back to YouTube Music.",
        kind: SettingKind::Select {
            default: "lrclib",
            options: &["lrclib", "ytmusic"],
        },
    },
];

/// A single timestamped lyric line parsed from LRC format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
}

/// Loaded lyrics payload for a track (synced LRC lines and/or plain text fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsSnapshot {
    pub track_id: TrackId,
    pub source: String,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
}

/// Shared UI-observable lyrics state for the active track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LyricsState {
    #[default]
    Idle,
    Loading(TrackId),
    Loaded(LyricsSnapshot),
    Unavailable(TrackId),
}

/// Thread-safe handle shared between [`SyncedLyricsPlugin`] and the GPUI Lyrics tab.
pub type SharedLyricsStore = Arc<Mutex<LyricsState>>;

/// Creates a new empty [`SharedLyricsStore`].
#[must_use]
pub fn new_shared_lyrics_store() -> SharedLyricsStore {
    Arc::new(Mutex::new(LyricsState::Idle))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibResponse {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

/// Parses an LRC string (`[mm:ss.xx]` or `[mm:ss.xxx]`, including multi-tag lines) into sorted [`LyricLine`]s.
#[must_use]
pub fn parse_lrc(input: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw_line in input.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps = Vec::new();

        while rest.starts_with('[') {
            let Some(close_idx) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close_idx];
            if let Some(ms) = parse_lrc_timestamp(tag) {
                timestamps.push(ms);
                rest = &rest[close_idx + 1..];
            } else {
                // Metadata tag such as [ar:...] or [ti:...]
                rest = &rest[close_idx + 1..];
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_owned();
        for time_ms in timestamps {
            lines.push(LyricLine {
                time_ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|line| line.time_ms);
    lines
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (mins_str, sec_part) = tag.split_once(':')?;
    let mins: u64 = mins_str.trim().parse().ok()?;
    let (secs_str, frac_str) = match sec_part.split_once('.') {
        Some((s, f)) => (s, Some(f)),
        None => (sec_part, None),
    };
    let secs: u64 = secs_str.trim().parse().ok()?;
    let millis: u64 = match frac_str {
        None => 0,
        Some(frac) => {
            let digits: String = frac.chars().take(3).collect();
            let parsed: u64 = digits.parse().ok()?;
            match digits.len() {
                1 => parsed * 100,
                2 => parsed * 10,
                3 => parsed,
                _ => 0,
            }
        }
    };
    Some(mins.saturating_mul(60_000) + secs.saturating_mul(1_000) + millis)
}

/// Returns the index of the active lyric line at `position_ms`, or `None` if before the first line.
#[must_use]
pub fn active_line_index(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let next_idx = lines.partition_point(|line| line.time_ms <= position_ms);
    next_idx.checked_sub(1)
}

/// Synced Lyrics plugin fetching LRC lyrics from LRCLib with YouTube Music fallback.
pub struct SyncedLyricsPlugin {
    store: SharedLyricsStore,
}

impl SyncedLyricsPlugin {
    #[must_use]
    pub fn new(store: SharedLyricsStore) -> Self {
        Self { store }
    }

    fn set_state(&self, state: LyricsState) {
        if let Ok(mut guard) = self.store.lock() {
            *guard = state;
        }
    }
}

impl PearPlugin for SyncedLyricsPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "synced-lyrics",
            name: "Synced Lyrics",
            category: PluginCategory::Ui,
            description: "Time-synced LRC lyrics from LRCLib with YouTube Music fallback.",
            default_enabled: true,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::RightPanelLyrics,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        LYRICS_SCHEMA
    }

    fn on_disable(&mut self, _ctx: &PluginContext) {
        self.set_state(LyricsState::Idle);
    }

    fn on_event(&mut self, ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        let AppEvent::TrackChanged(maybe_track) = event else {
            return;
        };

        let Some(track) = maybe_track else {
            self.set_state(LyricsState::Idle);
            return;
        };

        let track_id = track.id.clone();
        self.set_state(LyricsState::Loading(track_id.clone()));

        let Some(handle) = ctx.runtime().cloned() else {
            return;
        };
        let client = ctx.http_client().clone();
        let ytm_provider = ctx.ytm_provider().cloned();
        let store = Arc::clone(&self.store);
        let prefer_lrclib = settings.get_str("provider", "lrclib") == "lrclib";
        let title = track.title.clone();
        let artist = track.artists_display();
        let duration_secs = track.duration().map(|d| d.as_secs());

        handle.spawn(async move {
            let mut snapshot: Option<LyricsSnapshot> = None;

            if prefer_lrclib {
                let mut req = client
                    .get(LRCLIB_API_URL)
                    .query(&[("track_name", title.as_str()), ("artist_name", artist.as_str())]);
                if let Some(secs) = duration_secs {
                    req = req.query(&[("duration", secs.to_string())]);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(parsed) = resp.json::<LrcLibResponse>().await {
                            let synced = parsed
                                .synced_lyrics
                                .as_deref()
                                .map(parse_lrc)
                                .unwrap_or_default();
                            if !synced.is_empty() || parsed.plain_lyrics.is_some() {
                                snapshot = Some(LyricsSnapshot {
                                    track_id: track_id.clone(),
                                    source: "LRCLib".to_owned(),
                                    synced,
                                    plain: parsed.plain_lyrics,
                                });
                            }
                        }
                    }
                    Ok(resp) => {
                        debug!(status = %resp.status(), "LRCLib returned no lyrics");
                    }
                    Err(err) => {
                        debug!(%err, "LRCLib request failed");
                    }
                }
            }

            if snapshot.is_none()
                && let Some(provider) = ytm_provider
                && let Ok(Some(ytm_lyrics)) = provider.lyrics(&track_id).await
            {
                snapshot = Some(LyricsSnapshot {
                    track_id: track_id.clone(),
                    source: ytm_lyrics
                        .source
                        .unwrap_or_else(|| "YouTube Music".to_owned()),
                    synced: Vec::new(),
                    plain: Some(ytm_lyrics.text),
                });
            }

            if let Ok(mut guard) = store.lock() {
                // Only write if this track is still the one being loaded.
                let still_relevant = matches!(&*guard, LyricsState::Loading(id) if *id == track_id);
                if still_relevant {
                    *guard = match snapshot {
                        Some(snap) => LyricsState::Loaded(snap),
                        None => LyricsState::Unavailable(track_id),
                    };
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_handles_centiseconds_milliseconds_and_multi_tags() {
        let lrc = "\
[ar:Daft Punk]
[00:12.50]First line
[00:05.125]Earlier line
[00:20.00][01:05.25]Chorus
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].time_ms, 5_125);
        assert_eq!(lines[0].text, "Earlier line");
        assert_eq!(lines[1].time_ms, 12_500);
        assert_eq!(lines[1].text, "First line");
        assert_eq!(lines[2].time_ms, 20_000);
        assert_eq!(lines[2].text, "Chorus");
        assert_eq!(lines[3].time_ms, 65_250);
        assert_eq!(lines[3].text, "Chorus");
    }

    #[test]
    fn active_line_index_tracks_playback_position() {
        let lines = parse_lrc("[00:10.00]A\n[00:20.00]B\n[00:30.00]C\n");
        assert_eq!(active_line_index(&lines, 0), None);
        assert_eq!(active_line_index(&lines, 9_999), None);
        assert_eq!(active_line_index(&lines, 10_000), Some(0));
        assert_eq!(active_line_index(&lines, 24_000), Some(1));
        assert_eq!(active_line_index(&lines, 99_000), Some(2));
    }
}
