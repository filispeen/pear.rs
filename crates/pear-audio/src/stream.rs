use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use pear_core::{BufferedRange, TrackId};
use reqwest::{Client, StatusCode, header};
use symphonia::core::io::MediaSource;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::sync::futures::Notified;
use tracing::{debug, trace, warn};

use crate::error::{AudioError, AudioResult};
use crate::sabr::{SabrSharedState, SabrStreamParams};

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

/// Selects the matching YouTube client `User-Agent` for a resolved stream URL.
#[must_use]
pub fn effective_stream_user_agent<'a>(url: &str, default_ua: &'a str) -> &'a str {
    if url.contains("c=ANDROID_VR") {
        "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
    } else if url.contains("c=VISIONOS") {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
    } else if url.contains("c=IOS") {
        "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
    } else if url.contains("c=ANDROID") {
        "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip"
    } else {
        default_ua
    }
}

fn base_mime(mime: Option<&str>) -> Option<&str> {
    mime.and_then(|s| s.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Minimum allowed cache chunk size (4 KiB).
const MIN_CHUNK_SIZE: usize = 4 * 1024;

/// Cooperative cancellation token for in-flight HTTP Range stream operations.
#[derive(Debug, Clone)]
pub struct StreamCancelToken {
    id: u64,
    cancelled: Arc<AtomicBool>,
    engine_shutdown: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl StreamCancelToken {
    /// Creates a new cancellation token bound to the shared engine shutdown flag.
    #[must_use]
    pub fn new(id: u64, engine_shutdown: Arc<AtomicBool>) -> Self {
        Self {
            id,
            cancelled: Arc::new(AtomicBool::new(false)),
            engine_shutdown,
            notify: Arc::new(Notify::new()),
        }
    }

    /// Returns the unique token identifier within the owning engine.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Marks this token as cancelled and wakes all awaiting stream futures.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Returns `true` if either this token was cancelled or the engine is shutting down.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.engine_shutdown.load(Ordering::Acquire)
    }

    /// Returns a future that resolves when [`Self::cancel`] is called.
    pub fn notified(&self) -> Notified<'_> {
        self.notify.notified()
    }
}

/// Configuration for HTTP Range streaming and the adaptive chunk cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamConfig {
    /// Base size of a single chunk in bytes (default 256 KiB).
    pub chunk_size: usize,
    /// Initial number of chunks per HTTP Range request (after start or seek).
    pub min_fetch_chunks: usize,
    /// Maximum number of chunks per sequential Range request.
    pub max_fetch_chunks: usize,
    /// Upper RAM limit for the chunk cache (LRU eviction).
    pub max_cached_bytes: usize,
    /// Maximum number of URL refresh attempts on HTTP 403/410.
    pub max_url_refreshes: u8,
    /// Timeout for a single HTTP Range request.
    pub request_timeout: Duration,
    /// User-Agent header for HTTP requests.
    pub user_agent: String,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            chunk_size: 256 * 1024,
            min_fetch_chunks: 1,
            max_fetch_chunks: 4,
            max_cached_bytes: 16 * 1024 * 1024,
            max_url_refreshes: 2,
            request_timeout: Duration::from_secs(15),
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_owned(),
        }
    }
}

impl StreamConfig {
    #[must_use]
    fn sanitized(&self) -> Self {
        let chunk_size = self.chunk_size.max(MIN_CHUNK_SIZE);
        let min_fetch_chunks = self.min_fetch_chunks.max(1);
        let max_fetch_chunks = self.max_fetch_chunks.max(min_fetch_chunks);
        let max_cached_bytes = self.max_cached_bytes.max(chunk_size);
        Self {
            chunk_size,
            min_fetch_chunks,
            max_fetch_chunks,
            max_cached_bytes,
            max_url_refreshes: self.max_url_refreshes,
            request_timeout: self.request_timeout,
            user_agent: self.user_agent.clone(),
        }
    }
}

/// Resolved audio stream URL along with known container metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStreamUrl {
    pub url: String,
    pub content_length: Option<u64>,
    pub mime_type: Option<String>,
    pub sabr: Option<Box<SabrStreamParams>>,
}

impl ResolvedStreamUrl {
    /// Creates a stream descriptor from a URL only.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            content_length: None,
            mime_type: None,
            sabr: None,
        }
    }

    /// Creates a stream descriptor backed by native SABR/UMP parameters.
    #[must_use]
    pub fn new_sabr(
        sabr: SabrStreamParams,
        content_length: Option<u64>,
        mime_type: Option<String>,
    ) -> Self {
        Self {
            url: sabr.abr_url.clone(),
            content_length,
            mime_type,
            sabr: Some(Box::new(sabr)),
        }
    }
}

/// Asynchronous result from resolving a fresh audio stream URL.
pub type ResolveUrlFuture<'a> =
    Pin<Box<dyn Future<Output = AudioResult<ResolvedStreamUrl>> + Send + 'a>>;

/// Trait for transparently refreshing expired YouTube stream URLs (HTTP 403/410).
pub trait StreamUrlResolver: Send + Sync {
    /// Returns a fresh audio stream URL for the given `track_id`.
    fn resolve_stream_url<'a>(&'a self, track_id: &'a TrackId) -> ResolveUrlFuture<'a>;
}

#[derive(Debug, Clone)]
struct CachedChunk {
    data: Bytes,
    last_access: u64,
}

#[derive(Debug)]
struct CacheState {
    chunks: BTreeMap<u64, CachedChunk>,
    cached_bytes: usize,
    access_seq: u64,
    total_len: Option<u64>,
    mime_type: Option<String>,
    url: String,
    last_expired_status: Option<u16>,
}

