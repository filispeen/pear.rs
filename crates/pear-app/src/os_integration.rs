use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use flume::{Receiver, Sender};
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui_kit::Window;
use pear_core::{AppCommand, EventBus, PlaybackStatus, PlayerSnapshot, TrackId};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use tracing::{debug, info, warn};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImage, TrayIcon, TrayIconBuilder};

const TRAY_ICON_SIZE: u32 = 32;
const MENU_PLAY_PAUSE: &str = "tray-play-pause";
const MENU_NEXT: &str = "tray-next";
const MENU_PREVIOUS: &str = "tray-prev";
const MENU_MUTE: &str = "tray-mute";
const MENU_QUIT: &str = "tray-quit";

/// UI-level signal emitted by native OS integrations (such as tray Quit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsShellSignal {
    Quit,
}

/// Manages OS media controls (SMTC / MPRIS2 / Now Playing), system tray, and global media hotkeys.
pub struct OsIntegration {
    media_controls: Option<MediaControls>,
    _tray_icon: Option<TrayIcon>,
    _hotkey_manager: Option<GlobalHotKeyManager>,
    shutdown_flag: Arc<AtomicBool>,
    last_track_id: Option<TrackId>,
    last_status: Option<PlaybackStatus>,
    last_reported_pos_ms: u64,
}

impl OsIntegration {
    /// Initializes native OS integrations on the UI thread where the platform event loop runs.
    ///
    /// Returns the integration handle alongside a receiver for shell-level signals (e.g. Quit).
    pub fn initialize(window: &Window, bus: EventBus) -> (Self, Receiver<OsShellSignal>) {
        let (signal_tx, signal_rx) = flume::bounded(8);
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let media_controls = init_media_controls(window, bus.clone());
        let tray_icon = init_system_tray(bus.clone(), signal_tx, Arc::clone(&shutdown_flag));
        let hotkey_manager = init_global_hotkeys(bus, Arc::clone(&shutdown_flag));

        let integration = Self {
            media_controls,
            _tray_icon: tray_icon,
            _hotkey_manager: hotkey_manager,
            shutdown_flag,
            last_track_id: None,
            last_status: None,
            last_reported_pos_ms: 0,
        };
        (integration, signal_rx)
    }

    /// Returns an inert OS integration handle for headless UI tests.
    #[cfg(test)]
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            media_controls: None,
            _tray_icon: None,
            _hotkey_manager: None,
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            last_track_id: None,
            last_status: None,
            last_reported_pos_ms: 0,
        }
    }

    /// Signals background OS listeners to exit and drops native handles without blocking the UI thread.
    pub fn shutdown(&mut self) {
        self.shutdown_flag.store(true, Ordering::Release);
        let _ = self.media_controls.take();
        let _ = self._tray_icon.take();
        let _ = self._hotkey_manager.take();
    }

    /// Synchronizes current track metadata and playback state to OS media controls.
    pub fn sync_snapshot(&mut self, snapshot: &PlayerSnapshot) {
        let Some(controls) = self.media_controls.as_mut() else {
            return;
        };

        let current_track_id = snapshot.current_track.as_ref().map(|t| t.id.clone());
        if current_track_id != self.last_track_id {
            self.last_track_id = current_track_id;
            if let Some(track) = &snapshot.current_track {
                let artists = track.artists_display();
                let album = track.album.as_ref().map(|a| a.title.as_str());
                let cover_url = track.best_thumbnail(256).map(|t| t.url.as_str());
                let duration = track.duration().or_else(|| {
                    (snapshot.duration_ms > 0).then(|| Duration::from_millis(snapshot.duration_ms))
                });
                let metadata = MediaMetadata {
                    title: Some(track.title.as_str()),
                    artist: Some(artists.as_str()),
                    album,
                    cover_url,
                    duration,
                };
                if let Err(err) = controls.set_metadata(metadata) {
                    debug!(?err, "failed to update OS media metadata");
                }
            }
        }

        let pos_delta = snapshot.position_ms.abs_diff(self.last_reported_pos_ms);
        let status_changed = self.last_status != Some(snapshot.status);
        if status_changed || pos_delta >= 2_000 {
            self.last_status = Some(snapshot.status);
            self.last_reported_pos_ms = snapshot.position_ms;
            let progress = Some(MediaPosition(Duration::from_millis(snapshot.position_ms)));
            let playback = match snapshot.status {
                PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                    MediaPlayback::Playing { progress }
                }
                PlaybackStatus::Paused => MediaPlayback::Paused { progress },
                PlaybackStatus::Stopped | PlaybackStatus::Error => {
                    MediaPlayback::Stopped
                }
            };
            if let Err(err) = controls.set_playback(playback) {
                debug!(?err, "failed to update OS media playback state");
            }
        }
    }
}

