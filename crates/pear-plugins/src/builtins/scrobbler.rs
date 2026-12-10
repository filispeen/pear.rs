use std::collections::BTreeMap;

use jiff::Timestamp;
use pear_core::{AppEvent, Track};
use pear_storage::{
    PendingScrobble, SECRET_LASTFM_SESSION, SECRET_LISTENBRAINZ_TOKEN, SecretVault,
};
use reqwest::Client;
use serde_json::{Value, json};
use tracing::debug;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const LASTFM_API_URL: &str = "https://ws.audioscrobbler.com/2.0/";
const LISTENBRAINZ_SUBMIT_URL: &str = "https://api.listenbrainz.org/1/submit-listens";
const MIN_TRACK_DURATION_MS: u64 = 30_000;
const MAX_SCROBBLE_WAIT_MS: u64 = 240_000;
const FLUSH_BATCH_LIMIT: usize = 25;

pub const SCROBBLER_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "provider",
        label: "Scrobble Service",
        description: "Target listening history service.",
        kind: SettingKind::Select {
            default: "lastfm",
            options: &["lastfm", "listenbrainz"],
        },
    },
    SettingField {
        key: "min_percent",
        label: "Scrobble Threshold",
        description: "Percentage of track played before recording a scrobble.",
        kind: SettingKind::Int {
            default: 50,
            min: 25,
            max: 95,
            step: 5,
            unit: "%",
        },
    },
    SettingField {
        key: "lastfm_api_key",
        label: "Last.fm API Key",
        description: "Last.fm application API key (session token is stored in the OS keyring).",
        kind: SettingKind::Text {
            default: "",
            placeholder: "Enter Last.fm API key",
            secret: false,
        },
    },
    SettingField {
        key: "lastfm_api_secret",
        label: "Last.fm API Secret",
        description: "Last.fm shared secret used to sign scrobble requests.",
        kind: SettingKind::Text {
            default: "",
            placeholder: "Enter Last.fm API secret",
            secret: true,
        },
    },
];

/// Evaluates whether a track playback qualifies for scrobbling under Last.fm / ListenBrainz rules.
///
/// Tracks shorter than 30 seconds are skipped. Otherwise, scrobbling triggers once the listener
/// reaches `min_percent`% of the duration or 4 minutes (240 seconds), whichever comes first.
#[must_use]
pub fn should_scrobble(played_ms: u64, duration_ms: u64, min_percent: i64) -> bool {
    if duration_ms < MIN_TRACK_DURATION_MS {
        return false;
    }
    let pct = u64::try_from(min_percent.clamp(25, 95)).unwrap_or(50);
    let pct_threshold = duration_ms.saturating_mul(pct) / 100;
    let required_ms = pct_threshold.min(MAX_SCROBBLE_WAIT_MS);
    played_ms >= required_ms
}

/// Builds a ListenBrainz `/1/submit-listens` JSON payload for a single scrobble.
#[must_use]
pub fn build_listenbrainz_single_payload(track: &Track, started_at_secs: i64) -> Value {
    let mut track_meta = serde_json::Map::new();
    track_meta.insert("artist_name".to_owned(), json!(track.artists_display()));
    track_meta.insert("track_name".to_owned(), json!(track.title));
    if let Some(album) = &track.album {
        track_meta.insert("release_name".to_owned(), json!(album.title));
    }

    json!({
        "listen_type": "single",
        "payload": [{
            "listened_at": started_at_secs,
            "track_metadata": track_meta,
        }]
    })
}

/// Computes the Last.fm API signature (`md5(sorted_params + secret)`).
#[must_use]
pub fn lastfm_api_signature(params: &BTreeMap<String, String>, api_secret: &str) -> String {
    let mut material = String::new();
    for (k, v) in params {
        material.push_str(k);
        material.push_str(v);
    }
    material.push_str(api_secret);
    md5_hex(material.as_bytes())
}

