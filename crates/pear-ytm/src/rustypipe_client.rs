use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pear_core::{
    Album, AlbumId, AlbumRef, AlbumSummary, AlbumType, Artist, ArtistId, ArtistRef, ArtistSummary,
    BrowseItem, BrowsePage, BrowseSection, LikeStatus, Playlist, PlaylistId, PlaylistPage,
    PlaylistSummary, SearchFilter, SearchResults, Thumbnail, Track, TrackId,
};
use pear_storage::BOTGUARD_BIN_NAME;
use rustypipe::client::{ClientType, RustyPipe};
use rustypipe::model as rp;
use rustypipe::model::richtext::ToPlaintext as _;
use rustypipe::param::Country;
use tracing::{debug, warn};

use crate::actions::WEB_REMIX_CLIENT_VERSION;
use crate::auth::{YTM_ORIGIN, YtmAuthManager};
use crate::error::{YtmError, YtmResult};
use crate::provider::{LyricsResult, MoodCategory, YtmFuture, YtmProvider};
use crate::stream_select::{
    AudioQuality, ResolvedAudioStream, StreamCandidate, select_best_audio_stream,
};

/// Resolves the `rustypipe-botguard` binary path by priority:
/// 1. Explicit `configured` path override (if it points to an existing file).
/// 2. Sibling binary next to the current executable (`exe_dir`).
/// 3. Binary inside the local application data `bin` directory (`data_bin_path`).
#[must_use]
pub fn resolve_botguard_bin_path(
    configured: Option<&str>,
    exe_dir: Option<&Path>,
    data_bin_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path_str) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let path = Path::new(path_str);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
        warn!(
            path = path_str,
            "configured botguard_bin path does not point to an existing file, falling back"
        );
    }

    if let Some(dir) = exe_dir {
        let candidate = dir.join(BOTGUARD_BIN_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(path) = data_bin_path
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }

    None
}

fn stream_client_order(botguard_active: bool) -> &'static [ClientType] {
    if botguard_active {
        &[
            ClientType::Desktop,
            ClientType::Mobile,
            ClientType::Ios,
            ClientType::Android,
            ClientType::Tv,
        ]
    } else {
        &[ClientType::Ios, ClientType::Android, ClientType::Tv]
    }
}

/// [`YtmProvider`] implementation backed by the native `rustypipe 0.11` InnerTube client.
///
/// All `rustypipe` types remain fully isolated inside this module.
#[derive(Clone)]
pub struct RustyPipeYtmProvider {
    client: RustyPipe,
    http: reqwest::Client,
    botguard_active: Arc<AtomicBool>,
    visitor_data_cache: Arc<tokio::sync::Mutex<Option<(String, Instant)>>>,
    auth: Option<YtmAuthManager>,
}

fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
}

impl RustyPipeYtmProvider {
    /// Creates a client with default settings (no disk cache).
    #[must_use]
    pub fn new() -> Self {
        Self {
            client: RustyPipe::new(),
            http: build_http_client().unwrap_or_else(|_| reqwest::Client::new()),
            botguard_active: Arc::new(AtomicBool::new(false)),
            visitor_data_cache: Arc::new(tokio::sync::Mutex::new(None)),
            auth: None,
        }
    }

    /// Creates a client with a cache directory for client versions and JS deobfuscation.
    pub fn with_storage_dir(storage_dir: impl AsRef<Path>) -> YtmResult<Self> {
        Self::with_storage_and_botguard(storage_dir, None)
    }

    /// Creates a client with a disk cache directory and optional `rustypipe-botguard` sidecar path.
    pub fn with_storage_and_botguard(
        storage_dir: impl AsRef<Path>,
        botguard_bin: Option<&Path>,
    ) -> YtmResult<Self> {
        let mut builder = RustyPipe::builder().storage_dir(storage_dir.as_ref());
        if let Some(bin) = botguard_bin {
            builder = builder.botguard_bin(bin.to_path_buf());
        }
        let client = builder
            .build()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        let http = build_http_client().map_err(|err| YtmError::Client(err.to_string()))?;
        Ok(Self {
            client,
            http,
            botguard_active: Arc::new(AtomicBool::new(botguard_bin.is_some())),
            visitor_data_cache: Arc::new(tokio::sync::Mutex::new(None)),
            auth: None,
        })
    }

    /// Creates an in-memory client with an optional `rustypipe-botguard` sidecar path.
    pub fn with_botguard(botguard_bin: Option<&Path>) -> YtmResult<Self> {
        let mut builder = RustyPipe::builder();
        if let Some(bin) = botguard_bin {
            builder = builder.botguard_bin(bin.to_path_buf());
        }
        let client = builder
            .build()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        let http = build_http_client().map_err(|err| YtmError::Client(err.to_string()))?;
        Ok(Self {
            client,
            http,
            botguard_active: Arc::new(AtomicBool::new(botguard_bin.is_some())),
            visitor_data_cache: Arc::new(tokio::sync::Mutex::new(None)),
            auth: None,
        })
    }

    /// Probes the `rustypipe-botguard` sidecar binary and updates the active flag.
    pub async fn probe_botguard(&self) -> Option<String> {
        let ver = self.client.version_botguard().await;
        self.botguard_active.store(ver.is_some(), Ordering::Relaxed);
        ver
    }

    /// Returns the inner `RustyPipe` instance for syncing authentication sessions.
    #[must_use]
    pub fn inner_client(&self) -> &RustyPipe {
        &self.client
    }

    /// Attaches a [`YtmAuthManager`] so authenticated `WEB_REMIX` browse requests
    /// (playlist `setVideoId` enrichment, personalized Home feed) can reuse stored cookies.
    #[must_use]
    pub fn with_auth(mut self, auth: YtmAuthManager) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Sends a `WEB_REMIX` `browse` request, attaching user cookies + `SAPISIDHASH` when signed in
    /// and falling back to an unauthenticated request in guest mode.
    async fn post_web_remix_browse(&self, browse_id: &str) -> Option<serde_json::Value> {
        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": WEB_REMIX_CLIENT_VERSION,
                    "hl": "en",
                    "gl": "US",
                }
            },
            "browseId": browse_id,
        });
        let mut req = self
            .http
            .post(WEB_REMIX_BROWSE_URL)
            .timeout(Duration::from_secs(10))
            .header(reqwest::header::ORIGIN, YTM_ORIGIN)
            .header(reqwest::header::REFERER, format!("{YTM_ORIGIN}/"))
            .header("X-Origin", YTM_ORIGIN)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_CLIENT_VERSION)
            .json(&payload);

        if let Some(auth) = self.auth.clone()
            && let Ok(Ok(Some(creds))) =
                tokio::task::spawn_blocking(move || auth.load_cookies()).await
        {
            let auth_header = creds.authorization_header(YTM_ORIGIN);
            req = req
                .header(reqwest::header::COOKIE, creds.cookie_header())
                .header(reqwest::header::AUTHORIZATION, auth_header)
                .header("X-Goog-AuthUser", "0");
        }

        let resp = req.send().await.ok()?;
        if !resp.status().is_success() {
            debug!(
                browse_id,
                status = %resp.status(),
                "WEB_REMIX browse returned non-success status"
            );
            return None;
        }
        resp.json().await.ok()
    }

    async fn post_authenticated_web_remix_browse(
        &self,
        browse_id: &str,
    ) -> Option<serde_json::Value> {
        let auth = self.auth.clone()?;
        let creds = tokio::task::spawn_blocking(move || auth.load_cookies())
            .await
            .ok()?
            .ok()??;
        let auth_header = creds.authorization_header(YTM_ORIGIN);
        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": WEB_REMIX_CLIENT_VERSION,
                    "hl": "en",
                    "gl": "US",
                }
            },
            "browseId": browse_id,
        });
        let resp = self
            .http
            .post(WEB_REMIX_BROWSE_URL)
            .timeout(Duration::from_secs(10))
            .header(reqwest::header::COOKIE, creds.cookie_header())
            .header(reqwest::header::AUTHORIZATION, auth_header)
            .header(reqwest::header::ORIGIN, YTM_ORIGIN)
            .header(reqwest::header::REFERER, format!("{YTM_ORIGIN}/"))
            .header("X-Origin", YTM_ORIGIN)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_CLIENT_VERSION)
            .header("X-Goog-AuthUser", "0")
            .json(&payload)
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            debug!(
                browse_id,
                status = %resp.status(),
                "authenticated WEB_REMIX browse returned non-success status"
            );
            return None;
        }
        resp.json().await.ok()
    }

    async fn post_web_remix_continuation(
        &self,
        url: &str,
        continuation: &str,
    ) -> YtmResult<serde_json::Value> {
        let trimmed = continuation.trim();
        if trimmed.is_empty() {
            return Err(YtmError::InvalidQuery(
                "continuation token is empty".to_owned(),
            ));
        }
        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": WEB_REMIX_CLIENT_VERSION,
                    "hl": "en",
                    "gl": "US",
                }
            },
            "continuation": trimmed,
        });
        let mut req = self
            .http
            .post(url)
            .timeout(Duration::from_secs(12))
            .header(reqwest::header::ORIGIN, YTM_ORIGIN)
            .header(reqwest::header::REFERER, format!("{YTM_ORIGIN}/"))
            .header("X-Origin", YTM_ORIGIN)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_CLIENT_VERSION)
            .json(&payload);

        if let Some(auth) = self.auth.clone()
            && let Ok(Ok(Some(creds))) =
                tokio::task::spawn_blocking(move || auth.load_cookies()).await
        {
            let auth_header = creds.authorization_header(YTM_ORIGIN);
            req = req
                .header(reqwest::header::COOKIE, creds.cookie_header())
                .header(reqwest::header::AUTHORIZATION, auth_header)
                .header("X-Goog-AuthUser", "0");
        }

        let resp = req
            .send()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        if !resp.status().is_success() {
            return Err(YtmError::Client(format!(
                "WEB_REMIX continuation returned HTTP {}",
                resp.status()
            )));
        }
        resp.json()
            .await
            .map_err(|err| YtmError::Client(format!("failed to parse continuation JSON: {err}")))
    }

    async fn fetch_playlist_set_video_ids(&self, playlist_id: &str) -> Vec<(String, String)> {
        let browse_id = if playlist_id.starts_with("VL") {
            playlist_id.to_owned()
        } else {
            format!("VL{playlist_id}")
        };
        let Some(payload) = self.post_authenticated_web_remix_browse(&browse_id).await else {
            return Vec::new();
        };
        parse_playlist_set_video_ids(&payload)
    }

    async fn get_visitor_data(&self, force_refresh: bool) -> Option<String> {
        let mut guard = self.visitor_data_cache.lock().await;
        if force_refresh {
            *guard = None;
        } else if let Some((ref cached, cached_at)) = *guard
            && cached_at.elapsed() < VISITOR_DATA_TTL
        {
            return Some(cached.clone());
        }

        let fetched = match self.fetch_visitor_data_from_sw_js().await {
            Some(token) => Some(token),
            None => self.fetch_visitor_data_from_endpoint().await,
        }?;

        *guard = Some((fetched.clone(), Instant::now()));
        Some(fetched)
    }

    async fn fetch_visitor_data_from_sw_js(&self) -> Option<String> {
        let resp = match self
            .http
            .get(YOUTUBE_SW_JS_DATA_URL)
            .timeout(VISIONOS_REQUEST_TIMEOUT)
            .header(reqwest::header::USER_AGENT, VISIONOS_USER_AGENT)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp,
            Ok(resp) => {
                debug!(
                    status = %resp.status(),
                    "YouTube sw.js_data returned non-success status"
                );
                return None;
            }
            Err(err) => {
                debug!(%err, "failed to fetch YouTube sw.js_data");
                return None;
            }
        };

        let text = match resp.text().await {
            Ok(text) => text,
            Err(err) => {
                debug!(%err, "failed to read YouTube sw.js_data response body");
                return None;
            }
        };

        let cleaned = strip_xssi_prefix(&text);
        let json: serde_json::Value = match serde_json::from_str(cleaned) {
            Ok(val) => val,
            Err(err) => {
                debug!(%err, "failed to parse YouTube sw.js_data JSON");
                return None;
            }
        };

        extract_visitor_data_from_json(&json)
    }

    async fn fetch_visitor_data_from_endpoint(&self) -> Option<String> {
        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20261001.00.00",
                    "hl": "en",
                    "gl": "US"
                }
            }
        });

        let resp = match self
            .http
            .post(YOUTUBE_VISITOR_ID_URL)
            .timeout(VISIONOS_REQUEST_TIMEOUT)
            .header(reqwest::header::USER_AGENT, VISIONOS_USER_AGENT)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp,
            Ok(resp) => {
                debug!(
                    status = %resp.status(),
                    "YouTube visitor_id endpoint returned non-success status"
                );
                return None;
            }
            Err(err) => {
                debug!(%err, "failed to request YouTube visitor_id endpoint");
                return None;
            }
        };

        let body: serde_json::Value = match resp.json().await {
            Ok(val) => val,
            Err(err) => {
                debug!(%err, "failed to parse YouTube visitor_id JSON");
                return None;
            }
        };

        body.pointer("/responseContext/visitorData")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    async fn fetch_visionos_player(
        &self,
        track_id: &str,
        version: &str,
        visitor_data: &str,
    ) -> Option<serde_json::Value> {
        let payload = serde_json::json!({
            "videoId": track_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": {
                "client": {
                    "clientName": "VISIONOS",
                    "clientVersion": version,
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1",
                    "userAgent": VISIONOS_USER_AGENT,
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "visitorData": visitor_data,
                    "hl": "en",
                    "gl": "US"
                }
            }
        });

        let resp = match self
            .http
            .post(VISIONOS_PLAYER_URL)
            .timeout(VISIONOS_REQUEST_TIMEOUT)
            .header(reqwest::header::USER_AGENT, VISIONOS_USER_AGENT)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header("X-YouTube-Client-Name", VISIONOS_CLIENT_NAME_HEADER)
            .header("X-YouTube-Client-Version", version)
            .header("X-Goog-Visitor-Id", visitor_data)
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp,
            Ok(resp) => {
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    status = %resp.status(),
                    "VISIONOS player request returned non-success status"
                );
                return None;
            }
            Err(err) => {
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    %err,
                    "VISIONOS player request failed"
                );
                return None;
            }
        };

        match resp.json().await {
            Ok(val) => Some(val),
            Err(err) => {
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    %err,
                    "failed to parse VISIONOS player JSON"
                );
                None
            }
        }
    }

    async fn resolve_visionos_adaptive_audio(
        &self,
        track_id: &str,
        quality: AudioQuality,
    ) -> Option<ResolvedAudioStream> {
        let mut visitor_data = self.get_visitor_data(false).await?;
        let mut refreshed_visitor_data = false;

        for &version in &VISIONOS_CLIENT_VERSIONS {
            let Some(mut body) = self
                .fetch_visionos_player(track_id, version, &visitor_data)
                .await
            else {
                continue;
            };

            let mut playability = body
                .pointer("/playabilityStatus/status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");

            if playability == "LOGIN_REQUIRED" && !refreshed_visitor_data {
                refreshed_visitor_data = true;
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    "VISIONOS player returned LOGIN_REQUIRED, refreshing visitorData once"
                );
                if let Some(fresh_visitor_data) = self.get_visitor_data(true).await {
                    visitor_data = fresh_visitor_data;
                    let Some(retry_body) = self
                        .fetch_visionos_player(track_id, version, &visitor_data)
                        .await
                    else {
                        continue;
                    };
                    body = retry_body;
                    playability = body
                        .pointer("/playabilityStatus/status")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown");
                }
            }

            if playability != "OK" {
                let is_terminal = matches!(playability, "UNPLAYABLE" | "ERROR")
                    || (playability == "LOGIN_REQUIRED" && refreshed_visitor_data);
                if is_terminal {
                    debug!(
                        track_id,
                        client = "VISIONOS",
                        client_version = version,
                        playability,
                        "VISIONOS player returned terminal playability status, falling back"
                    );
                    break;
                }
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    playability,
                    "VISIONOS player status is not OK, trying next version"
                );
                continue;
            }

            if let Some((stream, itag)) = select_visionos_audio_format(&body, quality) {
                debug!(
                    track_id,
                    client = "VISIONOS",
                    client_version = version,
                    itag = ?itag,
                    bitrate_bps = stream.bitrate_bps,
                    content_length = ?stream.content_length,
                    mime_type = %stream.mime_type,
                    "selected VISIONOS adaptive audio stream"
                );
                return Some(stream);
            }

            debug!(
                track_id,
                client = "VISIONOS",
                client_version = version,
                "VISIONOS player returned no playable adaptive audio formats"
            );
        }

        None
    }
}

