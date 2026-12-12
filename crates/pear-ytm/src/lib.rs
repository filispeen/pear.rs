//! Native YouTube Music (InnerTube) provider for `pear-rs` built on `rustypipe`.

pub mod actions;
pub mod auth;
pub mod browser_auth;
pub mod error;
pub mod provider;
pub mod rustypipe_client;
pub mod stream_select;

pub use actions::{InnerTubeActionsClient, LibrarySnapshot, PlaylistPrivacy, YtmActions};
pub use auth::{
    AuthStatus, CookieCredentials, DeviceCodePrompt, DevicePollOutcome, OAuthDeviceFlowConfig,
    OAuthToken, YtmAuthManager, compute_sapisidhash, extract_sapisid, parse_netscape_cookies_txt,
};
pub use browser_auth::{
    BrowserAuthError, BrowserAuthOutcome, CdpCookie, ChromiumBrowser, DEFAULT_POLL_INTERVAL,
    DEFAULT_SIGN_IN_TIMEOUT, ENV_AUTH_BROWSER, YTM_SIGN_IN_URL, assemble_cdp_cookie_header,
    discover_chromium_browsers, parse_devtools_active_port, sign_in_with_browser,
    sign_in_with_browser_config,
};
pub use error::{YtmError, YtmResult};
pub use provider::{LyricsResult, MoodCategory, YtmFuture, YtmProvider, YtmStreamUrlResolver};
pub use rustypipe_client::{RustyPipeYtmProvider, resolve_botguard_bin_path};
pub use stream_select::{
    AudioQuality, ResolvedAudioStream, StreamCandidate, select_best_audio_stream,
};
