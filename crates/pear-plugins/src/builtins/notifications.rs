use notify_rust::Notification;
use pear_core::{AppEvent, Track, TrackId};
use tracing::debug;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const NOTIFICATIONS_SCHEMA: &[SettingField] = &[SettingField {
    key: "show_cover",
    label: "Include Cover Art",
    description: "Attach cached album artwork to OS track-change notifications.",
    kind: SettingKind::Bool { default: true },
}];

/// Formats the `(summary, body)` text pair for an OS track-change notification.
#[must_use]
pub fn format_notification_text(track: &Track) -> (String, String) {
    let summary = if track.title.trim().is_empty() {
        "Now Playing".to_owned()
    } else {
        track.title.clone()
    };

    let artists = track.artists_display();
    let body = match &track.album {
        Some(album) if !album.title.trim().is_empty() => format!("{artists} - {}", album.title),
        _ => artists,
    };
    (summary, body)
}

/// Native desktop notifications plugin powered by `notify-rust`.
#[derive(Default)]
pub struct NotificationsPlugin {
    last_notified_id: Option<TrackId>,
}

impl NotificationsPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PearPlugin for NotificationsPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "notifications",
            name: "Notifications",
            category: PluginCategory::Integrations,
            description: "Native OS track-change notifications with cover art.",
            default_enabled: true,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        NOTIFICATIONS_SCHEMA
    }

    fn on_disable(&mut self, _ctx: &PluginContext) {
        self.last_notified_id = None;
    }

    fn on_event(&mut self, ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        let AppEvent::TrackChanged(maybe_track) = event else {
            return;
        };

        let Some(track) = maybe_track else {
            self.last_notified_id = None;
            return;
        };

        if self.last_notified_id.as_ref() == Some(&track.id) {
            return;
        }
        self.last_notified_id = Some(track.id.clone());

        let Some(handle) = ctx.runtime().cloned() else {
            return;
        };
        let (summary, body) = format_notification_text(track);
        let show_cover = settings.get_bool("show_cover", true);
        let cover_url = track.best_thumbnail(256).map(|t| t.url.clone());
        let cover_cache = ctx.cover_cache().cloned();

        handle.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let mut notif = Notification::new();
                notif.appname("pear-rs").summary(&summary).body(&body);

                if show_cover
                    && let (Some(cache), Some(url)) = (cover_cache, cover_url)
                    && let Some(path) = cache.get_path(&url)
                    && let Some(path_str) = path.to_str()
                {
                    notif.image_path(path_str);
                }

                if let Err(err) = notif.show() {
                    debug!(%err, "failed to show OS track notification");
                }
            })
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use pear_core::{AlbumRef, ArtistRef};

    use super::*;

    #[test]
    fn format_notification_text_includes_artists_and_optional_album() {
        let mut track = Track::new(TrackId::new("n1"), "Instant Crush");
        track.artists = vec![ArtistRef::new(None, "Daft Punk")];
        track.album = Some(AlbumRef {
            id: None,
            title: "Random Access Memories".to_owned(),
        });

        let (summary, body) = format_notification_text(&track);
        assert_eq!(summary, "Instant Crush");
        assert_eq!(body, "Daft Punk - Random Access Memories");

        track.album = None;
        let (_, body_no_album) = format_notification_text(&track);
        assert_eq!(body_no_album, "Daft Punk");
    }
}