impl CacheState {
    fn new(initial: ResolvedStreamUrl) -> Self {
        Self {
            chunks: BTreeMap::new(),
            cached_bytes: 0,
            access_seq: 0,
            total_len: initial.content_length,
            mime_type: initial.mime_type,
            url: initial.url,
            last_expired_status: None,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.saturating_add(1);
        self.access_seq
    }

    fn get_chunk(&mut self, chunk_idx: u64) -> Option<Bytes> {
        let seq = self.next_seq();
        let entry = self.chunks.get_mut(&chunk_idx)?;
        entry.last_access = seq;
        Some(entry.data.clone())
    }

    fn insert_chunk(&mut self, chunk_idx: u64, data: Bytes, pinned_idx: u64, max_bytes: usize) {
        if data.is_empty() {
            return;
        }
        let seq = self.next_seq();
        let new_len = data.len();
        if let Some(prev) = self.chunks.insert(chunk_idx, CachedChunk { data, last_access: seq }) {
            self.cached_bytes = self.cached_bytes.saturating_sub(prev.data.len());
        }
        self.cached_bytes = self.cached_bytes.saturating_add(new_len);
        self.evict_lru(pinned_idx, max_bytes);
    }

    fn evict_lru(&mut self, pinned_idx: u64, max_bytes: usize) {
        while self.cached_bytes > max_bytes && self.chunks.len() > 1 {
            let victim = self
                .chunks
                .iter()
                .filter(|&(&idx, _)| idx != pinned_idx)
                .min_by_key(|(_, chunk)| chunk.last_access)
                .map(|(&idx, _)| idx);
            let Some(victim_idx) = victim else {
                break;
            };
            if let Some(removed) = self.chunks.remove(&victim_idx) {
                self.cached_bytes = self.cached_bytes.saturating_sub(removed.data.len());
            }
        }
    }
}

#[derive(Debug)]
struct StreamSharedState {
    chunk_size: usize,
    inner: Mutex<CacheState>,
}

impl StreamSharedState {
    fn lock(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn total_len(&self) -> Option<u64> {
        self.lock().total_len
    }

    fn buffered_byte_ranges(&self) -> Vec<(u64, u64)> {
        let guard = self.lock();
        let chunk_size = self.chunk_size as u64;
        let raw: Vec<(u64, u64)> = guard
            .chunks
            .iter()
            .map(|(&idx, chunk)| {
                let start = idx.saturating_mul(chunk_size);
                let end = start.saturating_add(chunk.data.len() as u64);
                (start, end)
            })
            .collect();
        merge_byte_ranges(&raw)
    }
}

/// Thread-safe observer of `HttpRangeStream` buffering state.
///
/// Can be cloned and held in `AudioEngine` even after moving
/// the stream itself into `SymphoniaDecoder`.
#[derive(Debug, Clone)]
enum BufferHandleInner {
    Http(Arc<StreamSharedState>),
    Sabr(Arc<SabrSharedState>),
}

#[derive(Debug, Clone)]
pub struct StreamBufferHandle {
    inner: BufferHandleInner,
}

impl StreamBufferHandle {
    pub(crate) fn from_sabr(shared: Arc<SabrSharedState>) -> Self {
        Self {
            inner: BufferHandleInner::Sabr(shared),
        }
    }

    /// Total audio stream size in bytes if reported by the server.
    #[must_use]
    pub fn total_len(&self) -> Option<u64> {
        match &self.inner {
            BufferHandleInner::Http(shared) => shared.total_len(),
            BufferHandleInner::Sabr(shared) => shared.total_len(),
        }
    }

    /// Current amount of cached data in bytes.
    #[must_use]
    pub fn cached_bytes(&self) -> usize {
        match &self.inner {
            BufferHandleInner::Http(shared) => shared.lock().cached_bytes,
            BufferHandleInner::Sabr(shared) => shared.cached_bytes(),
        }
    }

    /// Detected stream MIME type (from initial metadata or `Content-Type`).
    #[must_use]
    pub fn mime_type(&self) -> Option<String> {
        match &self.inner {
            BufferHandleInner::Http(shared) => shared.lock().mime_type.clone(),
            BufferHandleInner::Sabr(shared) => shared.mime_type(),
        }
    }

    /// Merged cached byte ranges `[start, end)`.
    #[must_use]
    pub fn buffered_byte_ranges(&self) -> Vec<(u64, u64)> {
        match &self.inner {
            BufferHandleInner::Http(shared) => shared.buffered_byte_ranges(),
            BufferHandleInner::Sabr(shared) => shared.buffered_byte_ranges(),
        }
    }

    /// Projects cached byte ranges into `BufferedRange` (milliseconds).
    #[must_use]
    pub fn buffered_ranges(&self, duration_ms: u64) -> Vec<BufferedRange> {
        let Some(total_len) = self.total_len() else {
            return Vec::new();
        };
        let ranges = self.buffered_byte_ranges();
        byte_ranges_to_ms(&ranges, total_len, duration_ms)
    }

