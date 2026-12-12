use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{Cursor, ErrorKind, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::{Accessor, Tag, TagExt};
use pear_core::{AppEvent, ToastLevel, Track, TrackId};
use pear_ytm::AudioQuality;
use tracing::{debug, warn};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const MAX_FILENAME_COMPONENT_CHARS: usize = 80;
const SABR_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const SABR_READ_CHUNK_BYTES: usize = 32 * 1024;

const DOWNLOADER_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "embed_metadata",
        label: "Embed Tags and Cover Art",
        description: "Write title, artist, album, and cover image metadata to downloaded files.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "quality",
        label: "Download Quality",
        description: "Preferred audio stream quality tier when downloading tracks.",
        kind: SettingKind::Select {
            default: "best",
            options: &["best", "high", "normal", "low"],
        },
    },
    SettingField {
        key: "output_dir",
        label: "Download Folder",
        description: "Optional custom folder path. Leave empty to use the system Music/Downloads folder.",
        kind: SettingKind::Text {
            default: "",
            placeholder: "Default Music/Downloads folder",
            secret: false,
        },
    },
];

/// Sanitizes a track title or artist name into a safe cross-platform filename component.
#[must_use]
pub fn sanitize_filename_component(input: &str) -> String {
    let mut cleaned = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        let forbidden = matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
        ) || ch.is_control();
        if forbidden || ch.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }

    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let truncated: String = trimmed.chars().take(MAX_FILENAME_COMPONENT_CHARS).collect();
    let final_str = truncated.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if final_str.is_empty() {
        "Unknown".to_owned()
    } else {
        final_str.to_owned()
    }
}

/// Picks an audio file extension based on stream MIME type and codec.
#[must_use]
pub fn extension_for_stream(mime_type: &str, codec: &str) -> &'static str {
    let mime = mime_type.to_ascii_lowercase();
    let codec_lc = codec.to_ascii_lowercase();
    if mime.contains("mp4") || codec_lc.contains("mp4a") || codec_lc.contains("aac") {
        "m4a"
    } else if mime.contains("webm") {
        "webm"
    } else if mime.contains("ogg") {
        "ogg"
    } else if codec_lc.contains("opus") {
        "opus"
    } else if mime.contains("mpeg") || codec_lc.contains("mp3") {
        "mp3"
    } else if mime.contains("flac") || codec_lc.contains("flac") {
        "flac"
    } else {
        "m4a"
    }
}

/// Maps the plugin quality setting string to [`AudioQuality`].
#[must_use]
pub fn parse_download_quality(raw: &str) -> AudioQuality {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => AudioQuality::Low,
        "normal" => AudioQuality::Normal,
        "high" => AudioQuality::High,
        _ => AudioQuality::Best,
    }
}

/// Resolves the destination directory for downloaded audio files.
#[must_use]
pub fn resolve_output_dir(custom_dir: &str) -> PathBuf {
    let trimmed = custom_dir.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }

    if let Some(user_dirs) = directories::UserDirs::new()
        && let Some(base) = user_dirs.audio_dir().or_else(|| user_dirs.download_dir())
    {
        return base.join("pear-rs");
    }

    std::env::temp_dir().join("pear-rs-downloads")
}

fn track_filename_stem(track: &Track) -> String {
    let title = sanitize_filename_component(&track.title);
    let artists_raw = track.artists_display();
    if artists_raw.trim().is_empty() {
        title
    } else {
        let artists = sanitize_filename_component(&artists_raw);
        format!("{artists} - {title}")
    }
}

/// Builds a non-colliding output file path inside `dir` for `track` and `extension`.
#[must_use]
pub fn build_unique_output_path(dir: &Path, track: &Track, extension: &str) -> PathBuf {
    let stem = track_filename_stem(track);

    let candidate = dir.join(format!("{stem}.{extension}"));
    if !candidate.exists() {
        return candidate;
    }

    for suffix in 1u32..10_000 {
        let next = dir.join(format!("{stem} ({suffix}).{extension}"));
        if !next.exists() {
            return next;
        }
    }

    dir.join(format!("{stem} ({}).{extension}", track.id.as_str()))
}

