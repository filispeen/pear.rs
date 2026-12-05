mod app;
mod router;
mod theme;
mod ui;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use app::AppShell;
use gpui_kit::component::TitleBar;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use pear_core::{
    AlbumId, AlbumRef, AppCommand, AppConfig, AppEvent, ArtistId, ArtistRef, EventBus, LikeStatus,
    PlaybackQueue, PlaybackStatus, PlayerSnapshot, Track, TrackId,
};
use tracing::{debug, error, info};
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("pear_app=debug,pear_core=debug,warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// Demo starter queue for interactive UI verification in Stage 1
/// (to be replaced with real InnerTube data in Stages 3 and 4).
fn demo_tracks() -> Vec<Track> {
    let mut t1 = Track::new(TrackId::new("demo_01"), "Instant Crush");
    t1.artists = vec![
        ArtistRef::new(Some(ArtistId::new("UC_daft_punk")), "Daft Punk"),
        ArtistRef::new(None, "Julian Casablancas"),
    ];
    t1.album = Some(AlbumRef::new(
        Some(AlbumId::new("MPREb_ram")),
        "Random Access Memories",
    ));
    t1.duration_ms = Some(337_000);
    t1.like_status = LikeStatus::Like;

    let mut t2 = Track::new(TrackId::new("demo_02"), "Midnight City");
    t2.artists = vec![ArtistRef::new(Some(ArtistId::new("UC_m83")), "M83")];
    t2.album = Some(AlbumRef::new(
        Some(AlbumId::new("MPREb_hurry_up")),
        "Hurry Up, We're Dreaming",
    ));
    t2.duration_ms = Some(243_000);

    let mut t3 = Track::new(TrackId::new("demo_03"), "Resonance");
    t3.artists = vec![ArtistRef::new(Some(ArtistId::new("UC_home")), "HOME")];
    t3.album = Some(AlbumRef::new(Some(AlbumId::new("MPREb_odyssey")), "Odyssey"));
    t3.duration_ms = Some(212_000);

    let mut t4 = Track::new(TrackId::new("demo_04"), "Nightcall");
    t4.artists = vec![ArtistRef::new(
        Some(ArtistId::new("UC_kavinsky")),
        "Kavinsky",
    )];
    t4.album = Some(AlbumRef::new(Some(AlbumId::new("MPREb_outrun")), "OutRun"));
    t4.duration_ms = Some(258_000);

    vec![t1, t2, t3, t4]
}

fn sync_snapshot(queue: &PlaybackQueue, snapshot: &mut PlayerSnapshot) {
    snapshot.current_track = queue.current_track().cloned();
    snapshot.duration_ms = snapshot
        .current_track
        .as_ref()
        .and_then(|t| t.duration_ms)
        .unwrap_or(0);
    snapshot.repeat_mode = queue.repeat_mode();
    snapshot.shuffled = queue.is_shuffled();
    snapshot.queue_len = queue.len();
    snapshot.queue_index = queue.current_index();
}

fn publish_all(bus: &EventBus, queue: &PlaybackQueue, snapshot: &PlayerSnapshot) {
    bus.publish_event(AppEvent::QueueChanged {
        entries: queue.entries().to_vec(),
        current_index: queue.current_index(),
    });
    bus.publish_event(AppEvent::PlayerStateChanged(snapshot.clone()));
}

/// Temporary Stage 1 background coordinator backed by `PlaybackQueue` that verifies the full
/// non-blocking `UI -> EventBus -> Tokio -> EventBus -> GPUI` loop before `pear-audio` integration.
fn spawn_stage1_coordinator(
    runtime: &tokio::runtime::Runtime,
    bus: EventBus,
    cmd_rx: flume::Receiver<AppCommand>,
    initial_config: AppConfig,
) {
    runtime.spawn(async move {
        info!("stage-1 background coordinator started");

        let mut queue = PlaybackQueue::new();
        let _ = queue.replace_with(demo_tracks(), 0);

        let mut snapshot = PlayerSnapshot {
            volume: initial_config.audio.volume,
            muted: initial_config.audio.muted,
            playback_speed: initial_config.audio.playback_speed,
            status: PlaybackStatus::Paused,
            ..PlayerSnapshot::default()
        };
        sync_snapshot(&queue, &mut snapshot);

        // Brief delay before the initial broadcast so the UI can register its subscription.
        tokio::time::sleep(Duration::from_millis(80)).await;
        publish_all(&bus, &queue, &snapshot);

        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                res = cmd_rx.recv_async() => {
                    let Ok(command) = res else {
                        break;
                    };
                    debug!(?command, "coordinator handling command");
                    match command {
                        AppCommand::Play => {
                            if snapshot.current_track.is_some() {
                                snapshot.status = PlaybackStatus::Playing;
                            }
                        }
                        AppCommand::Pause => {
                            if snapshot.is_playing() {
                                snapshot.status = PlaybackStatus::Paused;
                            }
                        }
                        AppCommand::TogglePlayPause => {
                            snapshot.status = if snapshot.is_playing() {
                                PlaybackStatus::Paused
                            } else if snapshot.current_track.is_some() {
                                PlaybackStatus::Playing
                            } else {
                                PlaybackStatus::Stopped
                            };
                        }
                        AppCommand::Stop => {
                            snapshot.status = PlaybackStatus::Stopped;
                            snapshot.position_ms = 0;
                        }
                        AppCommand::NextTrack => {
                            if queue.advance_next(true).is_some() {
                                snapshot.position_ms = 0;
                                snapshot.status = PlaybackStatus::Playing;
                                sync_snapshot(&queue, &mut snapshot);
                            }
                        }
                        AppCommand::PreviousTrack => {
                            if snapshot.position_ms > 3_000 {
                                snapshot.position_ms = 0;
                            } else if queue.step_previous().is_some() {
                                snapshot.position_ms = 0;
                                snapshot.status = PlaybackStatus::Playing;
                                sync_snapshot(&queue, &mut snapshot);
                            }
                        }
                        AppCommand::SeekTo { position_ms } => {
                            snapshot.position_ms = position_ms.min(snapshot.duration_ms);
                        }
                        AppCommand::SetVolume(vol) => {
                            if let Ok(valid) = PlayerSnapshot::validate_volume(vol) {
                                snapshot.volume = valid;
                                if valid > 0.0 {
                                    snapshot.muted = false;
                                }
                            }
                        }
                        AppCommand::ToggleMute => {
                            snapshot.muted = !snapshot.muted;
                        }
                        AppCommand::SetPlaybackSpeed(speed) => {
                            if let Ok(valid) = PlayerSnapshot::validate_speed(speed) {
                                snapshot.playback_speed = valid;
                            }
                        }
                        AppCommand::SetPluginEnabled { plugin_id, enabled } => {
                            bus.publish_event(AppEvent::PluginToggled { plugin_id, enabled });
                        }
                        AppCommand::CycleRepeatMode => {
                            queue.cycle_repeat_mode();
                            sync_snapshot(&queue, &mut snapshot);
                        }
                        AppCommand::ToggleShuffle => {
                            queue.toggle_shuffle();
                            sync_snapshot(&queue, &mut snapshot);
                        }
                        AppCommand::PlayTracks { tracks, start_index } => {
                            if queue.replace_with(tracks, start_index).is_ok() {
                                snapshot.position_ms = 0;
                                snapshot.status = PlaybackStatus::Playing;
                                sync_snapshot(&queue, &mut snapshot);
                            }
                        }
                        AppCommand::JumpToQueueIndex(idx) => {
                            if queue.jump_to(idx).is_ok() {
                                snapshot.position_ms = 0;
                                snapshot.status = PlaybackStatus::Playing;
                                sync_snapshot(&queue, &mut snapshot);
                            }
                        }
                        AppCommand::SetLikeStatus { track_id, status } => {
                            if let Some(track) = &mut snapshot.current_track
                                && track.id == track_id
                            {
                                track.like_status = status;
                            }
                        }
                        _ => {}
                    }
                    publish_all(&bus, &queue, &snapshot);
                }
                _ = tick.tick() => {
                    if snapshot.is_playing() && snapshot.duration_ms > 0 {
                        let step_ms = (500.0 * f64::from(snapshot.playback_speed)) as u64;
                        snapshot.position_ms = snapshot.position_ms.saturating_add(step_ms);
                        if snapshot.position_ms >= snapshot.duration_ms {
                            if queue.advance_next(false).is_some() {
                                snapshot.position_ms = 0;
                                sync_snapshot(&queue, &mut snapshot);
                                publish_all(&bus, &queue, &snapshot);
                            } else {
                                snapshot.position_ms = snapshot.duration_ms;
                                snapshot.status = PlaybackStatus::Paused;
                                bus.publish_event(AppEvent::PlayerStateChanged(snapshot.clone()));
                            }
                        } else {
                            bus.publish_event(AppEvent::PlaybackPositionTick {
                                position_ms: snapshot.position_ms,
                                duration_ms: snapshot.duration_ms,
                            });
                        }
                    }
                }
            }
        }
        info!("stage-1 background coordinator stopped");
    });
}

fn main() -> anyhow::Result<()> {
    init_tracing();

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("pear-bg")
            .enable_all()
            .build()
            .context("failed to start Tokio background runtime")?,
    );

    let config = AppConfig::default();
    let (bus, cmd_rx) = EventBus::new();
    spawn_stage1_coordinator(&runtime, bus.clone(), cmd_rx, config.clone());

    let _bg_guard = Arc::clone(&runtime);
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            // Required GPUI Kit initialization before opening any windows.
            gpui_kit::init(cx);
            theme::configure_initial_theme(config.theme.mode, cx);

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..TitleBar::window_options()
            };

            let app_bus = bus.clone();
            let app_config = config.clone();
            if let Err(err) = gpui_kit::open_window(options, cx, move |_window, cx| {
                cx.new(|cx| AppShell::new(app_bus, app_config, cx))
            }) {
                error!(%err, "failed to open main window");
            }
        });

    Ok(())
}