fn extract_hwnd(window: &Window) -> Option<*mut c_void> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as *mut c_void),
        _ => None,
    }
}

fn init_media_controls(window: &Window, bus: EventBus) -> Option<MediaControls> {
    let hwnd = extract_hwnd(window);
    #[cfg(target_os = "windows")]
    if hwnd.is_none() {
        warn!("could not extract Win32 HWND; disabling Windows SMTC media controls");
        return None;
    }

    let config = PlatformConfig {
        dbus_name: "pear_rs",
        display_name: "PEAR",
        hwnd,
    };

    let mut controls = match MediaControls::new(config) {
        Ok(c) => c,
        Err(err) => {
            warn!(?err, "failed to initialize OS media controls");
            return None;
        }
    };

    if let Err(err) = controls.attach(move |event| {
        if let Some(cmd) = map_media_control_event(&event) {
            let _ = bus.send_command(cmd);
        }
    }) {
        warn!(?err, "failed to attach OS media control event handler");
        return None;
    }

    info!("OS media controls initialized");
    Some(controls)
}

/// Translates a `souvlaki` [`MediaControlEvent`] into an [`AppCommand`].
#[must_use]
pub fn map_media_control_event(event: &MediaControlEvent) -> Option<AppCommand> {
    match event {
        MediaControlEvent::Play => Some(AppCommand::Play),
        MediaControlEvent::Pause => Some(AppCommand::Pause),
        MediaControlEvent::Toggle => Some(AppCommand::TogglePlayPause),
        MediaControlEvent::Next => Some(AppCommand::NextTrack),
        MediaControlEvent::Previous => Some(AppCommand::PreviousTrack),
        MediaControlEvent::Stop => Some(AppCommand::Stop),
        MediaControlEvent::SetPosition(MediaPosition(duration)) => Some(AppCommand::SeekTo {
            position_ms: duration.as_millis() as u64,
        }),
        _ => None,
    }
}

fn init_system_tray(
    bus: EventBus,
    signal_tx: Sender<OsShellSignal>,
    shutdown_flag: Arc<AtomicBool>,
) -> Option<TrayIcon> {
    let rgba = generate_tray_icon_rgba(TRAY_ICON_SIZE);
    let icon = match TrayIconImage::from_rgba(rgba, TRAY_ICON_SIZE, TRAY_ICON_SIZE) {
        Ok(icon) => icon,
        Err(err) => {
            warn!(%err, "failed to construct system tray icon image");
            return None;
        }
    };

    let menu = Menu::new();
    let item_play_pause = MenuItem::with_id(MENU_PLAY_PAUSE, "Play / Pause", true, None);
    let item_next = MenuItem::with_id(MENU_NEXT, "Next Track", true, None);
    let item_prev = MenuItem::with_id(MENU_PREVIOUS, "Previous Track", true, None);
    let item_mute = MenuItem::with_id(MENU_MUTE, "Toggle Mute", true, None);
    let separator = PredefinedMenuItem::separator();
    let item_quit = MenuItem::with_id(MENU_QUIT, "Quit PEAR", true, None);

    if let Err(err) = menu.append_items(&[
        &item_play_pause,
        &item_next,
        &item_prev,
        &item_mute,
        &separator,
        &item_quit,
    ]) {
        warn!(%err, "failed to populate system tray menu");
        return None;
    }

    let tray = match TrayIconBuilder::new()
        .with_tooltip("PEAR - YouTube Music")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
    {
        Ok(tray) => tray,
        Err(err) => {
            warn!(%err, "failed to create system tray icon");
            return None;
        }
    };

    let _ = std::thread::Builder::new()
        .name("pear-tray-events".to_owned())
        .spawn(move || {
            let rx = MenuEvent::receiver();
            loop {
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let event = match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(event) => event,
                    Err(err) if err.is_timeout() => continue,
                    Err(_) => break,
                };
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                match event.id().as_ref() {
                    MENU_PLAY_PAUSE => {
                        let _ = bus.send_command(AppCommand::TogglePlayPause);
                    }
                    MENU_NEXT => {
                        let _ = bus.send_command(AppCommand::NextTrack);
                    }
                    MENU_PREVIOUS => {
                        let _ = bus.send_command(AppCommand::PreviousTrack);
                    }
                    MENU_MUTE => {
                        let _ = bus.send_command(AppCommand::ToggleMute);
                    }
                    MENU_QUIT => {
                        let _ = signal_tx.send(OsShellSignal::Quit);
                        break;
                    }
                    _ => {}
                }
            }
        });

    info!("system tray icon initialized");
    Some(tray)
}

