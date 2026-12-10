mod app;
mod controller;
mod data;
mod router;
mod theme;
mod ui;

use std::sync::Arc;

use anyhow::Context as _;
use app::AppShell;
use data::UiDataClient;
use gpui_kit::component::TitleBar;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use pear_core::EventBus;
use tracing::error;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("pear_app=debug,pear_core=debug,pear_audio=debug,pear_ytm=debug,warn")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();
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
    let data_client = UiDataClient::new(
        runtime.handle().clone(),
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
            let app_data = data_client.clone();
            if let Err(err) = gpui_kit::open_window(options, cx, move |_window, cx| {
                cx.new(|cx| AppShell::new(app_bus, app_config, app_data, cx))
            }) {
                error!(%err, "failed to open main window");
            }
        });

    Ok(())
}
