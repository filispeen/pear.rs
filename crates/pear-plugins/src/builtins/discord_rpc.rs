use std::sync::Mutex;
use std::thread;

use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};
use jiff::Timestamp;
use pear_core::{AppEvent, PlaybackStatus, Track};
use tracing::debug;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const DEFAULT_DISCORD_APP_ID: &str = "1580724359516000308";
const SEEK_JUMP_THRESHOLD_MS: u64 = 2_500;

pub const DISCORD_RPC_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "client_id",
        label: "Discord Application ID",
        description: "Discord developer application ID used for Rich Presence IPC.",
        kind: SettingKind::Text {
            default: DEFAULT_DISCORD_APP_ID,
            placeholder: "1580724359516000308",
            secret: false,
        },
    },
    SettingField {
        key: "show_elapsed",
        label: "Show Elapsed Timer",
        description: "Display remaining or elapsed track timestamps in Discord status.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "show_buttons",
        label: "Show YouTube Music Link",
        description: "Add a clickable button to open the current track on YouTube Music.",
        kind: SettingKind::Bool { default: true },
    },
];

/// Serializable, testable snapshot of the Discord Rich Presence activity payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPresencePayload {
    pub details: String,
    pub state: String,
    pub large_image: String,
    pub large_text: String,
    pub start_unix_secs: Option<i64>,
    pub end_unix_secs: Option<i64>,
    pub button_label: Option<String>,
    pub button_url: Option<String>,
}

/// Builds a [`DiscordPresencePayload`] from track metadata and playback state.
#[must_use]
pub fn build_presence_payload(
    track: &Track,
    status: PlaybackStatus,
    position_ms: u64,
    show_elapsed: bool,
    show_buttons: bool,
    now_unix_secs: i64,
) -> DiscordPresencePayload {
    let details = if track.title.trim().is_empty() {
        "Unknown Track".to_owned()
    } else {
        track.title.clone()
    };

    let artists = track.artists_display();
    let state = match status {
        PlaybackStatus::Paused => format!("{artists} (Paused)"),
        _ => artists,
    };

    let large_image = track
        .best_thumbnail(512)
        .map_or_else(|| "pear_logo".to_owned(), |t| t.url.clone());

    let large_text = track
        .album
        .as_ref()
        .map_or_else(|| "pear-rs".to_owned(), |a| a.title.clone());

    let (start_unix_secs, end_unix_secs) =
        if show_elapsed && status == PlaybackStatus::Playing {
            let elapsed_secs = i64::try_from(position_ms / 1_000).unwrap_or(0);
            let start = now_unix_secs.saturating_sub(elapsed_secs);
            let end = track
                .duration()
                .map(|d| start.saturating_add(i64::try_from(d.as_secs()).unwrap_or(0)));
            (Some(start), end)
        } else {
            (None, None)
        };

    let (button_label, button_url) = if show_buttons && !track.id.as_str().trim().is_empty() {
        (
            Some("Listen on YouTube Music".to_owned()),
            Some(format!(
                "https://music.youtube.com/watch?v={}",
                track.id.as_str()
            )),
        )
    } else {
        (None, None)
    };

    DiscordPresencePayload {
        details,
        state,
        large_image,
        large_text,
        start_unix_secs,
        end_unix_secs,
        button_label,
        button_url,
    }
}

enum RpcWorkerMsg {
    Update {
        client_id: String,
        payload: DiscordPresencePayload,
    },
    Clear,
}