fn init_global_hotkeys(
    bus: EventBus,
    shutdown_flag: Arc<AtomicBool>,
) -> Option<GlobalHotKeyManager> {
    let manager = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(err) => {
            warn!(%err, "failed to initialize global hotkey manager");
            return None;
        }
    };

    let play_pause = HotKey::new(None, Code::MediaPlayPause);
    let next_track = HotKey::new(None, Code::MediaTrackNext);
    let prev_track = HotKey::new(None, Code::MediaTrackPrevious);
    let stop_track = HotKey::new(None, Code::MediaStop);

    for (name, hotkey) in [
        ("MediaPlayPause", play_pause),
        ("MediaTrackNext", next_track),
        ("MediaTrackPrevious", prev_track),
        ("MediaStop", stop_track),
    ] {
        if let Err(err) = manager.register(hotkey) {
            debug!(%err, hotkey = name, "could not register global media hotkey");
        }
    }

    let play_id = play_pause.id();
    let next_id = next_track.id();
    let prev_id = prev_track.id();
    let stop_id = stop_track.id();

    let _ = std::thread::Builder::new()
        .name("pear-global-hotkeys".to_owned())
        .spawn(move || {
            let rx = GlobalHotKeyEvent::receiver();
            loop {
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let event = match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(event) => event,
                    Err(err) if err.is_timeout() => continue,
                    Err(_) => break,
                };
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                if event.state != HotKeyState::Pressed {
                    continue;
                }
                if event.id == play_id {
                    let _ = bus.send_command(AppCommand::TogglePlayPause);
                } else if event.id == next_id {
                    let _ = bus.send_command(AppCommand::NextTrack);
                } else if event.id == prev_id {
                    let _ = bus.send_command(AppCommand::PreviousTrack);
                } else if event.id == stop_id {
                    let _ = bus.send_command(AppCommand::Stop);
                }
            }
        });

    info!("global media hotkeys initialized");
    Some(manager)
}

/// Generates a procedural 32x32 RGBA pear-green circular badge for the system tray.
#[must_use]
pub fn generate_tray_icon_rgba(size: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) / 2.0;
    let radius = (size as f32) * 0.44;
    let inner_radius = (size as f32) * 0.16;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let offset = ((y * size + x) * 4) as usize;
            if dist <= radius {
                if dist <= inner_radius {
                    // Dark center dot
                    buf[offset] = 18;
                    buf[offset + 1] = 24;
                    buf[offset + 2] = 20;
                    buf[offset + 3] = 255;
                } else {
                    // Pear brand green
                    buf[offset] = 132;
                    buf[offset + 1] = 204;
                    buf[offset + 2] = 22;
                    buf[offset + 3] = 255;
                }
            }
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_tray_icon_rgba_produces_valid_icon() {
        let rgba = generate_tray_icon_rgba(TRAY_ICON_SIZE);
        assert_eq!(rgba.len(), (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize);
        assert!(rgba.iter().skip(3).step_by(4).any(|&a| a == 255));
        let icon = TrayIconImage::from_rgba(rgba, TRAY_ICON_SIZE, TRAY_ICON_SIZE);
        assert!(icon.is_ok());
    }

    #[test]
    fn map_media_control_event_translates_transport_and_seek() {
        assert!(matches!(
            map_media_control_event(&MediaControlEvent::Play),
            Some(AppCommand::Play)
        ));
        assert!(matches!(
            map_media_control_event(&MediaControlEvent::Toggle),
            Some(AppCommand::TogglePlayPause)
        ));
        assert!(matches!(
            map_media_control_event(&MediaControlEvent::Next),
            Some(AppCommand::NextTrack)
        ));
        assert!(matches!(
            map_media_control_event(&MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_millis(42_500)
            ))),
            Some(AppCommand::SeekTo { position_ms: 42_500 })
        ));
    }

    #[test]
    fn shutdown_is_idempotent_and_sets_flag() {
        let mut integration = OsIntegration::disabled();
        assert!(!integration.shutdown_flag.load(Ordering::Acquire));

        integration.shutdown();
        assert!(integration.shutdown_flag.load(Ordering::Acquire));
        assert!(integration.media_controls.is_none());
        assert!(integration._tray_icon.is_none());
        assert!(integration._hotkey_manager.is_none());

        integration.shutdown();
        assert!(integration.shutdown_flag.load(Ordering::Acquire));
    }
}