/// Pure-Rust RFC 1321 MD5 hex digest for Last.fm `api_sig` signing without extra crates.
#[must_use]
pub fn md5_hex(input: &[u8]) -> String {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a,
        0xa830_4613, 0xfd46_9501, 0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be,
        0x6b90_1122, 0xfd98_7193, 0xa679_438e, 0x49b4_0821, 0xf61e_2562, 0xc040_b340,
        0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d, 0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8,
        0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed, 0xa9e3_e905, 0xfcef_a3f8,
        0x676f_02d9, 0x8d2a_4c8a, 0xfffa_3942, 0x8771_f681, 0x6d9d_6122, 0xfde5_380c,
        0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70, 0x289b_7ec6, 0xeaa1_27fa,
        0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665,
        0xf429_2244, 0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92,
        0xffef_f47d, 0x8584_5dd1, 0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1,
        0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb, 0xeb86_d391,
    ];

    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    for chunk in msg.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (idx, word) in words.iter_mut().enumerate() {
            let offset = idx * 4;
            *word = u32::from_le_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }

        let mut a = a0;
        let mut b = b0;
        let mut c = c0;
        let mut d = d0;

        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(words[g]);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[i]));
            a = temp;
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());

    let mut hex = String::with_capacity(32);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[derive(Clone)]
struct ScrobblerConfig {
    provider: String,
    lastfm_api_key: String,
    lastfm_api_secret: String,
}

async fn submit_single_scrobble(
    client: &Client,
    secrets: Option<&SecretVault>,
    cfg: &ScrobblerConfig,
    item: &PendingScrobble,
) -> Result<(), String> {
    let started_at_secs = item.started_at_ms / 1_000;

    if cfg.provider == "listenbrainz" {
        let Some(token) = secrets
            .and_then(|v| v.get(SECRET_LISTENBRAINZ_TOKEN).ok().flatten())
            .filter(|t| !t.trim().is_empty())
        else {
            return Err("ListenBrainz token not configured in keyring".to_owned());
        };
        let payload = build_listenbrainz_single_payload(&item.track, started_at_secs);
        let resp = client
            .post(LISTENBRAINZ_SUBMIT_URL)
            .header("Authorization", format!("Token {token}"))
            .json(&payload)
            .send()
            .await
            .map_err(|err| err.to_string())?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("ListenBrainz HTTP {}", resp.status()))
        }
    } else {
        if cfg.lastfm_api_key.trim().is_empty() || cfg.lastfm_api_secret.trim().is_empty() {
            return Err("Last.fm API key or secret not configured".to_owned());
        }
        let Some(session_key) = secrets
            .and_then(|v| v.get(SECRET_LASTFM_SESSION).ok().flatten())
            .filter(|t| !t.trim().is_empty())
        else {
            return Err("Last.fm session key not configured in keyring".to_owned());
        };

        let mut params = BTreeMap::new();
        params.insert("api_key".to_owned(), cfg.lastfm_api_key.clone());
        params.insert("artist".to_owned(), item.track.artists_display());
        params.insert("method".to_owned(), "track.scrobble".to_owned());
        params.insert("sk".to_owned(), session_key);
        params.insert("timestamp".to_owned(), started_at_secs.to_string());
        params.insert("track".to_owned(), item.track.title.clone());
        if let Some(album) = &item.track.album {
            params.insert("album".to_owned(), album.title.clone());
        }

        let api_sig = lastfm_api_signature(&params, &cfg.lastfm_api_secret);
        let mut form: Vec<(String, String)> = params.into_iter().collect();
        form.push(("api_sig".to_owned(), api_sig));
        form.push(("format".to_owned(), "json".to_owned()));

        let resp = client
            .post(LASTFM_API_URL)
            .form(&form)
            .send()
            .await
            .map_err(|err| err.to_string())?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("Last.fm HTTP {}", resp.status()))
        }
    }
}