fn create_unique_part_file(
    dir: &Path,
    track: &Track,
    extension: &str,
) -> Result<(PathBuf, PathBuf, std::fs::File), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create download directory: {err}"))?;

    let stem = track_filename_stem(track);
    let part_ext = format!("{extension}.part");

    for attempt in 0u32..10_000 {
        let dest_path = if attempt == 0 {
            dir.join(format!("{stem}.{extension}"))
        } else {
            dir.join(format!("{stem} ({attempt}).{extension}"))
        };
        if dest_path.exists() {
            continue;
        }
        let part_path = dest_path.with_extension(&part_ext);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
        {
            Ok(file) => return Ok((dest_path, part_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("failed to create temporary file: {err}")),
        }
    }

    let fallback_dest = dir.join(format!("{stem} ({}).{extension}", track.id.as_str()));
    let fallback_part = fallback_dest.with_extension(&part_ext);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&fallback_part)
        .map_err(|err| format!("failed to create temporary file: {err}"))?;
    Ok((fallback_dest, fallback_part, file))
}

fn embed_lofty_metadata(
    path: &Path,
    track: &Track,
    cover_bytes: Option<&[u8]>,
) -> Result<(), String> {
    let mut tagged_file = Probe::open(path)
        .map_err(|err| format!("failed to open downloaded file: {err}"))?
        .guess_file_type()
        .map_err(|err| format!("failed to detect audio container: {err}"))?
        .read()
        .map_err(|err| format!("failed to parse audio tags: {err}"))?;

    let primary_tag_type = tagged_file.primary_tag_type();
    let tag = match tagged_file.primary_tag_mut() {
        Some(existing) => existing,
        None => {
            tagged_file.insert_tag(Tag::new(primary_tag_type));
            tagged_file
                .primary_tag_mut()
                .ok_or_else(|| "failed to initialize primary metadata tag".to_owned())?
        }
    };

    tag.set_title(track.title.clone());
    let artists = track.artists_display();
    if !artists.is_empty() {
        tag.set_artist(artists);
    }
    if let Some(album) = &track.album
        && !album.title.is_empty()
    {
        tag.set_album(album.title.clone());
    }

    if let Some(bytes) = cover_bytes {
        let mut cursor = Cursor::new(bytes);
        if let Ok(mut picture) = Picture::from_reader(&mut cursor) {
            picture.set_pic_type(PictureType::CoverFront);
            tag.set_picture(0, picture);
        }
    }

    tag.save_to_path(path, WriteOptions::default())
        .map_err(|err| format!("failed to save metadata tags: {err}"))?;

    Ok(())
}

/// Built-in Downloader plugin saving YouTube Music audio streams locally with optional tags.
#[derive(Default)]
pub struct DownloaderPlugin {
    in_flight: Arc<Mutex<HashSet<TrackId>>>,
}

