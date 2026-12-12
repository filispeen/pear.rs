use gpui_kit::{Context, Entity};
use pear_core::{
    AlbumSummary, AppEvent, ArtistSummary, AuthState, EventBus, LikeStatus, PlaylistSummary,
    Track, TrackId,
};
use pear_storage::HistoryEntry;

use crate::data::UiDataClient;
use crate::stores::PlayerStore;
use crate::ui::track_list::pick_thumbnail_url;

/// Reactive GPUI store for local playlists, liked tracks, and playback history.
pub struct LibraryStore {
    data_client: UiDataClient,
    player_store: Entity<PlayerStore>,
    pub auth_state: AuthState,
    pub local_playlists: Vec<PlaylistSummary>,
    pub synced_playlists: Vec<PlaylistSummary>,
    #[allow(dead_code)]
    pub synced_albums: Vec<AlbumSummary>,
    #[allow(dead_code)]
    pub synced_artists: Vec<ArtistSummary>,
    #[allow(dead_code)]
    pub subscriptions: Vec<ArtistSummary>,
    pub play_history: Vec<HistoryEntry>,
    pub synced_history: Vec<Track>,
    pub liked_tracks: Vec<Track>,
    last_track_like: Option<(TrackId, LikeStatus)>,
    library_gen: u64,
}

impl LibraryStore {
    pub fn new(
        bus: EventBus,
        data_client: UiDataClient,
        player_store: Entity<PlayerStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let event_rx = bus.subscribe_events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                if !matches!(
                    event,
                    AppEvent::TrackChanged(_)
                        | AppEvent::PlayerStateChanged(_)
                        | AppEvent::AuthStateChanged(_)
                        | AppEvent::LibrarySynced { .. }
                        | AppEvent::LibraryChanged
                ) {
                    continue;
                }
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
            player_store,
            auth_state: AuthState::SignedOut,
            local_playlists: Vec::new(),
            synced_playlists: Vec::new(),
            synced_albums: Vec::new(),
            synced_artists: Vec::new(),
            subscriptions: Vec::new(),
            play_history: Vec::new(),
            synced_history: Vec::new(),
            liked_tracks: Vec::new(),
            last_track_like: None,
            library_gen: 0,
        }
    }

    pub fn load_library(&mut self, cx: &mut Context<Self>) {
        self.library_gen = self.library_gen.wrapping_add(1);
        let generation = self.library_gen;
        let rx = self.data_client.fetch_library_local();
        cx.spawn(async move |this, cx| {
            if let Ok((playlists, history, liked)) = rx.recv_async().await {
                let _ = this.update(cx, |store, cx| {
                    if store.library_gen != generation {
                        return;
                    }
                    let mut urls = Vec::new();
                    urls.extend(
                        playlists
                            .iter()
                            .filter_map(|pl| pick_thumbnail_url(&pl.thumbnails, 256).map(str::to_owned))
                            .take(64),
                    );
                    urls.extend(
                        liked
                            .iter()
                            .filter_map(|track| track.best_thumbnail(120).map(|t| t.url.clone()))
                            .take(96),
                    );
                    urls.extend(
                        history
                            .iter()
                            .filter_map(|entry| entry.track.best_thumbnail(120).map(|t| t.url.clone()))
                            .take(96),
                    );
                    store.player_store.update(cx, |player, cx| {
                        player.prefetch_covers(urls, cx);
                    });
                    store.local_playlists = playlists;
                    store.play_history = history;
                    store.liked_tracks = liked;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) -> bool {
        match event {
            AppEvent::AuthStateChanged(state) => {
                if let Some(url) = state.profile().and_then(|p| p.avatar_url.clone()) {
                    self.player_store.update(cx, |player, cx| {
                        player.prefetch_cover(&url, cx);
                    });
                }
                if !state.is_signed_in() {
                    self.library_gen = self.library_gen.wrapping_add(1);
                    self.synced_playlists.clear();
                    self.synced_albums.clear();
                    self.synced_artists.clear();
                    self.subscriptions.clear();
                    self.synced_history.clear();
                }
                self.auth_state = state;
                true
            }
            AppEvent::LibrarySynced {
                playlists,
                liked_tracks,
                history,
                albums,
                artists,
                subscriptions,
            } => {
                if !self.auth_state.is_signed_in() {
                    return false;
                }
                let mut urls = Vec::new();
                urls.extend(
                    playlists
                        .iter()
                        .filter_map(|pl| {
                            pick_thumbnail_url(&pl.thumbnails, 256).map(str::to_owned)
                        })
                        .take(64),
                );
                urls.extend(
                    albums
                        .iter()
                        .filter_map(|a| {
                            pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)
                        })
                        .take(64),
                );
                urls.extend(
                    artists
                        .iter()
                        .chain(subscriptions.iter())
                        .filter_map(|a| {
                            pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)
                        })
                        .take(64),
                );
                urls.extend(
                    liked_tracks
                        .iter()
                        .filter_map(|t| t.best_thumbnail(120).map(|th| th.url.clone()))
                        .take(96),
                );
                urls.extend(
                    history
                        .iter()
                        .filter_map(|t| t.best_thumbnail(120).map(|th| th.url.clone()))
                        .take(96),
                );
                self.player_store.update(cx, |player, cx| {
                    player.prefetch_covers(urls, cx);
                });
                self.library_gen = self.library_gen.wrapping_add(1);
                self.synced_playlists = playlists;
                self.synced_albums = albums;
                self.synced_artists = artists;
                self.subscriptions = subscriptions;
                self.liked_tracks = liked_tracks;
                self.synced_history = history;
                true
            }
            AppEvent::LibraryChanged => {
                self.load_library(cx);
                false
            }
            AppEvent::TrackChanged(track) => {
                self.last_track_like = track.as_ref().map(|t| (t.id.clone(), t.like_status));
                false
            }
            AppEvent::PlayerStateChanged(snapshot) => {
                let Some(next) = snapshot.current_track else {
                    self.last_track_like = None;
                    return false;
                };
                let like_changed = match &self.last_track_like {
                    Some((prev_id, prev_status)) => {
                        prev_id == &next.id && *prev_status != next.like_status
                    }
                    None => false,
                };
                self.last_track_like = Some((next.id.clone(), next.like_status));

                if !like_changed {
                    return false;
                }

                self.liked_tracks.retain(|t| t.id != next.id);
                if next.like_status == LikeStatus::Like {
                    if let Some(url) = next.best_thumbnail(120).map(|t| t.url.clone()) {
                        self.player_store.update(cx, |player, cx| {
                            player.prefetch_cover(&url, cx);
                        });
                    }
                    self.liked_tracks.insert(0, next);
                }
                true
            }
            _ => false,
        }
    }
}
