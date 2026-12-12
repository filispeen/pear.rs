use pear_core::{
    AlbumId, AlbumRef, ArtistId, ArtistRef, LikeStatus, PlaylistId, PlaylistSummary, Thumbnail,
    Track, TrackId, UserProfile,
};
use reqwest::{Client, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::debug;

use crate::auth::{YTM_ORIGIN, YtmAuthManager};
use crate::error::{YtmError, YtmResult};
use crate::provider::YtmFuture;

const INNERTUBE_BASE_URL: &str = "https://music.youtube.com/youtubei/v1";
const WEB_REMIX_CLIENT_NAME: &str = "WEB_REMIX";
pub(crate) const WEB_REMIX_CLIENT_VERSION: &str = "1.20250310.01.00";

/// Privacy level for a newly created YouTube Music playlist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaylistPrivacy {
    Public,
    Unlisted,
    #[default]
    Private,
}

impl PlaylistPrivacy {
    #[must_use]
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Unlisted => "UNLISTED",
            Self::Private => "PRIVATE",
        }
    }
}

/// Snapshot of synced YouTube Music library and playback history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySnapshot {
    pub liked_tracks: Vec<Track>,
    pub playlists: Vec<PlaylistSummary>,
    pub history: Vec<Track>,
}

/// Contract for authenticated YouTube Music mutations and library sync.
pub trait YtmActions: Send + Sync {
    /// Sets a track rating (`Like` / `Dislike` / `Indifferent`).
    fn set_like_status<'a>(
        &'a self,
        track_id: &'a TrackId,
        status: LikeStatus,
    ) -> YtmFuture<'a, ()>;

    /// Creates a new playlist in the YouTube Music library.
    fn create_playlist<'a>(
        &'a self,
        title: &'a str,
        description: &'a str,
        privacy: PlaylistPrivacy,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, PlaylistId>;

    /// Adds tracks to an existing YouTube Music playlist.
    fn add_tracks_to_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, ()>;

    /// Removes a track from a YouTube Music playlist (requires `playlist_set_video_id`).
    fn remove_track_from_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_id: &'a TrackId,
        set_video_id: &'a str,
    ) -> YtmFuture<'a, ()>;

    /// Deletes a user playlist in YouTube Music.
    fn delete_playlist<'a>(&'a self, playlist_id: &'a PlaylistId) -> YtmFuture<'a, ()>;

    /// Syncs liked tracks (`FEmusic_liked_videos`).
    fn sync_liked_songs(&self) -> YtmFuture<'_, Vec<Track>>;

    /// Syncs library playlists (`FEmusic_liked_playlists`).
    fn sync_library_playlists(&self) -> YtmFuture<'_, Vec<PlaylistSummary>>;

    /// Syncs listening history (`FEmusic_history`).
    fn sync_history(&self) -> YtmFuture<'_, Vec<Track>>;

    /// Full library and listening history sync.
    fn sync_library(&self) -> YtmFuture<'_, LibrarySnapshot>;

    /// Fetches the signed-in YouTube Music account profile via `account/account_menu`.
    fn fetch_account_profile(&self) -> YtmFuture<'_, Option<UserProfile>>;
}

/// Thin client for authenticated InnerTube `WEB_REMIX` mutations over `reqwest` and `YtmAuthManager`.
#[derive(Clone)]
pub struct InnerTubeActionsClient {
    auth: YtmAuthManager,
    http: Client,
    base_url: String,
}

impl InnerTubeActionsClient {
    #[must_use]
    pub fn new(auth: YtmAuthManager, http: Client) -> Self {
        Self {
            auth,
            http,
            base_url: INNERTUBE_BASE_URL.to_owned(),
        }
    }

    /// Overrides the InnerTube API base URL (useful for local tests).
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    async fn post_innertube(&self, endpoint: &str, mut body: Value) -> YtmResult<Value> {
        let auth = self.auth.clone();
        let creds = tokio::task::spawn_blocking(move || auth.load_cookies())
            .await
            .map_err(|err| YtmError::Client(format!("keyring worker task failed: {err}")))??
            .ok_or(YtmError::AuthRequired)?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("context".to_owned(), web_remix_context());
        }