impl DownloaderPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PearPlugin for DownloaderPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "downloader",
            name: "Downloader",
            category: PluginCategory::Utilities,
            description: "Save audio streams locally with metadata and cover art.",
            default_enabled: false,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::TrackContextAction,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        DOWNLOADER_SCHEMA
    }

    fn on_event(&mut self, ctx: &PluginContext, settings: &PluginSettings, event: &AppEvent) {
        let AppEvent::DownloadTrackRequested(track) = event else {
            return;
        };

        let Some(runtime) = ctx.runtime().cloned() else {
            ctx.publish_event(AppEvent::Toast {
                level: ToastLevel::Error,
                message: "Downloader requires an active background runtime.".to_owned(),
            });
            return;
        };

        let Some(provider) = ctx.ytm_provider().cloned() else {
            ctx.publish_event(AppEvent::Toast {
                level: ToastLevel::Error,
                message: "Downloader requires an active YouTube Music provider.".to_owned(),
            });
            return;
        };

        {
            let mut active = self
                .in_flight
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !active.insert(track.id.clone()) {
                ctx.publish_event(AppEvent::Toast {
                    level: ToastLevel::Info,
                    message: format!("Already downloading {}...", track.title),
                });
                return;
            }
        }

        let track = track.clone();
        let quality = parse_download_quality(settings.get_str("quality", "best"));
        let embed_metadata = settings.get_bool("embed_metadata", true);
        let output_dir = resolve_output_dir(settings.get_str("output_dir", ""));
        let http_client = ctx.http_client().clone();
        let cover_cache = ctx.cover_cache().cloned();
        let ctx_clone = ctx.clone();
        let in_flight = Arc::clone(&self.in_flight);

        ctx.publish_event(AppEvent::Toast {
            level: ToastLevel::Info,
            message: format!("Downloading {}...", track.title),
        });

        runtime.spawn(async move {
            let outcome = download_track_async(
                &track,
                quality,
                embed_metadata,
                &output_dir,
                provider,
                http_client,
                cover_cache,
            )
            .await;

            {
                let mut active = in_flight
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                active.remove(&track.id);
            }

            match outcome {
                Ok(dest_path) => {
                    let display_name = dest_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("audio file");
                    ctx_clone.publish_event(AppEvent::Toast {
                        level: ToastLevel::Success,
                        message: format!("Downloaded {display_name}"),
                    });
                }
                Err(err) => {
                    warn!(track_id = %track.id, %err, "track download failed");
                    ctx_clone.publish_event(AppEvent::Toast {
                        level: ToastLevel::Error,
                        message: format!("Download failed for {}: {err}", track.title),
                    });
                }
            }
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DownloadTransport {
    Http { url: String },
    Sabr(Box<pear_audio::SabrStreamParams>),
}

fn select_download_transport(
    stream: &pear_ytm::ResolvedAudioStream,
) -> Result<DownloadTransport, String> {
    if let Some(sabr) = stream.sabr.as_ref() {
        return Ok(DownloadTransport::Sabr(sabr.clone()));
    }
    let url = stream.url.trim();
    if url.is_empty() {
        return Err("resolved audio stream has neither direct URL nor SABR parameters".to_owned());
    }
    Ok(DownloadTransport::Http {
        url: url.to_owned(),
    })
}

struct CancelOnDrop(pear_audio::StreamCancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct PartFileGuard {
    path: Option<PathBuf>,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn write_reader_to_unique_file<R: Read>(
    reader: &mut R,
    dir: &Path,
    track: &Track,
    extension: &str,
    expected_len: Option<u64>,
    cancel: &pear_audio::StreamCancelToken,
) -> Result<PathBuf, String> {
    let (dest_path, part_path, file) = create_unique_part_file(dir, track, extension)?;
    // Bind guard before `file` so on unwind `file` closes before `PartFileGuard` removes `.part` (Windows).
    let mut part_guard = PartFileGuard::new(part_path.clone());
    let mut file = file;
    let mut buf = vec![0u8; SABR_READ_CHUNK_BYTES];
    let mut total_written: u64 = 0;

    loop {
        if cancel.is_cancelled() {
            drop(file);
            return Err("SABR download cancelled".to_owned());
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(err) = file.write_all(&buf[..n]) {
                    drop(file);
                    return Err(format!("failed to write temporary file: {err}"));
                }
                total_written = total_written.saturating_add(n as u64);
            }
            Err(err) => {
                drop(file);
                return Err(format!("failed to read SABR audio stream: {err}"));
            }
        }
    }

    if cancel.is_cancelled() {
        drop(file);
        return Err("SABR download cancelled".to_owned());
    }

    if total_written == 0 {
        drop(file);
        return Err("SABR audio stream produced no audio bytes".to_owned());
    }

    if let Some(expected) = expected_len
        && expected > 0
        && total_written < expected
    {
        drop(file);
        return Err(format!(
            "SABR audio stream truncated ({total_written} of {expected} bytes)"
        ));
    }

    if let Err(err) = file.flush() {
        drop(file);
        return Err(format!("failed to flush temporary file: {err}"));
    }
    drop(file);

    if cancel.is_cancelled() {
        return Err("SABR download cancelled".to_owned());
    }

    if let Err(err) = std::fs::rename(&part_path, &dest_path) {
        return Err(format!("failed to finalize download file: {err}"));
    }
    part_guard.disarm();

    Ok(dest_path)
}

#[allow(clippy::too_many_arguments)]
async fn download_sabr_to_file(
    track: &Track,
    sabr_params: pear_audio::SabrStreamParams,
    content_length: Option<u64>,
    mime_type: String,
    ext: &str,
    output_dir: &Path,
    http_client: reqwest::Client,
    provider: Arc<dyn pear_ytm::YtmProvider>,
    quality: AudioQuality,
) -> Result<PathBuf, String> {
    let cancel = pear_audio::StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
    let cancel_guard = CancelOnDrop(cancel.clone());
    let runtime = tokio::runtime::Handle::current();
    let url_resolver: Arc<dyn pear_audio::StreamUrlResolver> =
        Arc::new(pear_ytm::YtmStreamUrlResolver::new(provider, quality));

    let mut sabr_stream = pear_audio::SabrAudioStream::open_with_cancel(
        track.id.clone(),
        sabr_params,
        content_length,
        Some(mime_type),
        http_client,
        runtime,
        pear_audio::StreamConfig::default(),
        Some(url_resolver),
        cancel.clone(),
    )
    .map_err(|err| format!("failed to open SABR stream: {err}"))?;

    let dir_owned = output_dir.to_path_buf();
    let track_owned = track.clone();
    let ext_owned = ext.to_owned();
    let writer_cancel = cancel.clone();

    let mut writer_handle = tokio::task::spawn_blocking(move || {
        write_reader_to_unique_file(
            &mut sabr_stream,
            &dir_owned,
            &track_owned,
            &ext_owned,
            content_length,
            &writer_cancel,
        )
    });

    match tokio::time::timeout(SABR_DOWNLOAD_TIMEOUT, &mut writer_handle).await {
        Ok(Ok(res)) => {
            drop(cancel_guard);
            res
        }
        Ok(Err(err)) => {
            cancel.cancel();
            Err(format!("SABR download writer task failed: {err}"))
        }
        Err(_) => {
            cancel.cancel();
            let _ = tokio::time::timeout(Duration::from_secs(2), writer_handle).await;
            Err("SABR download timed out".to_owned())
        }
    }
}

async fn download_http_to_file(
    track: &Track,
    url: &str,
    ext: &str,
    output_dir: &Path,
    http_client: &reqwest::Client,
) -> Result<PathBuf, String> {
    let user_agent = pear_audio::effective_stream_user_agent(url, "pear-rs/0.1");

    let mut response = http_client
        .get(url)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|err| format!("network error: {err}"))?
        .error_for_status()
        .map_err(|err| format!("HTTP error: {err}"))?;

    let (chunk_tx, chunk_rx) = flume::bounded::<Option<Vec<u8>>>(8);
    let dir_owned = output_dir.to_path_buf();
    let track_for_writer = track.clone();
    let ext_owned = ext.to_owned();

    let writer_handle = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        let (dest_path, part_path, mut file) =
            create_unique_part_file(&dir_owned, &track_for_writer, &ext_owned)?;
        let mut completed = false;

        while let Ok(item) = chunk_rx.recv() {
            match item {
                Some(bytes) => {
                    if let Err(err) = file.write_all(&bytes) {
                        drop(file);
                        let _ = std::fs::remove_file(&part_path);
                        return Err(format!("failed to write temporary file: {err}"));
                    }
                }
                None => {
                    completed = true;
                    break;
                }
            }
        }

        if !completed {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            return Err("download stream ended before completion".to_owned());
        }

        if let Err(err) = file.flush() {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            return Err(format!("failed to flush temporary file: {err}"));
        }
        drop(file);

        if let Err(err) = std::fs::rename(&part_path, &dest_path) {
            let _ = std::fs::remove_file(&part_path);
            return Err(format!("failed to finalize download file: {err}"));
        }

        Ok(dest_path)
    });

    let mut stream_err: Option<String> = None;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if chunk_tx.send_async(Some(chunk.to_vec())).await.is_err() {
                    break;
                }
            }
            Ok(None) => {
                let _ = chunk_tx.send_async(None).await;
                break;
            }
            Err(err) => {
                stream_err = Some(format!("failed to read stream chunk: {err}"));
                break;
            }
        }
    }
    drop(chunk_tx);

    let writer_res = writer_handle
        .await
        .map_err(|err| format!("download writer task failed: {err}"))?;
    if let Some(err) = stream_err {
        return Err(err);
    }
    writer_res
}

