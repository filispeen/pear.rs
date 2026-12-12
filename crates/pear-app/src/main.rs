mod app;
mod controller;
mod data;
mod os_integration;
mod router;
mod stores;
mod theme;
mod ui;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use app::{
    AppShell, CloseCommandPalette, GoExplore, GoHome, GoLibrary, GoPlugins, GoSearch, GoSettings,
    NavigateBack, NavigateForward, NextTrack, OpenCommandPalette, PaletteMoveDown, PaletteMoveUp,
    PreviousTrack, ToggleCompactSidebar, ToggleMiniPlayer, ToggleMute, TogglePlayPause,
};
use data::UiDataClient;
use gpui_kit::component::TitleBar;
use gpui_kit::{App, AppContext as _, Bounds, KeyBinding, WindowBounds, WindowOptions, point, px, size};
use pear_core::EventBus;
use tracing::error;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("pear_app=debug,pear_core=debug,pear_audio=debug,pear_ytm=debug,warn")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-k", OpenCommandPalette, Some("PearShell")),
        KeyBinding::new("cmd-k", OpenCommandPalette, Some("PearShell")),
        KeyBinding::new("escape", CloseCommandPalette, Some("CommandPalette")),
        KeyBinding::new("up", PaletteMoveUp, Some("CommandPalette")),
        KeyBinding::new("down", PaletteMoveDown, Some("CommandPalette")),
        KeyBinding::new("space", TogglePlayPause, Some("PearShell && !Input")),
        KeyBinding::new("ctrl-right", NextTrack, Some("PearShell")),
        KeyBinding::new("cmd-right", NextTrack, Some("PearShell")),
        KeyBinding::new("ctrl-left", PreviousTrack, Some("PearShell")),
        KeyBinding::new("cmd-left", PreviousTrack, Some("PearShell")),
        KeyBinding::new("ctrl-shift-m", ToggleMute, Some("PearShell")),
        KeyBinding::new("cmd-shift-m", ToggleMute, Some("PearShell")),
        KeyBinding::new("alt-left", NavigateBack, Some("PearShell")),
        KeyBinding::new("alt-right", NavigateForward, Some("PearShell")),
        KeyBinding::new("ctrl-1", GoHome, Some("PearShell")),
        KeyBinding::new("ctrl-2", GoExplore, Some("PearShell")),
        KeyBinding::new("ctrl-3", GoLibrary, Some("PearShell")),
        KeyBinding::new("ctrl-4", GoSearch, Some("PearShell")),
        KeyBinding::new("ctrl-5", GoSettings, Some("PearShell")),
        KeyBinding::new("ctrl-6", GoPlugins, Some("PearShell")),
        KeyBinding::new("ctrl-b", ToggleCompactSidebar, Some("PearShell")),
        KeyBinding::new("cmd-b", ToggleCompactSidebar, Some("PearShell")),
        KeyBinding::new("ctrl-shift-p", ToggleMiniPlayer, Some("PearShell")),
        KeyBinding::new("cmd-shift-p", ToggleMiniPlayer, Some("PearShell")),
    ]);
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

    let (bus, cmd_rx) = EventBus::new();
    let bootstrap = controller::bootstrap_production(&bus, runtime.handle())?;
    let config = bootstrap.config;
    let botguard_status = bootstrap.botguard_status;
    let lyrics_store = bootstrap.deps.lyrics_store.clone();
    let spectrum_analyzer = std::sync::Arc::new(std::sync::Mutex::new(
        bootstrap.deps.audio.take_spectrum_analyzer(),
    ));
    let data_client = UiDataClient::new(
        runtime.handle().clone(),
        Arc::clone(&bootstrap.deps.provider),
        bootstrap.deps.db.clone(),
        bootstrap.deps.cover_cache.clone(),
        bootstrap.deps.http_client.clone(),
    );
    controller::spawn_app_controller(
        runtime.handle(),
        bus.clone(),
        cmd_rx,
        config.clone(),
        bootstrap.deps,
    );

    let shutdown_bus = bus.clone();
    let _bg_guard = Arc::clone(&runtime);
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            // Required GPUI Kit initialization before opening any windows.
            gpui_kit::init(cx);
            register_keybindings(cx);
            theme::configure_initial_theme(&config.theme, cx);

            let (win_w, win_h) = config.window.sanitized_size();
            let win_size = size(px(win_w), px(win_h));
            let bounds = match config.window.sanitized_origin() {
                Some((x, y)) => Bounds::new(point(px(x), px(y)), win_size),
                None => Bounds::centered(None, win_size, cx),
            };
            let window_bounds = if config.window.maximized {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            };
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                ..TitleBar::window_options()
            };

            let app_bus = bus.clone();
            let app_config = config.clone();
            let app_data = data_client.clone();
            let app_lyrics = lyrics_store.clone();
            let app_analyzer = spectrum_analyzer
                .lock()
                .ok()
                .and_then(|mut g| g.take());
            let app_botguard_status = Arc::clone(&botguard_status);
            if let Err(err) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    AppShell::new(
                        app_bus,
                        app_config,
                        app_data,
                        app_lyrics,
                        app_analyzer,
                        app_botguard_status,
                        window,
                        cx,
                    )
                })
            }) {
                error!(%err, "failed to open main window");
            }
        });

    let (ack_tx, ack_rx) = flume::bounded(1);
    let _ = shutdown_bus.send_command(pear_core::AppCommand::Shutdown(ack_tx));
    let _ = ack_rx.recv_timeout(Duration::from_secs(3));
    Ok(())
}