    /// Last HTTP status of an expired URL (403/410) if refresh failed.
    #[must_use]
    pub fn last_expired_status(&self) -> Option<u16> {
        match &self.inner {
            BufferHandleInner::Http(shared) => shared.lock().last_expired_status,
            BufferHandleInner::Sabr(shared) => shared.last_expired_status(),
        }
    }
}

/// HTTP Range stream with an adaptive chunk cache and automatic expired-URL refresh.
///
/// Implements [`MediaSource`] for Symphonia. `Read` operations perform network
/// requests through the supplied [`Handle`] and must run on a dedicated
/// decoding OS thread (not on the GPUI UI thread or a Tokio worker thread).
pub struct HttpRangeStream {
    track_id: TrackId,
    client: Client,
    runtime: Handle,
    config: StreamConfig,
    resolver: Option<Arc<dyn StreamUrlResolver>>,
    cancel: StreamCancelToken,
    shared: Arc<StreamSharedState>,
    position: u64,
    adaptive_fetch_chunks: usize,
    last_fetched_end_chunk: Option<u64>,
}

impl HttpRangeStream {
    /// Opens an HTTP Range stream and prefetches the first chunk
    /// to determine length and container headers immediately.
    pub fn open(
        track_id: TrackId,
        initial: ResolvedStreamUrl,
        client: Client,
        runtime: Handle,
        config: StreamConfig,
        resolver: Option<Arc<dyn StreamUrlResolver>>,
    ) -> AudioResult<Self> {
        let cancel = StreamCancelToken::new(0, Arc::new(AtomicBool::new(false)));
        Self::open_with_cancel(track_id, initial, client, runtime, config, resolver, cancel)
    }

    /// Opens an HTTP Range stream with cooperative cancellation support.
    pub fn open_with_cancel(
        track_id: TrackId,
        initial: ResolvedStreamUrl,
        client: Client,
        runtime: Handle,
        config: StreamConfig,
        resolver: Option<Arc<dyn StreamUrlResolver>>,
        cancel: StreamCancelToken,
    ) -> AudioResult<Self> {
        if cancel.is_cancelled() {
            return Err(AudioError::Cancelled);
        }
        let config = config.sanitized();
        let is_known_empty = initial.content_length == Some(0);
        let shared = Arc::new(StreamSharedState {
            chunk_size: config.chunk_size,
            inner: Mutex::new(CacheState::new(initial)),
        });
        let mut stream = Self {
            track_id,
            client,
            runtime,
            config,
            resolver,
            cancel,
            shared,
            position: 0,
            adaptive_fetch_chunks: 1,
            last_fetched_end_chunk: None,
        };
        stream.adaptive_fetch_chunks = stream.config.min_fetch_chunks;
        if !is_known_empty {
            stream.fetch_chunks_blocking(0, stream.config.min_fetch_chunks)?;
        }
        Ok(stream)
    }

    /// Returns a thread-safe buffering state observer.
    #[must_use]
    pub fn buffer_handle(&self) -> StreamBufferHandle {
        StreamBufferHandle {
            inner: BufferHandleInner::Http(Arc::clone(&self.shared)),
        }
    }

    /// Returns the active stream URL (may change after automatic refresh).
    #[must_use]
    pub fn current_url(&self) -> String {
        self.shared.lock().url.clone()
    }

    /// Projects cached ranges into `BufferedRange` (milliseconds).
    #[must_use]
    pub fn buffered_ranges(&self, duration_ms: u64) -> Vec<BufferedRange> {
        self.buffer_handle().buffered_ranges(duration_ms)
    }

    fn fetch_chunks_blocking(&mut self, start_chunk: u64, count: usize) -> AudioResult<()> {
        let handle = self.runtime.clone();
        handle.block_on(self.fetch_chunks_async(start_chunk, count))
    }