async fn download_track_async(
    track: &Track,
    quality: AudioQuality,
    embed_metadata: bool,
    output_dir: &Path,
    provider: Arc<dyn pear_ytm::YtmProvider>,
    http_client: reqwest::Client,
    cover_cache: Option<pear_storage::CoverCache>,
) -> Result<PathBuf, String> {
    let stream = provider
        .resolve_audio_stream(&track.id, quality)
        .await
        .map_err(|err| format!("failed to resolve stream: {err}"))?;

    let ext = extension_for_stream(&stream.mime_type, &stream.codec);
    let dest_path = match select_download_transport(&stream)? {
        DownloadTransport::Sabr(sabr_params) => {
            download_sabr_to_file(
                track,
                *sabr_params,
                stream.content_length,
                stream.mime_type.clone(),
                ext,
                output_dir,
                http_client.clone(),
                Arc::clone(&provider),
                quality,
            )
            .await?
        }
        DownloadTransport::Http { url } => {
            download_http_to_file(track, &url, ext, output_dir, &http_client).await?
        }
    };

    if embed_metadata {
        let cover_bytes = fetch_cover_bytes(track, &http_client, cover_cache.as_ref()).await;
        let path_for_tags = dest_path.clone();
        let track_for_tags = track.clone();
        let embed_res = tokio::task::spawn_blocking(move || {
            embed_lofty_metadata(&path_for_tags, &track_for_tags, cover_bytes.as_deref())
        })
        .await;
        match embed_res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                debug!(
                    path = %dest_path.display(),
                    %err,
                    "metadata embedding skipped or unsupported for downloaded container"
                );
            }
            Err(err) => {
                debug!(
                    path = %dest_path.display(),
                    %err,
                    "metadata embedding task failed"
                );
            }
        }
    }

    Ok(dest_path)
}

