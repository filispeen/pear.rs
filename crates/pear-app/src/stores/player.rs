use std::path::{Path, PathBuf};

use gpui_kit::Context;
use pear_core::{AppEvent, EventBus, PlayerSnapshot, PluginsConfig, QueueEntry};
use pear_plugins::SharedLyricsStore;

use crate::data::{CoverArtCache, UiDataClient};

const MAX_PREFETCH_COVERS: usize = 256;

/// Reactive GPUI store for playback state, queue, lyrics, visualizer spectrum, and shared cover-art cache.
pub struct PlayerStore {
    data_client: UiDataClient,
    covers: CoverArtCache,
    pub snapshot: PlayerSnapshot,
    pub queue_entries: Vec<QueueEntry>,
    pub queue_current_index: Option<usize>,
    pub current_cover_accent: Option<[u8; 3]>,
    pub lyrics_store: SharedLyricsStore,
    pub visualizer_bars: Vec<f32>,
    pub cover_revision: u64,
    pub queue_revision: u64,
    spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
    visualizer_enabled: bool,
    visualizer_target_bars: usize,
}

impl PlayerStore {
    pub fn new(
        bus: EventBus,
        data_client: UiDataClient,
        initial_plugins: &PluginsConfig,
        lyrics_store: SharedLyricsStore,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (visualizer_enabled, visualizer_target_bars) = extract_visualizer_config(initial_plugins);
        let event_rx = bus.subscribe_events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                let alive = this
                    .update(cx, |store, cx| {
                        if store.handle_event(event, cx) {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        Self {
            data_client,
            covers: CoverArtCache::new(),
            snapshot: PlayerSnapshot::default(),
            queue_entries: Vec::new(),
            queue_current_index: None,
            current_cover_accent: None,
            lyrics_store,
            visualizer_bars: Vec::new(),
            cover_revision: 0,
            queue_revision: 0,
            spectrum_analyzer,
            visualizer_enabled,
            visualizer_target_bars,
        }
    }

    /// Read-only lookup of a ready cached cover-art path (safe to call during render/layout).
    #[must_use]
    pub fn cover_path(&self, url: &str) -> Option<&Path> {
        self.covers.get_ready(url).map(PathBuf::as_path)
    }

    /// Starts a deduplicated background fetch for a single cover URL if not already cached or loading.
    pub fn prefetch_cover(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.covers.begin_load(url) {
            let url_owned = url.to_owned();
            let rx = self.data_client.fetch_cover_path(url_owned.clone());
            cx.spawn(async move |this, cx| {
                let path = rx.recv_async().await.ok().flatten();
                let _ = this.update(cx, |store, cx| {
                    store.covers.finish_load(url_owned, path);
                    store.cover_revision = store.cover_revision.saturating_add(1);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Prefetches a bounded batch of unique cover URLs into the shared [`CoverArtCache`].
    pub fn prefetch_covers<I, S>(&mut self, urls: I, cx: &mut Context<Self>)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut seen = std::collections::HashSet::new();
        let mut count = 0usize;
        for url in urls {
            let s = url.as_ref();
            if seen.insert(s.to_owned()) {
                self.prefetch_cover(s, cx);
                count += 1;
                if count >= MAX_PREFETCH_COVERS {
                    break;
                }
            }
        }
    }

    fn apply_plugins_config(&mut self, plugins: &PluginsConfig) -> bool {
        let (enabled, bars) = extract_visualizer_config(plugins);
        self.visualizer_enabled = enabled;
        self.visualizer_target_bars = bars;
        if !enabled && !self.visualizer_bars.is_empty() {
            self.visualizer_bars.clear();
            return true;
        }
        false
    }

    /// Applies an incoming [`AppEvent`] and returns `true` when observers should repaint.
    pub(crate) fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) -> bool {
        match event {
            AppEvent::PlayerStateChanged(snapshot) => {
                if let Some(url) = snapshot
                    .current_track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    self.prefetch_cover(&url, cx);
                }
                self.snapshot = snapshot;
                true
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                let prev_sec = self.snapshot.position_ms / 1_000;
                let prev_dur = self.snapshot.duration_ms;
                self.snapshot.position_ms = position_ms;
                self.snapshot.duration_ms = duration_ms;

                if self.visualizer_enabled {
                    if let Some(analyzer) = self.spectrum_analyzer.as_mut() {
                        let bins = analyzer.update_spectrum();
                        self.visualizer_bars =
                            pear_plugins::resample_spectrum_bars(bins, self.visualizer_target_bars);
                        return true;
                    }
                } else if !self.visualizer_bars.is_empty() {
                    self.visualizer_bars.clear();
                    return true;
                }

                (position_ms / 1_000) != prev_sec || duration_ms != prev_dur
            }
            AppEvent::TrackChanged(track) => {
                self.snapshot.sponsor_segments.clear();
                if let Some(url) = track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    self.prefetch_cover(&url, cx);
                } else if track.is_none() {
                    self.current_cover_accent = None;
                }
                self.snapshot.current_track = track;
                true
            }
            AppEvent::TrackAccentChanged { track_id, rgb } => {
                let matches_current = self
                    .snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id);
                if matches_current {
                    self.current_cover_accent = Some(rgb);
                    true
                } else {
                    false
                }
            }
            AppEvent::QueueChanged {
                entries,
                current_index,
            } => {
                let urls: Vec<String> = entries
                    .iter()
                    .filter_map(|e| e.track.best_thumbnail(96).map(|th| th.url.clone()))
                    .take(MAX_PREFETCH_COVERS)
                    .collect();
                self.prefetch_covers(urls, cx);
                self.queue_entries = entries;
                self.queue_current_index = current_index;
                self.queue_revision = self.queue_revision.saturating_add(1);
                true
            }
            AppEvent::SponsorSegmentsLoaded { track_id, segments } => {
                if self
                    .snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id)
                {
                    self.snapshot.sponsor_segments = segments;
                    true
                } else {
                    false
                }
            }
            AppEvent::PluginToggled { plugin_id, enabled } => {
                if plugin_id == "audio-visualizer" {
                    self.visualizer_enabled = enabled;
                    if !enabled && !self.visualizer_bars.is_empty() {
                        self.visualizer_bars.clear();
                        return true;
                    }
                }
                false
            }
            AppEvent::PluginsStateChanged(plugins) => self.apply_plugins_config(&plugins),
            AppEvent::ConfigChanged(config) => self.apply_plugins_config(&config.plugins),
            AppEvent::DownloadTrackRequested(_)
            | AppEvent::Toast { .. }
            | AppEvent::BotguardStatusChanged(_)
            | AppEvent::PluginSecretStatusChanged { .. }
            | AppEvent::AuthStateChanged(_)
            | AppEvent::LibrarySynced { .. }
            | AppEvent::ArtistSubscriptionChanged { .. }
            | AppEvent::LibraryItemSavedChanged { .. }
            | AppEvent::LibraryChanged => false,
        }
    }
}

fn extract_visualizer_config(plugins: &PluginsConfig) -> (bool, usize) {
    let enabled = plugins
        .enabled
        .get("audio-visualizer")
        .copied()
        .unwrap_or(false);
    let bars = plugins
        .settings
        .get("audio-visualizer")
        .and_then(serde_json::Value::as_object)
        .and_then(|obj| obj.get("bars"))
        .and_then(serde_json::Value::as_i64)
        .and_then(|v| usize::try_from(v).ok())
        .filter(|&v| v > 0)
        .unwrap_or(32);
    (enabled, bars)
}