    async fn fetch_chunks_async(&mut self, start_chunk: u64, count: usize) -> AudioResult<()> {
        let chunk_size = self.config.chunk_size as u64;
        let start_byte = start_chunk.saturating_mul(chunk_size);
        let requested_bytes = (count.max(1) as u64).saturating_mul(chunk_size);
        let mut end_byte = start_byte.saturating_add(requested_bytes).saturating_sub(1);

        if let Some(total) = self.shared.total_len() {
            if start_byte >= total {
                return Ok(());
            }
            end_byte = end_byte.min(total.saturating_sub(1));
        }

        const MAX_NETWORK_RETRIES: u8 = 2;
        let mut refreshes_used: u8 = 0;
        let mut network_retries: u8 = 0;
        loop {
            let url = self.shared.lock().url.clone();
            let fetch_result = {
                let notified = self.cancel.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.cancel.is_cancelled() {
                    return Err(AudioError::Cancelled);
                }
                tokio::select! {
                    biased;
                    () = notified => return Err(AudioError::Cancelled),
                    res = self.fetch_range_once(&url, start_chunk, start_byte, end_byte) => res,
                }
            };

            match fetch_result {
                Ok(fetched_chunks) => {
                    if fetched_chunks > 0 {
                        self.last_fetched_end_chunk =
                            Some(start_chunk.saturating_add(fetched_chunks as u64));
                    }
                    return Ok(());
                }
                Err(AudioError::StreamExpired { status }) => {
                    if refreshes_used < self.config.max_url_refreshes
                        && let Some(resolver) = self.resolver.clone()
                    {
                        refreshes_used = refreshes_used.saturating_add(1);
                        warn!(
                            track_id = %self.track_id,
                            status,
                            start_byte,
                            end_byte,
                            attempt = refreshes_used,
                            "audio stream URL expired, refreshing automatically"
                        );
                        let fresh = {
                            let notified = self.cancel.notified();
                            tokio::pin!(notified);
                            notified.as_mut().enable();
                            if self.cancel.is_cancelled() {
                                return Err(AudioError::Cancelled);
                            }
                            tokio::select! {
                                biased;
                                () = notified => return Err(AudioError::Cancelled),
                                res = resolver.resolve_stream_url(&self.track_id) => res?,
                            }
                        };
                        let mut state = self.shared.lock();
                        let length_changed = matches!(
                            (state.total_len, fresh.content_length),
                            (Some(old), Some(new)) if old != new
                        );
                        let mime_changed = matches!(
                            (base_mime(state.mime_type.as_deref()), base_mime(fresh.mime_type.as_deref())),
                            (Some(old), Some(new)) if !old.eq_ignore_ascii_case(new)
                        );
                        if length_changed || mime_changed || fresh.sabr.is_some() {
                            return Err(AudioError::StreamFormatChanged {
                                old_mime: state.mime_type.clone(),
                                fresh: Box::new(fresh),
                            });
                        }
                        state.url = fresh.url;
                        if state.total_len.is_none() {
                            state.total_len = fresh.content_length;
                        }
                        if state.mime_type.is_none() {
                            state.mime_type = fresh.mime_type;
                        }
                        state.last_expired_status = None;
                        continue;
                    }
                    self.shared.lock().last_expired_status = Some(status);
                    return Err(AudioError::StreamExpired { status });
                }
                Err(AudioError::Network(reason)) if network_retries < MAX_NETWORK_RETRIES => {
                    network_retries = network_retries.saturating_add(1);
                    let backoff_ms = 150u64.saturating_mul(1u64 << (network_retries - 1)).min(1_000);
                    warn!(
                        track_id = %self.track_id,
                        attempt = network_retries,
                        backoff_ms,
                        %reason,
                        "transient audio stream network error, retrying"
                    );
                    let notified = self.cancel.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.cancel.is_cancelled() {
                        return Err(AudioError::Cancelled);
                    }
                    tokio::select! {
                        biased;
                        () = notified => return Err(AudioError::Cancelled),
                        () = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn fetch_range_once(
        &self,
        url: &str,
        pinned_chunk: u64,
        start_byte: u64,
        end_byte: u64,
    ) -> AudioResult<usize> {
        let range_header = format!("bytes={start_byte}-{end_byte}");
        trace!(track_id = %self.track_id, range = %range_header, "HTTP Range request");

        let user_agent = effective_stream_user_agent(url, &self.config.user_agent);
        let mut response = self
            .client
            .get(url)
            .header(header::RANGE, range_header)
            .header(header::USER_AGENT, user_agent)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|err| AudioError::Network(format_error_chain(&err)))?;

        let status = response.status();
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::GONE) {
            return Err(AudioError::StreamExpired {
                status: status.as_u16(),
            });
        }

        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if let Some(cr) = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
                && let Some(total) = cr.total
            {
                self.shared.lock().total_len = Some(total);
            }
            return Ok(0);
        }

        if !matches!(status, StatusCode::PARTIAL_CONTENT | StatusCode::OK) {
            return Err(AudioError::Network(format!(
                "unexpected HTTP status {status} for audio stream"
            )));
        }

        let mime_from_header = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|raw| raw.split(';').next().unwrap_or(raw).trim().to_owned())
            .filter(|s| !s.is_empty());

        let content_range = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);

        let content_length = response.content_length();

        if status == StatusCode::OK {
            return self
                .consume_full_ok_response(
                    &mut response,
                    pinned_chunk,
                    start_byte,
                    end_byte,
                    content_length,
                    mime_from_header,
                )
                .await;
        }

        let effective_start = content_range.and_then(|cr| cr.start).unwrap_or(start_byte);
        let discovered_total = content_range.and_then(|cr| cr.total);
        let expected_len = content_range
            .and_then(|cr| Some(cr.end?.checked_sub(cr.start?)?.saturating_add(1)))
            .or(content_length);
        let expected_cap = expected_len
            .and_then(|len| usize::try_from(len).ok())
            .unwrap_or(self.config.chunk_size)
            .min(self.config.max_cached_bytes);
        let mut body = BytesMut::with_capacity(expected_cap);
        while let Some(part) = response
            .chunk()
            .await
            .map_err(|err| AudioError::Network(err.to_string()))?
        {
            body.extend_from_slice(&part);
        }

        let data = body.freeze();
        if let Some(expected) = expected_len
            && (data.len() as u64) < expected
        {
            return Err(AudioError::Network(
                "truncated HTTP audio response".to_owned(),
            ));
        }

        let chunks = slice_into_chunks(effective_start, data, self.config.chunk_size);
        let count = chunks.len();
        let mut state = self.shared.lock();
        if let Some(total) = discovered_total {
            state.total_len = Some(total);
        }
        if state.mime_type.is_none() {
            state.mime_type = mime_from_header;
        }
        for (idx, chunk_bytes) in chunks {
            state.insert_chunk(idx, chunk_bytes, pinned_chunk, self.config.max_cached_bytes);
        }
        debug!(
            track_id = %self.track_id,
            chunks_cached = count,
            total_cached_bytes = state.cached_bytes,
            "updated adaptive audio stream cache"
        );
        Ok(count)
    }