async fn fetch_cover_bytes(
    track: &Track,
    http_client: &reqwest::Client,
    cover_cache: Option<&pear_storage::CoverCache>,
) -> Option<Vec<u8>> {
    let thumb = track.best_thumbnail(512)?;
    if let Some(cache) = cover_cache.cloned() {
        let url = thumb.url.clone();
        let cached = tokio::task::spawn_blocking(move || {
            let path = cache.get_path(&url)?;
            std::fs::read(path).ok()
        })
        .await
        .ok()
        .flatten();
        if cached.is_some() {
            return cached;
        }
    }

    let resp = http_client.get(&thumb.url).send().await.ok()?;
    let ok = resp.error_for_status().ok()?;
    ok.bytes().await.ok().map(|b| b.to_vec())
}

#[cfg(test)]
mod tests {
    use pear_core::ArtistRef;

    use super::*;

    fn sample_track() -> Track {
        let mut track = Track::new(TrackId::new("dl-1"), "Track: One / Two?");
        track.artists = vec![ArtistRef {
            id: None,
            name: "Artist*Name".to_owned(),
        }];
        track
    }

    #[test]
    fn sanitize_filename_component_strips_forbidden_chars_and_handles_empty() {
        assert_eq!(
            sanitize_filename_component("  Track: One / Two?  "),
            "Track One Two"
        );
        assert_eq!(sanitize_filename_component("...   ..."), "Unknown");
        assert_eq!(sanitize_filename_component("A<b>c|d*e"), "A b c d e");
    }

    #[test]
    fn extension_and_quality_mapping_cover_supported_formats() {
        assert_eq!(extension_for_stream("audio/mp4", "mp4a.40.2"), "m4a");
        assert_eq!(extension_for_stream("audio/webm", "opus"), "webm");
        assert_eq!(extension_for_stream("audio/ogg", "vorbis"), "ogg");
        assert_eq!(extension_for_stream("audio/flac", "flac"), "flac");

        assert_eq!(parse_download_quality("low"), AudioQuality::Low);
        assert_eq!(parse_download_quality("normal"), AudioQuality::Normal);
        assert_eq!(parse_download_quality("high"), AudioQuality::High);
        assert_eq!(parse_download_quality("best"), AudioQuality::Best);
    }