fn spawn_rpc_worker() -> flume::Sender<RpcWorkerMsg> {
    let (tx, rx) = flume::bounded::<RpcWorkerMsg>(16);
    let _ = thread::Builder::new()
        .name("pear-discord-rpc".to_owned())
        .spawn(move || {
            let mut active_client_id: Option<String> = None;
            let mut client: Option<DiscordIpcClient> = None;

            while let Ok(msg) = rx.recv() {
                match msg {
                    RpcWorkerMsg::Clear => {
                        if let Some(ipc) = client.as_mut() {
                            let _ = ipc.clear_activity();
                            let _ = ipc.close();
                        }
                        client = None;
                        active_client_id = None;
                    }
                    RpcWorkerMsg::Update { client_id, payload } => {
                        if active_client_id.as_deref() != Some(client_id.as_str()) {
                            if let Some(ipc) = client.as_mut() {
                                let _ = ipc.close();
                            }
                            client = None;
                            active_client_id = Some(client_id.clone());
                        }

                        if client.is_none() {
                            let mut ipc = DiscordIpcClient::new(&client_id);
                            if let Err(err) = ipc.connect() {
                                debug!(%err, "Discord IPC connect skipped (client may not be running)");
                                continue;
                            }
                            client = Some(ipc);
                        }

                        if let Some(ipc) = client.as_mut() {
                            let mut act = activity::Activity::new()
                                .details(&payload.details)
                                .state(&payload.state)
                                .activity_type(activity::ActivityType::Listening)
                                .assets(
                                    activity::Assets::new()
                                        .large_image(&payload.large_image)
                                        .large_text(&payload.large_text),
                                );

                            if let Some(start) = payload.start_unix_secs {
                                let mut ts = activity::Timestamps::new().start(start);
                                if let Some(end) = payload.end_unix_secs {
                                    ts = ts.end(end);
                                }
                                act = act.timestamps(ts);
                            }

                            if let (Some(label), Some(url)) = (
                                payload.button_label.as_deref(),
                                payload.button_url.as_deref(),
                            ) {
                                act = act.buttons(vec![activity::Button::new(label, url)]);
                            }

                            if let Err(err) = ipc.set_activity(act) {
                                debug!(%err, "Discord IPC set_activity failed, resetting connection");
                                let _ = ipc.close();
                                client = None;
                            }
                        }
                    }
                }
            }

            if let Some(mut ipc) = client {
                let _ = ipc.clear_activity();
                let _ = ipc.close();
            }
        });
    tx
}

/// Discord Rich Presence plugin with non-blocking IPC worker thread.
pub struct DiscordRpcPlugin {
    worker: Mutex<Option<flume::Sender<RpcWorkerMsg>>>,
    current_track: Option<Track>,
    status: PlaybackStatus,
    position_ms: u64,
}

impl Default for DiscordRpcPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscordRpcPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self {
            worker: Mutex::new(None),
            current_track: None,
            status: PlaybackStatus::Stopped,
            position_ms: 0,
        }
    }

    fn send_worker(&self, msg: RpcWorkerMsg) {
        if let Ok(mut guard) = self.worker.lock() {
            let tx = guard.get_or_insert_with(spawn_rpc_worker);
            let _ = tx.try_send(msg);
        }
    }

    fn push_presence(&self, settings: &PluginSettings) {
        let Some(track) = &self.current_track else {
            self.send_worker(RpcWorkerMsg::Clear);
            return;
        };
        if self.status == PlaybackStatus::Stopped {
            self.send_worker(RpcWorkerMsg::Clear);
            return;
        }

        let raw_id = settings.get_str("client_id", DEFAULT_DISCORD_APP_ID).trim();
        let client_id = if raw_id.is_empty() {
            DEFAULT_DISCORD_APP_ID.to_owned()
        } else {
            raw_id.to_owned()
        };
        let show_elapsed = settings.get_bool("show_elapsed", true);
        let show_buttons = settings.get_bool("show_buttons", true);
        let now_secs = Timestamp::now().as_second();

        let payload = build_presence_payload(
            track,
            self.status,
            self.position_ms,
            show_elapsed,
            show_buttons,
            now_secs,
        );
        self.send_worker(RpcWorkerMsg::Update { client_id, payload });
    }
}