impl Default for RustyPipeYtmProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl RustyPipeYtmProvider {
    async fn guest_home_sections(&self) -> YtmResult<Vec<BrowseSection>> {
        let q_albums = self.client.query();
        let q_videos = self.client.query();
        let q_charts = self.client.query();
        let (albums_res, videos_res, charts_res) = tokio::join!(
            q_albums.music_new_albums(),
            q_videos.music_new_videos(),
            q_charts.music_charts(None),
        );
        assemble_home_sections(
            albums_res.map_err(map_rp_error),
            videos_res.map_err(map_rp_error),
            charts_res.map_err(map_rp_error),
        )
    }
}

impl YtmProvider for RustyPipeYtmProvider {
    fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
        Box::pin(async move { Ok(self.home_page().await?.sections) })
    }

    fn home_page(&self) -> YtmFuture<'_, BrowsePage> {
        Box::pin(async move {
            if let Some(value) = self
                .post_authenticated_web_remix_browse("FEmusic_home")
                .await
            {
                let sections = parse_home_browse_sections(&value);
                if !sections.is_empty() {
                    let continuation = crate::actions::extract_continuation_token(&value);
                    return Ok(BrowsePage {
                        sections,
                        continuation,
                    });
                }
                debug!("authenticated FEmusic_home returned no sections; falling back to guest feed");
            }
            let sections = self.guest_home_sections().await?;
            Ok(BrowsePage {
                sections,
                continuation: None,
            })
        })
    }

    fn home_more<'a>(&'a self, continuation: &'a str) -> YtmFuture<'a, BrowsePage> {
        let token = continuation.to_owned();
        Box::pin(async move {
            let value = self
                .post_web_remix_continuation(WEB_REMIX_BROWSE_URL, &token)
                .await?;
            Ok(BrowsePage {
                sections: parse_home_browse_sections(&value),
                continuation: crate::actions::extract_continuation_token(&value),
            })
        })
    }

    fn search_more<'a>(
        &'a self,
        query: &'a str,
        filter: SearchFilter,
        continuation: &'a str,
    ) -> YtmFuture<'a, SearchResults> {
        let query = query.trim().to_owned();
        let token = continuation.to_owned();
        Box::pin(async move {
            let value = self
                .post_web_remix_continuation(WEB_REMIX_SEARCH_URL, &token)
                .await?;
            Ok(parse_search_continuation_page(query, filter, &value))
        })
    }

    fn playlist_more<'a>(
        &'a self,
        _id: &'a PlaylistId,
        continuation: &'a str,
    ) -> YtmFuture<'a, PlaylistPage> {
        let token = continuation.to_owned();
        Box::pin(async move {
            let value = self
                .post_web_remix_continuation(WEB_REMIX_BROWSE_URL, &token)
                .await?;
            Ok(parse_playlist_continuation_page(&value))
        })
    }

    fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
        Box::pin(async move {
            if let Some(value) = self.post_web_remix_browse("FEmusic_explore").await {
                let sections = parse_home_browse_sections(&value);
                if !sections.is_empty() {
                    return Ok(sections);
                }
                debug!("FEmusic_explore returned no sections; falling back to guest_home_sections");
            }
            self.guest_home_sections().await
        })
    }

    fn charts<'a>(&'a self, country_code: Option<&'a str>) -> YtmFuture<'a, Vec<BrowseSection>> {
        let parsed_country = country_code.and_then(|c| Country::from_str(c).ok());
        Box::pin(async move {
            let charts = self
                .client
                .query()
                .music_charts(parsed_country)
                .await
                .map_err(map_rp_error)?;
            Ok(map_charts_to_sections(charts))
        })
    }

    fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>> {
        Box::pin(async move {
            let genres = self
                .client
                .query()
                .music_genres()
                .await
                .map_err(map_rp_error)?;
            Ok(genres
                .into_iter()
                .map(|g| MoodCategory {
                    id: g.id,
                    title: g.name,
                    color_rgb: Some(g.color),
                    is_mood: g.is_mood,
                })
                .collect())
        })
    }

    fn mood_playlists<'a>(&'a self, mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>> {
        let mood_id = mood_id.to_owned();
        Box::pin(async move {
            let genre = self
                .client
                .query()
                .music_genre(&mood_id)
                .await
                .map_err(map_rp_error)?;
            let sections = genre
                .sections
                .into_iter()
                .map(|sec| BrowseSection {
                    title: sec.name,
                    subtitle: None,
                    items: sec
                        .playlists
                        .into_iter()
                        .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                        .collect(),
                    more_browse_id: sec.subgenre_id,
                })
                .collect();
            Ok(sections)
        })
    }

    fn search<'a>(&'a self, query: &'a str, filter: SearchFilter) -> YtmFuture<'a, SearchResults> {
        let trimmed = query.trim().to_owned();
        Box::pin(async move {
            if trimmed.is_empty() {
                return Err(YtmError::InvalidQuery("search query is empty".to_owned()));
            }
            let mut results = SearchResults {
                query: trimmed.clone(),
                filter,
                ..SearchResults::default()
            };
            match filter {
                SearchFilter::All => {
                    let res = self
                        .client
                        .query()
                        .music_search_main(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    for item in res.items.items {
                        match item {
                            rp::MusicItem::Track(t) => results.tracks.push(map_track_item(t)),
                            rp::MusicItem::Album(a) => results.albums.push(map_album_item(a)),
                            rp::MusicItem::Artist(a) => results.artists.push(map_artist_item(a)),
                            rp::MusicItem::Playlist(p) => {
                                results.playlists.push(map_playlist_item(p));
                            }
                            _ => {}
                        }
                    }
                }
                SearchFilter::Songs => {
                    let res = self
                        .client
                        .query()
                        .music_search_tracks(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.tracks = res.items.items.into_iter().map(map_track_item).collect();
                }
                SearchFilter::Videos => {
                    let res = self
                        .client
                        .query()
                        .music_search_videos(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.tracks = res.items.items.into_iter().map(map_track_item).collect();
                }
                SearchFilter::Albums => {
                    let res = self
                        .client
                        .query()
                        .music_search_albums(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.albums = res.items.items.into_iter().map(map_album_item).collect();
                }
                SearchFilter::Playlists => {
                    let res = self
                        .client
                        .query()
                        .music_search_playlists(&trimmed, true)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.playlists = res.items.items.into_iter().map(map_playlist_item).collect();
                }
                SearchFilter::Artists => {
                    let res = self
                        .client
                        .query()
                        .music_search_artists(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.artists = res.items.items.into_iter().map(map_artist_item).collect();
                }
            }
            Ok(results)
        })
    }

    fn search_suggestions<'a>(&'a self, query: &'a str) -> YtmFuture<'a, Vec<String>> {
        let trimmed = query.trim().to_owned();
        Box::pin(async move {
            if trimmed.is_empty() {
                return Ok(Vec::new());
            }
            let res = self
                .client
                .query()
                .music_search_suggestion(&trimmed)
                .await
                .map_err(map_rp_error)?;
            Ok(res.terms)
        })
    }

    fn album<'a>(&'a self, id: &'a AlbumId) -> YtmFuture<'a, Album> {
        let album_id = id.as_str().to_owned();
        Box::pin(async move {
            let album = self
                .client
                .query()
                .music_album(&album_id)
                .await
                .map_err(map_rp_error)?;
            let album_thumbnails = map_thumbnails(album.cover);
            let tracks = album
                .tracks
                .into_iter()
                .map(|t| {
                    let has_own_cover = !t.cover.is_empty();
                    let mut mapped = map_track_item(t);
                    if !has_own_cover && !album_thumbnails.is_empty() {
                        mapped.thumbnails.clone_from(&album_thumbnails);
                    }
                    mapped
                })
                .collect();
            Ok(Album {
                id: AlbumId::new(album.id),
                title: album.name,
                artists: album.artists.into_iter().map(map_artist_ref).collect(),
                year: album.year,
                album_type: map_album_type(album.album_type),
                description: album.description.map(|d| d.to_plaintext()),
                thumbnails: album_thumbnails,
                tracks,
                audio_playlist_id: album.playlist_id.map(PlaylistId::new),
            })
        })
    }

    fn playlist<'a>(&'a self, id: &'a PlaylistId) -> YtmFuture<'a, Playlist> {
        let playlist_id = id.as_str().to_owned();
        Box::pin(async move {
            let playlist = self
                .client
                .query()
                .music_playlist(&playlist_id)
                .await
                .map_err(map_rp_error)?;
            let mut tracks: Vec<Track> = playlist
                .tracks
                .items
                .into_iter()
                .map(map_track_item)
                .collect();
            if self.auth.is_some() && !tracks.is_empty() {
                let pairs = self.fetch_playlist_set_video_ids(&playlist.id).await;
                if !pairs.is_empty() {
                    apply_playlist_set_video_ids(&mut tracks, &pairs);
                }
            }
            let track_count = playlist
                .track_count
                .and_then(|c| usize::try_from(c).ok())
                .or(Some(tracks.len()));
            Ok(Playlist {
                id: PlaylistId::new(playlist.id),
                title: playlist.name,
                author: playlist
                    .channel
                    .map(|c| ArtistRef::new(Some(ArtistId::new(c.id)), c.name)),
                description: playlist.description.map(|d| d.to_plaintext()),
                thumbnails: map_thumbnails(playlist.thumbnail),
                track_count,
                tracks,
                continuation: playlist.tracks.ctoken,
                is_local: false,
                updated_at: None,
            })
        })
    }

    fn artist<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Artist> {
        let artist_id = id.as_str().to_owned();
        Box::pin(async move {
            let (artist_res, browse_payload) = tokio::join!(
                self.client.query().music_artist(&artist_id, false),
                self.post_web_remix_browse(&artist_id),
            );
            let artist = artist_res.map_err(map_rp_error)?;
            let mut albums = Vec::new();
            let mut singles = Vec::new();
            for item in artist.albums {
                let summary = map_album_item(item);
                if matches!(summary.album_type, AlbumType::Single | AlbumType::Ep) {
                    singles.push(summary);
                } else {
                    albums.push(summary);
                }
            }
            let videos = browse_payload
                .as_ref()
                .map(parse_artist_videos)
                .unwrap_or_default();
            Ok(Artist {
                id: ArtistId::new(artist.id),
                name: artist.name,
                description: artist.description.map(|d| d.to_plaintext()),
                subscribers: artist.subscriber_count.map(format_subscribers),
                thumbnails: map_thumbnails(artist.header_image),
                top_tracks: artist.tracks.into_iter().map(map_track_item).collect(),
                videos,
                albums,
                singles,
                related_artists: artist
                    .similar_artists
                    .into_iter()
                    .map(map_artist_item)
                    .collect(),
            })
        })
    }

    fn artist_discography<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Vec<AlbumSummary>> {
        let artist_id = id.as_str().to_owned();
        Box::pin(async move {
            let artist = self
                .client
                .query()
                .music_artist(&artist_id, true)
                .await
                .map_err(map_rp_error)?;
            Ok(artist.albums.into_iter().map(map_album_item).collect())
        })
    }

    fn radio<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<Track>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let radio = self
                .client
                .query()
                .music_radio_track(&id)
                .await
                .map_err(map_rp_error)?;
            Ok(radio.items.into_iter().map(map_track_item).collect())
        })
    }

    fn related<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let details = self
                .client
                .query()
                .music_details(&id)
                .await
                .map_err(map_rp_error)?;
            let Some(related_id) = details.related_id else {
                return Ok(Vec::new());
            };
            let related = self
                .client
                .query()
                .music_related(&related_id)
                .await
                .map_err(map_rp_error)?;
            let mut sections = Vec::new();
            if !related.tracks.is_empty() {
                sections.push(BrowseSection {
                    title: "You might also like".to_owned(),
                    subtitle: None,
                    items: related
                        .tracks
                        .into_iter()
                        .map(|t| BrowseItem::Track(map_track_item(t)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.albums.is_empty() {
                sections.push(BrowseSection {
                    title: "Recommended albums".to_owned(),
                    subtitle: None,
                    items: related
                        .albums
                        .into_iter()
                        .map(|a| BrowseItem::Album(map_album_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.playlists.is_empty() {
                sections.push(BrowseSection {
                    title: "Recommended playlists".to_owned(),
                    subtitle: None,
                    items: related
                        .playlists
                        .into_iter()
                        .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.artists.is_empty() {
                sections.push(BrowseSection {
                    title: "Similar artists".to_owned(),
                    subtitle: None,
                    items: related
                        .artists
                        .into_iter()
                        .map(|a| BrowseItem::Artist(map_artist_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            Ok(sections)
        })
    }

    fn lyrics<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let details = self
                .client
                .query()
                .music_details(&id)
                .await
                .map_err(map_rp_error)?;
            let Some(lyrics_id) = details.lyrics_id else {
                return Ok(None);
            };
            let lyrics = self
                .client
                .query()
                .music_lyrics(&lyrics_id)
                .await
                .map_err(map_rp_error)?;
            let text = lyrics.body.trim().to_owned();
            if text.is_empty() {
                return Ok(None);
            }
            let source = (!lyrics.footer.trim().is_empty()).then(|| lyrics.footer.trim().to_owned());
            Ok(Some(LyricsResult { text, source }))
        })
    }

    fn resolve_audio_stream<'a>(
        &'a self,
        track_id: &'a TrackId,
        quality: AudioQuality,
    ) -> YtmFuture<'a, ResolvedAudioStream> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            if let Some(visionos_stream) =
                self.resolve_visionos_adaptive_audio(&id, quality).await
            {
                return Ok(visionos_stream);
            }

            let botguard_active = self.botguard_active.load(Ordering::Relaxed);
            let stream_clients = stream_client_order(botguard_active);
            let mut last_err: Option<YtmError> = None;
            let mut unauthenticated_fallback: Option<ResolvedAudioStream> = None;
            for &client_type in stream_clients {
                let player = match self
                    .client
                    .query()
                    .player_from_client(&id, client_type)
                    .await
                {
                    Ok(player) => player,
                    Err(err) => {
                        debug!(
                            track_id = %id,
                            client = ?client_type,
                            %err,
                            "InnerTube client failed to resolve player, trying next client"
                        );
                        last_err = Some(map_rp_error(err));
                        continue;
                    }
                };
                let abr_url = player
                    .abr_streaming_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty());
                let abr_config = player
                    .abr_ustreamer_config
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty());
                let (sabr_client_name, sabr_client_version) = sabr_client_info(player.client_type);
                let player_po_token = player
                    .po_token
                    .clone()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty());

                let player_duration_ms = (player.details.duration > 0)
                    .then(|| u64::from(player.details.duration).saturating_mul(1_000));
                let candidates: Vec<StreamCandidate> = player
                    .audio_streams
                    .into_iter()
                    .filter_map(|s| {
                        let drm = s.drm_track_type.is_some() || !s.drm_systems.is_empty();
                        let duration_ms = s
                            .duration_ms
                            .map(u64::from)
                            .filter(|&ms| ms > 0)
                            .or(player_duration_ms);
                        let direct_url = s
                            .url
                            .as_deref()
                            .map(str::trim)
                            .filter(|u| !u.is_empty())
                            .map(str::to_owned);
                        if let Some(url) = direct_url {
                            Some(StreamCandidate {
                                url,
                                mime_type: s.mime,
                                codec: format!("{:?}", s.codec),
                                bitrate_bps: s.bitrate,
                                content_length: Some(s.size).filter(|&n| n > 0),
                                duration_ms,
                                drm,
                                sabr: None,
                            })
                        } else if let (Some(abr_url), Some(abr_config)) = (abr_url, abr_config) {
                            Some(StreamCandidate {
                                url: String::new(),
                                mime_type: s.mime,
                                codec: format!("{:?}", s.codec),
                                bitrate_bps: s.bitrate,
                                content_length: Some(s.size).filter(|&n| n > 0),
                                duration_ms,
                                drm,
                                sabr: Some(pear_audio::SabrStreamParams {
                                    abr_url: abr_url.to_owned(),
                                    ustreamer_config: abr_config.to_owned(),
                                    po_token: player_po_token.clone(),
                                    itag: s.itag,
                                    last_modified: s.last_modified.unwrap_or(0),
                                    xtags: s.xtags,
                                    client_name: sabr_client_name,
                                    client_version: sabr_client_version.to_owned(),
                                }),
                            })
                        } else {
                            None
                        }
                    })
                    .collect();
                match select_best_audio_stream(&candidates, quality) {
                    Ok(mut chosen) => {
                        if let Some(sabr) = chosen.sabr.as_deref_mut() {
                            let content_po_token =
                                match self.client.query().get_po_token(&id).await {
                                    Ok(tok) => {
                                        let trimmed = tok.po_token.trim().to_owned();
                                        (!trimmed.is_empty()).then_some(trimmed)
                                    }
                                    Err(err) => {
                                        debug!(
                                            track_id = %id,
                                            %err,
                                            "failed to mint content PO token for SABR stream"
                                        );
                                        None
                                    }
                                };
                            apply_sabr_po_tokens(
                                sabr,
                                content_po_token.as_deref(),
                                player_po_token.as_deref(),
                            );
                            let url_has_pot = url_has_pot_param(&sabr.abr_url);
                            let session_pot_len =
                                player_po_token.as_ref().map_or(0, String::len);
                            let content_pot_len =
                                content_po_token.as_ref().map_or(0, String::len);
                            let selected_pot_len = sabr.po_token.as_ref().map_or(0, String::len);
                            debug!(
                                track_id = %id,
                                url_has_pot,
                                session_pot_len,
                                content_pot_len,
                                selected_pot_len,
                                "prepared SABR PO tokens"
                            );
                        }
                        let has_pot = url_has_pot_param(&chosen.url)
                            || chosen.sabr.as_ref().is_some_and(|s| {
                                s.po_token.is_some() || url_has_pot_param(&s.abr_url)
                            });
                        let is_sabr = chosen.sabr.is_some();
                        let exceeds_unauthenticated_limit =
                            chosen.content_length.is_none_or(|len| len > 1_000_000);
                        if has_pot || !exceeds_unauthenticated_limit {
                            debug!(
                                track_id = %id,
                                client = ?player.client_type,
                                codec = %chosen.codec,
                                bitrate_bps = chosen.bitrate_bps,
                                content_length = ?chosen.content_length,
                                has_pot,
                                is_sabr,
                                "selected YouTube Music audio stream"
                            );
                            return Ok(chosen);
                        }
                        debug!(
                            track_id = %id,
                            client = ?player.client_type,
                            content_length = ?chosen.content_length,
                            botguard_active,
                            "adaptive stream lacks PO token above 1 MiB limit, trying next client"
                        );
                        if unauthenticated_fallback.is_none() {
                            unauthenticated_fallback = Some(chosen);
                        }
                        continue;
                    }
                    Err(err) => {
                        debug!(
                            track_id = %id,
                            client = ?player.client_type,
                            %err,
                            "InnerTube client returned no playable audio streams, trying next client"
                        );
                        last_err = Some(err);
                    }
                }
            }
            if let Some((progressive, prog_client)) =
                resolve_progressive_innertube_stream(&self.http, &id).await
            {
                debug!(
                    track_id = %id,
                    client = prog_client,
                    codec = %progressive.codec,
                    bitrate_bps = progressive.bitrate_bps,
                    content_length = ?progressive.content_length,
                    "selected progressive YouTube audio stream after rustypipe fallback"
                );
                return Ok(progressive);
            }
            if let Some(fallback) = unauthenticated_fallback {
                debug!(
                    track_id = %id,
                    codec = %fallback.codec,
                    bitrate_bps = fallback.bitrate_bps,
                    content_length = ?fallback.content_length,
                    "returning unauthenticated adaptive fallback stream"
                );
                return Ok(fallback);
            }
            Err(last_err.unwrap_or_else(|| {
                YtmError::Client("no InnerTube client returned playable audio streams".to_owned())
            }))
        })
    }

    fn is_botguard_active(&self) -> bool {
        self.botguard_active.load(Ordering::Relaxed)
    }
}

fn assemble_home_sections(
    albums_res: YtmResult<Vec<rp::AlbumItem>>,
    videos_res: YtmResult<Vec<rp::TrackItem>>,
    charts_res: YtmResult<rp::MusicCharts>,
) -> YtmResult<Vec<BrowseSection>> {
    let mut sections = Vec::new();
    let mut first_err: Option<YtmError> = None;
    let mut any_ok = false;

    match albums_res {
        Ok(albums) => {
            any_ok = true;
            if !albums.is_empty() {
                sections.push(BrowseSection {
                    title: "New albums & singles".to_owned(),
                    subtitle: Some("Fresh releases on YouTube Music".to_owned()),
                    items: albums
                        .into_iter()
                        .map(|a| BrowseItem::Album(map_album_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
        }
        Err(err) => {
            first_err = Some(err);
        }
    }

    match videos_res {
        Ok(videos) => {
            any_ok = true;
            if !videos.is_empty() {
                sections.push(BrowseSection {
                    title: "New music videos".to_owned(),
                    subtitle: None,
                    items: videos
                        .into_iter()
                        .map(|t| BrowseItem::Track(map_track_item(t)))
                        .collect(),
                    more_browse_id: None,
                });
            }
        }
        Err(err) => {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }

    match charts_res {
        Ok(charts) => {
            any_ok = true;
            sections.extend(map_charts_to_sections(charts));
        }
        Err(err) => {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }

    if !any_ok {
        return Err(first_err.unwrap_or_else(|| {
            YtmError::Client("all home feed sources failed".to_owned())
        }));
    }

    Ok(sections)
}

fn map_rp_error(err: rustypipe::error::Error) -> YtmError {
    YtmError::Client(err.to_string())
}

fn map_thumbnails(items: Vec<rp::Thumbnail>) -> Vec<Thumbnail> {
    items
        .into_iter()
        .map(|t| Thumbnail::new(t.url, Some(t.width), Some(t.height)))
        .collect()
}

fn map_artist_ref(artist: rp::ArtistId) -> ArtistRef {
    ArtistRef::new(artist.id.map(ArtistId::new), artist.name)
}

fn map_album_type(kind: rp::AlbumType) -> AlbumType {
    match kind {
        rp::AlbumType::Album => AlbumType::Album,
        rp::AlbumType::Single => AlbumType::Single,
        rp::AlbumType::Ep => AlbumType::Ep,
        _ => AlbumType::Unknown,
    }
}

fn map_track_item(item: rp::TrackItem) -> Track {
    let mut thumbnails = map_thumbnails(item.cover);
    if thumbnails.is_empty() && !item.id.trim().is_empty() {
        thumbnails.push(Thumbnail::new(
            format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", item.id),
            Some(480),
            Some(360),
        ));
    }
    Track {
        id: TrackId::new(item.id),
        title: item.name,
        artists: item.artists.into_iter().map(map_artist_ref).collect(),
        album: item.album.map(|a| AlbumRef::new(Some(AlbumId::new(a.id)), a.name)),
        duration_ms: item.duration.map(|s| u64::from(s).saturating_mul(1_000)),
        thumbnails,
        is_explicit: false,
        is_available: !item.unavailable,
        like_status: LikeStatus::Indifferent,
        playlist_set_video_id: None,
    }
}

fn parse_playlist_set_video_ids(value: &serde_json::Value) -> Vec<(String, String)> {
    fn find_shelf(node: &serde_json::Value) -> Option<&serde_json::Value> {
        match node {
            serde_json::Value::Object(map) => {
                if let Some(shelf) = map.get("musicPlaylistShelfRenderer") {
                    return Some(shelf);
                }
                for child in map.values() {
                    if let Some(found) = find_shelf(child) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(items) => items.iter().find_map(find_shelf),
            _ => None,
        }
    }
    fn visit(node: &serde_json::Value, out: &mut Vec<(String, String)>) {
        match node {
            serde_json::Value::Object(map) => {
                if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                    let video_id = item
                        .pointer("/playlistItemData/videoId")
                        .and_then(serde_json::Value::as_str);
                    let set_video_id = item
                        .pointer("/playlistItemData/playlistSetVideoId")
                        .and_then(serde_json::Value::as_str);
                    if let (Some(vid), Some(set_id)) = (video_id, set_video_id)
                        && !vid.trim().is_empty()
                        && !set_id.trim().is_empty()
                    {
                        out.push((vid.to_owned(), set_id.to_owned()));
                    }
                    return;
                }
                for child in map.values() {
                    visit(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }
    let target = find_shelf(value).unwrap_or(value);
    let mut out = Vec::new();
    visit(target, &mut out);
    out
}

fn apply_playlist_set_video_ids(tracks: &mut [Track], pairs: &[(String, String)]) {
    let mut queues: HashMap<&str, VecDeque<&str>> = HashMap::new();
    for (video_id, set_video_id) in pairs {
        queues
            .entry(video_id.as_str())
            .or_default()
            .push_back(set_video_id.as_str());
    }
    for track in tracks {
        if track.playlist_set_video_id.is_some() {
            continue;
        }
        if let Some(q) = queues.get_mut(track.id.as_str())
            && let Some(set_id) = q.pop_front()
        {
            track.playlist_set_video_id = Some(set_id.to_owned());
        }
    }
}

fn join_runs_text(node: Option<&serde_json::Value>) -> Option<String> {
    crate::actions::extract_text_value(node?)
}

fn build_two_row_track(
    item: &serde_json::Value,
    video_id: &str,
    title: String,
    thumbnails: Vec<Thumbnail>,
) -> BrowseItem {
    let mut artists = Vec::new();
    if let Some(runs) = item.pointer("/subtitle/runs").and_then(serde_json::Value::as_array) {
        for run in runs {
            let Some(text) = run.get("text").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() || matches!(trimmed, "•" | "," | "&") {
                continue;
            }
            let page_type = run
                .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                .and_then(serde_json::Value::as_str);
            let browse_id = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(serde_json::Value::as_str);
            if matches!(
                page_type,
                Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL")
            ) || browse_id.is_some_and(|id| id.starts_with("UC"))
            {
                artists.push(ArtistRef::new(browse_id.map(ArtistId::new), trimmed));
            }
        }
    }
    if artists.is_empty()
        && let Some(sub) = join_runs_text(item.get("subtitle"))
    {
        for part in sub.split('•').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = part.to_ascii_lowercase();
            if matches!(lower.as_str(), "song" | "video" | "episode")
                || lower.ends_with(" views")
                || lower.ends_with(" plays")
            {
                continue;
            }
            artists.push(ArtistRef::new(None::<ArtistId>, part));
            break;
        }
    }
    BrowseItem::Track(Track {
        id: TrackId::new(video_id),
        title,
        artists,
        album: None,
        duration_ms: None,
        thumbnails,
        is_explicit: false,
        is_available: true,
        like_status: LikeStatus::Indifferent,
        playlist_set_video_id: None,
    })
}

fn parse_two_row_browse_item(item: &serde_json::Value) -> Option<BrowseItem> {
    let title = join_runs_text(item.get("title"))?;
    let thumbnails = item
        .pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
        .map(crate::actions::parse_thumbnails)
        .unwrap_or_default();

    // 1. Primary watchEndpoint on navigationEndpoint -> Track card (Quick Picks / Songs / Videos).
    if let Some(video_id) = item
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return Some(build_two_row_track(item, video_id, title, thumbnails));
    }

    // 2. Primary browseEndpoint -> Album / Artist / Playlist (must be checked BEFORE thumbnailOverlay!).
    if let Some(browse_id) = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let page_type = item
            .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
            .and_then(serde_json::Value::as_str);

        let is_album = matches!(page_type, Some("MUSIC_PAGE_TYPE_ALBUM"))
            || browse_id.starts_with("MPREb_");
        let is_artist = matches!(
            page_type,
            Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL")
        ) || browse_id.starts_with("UC");
        let is_playlist = matches!(page_type, Some("MUSIC_PAGE_TYPE_PLAYLIST"))
            || browse_id.starts_with("VL")
            || browse_id.starts_with("PL")
            || browse_id.starts_with("RDCLAK");

        if is_album {
            let mut artists = Vec::new();
            let mut year = None;
            let mut album_type = AlbumType::Unknown;
            if let Some(runs) = item.pointer("/subtitle/runs").and_then(serde_json::Value::as_array) {
                for run in runs {
                    let Some(text) = run.get("text").and_then(serde_json::Value::as_str) else {
                        continue;
                    };
                    let trimmed = text.trim();
                    if trimmed.is_empty() || matches!(trimmed, "•" | "," | "&") {
                        continue;
                    }
                    let artist_id = run
                        .pointer("/navigationEndpoint/browseEndpoint/browseId")
                        .and_then(serde_json::Value::as_str)
                        .map(ArtistId::new);
                    match trimmed {
                        "Album" => album_type = AlbumType::Album,
                        "Single" => album_type = AlbumType::Single,
                        "EP" => album_type = AlbumType::Ep,
                        other
                            if artist_id.is_none()
                                && other.len() == 4
                                && other.chars().all(|c| c.is_ascii_digit()) =>
                        {
                            year = other.parse::<u16>().ok();
                        }
                        other => {
                            artists.push(ArtistRef::new(artist_id, other));
                        }
                    }
                }
            }
            return Some(BrowseItem::Album(AlbumSummary {
                id: AlbumId::new(browse_id),
                title,
                artists,
                year,
                album_type,
                thumbnails,
            }));
        }

        if is_artist {
            let subscribers = join_runs_text(item.get("subtitle"));
            return Some(BrowseItem::Artist(ArtistSummary {
                id: ArtistId::new(browse_id),
                name: title,
                subscribers,
                thumbnails,
            }));
        }

        if is_playlist {
            return crate::actions::parse_two_row_playlist(item).map(BrowseItem::Playlist);
        }

        return None;
    }

    // 3. Primary watchPlaylistEndpoint -> Mix / Radio playlist card (e.g. Supermix / My Mix).
    if let Some(playlist_id) = item
        .pointer("/navigationEndpoint/watchPlaylistEndpoint/playlistId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let subtitle = join_runs_text(item.get("subtitle"));
        return Some(BrowseItem::Playlist(PlaylistSummary {
            id: PlaylistId::new(playlist_id),
            title,
            author: subtitle.map(|name| ArtistRef::new(None, name)),
            track_count: None,
            thumbnails,
            is_local: false,
        }));
    }

    // 4. Fallback: thumbnailOverlay watchEndpoint only when no browse/watchPlaylist endpoint is present.
    if let Some(video_id) = item
        .pointer(
            "/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
        )
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return Some(build_two_row_track(item, video_id, title, thumbnails));
    }

    None
}

fn parse_home_browse_sections(value: &serde_json::Value) -> Vec<BrowseSection> {
    fn parse_shelf_items(contents: &[serde_json::Value]) -> Vec<BrowseItem> {
        let mut items = Vec::new();
        for entry in contents {
            if let Some(track_node) = entry.get("musicResponsiveListItemRenderer") {
                if let Some(track) =
                    crate::actions::parse_responsive_track(track_node, LikeStatus::Indifferent)
                {
                    items.push(BrowseItem::Track(track));
                }
            } else if let Some(card_node) = entry.get("musicTwoRowItemRenderer")
                && let Some(item) = parse_two_row_browse_item(card_node)
            {
                items.push(item);
            }
        }
        items
    }

    fn visit(node: &serde_json::Value, out: &mut Vec<BrowseSection>) {
        match node {
            serde_json::Value::Object(map) => {
                if let Some(carousel) = map.get("musicCarouselShelfRenderer") {
                    let header = carousel
                        .pointer("/header/musicCarouselShelfBasicHeaderRenderer");
                    let title = join_runs_text(header.and_then(|h| h.get("title")))
                        .unwrap_or_else(|| "Recommended".to_owned());
                    let subtitle = join_runs_text(header.and_then(|h| h.get("strapline")));
                    let more_browse_id = header
                        .and_then(|h| {
                            h.pointer(
                                "/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint/browseId",
                            )
                            .or_else(|| {
                                h.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId")
                            })
                        })
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    let items = carousel
                        .get("contents")
                        .and_then(serde_json::Value::as_array)
                        .map(|c| parse_shelf_items(c))
                        .unwrap_or_default();
                    if !items.is_empty() {
                        out.push(BrowseSection {
                            title,
                            subtitle,
                            items,
                            more_browse_id,
                        });
                    }
                    return;
                }
                if let Some(shelf) = map.get("musicShelfRenderer") {
                    let title = join_runs_text(shelf.get("title"))
                        .unwrap_or_else(|| "Listen again".to_owned());
                    let subtitle = join_runs_text(shelf.get("strapline"));
                    let more_browse_id = shelf
                        .pointer("/bottomEndpoint/browseEndpoint/browseId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    let items = shelf
                        .get("contents")
                        .and_then(serde_json::Value::as_array)
                        .map(|c| parse_shelf_items(c))
                        .unwrap_or_default();
                    if !items.is_empty() {
                        out.push(BrowseSection {
                            title,
                            subtitle,
                            items,
                            more_browse_id,
                        });
                    }
                    return;
                }
                for child in map.values() {
                    visit(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }

    let mut sections = Vec::new();
    visit(value, &mut sections);
    sections
}

fn map_album_item(item: rp::AlbumItem) -> AlbumSummary {
    AlbumSummary {
        id: AlbumId::new(item.id),
        title: item.name,
        artists: item.artists.into_iter().map(map_artist_ref).collect(),
        year: item.year,
        album_type: map_album_type(item.album_type),
        thumbnails: map_thumbnails(item.cover),
    }
}

fn map_playlist_item(item: rp::MusicPlaylistItem) -> PlaylistSummary {
    PlaylistSummary {
        id: PlaylistId::new(item.id),
        title: item.name,
        author: item
            .channel
            .map(|c| ArtistRef::new(Some(ArtistId::new(c.id)), c.name)),
        track_count: item.track_count.and_then(|c| usize::try_from(c).ok()),
        thumbnails: map_thumbnails(item.thumbnail),
        is_local: false,
    }
}

fn map_artist_item(item: rp::ArtistItem) -> ArtistSummary {
    ArtistSummary {
        id: ArtistId::new(item.id),
        name: item.name,
        subscribers: item.subscriber_count.map(format_subscribers),
        thumbnails: map_thumbnails(item.avatar),
    }
}

fn map_charts_to_sections(charts: rp::MusicCharts) -> Vec<BrowseSection> {
    let mut sections = Vec::new();
    if !charts.top_tracks.is_empty() {
        sections.push(BrowseSection {
            title: "Top songs".to_owned(),
            subtitle: None,
            items: charts
                .top_tracks
                .into_iter()
                .map(|t| BrowseItem::Track(map_track_item(t)))
                .collect(),
            more_browse_id: charts.top_playlist_id,
        });
    }
    if !charts.trending_tracks.is_empty() {
        sections.push(BrowseSection {
            title: "Trending".to_owned(),
            subtitle: None,
            items: charts
                .trending_tracks
                .into_iter()
                .map(|t| BrowseItem::Track(map_track_item(t)))
                .collect(),
            more_browse_id: charts.trending_playlist_id,
        });
    }
    if !charts.artists.is_empty() {
        sections.push(BrowseSection {
            title: "Top artists".to_owned(),
            subtitle: None,
            items: charts
                .artists
                .into_iter()
                .map(|a| BrowseItem::Artist(map_artist_item(a)))
                .collect(),
            more_browse_id: None,
        });
    }
    if !charts.playlists.is_empty() {
        sections.push(BrowseSection {
            title: "Chart playlists".to_owned(),
            subtitle: None,
            items: charts
                .playlists
                .into_iter()
                .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                .collect(),
            more_browse_id: None,
        });
    }
    sections
}

fn format_subscribers(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M subscribers", (count as f64) / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K subscribers", (count as f64) / 1_000.0)
    } else {
        format!("{count} subscribers")
    }
}

const INNERTUBE_PLAYER_URL: &str = "https://youtubei.googleapis.com/youtubei/v1/player?prettyPrint=false";
const VISIONOS_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const YOUTUBE_SW_JS_DATA_URL: &str = "https://www.youtube.com/sw.js_data";
const YOUTUBE_VISITOR_ID_URL: &str = "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";
const VISIONOS_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const VISIONOS_CLIENT_NAME_HEADER: &str = "101";
const VISIONOS_CLIENT_VERSIONS: [&str; 3] = ["1.02", "1.03", "1.01"];
const VISITOR_DATA_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const WEB_REMIX_BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const WEB_REMIX_SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const VISIONOS_REQUEST_TIMEOUT: Duration = Duration::from_secs(6);

fn strip_xssi_prefix(raw: &str) -> &str {
    let trimmed = raw.trim_start();
    trimmed.strip_prefix(")]}'").unwrap_or(trimmed).trim_start()
}

fn is_valid_visitor_data(s: &str) -> bool {
    s.starts_with("Cg")
        && (16..=256).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'%'))
}

fn find_visitor_data_recursive(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) if is_valid_visitor_data(s) => Some(s.clone()),
        serde_json::Value::Array(items) => items.iter().find_map(find_visitor_data_recursive),
        serde_json::Value::Object(map) => map.values().find_map(find_visitor_data_recursive),
        _ => None,
    }
}

fn extract_visitor_data_from_json(value: &serde_json::Value) -> Option<String> {
    if let Some(candidate) = value
        .pointer("/0/2/0/0/13")
        .and_then(serde_json::Value::as_str)
        && is_valid_visitor_data(candidate)
    {
        return Some(candidate.to_owned());
    }
    find_visitor_data_recursive(value)
}

fn parse_mime_and_codec(raw_mime: &str) -> (String, String) {
    let mut parts = raw_mime.split(';');
    let base_mime = parts.next().unwrap_or(raw_mime).trim().to_owned();
    let codec = parts
        .find_map(|part| {
            let trimmed = part.trim();
            let val = trimmed.strip_prefix("codecs=")?;
            Some(val.trim_matches('"').trim().to_owned())
        })
        .unwrap_or_default();
    (base_mime, codec)
}

fn extract_player_duration_ms(
    fmt: &serde_json::Value,
    body: &serde_json::Value,
) -> Option<u64> {
    let parse_u64 = |v: &serde_json::Value| {
        v.as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| v.as_u64())
    };
    fmt.get("approxDurationMs")
        .and_then(parse_u64)
        .filter(|&ms| ms > 0)
        .or_else(|| {
            body.pointer("/videoDetails/lengthSeconds")
                .and_then(parse_u64)
                .filter(|&secs| secs > 0)
                .map(|secs| secs.saturating_mul(1_000))
        })
}

fn select_visionos_audio_format(
    body: &serde_json::Value,
    quality: AudioQuality,
) -> Option<(ResolvedAudioStream, Option<u64>)> {
    let formats = body.pointer("/streamingData/adaptiveFormats")?.as_array()?;
    let mut entries: Vec<(StreamCandidate, Option<u64>)> = Vec::new();

    for fmt in formats {
        let Some(raw_mime) = fmt.get("mimeType").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !raw_mime.starts_with("audio/") {
            continue;
        }
        let Some(url) = fmt
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };

        let (mime_type, codec) = parse_mime_and_codec(raw_mime);
        let bitrate_bps = fmt
            .get("bitrate")
            .or_else(|| fmt.get("averageBitrate"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|b| u32::try_from(b).ok())
            .unwrap_or(0);
        let content_length = fmt
            .get("contentLength")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .filter(|&n| n > 0);
        let drm = fmt
            .get("drmFamilies")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        let duration_ms = extract_player_duration_ms(fmt, body);
        let itag = fmt.get("itag").and_then(serde_json::Value::as_u64);

        entries.push((
            StreamCandidate {
                url: url.to_owned(),
                mime_type,
                codec,
                bitrate_bps,
                content_length,
                duration_ms,
                drm,
                sabr: None,
            },
            itag,
        ));
    }

    let candidates: Vec<StreamCandidate> = entries.iter().map(|(c, _)| c.clone()).collect();
    let chosen = select_best_audio_stream(&candidates, quality).ok()?;
    let itag = entries
        .iter()
        .find(|(c, _)| c.url == chosen.url)
        .and_then(|(_, itag)| *itag);

    Some((chosen, itag))
}

async fn resolve_progressive_innertube_stream(
    http: &reqwest::Client,
    video_id: &str,
) -> Option<(ResolvedAudioStream, &'static str)> {
    let clients: [(&'static str, &'static str, serde_json::Value); 3] = [
        (
            "ANDROID",
            "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
            serde_json::json!({
                "videoId": video_id,
                "context": {
                    "client": {
                        "clientName": "ANDROID",
                        "clientVersion": "20.10.38",
                        "osName": "Android",
                        "osVersion": "14",
                        "androidSdkVersion": 30,
                        "hl": "en",
                        "gl": "US"
                    }
                },
                "racyCheckOk": true,
                "contentCheckOk": true
            }),
        ),
        (
            "ANDROID_21",
            "com.google.android.youtube/21.26.364 (Linux; U; Android 15) gzip",
            serde_json::json!({
                "videoId": video_id,
                "context": {
                    "client": {
                        "clientName": "ANDROID",
                        "clientVersion": "21.26.364",
                        "osName": "Android",
                        "osVersion": "15",
                        "androidSdkVersion": 35,
                        "hl": "en",
                        "gl": "US"
                    }
                },
                "racyCheckOk": true,
                "contentCheckOk": true
            }),
        ),
        (
            "IOS",
            "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            serde_json::json!({
                "videoId": video_id,
                "context": {
                    "client": {
                        "clientName": "IOS",
                        "clientVersion": "20.10.4",
                        "hl": "en",
                        "gl": "US"
                    }
                },
                "racyCheckOk": true,
                "contentCheckOk": true
            }),
        ),
    ];

    for (client_name, user_agent, payload) in clients {
        let resp = match http
            .post(INNERTUBE_PLAYER_URL)
            .header(reqwest::header::USER_AGENT, user_agent)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp,
            Ok(resp) => {
                debug!(
                    track_id = video_id,
                    client = client_name,
                    status = %resp.status(),
                    "progressive InnerTube player request returned non-success status"
                );
                continue;
            }
            Err(err) => {
                debug!(
                    track_id = video_id,
                    client = client_name,
                    %err,
                    "progressive InnerTube player request failed"
                );
                continue;
            }
        };

        let body: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(err) => {
                debug!(
                    track_id = video_id,
                    client = client_name,
                    %err,
                    "failed to parse progressive InnerTube player JSON"
                );
                continue;
            }
        };

        if let Some(stream) = extract_progressive_audio_stream(&body) {
            return Some((stream, client_name));
        }
        let playability = body
            .pointer("/playabilityStatus/status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let formats_count = body
            .pointer("/streamingData/formats")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let adaptive_count = body
            .pointer("/streamingData/adaptiveFormats")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        debug!(
            track_id = video_id,
            client = client_name,
            playability,
            formats_count,
            adaptive_count,
            "progressive InnerTube player returned no direct format 18 stream"
        );
    }

    None
}

fn url_has_pot_param(url: &str) -> bool {
    url.split_once('?').is_some_and(|(_, query)| {
        query.split('&').any(|param| param.starts_with("pot="))
    })
}

fn apply_sabr_po_tokens(
    sabr: &mut pear_audio::SabrStreamParams,
    content_po_token: Option<&str>,
    session_po_token: Option<&str>,
) {
    if let Some(content_tok) = content_po_token.map(str::trim).filter(|t| !t.is_empty()) {
        sabr.abr_url = append_pot_to_url(&sabr.abr_url, content_tok);
        sabr.po_token = Some(content_tok.to_owned());
    } else if sabr.po_token.is_none() {
        sabr.po_token = session_po_token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
    }
}

fn append_pot_to_url(url: &str, po_token: &str) -> String {
    let token = po_token.trim();
    if token.is_empty() || url_has_pot_param(url) {
        return url.to_owned();
    }
    if url.contains('?') {
        format!("{url}&pot={token}")
    } else {
        format!("{url}?pot={token}")
    }
}

fn sabr_client_info(client: ClientType) -> (i32, &'static str) {
    match client {
        ClientType::Desktop => (1, "2.20261001.00.00"),
        ClientType::Mobile => (2, "2.20261001.00.00"),
        ClientType::Tv => (7, "7.20261001.00.00"),
        ClientType::Android => (3, "20.10.38"),
        ClientType::Ios => (5, "20.10.4"),
        _ => (1, "2.20261001.00.00"),
    }
}

fn extract_progressive_audio_stream(body: &serde_json::Value) -> Option<ResolvedAudioStream> {
    let formats = body.pointer("/streamingData/formats")?.as_array()?;
    let chosen = formats
        .iter()
        .find(|f| {
            f.get("itag").and_then(serde_json::Value::as_u64) == Some(18)
                && f.get("url").and_then(serde_json::Value::as_str).is_some()
        })
        .or_else(|| {
            formats.iter().find(|f| {
                let has_url = f.get("url").and_then(serde_json::Value::as_str).is_some();
                let is_mp4 = f
                    .get("mimeType")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|m| m.starts_with("video/mp4") || m.starts_with("audio/mp4"));
                has_url && is_mp4
            })
        })?;

    let url = chosen.get("url")?.as_str()?.to_owned();
    let content_length = chosen
        .get("contentLength")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| v.as_u64())
        })
        .filter(|&n| n > 0);
    let bitrate_bps = chosen
        .get("averageBitrate")
        .or_else(|| chosen.get("bitrate"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|b| u32::try_from(b).ok())
        .unwrap_or(128_000);

    let duration_ms = extract_player_duration_ms(chosen, body);
    Some(ResolvedAudioStream {
        url,
        mime_type: "audio/mp4".to_owned(),
        codec: "Aac".to_owned(),
        bitrate_bps,
        content_length,
        duration_ms,
        is_opus: false,
        sabr: None,
    })
}

fn parse_playlist_continuation_page(value: &serde_json::Value) -> PlaylistPage {
    fn visit(node: &serde_json::Value, out: &mut Vec<Track>) {
        match node {
            serde_json::Value::Object(map) => {
                if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                    if let Some(track) =
                        crate::actions::parse_responsive_track(item, LikeStatus::Indifferent)
                    {
                        out.push(track);
                    }
                    return;
                }
                for child in map.values() {
                    visit(child, out);
                }
            }
            serde_json::Value::Array(arr) => {
                for child in arr {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }

    let mut tracks = Vec::new();
    visit(value, &mut tracks);
    PlaylistPage {
        tracks,
        continuation: crate::actions::extract_continuation_token(value),
    }
}

fn parse_search_continuation_page(
    query: String,
    filter: SearchFilter,
    value: &serde_json::Value,
) -> SearchResults {
    fn extract_item_thumbnails(node: &serde_json::Value) -> Vec<Thumbnail> {
        node.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let url = t.get("url").and_then(serde_json::Value::as_str)?;
                        if url.trim().is_empty() {
                            return None;
                        }
                        let width = t
                            .get("width")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|v| u32::try_from(v).ok())
                            .unwrap_or(0);
                        let height = t
                            .get("height")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|v| u32::try_from(v).ok())
                            .unwrap_or(0);
                        Some(Thumbnail {
                            url: url.to_owned(),
                            width,
                            height,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn visit(node: &serde_json::Value, filter: SearchFilter, out: &mut SearchResults) {
        match node {
            serde_json::Value::Object(map) => {
                if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                    let browse_id = item
                        .pointer("/navigationEndpoint/browseEndpoint/browseId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let page_type = item
                        .pointer(
                            "/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
                        )
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    let title = join_runs_text(
                        item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text"),
                    );
                    let subtitle = join_runs_text(
                        item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text"),
                    );
                    let thumbnails = extract_item_thumbnails(item);

                    let is_album = page_type == "MUSIC_PAGE_TYPE_ALBUM"
                        || (filter == SearchFilter::Albums && browse_id.is_some());
                    let is_artist = page_type == "MUSIC_PAGE_TYPE_ARTIST"
                        || (filter == SearchFilter::Artists && browse_id.is_some());
                    let is_playlist = page_type == "MUSIC_PAGE_TYPE_PLAYLIST"
                        || (filter == SearchFilter::Playlists && browse_id.is_some());

                    if is_album {
                        if let (Some(id), Some(title)) = (browse_id, title) {
                            let artists = subtitle
                                .map(|s| vec![ArtistRef::new(None, s)])
                                .unwrap_or_default();
                            out.albums.push(AlbumSummary {
                                id: AlbumId::new(id),
                                title,
                                artists,
                                year: None,
                                album_type: AlbumType::Album,
                                thumbnails,
                            });
                        }
                    } else if is_artist {
                        if let (Some(id), Some(name)) = (browse_id, title) {
                            out.artists.push(ArtistSummary {
                                id: ArtistId::new(id),
                                name,
                                subscribers: subtitle,
                                thumbnails,
                            });
                        }
                    } else if is_playlist {
                        if let (Some(id), Some(title)) = (browse_id, title) {
                            let clean_id = id.strip_prefix("VL").unwrap_or(id);
                            out.playlists.push(PlaylistSummary {
                                id: PlaylistId::new(clean_id),
                                title,
                                author: subtitle.map(|name| ArtistRef::new(None, name)),
                                track_count: None,
                                thumbnails,
                                is_local: false,
                            });
                        }
                    } else if let Some(track) =
                        crate::actions::parse_responsive_track(item, LikeStatus::Indifferent)
                    {
                        out.tracks.push(track);
                    }
                    return;
                }
                for child in map.values() {
                    visit(child, filter, out);
                }
            }
            serde_json::Value::Array(arr) => {
                for child in arr {
                    visit(child, filter, out);
                }
            }
            _ => {}
        }
    }

    let mut results = SearchResults {
        query,
        filter,
        continuation: crate::actions::extract_continuation_token(value),
        ..SearchResults::default()
    };
    visit(value, filter, &mut results);
    results
}

/// Extracts music videos from the "Videos" carousel/shelf on a `WEB_REMIX` artist browse response.
fn parse_artist_videos(value: &serde_json::Value) -> Vec<Track> {
    let sections = parse_home_browse_sections(value);
    let mut videos = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for section in sections {
        let title_lower = section.title.to_ascii_lowercase();
        if !title_lower.contains("video") && !title_lower.contains("відео") {
            continue;
        }
        for item in section.items {
            if let BrowseItem::Track(track) = item
                && seen.insert(track.id.clone())
            {
                videos.push(track);
            }
        }
    }
    videos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_progressive_audio_stream_picks_itag_18_direct_url() {
        let payload = serde_json::json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": {
                "formats": [
                    {
                        "itag": 18,
                        "url": "https://rr5---sn-test.googlevideo.com/videoplayback?itag=18&c=ANDROID_VR",
                        "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                        "bitrate": 524288,
                        "contentLength": "12345678"
                    }
                ]
            }
        });
        let stream = extract_progressive_audio_stream(&payload);
        assert!(stream.is_some());
        if let Some(s) = stream {
            assert_eq!(s.mime_type, "audio/mp4");
            assert_eq!(s.codec, "Aac");
            assert_eq!(s.content_length, Some(12_345_678));
            assert!(!s.is_opus);
            assert!(s.url.contains("itag=18"));
        }
    }

    #[test]
    fn assemble_home_sections_returns_first_error_when_all_sources_fail() {
        let res = assemble_home_sections(
            Err(YtmError::Client("albums failed".to_owned())),
            Err(YtmError::Client("videos failed".to_owned())),
            Err(YtmError::Client("charts failed".to_owned())),
        );
        assert!(matches!(res, Err(YtmError::Client(msg)) if msg == "albums failed"));

        let partial = assemble_home_sections(
            Ok(Vec::new()),
            Err(YtmError::Client("videos failed".to_owned())),
            Err(YtmError::Client("charts failed".to_owned())),
        );
        assert!(partial.is_ok());
    }

    #[test]
    fn resolve_botguard_bin_path_honors_priority_trim_and_file_checks() -> std::io::Result<()> {
        let unique = format!(
            "pear-ytm-bg-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        let exe_dir = root.join("exe");
        let data_dir = root.join("data");
        let custom_dir = root.join("custom");
        std::fs::create_dir_all(&exe_dir)?;
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&custom_dir)?;

        let custom_file = custom_dir.join(BOTGUARD_BIN_NAME);
        let exe_file = exe_dir.join(BOTGUARD_BIN_NAME);
        let data_file = data_dir.join(BOTGUARD_BIN_NAME);
        std::fs::write(&custom_file, b"custom")?;
        std::fs::write(&exe_file, b"exe")?;
        std::fs::write(&data_file, b"data")?;

        // Priority 1: configured path wins (with surrounding whitespace trimmed).
        let padded = format!("  {}  ", custom_file.display());
        assert_eq!(
            resolve_botguard_bin_path(Some(&padded), Some(&exe_dir), Some(&data_file)),
            Some(custom_file.clone())
        );

        // Directories are rejected via is_file(), falling through to exe_dir.
        let custom_dir_str = custom_dir.to_string_lossy().into_owned();
        assert_eq!(
            resolve_botguard_bin_path(Some(&custom_dir_str), Some(&exe_dir), Some(&data_file)),
            Some(exe_file.clone())
        );

        // Missing configured path falls through to exe_dir.
        let missing = root.join("does-not-exist").to_string_lossy().into_owned();
        assert_eq!(
            resolve_botguard_bin_path(Some(&missing), Some(&exe_dir), Some(&data_file)),
            Some(exe_file.clone())
        );

        // Priority 2 -> 3: when exe_dir has no binary, data_bin_path wins.
        std::fs::remove_file(&exe_file)?;
        assert_eq!(
            resolve_botguard_bin_path(None, Some(&exe_dir), Some(&data_file)),
            Some(data_file.clone())
        );

        // Priority 4: when data_bin_path is a directory or missing, returns None.
        assert_eq!(
            resolve_botguard_bin_path(Some("   "), Some(&exe_dir), Some(&data_dir)),
            None
        );
        std::fs::remove_file(&data_file)?;
        assert_eq!(
            resolve_botguard_bin_path(None, Some(&exe_dir), Some(&data_file)),
            None
        );

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn stream_client_order_reflects_botguard_availability() {
        assert_eq!(
            stream_client_order(true),
            &[
                ClientType::Desktop,
                ClientType::Mobile,
                ClientType::Ios,
                ClientType::Android,
                ClientType::Tv,
            ]
        );
        assert_eq!(
            stream_client_order(false),
            &[ClientType::Ios, ClientType::Android, ClientType::Tv]
        );
    }

    #[test]
    fn append_pot_to_url_handles_query_separator_and_existing_pot() {
        assert_eq!(
            append_pot_to_url(
                "https://rr1---sn.googlevideo.com/videoplayback?sabr=1&expire=123",
                "content_tok_abc"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback?sabr=1&expire=123&pot=content_tok_abc"
        );
        assert_eq!(
            append_pot_to_url(
                "https://rr1---sn.googlevideo.com/videoplayback",
                "content_tok_abc"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback?pot=content_tok_abc"
        );
        assert_eq!(
            append_pot_to_url(
                "https://rr1---sn.googlevideo.com/videoplayback?sabr=1&pot=existing_tok",
                "content_tok_abc"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback?sabr=1&pot=existing_tok"
        );
        assert_eq!(
            append_pot_to_url(
                "https://rr1---sn.googlevideo.com/videoplayback?pot=existing_tok&sabr=1",
                "content_tok_abc"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback?pot=existing_tok&sabr=1"
        );
        assert_eq!(
            append_pot_to_url(
                "https://rr1---sn.googlevideo.com/videoplayback?depot=1",
                "content_tok_abc"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback?depot=1&pot=content_tok_abc"
        );
    }

    #[test]
    fn apply_sabr_po_tokens_prefers_content_token_and_falls_back_to_session() {
        let base_params = |po_token: Option<String>| pear_audio::SabrStreamParams {
            abr_url: "https://rr1---sn.googlevideo.com/videoplayback?sabr=1".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let mut with_both = base_params(Some("session_tok_long".to_owned()));
        apply_sabr_po_tokens(&mut with_both, Some("content_tok_short"), Some("session_tok_long"));
        assert_eq!(with_both.po_token.as_deref(), Some("content_tok_short"));
        assert_eq!(
            with_both.abr_url,
            "https://rr1---sn.googlevideo.com/videoplayback?sabr=1&pot=content_tok_short"
        );

        let mut fallback_existing = base_params(Some("session_tok_long".to_owned()));
        apply_sabr_po_tokens(&mut fallback_existing, None, Some("session_tok_long"));
        assert_eq!(fallback_existing.po_token.as_deref(), Some("session_tok_long"));
        assert_eq!(
            fallback_existing.abr_url,
            "https://rr1---sn.googlevideo.com/videoplayback?sabr=1"
        );

        let mut fallback_from_none = base_params(None);
        apply_sabr_po_tokens(&mut fallback_from_none, Some("   "), Some("session_tok_long"));
        assert_eq!(fallback_from_none.po_token.as_deref(), Some("session_tok_long"));
        assert_eq!(
            fallback_from_none.abr_url,
            "https://rr1---sn.googlevideo.com/videoplayback?sabr=1"
        );
    }

    #[test]
    fn extract_visitor_data_from_json_finds_cgt_token() -> Result<(), serde_json::Error> {
        let raw_sw_js = ")]}'\n[[\"noise\", [\"CgtShort\", \"CgtHas Whitespace 1234567890\", {\"nested\": [1, \"CgtfY2JjZGVmZ2hpamtsbW5vcCgB\"]}]]]";
        let cleaned = strip_xssi_prefix(raw_sw_js);
        let parsed: serde_json::Value = serde_json::from_str(cleaned)?;
        assert_eq!(
            extract_visitor_data_from_json(&parsed).as_deref(),
            Some("CgtfY2JjZGVmZ2hpamtsbW5vcCgB")
        );

        let no_token = serde_json::json!(["other", {"key": "CgtTooShort"}]);
        assert_eq!(extract_visitor_data_from_json(&no_token), None);

        // Known sw.js_data pointer /0/2/0/0/13 takes precedence over earlier matching strings.
        let sw_js_structured = serde_json::json!([
            [
                "CgEarlierDecoyToken123456",
                null,
                [[[
                    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
                    "CgsPreferredPointer_12345%3D"
                ]]]
            ]
        ]);
        assert_eq!(
            extract_visitor_data_from_json(&sw_js_structured).as_deref(),
            Some("CgsPreferredPointer_12345%3D")
        );

        // Reject invalid characters and oversized (>256 byte) strings.
        let oversized = format!("Cg{}", "a".repeat(255));
        let invalid_payload = serde_json::json!([
            "CgtInvalid!Chars?1234567890",
            "CgtSlash/NotAllowed1234567",
            oversized
        ]);
        assert_eq!(extract_visitor_data_from_json(&invalid_payload), None);
        Ok(())
    }

    #[test]
    fn select_visionos_audio_format_respects_quality_and_prefers_opus() {
        let payload = serde_json::json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 251,
                        "signatureCipher": "s=encrypted&url=https://ignored.example/no-url",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 256000,
                        "contentLength": "9000000"
                    },
                    {
                        "itag": 137,
                        "url": "https://cdn.example/video-1080p",
                        "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                        "bitrate": 4000000,
                        "contentLength": "50000000"
                    },
                    {
                        "itag": 139,
                        "url": "https://cdn.example/aac-48",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                        "bitrate": 48800,
                        "contentLength": "1000000"
                    },
                    {
                        "itag": 249,
                        "url": "https://cdn.example/opus-50",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 50000,
                        "contentLength": "1100000"
                    },
                    {
                        "itag": 250,
                        "url": "https://cdn.example/opus-70",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 70000,
                        "contentLength": "1500000"
                    },
                    {
                        "itag": 140,
                        "url": "https://cdn.example/aac-128",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 129000,
                        "contentLength": "2800000"
                    },
                    {
                        "itag": 251,
                        "url": "https://cdn.example/opus-160",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 160000,
                        "contentLength": 3600000
                    }
                ]
            }
        });

        let low = select_visionos_audio_format(&payload, AudioQuality::Low);
        assert!(low.is_some());
        if let Some((stream, itag)) = low {
            assert_eq!(itag, Some(250));
            assert_eq!(stream.url, "https://cdn.example/opus-70");
            assert_eq!(stream.mime_type, "audio/webm");
            assert!(stream.is_opus);
            assert!(stream.sabr.is_none());
        }

        let normal = select_visionos_audio_format(&payload, AudioQuality::Normal);
        assert!(normal.is_some());
        if let Some((stream, itag)) = normal {
            assert_eq!(itag, Some(140));
            assert_eq!(stream.url, "https://cdn.example/aac-128");
            assert_eq!(stream.mime_type, "audio/mp4");
            assert_eq!(stream.content_length, Some(2_800_000));
            assert!(stream.sabr.is_none());
        }

        let high = select_visionos_audio_format(&payload, AudioQuality::High);
        assert!(high.is_some());
        if let Some((stream, itag)) = high {
            assert_eq!(itag, Some(251));
            assert_eq!(stream.url, "https://cdn.example/opus-160");
            assert_eq!(stream.mime_type, "audio/webm");
            assert_eq!(stream.content_length, Some(3_600_000));
            assert!(stream.is_opus);
            assert!(stream.sabr.is_none());
        }

        let best = select_visionos_audio_format(&payload, AudioQuality::Best);
        assert!(best.is_some());
        if let Some((stream, itag)) = best {
            assert_eq!(itag, Some(251));
            assert_eq!(stream.url, "https://cdn.example/opus-160");
            assert!(stream.is_opus);
        }

        let tie_payload = serde_json::json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 140,
                        "url": "https://cdn.example/aac-160",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 160000,
                        "contentLength": "3600000"
                    },
                    {
                        "itag": 251,
                        "url": "https://cdn.example/opus-160",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 160000,
                        "contentLength": "3600000"
                    }
                ]
            }
        });
        let tie_high = select_visionos_audio_format(&tie_payload, AudioQuality::High);
        assert!(tie_high.is_some());
        if let Some((stream, itag)) = tie_high {
            assert_eq!(itag, Some(251));
            assert_eq!(stream.url, "https://cdn.example/opus-160");
            assert!(stream.is_opus);
        }
    }

    #[test]
    fn playlist_set_video_ids_parse_and_apply_in_order_for_duplicates() {
        let payload = serde_json::json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "secondaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "musicPlaylistShelfRenderer": {
                                    "contents": [
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": {
                                                    "videoId": "vidA",
                                                    "playlistSetVideoId": "set_1"
                                                }
                                            }
                                        },
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": {
                                                    "videoId": "vidB",
                                                    "playlistSetVideoId": "set_2"
                                                }
                                            }
                                        },
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": {
                                                    "videoId": "vidA",
                                                    "playlistSetVideoId": "set_3"
                                                }
                                            }
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }
        });
        let pairs = parse_playlist_set_video_ids(&payload);
        assert_eq!(
            pairs,
            vec![
                ("vidA".to_owned(), "set_1".to_owned()),
                ("vidB".to_owned(), "set_2".to_owned()),
                ("vidA".to_owned(), "set_3".to_owned()),
            ]
        );
        let mut tracks = vec![
            Track::new(TrackId::new("vidA"), "A1"),
            Track::new(TrackId::new("vidB"), "B"),
            Track::new(TrackId::new("vidA"), "A2"),
        ];
        apply_playlist_set_video_ids(&mut tracks, &pairs);
        assert_eq!(tracks[0].playlist_set_video_id.as_deref(), Some("set_1"));
        assert_eq!(tracks[1].playlist_set_video_id.as_deref(), Some("set_2"));
        assert_eq!(tracks[2].playlist_set_video_id.as_deref(), Some("set_3"));
    }

    #[test]
    fn parse_home_browse_sections_extracts_carousel_and_shelf_items() {
        let payload = serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Listen again" }] },
                                                        "strapline": { "runs": [{ "text": "Your favorites" }] },
                                                        "moreContentButton": {
                                                            "buttonRenderer": {
                                                                "navigationEndpoint": {
                                                                    "browseEndpoint": { "browseId": "FEmusic_listen_again" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                },
                                                "contents": [
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Song One" }] },
                                                            "subtitle": { "runs": [{ "text": "Artist A", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCartistA" } } }] },
                                                            "navigationEndpoint": { "watchEndpoint": { "videoId": "vid1" } },
                                                            "thumbnailRenderer": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/1.jpg", "width": 226, "height": 226 }] } } }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Album One" }] },
                                                            "subtitle": { "runs": [{ "text": "Album" }, { "text": " • " }, { "text": "Artist A", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCartistA" } } }, { "text": " & " }, { "text": "Artist B" }, { "text": " • " }, { "text": "2024" }] },
                                                            "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_alb1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                            "thumbnailOverlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": { "playNavigationEndpoint": { "watchEndpoint": { "videoId": "hover_vid_ignored" } } } } } }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Mix " }, { "text": "One" }] },
                                                            "subtitle": { "runs": [{ "text": "Playlist" }, { "text": " • " }, { "text": "YouTube Music" }] },
                                                            "navigationEndpoint": { "browseEndpoint": { "browseId": "VLRDCLAK5uy_test", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_PLAYLIST" } } } },
                                                            "thumbnailOverlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": { "playNavigationEndpoint": { "watchEndpoint": { "videoId": "hover_pl_ignored" } } } } } }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Artist Two" }] },
                                                            "subtitle": { "runs": [{ "text": "1M subscribers" }] },
                                                            "navigationEndpoint": { "browseEndpoint": { "browseId": "UCartist2", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" } } } }
                                                        }
                                                    }
                                                ]
                                            }
                                        },
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Quick picks" }] },
                                                "contents": [
                                                    {
                                                        "musicResponsiveListItemRenderer": {
                                                            "playlistItemData": { "videoId": "qp1" },
                                                            "flexColumns": [
                                                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Quick Song" }] } } },
                                                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Quick Artist" }] } } }
                                                            ]
                                                        }
                                                    }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let sections = parse_home_browse_sections(&payload);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].title, "Listen again");
        assert_eq!(sections[0].subtitle.as_deref(), Some("Your favorites"));
        assert_eq!(
            sections[0].more_browse_id.as_deref(),
            Some("FEmusic_listen_again")
        );
        assert_eq!(sections[0].items.len(), 4);
        assert!(matches!(&sections[0].items[0], BrowseItem::Track(t) if t.id.as_str() == "vid1"));
        assert!(matches!(
            &sections[0].items[1],
            BrowseItem::Album(a) if a.id.as_str() == "MPREb_alb1" && a.year == Some(2024) && a.artists.len() == 2
        ));
        assert!(matches!(
            &sections[0].items[2],
            BrowseItem::Playlist(p) if p.id.as_str() == "RDCLAK5uy_test" && p.title == "Mix One" && p.author.as_ref().map(|a| a.name.as_str()) == Some("YouTube Music")
        ));
        assert!(matches!(
            &sections[0].items[3],
            BrowseItem::Artist(a) if a.id.as_str() == "UCartist2"
        ));

        assert_eq!(sections[1].title, "Quick picks");
        assert_eq!(sections[1].items.len(), 1);
        assert!(matches!(&sections[1].items[0], BrowseItem::Track(t) if t.id.as_str() == "qp1"));

        // Empty or malformed payloads yield empty Vec cleanly.
        assert!(parse_home_browse_sections(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn parse_playlist_continuation_preserves_set_video_id_and_next_token() {
        let payload = serde_json::json!({
            "continuationContents": {
                "musicPlaylistShelfContinuation": {
                    "contents": [
                        {
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": {
                                    "videoId": "vid_cont_1",
                                    "playlistSetVideoId": "SET_CONT_001"
                                },
                                "flexColumns": [
                                    {
                                        "musicResponsiveListItemFlexColumnRenderer": {
                                            "text": { "runs": [{ "text": "Continuation Song" }] }
                                        }
                                    },
                                    {
                                        "musicResponsiveListItemFlexColumnRenderer": {
                                            "text": { "runs": [{ "text": "Artist Cont" }] }
                                        }
                                    }
                                ]
                            }
                        }
                    ],
                    "continuations": [
                        {
                            "nextContinuationData": {
                                "continuation": "NEXT_PL_TOKEN"
                            }
                        }
                    ]
                }
            }
        });

        let page = parse_playlist_continuation_page(&payload);
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].id.as_str(), "vid_cont_1");
        assert_eq!(
            page.tracks[0].playlist_set_video_id.as_deref(),
            Some("SET_CONT_001")
        );
        assert_eq!(page.continuation.as_deref(), Some("NEXT_PL_TOKEN"));
    }

    #[test]
    fn parse_search_continuation_routes_tracks_albums_artists_and_playlists() {
        let payload = serde_json::json!({
            "continuationContents": {
                "musicShelfContinuation": {
                    "contents": [
                        {
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": { "videoId": "vid_s1" },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Track S1" }] } } },
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist S1" }] } } }
                                ]
                            }
                        },
                        {
                            "musicResponsiveListItemRenderer": {
                                "navigationEndpoint": {
                                    "browseEndpoint": {
                                        "browseId": "MPREb_s1",
                                        "browseEndpointContextSupportedConfigs": {
                                            "browseEndpointContextMusicConfig": {
                                                "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                            }
                                        }
                                    }
                                },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album S1" }] } } },
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album Artist" }] } } }
                                ]
                            }
                        },
                        {
                            "musicResponsiveListItemRenderer": {
                                "navigationEndpoint": {
                                    "browseEndpoint": {
                                        "browseId": "VLPL_s1",
                                        "browseEndpointContextSupportedConfigs": {
                                            "browseEndpointContextMusicConfig": {
                                                "pageType": "MUSIC_PAGE_TYPE_PLAYLIST"
                                            }
                                        }
                                    }
                                },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Playlist S1" }] } } }
                                ]
                            }
                        }
                    ],
                    "continuations": [
                        { "nextContinuationData": { "continuation": "NEXT_SEARCH_TOKEN" } }
                    ]
                }
            }
        });

        let results = parse_search_continuation_page("query".to_owned(), SearchFilter::All, &payload);
        assert_eq!(results.tracks.len(), 1);
        assert_eq!(results.albums.len(), 1);
        assert_eq!(results.albums[0].id.as_str(), "MPREb_s1");
        assert_eq!(results.playlists.len(), 1);
        assert_eq!(results.playlists[0].id.as_str(), "PL_s1");
        assert_eq!(results.continuation.as_deref(), Some("NEXT_SEARCH_TOKEN"));
    }

    #[test]
    fn parse_artist_videos_extracts_tracks_only_from_videos_shelf() {
        let payload = serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Songs" }] },
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "song_1" },
                                                        "flexColumns": [{
                                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                                "text": { "runs": [{ "text": "Top Song" }] }
                                                            }
                                                        }]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Videos" }] }
                                                    }
                                                },
                                                "contents": [{
                                                    "musicTwoRowItemRenderer": {
                                                        "title": { "runs": [{ "text": "Official Music Video" }] },
                                                        "subtitle": { "runs": [{ "text": "Artist Name" }] },
                                                        "navigationEndpoint": {
                                                            "watchEndpoint": { "videoId": "mv_12345678" }
                                                        },
                                                        "thumbnailRenderer": {
                                                            "musicThumbnailRenderer": {
                                                                "thumbnail": {
                                                                    "thumbnails": [{ "url": "https://img/mv.jpg", "width": 320, "height": 180 }]
                                                                }
                                                            }
                                                        }
                                                    }
                                                }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let videos = parse_artist_videos(&payload);
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].id.as_str(), "mv_12345678");
        assert_eq!(videos[0].title, "Official Music Video");
    }

    #[test]
    fn parse_explore_sections_extracts_new_albums_and_trending_shelves() {
        let payload = serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "musicCarouselShelfRenderer": {
                                            "header": {
                                                "musicCarouselShelfBasicHeaderRenderer": {
                                                    "title": { "runs": [{ "text": "New albums & singles" }] }
                                                }
                                            },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "title": { "runs": [{ "text": "Fresh LP" }] },
                                                    "subtitle": { "runs": [{ "text": "Album • Artist" }] },
                                                    "navigationEndpoint": {
                                                        "browseEndpoint": {
                                                            "browseId": "MPREb_explore_1",
                                                            "browseEndpointContextSupportedConfigs": {
                                                                "browseEndpointContextMusicConfig": {
                                                                    "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                                }
                                                            }
                                                        }
                                                    },
                                                    "thumbnailRenderer": {
                                                        "musicThumbnailRenderer": {
                                                            "thumbnail": {
                                                                "thumbnails": [{ "url": "https://img/lp.jpg", "width": 256, "height": 256 }]
                                                            }
                                                        }
                                                    }
                                                }
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let sections = parse_home_browse_sections(&payload);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].title, "New albums & singles");
        assert_eq!(sections[0].items.len(), 1);
    }
}