    #[test]
    fn build_unique_output_path_deduplicates_existing_files() {
        let dir = std::env::temp_dir().join(format!(
            "pear-rs-dl-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let track = sample_track();

        let first = build_unique_output_path(&dir, &track, "m4a");
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("Artist Name - Track One Two.m4a")
        );

        let _ = std::fs::write(&first, b"test");
        let second = build_unique_output_path(&dir, &track, "m4a");
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("Artist Name - Track One Two (1).m4a")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_unique_part_file_avoids_colliding_part_and_dest_files() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!(
            "pear-rs-dl-part-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let track = sample_track();

        let (dest1, part1, file1) = create_unique_part_file(&dir, &track, "m4a")?;
        let (dest2, part2, file2) = create_unique_part_file(&dir, &track, "m4a")?;
        assert_ne!(dest1, dest2);
        assert_ne!(part1, part2);
        assert!(part1.exists());
        assert!(part2.exists());

        drop(file1);
        drop(file2);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn select_download_transport_prefers_sabr_over_http_and_rejects_empty() -> Result<(), String> {
        let sabr_params = pear_audio::SabrStreamParams {
            abr_url: "https://example.invalid/sabr".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token: None,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.0".to_owned(),
        };
        let sabr_stream = pear_ytm::ResolvedAudioStream {
            url: String::new(),
            mime_type: "audio/webm".to_owned(),
            codec: "opus".to_owned(),
            bitrate_bps: 160_000,
            content_length: Some(1024),
            duration_ms: Some(10_000),
            is_opus: true,
            sabr: Some(Box::new(sabr_params.clone())),
        };
        assert_eq!(
            select_download_transport(&sabr_stream)?,
            DownloadTransport::Sabr(Box::new(sabr_params))
        );

        let http_stream = pear_ytm::ResolvedAudioStream {
            url: "https://example.invalid/audio.m4a".to_owned(),
            mime_type: "audio/mp4".to_owned(),
            codec: "mp4a.40.2".to_owned(),
            bitrate_bps: 128_000,
            content_length: Some(2048),
            duration_ms: Some(10_000),
            is_opus: false,
            sabr: None,
        };
        assert_eq!(
            select_download_transport(&http_stream)?,
            DownloadTransport::Http {
                url: "https://example.invalid/audio.m4a".to_owned(),
            }
        );

        let empty_stream = pear_ytm::ResolvedAudioStream {
            url: "   ".to_owned(),
            ..http_stream
        };
        assert!(select_download_transport(&empty_stream).is_err());
        Ok(())
    }

    struct FailingReader {
        emitted: bool,
    }

    impl std::io::Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.emitted {
                self.emitted = true;
                let data = b"partial-audio-data";
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                Ok(n)
            } else {
                Err(std::io::Error::other("simulated SABR read failure"))
            }
        }
    }

    #[test]
    fn write_reader_to_unique_file_removes_part_file_on_error_and_finalizes_on_ok()
    -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!(
            "pear-rs-dl-sabr-writer-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let track = sample_track();

        let cancel = pear_audio::StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));

        let mut failing = FailingReader { emitted: false };
        let err = write_reader_to_unique_file(&mut failing, &dir, &track, "webm", None, &cancel);
        assert!(err.is_err());
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        assert!(
            remaining.is_empty(),
            "partial temp file must be removed on read error"
        );

        // Empty stream must fail and clean up .part file.
        let mut empty_reader = Cursor::new(Vec::<u8>::new());
        assert!(
            write_reader_to_unique_file(&mut empty_reader, &dir, &track, "webm", None, &cancel)
                .is_err()
        );
        let remaining_after_empty: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        assert!(remaining_after_empty.is_empty());

        // Truncated stream (shorter than expected_len) must fail and clean up .part file.
        let mut truncated_reader = Cursor::new(b"short".to_vec());
        assert!(
            write_reader_to_unique_file(
                &mut truncated_reader,
                &dir,
                &track,
                "webm",
                Some(1024),
                &cancel,
            )
            .is_err()
        );
        let remaining_after_trunc: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        assert!(remaining_after_trunc.is_empty());

        // Cancelled token must abort before finalizing and clean up .part file.
        let cancelled = pear_audio::StreamCancelToken::new(2, Arc::new(AtomicBool::new(false)));
        cancelled.cancel();
        let mut cancel_reader = Cursor::new(b"complete-sabr-payload".to_vec());
        assert!(
            write_reader_to_unique_file(
                &mut cancel_reader,
                &dir,
                &track,
                "webm",
                None,
                &cancelled,
            )
            .is_err()
        );
        let remaining_after_cancel: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        assert!(remaining_after_cancel.is_empty());

        let payload = b"complete-sabr-payload";
        let mut ok_reader = Cursor::new(payload.to_vec());
        let dest = write_reader_to_unique_file(
            &mut ok_reader,
            &dir,
            &track,
            "webm",
            Some(payload.len() as u64),
            &cancel,
        )?;
        assert!(dest.exists());
        assert_eq!(dest.extension().and_then(|e| e.to_str()), Some("webm"));
        let content = std::fs::read(&dest).map_err(|e| e.to_string())?;
        assert_eq!(content, payload);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