fn spawn_flush_queue(ctx: &PluginContext, settings: &PluginSettings) {
    let (Some(handle), Some(db)) = (ctx.runtime().cloned(), ctx.db().cloned()) else {
        return;
    };
    let client = ctx.http_client().clone();
    let secrets = ctx.secrets().cloned();
    let cfg = ScrobblerConfig {
        provider: settings.get_str("provider", "lastfm").to_owned(),
        lastfm_api_key: settings.get_str("lastfm_api_key", "").to_owned(),
        lastfm_api_secret: settings.get_str("lastfm_api_secret", "").to_owned(),
    };

    handle.spawn(async move {
        let db_read = db.clone();
        let pending = tokio::task::spawn_blocking(move || {
            db_read.list_pending_scrobbles(FLUSH_BATCH_LIMIT)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

        for item in pending {
            match submit_single_scrobble(&client, secrets.as_ref(), &cfg, &item).await {
                Ok(()) => {
                    let db_del = db.clone();
                    let id = item.id;
                    let _ = tokio::task::spawn_blocking(move || db_del.delete_pending_scrobble(id))
                        .await;
                }
                Err(err) => {
                    debug!(scrobble_id = item.id, %err, "scrobble deferred in SQLite retry queue");
                    let db_err = db.clone();
                    let id = item.id;
                    let _ = tokio::task::spawn_blocking(move || {
                        db_err.mark_scrobble_failed(id, &err)
                    })
                    .await;
                    // Stop flushing further items in this cycle if credentials or network are unavailable.
                    break;
                }
            }
        }
    });
}

/// Last.fm and ListenBrainz scrobbler backed by a persistent SQLite offline retry queue.
#[derive(Default)]
pub struct ScrobblerPlugin {
    active_track: Option<Track>,
    started_at_ms: i64,
    scrobbled_current: bool,
}

impl ScrobblerPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PearPlugin for ScrobblerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "scrobbler",
            name: "Scrobbler",
            category: PluginCategory::Integrations,
            description: "Scrobble listening history to Last.fm and ListenBrainz with offline retry queue.",
            default_enabled: false,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        SCROBBLER_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        spawn_flush_queue(ctx, settings);
    }

    fn on_event(&mut self, ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(maybe_track) => {
                self.active_track = maybe_track.clone();
                self.started_at_ms = Timestamp::now().as_millisecond();
                self.scrobbled_current = false;
                if maybe_track.is_some() {
                    spawn_flush_queue(ctx, settings);
                }
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                if self.scrobbled_current {
                    return;
                }
                let Some(track) = self.active_track.clone() else {
                    return;
                };
                let effective_duration = if *duration_ms > 0 {
                    *duration_ms
                } else {
                    track.duration_ms.unwrap_or(0)
                };
                let min_percent = settings.get_i64("min_percent", 50);
                if !should_scrobble(*position_ms, effective_duration, min_percent) {
                    return;
                }

                self.scrobbled_current = true;
                let started_at_ms = self.started_at_ms;

                if let (Some(handle), Some(db)) = (ctx.runtime().cloned(), ctx.db().cloned()) {
                    let ctx_clone = ctx.clone();
                    let settings_clone = settings.clone();
                    handle.spawn(async move {
                        let enqueue_res = tokio::task::spawn_blocking(move || {
                            db.enqueue_scrobble(&track, started_at_ms)
                        })
                        .await;
                        if matches!(enqueue_res, Ok(Ok(_))) {
                            spawn_flush_queue(&ctx_clone, &settings_clone);
                        }
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use pear_core::{AlbumRef, ArtistRef, TrackId};

    use super::*;

    #[test]
    fn scrobble_threshold_follows_percentage_and_four_minute_cap() {
        // Tracks shorter than 30s never scrobble.
        assert!(!should_scrobble(25_000, 29_000, 50));

        // 3-minute track at 50% -> 90s.
        assert!(!should_scrobble(89_999, 180_000, 50));
        assert!(should_scrobble(90_000, 180_000, 50));

        // 12-minute track capped at 4 minutes (240s).
        assert!(!should_scrobble(239_000, 720_000, 50));
        assert!(should_scrobble(240_000, 720_000, 50));
    }

    #[test]
    fn md5_hex_matches_rfc1321_vectors_and_lastfm_signature() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );

        let mut params = BTreeMap::new();
        params.insert("method".to_owned(), "track.scrobble".to_owned());
        params.insert("api_key".to_owned(), "key123".to_owned());
        let sig = lastfm_api_signature(&params, "secret456");
        assert_eq!(sig, md5_hex(b"api_keykey123methodtrack.scrobblesecret456"));
    }

    #[test]
    fn listenbrainz_payload_contains_expected_metadata() {
        let mut track = Track::new(TrackId::new("lb1"), "Around the World");
        track.artists = vec![ArtistRef::new(None, "Daft Punk")];
        track.album = Some(AlbumRef {
            id: None,
            title: "Homework".to_owned(),
        });

        let payload = build_listenbrainz_single_payload(&track, 1_700_000_000);
        assert_eq!(payload["listen_type"], "single");
        assert_eq!(payload["payload"][0]["listened_at"], 1_700_000_000);
        assert_eq!(
            payload["payload"][0]["track_metadata"]["artist_name"],
            "Daft Punk"
        );
        assert_eq!(
            payload["payload"][0]["track_metadata"]["track_name"],
            "Around the World"
        );
        assert_eq!(
            payload["payload"][0]["track_metadata"]["release_name"],
            "Homework"
        );
    }
}