        let url = format!("{}/{endpoint}?prettyPrint=false", self.base_url);
        let auth_header = creds.authorization_header(YTM_ORIGIN);
        debug!(endpoint, "sending authenticated InnerTube request");

        let resp = self
            .http
            .post(&url)
            .header(header::AUTHORIZATION, auth_header)
            .header(header::COOKIE, creds.cookie_header())
            .header(header::ORIGIN, YTM_ORIGIN)
            .header(header::REFERER, format!("{YTM_ORIGIN}/"))
            .header("X-Origin", YTM_ORIGIN)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_CLIENT_VERSION)
            .json(&body)
            .send()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(YtmError::AuthRequired);
        }
        if !status.is_success() {
            return Err(YtmError::Client(format!(
                "InnerTube {endpoint} returned HTTP {status}"
            )));
        }
        resp.json::<Value>()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))
    }
}

impl YtmActions for InnerTubeActionsClient {
    fn set_like_status<'a>(
        &'a self,
        track_id: &'a TrackId,
        status: LikeStatus,
    ) -> YtmFuture<'a, ()> {
        let video_id = track_id.as_str().to_owned();
        let endpoint = match status {
            LikeStatus::Like => "like/like",
            LikeStatus::Dislike => "like/dislike",
            LikeStatus::Indifferent => "like/removelike",
        };
        Box::pin(async move {
            let _ = self
                .post_innertube(endpoint, json!({ "target": { "videoId": video_id } }))
                .await?;
            Ok(())
        })
    }

    fn create_playlist<'a>(
        &'a self,
        title: &'a str,
        description: &'a str,
        privacy: PlaylistPrivacy,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, PlaylistId> {
        let title = title.trim().to_owned();
        let description = description.to_owned();
        let video_ids: Vec<String> = track_ids.iter().map(|t| t.as_str().to_owned()).collect();
        Box::pin(async move {
            if title.is_empty() {
                return Err(YtmError::InvalidQuery(
                    "playlist title cannot be empty".to_owned(),
                ));
            }
            let mut payload = json!({
                "title": title,
                "description": description,
                "privacyStatus": privacy.as_api_str(),
            });
            if !video_ids.is_empty()
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert("videoIds".to_owned(), json!(video_ids));
            }
            let resp = self.post_innertube("playlist/create", payload).await?;
            let playlist_id = resp
                .get("playlistId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    YtmError::Client("playlist/create response does not contain playlistId".to_owned())
                })?;
            Ok(PlaylistId::new(playlist_id))
        })
    }

    fn add_tracks_to_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, ()> {
        let playlist_id = normalize_playlist_id(playlist_id.as_str());
        let actions: Vec<Value> = track_ids
            .iter()
            .map(|id| {
                json!({
                    "action": "ACTION_ADD_VIDEO",
                    "addedVideoId": id.as_str(),
                })
            })
            .collect();
        Box::pin(async move {
            if actions.is_empty() {
                return Ok(());
            }
            let _ = self
                .post_innertube(
                    "browse/edit_playlist",
                    json!({ "playlistId": playlist_id, "actions": actions }),
                )
                .await?;
            Ok(())
        })
    }

    fn remove_track_from_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_id: &'a TrackId,
        set_video_id: &'a str,
    ) -> YtmFuture<'a, ()> {
        let playlist_id = normalize_playlist_id(playlist_id.as_str());
        let video_id = track_id.as_str().to_owned();
        let set_video_id = set_video_id.to_owned();
        Box::pin(async move {
            if set_video_id.trim().is_empty() {
                return Err(YtmError::InvalidQuery(
                    "setVideoId is required to remove a track from a playlist".to_owned(),
                ));
            }
            let _ = self
                .post_innertube(
                    "browse/edit_playlist",
                    json!({
                        "playlistId": playlist_id,
                        "actions": [{
                            "action": "ACTION_REMOVE_VIDEO",
                            "removedVideoId": video_id,
                            "setVideoId": set_video_id,
                        }],
                    }),
                )
                .await?;
            Ok(())
        })
    }

    fn delete_playlist<'a>(&'a self, playlist_id: &'a PlaylistId) -> YtmFuture<'a, ()> {
        let playlist_id = normalize_playlist_id(playlist_id.as_str());
        Box::pin(async move {
            let _ = self
                .post_innertube("playlist/delete", json!({ "playlistId": playlist_id }))
                .await?;
            Ok(())
        })
    }

    fn sync_liked_songs(&self) -> YtmFuture<'_, Vec<Track>> {
        Box::pin(async move {
            let resp = self
                .post_innertube("browse", json!({ "browseId": "FEmusic_liked_videos" }))
                .await?;
            let mut tracks = Vec::new();
            extract_tracks_recursive(&resp, LikeStatus::Like, &mut tracks);
            Ok(tracks)
        })
    }

    fn sync_library_playlists(&self) -> YtmFuture<'_, Vec<PlaylistSummary>> {
        Box::pin(async move {
            let resp = self
                .post_innertube("browse", json!({ "browseId": "FEmusic_liked_playlists" }))
                .await?;
            let mut playlists = Vec::new();
            extract_playlists_recursive(&resp, &mut playlists);
            Ok(playlists)
        })
    }

    fn sync_history(&self) -> YtmFuture<'_, Vec<Track>> {
        Box::pin(async move {
            let resp = self
                .post_innertube("browse", json!({ "browseId": "FEmusic_history" }))
                .await?;
            let mut tracks = Vec::new();
            extract_tracks_recursive(&resp, LikeStatus::Indifferent, &mut tracks);
            Ok(tracks)
        })
    }

    fn sync_library(&self) -> YtmFuture<'_, LibrarySnapshot> {
        Box::pin(async move {
            let liked_tracks = self.sync_liked_songs().await?;
            let playlists = self.sync_library_playlists().await?;
            let history = self.sync_history().await?;
            Ok(LibrarySnapshot {
                liked_tracks,
                playlists,
                history,
            })
        })
    }

    fn fetch_account_profile(&self) -> YtmFuture<'_, Option<UserProfile>> {
        Box::pin(async move {
            let resp = self
                .post_innertube(
                    "account/account_menu",
                    json!({ "deviceTheme": "DEVICE_THEME_SUPPORTED" }),
                )
                .await?;
            Ok(parse_account_profile(&resp))
        })
    }
}