    async fn consume_full_ok_response(
        &self,
        response: &mut reqwest::Response,
        pinned_chunk: u64,
        start_byte: u64,
        end_byte: u64,
        content_length: Option<u64>,
        mime_from_header: Option<String>,
    ) -> AudioResult<usize> {
        let window_end = end_byte.saturating_add(1);
        let mut stream_pos: u64 = 0;
        let mut captured = BytesMut::new();

        while let Some(part) = response
            .chunk()
            .await
            .map_err(|err| AudioError::Network(err.to_string()))?
        {
            let part_start = stream_pos;
            let part_end = part_start.saturating_add(part.len() as u64);
            stream_pos = part_end;

            let overlap_start = part_start.max(start_byte);
            let overlap_end = part_end.min(window_end);
            if overlap_start < overlap_end {
                let rel_start = (overlap_start - part_start) as usize;
                let rel_end = (overlap_end - part_start) as usize;
                captured.extend_from_slice(&part[rel_start..rel_end]);
            }

            if content_length.is_some() && stream_pos >= window_end {
                break;
            }
        }

        let discovered_total = content_length.or(Some(stream_pos));
        let chunks = slice_into_chunks(start_byte, captured.freeze(), self.config.chunk_size);
        let count = chunks.len();
        let mut state = self.shared.lock();
        if state.total_len.is_none() {
            state.total_len = discovered_total;
        }
        if state.mime_type.is_none() {
            state.mime_type = mime_from_header;
        }
        for (idx, chunk_bytes) in chunks {
            state.insert_chunk(idx, chunk_bytes, pinned_chunk, self.config.max_cached_bytes);
        }
        Ok(count)
    }
}

impl Read for HttpRangeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other(AudioError::Cancelled));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(total) = self.shared.total_len()
            && self.position >= total
        {
            return Ok(0);
        }

        let chunk_size = self.config.chunk_size as u64;
        let chunk_idx = self.position / chunk_size;
        let offset_in_chunk = (self.position % chunk_size) as usize;

        let cached = self.shared.lock().get_chunk(chunk_idx);
        let chunk_bytes = match cached {
            Some(bytes) => bytes,
            None => {
                if self.last_fetched_end_chunk == Some(chunk_idx) {
                    self.adaptive_fetch_chunks = self
                        .adaptive_fetch_chunks
                        .saturating_mul(2)
                        .min(self.config.max_fetch_chunks);
                } else {
                    self.adaptive_fetch_chunks = self.config.min_fetch_chunks;
                }
                self.fetch_chunks_blocking(chunk_idx, self.adaptive_fetch_chunks)
                    .map_err(io::Error::other)?;
                let fetched = self.shared.lock().get_chunk(chunk_idx);
                match fetched {
                    Some(bytes) => bytes,
                    None => return Ok(0),
                }
            }
        };

        if offset_in_chunk >= chunk_bytes.len() {
            return Ok(0);
        }

        let available = &chunk_bytes[offset_in_chunk..];
        let to_copy = available.len().min(buf.len());
        buf[..to_copy].copy_from_slice(&available[..to_copy]);
        self.position = self.position.saturating_add(to_copy as u64);
        Ok(to_copy)
    }
}

impl Seek for HttpRangeStream {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(offset) => offset,
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid seek offset")
            })?,
            SeekFrom::End(delta) => {
                let total = self.shared.total_len().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "stream length unknown for SeekFrom::End",
                    )
                })?;
                total.checked_add_signed(delta).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid seek offset from end")
                })?
            }
        };
        self.position = next;
        Ok(next)
    }
}

impl MediaSource for HttpRangeStream {
    fn is_seekable(&self) -> bool {
        self.shared.total_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.shared.total_len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    start: Option<u64>,
    end: Option<u64>,
    total: Option<u64>,
}

/// Parses an HTTP `Content-Range` header (for example `bytes 0-1023/4096` or `bytes */4096`).
fn parse_content_range(value: &str) -> Option<ContentRange> {
    let rest = value.trim().strip_prefix("bytes ")?.trim();
    let (range_part, total_part) = rest.split_once('/')?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };

    if range_part.trim() == "*" {
        return Some(ContentRange {
            start: None,
            end: None,
            total,
        });
    }

    let (start_str, end_str) = range_part.split_once('-')?;
    let start = start_str.trim().parse::<u64>().ok()?;
    let end = end_str.trim().parse::<u64>().ok()?;
    if end < start {
        return None;
    }
    Some(ContentRange {
        start: Some(start),
        end: Some(end),
        total,
    })
}

/// Splits a downloaded buffer into aligned chunks of `chunk_size` (zero-copy via `Bytes`).
fn slice_into_chunks(start_byte: u64, data: Bytes, chunk_size: usize) -> Vec<(u64, Bytes)> {
    if data.is_empty() || chunk_size == 0 {
        return Vec::new();
    }
    let chunk_size_u64 = chunk_size as u64;
    let mut out = Vec::new();
    let mut offset = 0usize;

    let misalignment = (start_byte % chunk_size_u64) as usize;
    if misalignment != 0 {
        let skip = chunk_size - misalignment;
        if skip >= data.len() {
            return out;
        }
        offset = skip;
    }

    while offset < data.len() {
        let abs_pos = start_byte.saturating_add(offset as u64);
        let chunk_idx = abs_pos / chunk_size_u64;
        let end = (offset + chunk_size).min(data.len());
        out.push((chunk_idx, data.slice(offset..end)));
        offset = end;
    }
    out
}