impl PearPlugin for DiscordRpcPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "discord-rpc",
            name: "Discord Rich Presence",
            category: PluginCategory::Integrations,
            description: "Show listening status with track cover, timer, and link.",
            default_enabled: false,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        DISCORD_RPC_SCHEMA
    }

    fn on_enable(&mut self, _ctx: &PluginContext, settings: &PluginSettings) {
        self.push_presence(settings);
    }

    fn on_disable(&mut self, _ctx: &PluginContext) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.try_send(RpcWorkerMsg::Clear);
        }
    }

    fn on_settings_changed(&mut self, _ctx: &PluginContext, settings: &PluginSettings) {
        self.push_presence(settings);
    }

    fn on_event(&mut self, _ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(track) => {
                self.current_track = track.clone();
                self.position_ms = 0;
                self.push_presence(settings);
            }
            AppEvent::PlayerStateChanged(snapshot) => {
                let status_changed = self.status != snapshot.status;
                let track_changed = self
                    .current_track
                    .as_ref()
                    .map(|t| &t.id)
                    != snapshot.current_track.as_ref().map(|t| &t.id);
                self.current_track = snapshot.current_track.clone();
                self.status = snapshot.status;
                self.position_ms = snapshot.position_ms;
                if status_changed || track_changed {
                    self.push_presence(settings);
                }
            }
            AppEvent::PlaybackPositionTick { position_ms, .. } => {
                let prev = self.position_ms;
                self.position_ms = *position_ms;
                // Only push an RPC update if the user sought by more than 2.5 seconds.
                if position_ms.abs_diff(prev) > SEEK_JUMP_THRESHOLD_MS {
                    self.push_presence(settings);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use pear_core::{AlbumRef, ArtistRef, Thumbnail, TrackId};

    use super::*;

    fn sample_track() -> Track {
        let mut track = Track::new(TrackId::new("dQw4w9WgXcQ"), "Harder, Better, Faster, Stronger");
        track.artists = vec![ArtistRef::new(None, "Daft Punk")];
        track.album = Some(AlbumRef {
            id: None,
            title: "Discovery".to_owned(),
        });
        track.duration_ms = Some(224_000);
        track.thumbnails = vec![Thumbnail::new(
            "https://lh3.googleusercontent.com/cover",
            Some(512),
            Some(512),
        )];
        track
    }

    #[test]
    fn build_presence_payload_computes_timestamps_and_ytm_link() {
        let track = sample_track();
        let payload = build_presence_payload(
            &track,
            PlaybackStatus::Playing,
            24_000,
            true,
            true,
            1_700_000_100,
        );

        assert_eq!(payload.details, "Harder, Better, Faster, Stronger");
        assert_eq!(payload.state, "Daft Punk");
        assert_eq!(payload.large_image, "https://lh3.googleusercontent.com/cover");
        assert_eq!(payload.large_text, "Discovery");
        assert_eq!(payload.start_unix_secs, Some(1_700_000_076));
        assert_eq!(payload.end_unix_secs, Some(1_700_000_300));
        assert_eq!(
            payload.button_url.as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
    }

    #[test]
    fn build_presence_payload_omits_timestamps_when_paused_or_disabled() {
        let track = sample_track();
        let payload = build_presence_payload(
            &track,
            PlaybackStatus::Paused,
            24_000,
            true,
            false,
            1_700_000_100,
        );

        assert_eq!(payload.state, "Daft Punk (Paused)");
        assert_eq!(payload.start_unix_secs, None);
        assert_eq!(payload.end_unix_secs, None);
        assert_eq!(payload.button_url, None);
    }

    #[test]
    fn on_disable_does_not_spawn_worker_and_clears_active_worker_non_blockingly() {
        let (bus, _rx) = pear_core::EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let mut plugin = DiscordRpcPlugin::new();

        // Fresh plugin with no worker must remain None on disable.
        plugin.on_disable(&ctx);
        assert!(plugin.worker.lock().is_ok_and(|g| g.is_none()));

        // Active worker receives Clear and its sender is taken without blocking.
        let (tx, rx) = flume::bounded::<RpcWorkerMsg>(1);
        if let Ok(mut guard) = plugin.worker.lock() {
            *guard = Some(tx);
        }
        plugin.on_disable(&ctx);
        assert!(plugin.worker.lock().is_ok_and(|g| g.is_none()));
        assert!(matches!(rx.try_recv().ok(), Some(RpcWorkerMsg::Clear)));
    }
}