fn web_remix_context() -> Value {
    json!({
        "client": {
            "clientName": WEB_REMIX_CLIENT_NAME,
            "clientVersion": WEB_REMIX_CLIENT_VERSION,
            "hl": "en",
            "gl": "US",
        }
    })
}

fn normalize_playlist_id(raw: &str) -> String {
    raw.strip_prefix("VL").unwrap_or(raw).to_owned()
}

fn extract_tracks_recursive(value: &Value, default_like: LikeStatus, out: &mut Vec<Track>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer")
                && let Some(track) = parse_responsive_track(item, default_like)
            {
                out.push(track);
                return;
            }
            for child in map.values() {
                extract_tracks_recursive(child, default_like, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                extract_tracks_recursive(child, default_like, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_responsive_track(item: &Value, default_like: LikeStatus) -> Option<Track> {
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;

    let columns = item.get("flexColumns").and_then(Value::as_array);
    let title = columns
        .and_then(|c| c.first())
        .and_then(extract_column_text)
        .unwrap_or_else(|| video_id.to_owned());

    let (artists, album, mut duration_ms) = columns
        .and_then(|c| c.get(1))
        .map(parse_metadata_column)
        .unwrap_or_default();

    if duration_ms.is_none() {
        duration_ms = item
            .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs/0/text")
            .and_then(Value::as_str)
            .and_then(parse_duration_ms);
    }

    let set_video_id = item
        .pointer("/playlistItemData/playlistSetVideoId")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let thumbnails = item
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .map(parse_thumbnails)
        .unwrap_or_default();

    Some(Track {
        id: TrackId::new(video_id),
        title,
        artists,
        album,
        duration_ms,
        thumbnails,
        is_explicit: false,
        is_available: true,
        like_status: default_like,
        playlist_set_video_id: set_video_id,
    })
}

fn extract_playlists_recursive(value: &Value, out: &mut Vec<PlaylistSummary>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicTwoRowItemRenderer")
                && let Some(pl) = parse_two_row_playlist(item)
            {
                out.push(pl);
                return;
            }
            for child in map.values() {
                extract_playlists_recursive(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                extract_playlists_recursive(child, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_two_row_playlist(item: &Value) -> Option<PlaylistSummary> {
    let browse_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let title = extract_text_value(item.get("title")?)?;
    let subtitle = extract_text_value(item.get("subtitle").unwrap_or(&Value::Null))
        .map(|raw| {
            raw.strip_prefix("Playlist • ")
                .or_else(|| raw.strip_prefix("Playlist •"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(raw.as_str())
                .to_owned()
        })
        .filter(|s| s != "Playlist")
        .map(|s| ArtistRef::new(None::<ArtistId>, s));
    let thumbnails = item
        .pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
        .map(parse_thumbnails)
        .unwrap_or_default();

    Some(PlaylistSummary {
        id: PlaylistId::new(normalize_playlist_id(browse_id)),
        title,
        author: subtitle,
        track_count: None,
        thumbnails,
        is_local: false,
    })
}

fn parse_metadata_column(column: &Value) -> (Vec<ArtistRef>, Option<AlbumRef>, Option<u64>) {
    let Some(runs) = column
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
    else {
        return (Vec::new(), None, None);
    };

    let mut artists = Vec::new();
    let mut fallback_artists = Vec::new();
    let mut album: Option<AlbumRef> = None;
    let mut fallback_album: Option<AlbumRef> = None;
    let mut duration_ms: Option<u64> = None;
    let mut segment_idx: usize = 0;

    for run in runs {
        let Some(raw_text) = run.get("text").and_then(Value::as_str) else {
            continue;
        };
        if raw_text == " • " || raw_text.trim() == "•" {
            segment_idx += 1;
            continue;
        }
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            continue;
        }

        let browse_id = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str);
        let page_type = run
            .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
            .and_then(Value::as_str);

        match page_type {
            Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                artists.push(ArtistRef::new(browse_id.map(ArtistId::new), trimmed));
            }
            Some("MUSIC_PAGE_TYPE_ALBUM") => {
                if album.is_none() {
                    album = Some(AlbumRef::new(browse_id.map(AlbumId::new), trimmed));
                }
            }
            _ => {
                if duration_ms.is_none()
                    && let Some(ms) = parse_duration_ms(trimmed)
                {
                    duration_ms = Some(ms);
                } else if matches!(trimmed, "," | "&" | "•") {
                    continue;
                } else if segment_idx == 0 {
                    fallback_artists.push(ArtistRef::new(browse_id.map(ArtistId::new), trimmed));
                } else if segment_idx == 1 && album.is_none() && fallback_album.is_none() {
                    fallback_album = Some(AlbumRef::new(browse_id.map(AlbumId::new), trimmed));
                }
            }
        }
    }

    if artists.is_empty() {
        artists = fallback_artists;
    }
    if album.is_none() {
        album = fallback_album;
    }
    (artists, album, duration_ms)
}

fn parse_duration_ms(text: &str) -> Option<u64> {
    let mut parts = text.trim().split(':');
    let first = parts.next()?.parse::<u64>().ok()?;
    let second = parts.next()?.parse::<u64>().ok()?;
    let total_secs = match (parts.next(), parts.next()) {
        (None, _) => {
            if second >= 60 {
                return None;
            }
            first.checked_mul(60)?.checked_add(second)?
        }
        (Some(third_str), None) => {
            let third = third_str.parse::<u64>().ok()?;
            if second >= 60 || third >= 60 {
                return None;
            }
            first
                .checked_mul(3_600)?
                .checked_add(second.checked_mul(60)?)?
                .checked_add(third)?
        }
        (Some(_), Some(_)) => return None,
    };
    total_secs.checked_mul(1_000)
}

fn extract_column_text(column: &Value) -> Option<String> {
    let runs = column
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)?;
    let joined: String = runs
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect();
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_account_profile(value: &Value) -> Option<UserProfile> {
    let header = find_key_recursive(value, "activeAccountHeaderRenderer")?;
    let name = header
        .get("accountName")
        .and_then(extract_text_value)
        .filter(|s| !s.is_empty())?;
    let handle = header
        .get("channelHandle")
        .and_then(extract_text_value)
        .filter(|s| !s.is_empty());
    let email = header
        .get("email")
        .and_then(extract_text_value)
        .filter(|s| !s.is_empty());
    let avatar_url = header
        .pointer("/accountPhoto/thumbnails")
        .map(parse_thumbnails)
        .and_then(|thumbs| {
            thumbs
                .into_iter()
                .max_by_key(|t| t.width.unwrap_or(0))
                .map(|t| t.url)
        });

    Some(UserProfile {
        name,
        handle,
        email,
        avatar_url,
    })
}

fn find_key_recursive<'a>(value: &'a Value, target: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(target) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_key_recursive(child, target) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => {
            for child in items {
                if let Some(found) = find_key_recursive(child, target) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn extract_text_value(value: &Value) -> Option<String> {
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        let trimmed = simple.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let runs = value.get("runs").and_then(Value::as_array)?;
    let joined: String = runs
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect();
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn normalize_thumbnail_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub(crate) fn parse_thumbnails(value: &Value) -> Vec<Thumbnail> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let raw_url = t.get("url").and_then(Value::as_str)?;
                    let url = normalize_thumbnail_url(raw_url)?;
                    let w = t.get("width").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
                    let h = t.get("height").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
                    Some(Thumbnail::new(url, w, h))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use pear_storage::SecretVault;

    use super::*;

    fn read_http_request(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        let mut header_end: Option<usize> = None;
        let mut content_len: usize = 0;
        while let Ok(n) = stream.read(&mut tmp) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none()
                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let end = pos + 4;
                header_end = Some(end);
                let headers = String::from_utf8_lossy(&buf[..end]);
                for line in headers.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && buf.len() >= end + content_len
            {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn test_client() -> YtmResult<Client> {
        Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| YtmError::Client(e.to_string()))
    }

    #[tokio::test]
    async fn mutations_require_saved_cookies() -> YtmResult<()> {
        let http = test_client()?;
        let auth = YtmAuthManager::new(SecretVault::in_memory(), http.clone());
        let actions = InnerTubeActionsClient::new(auth, http);
        let res = actions
            .set_like_status(&TrackId::new("vid123"), LikeStatus::Like)
            .await;
        assert!(matches!(res, Err(YtmError::AuthRequired)));
        Ok(())
    }

    #[tokio::test]
    async fn like_playlist_mutations_and_library_sync_work_against_mock_innertube() -> YtmResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let recorded_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let paths_ref = Arc::clone(&recorded_paths);

        let server = thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let req = read_http_request(&mut stream);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let has_sapisid = req.contains("SAPISIDHASH ");
                if let Ok(mut guard) = paths_ref.lock() {
                    guard.push(format!("{path}|{has_sapisid}"));
                }

                let body = if path.starts_with("/playlist/create") {
                    r#"{"playlistId":"PL_created_42"}"#.to_owned()
                } else if path.starts_with("/browse?") && req.contains("FEmusic_liked_videos") {
                    json!({
                        "contents": {
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": {
                                    "videoId": "liked01",
                                    "playlistSetVideoId": "set_01"
                                },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Liked Song" }] } } },
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist A" }] } } }
                                ]
                            }
                        }
                    })
                    .to_string()
                } else if path.starts_with("/browse?") && req.contains("FEmusic_liked_playlists") {
                    json!({
                        "contents": {
                            "musicTwoRowItemRenderer": {
                                "title": { "runs": [{ "text": "My Mix" }] },
                                "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPL_my_mix" } }
                            }
                        }
                    })
                    .to_string()
                } else if path.starts_with("/browse?") && req.contains("FEmusic_history") {
                    json!({
                        "contents": {
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": { "videoId": "hist01" },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "History Song" }] } } }
                                ]
                            }
                        }
                    })
                    .to_string()
                } else {
                    r#"{"status":"STATUS_SUCCEEDED"}"#.to_owned()
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let http = test_client()?;
        let auth = YtmAuthManager::new(SecretVault::in_memory(), http.clone());
        auth.save_cookie_header("SAPISID=mock_secret; SID=ok")?;
        let actions = InnerTubeActionsClient::new(auth, http).with_base_url(format!("http://{addr}"));

        actions.set_like_status(&TrackId::new("v1"), LikeStatus::Like).await?;
        let pl_id = actions
            .create_playlist("Chill", "Evening", PlaylistPrivacy::Private, &[TrackId::new("v1")])
            .await?;
        assert_eq!(pl_id.as_str(), "PL_created_42");
        actions.add_tracks_to_playlist(&pl_id, &[TrackId::new("v2")]).await?;
        actions.remove_track_from_playlist(&pl_id, &TrackId::new("v2"), "set_v2").await?;
        actions.delete_playlist(&pl_id).await?;

        let lib = actions.sync_library().await?;
        assert_eq!(lib.liked_tracks.len(), 1);
        assert_eq!(lib.liked_tracks[0].id.as_str(), "liked01");
        assert_eq!(lib.liked_tracks[0].playlist_set_video_id.as_deref(), Some("set_01"));
        assert_eq!(lib.playlists.len(), 1);
        assert_eq!(lib.playlists[0].id.as_str(), "PL_my_mix");
        assert_eq!(lib.history.len(), 1);
        assert_eq!(lib.history[0].id.as_str(), "hist01");

        let _ = server.join();
        let paths = recorded_paths.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(paths.len(), 8);
        assert!(paths.iter().all(|p| p.ends_with("|true")));
        Ok(())
    }

    #[test]
    fn parse_responsive_track_extracts_artists_album_and_duration() {
        let item = json!({
            "playlistItemData": {
                "videoId": "track_42",
                "playlistSetVideoId": "set_42"
            },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": "Digital Love" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": {
                            "runs": [
                                {
                                    "text": "Daft Punk",
                                    "navigationEndpoint": {
                                        "browseEndpoint": {
                                            "browseId": "UC_daft",
                                            "browseEndpointContextSupportedConfigs": {
                                                "browseEndpointContextMusicConfig": {
                                                    "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                }
                                            }
                                        }
                                    }
                                },
                                { "text": " & " },
                                {
                                    "text": "DJ Sneak",
                                    "navigationEndpoint": {
                                        "browseEndpoint": {
                                            "browseId": "UC_sneak",
                                            "browseEndpointContextSupportedConfigs": {
                                                "browseEndpointContextMusicConfig": {
                                                    "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                }
                                            }
                                        }
                                    }
                                },
                                { "text": " • " },
                                {
                                    "text": "Discovery",
                                    "navigationEndpoint": {
                                        "browseEndpoint": {
                                            "browseId": "MPREb_disc",
                                            "browseEndpointContextSupportedConfigs": {
                                                "browseEndpointContextMusicConfig": {
                                                    "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                }
                                            }
                                        }
                                    }
                                },
                                { "text": " • " },
                                { "text": "4:58" }
                            ]
                        }
                    }
                }
            ]
        });

        let parsed = parse_responsive_track(&item, LikeStatus::Like);
        assert!(parsed.is_some());
        if let Some(track) = parsed {
            assert_eq!(track.title, "Digital Love");
            assert_eq!(track.artists.len(), 2);
            assert_eq!(track.artists[0].name, "Daft Punk");
            assert_eq!(track.artists[0].id.as_ref().map(ArtistId::as_str), Some("UC_daft"));
            assert_eq!(track.artists[1].name, "DJ Sneak");
            assert_eq!(track.album.as_ref().map(|a| a.title.as_str()), Some("Discovery"));
            assert_eq!(
                track.album.as_ref().and_then(|a| a.id.as_ref()).map(AlbumId::as_str),
                Some("MPREb_disc")
            );
            assert_eq!(track.duration_ms, Some(298_000));
        }

        assert_eq!(parse_duration_ms("1:02:03"), Some(3_723_000));
        assert_eq!(parse_duration_ms("3:75"), None);
    }

    #[test]
    fn parse_account_profile_extracts_name_handle_email_and_avatar() {
        let payload = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "header": {
                                "activeAccountHeaderRenderer": {
                                    "accountName": { "runs": [{ "text": "Ada Lovelace" }] },
                                    "channelHandle": { "runs": [{ "text": "@adalovelace" }] },
                                    "email": { "simpleText": "ada@example.com" },
                                    "accountPhoto": {
                                        "thumbnails": [
                                            { "url": "https://yt.example/s48.jpg", "width": 48, "height": 48 },
                                            { "url": "https://yt.example/s176.jpg", "width": 176, "height": 176 }
                                        ]
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        });

        let profile = parse_account_profile(&payload);
        assert_eq!(
            profile,
            Some(UserProfile {
                name: "Ada Lovelace".to_owned(),
                handle: Some("@adalovelace".to_owned()),
                email: Some("ada@example.com".to_owned()),
                avatar_url: Some("https://yt.example/s176.jpg".to_owned()),
            })
        );
        assert!(parse_account_profile(&json!({ "actions": [] })).is_none());
    }

    #[tokio::test]
    async fn fetch_account_profile_calls_account_menu_with_sapisidhash() -> YtmResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_ref = Arc::clone(&captured);

        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let req = read_http_request(&mut stream);
                if let Ok(mut guard) = captured_ref.lock() {
                    *guard = req;
                }
                let body = json!({
                    "actions": [{
                        "openPopupAction": {
                            "popup": {
                                "multiPageMenuRenderer": {
                                    "header": {
                                        "activeAccountHeaderRenderer": {
                                            "accountName": { "runs": [{ "text": "Pear User" }] },
                                            "channelHandle": { "runs": [{ "text": "@pearuser" }] },
                                            "accountPhoto": {
                                                "thumbnails": [{ "url": "https://yt.example/avatar.png", "width": 88, "height": 88 }]
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let http = test_client()?;
        let auth = YtmAuthManager::new(SecretVault::in_memory(), http.clone());
        auth.save_cookie_header("SAPISID=profile_secret; SID=ok")?;
        let actions = InnerTubeActionsClient::new(auth, http).with_base_url(format!("http://{addr}"));

        let profile = actions.fetch_account_profile().await?;
        let _ = server.join();

        assert_eq!(
            profile,
            Some(UserProfile {
                name: "Pear User".to_owned(),
                handle: Some("@pearuser".to_owned()),
                email: None,
                avatar_url: Some("https://yt.example/avatar.png".to_owned()),
            })
        );
        let req_text = captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(req_text.contains("POST /account/account_menu?prettyPrint=false"));
        assert!(req_text.contains("SAPISIDHASH "));
        assert!(req_text.contains("WEB_REMIX"));
        Ok(())
    }

    #[test]
    fn parse_account_profile_normalizes_protocol_relative_avatar_and_empty_simple_text() {
        let payload = json!({
            "activeAccountHeaderRenderer": {
                "accountName": { "simpleText": "   ", "runs": [{ "text": "Fallback Name" }] },
                "accountPhoto": {
                    "thumbnails": [
                        { "url": "javascript:alert(1)", "width": 999, "height": 999 },
                        { "url": "//yt3.ggpht.com/avatar.jpg", "width": 88, "height": 88 }
                    ]
                }
            }
        });
        let profile = parse_account_profile(&payload);
        assert_eq!(
            profile,
            Some(UserProfile {
                name: "Fallback Name".to_owned(),
                handle: None,
                email: None,
                avatar_url: Some("https://yt3.ggpht.com/avatar.jpg".to_owned()),
            })
        );
    }

    #[tokio::test]
    async fn fetch_account_profile_returns_auth_required_on_http_401() -> YtmResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_http_request(&mut stream);
                let resp = "HTTP/1.1 401 Unauthorized
Content-Length: 0
Connection: close

";
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let http = test_client()?;
        let auth = YtmAuthManager::new(SecretVault::in_memory(), http.clone());
        auth.save_cookie_header("SAPISID=expired; SID=ok")?;
        let actions = InnerTubeActionsClient::new(auth, http).with_base_url(format!("http://{addr}"));
        let res = actions.fetch_account_profile().await;
        let _ = server.join();
        assert!(matches!(res, Err(YtmError::AuthRequired)));
        Ok(())
    }
}