pub(crate) fn merge_byte_ranges(sorted_ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for &(start, end) in sorted_ranges {
        if end <= start {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn byte_ranges_to_ms(ranges: &[(u64, u64)], total_len: u64, duration_ms: u64) -> Vec<BufferedRange> {
    if total_len == 0 || duration_ms == 0 {
        return Vec::new();
    }
    let total = u128::from(total_len);
    let duration = u128::from(duration_ms);
    ranges
        .iter()
        .filter_map(|&(start, end)| {
            let clamped_start = start.min(total_len);
            let clamped_end = end.min(total_len);
            if clamped_end <= clamped_start {
                return None;
            }
            let start_ms = ((u128::from(clamped_start) * duration) / total) as u64;
            let end_ms = ((u128::from(clamped_end) * duration) / total) as u64;
            Some(BufferedRange {
                start_ms,
                end_ms: end_ms.max(start_ms).min(duration_ms),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use std::time::Instant;

    use super::*;

    struct MockRangeServer {
        addr: SocketAddr,
        requests: Arc<AtomicUsize>,
        shutdown: Arc<AtomicBool>,
        join: Option<thread::JoinHandle<()>>,
    }

    impl MockRangeServer {
        fn start(
            payload: Vec<u8>,
            expired_path: Option<String>,
            expired_status: u16,
        ) -> io::Result<Self> {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?;
            let requests = Arc::new(AtomicUsize::new(0));
            let shutdown = Arc::new(AtomicBool::new(false));

            let req_counter = Arc::clone(&requests);
            let stop_flag = Arc::clone(&shutdown);
            let join = thread::spawn(move || {
                for incoming in listener.incoming() {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut conn) = incoming else {
                        break;
                    };
                    req_counter.fetch_add(1, Ordering::AcqRel);
                    handle_connection(
                        &mut conn,
                        &payload,
                        expired_path.as_deref(),
                        expired_status,
                    );
                }
            });

            Ok(Self {
                addr,
                requests,
                shutdown,
                join: Some(join),
            })
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.addr)
        }

        fn request_count(&self) -> usize {
            self.requests.load(Ordering::Acquire)
        }
    }

    impl Drop for MockRangeServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.addr);
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }

    fn handle_connection(
        conn: &mut TcpStream,
        payload: &[u8],
        expired_path: Option<&str>,
        expired_status: u16,
    ) {
        let mut req_buf = Vec::new();
        let mut tmp = [0u8; 1024];
        while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let Ok(n) = conn.read(&mut tmp) else {
                return;
            };
            if n == 0 {
                return;
            }
            req_buf.extend_from_slice(&tmp[..n]);
        }

        let text = String::from_utf8_lossy(&req_buf);
        let mut lines = text.lines();
        let Some(first_line) = lines.next() else {
            return;
        };
        let path = first_line.split_whitespace().nth(1).unwrap_or("/");

        if expired_path == Some(path) {
            let reason = if expired_status == 410 {
                "Gone"
            } else {
                "Forbidden"
            };
            let resp = format!(
                "HTTP/1.1 {expired_status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = conn.write_all(resp.as_bytes());
            return;
        }

        let mut range_val: Option<String> = None;
        for line in lines {
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("range")
            {
                range_val = Some(val.trim().to_owned());
            }
        }

        let total = payload.len();
        if let Some(raw_range) = range_val
            && let Some(bounds) = raw_range.strip_prefix("bytes=")
            && let Some((s, e)) = bounds.split_once('-')
            && let Ok(start) = s.parse::<usize>()
            && let Ok(end) = e.parse::<usize>()
        {
            if start >= total {
                let resp = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = conn.write_all(resp.as_bytes());
                return;
            }
            let clamped_end = end.min(total - 1);
            let slice = &payload[start..=clamped_end];
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/webm\r\nContent-Range: bytes {start}-{clamped_end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                slice.len()
            );
            let _ = conn.write_all(header.as_bytes());
            let _ = conn.write_all(slice);
            return;
        }

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/webm\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
        );
        let _ = conn.write_all(header.as_bytes());
        let _ = conn.write_all(payload);
    }

    struct StaticResolver {
        fresh: ResolvedStreamUrl,
        calls: Arc<AtomicUsize>,
    }

    impl StreamUrlResolver for StaticResolver {
        fn resolve_stream_url<'a>(&'a self, _track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
            let fresh = self.fresh.clone();
            let calls = Arc::clone(&self.calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::AcqRel);
                Ok(fresh)
            })
        }
    }

    fn test_runtime() -> AudioResult<tokio::runtime::Runtime> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)
    }

    fn test_client() -> AudioResult<Client> {
        Client::builder()
            .no_proxy()
            .build()
            .map_err(|err| AudioError::Network(err.to_string()))
    }

    #[test]
    fn parse_content_range_handles_valid_and_invalid_values() {
        assert_eq!(
            parse_content_range("bytes 0-1023/4096"),
            Some(ContentRange {
                start: Some(0),
                end: Some(1023),
                total: Some(4096),
            })
        );
        assert_eq!(
            parse_content_range("bytes */2048"),
            Some(ContentRange {
                start: None,
                end: None,
                total: Some(2048),
            })
        );
        assert_eq!(parse_content_range("bytes 10-5/100"), None);
        assert_eq!(parse_content_range("items 0-10/100"), None);
    }

    #[test]
    fn range_stream_caches_chunks_seeks_and_reports_buffered_ranges() -> AudioResult<()> {
        let payload: Vec<u8> = (0..(16 * 1024)).map(|i| (i % 251) as u8).collect();
        let server = MockRangeServer::start(payload.clone(), None, 403)?;
        let rt = test_runtime()?;
        let config = StreamConfig {
            chunk_size: 4096,
            min_fetch_chunks: 1,
            max_fetch_chunks: 2,
            max_cached_bytes: 32 * 1024,
            ..StreamConfig::default()
        };

        let mut stream = HttpRangeStream::open(
            TrackId::new("track-cache"),
            ResolvedStreamUrl::new(server.url("/audio.webm")),
            test_client()?,
            rt.handle().clone(),
            config,
            None,
        )?;
        let handle = stream.buffer_handle();
        assert!(stream.is_seekable());
        assert_eq!(stream.byte_len(), Some(payload.len() as u64));
        assert_eq!(handle.mime_type().as_deref(), Some("audio/webm"));

        let mut all = Vec::new();
        stream.read_to_end(&mut all)?;
        assert_eq!(all, payload);

        let reqs_after_full_read = server.request_count();
        stream.seek(SeekFrom::Start(0))?;
        let mut first_slice = [0u8; 512];
        stream.read_exact(&mut first_slice)?;
        assert_eq!(&first_slice[..], &payload[..512]);
        assert_eq!(server.request_count(), reqs_after_full_read);

        let buffered = handle.buffered_ranges(100_000);
        assert_eq!(
            buffered,
            vec![BufferedRange {
                start_ms: 0,
                end_ms: 100_000,
            }]
        );
        Ok(())
    }

    #[test]
    fn range_stream_auto_refreshes_expired_url_on_403() -> AudioResult<()> {
        let payload: Vec<u8> = (0..(8 * 1024)).map(|i| (i % 199) as u8).collect();
        let server = MockRangeServer::start(payload.clone(), Some("/expired".to_owned()), 403)?;
        let rt = test_runtime()?;
        let calls = Arc::new(AtomicUsize::new(0));
        let resolver: Arc<dyn StreamUrlResolver> = Arc::new(StaticResolver {
            fresh: ResolvedStreamUrl::new(server.url("/fresh")),
            calls: Arc::clone(&calls),
        });
        let config = StreamConfig {
            chunk_size: 4096,
            ..StreamConfig::default()
        };

        let mut stream = HttpRangeStream::open(
            TrackId::new("track-refresh"),
            ResolvedStreamUrl::new(server.url("/expired")),
            test_client()?,
            rt.handle().clone(),
            config,
            Some(resolver),
        )?;
        assert_eq!(calls.load(Ordering::Acquire), 1);
        assert_eq!(stream.current_url(), server.url("/fresh"));

        let mut out = Vec::new();
        stream.read_to_end(&mut out)?;
        assert_eq!(out, payload);
        Ok(())
    }

    #[test]
    fn range_stream_refresh_checks_base_mime_and_optional_content_length() -> AudioResult<()> {
        let payload: Vec<u8> = (0..(8 * 1024)).map(|i| (i % 173) as u8).collect();
        let server = MockRangeServer::start(payload.clone(), Some("/expired".to_owned()), 403)?;
        let rt = test_runtime()?;

        // Same base MIME (with codec parameter difference) and None content_length should refresh in place.
        let calls_same = Arc::new(AtomicUsize::new(0));
        let resolver_same: Arc<dyn StreamUrlResolver> = Arc::new(StaticResolver {
            fresh: ResolvedStreamUrl {
                url: server.url("/fresh"),
                content_length: None,
                mime_type: Some("AUDIO/WEBM; codecs=\"opus\"".to_owned()),
                sabr: None,
            },
            calls: Arc::clone(&calls_same),
        });
        let initial_same = ResolvedStreamUrl {
            url: server.url("/expired"),
            content_length: Some(payload.len() as u64),
            mime_type: Some("audio/webm".to_owned()),
            sabr: None,
        };
        let stream_same = HttpRangeStream::open(
            TrackId::new("track-same-base-mime"),
            initial_same,
            test_client()?,
            rt.handle().clone(),
            StreamConfig {
                chunk_size: 4096,
                ..StreamConfig::default()
            },
            Some(resolver_same),
        )?;
        assert_eq!(calls_same.load(Ordering::Acquire), 1);
        assert_eq!(stream_same.current_url(), server.url("/fresh"));

        // Different base MIME must return StreamFormatChanged.
        let calls_diff = Arc::new(AtomicUsize::new(0));
        let resolver_diff: Arc<dyn StreamUrlResolver> = Arc::new(StaticResolver {
            fresh: ResolvedStreamUrl {
                url: server.url("/fresh-mp4"),
                content_length: Some(payload.len() as u64),
                mime_type: Some("audio/mp4; codecs=\"mp4a.40.2\"".to_owned()),
                sabr: None,
            },
            calls: Arc::clone(&calls_diff),
        });
        let initial_diff = ResolvedStreamUrl {
            url: server.url("/expired"),
            content_length: Some(payload.len() as u64),
            mime_type: Some("audio/webm; codecs=\"opus\"".to_owned()),
            sabr: None,
        };
        let res_diff = HttpRangeStream::open(
            TrackId::new("track-diff-mime"),
            initial_diff,
            test_client()?,
            rt.handle().clone(),
            StreamConfig {
                chunk_size: 4096,
                ..StreamConfig::default()
            },
            Some(resolver_diff),
        );
        assert!(matches!(
            res_diff,
            Err(AudioError::StreamFormatChanged {
                old_mime: Some(ref old),
                ref fresh,
            }) if old.starts_with("audio/webm") && fresh.url.ends_with("/fresh-mp4")
        ));
        Ok(())
    }

    #[test]
    fn open_with_cancel_aborts_stalled_request_promptly() -> AudioResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let accepted = Arc::new(AtomicBool::new(false));
        let accepted_srv = Arc::clone(&accepted);

        let srv = thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                accepted_srv.store(true, Ordering::Release);
                let mut buf = [0u8; 512];
                let _ = conn.read(&mut buf);
                while !stop_srv.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let rt = test_runtime()?;
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let cancel = StreamCancelToken::new(7, shutdown_flag);
        let cancel_trigger = cancel.clone();
        let accepted_wait = Arc::clone(&accepted);

        let killer = thread::spawn(move || {
            while !accepted_wait.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(25));
            cancel_trigger.cancel();
        });

        let started = Instant::now();
        let res = HttpRangeStream::open_with_cancel(
            TrackId::new("track-stalled"),
            ResolvedStreamUrl::new(format!("http://{addr}/stall")),
            test_client()?,
            rt.handle().clone(),
            StreamConfig {
                request_timeout: Duration::from_secs(10),
                ..StreamConfig::default()
            },
            None,
            cancel,
        );
        let elapsed = started.elapsed();

        stop.store(true, Ordering::Release);
        let _ = killer.join();
        let _ = srv.join();

        assert!(matches!(res, Err(AudioError::Cancelled)));
        assert!(
            elapsed < Duration::from_secs(2),
            "expected fast cancellation, took {elapsed:?}"
        );
        Ok(())
    }

    #[test]
    fn truncated_206_response_returns_network_error_without_caching() -> AudioResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        listener.set_nonblocking(true)?;

        let srv = thread::spawn(move || {
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 1024];
                        let _ = conn.read(&mut buf);
                        // Claim bytes 0-4095/8192 (4096 bytes) via Content-Range,
                        // but send chunked encoding with only 512 bytes.
                        let header = "HTTP/1.1 206 Partial Content\r\n\
                            Content-Type: audio/webm\r\n\
                            Content-Range: bytes 0-4095/8192\r\n\
                            Transfer-Encoding: chunked\r\n\
                            Connection: close\r\n\r\n\
                            200\r\n";
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(&[0xABu8; 512]);
                        let _ = conn.write_all(b"\r\n0\r\n\r\n");
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = test_runtime()?;
        let res = HttpRangeStream::open(
            TrackId::new("track-truncated"),
            ResolvedStreamUrl::new(format!("http://{addr}/trunc")),
            test_client()?,
            rt.handle().clone(),
            StreamConfig {
                chunk_size: MIN_CHUNK_SIZE,
                ..StreamConfig::default()
            },
            None,
        );

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        assert!(matches!(
            res,
            Err(AudioError::Network(ref msg)) if msg.contains("truncated HTTP audio response")
        ));
        Ok(())
    }

    #[test]
    fn range_stream_reports_stream_expired_on_410_without_resolver() -> AudioResult<()> {
        let payload = vec![42u8; 8 * 1024];
        let server = MockRangeServer::start(payload, Some("/gone".to_owned()), 410)?;
        let rt = test_runtime()?;
        let result = HttpRangeStream::open(
            TrackId::new("track-gone"),
            ResolvedStreamUrl::new(server.url("/gone")),
            test_client()?,
            rt.handle().clone(),
            StreamConfig {
                chunk_size: 4096,
                ..StreamConfig::default()
            },
            None,
        );
        assert!(matches!(result, Err(AudioError::StreamExpired { status: 410 })));
        Ok(())
    }

    #[test]
    fn lru_eviction_keeps_cache_within_configured_limit() -> AudioResult<()> {
        let payload: Vec<u8> = (0..(20 * 1024)).map(|i| (i % 131) as u8).collect();
        let server = MockRangeServer::start(payload.clone(), None, 403)?;
        let rt = test_runtime()?;
        let config = StreamConfig {
            chunk_size: 4096,
            min_fetch_chunks: 1,
            max_fetch_chunks: 1,
            max_cached_bytes: 8192,
            ..StreamConfig::default()
        };

        let mut stream = HttpRangeStream::open(
            TrackId::new("track-lru"),
            ResolvedStreamUrl::new(server.url("/lru.webm")),
            test_client()?,
            rt.handle().clone(),
            config,
            None,
        )?;
        let handle = stream.buffer_handle();
        let mut out = Vec::new();
        stream.read_to_end(&mut out)?;
        assert_eq!(out, payload);
        assert!(handle.cached_bytes() <= 8192);
        Ok(())
    }

    #[test]
    fn range_stream_recovers_from_transient_network_error() -> AudioResult<()> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let payload: Vec<u8> = (0..12_288u32).map(|i| (i % 251) as u8).collect();
        let payload_srv = payload.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = Arc::clone(&attempts);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_srv = Arc::clone(&shutdown);

        listener.set_nonblocking(true)?;

        let join = thread::spawn(move || {
            while !shutdown_srv.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        let n = attempts_srv.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            let _ = stream.write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        } else {
                            let total = payload_srv.len();
                            let end = total.saturating_sub(1);
                            let header = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/webm\r\nContent-Range: bytes 0-{end}/{total}\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&payload_srv);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = Client::new();
        let mut stream = HttpRangeStream::open(
            TrackId::new("net-retry"),
            ResolvedStreamUrl {
                url: format!("http://{addr}/flaky"),
                content_length: Some(payload.len() as u64),
                mime_type: Some("audio/webm".to_owned()),
                sabr: None,
            },
            client,
            rt.handle().clone(),
            StreamConfig {
                chunk_size: MIN_CHUNK_SIZE,
                min_fetch_chunks: 1,
                max_fetch_chunks: 2,
                max_cached_bytes: 64 * 1024,
                ..StreamConfig::default()
            },
            None,
        )?;

        let mut out = vec![0u8; 1024];
        stream.read_exact(&mut out)?;
        assert_eq!(&out[..], &payload[..1024]);
        assert!(attempts.load(Ordering::SeqCst) >= 2);

        shutdown.store(true, Ordering::Relaxed);
        let _ = join.join();
        Ok(())
    }
}
