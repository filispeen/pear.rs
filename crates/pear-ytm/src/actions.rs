use pear_core::{
    ArtistId, ArtistRef, LikeStatus, PlaylistId, PlaylistSummary, Thumbnail, Track, TrackId,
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
const WEB_REMIX_CLIENT_VERSION: &str = "1.20250310.01.00";

/// Рівень приватності створюваного плейлиста YouTube Music.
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

/// Знімок синхронізованої бібліотеки та історії YouTube Music.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySnapshot {
    pub liked_tracks: Vec<Track>,
    pub playlists: Vec<PlaylistSummary>,
    pub history: Vec<Track>,
}

/// Контракт авторизованих мутацій і синхронізації бібліотеки YouTube Music.
pub trait YtmActions: Send + Sync {
    /// Встановлює оцінку треку (`Like` / `Dislike` / `Indifferent`).
    fn set_like_status<'a>(
        &'a self,
        track_id: &'a TrackId,
        status: LikeStatus,
    ) -> YtmFuture<'a, ()>;

    /// Створює новий плейлист у бібліотеці YouTube Music.
    fn create_playlist<'a>(
        &'a self,
        title: &'a str,
        description: &'a str,
        privacy: PlaylistPrivacy,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, PlaylistId>;

    /// Додає треки до існуючого плейлиста YouTube Music.
    fn add_tracks_to_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_ids: &'a [TrackId],
    ) -> YtmFuture<'a, ()>;

    /// Видаляє трек із плейлиста YouTube Music (вимагає `playlist_set_video_id`).
    fn remove_track_from_playlist<'a>(
        &'a self,
        playlist_id: &'a PlaylistId,
        track_id: &'a TrackId,
        set_video_id: &'a str,
    ) -> YtmFuture<'a, ()>;

    /// Видаляє плейлист користувача в YouTube Music.
    fn delete_playlist<'a>(&'a self, playlist_id: &'a PlaylistId) -> YtmFuture<'a, ()>;

    /// Синхронізує вподобані треки (`FEmusic_liked_videos`).
    fn sync_liked_songs(&self) -> YtmFuture<'_, Vec<Track>>;

    /// Синхронізує плейлисти бібліотеки (`FEmusic_liked_playlists`).
    fn sync_library_playlists(&self) -> YtmFuture<'_, Vec<PlaylistSummary>>;

    /// Синхронізує історію прослуховувань (`FEmusic_history`).
    fn sync_history(&self) -> YtmFuture<'_, Vec<Track>>;

    /// Повна синхронізація бібліотеки та історії.
    fn sync_library(&self) -> YtmFuture<'_, LibrarySnapshot>;
}

/// Тонкий клієнт авторизованих InnerTube `WEB_REMIX` мутацій поверх `reqwest` + `YtmAuthManager`.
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

    /// Перевизначає базовий URL InnerTube API (корисно для локальних тестів).
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    async fn post_innertube(&self, endpoint: &str, mut body: Value) -> YtmResult<Value> {
        let creds = self.auth.load_cookies()?.ok_or(YtmError::AuthRequired)?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("context".to_owned(), web_remix_context());
        }

        let url = format!("{}/{endpoint}?prettyPrint=false", self.base_url);
        let auth_header = creds.authorization_header(YTM_ORIGIN);
        debug!(endpoint, "надсилаю авторизований запит InnerTube");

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
                "InnerTube {endpoint} повернув HTTP {status}"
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
                    "назва плейлиста не може бути порожньою".to_owned(),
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
                    YtmError::Client("відповідь playlist/create не містить playlistId".to_owned())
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
                    "для видалення треку з плейлиста потрібен setVideoId".to_owned(),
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

fn parse_responsive_track(item: &Value, default_like: LikeStatus) -> Option<Track> {
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .and_then(Value::as_str)?;

    let columns = item.get("flexColumns").and_then(Value::as_array);
    let title = columns
        .and_then(|c| c.first())
        .and_then(extract_column_text)
        .unwrap_or_else(|| video_id.to_owned());

    let artist_name = columns
        .and_then(|c| c.get(1))
        .and_then(extract_column_text);
    let artists = artist_name
        .map(|name| vec![ArtistRef::new(None, name)])
        .unwrap_or_default();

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
        album: None,
        duration_ms: None,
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

fn parse_two_row_playlist(item: &Value) -> Option<PlaylistSummary> {
    let browse_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)?;
    let title = item
        .pointer("/title/runs/0/text")
        .and_then(Value::as_str)?;
    let subtitle = item
        .pointer("/subtitle/runs/0/text")
        .and_then(Value::as_str)
        .map(|s| ArtistRef::new(None::<ArtistId>, s));
    let thumbnails = item
        .pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
        .map(parse_thumbnails)
        .unwrap_or_default();

    Some(PlaylistSummary {
        id: PlaylistId::new(normalize_playlist_id(browse_id)),
        title: title.to_owned(),
        author: subtitle,
        track_count: None,
        thumbnails,
        is_local: false,
    })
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

fn parse_thumbnails(value: &Value) -> Vec<Thumbnail> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let url = t.get("url").and_then(Value::as_str)?;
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
}
